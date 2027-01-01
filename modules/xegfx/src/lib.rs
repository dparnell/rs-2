//! Intel Gen12 integrated graphics (Xe-LP: the Iris Xe of Alder Lake and
//! Raptor Lake laptops). In the making (docs/GPU.md, "Intel Gen12"): it
//! wakes the GPU, sets up execlists and runs requests on the render
//! engine from the kernel's context and from a context with an address
//! space of its own. The display stays as the firmware left it, and no
//! program can use the GPU through it yet.
//!
//! `KMOD LOAD XEGFX.KMD` looks at the chip and changes nothing that
//! lasts. `/START` starts the render engine and runs the self-test.
//! Unloading resets the render engine and puts the global GTT's entries
//! back.
//!
//! The chip's own list for Linux uses the GuC's firmware to schedule;
//! this driver submits to the engine itself (execlists), which the chip
//! can also do.
//!
//! Shared with the Gen9 driver (`IGFX.KMD`): the page tables (`mem`; the
//! page table entries' cache bits mean the same with Gen12's PAT), the
//! registers that did not change and the DDK helpers.

#![no_std]

extern crate alloc;

macro_rules! println {
    ($($arg:tt)*) => { rs2_ddk::log!($($arg)*) };
}
pub(crate) use println;

mod gen12;
#[allow(dead_code)]
#[path = "../../igfx/src/mem.rs"]
mod mem;
#[allow(dead_code)]
#[path = "../../igfx/src/os.rs"]
mod os;
#[allow(dead_code)]
#[path = "../../igfx/src/regs.rs"]
mod regs;
mod selftest;

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use regs::*;
use rs2_ddk::dma::Dma;
use rs2_ddk::sync::Mutex;
use rs2_ddk::{pci, PciMatch};

rs2_ddk::module! {
    name: "Intel Gen12 graphics",
    init: init,
    pci: [PciMatch { vendor: 0x8086, device: PciMatch::ANY, class: 3, subclass: 0, progif: 0, class_mask: 1 }],
    probe: probe,
    exit: exit,
}

static START: AtomicBool = AtomicBool::new(false);
static GPU: Mutex<Option<Gpu>> = Mutex::new(None);

fn init(args: &str) -> bool {
    START.store(args.split_whitespace().any(|a| a.eq_ignore_ascii_case("/START")), Ordering::Relaxed);
    true
}

const PAGE: usize = 4096;
const RING_PAGES: usize = 4;
const RING_SIZE: u32 = (RING_PAGES * PAGE) as u32;
const SEQNO_DW: usize = 0x80;
/// The part of the global GTT the driver uses: 16 MB at 3 GB.
const WINDOW: usize = (3 << 30) / PAGE;
const WINDOW_PAGES: usize = (16 << 20) / PAGE;
/// The address bits of a global GTT entry.
const GTT_ADDR: u64 = 0x3fff_ffff_f000;

#[derive(Clone, Copy)]
pub struct Mmio(*mut u8);

unsafe impl Send for Mmio {}
unsafe impl Sync for Mmio {}

impl Mmio {
    pub fn r(&self, reg: u32) -> u32 {
        unsafe { (self.0.add(reg as usize) as *const u32).read_volatile() }
    }
    pub fn w(&self, reg: u32, v: u32) {
        unsafe { (self.0.add(reg as usize) as *mut u32).write_volatile(v) }
    }
}

/// Alder Lake-P and Raptor Lake-P/U (i915's INTEL_ADLP_IDS, RPLU, RPLP).
fn known(device: u16) -> bool {
    matches!(
        device,
        0x46a0..=0x46a3 | 0x46a6 | 0x46a8 | 0x46aa | 0x462a | 0x4626 | 0x4628 | 0x46b0..=0x46b3 | 0x46c0..=0x46c3
            | 0xa720 | 0xa721 | 0xa7a0 | 0xa7a1 | 0xa7a8..=0xa7ad
    )
}

pub fn wait(mut f: impl FnMut() -> bool, ms: u64) -> bool {
    let t0 = os::rdtsc();
    let limit = ms * os::tsc_per_ms().max(1);
    loop {
        if f() {
            return true;
        }
        if os::rdtsc().wrapping_sub(t0) > limit {
            return f();
        }
        core::hint::spin_loop();
    }
}

