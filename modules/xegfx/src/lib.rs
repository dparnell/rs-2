//! Intel Gen12 integrated graphics (Xe-LP: the Iris Xe of Alder Lake and
//! Raptor Lake laptops; docs/GPU.md, "Intel Gen12"): execlists, contexts
//! with address spaces of their own, interrupts, clock and sleep (`power`)
//! for the kernel's 3D class, which Mesa's iris and anv use; and the
//! display (`kms`, `lower`) for its display class. Requests go to the
//! engine one at a time; one that hangs or that the engine refuses ends in
//! a reset, and the context it came from takes no more.
//!
//! It starts by itself on the GPU it was tried on (a Zenbook's `8086:a7a0`).
//! On the others it knows it only looks, unless loaded with `/START`.
//! `/LOOK`, or `noxegfx` on the kernel's command line, leaves any GPU as the
//! firmware set it up; `/TEST` also runs the self-test, `/SHOW` has
//! colour bars on the lower screen, `/STRESS` moves a
//! cursor there and logs when its data runs out, `/PANELS` logs the
//! panels' EDID and DPCD and the firmware's table of them, `/PEEK=` logs
//! registers. Unloading puts the firmware's display back, resets the render
//! engine and restores the global GTT's entries.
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

mod class;
mod dp;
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
mod kms;
mod lower;
mod power;
mod selftest;

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, Ordering};

use regs::*;
use rs2_ddk::dma::Dma;
use rs2_ddk::sync::SpinLock;
use rs2_ddk::{pci, PciMatch};

rs2_ddk::module! {
    name: "Intel Gen12 graphics",
    init: init,
    pci: [PciMatch { vendor: 0x8086, device: PciMatch::ANY, class: 3, subclass: 0, progif: 0, class_mask: 1 }],
    probe: probe,
    exit: exit,
}

static START: AtomicBool = AtomicBool::new(false);
static LOOK: AtomicBool = AtomicBool::new(false);
static PANELS: AtomicBool = AtomicBool::new(false);
/// An ASUS machine, whose firmware has the second screen's power.
pub static ASUS: AtomicBool = AtomicBool::new(false);
static STRESS: AtomicBool = AtomicBool::new(false);
static SHOW: AtomicBool = AtomicBool::new(false);
static TEST: AtomicBool = AtomicBool::new(false);
static PEEK: SpinLock<Vec<(u32, u32)>> = SpinLock::new(Vec::new());
static GPU: SpinLock<Option<Gpu>> = SpinLock::new(None);

// Shared with the interrupt handler, which does not take GPU's lock.
static REGS: AtomicPtr<u8> = AtomicPtr::new(core::ptr::null_mut());
static HWS: AtomicPtr<u32> = AtomicPtr::new(core::ptr::null_mut());
static EVENT: os::Event = os::Event::new();
/// The banks' selectors serve one reader at a time.
static IRQ_LOCK: SpinLock<()> = SpinLock::new(());
/// The engine has a context submitted that has not gone idle.
static BUSY: AtomicBool = AtomicBool::new(false);
/// The engine reported an invalid instruction; it does not go on.
static FAILED: AtomicBool = AtomicBool::new(false);
/// The context status entry last read, and a flag for whoever reads them.
static CSB_READ: AtomicU32 = AtomicU32::new(0);
static CSB_LOCK: AtomicBool = AtomicBool::new(false);
static RESETTING: AtomicBool = AtomicBool::new(false);
static LAST_SUBMITTED: AtomicU32 = AtomicU32::new(0);

// Counted for the self-test.
pub static IRQS: AtomicU64 = AtomicU64::new(0);
pub static USER_IRQS: AtomicU64 = AtomicU64::new(0);
pub static SWITCH_IRQS: AtomicU64 = AtomicU64::new(0);
pub static ERROR_IRQS: AtomicU64 = AtomicU64::new(0);
pub static OTHER_IRQS: AtomicU64 = AtomicU64::new(0);
pub static BAD_IDENTITIES: AtomicU64 = AtomicU64::new(0);
pub static IDLE_EVENTS: AtomicU64 = AtomicU64::new(0);
/// Status entries taken from the registers.
pub static FROM_REGISTERS: AtomicU64 = AtomicU64::new(0);

/// When the last request was submitted (ms of uptime).
static SUBMITTED_AT: AtomicU64 = AtomicU64::new(0);

/// A request in the way of another for this long is a hang.
const HANG_MS: u64 = 2000;

fn init(args: &str) -> bool {
    let has = |w: &str| args.split_whitespace().any(|a| a.eq_ignore_ascii_case(w));
    TEST.store(has("/TEST"), Ordering::Relaxed);
    // /PEEK=60000+40,...: log registers (hexadecimal, bytes) as found.
    if let Some(l) = args.split_whitespace().find_map(|a| a.get(..6).filter(|p| p.eq_ignore_ascii_case("/PEEK=")).map(|_| &a[6..])) {
        *PEEK.lock() = l
            .split(',')
            .filter_map(|r| {
                let (at, n) = r.split_once('+').unwrap_or((r, "4"));
                let (at, n) = (u32::from_str_radix(at, 16).ok()?, u32::from_str_radix(n, 16).ok()?);
                (at % 4 == 0 && at < 0x1f_f000 && n <= 0x1000).then_some((at, n.div_ceil(4)))
            })
            .collect();
    }
    PANELS.store(has("/PANELS"), Ordering::Relaxed);
    let off = has("/LOOK") || has("/PANELS") || !PEEK.lock().is_empty() || rs2_ddk::kernel::cmdline_has("noxegfx");
    STRESS.store(has("/STRESS"), Ordering::Relaxed);
    SHOW.store(has("/SHOW") || has("/STRESS"), Ordering::Relaxed);
    START.store(has("/START") || has("/TEST") || has("/SHOW"), Ordering::Relaxed);
    LOOK.store(off, Ordering::Relaxed);
    true
}