fn forcewake(m: &Mmio, on: bool) -> bool {
    let mut ok = true;
    for (name, req, ack) in gen12::FW {
        m.w(req, if on { masked_on(FORCEWAKE_KERNEL) } else { masked_off(FORCEWAKE_KERNEL) });
        if !wait(|| (m.r(ack) & FORCEWAKE_KERNEL != 0) == on, 50) {
            println!("xegfx: forcewake {name} {}: no acknowledgement ({:#x})", if on { "on" } else { "off" }, m.r(ack));
            ok = false;
        }
    }
    ok
}

fn clflush(mem: &Dma, off: usize, len: usize) {
    for o in (off & !63..off + len).step_by(64) {
        unsafe { core::arch::x86_64::_mm_clflush(mem.ptr(o)) };
    }
    unsafe { core::arch::x86_64::_mm_mfence() };
}

/// Memory at an address of the global GTT.
pub struct Buffer {
    mem: Dma,
    pub gtt: u32,
}

impl Buffer {
    pub fn dw(&self, i: usize) -> u32 {
        unsafe { (self.mem.ptr(i * 4) as *const u32).read_volatile() }
    }
    pub fn set(&self, i: usize, v: u32) {
        unsafe { (self.mem.ptr(i * 4) as *mut u32).write_volatile(v) }
    }
    fn fill(&self, at: usize, v: &[u32]) {
        for (k, x) in v.iter().enumerate() {
            self.set(at + k, *x);
        }
        clflush(&self.mem, at * 4, v.len() * 4);
    }
    pub fn addr(&self, i: usize) -> u32 {
        self.gtt + (i * 4) as u32
    }
}

/// The driver's window of the global GTT, handed out from the start; what
/// was there goes back when the driver does.
struct Gtt {
    gsm: *mut u64,
    used: usize,
    before: Vec<u64>,
}

unsafe impl Send for Gtt {}

impl Gtt {
    fn entry(&self, page: usize) -> u64 {
        unsafe { self.gsm.add(page).read_volatile() }
    }

    fn write(&self, m: &Mmio, entries: impl Iterator<Item = (usize, u64)>) {
        for (page, v) in entries {
            unsafe { self.gsm.add(page).write_volatile(v) };
        }
        m.w(GFX_FLSH_CNTL, 1);
        let _ = m.r(GFX_FLSH_CNTL);
    }

    fn take(&mut self, m: &Mmio) {
        self.before = (WINDOW..WINDOW + WINDOW_PAGES).map(|i| self.entry(i)).collect();
        let sp = mem::scratch_page() | 1;
        self.write(m, (WINDOW..WINDOW + WINDOW_PAGES).map(|i| (i, sp)));
    }

    fn alloc(&mut self, m: &Mmio, pages: usize) -> Option<Buffer> {
        if self.used + pages > WINDOW_PAGES {
            println!("xegfx: GTT window full");
            return None;
        }
        let mem = Dma::new(pages * PAGE)?;
        let first = WINDOW + self.used;
        self.used += pages;
        self.write(m, (0..pages).map(|i| (first + i, mem.addr(i * PAGE) | 1)));
        Some(Buffer { mem, gtt: (first * PAGE) as u32 })
    }

    fn give_back(&mut self, m: &Mmio) {
        self.write(m, self.before.iter().enumerate().map(|(i, &v)| (WINDOW + i, v)));
    }
}

pub struct Ctx {
    image: Buffer,
    ring: Buffer,
    vm: Arc<mem::Vm>,
    /// Ring tail (bytes).
    tail: u32,
    /// The context workarounds go in front of the next request.
    needs_wa: bool,
}