const PAGE: usize = 4096;
const RING_PAGES: usize = 4;
const RING_SIZE: u32 = (RING_PAGES * PAGE) as u32;
const SEQNO_DW: usize = 0x80;
/// A context's register state: 13 pages.
const STATE_DWORDS: usize = (gen12::CTX_PAGES - 2) * 1024;
/// The part of the global GTT the driver uses: 16 MB at 3 GB.
const WINDOW: usize = (3 << 30) / PAGE;
const WINDOW_PAGES: usize = (16 << 20) / PAGE;
/// Frames for the display engine: 128 MB at 1 GB.
const SCAN: usize = (1 << 30) / PAGE;
const SCAN_PAGES: usize = (128 << 20) / PAGE;
/// A linear surface's alignment.
pub const SCAN_ALIGN: u32 = 256 << 10;
/// The display engine reads past a surface's end: scratch pages follow.
const SCAN_PAD: usize = 168;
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
    pages: usize,
}

impl Buffer {
    pub fn dw(&self, i: usize) -> u32 {
        unsafe { (self.mem.ptr(i * 4) as *const u32).read_volatile() }
    }
    pub fn set(&self, i: usize, v: u32) {
        unsafe { (self.mem.ptr(i * 4) as *mut u32).write_volatile(v) }
    }
    pub fn fill(&self, at: usize, v: &[u32]) {
        for (k, x) in v.iter().enumerate() {
            self.set(at + k, *x);
        }
        clflush(&self.mem, at * 4, v.len() * 4);
    }
    pub fn addr(&self, i: usize) -> u32 {
        self.gtt + (i * 4) as u32
    }
}

/// The driver's window of the global GTT: page ranges handed out first
/// fit and given back; free entries point at the scratch page. What the
/// window held before goes back when the driver does.
struct Gtt {
    gsm: *mut u64,
    /// Free ranges (first page, pages), in order.
    free: Vec<(usize, usize)>,
    before: Vec<u64>,
    /// The display engine's frames (first page, pages), in order.
    scans: Vec<(usize, usize)>,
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
        self.free = alloc::vec![(WINDOW, WINDOW_PAGES)];
    }

    fn alloc(&mut self, m: &Mmio, pages: usize) -> Option<Buffer> {
        let Some(i) = self.free.iter().position(|&(_, n)| n >= pages) else {
            println!("xegfx: GTT window full");
            return None;
        };
        let mem = Dma::new(pages * PAGE)?;
        let first = self.free[i].0;
        self.free[i] = (first + pages, self.free[i].1 - pages);
        if self.free[i].1 == 0 {
            self.free.remove(i);
        }
        self.write(m, (0..pages).map(|i| (first + i, mem.addr(i * PAGE) | 1)));
        Some(Buffer { mem, gtt: (first * PAGE) as u32, pages })
    }

    /// The GPU must be done with `b`.
    fn release(&mut self, m: &Mmio, b: Buffer) {
        let (first, n) = (b.gtt as usize / PAGE, b.pages);
        let sp = mem::scratch_page() | 1;
        self.write(m, (first..first + n).map(|i| (i, sp)));
        drop(b);
        let at = self.free.partition_point(|&(s, _)| s < first);
        self.free.insert(at, (first, n));
        if at + 1 < self.free.len() && first + n == self.free[at + 1].0 {
            self.free[at].1 += self.free.remove(at + 1).1;
        }
        if at > 0 && self.free[at - 1].0 + self.free[at - 1].1 == first {
            self.free[at - 1].1 += self.free.remove(at).1;
        }
    }

    /// Map a frame's pages for the display engine: their first GTT page.
    /// (What those entries held before was left over: nothing to keep.)
    fn map_scan(&mut self, m: &Mmio, pages: &[u64]) -> Option<usize> {
        let need = pages.len() + SCAN_PAD;
        let step = SCAN_ALIGN as usize / PAGE;
        let mut at = SCAN;
        for &(s, n) in &self.scans {
            if at + need <= s {
                break;
            }
            at = (s + n).next_multiple_of(step);
        }
        if at + need > SCAN + SCAN_PAGES {
            println!("xegfx: no room for a frame of {} pages in the GTT", pages.len());
            return None;
        }
        let sp = mem::scratch_page() | 1;
        self.write(m, pages.iter().map(|p| p | 1).chain(core::iter::repeat_n(sp, SCAN_PAD)).enumerate().map(|(i, v)| (at + i, v)));
        let i = self.scans.partition_point(|&(s, _)| s < at);
        self.scans.insert(i, (at, need));
        Some(at)
    }

    fn unmap_scan(&mut self, m: &Mmio, first: usize) {
        if let Some(i) = self.scans.iter().position(|&(s, _)| s == first) {
            let (s, n) = self.scans.remove(i);
            self.write(m, (s..s + n).map(|p| (p, 0)));
        }
    }

    fn free_pages(&self) -> usize {
        self.free.iter().map(|&(_, n)| n).sum()
    }

    fn give_back(&mut self, m: &Mmio) {
        while let Some(&(s, _)) = self.scans.first() {
            self.unmap_scan(m, s);
        }
        self.write(m, self.before.iter().enumerate().map(|(i, &v)| (WINDOW + i, v)));
    }
}

/// The kernel's context: privileged batches through the global GTT.
pub const KERNEL_CTX: u32 = 1;
/// The descriptor has 11 bits for the ID; 0x7ff says "idle".
const MAX_CTX_ID: u32 = 0x7fe;

struct Ctx {
    image: Buffer,
    ring: Buffer,
    /// Kept until the context is gone.
    vm: Arc<mem::Vm>,
    /// Ring tail (bytes).
    tail: u32,
    /// The context workarounds go in front of the next request.
    needs_wa: bool,
    /// It hung the GPU and takes no more.
    banned: bool,
    /// Its last request.
    last: u32,
}

impl Ctx {
    /// A fresh register state (i915's __lrc_init_regs): `default`, or,
    /// while there is none, nothing and not restored. The ring is empty at
    /// `at`.
    fn init_image(&mut self, default: &[u32], at: u32) {
        let set = |i: usize, v: u32| self.image.set(1024 + i, v);
        for i in 0..STATE_DWORDS {
            set(i, default.get(i).copied().unwrap_or(0));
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
        // An end here ends the restore as well: with a default state the
        // other registers follow.
        if default.is_empty() {
            set(i, MI_BATCH_BUFFER_END | 1);
        }
        let inhibit = if default.is_empty() { CTX_CTRL_RESTORE_INHIBIT } else { 0 };
        set(CTX_CONTEXT_CONTROL, masked_on(CTX_CTRL_INHIBIT_SYN_CTX_SWITCH) | CTX_CTRL_RESTORE_INHIBIT << 16 | inhibit);
        set(gen12::CTX_TIMESTAMP, 0);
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
        clflush(&self.image.mem, 0, PAGE + STATE_DWORDS * 4);
        self.tail = at;
        // (The default state has them.)
        self.needs_wa = default.is_empty();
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
    NoGpu,
    /// The engine did not go idle to take the request.
    Stuck,
    /// The request did not finish in time; the engine was reset.
    Hang,
    /// The engine refused an instruction of the request and was reset.
    BadCommand,
    /// The context hung the GPU before and takes no more requests.
    Banned,
    NoContext,
    NoMemory,
    /// More commands than the ring takes in one request.
    TooBig,
}

pub struct Gpu {
    m: Mmio,
    dev: pci::Device,
    gtt: Gtt,
    hws: Buffer,
    pub scratch: Buffer,
    ctxs: BTreeMap<u32, Ctx>,
    /// The register state a new context starts with: the kernel context's
    /// after its first request (i915's default state). Without it a context
    /// would start with what the one before it left in the registers.
    default: Vec<u32>,
    next_ctx: u32,
    seqno: u32,
    /// The context last submitted.
    active: u32,
    /// A dual subslice that is there, for the registers each has.
    subslice: u32,
    /// What the GPU is, for programs.
    info: rs2_ddk::GpuInfo,
    pub resets: u32,
    /// Workarounds that did not hold at the last start of the engine.
    pub not_holding: u32,
}

/// How many pages from `first` on the global GTT maps to stolen memory: the
/// firmware's framebuffer. (Only these are read. All million entries take
/// half a second, and KMOD LOAD comes here with interrupts off. Past the
/// framebuffer there is only what was left over.)
fn firmware_run(gtt: &Gtt, first: usize, pages: usize, stolen: u64, size: u64) -> usize {
    (first..pages)
        .take_while(|&i| {
            let e = gtt.entry(i);
            e & 1 != 0 && (stolen..stolen + size).contains(&(e & GTT_ADDR))
        })
        .count()
}

/// The firmware's table of the display's wiring (VBT), from the OpRegion.
fn firmware_table(d: &pci::Device) -> Vec<u8> {
    let at = d.read(0xfc) as u64;
    if at == 0 || at == 0xffff_ffff {
        return Vec::new();
    }
    let bytes = |at: u64, n: usize| -> Vec<u8> {
        let p = rs2_ddk::mmio_map(at & !0xfff, (n as u64 + (at & 0xfff)).next_multiple_of(4096));
        (0..n).map(|i| unsafe { p.add((at & 0xfff) as usize + i).read_volatile() }).collect()
    };
    let op = bytes(at, 0x2000);
    println!("xegfx: OpRegion at {at:#x}: {:?}, version {:x?}", core::str::from_utf8(&op[..16]), &op[20..24]);
    let rvda = u64::from_le_bytes(op[0x3ba..0x3c2].try_into().unwrap());
    let rvds = u32::from_le_bytes(op[0x3c2..0x3c6].try_into().unwrap()) as usize;
    if rvda != 0 && (1..0x10000).contains(&rvds) {
        // Relative to the OpRegion from version 2.1 on.
        return bytes(if rvda < 0x10_0000 { at + rvda } else { rvda }, rvds);
    }
    op[0x400..0x1c00].to_vec()
}

fn hex(name: &str, v: &[u8]) {
    for (i, c) in v.chunks(32).enumerate() {
        let mut s = alloc::string::String::new();
        for b in c {
            let _ = core::fmt::Write::write_fmt(&mut s, format_args!("{b:02x}"));
        }
        println!("xegfx: {name} {:04x} {s}", i * 32);
    }
}

fn probe(d: &pci::Device) -> bool {
    if d.vendor != 0x8086 || d.class != 3 || d.bus != 0 {
        return false;
    }
    if !known(d.device) {
        println!("xegfx: {:04x} at {} is not a Gen12 GPU this driver knows", d.device, d.bdf());
        return false;
    }
    if GPU.lock().is_some() || rs2_ddk::kernel::probe_later() {
        return false;
    }
    ASUS.store(d.read(0x2c) & 0xffff == 0x1043, Ordering::Relaxed);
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
    let mut gtt = Gtt { gsm: rs2_ddk::mmio_map(bar0 + (8 << 20), gsm_size) as *mut u64, free: Vec::new(), before: Vec::new(), scans: Vec::new() };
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
    let (mut clash, mut fw_bytes) = (false, 0);
    for p in 0..4u32 {
        if m.r(PLANE_CTL_1_A + p * 0x1000) & 1 << 31 == 0 {
            continue;
        }
        let first = m.r(PLANE_SURF_1_A + p * 0x1000) as usize / PAGE;
        let n = firmware_run(&gtt, first, pages, stolen, stolen_size);
        println!("xegfx: the firmware's picture: GTT pages {first:#x}-{:#x}, memory {:#x}", first + n, gtt.entry(first) & GTT_ADDR);
        clash |= first + n.max(1) > SCAN;
        if p == 0 {
            fw_bytes = (n * PAGE) as u64;
        }
    }
    if !forcewake(&m, true) {
        forcewake(&m, false);
        return false;
    }
    let dss = m.r(gen12::DSS_ENABLE) & 0x3f;
    // (One bit for two EUs, the same in each dual subslice.)
    let pairs = !m.r(gen12::EU_DISABLE) & 0xff;
    let eus = pairs.count_ones() * 2;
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
    for &(at, n) in PEEK.lock().iter() {
        for row in (0..n).step_by(8) {
            let v: Vec<u32> = (row..n.min(row + 8)).map(|i| m.r(at + i * 4)).collect();
            if v.iter().any(|x| *x != 0) {
                println!("xegfx: [{:x}] {v:x?}", at + row * 4);
            }
        }
    }
    if PANELS.load(Ordering::Relaxed) {
        hex("VBT", &firmware_table(d));
        for port in 0..2 {
            let was_off = dp::aux_power(&m, port, true);
            hex(if port == 0 { "DPCD A" } else { "DPCD B" }, &dp::read(&m, port, 0, 16).unwrap_or_else(|e| { println!("xegfx: DPCD: {e:#x}"); Vec::new() }));
            for (at, n) in [(0x10, 16), (0x100, 16), (0x200, 8), (0x600, 1), (0x700, 64), (0x2200, 16), (0x60, 16), (0x70, 4)] {
                println!("xegfx: port {port} DPCD {at:#x}: {:x?}", dp::read(&m, port, at, n));
            }
            hex(if port == 0 { "EDID A" } else { "EDID B" }, &dp::edid(&m, port).unwrap_or_else(|e| { println!("xegfx: EDID: {e:#x}"); Vec::new() }));
            if was_off {
                dp::aux_power(&m, port, false);
            }
        }
    }
    let tried = d.device == 0xa7a0;
    if !START.load(Ordering::Relaxed) && (!tried || LOOK.load(Ordering::Relaxed)) {
        forcewake(&m, false);
        println!("xegfx: only looked (/START runs the engine)");
        return true;
    }
    // (Counted from here on.)
    forcewake(&m, false);
    let awake = power::Awake::new(&m);
    if clash || dss == 0 || gtt.entry(WINDOW) & GTT_ADDR == bar2 {
        println!("xegfx: the firmware uses the driver's part of the GTT; left alone");
        power::sleep_now(&m);
        return false;
    }
    if !mem::init_scratch() {
        power::sleep_now(&m);
        return false;
    }
    d.enable();
    gtt.take(&m);
    let (Some(hws), Some(scratch)) = (gtt.alloc(&m, 1), gtt.alloc(&m, 1)) else {
        gtt.give_back(&m);
        power::sleep_now(&m);
        return false;
    };
    gen12::program_pat(&m);
    gen12::program_mocs(&m);
    let subslice = dss.trailing_zeros();
    let mut eu_mask = [[0u8; 4]; 3];
    for i in (0..12).filter(|i| dss & 1 << (i / 2) != 0) {
        let four = pairs >> (4 * (i % 2)) & 0xf;
        eu_mask[i / 4][i % 4] = (0..4).filter(|b| four & 1 << b != 0).fold(0, |v, b| v | 3 << (2 * b));
    }
    for w in gen12::gt(subslice) {
        w.apply(&m);
    }
    REGS.store(m.0, Ordering::Release);
    HWS.store(hws.mem.ptr(0) as *mut u32, Ordering::Release);
    let mut g = Gpu {
        m,
        dev: *d,
        gtt,
        hws,
        scratch,
        ctxs: BTreeMap::new(),
        default: Vec::new(),
        next_ctx: KERNEL_CTX,
        seqno: 0,
        active: 0,
        subslice,
        // (Four subslices of eight EUs are all GpuInfo has room for.)
        info: rs2_ddk::GpuInfo {
            device: d.device,
            rev: (d.read(8) & 0xff) as u8,
            slice_mask: 1,
            subslice_mask: dss as u8,
            max_subslices: 6,
            max_eus: 16,
            _reserved: 0,
            eu_mask,
            subslices: dss.count_ones(),
            eus: dss.count_ones() * eus,
            flags: 0,
            ggtt_size: pages as u64 * PAGE as u64,
            timestamp_hz: gen12::timestamp_hz(&m),
        },
        resets: 0,
        not_holding: 0,
    };
    g.start_engine();
    let kernel = mem::Vm::new().and_then(|vm| g.new_ctx(vm));
    *GPU.lock() = Some(g);
    if kernel != Some(KERNEL_CTX) {
        println!("xegfx: no memory for the kernel's context");
        exit();
        return false;
    }
    setup_irq(d, &m);
    power::start_clock(&m);
    power::start_rc6(&m);
    // (By its end the context's state has been saved.)
    let r = run(KERNEL_CTX, &[], 500);
    if r.is_err() || !wait_engine(100, || !BUSY.load(Ordering::Acquire)) {
        println!("xegfx: the first request: {r:?}");
        dump(&m, "after it");
        exit();
        return false;
    }
    with(|g| g.default = (0..STATE_DWORDS).map(|i| g.ctxs[&KERNEL_CTX].image.dw(1024 + i)).collect());
    drop(awake);
    if let Some(fb) = rs2_ddk::kernel::framebuffer() {
        if fb.base == bar2 + (m.r(PLANE_SURF_1_A) & !0xfff) as u64 && kms::init(m, &fb, fw_bytes) {
            with(|g| g.info.flags |= rs2_ddk::GPU_FLIP);
        }
    }
    if TEST.load(Ordering::Relaxed) {
        // In a thread: KMOD LOAD is a system call, which runs with
        // interrupts off until it sleeps.
        static TESTED: AtomicBool = AtomicBool::new(false);
        if rs2_ddk::thread::spawn("xegfx-test", || {
            selftest::run_all();
            TESTED.store(true, Ordering::Release);
        }) {
            while !TESTED.load(Ordering::Acquire) {
                os::sleep_ms(5);
            }
        }
    }
    if SHOW.load(Ordering::Relaxed) {
        selftest::show();
    }
    if STRESS.load(Ordering::Relaxed) {
        rs2_ddk::thread::spawn("xegfx-stress", selftest::stress);
    }
    if kms::present() && !rs2_ddk::display::register(kms::Display) {
        println!("xegfx: another display driver runs; the cursor is not this one's");
    }
    if !rs2_ddk::gpu::register(class::Xe) {
        println!("xegfx: programs use another GPU");
    }
    true
}

fn exit() {
    kms::exit();
    lower::exit();
    if let Some(m) = regs() {
        // The kernel takes the handler away after this.
        m.w(gen12::MASTER, 0);
        m.w(gen12::RENDER_COPY_ENABLE, 0);
        m.w(gen12::RENDER_MASK, !0);
        let _ = m.r(gen12::MASTER);
    }
    let Some(mut g) = GPU.lock().take() else { return };
    let m = g.m;
    power::stop(&m);
    let awake = power::Awake::new(&m);
    g.reset_engine();
    REGS.store(core::ptr::null_mut(), Ordering::Release);
    HWS.store(core::ptr::null_mut(), Ordering::Release);
    // (A handler that is under way still has both.)
    drop(IRQ_LOCK.lock());
    while CSB_LOCK.load(Ordering::Acquire) {
        core::hint::spin_loop();
    }
    EVENT.close();
    set_clock(&m, false);
    // (Before its memory goes.)
    m.w(RCS + RING_HWS_PGA, 0);
    let _ = m.r(RCS + RING_HWS_PGA);
    g.gtt.give_back(&m);
    drop(awake);
    power::sleep_now(&m);
    let d = g.dev;
    drop(g);
    println!("xegfx: {} stopped after {} interrupts", d.bdf(), IRQS.load(Ordering::Relaxed));
}

fn regs() -> Option<Mmio> {
    let p = REGS.load(Ordering::Acquire);
    (!p.is_null()).then_some(Mmio(p))
}

/// Only the render engine's interrupts, by MSI (gen11_irq_reset,
/// gen11_gt_irq_postinstall).
fn setup_irq(d: &pci::Device, m: &Mmio) {
    m.w(gen12::MASTER, 0);
    m.w(gen12::DISPLAY_INT, 0);
    for r in gen12::MISC_IMR {
        m.w(r, !0);
        m.w(r + 8, 0);
        m.w(r + 4, !0);
        m.w(r + 4, !0);
    }
    for r in gen12::OTHER_ENABLES {
        m.w(r, 0);
    }
    for r in gen12::OTHER_MASKS {
        m.w(r, !0);
    }
    match rs2_ddk::irq::setup(d, rs2_ddk::IRQ_WANT_MSI, irq_handler, 0) {
        Some(i) => {
            EVENT.arm();
            println!("xegfx: interrupts by MSI, number {:#x}", i.number);
        }
        None => println!("xegfx: no MSI; requests are polled"),
    }
    m.w(gen12::RENDER_COPY_ENABLE, ENGINE_IRQS << 16);
    m.w(gen12::RENDER_MASK, !(ENGINE_IRQS << 16));
    m.w(gen12::MASTER, gen12::MASTER_ENABLE);
    let _ = m.r(gen12::MASTER);
}

unsafe extern "C" fn irq_handler(_ctx: usize) {
    let Some(m) = regs() else { return };
    IRQS.fetch_add(1, Ordering::Relaxed);
    let mut switched = false;
    {
        let _one = IRQ_LOCK.lock();
        m.w(gen12::MASTER, 0);
        let master = m.r(gen12::MASTER);
        for n in 0..2 {
            if master & 1 << n == 0 {
                continue;
            }
            let bank = m.r(gen12::bank(n));
            for bit in (0..32).filter(|b| bank & 1 << b != 0) {
                m.w(gen12::selector(n), 1 << bit);
                let mut id = 0;
                // i915 waits 100 us at most.
                let t0 = os::rdtsc();
                while os::rdtsc().wrapping_sub(t0) < os::tsc_per_ms() / 10 {
                    id = m.r(gen12::identity(n));
                    if id & gen12::IDENTITY_VALID != 0 {
                        break;
                    }
                }
                if id & gen12::IDENTITY_VALID == 0 {
                    BAD_IDENTITIES.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                m.w(gen12::identity(n), gen12::IDENTITY_VALID);
                if !gen12::is_render(id) {
                    OTHER_IRQS.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                if id & USER_INTERRUPT != 0 {
                    USER_IRQS.fetch_add(1, Ordering::Relaxed);
                }
                if id & CONTEXT_SWITCH_INTERRUPT != 0 {
                    SWITCH_IRQS.fetch_add(1, Ordering::Relaxed);
                    switched = true;
                }
                if id & CS_MASTER_ERROR_INTERRUPT != 0 {
                    ERROR_IRQS.fetch_add(1, Ordering::Relaxed);
                    let e = m.r(RCS + RING_EIR);
                    if e & gen12::ERROR_INSTRUCTION != 0 {
                        // Hidden until the reset: it stays set.
                        m.w(RCS + gen12::RING_EMR, !0);
                        m.w(RCS + RING_EIR, e);
                        FAILED.store(true, Ordering::Release);
                    }
                }
            }
            // After the identities have been served.
            m.w(gen12::bank(n), bank);
        }
        m.w(gen12::MASTER, gen12::MASTER_ENABLE);
    }
    if switched {
        process_csb(1);
    }
    EVENT.signal();
}

/// Read new context status entries; a switch to "idle" means the engine
/// finished what was submitted. At most `passes` times over: an interrupt
/// handler that went on while entries came would hold its processor as long
/// as others keep the engine busy (and the clock tick with it).
fn process_csb(passes: u32) {
    for _ in 0..passes {
        let (Some(m), hws) = (regs(), HWS.load(Ordering::Acquire)) else { return };
        if hws.is_null() {
            return;
        }
        let dw = |i: usize| unsafe { hws.add(i) };
        let written = || unsafe { dw(gen12::CSB_WRITE_DW).read_volatile() } & 0xf;
        let mut rd = CSB_READ.load(Ordering::Acquire);
        if rd == written() || CSB_LOCK.swap(true, Ordering::Acquire) {
            return;
        }
        rd = CSB_READ.load(Ordering::Relaxed);
        let write = written();
        while rd != write && write < gen12::CSB_SIZE {
            rd = (rd + 1) % gen12::CSB_SIZE;
            let at = dw(gen12::CSB_DW + rd as usize * 2);
            let line = || unsafe {
                core::arch::x86_64::_mm_clflush(at as *const u8);
                core::arch::x86_64::_mm_mfence();
            };
            // The index can be seen before the entry is; i915's
            // wa_csb_read waits 10 us, then takes the registers' copy.
            let t0 = os::rdtsc();
            let to = loop {
                let (to, away) = unsafe { (at.read_volatile(), at.add(1).read_volatile()) };
                if to & away != !0 {
                    break to;
                }
                if os::rdtsc().wrapping_sub(t0) > os::tsc_per_ms() / 100 {
                    FROM_REGISTERS.fetch_add(1, Ordering::Relaxed);
                    break m.r(RCS + if rd < 6 { RING_CSB + rd * 8 } else { 0x3c0 + (rd - 6) * 8 });
                }
                line();
            };
            unsafe {
                at.write_volatile(!0);
                at.add(1).write_volatile(!0);
            }
            line();
            if gen12::csb_idle(to) {
                IDLE_EVENTS.fetch_add(1, Ordering::Relaxed);
                // (In this order: the next submission takes its own.)
                power::engine_idle();
                BUSY.store(false, Ordering::Release);
            }
        }
        CSB_READ.store(rd, Ordering::Release);
        CSB_LOCK.store(false, Ordering::Release);
        // Once more, in a thread: a handler that came meanwhile left its
        // entry to this call. A handler gets another interrupt for one that
        // came during its pass.
    }
}

fn last_done() -> u32 {
    let p = HWS.load(Ordering::Acquire);
    if p.is_null() { 0 } else { unsafe { p.add(SEQNO_DW).read_volatile() } }
}

fn passed(seqno: u32) -> bool {
    last_done().wrapping_sub(seqno) as i32 >= 0
}

fn pace() {
    if let Some(m) = regs() {
        let _ = m.r(RCS + RING_TAIL);
    }
}

/// Wait up to `ms` for `cond`, or for the engine to fail; whether `cond`
/// was seen to hold (it may not any more: other threads submit, too).
fn wait_engine(ms: u64, cond: impl Fn() -> bool) -> bool {
    let mut seen = false;
    if BUSY.load(Ordering::Acquire) {
        power::boost();
    }
    EVENT.wait(ms, pace, || {
        process_csb(8);
        seen = cond();
        seen || FAILED.load(Ordering::Acquire)
    });
    seen
}

/// Queue `body` in context `ctx`, once the engine is idle; its sequence
/// number.
pub fn submit(ctx: u32, body: &[u32]) -> Result<u32, Error> {
    let mut reset_once = false;
    loop {
        let in_the_way = LAST_SUBMITTED.load(Ordering::Acquire);
        if !wait_engine(HANG_MS, || !BUSY.load(Ordering::Acquire)) {
            // The request in the way hung (or its waiter resets already).
            if RESETTING.load(Ordering::Acquire) {
                os::sleep_ms(1);
                continue;
            }
            if regs().is_none() {
                return Err(Error::NoGpu);
            }
            // Others got their turns: nothing hangs.
            if LAST_SUBMITTED.load(Ordering::Acquire) != in_the_way {
                continue;
            }
            if reset_once {
                return Err(Error::Stuck);
            }
            reset_once = true;
            println!("xegfx: request {in_the_way} is in the way");
            let _ = reset(in_the_way);
            continue;
        }
        let mut g = GPU.lock();
        let g = g.as_mut().ok_or(Error::NoGpu)?;
        if BUSY.load(Ordering::Acquire) {
            continue;
        }
        return g.submit_locked(ctx, body);
    }
}

/// Wait for request `seqno` of context `ctx`; after `ms` without it, or
/// when the engine refuses it, the engine is reset.
pub fn wait_seqno(ctx: u32, seqno: u32, ms: u64) -> Result<(), Error> {
    if wait_engine(ms, || passed(seqno)) {
        // (A reset by someone else counts it as done, too.)
        return if ctx != KERNEL_CTX && context_banned(ctx) == Some(true) { Err(Error::Hang) } else { Ok(()) };
    }
    let bad = FAILED.load(Ordering::Acquire);
    println!("xegfx: request {seqno} of context {ctx} {}", if bad { "has a bad command" } else { "did not finish in time" });
    reset(seqno)?;
    Err(if bad { Error::BadCommand } else { Error::Hang })
}

/// Run `body` in context `ctx` and wait for it.
pub fn run(ctx: u32, body: &[u32], ms: u64) -> Result<(), Error> {
    wait_seqno(ctx, submit(ctx, body)?, ms)
}

/// The commands that run the batch at `va` of the context's address space,
/// unprivileged.
pub fn bb_start(va: u64) -> [u32; 6] {
    [MI_ARB_ON_OFF | MI_ARB_ENABLE, MI_BATCH_BUFFER_START | MI_BB_PPGTT, va as u32, (va >> 32) as u32, MI_ARB_ON_OFF, MI_NOOP]
}

pub fn exec(ctx: u32, va: u64, ms: u64) -> Result<(), Error> {
    run(ctx, &bb_start(va), ms)
}

/// Reset the render engine for the sake of request `seqno`, unless that is
/// done by now and the engine free or busy with another.
fn reset(seqno: u32) -> Result<(), Error> {
    if RESETTING.swap(true, Ordering::AcqRel) {
        // Someone else's reset is this one.
        while RESETTING.load(Ordering::Acquire) {
            os::sleep_ms(1);
        }
        return Ok(());
    }
    let r = match GPU.lock().as_mut() {
        None => Err(Error::NoGpu),
        Some(g) if passed(seqno) && !(BUSY.load(Ordering::Acquire) && g.seqno == seqno) => Ok(()),
        Some(g) => if g.reset_engine() { Ok(()) } else { Err(Error::Stuck) },
    };
    RESETTING.store(false, Ordering::Release);
    EVENT.signal();
    r
}

/// A context whose batches run in address space `vm`.
pub fn context_create(vm: Arc<mem::Vm>) -> Result<u32, Error> {
    GPU.lock().as_mut().ok_or(Error::NoGpu)?.new_ctx(vm).ok_or(Error::NoMemory)
}

/// Destroy context `ctx` once its last request is done and the engine has
/// switched away from it.
pub fn context_destroy(ctx: u32) -> Result<(), Error> {
    if ctx == KERNEL_CTX {
        return Err(Error::NoContext);
    }
    loop {
        let last = with(|g| g.ctxs.get(&ctx).map(|c| c.last)).ok_or(Error::NoGpu)?.ok_or(Error::NoContext)?;
        if !passed(last) {
            let _ = wait_seqno(ctx, last, 1000);
        }
        let away = || !BUSY.load(Ordering::Acquire) || with(|g| g.active != ctx).unwrap_or(true);
        if !wait_engine(1000, away) {
            return Err(Error::Stuck);
        }
        let mut g = GPU.lock();
        let g = g.as_mut().ok_or(Error::NoGpu)?;
        if g.active == ctx && BUSY.load(Ordering::Acquire) {
            continue;
        }
        let m = g.m;
        let c = g.ctxs.remove(&ctx).ok_or(Error::NoContext)?;
        g.gtt.release(&m, c.image);
        g.gtt.release(&m, c.ring);
        return Ok(());
    }
}

/// Whether context `ctx` was banned for hanging the GPU.
pub fn context_banned(ctx: u32) -> Option<bool> {
    with(|g| g.ctxs.get(&ctx).map(|c| c.banned)).flatten()
}

/// Run `f` with the driver state.
pub fn with<R>(f: impl FnOnce(&mut Gpu) -> R) -> Option<R> {
    GPU.lock().as_mut().map(f)
}

/// The render engine's timestamp, the lower half.
pub fn timestamp(m: &Mmio) -> u32 {
    let _awake = power::Awake::new(m);
    m.r(RCS + RING_TIMESTAMP)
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
        }
        let list = gen12::gt(self.subslice).into_iter().chain(gen12::engine());
        self.not_holding = 0;
        for w in list.filter(|w| w.reg != gen12::MISCCPCTL && !w.holds(&m)) {
            println!("xegfx: register {:#x} did not take its workaround ({:#x})", w.reg, m.r(w.reg));
            self.not_holding += 1;
        }
        for (i, r) in gen12::open_registers().into_iter().enumerate() {
            m.w(RCS + gen12::NONPRIV + i as u32 * 4, r);
        }
        gen12::program_l3_mocs(&m);
        m.w(RCS + RING_IMR, !ENGINE_IRQS);
        m.w(RCS + RING_HWSTAM, !0);
        m.w(RCS + RING_MODE, masked_on(gen12::MODE_NO_LEGACY));
        m.w(RCS + RING_MI_MODE, masked_off(STOP_RING));
        m.w(RCS + RING_HWS_PGA, self.hws.gtt);
        let _ = m.r(RCS + RING_HWS_PGA);
        // Invalid instructions are reported; nothing else is (i915's
        // enable_error_interrupt).
        m.w(RCS + gen12::RING_EMR, !0);
        m.w(RCS + RING_EIR, !0);
        m.w(RCS + gen12::RING_EMR, !gen12::ERROR_INSTRUCTION);
        while CSB_LOCK.swap(true, Ordering::Acquire) {
            core::hint::spin_loop();
        }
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
        CSB_READ.store(last, Ordering::Release);
        FAILED.store(false, Ordering::Release);
        BUSY.store(false, Ordering::Release);
        CSB_LOCK.store(false, Ordering::Release);
    }

    fn new_ctx(&mut self, vm: Arc<mem::Vm>) -> Option<u32> {
        if self.ctxs.len() as u32 >= MAX_CTX_ID {
            return None;
        }
        while self.ctxs.contains_key(&self.next_ctx) {
            self.next_ctx = if self.next_ctx >= MAX_CTX_ID { KERNEL_CTX + 1 } else { self.next_ctx + 1 };
        }
        let m = self.m;
        let image = self.gtt.alloc(&m, gen12::CTX_PAGES)?;
        let Some(ring) = self.gtt.alloc(&m, RING_PAGES) else {
            self.gtt.release(&m, image);
            return None;
        };
        let mut c = Ctx { image, ring, vm, tail: 0, needs_wa: true, banned: false, last: self.seqno };
        c.init_image(&self.default, 0);
        let id = self.next_ctx;
        self.ctxs.insert(id, c);
        // The next one gets another number, so that a stale one shows.
        self.next_ctx = if id >= MAX_CTX_ID { KERNEL_CTX + 1 } else { id + 1 };
        Some(id)
    }

    pub fn alloc(&mut self, pages: usize) -> Option<Buffer> {
        let m = self.m;
        self.gtt.alloc(&m, pages)
    }
    /// Give back a buffer from `alloc`; the GPU must be done with it.
    pub fn release(&mut self, b: Buffer) {
        let m = self.m;
        self.gtt.release(&m, b)
    }
    pub fn map_scanout(&mut self, pages: &[u64]) -> Option<u32> {
        let m = self.m;
        self.gtt.map_scan(&m, pages).map(|p| (p * PAGE) as u32)
    }
    /// The display must no longer read them.
    pub fn unmap_scanout(&mut self, gtt: u32) {
        let m = self.m;
        self.gtt.unmap_scan(&m, gtt as usize / PAGE);
    }
    pub fn mmio(&self) -> Mmio {
        self.m
    }
    pub fn gtt_free_pages(&self) -> usize {
        self.gtt.free_pages()
    }
    pub fn contexts(&self) -> usize {
        self.ctxs.len()
    }

    /// Put `body` in the ring of context `id`, between an invalidation and
    /// a flush with a sequence number, and give the context to the engine,
    /// which must be idle.
    fn submit_locked(&mut self, id: u32, body: &[u32]) -> Result<u32, Error> {
        if body.len() * 4 + 512 > RING_SIZE as usize {
            return Err(Error::TooBig);
        }
        let seqno = self.seqno.wrapping_add(1);
        let breadcrumb = self.hws.addr(SEQNO_DW);
        let c = self.ctxs.get_mut(&id).ok_or(Error::NoContext)?;
        if c.banned {
            return Err(Error::Banned);
        }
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
            c.write(&gen12::context_lri());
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
        c.last = seqno;
        self.seqno = seqno;
        self.active = id;
        SUBMITTED_AT.store(os::uptime_ms(), Ordering::Relaxed);
        LAST_SUBMITTED.store(seqno, Ordering::Release);
        power::engine_busy(&self.m);
        BUSY.store(true, Ordering::Release);
        // Port 1 is empty; the context's ID in the descriptor's bits 47:37.
        let m = &self.m;
        m.w(RCS + gen12::SQ_CONTENTS + 8, 0);
        m.w(RCS + gen12::SQ_CONTENTS + 12, 0);
        m.w(RCS + gen12::SQ_CONTENTS, desc);
        m.w(RCS + gen12::SQ_CONTENTS + 4, id << 5);
        m.w(RCS + gen12::EXECLIST_CONTROL, 1);
        Ok(seqno)
    }

    /// Reset the render engine and start it again, past everything
    /// submitted.
    fn reset_engine(&mut self) -> bool {
        let m = self.m;
        let _awake = power::Awake::new(&m);
        power::engine_idle();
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
        let ok = wait(|| m.r(GDRST) & GRDOM_RENDER == 0, 50);
        m.w(RCS + RING_RESET_CTL, masked_off(RESET_CTL_REQUEST_RESET));
        if !ok {
            println!("xegfx: the render engine's reset did not finish ({:#x})", m.r(GDRST));
            return false;
        }
        self.resets += 1;
        // The active context's state was not saved: it starts again past
        // the request. A program's context that hung takes no more.
        let (active, seqno) = (self.active, self.seqno);
        if let Some(c) = self.ctxs.get_mut(&active) {
            let at = c.tail;
            c.init_image(&self.default, at);
            if active != KERNEL_CTX && !passed(seqno) {
                c.banned = true;
                println!("xegfx: context {active} hung the GPU; banned");
            }
        }
        // Everything submitted counts as done, and the engine is free.
        self.hws.set(SEQNO_DW, seqno);
        self.start_engine();
        true
    }
}