impl Ctx {
    /// A fresh register state (i915's __lrc_init_regs, restore inhibited),
    /// the ring empty at `at`.
    fn init_image(&mut self, at: u32) {
        let set = |i: usize, v: u32| self.image.set(1024 + i, v);
        for i in 0..1024 {
            set(i, 0);
        }
        let mut i = 0;
        for g in &gen12::LAYOUT {
            match g {
                Group::Skip(n) => i += n,
                Group::Lri(posted, list) => {
                    set(i, mi_lri(list.len() as u32) | gen12::CS_MMIO | if *posted { MI_LRI_FORCE_POSTED } else { 0 });
                    i += 1;
                    for r in list.iter() {
                        set(i, RCS + r);
                        i += 2;
                    }
                }
            }
        }
        set(i, MI_BATCH_BUFFER_END | 1);
        set(CTX_CONTEXT_CONTROL, masked_on(CTX_CTRL_INHIBIT_SYN_CTX_SWITCH | CTX_CTRL_RESTORE_INHIBIT));
        let pml4 = self.vm.pml4();
        set(CTX_PDP0_UDW, (pml4 >> 32) as u32);
        set(CTX_PDP0_LDW, pml4 as u32);
        set(gen12::CTX_MI_MODE, STOP_RING << 16);
        let batch = gen12::indirect_batch(self.image.addr(1024));
        self.image.fill(gen12::CTX_BATCH_PAGE * 1024, &batch);
        set(gen12::CTX_INDIRECT_PTR, self.image.addr(gen12::CTX_BATCH_PAGE * 1024) | batch.len() as u32 / 16);
        set(gen12::CTX_INDIRECT_OFFSET, gen12::INDIRECT_OFFSET_DEFAULT << 6);
        set(CTX_RING_START, self.ring.gtt);
        set(CTX_RING_HEAD, at);
        set(CTX_RING_TAIL, at);
        set(CTX_RING_CTL, (RING_SIZE - PAGE as u32) | 1);
        clflush(&self.image.mem, 0, 2 * PAGE);
        self.tail = at;
        self.needs_wa = true;
    }

    fn write(&mut self, dws: &[u32]) {
        for d in dws {
            let at = self.tail as usize / 4;
            self.ring.set(at, *d);
            self.tail = (self.tail + 4) % RING_SIZE;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Error {
    /// The engine still runs the last request.
    Busy,
    /// No end within the time given.
    Timeout,
    TooBig,
}

pub struct Gpu {
    m: Mmio,
    dev: pci::Device,
    gtt: Gtt,
    hws: Buffer,
    scratch: Buffer,
    pub ctxs: Vec<Ctx>,
    seqno: u32,
    /// The context last submitted, and where to read the next status.
    active: usize,
    csb: u32,
    idle: bool,
    /// Status entries read, and how many of them from the registers.
    events: u32,
    pub from_registers: u32,
    resets: u32,
}

/// The global GTT's runs of entries into stolen memory: (first page,
/// pages), and how many entries are present at all.
fn survey(gtt: &Gtt, pages: usize, stolen: u64, size: u64) -> (Vec<(usize, usize)>, usize) {
    let mut runs: Vec<(usize, usize)> = Vec::new();
    let mut present = 0;
    for i in 0..pages {
        let e = gtt.entry(i);
        if e & 1 == 0 {
            continue;
        }
        present += 1;
        if !(stolen..stolen + size).contains(&(e & GTT_ADDR)) {
            continue;
        }
        match runs.last_mut() {
            Some(r) if r.0 + r.1 == i => r.1 += 1,
            _ => runs.push((i, 1)),
        }
    }
    (runs, present)
}

fn probe(d: &pci::Device) -> bool {
    if d.vendor != 0x8086 || d.class != 3 || d.bus != 0 {
        return false;
    }
    if !known(d.device) {
        println!("xegfx: {:04x} at {} is not a Gen12 GPU this driver knows", d.device, d.bdf());
        return false;
    }
    if GPU.lock().is_some() {
        return false;
    }
    let gmch = d.read16(GMCH_CTRL);
    let ggms = gmch >> 6 & 3;
    let gsm_size: u64 = if ggms == 0 { 0 } else { (1u64 << ggms) << 20 };
    let gms = (gmch >> 8) as u64;
    let stolen_size = if gms < 0xf0 { gms * (32 << 20) } else { (gms - 0xf0 + 1) * (4 << 20) };
    let stolen = (d.read(gen12::BDSM_GEN11) as u64 | (d.read(gen12::BDSM_GEN11 + 4) as u64) << 32) & !0xf_ffff;
    let (bar0, bar2) = (d.bar(0), d.bar(2));
    println!(
        "xegfx: {:04x} rev {:#x} at {}: registers {bar0:#x}, aperture {bar2:#x}, GTT {} KB, stolen {} MB at {stolen:#x}, command {:#x}",
        d.device,
        d.read(8) & 0xff,
        d.bdf(),
        gsm_size >> 10,
        stolen_size >> 20,
        d.read(4) & 0xffff
    );
    let pages = gsm_size as usize / 8;
    if bar0 == 0 || pages < WINDOW + WINDOW_PAGES {
        println!("xegfx: no registers, or a GTT smaller than expected");
        return false;
    }
    let m = Mmio(rs2_ddk::mmio_map(bar0, 2 << 20));
    let mut gtt = Gtt { gsm: rs2_ddk::mmio_map(bar0 + (8 << 20), gsm_size) as *mut u64, used: 0, before: Vec::new() };
    for p in 0..4u32 {
        let o = p * 0x1000;
        println!(
            "xegfx: pipe {}: transcoder {:#x}, size {:#x}, plane control {:#x} stride {:#x} size {:#x} surface {:#x}",
            (b'A' + p as u8) as char,
            m.r(0x7_0008 + o),
            m.r(PIPESRC_A + o),
            m.r(PLANE_CTL_1_A + o),
            m.r(PLANE_STRIDE_1_A + o),
            m.r(PLANE_SIZE_1_A + o),
            m.r(PLANE_SURF_1_A + o)
        );
    }
    let (runs, present) = survey(&gtt, pages, stolen, stolen_size);
    println!("xegfx: GTT: {present} of {pages} entries present, {} runs into stolen memory", runs.len());
    for (first, n) in runs.iter().take(8) {
        println!("xegfx:   pages {first:#x}-{:#x}: {:#x}", first + n, gtt.entry(*first) & GTT_ADDR);
    }
    let clash = runs.iter().any(|&(first, n)| first < WINDOW + WINDOW_PAGES && first + n > WINDOW);
    if !forcewake(&m, true) {
        forcewake(&m, false);
        return false;
    }
    let dss = m.r(gen12::DSS_ENABLE) & 0x3f;
    let eus = (!m.r(gen12::EU_DISABLE) & 0xff).count_ones() * 2;
    let cap = m.r(RP_STATE_CAP);
    println!(
        "xegfx: awake: slices {:#x}, dual subslices {dss:#x} with {eus} EUs each ({} in all); clock {} to {} MHz; GuC {:#x}; master interrupt {:#x}",
        m.r(gen12::SLICE_ENABLE),
        dss.count_ones() * eus,
        (cap >> 16 & 0xff) * 50,
        (cap & 0xff) * 50,
        m.r(gen12::GUC_STATUS),
        m.r(gen12::MASTER)
    );
    dump(&m, "as found");
    if !START.load(Ordering::Relaxed) {
        forcewake(&m, false);
        println!("xegfx: only looked (/START runs the engine)");
        return true;
    }
    if clash || dss == 0 || gtt.entry(WINDOW) & GTT_ADDR == bar2 {
        println!("xegfx: the firmware uses the driver's part of the GTT; left alone");
        forcewake(&m, false);
        return false;
    }
    if !mem::init_scratch() {
        forcewake(&m, false);
        return false;
    }
    d.enable();
    gtt.take(&m);
    let (Some(hws), Some(scratch)) = (gtt.alloc(&m, 1), gtt.alloc(&m, 1)) else {
        gtt.give_back(&m);
        forcewake(&m, false);
        return false;
    };
    // No interrupts from it: requests are polled for now.
    m.w(gen12::RENDER_COPY_ENABLE, 0);
    gen12::program_pat(&m);
    gen12::program_mocs(&m);
    for w in gen12::gt(dss.trailing_zeros()) {
        w.apply(&m);
        if !w.holds(&m) {
            println!("xegfx: register {:#x} did not take its workaround ({:#x})", w.reg, m.r(w.reg));
        }
    }
    let mut g = Gpu { m, dev: *d, gtt, hws, scratch, ctxs: Vec::new(), seqno: 0, active: 0, csb: 0, idle: true, events: 0, from_registers: 0, resets: 0 };
    g.start_engine();
    selftest::run(&mut g);
    *GPU.lock() = Some(g);
    true
}

fn exit() {
    let Some(mut g) = GPU.lock().take() else { return };
    g.reset_engine();
    let m = g.m;
    set_clock(&m, false);
    // (Before its memory goes.)
    m.w(RCS + RING_HWS_PGA, 0);
    g.gtt.give_back(&m);
    forcewake(&m, false);
    let _ = g.dev;
    println!("xegfx: stopped");
}

pub fn dump(m: &Mmio, what: &str) {
    let r = |o: u32| m.r(RCS + o);
    println!(
        "xegfx: {what}: mode {:#x} status {:#x}:{:#x} head {:#x} tail {:#x} start {:#x} ctl {:#x} at {:#x} last command {:#x} done {:#x} errors {:#x}:{:#x} status page {:#x} reset {:#x} fault {:#x}",
        r(RING_MODE),
        r(RING_EXECLIST_STATUS + 4),
        r(RING_EXECLIST_STATUS),
        r(RING_HEAD),
        r(RING_TAIL),
        r(RING_START),
        r(RING_CTL),
        r(RING_ACTHD),
        r(RING_IPEHR),
        r(RING_INSTDONE),
        r(RING_EIR),
        r(RING_ESR),
        r(RING_HWS_PGA),
        r(RING_RESET_CTL),
        m.r(gen12::FAULT)
    );
}

/// The clock the render engine runs at and the one asked for, in MHz.
pub fn clock(m: &Mmio) -> (u32, u32) {
    ((m.r(0xa01c) >> 23) * 50 / 3, (m.r(0xa008) >> 23) * 50 / 3)
}

/// Ask for the highest (or lowest) clock the chip allows. (The firmware
/// leaves it at the lowest.)
pub fn set_clock(m: &Mmio, high: bool) {
    let cap = m.r(RP_STATE_CAP);
    m.w(0xa008, (if high { cap & 0xff } else { cap >> 16 & 0xff }) * 3 << 23);
}

impl Gpu {
    /// Execlists, the status page and the context status buffer
    /// (enable_execlists, reset_csb_pointers), and what a reset loses.
    fn start_engine(&mut self) {
        let m = self.m;
        for w in gen12::engine() {
            w.apply(&m);
            if !w.holds(&m) {
                println!("xegfx: register {:#x} did not take its workaround ({:#x})", w.reg, m.r(w.reg));
            }
        }
        for (i, r) in gen12::open_registers().into_iter().enumerate() {
            m.w(RCS + gen12::NONPRIV + i as u32 * 4, r);
        }
        gen12::program_l3_mocs(&m);
        m.w(RCS + RING_IMR, !0);
        m.w(RCS + RING_HWSTAM, !0);
        m.w(RCS + RING_MODE, masked_on(gen12::MODE_NO_LEGACY));
        m.w(RCS + RING_MI_MODE, masked_off(STOP_RING));
        m.w(RCS + RING_HWS_PGA, self.hws.gtt);
        let _ = m.r(RCS + RING_HWS_PGA);
        let last = gen12::CSB_SIZE - 1;
        m.w(RCS + RING_CSB_PTR, 0xffff << 16 | last << 8 | last);
        let _ = m.r(RCS + RING_CSB_PTR);
        self.hws.set(gen12::CSB_WRITE_DW, last);
        for i in 0..gen12::CSB_SIZE as usize * 2 {
            self.hws.set(gen12::CSB_DW + i, !0);
        }
        clflush(&self.hws.mem, 0, PAGE);
        m.w(RCS + RING_CSB_PTR, 0xffff << 16 | last << 8 | last);
        let _ = m.r(RCS + RING_CSB_PTR);
        self.csb = last;
        self.idle = true;
    }

    pub fn new_ctx(&mut self) -> Option<usize> {
        let m = self.m;
        let image = self.gtt.alloc(&m, gen12::CTX_PAGES)?;
        let ring = self.gtt.alloc(&m, RING_PAGES)?;
        let mut c = Ctx { image, ring, vm: mem::Vm::new()?, tail: 0, needs_wa: true };
        c.init_image(0);
        self.ctxs.push(c);
        Some(self.ctxs.len() - 1)
    }

    /// Read the context status buffer: whether the engine went idle.
    pub fn poll(&mut self) -> bool {
        let write = self.hws.dw(gen12::CSB_WRITE_DW) & 0xf;
        while self.csb != write && write < gen12::CSB_SIZE {
            let next = (self.csb + 1) % gen12::CSB_SIZE;
            let at = gen12::CSB_DW + next as usize * 2;
            // The index can be seen before the entry is; i915's
            // wa_csb_read takes the registers' copy then.
            let hws = &self.hws;
            let fresh = wait(
                || {
                    clflush(&hws.mem, at * 4, 8);
                    hws.dw(at) & hws.dw(at + 1) != !0
                },
                1,
            );
            let (to, away) = if fresh {
                (hws.dw(at), hws.dw(at + 1))
            } else {
                self.from_registers += 1;
                let r = RCS + if next < 6 { RING_CSB + next * 8 } else { 0x3c0 + (next - 6) * 8 };
                (self.m.r(r), self.m.r(r + 4))
            };
            if self.events < 4 {
                println!("xegfx: status {next}: to {to:#x}, away from {away:#x}{}", if fresh { "" } else { " (registers)" });
            }
            self.events = self.events.saturating_add(1);
            self.idle = gen12::csb_idle(to);
            self.hws.set(at, !0);
            self.hws.set(at + 1, !0);
            clflush(&self.hws.mem, at * 4, 8);
            self.csb = next;
        }
        self.idle
    }

    fn passed(&self, seqno: u32) -> bool {
        self.hws.dw(SEQNO_DW).wrapping_sub(seqno) as i32 >= 0
    }

    /// Put `body` in the ring of context `id`, between an invalidation and
    /// a flush with a sequence number, and give the context to the engine.
    pub fn submit(&mut self, id: usize, body: &[u32]) -> Result<u32, Error> {
        if body.len() * 4 + 512 > RING_SIZE as usize {
            return Err(Error::TooBig);
        }
        if !self.poll() {
            return Err(Error::Busy);
        }
        let seqno = self.seqno.wrapping_add(1);
        let breadcrumb = self.hws.addr(SEQNO_DW);
        let c = &mut self.ctxs[id];
        // gen12_emit_flush_rcs, both halves.
        let data = PC_STORE_DATA_INDEX | PC_QW_WRITE | PC_CS_STALL;
        let flush = gen12::PC_TILE_CACHE_FLUSH
            | PC_RENDER_TARGET_CACHE_FLUSH
            | PC_DEPTH_CACHE_FLUSH
            | gen12::PC_DEPTH_STALL
            | PC_DC_FLUSH_ENABLE
            | PC_FLUSH_ENABLE
            | PC_CS_STALL;
        c.write(&gen12::pipe(gen12::PC0_HDC_FLUSH, flush | data, PPHWSP_SCRATCH_ADDR, 0));
        c.write(&[gen12::preparser(true)]);
        c.write(&gen12::pipe(
            0,
            data | gen12::PC_COMMAND_CACHE_INVALIDATE
                | PC_TLB_INVALIDATE
                | PC_INSTRUCTION_CACHE_INVALIDATE
                | PC_TEXTURE_CACHE_INVALIDATE
                | PC_VF_CACHE_INVALIDATE
                | PC_CONST_CACHE_INVALIDATE
                | PC_STATE_CACHE_INVALIDATE,
            PPHWSP_SCRATCH_ADDR,
            0,
        ));
        c.write(&gen12::aux_invalidate());
        c.write(&[gen12::preparser(false)]);
        if c.needs_wa {
            c.write(&gen12::context());
            c.needs_wa = false;
        }
        c.write(body);
        // gen12_emit_fini_breadcrumb_rcs
        c.write(&gen12::pipe(gen12::PC0_HDC_FLUSH, flush | PC_TLB_INVALIDATE | PC_FLUSH_L3, 0, 0));
        c.write(&gen12::pipe(0, PC_FLUSH_ENABLE | PC_CS_STALL | PC_QW_WRITE | PC_GLOBAL_GTT, breadcrumb, seqno));
        c.write(&[MI_USER_INTERRUPT, MI_ARB_ON_OFF | MI_ARB_ENABLE, MI_ARB_CHECK]);
        // The tail is in quadwords.
        if c.tail % 8 != 0 {
            c.write(&[MI_NOOP]);
        }
        clflush(&c.ring.mem, 0, RING_SIZE as usize);
        c.image.set(1024 + CTX_RING_TAIL, c.tail);
        clflush(&c.image.mem, PAGE + CTX_RING_TAIL * 4, 4);
        let desc = c.image.gtt | CTX_LEGACY_64B | CTX_VALID | CTX_PRIVILEGE | CTX_FORCE_RESTORE;
        self.seqno = seqno;
        self.active = id;
        self.idle = false;
        // Port 1 is empty; the context's ID in the descriptor's bits 47:37.
        let m = &self.m;
        m.w(RCS + gen12::SQ_CONTENTS + 8, 0);
        m.w(RCS + gen12::SQ_CONTENTS + 12, 0);
        m.w(RCS + gen12::SQ_CONTENTS, desc);
        m.w(RCS + gen12::SQ_CONTENTS + 4, (id as u32 + 1) << 5);
        m.w(RCS + gen12::EXECLIST_CONTROL, 1);
        Ok(seqno)
    }

    /// Submit and wait for the end, and for the engine to go idle.
    pub fn run(&mut self, id: usize, body: &[u32], ms: u64) -> Result<(), Error> {
        let seqno = self.submit(id, body)?;
        if !wait(|| self.passed(seqno), ms) {
            return Err(Error::Timeout);
        }
        if !wait(|| self.poll(), ms) { Err(Error::Timeout) } else { Ok(()) }
    }

    /// Reset the render engine and start it again, past everything
    /// submitted.
    pub fn reset_engine(&mut self) -> bool {
        let m = self.m;
        let ctl = m.r(RCS + RING_RESET_CTL);
        if ctl & RESET_CTL_CAT_ERROR != 0 {
            m.w(RCS + RING_RESET_CTL, masked_on(RESET_CTL_CAT_ERROR));
            wait(|| m.r(RCS + RING_RESET_CTL) & RESET_CTL_CAT_ERROR == 0, 2);
        } else if ctl & RESET_CTL_READY_TO_RESET == 0 {
            m.w(RCS + RING_RESET_CTL, masked_on(RESET_CTL_REQUEST_RESET));
            if !wait(|| m.r(RCS + RING_RESET_CTL) & RESET_CTL_READY_TO_RESET != 0, 2) {
                println!("xegfx: reset request not acknowledged ({:#x}); resetting anyway", m.r(RCS + RING_RESET_CTL));
            }
        }
        m.w(GDRST, GRDOM_RENDER);
        let ok = wait(|| m.r(GDRST) & GRDOM_RENDER == 0, 500);
        m.w(RCS + RING_RESET_CTL, masked_off(RESET_CTL_REQUEST_RESET));
        if !ok {
            println!("xegfx: the render engine's reset did not finish ({:#x})", m.r(GDRST));
            return false;
        }
        self.resets += 1;
        self.start_engine();
        self.hws.set(SEQNO_DW, self.seqno);
        let active = self.active;
        if let Some(c) = self.ctxs.get_mut(active) {
            let at = c.tail;
            c.init_image(at);
        }
        true
    }

    /// Whether a context's image was written back, for the log.
    pub fn describe(&self, id: usize) -> String {
        let c = &self.ctxs[id];
        let r = |i: usize| c.image.dw(1024 + i);
        alloc::format!(
            "context {id}: control {:#x} head {:#x} tail {:#x} start {:#x}; status buffer at {} of {}, entry 0 {:#x}:{:#x}; number {} of {}",
            r(CTX_CONTEXT_CONTROL),
            r(CTX_RING_HEAD),
            r(CTX_RING_TAIL),
            r(CTX_RING_START),
            self.csb,
            self.hws.dw(gen12::CSB_WRITE_DW),
            self.hws.dw(gen12::CSB_DW + 1),
            self.hws.dw(gen12::CSB_DW),
            self.hws.dw(SEQNO_DW),
            self.seqno
        )
    }
}
