//! Intel integrated graphics, Gen9 (Skylake, Kaby Lake, Coffee Lake):
//! the Surface Pro 4's HD 515/520/Iris 540. The native GPU driver
//! (docs/GPU.md, "Intel Gen9"), stages 2 and 3: the render engine runs
//! requests from the kernel's context and from contexts with their own
//! address spaces (mem.rs: buffer objects and 48-bit PPGTTs).
//!
//! The probe wakes the GPU (counted forcewake, RC6 when idle), applies the Gen9 GT
//! and engine workarounds, enables execlists and the engine's interrupts
//! (MSI) and builds a logical ring context for the kernel. Other contexts
//! each have an address space (`mem::Vm`); their batches run unprivileged
//! from it. Each request
//! is a cache invalidation, the caller's commands, a flush and a
//! breadcrumb (a sequence number written to the status page) followed by
//! a user interrupt. Requests go to the hardware one at a time: the next
//! is submitted once the context status buffer says the engine went
//! idle. A request that does not finish is treated as a hang: the render
//! engine is reset, its workarounds reapplied and the guilty context
//! rebuilt past the request; a program's context that hung is banned.
//!
//! The display engine (kms.rs) takes over the firmware's pipe and
//! plane: mode changes, a hardware cursor and page flips. With `igfxtest`
//! on the kernel command line a kernel thread runs the self-test
//! (selftest.rs) once interrupts are up.
//!
//! A loadable kernel module, `IGFX.KMD` (docs/MODULES.md): the render
//! engine is the DDK's GPU class (the kernel's i915 interface,
//! `api::gpu_i915`, calls it), the display its display class. It cannot
//! be unloaded (programs' GPU contexts and the screen depend on it);
//! `rs2nomod=IGFX.KMD` or `noigfx` leaves the GPU to the firmware.
//!
//! Layout and register numbers follow Linux's i915 (intel_lrc.c,
//! intel_execlists_submission.c, gen8_engine_cs.c, intel_reset.c,
//! intel_uncore.c, intel_ggtt.c, intel_workarounds.c).

#![no_std]

extern crate alloc;

/// A line in the kernel log.
macro_rules! println {
    ($($arg:tt)*) => { rs2_ddk::log!($($arg)*) };
}
pub(crate) use println;

pub mod kms;
pub mod mem;
mod os;
pub mod regs;
mod selftest;
pub mod wa;

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicPtr, AtomicU32, AtomicU64, AtomicU8, Ordering};

use os::Event;
use regs::*;
use rs2_ddk::dma::Dma;
use rs2_ddk::sync::SpinLock;
use rs2_ddk::{pci, PciMatch};

rs2_ddk::module! {
    name: "Intel Gen9 graphics",
    init: init,
    pci: [PciMatch { vendor: 0x8086, device: PciMatch::ANY, class: 3, subclass: 0, progif: 0, class_mask: 1 }],
    probe: probe,
}

/// `igfxmemtest`: the page table code on the CPU alone, at load (no GPU
/// needed).
fn init(_args: &str) -> bool {
    if os::cmdline_has("igfxmemtest") {
        mem::cpu_test();
    }
    true
}

const PAGE: usize = 4096;
const RING_PAGES: usize = 4;
const RING_SIZE: u32 = (RING_PAGES * PAGE) as u32;
/// Status page dword holding the last finished request's sequence number.
const SEQNO_DW: usize = 0x80;
/// How much of the global GTT (from the top) the driver uses.
const GTT_WINDOW: u64 = 64 << 20;
/// The first page of the scanout region of the global GTT (1 GB).
const SCAN_FIRST: u64 = (1 << 30) / PAGE as u64;
/// Display surfaces start on 256 KB (Skylake's linear surfaces).
const SCAN_ALIGN: u64 = (256 << 10) / PAGE as u64;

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

/// Memory the GPU sees through the global GTT.
pub struct Buffer {
    pub mem: Dma,
    pub gtt: u32,
    pub pages: usize,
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
    /// GTT address of dword `i`.
    pub fn addr(&self, i: usize) -> u32 {
        self.gtt + (i * 4) as u32
    }
}

fn clflush(mem: &Dma, off: usize, len: usize) {
    let start = off & !63;
    for o in (start..off + len).step_by(64) {
        unsafe { core::arch::x86_64::_mm_clflush(mem.ptr(o)) };
    }
    unsafe { core::arch::x86_64::_mm_mfence() };
}

/// The driver's window at the top of the global GTT: page ranges handed
/// out first fit and given back; free entries point at the scratch page.
struct Gtt {
    gsm: *mut u64,
    /// Free ranges (first page, pages), in order.
    free: Vec<(u64, u64)>,
}

unsafe impl Send for Gtt {}

fn flush_gtt(m: &Mmio) {
    m.w(GFX_FLSH_CNTL, 1);
    let _ = m.r(GFX_FLSH_CNTL);
}

impl Gtt {
    fn alloc(&mut self, m: &Mmio, pages: usize) -> Option<Buffer> {
        let n = pages as u64;
        let Some(i) = self.free.iter().position(|&(_, len)| len >= n) else {
            crate::println!("igfx: GTT window full");
            return None;
        };
        let mem = Dma::new(pages * PAGE)?;
        let first = self.free[i].0;
        if self.free[i].1 == n {
            self.free.remove(i);
        } else {
            self.free[i] = (first + n, self.free[i].1 - n);
        }
        for i in 0..pages {
            unsafe { self.gsm.add(first as usize + i).write_volatile(mem.addr(i * PAGE) | 1) };
        }
        flush_gtt(m);
        Some(Buffer { mem, gtt: (first * PAGE as u64) as u32, pages })
    }

    /// Give `b` back. The GPU must be done with it.
    fn release(&mut self, m: &Mmio, b: Buffer) {
        let first = b.gtt as u64 / PAGE as u64;
        let n = b.pages as u64;
        let sp = mem::scratch_page() | 1;
        for i in 0..n {
            unsafe { self.gsm.add((first + i) as usize).write_volatile(sp) };
        }
        flush_gtt(m);
        drop(b);
        self.give_back(first, n);
    }

    /// Map the physical pages `pages` at a free range that starts on an
    /// `align`-page boundary; its first page.
    fn map(&mut self, m: &Mmio, pages: &[u64], align: u64) -> Option<u64> {
        let n = pages.len() as u64;
        let (i, start) = self.free.iter().enumerate().find_map(|(i, &(s, len))| {
            let a = s.next_multiple_of(align);
            (a + n <= s + len).then_some((i, a))
        })?;
        let (s, len) = self.free.remove(i);
        if start + n < s + len {
            self.free.insert(i, (start + n, s + len - start - n));
        }
        if start > s {
            self.free.insert(i, (s, start - s));
        }
        for (k, &p) in pages.iter().enumerate() {
            unsafe { self.gsm.add(start as usize + k).write_volatile(p | 1) };
        }
        flush_gtt(m);
        Some(start)
    }

    /// Undo [`map`]: the entries point at the scratch page again.
    fn unmap(&mut self, m: &Mmio, first: u64, n: u64) {
        let sp = mem::scratch_page() | 1;
        for i in 0..n {
            unsafe { self.gsm.add((first + i) as usize).write_volatile(sp) };
        }
        flush_gtt(m);
        self.give_back(first, n);
    }

    fn give_back(&mut self, first: u64, n: u64) {
        let at = self.free.partition_point(|&(s, _)| s < first);
        self.free.insert(at, (first, n));
        if at + 1 < self.free.len() && self.free[at].0 + self.free[at].1 == self.free[at + 1].0 {
            self.free[at].1 += self.free[at + 1].1;
            self.free.remove(at + 1);
        }
        if at > 0 && self.free[at - 1].0 + self.free[at - 1].1 == self.free[at].0 {
            self.free[at - 1].1 += self.free[at].1;
            self.free.remove(at);
        }
    }

    fn free_pages(&self) -> u64 {
        self.free.iter().map(|&(_, n)| n).sum()
    }
}

/// The kernel's context: privileged batches through the global GTT.
pub const KERNEL_CTX: u32 = 1;
/// Context IDs go in the descriptor's upper dword (21 bits on Gen9).
const MAX_CTX_ID: u32 = (1 << 20) - 1;

/// A logical ring context: its register state image, its ring and the
/// address space its batches run in.
struct Ctx {
    image: Buffer,
    ring: Buffer,
    vm: Arc<mem::Vm>,
    /// Ring tail (bytes).
    tail: u32,
    /// The next submission restores nothing (a fresh image).
    fresh: bool,
    /// The context workarounds go in front of the next request.
    needs_wa: bool,
    /// It hung the engine and takes no more requests.
    banned: bool,
    /// Sequence number of its last request.
    last: u32,
}

impl Ctx {
    /// A fresh register state (i915's __lrc_init_regs with restore
    /// inhibited), the ring empty at `at`. `indirect` is the indirect
    /// context batch's GTT address and size in cache lines.
    fn init_image(&mut self, indirect: u32, at: u32) {
        let image = &self.image;
        let regs = |i: usize| image.dw(1024 + i);
        let set = |i: usize, v: u32| image.set(1024 + i, v);
        for i in 0..1024 {
            set(i, 0);
        }
        let mut i = 0;
        for g in &RCS_LAYOUT {
            match g {
                Group::Skip(n) => i += n,
                Group::Lri(posted, list) => {
                    set(i, mi_lri(list.len() as u32) | if *posted { MI_LRI_FORCE_POSTED } else { 0 });
                    i += 1;
                    for r in list.iter() {
                        set(i, RCS + r);
                        i += 2;
                    }
                }
            }
        }
        set(i, MI_BATCH_BUFFER_END);
        set(
            CTX_CONTEXT_CONTROL,
            masked_on(CTX_CTRL_INHIBIT_SYN_CTX_SWITCH)
                | masked_off(CTX_CTRL_RESTORE_INHIBIT)
                | CTX_CTRL_RESTORE_INHIBIT
                | masked_off(CTX_CTRL_SAVE_INHIBIT | CTX_CTRL_RS_CTX_ENABLE),
        );
        let pml4 = self.vm.pml4();
        set(CTX_PDP0_UDW, (pml4 >> 32) as u32);
        set(CTX_PDP0_LDW, pml4 as u32);
        set(CTX_MI_MODE + 1, (regs(CTX_MI_MODE + 1) & !STOP_RING) | STOP_RING << 16);
        set(CTX_INDIRECT_PTR, indirect);
        set(CTX_INDIRECT_OFFSET, INDIRECT_CTX_OFFSET_DEFAULT << 6);
        set(CTX_RING_START, self.ring.gtt);
        set(CTX_RING_HEAD, at);
        set(CTX_RING_TAIL, at);
        set(CTX_RING_CTL, (RING_SIZE - PAGE as u32) | 1);
        clflush(&self.image.mem, 0, 2 * PAGE);
        self.tail = at;
        self.fresh = true;
        self.needs_wa = true;
    }

    fn ring_write(&mut self, dws: &[u32]) {
        for d in dws {
            let at = self.tail as usize / 4;
            self.ring.set(at, *d);
            unsafe { core::arch::x86_64::_mm_clflush(self.ring.mem.ptr(at * 4)) };
            self.tail = (self.tail + 4) % RING_SIZE;
        }
        unsafe { core::arch::x86_64::_mm_mfence() };
    }
}

pub struct Gpu {
    m: Mmio,
    pub part: wa::Part,
    pub info: Info,
    gtt: Gtt,
    /// Where buffer objects shown on the display are mapped (1 GB of the
    /// global GTT from 1 GB on: the display engine reads through it).
    scan: Gtt,
    hws: Buffer,
    pub scratch: Buffer,
    wa_bb: Buffer,
    wa_bb_bytes: u32,
    ctxs: BTreeMap<u32, Ctx>,
    next_ctx: u32,
    /// The context last submitted.
    active: u32,
    /// Last sequence number emitted.
    seqno: u32,
    pub resets: u32,
}

static GPU: SpinLock<Option<Gpu>> = SpinLock::new(None);

// Shared with the interrupt handler (no locks there).
static REGS: AtomicPtr<u8> = AtomicPtr::new(core::ptr::null_mut());
static HWS: AtomicPtr<u32> = AtomicPtr::new(core::ptr::null_mut());
static EVENT: Event = Event::new();
static VECTOR: AtomicU8 = AtomicU8::new(0);
/// The engine has a context submitted that has not gone idle.
static BUSY: AtomicBool = AtomicBool::new(false);
/// Last context status buffer entry read, and a flag for whoever reads it.
static CSB_READ: AtomicU32 = AtomicU32::new(CSB_ENTRIES - 1);
static CSB_LOCK: AtomicBool = AtomicBool::new(false);
pub static USER_IRQS: AtomicU64 = AtomicU64::new(0);
pub static SWITCH_IRQS: AtomicU64 = AtomicU64::new(0);
pub static ERROR_IRQS: AtomicU64 = AtomicU64::new(0);
pub static IDLE_EVENTS: AtomicU64 = AtomicU64::new(0);
/// A reset is under way: a request that hangs during it fails without
/// another reset.
static RESETTING: AtomicBool = AtomicBool::new(false);
/// The last request submitted and when (ms of uptime), for the hang
/// watchdog in [`wait_for`] and [`submit_to`].
static LAST_SUBMITTED: AtomicU32 = AtomicU32::new(0);
static SUBMITTED_AT: AtomicU64 = AtomicU64::new(0);
/// A request still running after this long is a hang.
pub const HANG_MS: u64 = 2000;

const GEN6_RPNSWREQ: u32 = 0xa008;
const GEN6_RP_INTERRUPT_LIMITS: u32 = 0xa014;
const GEN6_RPSTAT1: u32 = 0xa01c;
const GEN6_RP_STATE_CAP: u32 = 0x145998;

/// Timing counters (time-stamp counts) for [`take_stats`]: requests,
/// submit to idle, idle to the next submit when a submitter waited, and
/// idle to the return of a [`wait_for`] that slept.
static ST_REQS: AtomicU64 = AtomicU64::new(0);
static ST_BUSY: AtomicU64 = AtomicU64::new(0);
static ST_BUSY_MAX: AtomicU64 = AtomicU64::new(0);
static ST_SUBMIT_WAITS: AtomicU64 = AtomicU64::new(0);
static ST_SUBMIT_LAT: AtomicU64 = AtomicU64::new(0);
static ST_WAITS: AtomicU64 = AtomicU64::new(0);
static ST_WAIT_LAT: AtomicU64 = AtomicU64::new(0);
static SUBMIT_TSC: AtomicU64 = AtomicU64::new(0);
static ST_CAGF_MAX: AtomicU64 = AtomicU64::new(0);
static IDLE_TSC: AtomicU64 = AtomicU64::new(0);

fn tsc_us(t: u64) -> u64 {
    let per = crate::os::tsc_per_ms();
    if per == 0 { 0 } else { t * 1000 / per }
}

/// The request timing since the last call, and the GPU clock: current
/// (CAGF), requested, and the RP0/RP1/RPn limits, in MHz.
pub fn take_stats() -> alloc::string::String {
    let reqs = ST_REQS.swap(0, Ordering::Relaxed);
    let busy = ST_BUSY.swap(0, Ordering::Relaxed);
    let busy_max = ST_BUSY_MAX.swap(0, Ordering::Relaxed);
    let sw = ST_SUBMIT_WAITS.swap(0, Ordering::Relaxed);
    let sl = ST_SUBMIT_LAT.swap(0, Ordering::Relaxed);
    let ww = ST_WAITS.swap(0, Ordering::Relaxed);
    let wl = ST_WAIT_LAT.swap(0, Ordering::Relaxed);
    let cagf_max = ST_CAGF_MAX.swap(0, Ordering::Relaxed);
    let rps_ticks = ST_RPS_TICKS.swap(0, Ordering::Relaxed);
    let rps_freq = ST_RPS_FREQ_TICKS.swap(0, Ordering::Relaxed);
    let rps_changes = ST_RPS_CHANGES.swap(0, Ordering::Relaxed);
    let rps_boosts = ST_RPS_BOOSTS.swap(0, Ordering::Relaxed);
    let (cagf, req, cap, rc6, core) = match regs() {
        Some(m) => {
            let rc6 = m.r(GEN6_GT_GFX_RC6);
            let core = m.r(GEN6_GT_CORE_STATUS);
            let _fw = FwGuard::new(&m);
            (m.r(GEN6_RPSTAT1) >> 23, m.r(GEN6_RPNSWREQ) >> 23, m.r(GEN6_RP_STATE_CAP), rc6, core)
        }
        None => (0, 0, 0, 0, 0),
    };
    let rc6_us = rc6.wrapping_sub(RC6_LAST.swap(rc6, Ordering::Relaxed)) as u64 * 128 / 100;
    let wakes = ST_FW_WAKES.swap(0, Ordering::Relaxed);
    let parks = ST_PARKS.swap(0, Ordering::Relaxed);
    alloc::format!(
        "{reqs} requests, on the GPU {} us avg {} us max; {sw} submits waited, idle to submit {} us avg; {ww} waits slept, idle to wake {} us avg; GPU clock {} MHz, at most {} MHz when a request ended (asked {} MHz, {} MHz on average, {rps_changes} changes, {rps_boosts} boosts; RP0 {} RP1 {} RPn {} MHz); RC6 {} ms ({}), {wakes} wakes, {parks} parks, GT state {} when asked",
        tsc_us(busy) / reqs.max(1),
        tsc_us(busy_max),
        tsc_us(sl) / sw.max(1),
        tsc_us(wl) / ww.max(1),
        cagf * 50 / 3,
        cagf_max * 50 / 3,
        req * 50 / 3,
        rps_freq * 50 / 3 / rps_ticks.max(1),
        (cap & 0xff) * 50,
        (cap >> 8 & 0xff) * 50,
        (cap >> 16 & 0xff) * 50,
        rc6_us / 1000,
        if RC6_ON.load(Ordering::Relaxed) { "on" } else { "off" },
        core & 7
    )
}

fn regs() -> Option<Mmio> {
    let p = REGS.load(Ordering::Acquire);
    (!p.is_null()).then_some(Mmio(p))
}

/// Skylake, Kaby Lake, Amber Lake, Coffee Lake and Comet Lake GT: the
/// big-core Gen9 parts (not Broxton/Gemini Lake).
fn is_gen9(device: u16) -> bool {
    matches!(device >> 8, 0x19 | 0x59 | 0x87 | 0x3e | 0x9b) && device & 0xfff0 != 0x5a40 && device & 0xfff0 != 0x5a50
}

/// Intel graphics: a display controller of Intel's on bus 0.
pub fn is_igfx(d: &pci::Device) -> bool {
    d.vendor == 0x8086 && d.class == 3 && d.bus == 0
}

/// The module's probe: true when the driver runs the GPU.
fn probe(d: &pci::Device) -> bool {
    is_igfx(d) && start(d)
}

pub fn wait(mut f: impl FnMut() -> bool, ms: u64) -> bool {
    let start = crate::os::uptime_ms();
    let mut spins = 0u64;
    loop {
        if f() {
            return true;
        }
        spins += 1;
        // Bounded by spins too, in case the timer is not running yet.
        if crate::os::uptime_ms().saturating_sub(start) > ms || spins > ms * 200_000 {
            return false;
        }
        core::hint::spin_loop();
    }
}

fn forcewake(m: &Mmio) -> bool {
    let mut ok = true;
    for (name, req, ack) in FW_DOMAINS {
        if !wait(|| m.r(ack) & FORCEWAKE_KERNEL == 0, 50) {
            crate::println!("igfx: forcewake {name}: ack {:#x} did not clear", m.r(ack));
        }
        m.w(req, masked_on(FORCEWAKE_KERNEL));
    }
    for (name, _, ack) in FW_DOMAINS {
        if !wait(|| m.r(ack) & FORCEWAKE_KERNEL != 0, 50) {
            crate::println!("igfx: forcewake {name}: no ack ({:#x})", m.r(ack));
            ok = false;
        }
    }
    ok
}

fn release_forcewake(m: &Mmio) {
    for (_, req, _) in FW_DOMAINS {
        m.w(req, masked_off(FORCEWAKE_KERNEL));
    }
}

// ---- Forcewake and RC6 ----
//
// Forcewake is counted: a [`FwGuard`] holds it around register access,
// and the engine holds a reference from a submission until the context
// status buffer reports it idle. The hardware request is let go
// FW_IDLE_TICKS after the last reference, so the GT can sleep. RC6 is
// entered as i915 does on Gen9 (NEEDS_RC6_CTX_CORRUPTION_WA): never while
// the GT is busy (RC_CONTROL 0), and by software when it parks
// (intel_rc6_park: RC6 enabled without the hardware timers, target state
// RC6); waking it takes it out again (intel_rc6_unpark). Registers that
// need no forcewake: the interrupt banks (0x44000), the shadowed
// RPNSWREQ, the 0x138000 and 0x145000 PCU/MCHBAR mirrors, and the GTT.

struct Fw {
    count: u32,
    hw: bool,
    idle_at: u64,
}

static FW: SpinLock<Fw> = SpinLock::new(Fw { count: 0, hw: false, idle_at: 0 });
/// The engine's reference: taken at a submission, given back at idle.
static BUSY_FW: AtomicBool = AtomicBool::new(false);
static RC6_ON: AtomicBool = AtomicBool::new(false);
static ST_FW_WAKES: AtomicU64 = AtomicU64::new(0);
static ST_PARKS: AtomicU64 = AtomicU64::new(0);
static RC6_LAST: AtomicU32 = AtomicU32::new(0);
const FW_IDLE_TICKS: u64 = 2;

const GEN6_RC_CONTROL: u32 = 0xa090;
const GEN6_RC_STATE: u32 = 0xa094;
const GEN6_RC6_WAKE_RATE_LIMIT: u32 = 0xa09c;
const GEN6_RC_EVALUATION_INTERVAL: u32 = 0xa0a8;
const GEN6_RC_IDLE_HYSTERSIS: u32 = 0xa0ac;
const GEN6_RC_SLEEP: u32 = 0xa0b0;
const GEN6_RC6_THRESHOLD: u32 = 0xa0b8;
const GEN9_MEDIA_PG_IDLE_HYSTERESIS: u32 = 0xa0c4;
const GEN9_RENDER_PG_IDLE_HYSTERESIS: u32 = 0xa0c8;
const GEN9_PG_ENABLE: u32 = 0xa210;
const GUC_MAX_IDLE_COUNT: u32 = 0xc3e4;
const GEN6_GT_GFX_RC6: u32 = 0x13_8108;
const GEN6_GT_CORE_STATUS: u32 = 0x13_8060;
const RC_CTL_RC6_ENABLE: u32 = 1 << 18;
const RC_SW_TARGET_RC6: u32 = 4 << 16;
/// RCS, BCS, VCS, VECS.
const ENGINE_BASES: [u32; 4] = [0x2000, 0x2_2000, 0x1_2000, 0x1_a000];

fn fw_get(m: &Mmio) {
    let mut f = FW.lock();
    f.count += 1;
    if !f.hw {
        forcewake(m);
        f.hw = true;
        ST_FW_WAKES.fetch_add(1, Ordering::Relaxed);
        if RC6_ON.load(Ordering::Relaxed) {
            m.w(GEN6_RC_CONTROL, 0);
        }
    }
}

fn fw_put() {
    let mut f = FW.lock();
    f.count = f.count.saturating_sub(1);
    if f.count == 0 {
        f.idle_at = crate::os::ticks();
    }
}

/// Forcewake held while it lives.
pub(crate) struct FwGuard;

impl FwGuard {
    pub(crate) fn new(m: &Mmio) -> FwGuard {
        fw_get(m);
        FwGuard
    }
}

impl Drop for FwGuard {
    fn drop(&mut self) {
        fw_put();
    }
}

/// The engine went idle: its reference goes.
fn busy_fw_put() {
    if BUSY_FW.swap(false, Ordering::AcqRel) {
        fw_put();
    }
}

/// From the tick: let the GT sleep once nothing has needed it for a while.
fn fw_tick(m: &Mmio) {
    let mut f = FW.lock();
    if f.hw && f.count == 0 && crate::os::ticks().saturating_sub(f.idle_at) >= FW_IDLE_TICKS {
        if RC6_ON.load(Ordering::Relaxed) {
            m.w(GEN6_RC_CONTROL, RC_CTL_RC6_ENABLE);
            m.w(GEN6_RC_STATE, RC_SW_TARGET_RC6);
            ST_PARKS.fetch_add(1, Ordering::Relaxed);
        }
        release_forcewake(m);
        f.hw = false;
    }
}

/// i915's intel_rc6_enable with gen9_rc6_enable (forcewake held): the
/// thresholds, render and media power gating (WaRsDisableCoarsePowerGating
/// is for GT3/GT4 only), and RC6 left to [`fw_tick`]'s parking.
fn rc6_init(m: &Mmio) {
    if os::cmdline_has("igfxnorc6") {
        crate::println!("igfx: RC6 off (igfxnorc6)");
        return;
    }
    m.w(GEN6_RC_STATE, 0);
    m.w(GEN6_RC_CONTROL, 0);
    m.w(GEN6_RC6_WAKE_RATE_LIMIT, 54 << 16);
    m.w(GEN6_RC_EVALUATION_INTERVAL, 125_000);
    m.w(GEN6_RC_IDLE_HYSTERSIS, 25);
    for b in ENGINE_BASES {
        m.w(b + 0x54, 10);
    }
    m.w(GUC_MAX_IDLE_COUNT, 0xa);
    m.w(GEN6_RC_SLEEP, 0);
    m.w(GEN9_MEDIA_PG_IDLE_HYSTERESIS, 250);
    m.w(GEN9_RENDER_PG_IDLE_HYSTERESIS, 250);
    m.w(GEN6_RC6_THRESHOLD, 37_500);
    m.w(GEN9_PG_ENABLE, 3);
    RC6_LAST.store(m.r(GEN6_GT_GFX_RC6), Ordering::Relaxed);
    RC6_ON.store(true, Ordering::Release);
    crate::println!("igfx: RC6 on (entered when the GT parks)");
}

/// What the GPU is, for programs (Mesa's device info).
#[derive(Clone, Copy, Debug)]
pub struct Info {
    pub device: u16,
    pub rev: u8,
    pub slice_mask: u8,
    /// Enabled subslices (the same in each slice on Gen9).
    pub subslice_mask: u8,
    /// Enabled EUs per slice and subslice.
    pub eu_mask: [[u8; 4]; 3],
    pub subslices: u32,
    pub eus: u32,
    /// Bytes of global GTT.
    pub ggtt_size: u64,
}

/// Slices, subslices and EUs from the fuses.
fn eu_masks(m: &Mmio) -> (u8, u8, [[u8; 4]; 3]) {
    let fuse2 = m.r(FUSE2);
    let slices = ((fuse2 >> 25) & 7) as u8;
    let ss_mask = (!(fuse2 >> 20) & 0xf) as u8;
    let mut eu = [[0u8; 4]; 3];
    for s in 0..3 {
        if slices & 1 << s == 0 {
            continue;
        }
        let dis = m.r(EU_DISABLE0 + s as u32 * 4);
        for ss in 0..4 {
            if ss_mask & 1 << ss != 0 {
                eu[s][ss] = !((dis >> (ss * 8)) & 0xff) as u8;
            }
        }
    }
    (slices, ss_mask, eu)
}

/// Slice and subslice layout from the fuses: (slice, subslice) to steer
/// reads to, and the IZ hashing values.
fn topology(m: &Mmio) -> (u32, u32, [u32; 3], u32, u32) {
    let fuse2 = m.r(FUSE2);
    let slices = (fuse2 >> 25) & 7;
    let ss_dis = (fuse2 >> 20) & 0xf;
    let ss_mask = !ss_dis & 0xf;
    let slice = if slices == 0 { 0 } else { slices.trailing_zeros() };
    let subslice = if ss_mask == 0 { 0 } else { ss_mask.trailing_zeros() };
    let mut iz = [0u32; 3];
    let mut eus = 0;
    for s in 0..3 {
        if slices & 1 << s == 0 {
            continue;
        }
        let dis = m.r(EU_DISABLE0 + s * 4);
        let mut seven = 0u32;
        for ss in 0..4 {
            if ss_mask & 1 << ss == 0 {
                continue;
            }
            let n = 8 - ((dis >> (ss * 8)) & 0xff).count_ones();
            eus += n;
            if n == 7 {
                seven |= 1 << ss;
            }
        }
        if seven.count_ones() == 1 {
            iz[s as usize] = 3 - seven.trailing_zeros();
        }
    }
    (slice, subslice, iz, slices.count_ones() * ss_mask.count_ones(), eus)
}

fn start(d: &pci::Device) -> bool {
    let rev = (d.read(0x08) & 0xff) as u8;
    let ssid = d.read(0x2c);
    crate::println!(
        "igfx: Intel graphics {:04x} rev {:#x} (subsystem {:04x}:{:04x}) at {}",
        d.device,
        rev,
        ssid & 0xffff,
        ssid >> 16,
        d.bdf()
    );
    if !is_gen9(d.device) {
        crate::println!("igfx: not a Gen9 GPU; left to the firmware framebuffer");
        return false;
    }
    if crate::os::cmdline_has("noigfx") {
        crate::println!("igfx: noigfx: left to the firmware framebuffer");
        return false;
    }
    d.enable();
    let gmch = d.read16(GMCH_CTRL);
    let ggms = (gmch >> 6) & 3;
    let gsm_size: u64 = if ggms == 0 { 0 } else { (1u64 << ggms) << 20 };
    let gms = (gmch >> 8) as u64;
    let stolen = if gms < 0xf0 { gms * (32 << 20) } else { (gms - 0xf0 + 1) * (4 << 20) };
    let bdsm = (d.read(BDSM) & 0xfff0_0000) as u64;
    let (bar0, bar2) = (d.bar(0), d.bar(2));
    let ggtt_size = gsm_size / 8 * PAGE as u64;
    crate::println!(
        "igfx: registers {:#x}, aperture {:#x}, GTT {} KB ({} MB of addresses), stolen {} MB at {:#x}",
        bar0,
        bar2,
        gsm_size >> 10,
        ggtt_size >> 20,
        stolen >> 20,
        bdsm
    );
    if bar0 == 0 || gsm_size == 0 || ggtt_size < 2 * GTT_WINDOW {
        crate::println!("igfx: no register BAR or GTT");
        return false;
    }
    let m = Mmio(rs2_ddk::mmio_map(bar0, 2 << 20));
    let Some(fb) = rs2_ddk::kernel::framebuffer() else {
        println!("igfx: no framebuffer");
        return false;
    };
    crate::println!(
        "igfx: GOP framebuffer {:#x} ({}x{}); plane A: ctl {:#x} stride {:#x} size {:#x} surface {:#x}; pipe A {:#x}; power wells {:#x}",
        fb.base,
        fb.width,
        fb.height,
        m.r(PLANE_CTL_1_A),
        m.r(PLANE_STRIDE_1_A),
        m.r(PLANE_SIZE_1_A),
        m.r(PLANE_SURF_1_A),
        m.r(PIPESRC_A),
        m.r(PWR_WELL_CTL2)
    );
    let gsm = rs2_ddk::mmio_map(bar0 + (8 << 20), gsm_size) as *mut u64;
    // The firmware fills only the entries it uses (its framebuffer, in
    // stolen memory); the rest of the GTT holds whatever the memory held.
    let in_stolen = |p: u64| p & 1 != 0 && (p & 0x7f_ffff_f000) >= bdsm && (p & 0x7f_ffff_f000) < bdsm + stolen;
    // What it uses is the run of entries from the plane surface on; any
    // other entry that happens to look like a stolen page is garbage.
    let pte = |i: u64| unsafe { gsm.add(i as usize).read_volatile() };
    let first = (ggtt_size - GTT_WINDOW) / PAGE as u64;
    let end = ggtt_size / PAGE as u64;
    let surf = (m.r(PLANE_SURF_1_A) & !0xfff) as u64 / PAGE as u64;
    let fw_end = (surf..end).take_while(|&i| in_stolen(pte(i))).last().map_or(surf, |i| i + 1);
    let stray = (first..end).filter(|&i| in_stolen(pte(i))).count();
    crate::println!(
        "igfx: the firmware maps GTT pages {:#x}-{:#x}; {} stray entries in the driver's window",
        surf,
        fw_end,
        stray
    );
    if fw_end > first {
        crate::println!("igfx: the firmware uses the top of the GTT; leaving the GPU alone");
        return false;
    }
    if !forcewake(&m) {
        crate::println!("igfx: the GPU did not wake; leaving it alone");
        release_forcewake(&m);
        return false;
    }
    {
        let mut f = FW.lock();
        f.hw = true;
        f.count = 1;
    }
    let cap = m.r(RP_STATE_CAP);
    let (slice, subslice, iz_hash, subslices, eus) = topology(&m);
    crate::println!(
        "igfx: awake. {} subslices, {} EUs (fuse2 {:#x}); RP0 {} RP1 {} RPn {} MHz; RC control {:#x}; PAT {:#x}:{:#x}",
        subslices,
        eus,
        m.r(FUSE2),
        (cap & 0xff) * 50,
        (cap >> 8 & 0xff) * 50,
        (cap >> 16 & 0xff) * 50,
        m.r(RC_CONTROL),
        m.r(PRIVATE_PAT_HI),
        m.r(PRIVATE_PAT_LO)
    );
    let part = wa::Part { device: d.device, rev, slice, subslice, iz_hash };
    if !mem::init_scratch() {
        crate::println!("igfx: no memory for the scratch page");
        release_forcewake(&m);
        return false;
    }
    let sp = mem::scratch_page() | 1;
    for i in first..end {
        unsafe { gsm.add(i as usize).write_volatile(sp) };
    }
    flush_gtt(&m);
    let mut gtt = Gtt { gsm, free: alloc::vec![(first, end - first)] };
    let (Some(hws), Some(scratch), Some(wa_bb), Some(kvm)) = (gtt.alloc(&m, 1), gtt.alloc(&m, 1), gtt.alloc(&m, 1), mem::Vm::new())
    else {
        crate::println!("igfx: no memory for the kernel context");
        release_forcewake(&m);
        return false;
    };
    let bb = wa::indirect_ctx_batch(scratch.addr(0x40));
    wa_bb.fill(0, &bb);
    let (slice_mask, subslice_mask, eu_mask) = eu_masks(&m);
    let info = Info { device: d.device, rev, slice_mask, subslice_mask, eu_mask, subslices, eus, ggtt_size };
    let mut g = Gpu {
        m,
        part,
        info,
        gtt,
        scan: Gtt { gsm, free: if first > 2 * SCAN_FIRST { alloc::vec![(SCAN_FIRST, (first - SCAN_FIRST).min(SCAN_FIRST))] } else { Vec::new() } },
        hws,
        scratch,
        wa_bb,
        wa_bb_bytes: (bb.len() * 4) as u32,
        ctxs: BTreeMap::new(),
        next_ctx: KERNEL_CTX,
        active: 0,
        seqno: 0,
        resets: 0,
    };
    mem::program_pat(&m);
    for w in wa::gt(&part) {
        w.apply(&m);
    }
    g.start_engine();
    if g.new_ctx(kvm) != Some(KERNEL_CTX) {
        crate::println!("igfx: no memory for the kernel context");
        release_forcewake(&m);
        return false;
    }
    HWS.store(g.hws.mem.ptr(0) as *mut u32, Ordering::Release);
    REGS.store(m.0, Ordering::Release);
    setup_irq(d, &m);
    *GPU.lock() = Some(g);
    // The context workarounds, as the context's first request.
    match run_ctx_wa(1000) {
        Ok(()) => crate::println!("igfx: render engine ready (execlists; GTT window from {:#x})", (first * PAGE as u64)),
        Err(e) => crate::println!("igfx: the first request failed: {e}"),
    }
    rc6_init(&m);
    fw_put();
    if fb.base == bar2 + surf * PAGE as u64 {
        let cursor = with(|g| g.alloc(64)).flatten();
        kms::init(m, &fb, (fw_end - surf) * PAGE as u64, cursor);
        if kms::present() {
            if !rs2_ddk::display::register(kms::Display) {
                println!("igfx: display: the kernel has a display driver already");
            }
            if crate::os::cmdline_has("igfxmodetest") {
                crate::os::spawn("igfx-modes", kms::mode_test);
            }
        }
    } else {
        crate::println!("igfx: display: the loader's framebuffer is not plane 1's surface; left to the firmware");
    }
    if !rs2_ddk::gpu::register(Igfx) {
        println!("igfx: the kernel has a GPU already");
    }
    if crate::os::cmdline_has("igfxtest") {
        crate::os::spawn("igfx-test", selftest::run);
    }
    true
}

fn setup_irq(d: &pci::Device, m: &Mmio) {
    // Display, PCU and the other GT banks stay quiet: rs2 does not
    // handle them, and a pending one would keep the interrupt asserted.
    m.w(MASTER_IRQ, 0);
    for r in DE_IER {
        m.w(r, 0);
        m.w(r - 4, !0); // IIR
    }
    m.w(SDEIER, 0);
    for n in 1..4 {
        m.w(gt_ier(n), 0);
        m.w(gt_imr(n), !0);
        m.w(gt_iir(n), !0);
    }
    m.w(gt_imr(0), !ENGINE_IRQS);
    m.w(gt_ier(0), ENGINE_IRQS);
    m.w(gt_iir(0), !0);
    m.w(gt_iir(0), !0);
    m.w(RCS + RING_IMR, !ENGINE_IRQS);
    match rs2_ddk::irq::setup(d, rs2_ddk::IRQ_WANT_MSI, irq_handler, 0) {
        Some(i) => {
            EVENT.arm();
            VECTOR.store(i.number as u8, Ordering::Relaxed);
            crate::println!("igfx: MSI vector {:#x}", i.number);
        }
        None => crate::println!("igfx: no MSI; requests are polled"),
    }
    m.w(MASTER_IRQ, MASTER_IRQ_CONTROL);
    let _ = m.r(MASTER_IRQ);
}

/// Handle anything pending: an interrupt raised before MSI was switched
/// on sends no message until the master enable toggles.
pub fn poll_interrupt() {
    interrupt(0);
}

unsafe extern "C" fn irq_handler(ctx: usize) {
    interrupt(ctx)
}

fn interrupt(_ctx: usize) {
    let Some(m) = regs() else { return };
    let master = m.r(MASTER_IRQ);
    m.w(MASTER_IRQ, 0);
    if master & MASTER_GT_RCS != 0 {
        let iir = m.r(gt_iir(0));
        if iir != 0 {
            m.w(gt_iir(0), iir);
            if iir & USER_INTERRUPT != 0 {
                USER_IRQS.fetch_add(1, Ordering::Relaxed);
            }
            if iir & CS_MASTER_ERROR_INTERRUPT != 0 {
                ERROR_IRQS.fetch_add(1, Ordering::Relaxed);
            }
            if iir & CONTEXT_SWITCH_INTERRUPT != 0 {
                SWITCH_IRQS.fetch_add(1, Ordering::Relaxed);
                process_csb(&m);
            }
        }
    }
    m.w(MASTER_IRQ, MASTER_IRQ_CONTROL);
    EVENT.signal();
}

/// Read new context status buffer entries; an active-to-idle switch
/// means the engine finished what was submitted.
fn process_csb(m: &Mmio) {
    if CSB_LOCK.swap(true, Ordering::Acquire) {
        return;
    }
    let fw = FwGuard::new(m);
    let mut idle = false;
    let write = m.r(RCS + RING_CSB_PTR) & 7;
    if write < CSB_ENTRIES {
        let mut rd = CSB_READ.load(Ordering::Relaxed);
        while rd != write {
            rd = (rd + 1) % CSB_ENTRIES;
            let status = m.r(RCS + RING_CSB + rd * 8);
            if status & CSB_ACTIVE_IDLE != 0 {
                IDLE_EVENTS.fetch_add(1, Ordering::Relaxed);
                let now = crate::os::rdtsc();
                let took = now.wrapping_sub(SUBMIT_TSC.load(Ordering::Relaxed));
                if took < 1 << 40 {
                    ST_BUSY.fetch_add(took, Ordering::Relaxed);
                    ST_BUSY_MAX.fetch_max(took, Ordering::Relaxed);
                }
                IDLE_TSC.store(now, Ordering::Relaxed);
                ST_CAGF_MAX.fetch_max((m.r(GEN6_RPSTAT1) >> 23) as u64, Ordering::Relaxed);
                BUSY.store(false, Ordering::Release);
                idle = true;
            }
        }
        CSB_READ.store(rd, Ordering::Relaxed);
        m.w(RCS + RING_CSB_PTR, masked_field(7 << 8, rd << 8));
    }
    drop(fw);
    if idle {
        busy_fw_put();
    }
    CSB_LOCK.store(false, Ordering::Release);
}

pub fn last_seqno() -> u32 {
    let p = HWS.load(Ordering::Acquire);
    if p.is_null() {
        return 0;
    }
    unsafe { p.add(SEQNO_DW).read_volatile() }
}

fn passed(seqno: u32) -> bool {
    last_seqno().wrapping_sub(seqno) as i32 >= 0
}

impl Gpu {
    /// Execlist mode, status page, interrupts and the context status
    /// buffer pointers (i915's enable_execlists, reset_csb_pointers).
    fn start_engine(&mut self) {
        let m = &self.m;
        for w in wa::engine() {
            w.apply(m);
        }
        mem::program_mocs(m);
        m.w(RCS + RING_HWSTAM, !0);
        m.w(RCS + RING_MODE, masked_on(GFX_RUN_LIST_ENABLE));
        m.w(RCS + RING_MI_MODE, masked_off(STOP_RING));
        m.w(RCS + RING_HWS_PGA, self.hws.gtt);
        let _ = m.r(RCS + RING_HWS_PGA);
        m.w(RCS + RING_IMR, !ENGINE_IRQS);
        let reset = CSB_ENTRIES - 1;
        m.w(RCS + RING_CSB_PTR, 0xffff << 16 | reset << 8 | reset);
        CSB_READ.store(reset, Ordering::Relaxed);
        BUSY.store(false, Ordering::Release);
        busy_fw_put();
        rps_init(m);
    }

    fn indirect(&self) -> u32 {
        self.wa_bb.gtt | self.wa_bb_bytes / 64
    }

    /// A new context with address space `vm`.
    fn new_ctx(&mut self, vm: Arc<mem::Vm>) -> Option<u32> {
        if self.ctxs.len() as u32 >= MAX_CTX_ID - 1 {
            return None;
        }
        while self.ctxs.contains_key(&self.next_ctx) || self.next_ctx == 0 {
            self.next_ctx = if self.next_ctx >= MAX_CTX_ID { KERNEL_CTX + 1 } else { self.next_ctx + 1 };
        }
        let m = self.m;
        let image = self.gtt.alloc(&m, CTX_PAGES)?;
        let Some(ring) = self.gtt.alloc(&m, RING_PAGES) else {
            self.gtt.release(&m, image);
            return None;
        };
        let mut c = Ctx { image, ring, vm, tail: 0, fresh: true, needs_wa: true, banned: false, last: self.seqno };
        c.init_image(self.indirect(), 0);
        let id = self.next_ctx;
        self.ctxs.insert(id, c);
        Some(id)
    }

    /// Put a request in context `id`'s ring and submit the context. The
    /// engine must be idle.
    fn submit_locked(&mut self, id: u32, body: &[u32]) -> Result<u32, Error> {
        if body.len() * 4 + 512 > RING_SIZE as usize {
            return Err(Error::TooBig);
        }
        let part = self.part;
        let breadcrumb = self.hws.addr(SEQNO_DW);
        let seqno = self.seqno.wrapping_add(1);
        let c = self.ctxs.get_mut(&id).ok_or(Error::NoContext)?;
        if c.banned {
            return Err(Error::Banned);
        }
        // Invalidate (gen8_emit_flush_rcs; Gen9 wants a null PIPE_CONTROL
        // before invalidating the VF cache). The TLB invalidation makes
        // page table changes since the last request visible.
        c.ring_write(&pipe_control(0, 0));
        c.ring_write(&pipe_control(
            PC_CS_STALL
                | PC_TLB_INVALIDATE
                | PC_INSTRUCTION_CACHE_INVALIDATE
                | PC_TEXTURE_CACHE_INVALIDATE
                | PC_VF_CACHE_INVALIDATE
                | PC_CONST_CACHE_INVALIDATE
                | PC_STATE_CACHE_INVALIDATE
                | PC_QW_WRITE
                | PC_STORE_DATA_INDEX,
            PPHWSP_SCRATCH_ADDR,
        ));
        if c.needs_wa {
            c.ring_write(&wa::context_lri(&part));
            c.needs_wa = false;
        }
        c.ring_write(body);
        if body.len() % 2 != 0 {
            c.ring_write(&[MI_NOOP]);
        }
        // Flush, then the breadcrumb (gen8_emit_fini_breadcrumb_rcs).
        c.ring_write(&pipe_control(
            PC_CS_STALL | PC_TLB_INVALIDATE | PC_RENDER_TARGET_CACHE_FLUSH | PC_DEPTH_CACHE_FLUSH | PC_DC_FLUSH_ENABLE,
            0,
        ));
        c.ring_write(&[PIPE_CONTROL, PC_FLUSH_ENABLE | PC_CS_STALL | PC_QW_WRITE | PC_GLOBAL_GTT, breadcrumb, 0, seqno, 0]);
        c.ring_write(&[MI_USER_INTERRUPT, MI_ARB_ON_OFF | MI_ARB_ENABLE, MI_ARB_CHECK, MI_NOOP]);
        c.image.set(1024 + CTX_RING_TAIL, c.tail);
        clflush(&c.image.mem, PAGE + CTX_RING_TAIL * 4, 4);
        let mut desc = c.image.gtt | CTX_LEGACY_64B | CTX_VALID | CTX_PRIVILEGE;
        if c.fresh {
            desc |= CTX_FORCE_RESTORE;
            c.fresh = false;
        }
        c.last = seqno;
        self.seqno = seqno;
        self.active = id;
        ST_REQS.fetch_add(1, Ordering::Relaxed);
        SUBMIT_TSC.store(crate::os::rdtsc(), Ordering::Relaxed);
        BUSY.store(true, Ordering::Release);
        SUBMITTED_AT.store(crate::os::uptime_ms(), Ordering::Relaxed);
        LAST_SUBMITTED.store(seqno, Ordering::Release);
        let m = &self.m;
        if !BUSY_FW.swap(true, Ordering::AcqRel) {
            fw_get(m);
        }
        // Port 1 (empty), then port 0; upper dword (context ID) first.
        m.w(RCS + RING_ELSP, 0);
        m.w(RCS + RING_ELSP, 0);
        m.w(RCS + RING_ELSP, id);
        m.w(RCS + RING_ELSP, desc);
        Ok(seqno)
    }

    /// Reset the render engine (i915's gen8_engine_reset_prepare,
    /// gen6_hw_domain_reset) and start again past everything submitted.
    fn reset_engine(&mut self) -> bool {
        let m = self.m;
        dump(&m, "before reset");
        let ctl = m.r(RCS + RING_RESET_CTL);
        let (request, mask, ack) = if ctl & RESET_CTL_CAT_ERROR != 0 {
            (RESET_CTL_CAT_ERROR, RESET_CTL_CAT_ERROR, 0)
        } else {
            (RESET_CTL_REQUEST_RESET, RESET_CTL_READY_TO_RESET, RESET_CTL_READY_TO_RESET)
        };
        m.w(RCS + RING_RESET_CTL, masked_on(request));
        let ready = wait(|| m.r(RCS + RING_RESET_CTL) & mask == ack, 2);
        if !ready {
            crate::println!("igfx: reset request not acknowledged (reset ctl {:#x}); resetting anyway", m.r(RCS + RING_RESET_CTL));
        }
        let mut ok = true;
        for _ in 0..2 {
            m.w(GDRST, GRDOM_RENDER);
            ok &= wait(|| m.r(GDRST) & GRDOM_RENDER == 0, 2000);
        }
        wait(|| false, 1);
        m.w(RCS + RING_RESET_CTL, masked_off(RESET_CTL_REQUEST_RESET));
        if !ok {
            crate::println!("igfx: render reset did not complete (GDRST {:#x})", m.r(GDRST));
            return false;
        }
        self.resets += 1;
        self.start_engine();
        // Everything submitted counts as finished (the hung request failed).
        self.hws.set(SEQNO_DW, self.seqno);
        // The active context's state was not saved: start it again past
        // the request. A program's context that hung takes no more.
        let (active, indirect) = (self.active, self.indirect());
        if let Some(c) = self.ctxs.get_mut(&active) {
            let at = c.tail;
            c.init_image(indirect, at);
            if active != KERNEL_CTX {
                c.banned = true;
                crate::println!("igfx: context {active} hung the GPU; banned");
            }
        }
        dump(&m, "after reset");
        true
    }
}

pub fn dump(m: &Mmio, what: &str) {
    let _fw = FwGuard::new(m);
    let r = |o: u32| m.r(RCS + o);
    crate::println!(
        "igfx: {what}: head {:#x} tail {:#x} start {:#x} ctl {:#x} acthd {:#x} bbaddr {:#x} mi_mode {:#x} mode {:#x} ctx_ctl {:#x}",
        r(RING_HEAD),
        r(RING_TAIL),
        r(RING_START),
        r(RING_CTL),
        r(RING_ACTHD),
        r(RING_BBADDR),
        r(RING_MI_MODE),
        r(RING_MODE),
        r(RING_CONTEXT_CONTROL)
    );
    crate::println!(
        "igfx: {what}: execlist status {:#x}:{:#x} csb ptr {:#x} eir {:#x} esr {:#x} ipeir {:#x} ipehr {:#x} instdone {:#x} fault {:#x} reset ctl {:#x}",
        r(RING_EXECLIST_STATUS + 4),
        r(RING_EXECLIST_STATUS),
        r(RING_CSB_PTR),
        r(RING_EIR),
        r(RING_ESR),
        r(RING_IPEIR),
        r(RING_IPEHR),
        r(RING_INSTDONE),
        m.r(FAULT_REG),
        r(RING_RESET_CTL)
    );
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Error {
    NoGpu,
    /// The engine did not go idle to take the request.
    Stuck,
    /// The request did not finish in time; the engine was reset.
    Hang,
    /// The context hung the GPU before and takes no more requests.
    Banned,
    NoContext,
    NoMemory,
    /// More commands than the ring takes in one request.
    TooBig,
}

impl core::fmt::Display for Error {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        f.write_str(match self {
            Error::NoGpu => "no GPU",
            Error::Stuck => "engine stuck busy",
            Error::Hang => "GPU hang (engine reset)",
            Error::Banned => "context banned after a GPU hang",
            Error::NoContext => "no such GPU context",
            Error::NoMemory => "out of memory",
            Error::TooBig => "request too big",
        })
    }
}

// ---- Frequency (RPS) ----
//
// A software governor in place of i915's interrupt-driven RPS: every
// RPS_WINDOW ticks the render engine's busy share decides the clock asked
// of the power controller (RPNSWREQ, 50/3 MHz units in bits 31:23, bounded
// by RP_INTERRUPT_LIMITS as gen6_set_rps does on Gen9), between RPn and
// RP0. Busy for 40% of the window or more: RP0; under 15%: down a step. A thread that sleeps waiting for a request boosts the clock to
// RP0 at once (i915's waitboost), so a client that waits on each frame
// is not held to a low clock.

static RPS_MIN: AtomicU32 = AtomicU32::new(0);
static RPS_MAX: AtomicU32 = AtomicU32::new(0);
static RPS_CUR: AtomicU32 = AtomicU32::new(0);
static RPS_TICKS: AtomicU32 = AtomicU32::new(0);
static RPS_BUSY: AtomicU32 = AtomicU32::new(0);
static RPS_PINNED: AtomicBool = AtomicBool::new(false);
static ST_RPS_CHANGES: AtomicU64 = AtomicU64::new(0);
static ST_RPS_BOOSTS: AtomicU64 = AtomicU64::new(0);
static ST_RPS_FREQ_TICKS: AtomicU64 = AtomicU64::new(0);
static ST_RPS_TICKS: AtomicU64 = AtomicU64::new(0);
const RPS_WINDOW: u32 = 10;
/// One step: 50 MHz.
const RPS_STEP: u32 = 3;

fn rps_init(m: &Mmio) {
    let cap = m.r(GEN6_RP_STATE_CAP);
    let (rp0, rp1, rpn) = ((cap & 0xff) * 3, (cap >> 8 & 0xff) * 3, (cap >> 16 & 0xff) * 3);
    if rp0 == 0 || rpn == 0 || rpn > rp0 {
        return;
    }
    RPS_MIN.store(rpn, Ordering::Relaxed);
    RPS_MAX.store(rp0, Ordering::Relaxed);
    RPS_CUR.store(0, Ordering::Relaxed);
    m.w(GEN6_RP_INTERRUPT_LIMITS, rp0 << 23 | rpn << 14);
    rps_set(m, rp1.clamp(rpn, rp0));
}

fn rps_set(m: &Mmio, f: u32) {
    let (lo, hi) = (RPS_MIN.load(Ordering::Relaxed), RPS_MAX.load(Ordering::Relaxed));
    if hi == 0 {
        return;
    }
    let f = f.clamp(lo, hi);
    if RPS_CUR.swap(f, Ordering::Relaxed) != f {
        m.w(GEN6_RPNSWREQ, f << 23);
        ST_RPS_CHANGES.fetch_add(1, Ordering::Relaxed);
    }
}

/// A thread is about to sleep waiting for the GPU: the highest clock.
fn rps_boost() {
    let Some(m) = regs() else { return };
    let hi = RPS_MAX.load(Ordering::Relaxed);
    if hi != 0 && RPS_CUR.load(Ordering::Relaxed) != hi {
        ST_RPS_BOOSTS.fetch_add(1, Ordering::Relaxed);
        rps_set(&m, hi);
        RPS_TICKS.store(0, Ordering::Relaxed);
        RPS_BUSY.store(0, Ordering::Relaxed);
    }
}

/// Hold the clock at RP0 (true) or hand it back to the governor.
pub fn rps_pin(on: bool) {
    RPS_PINNED.store(on, Ordering::Relaxed);
    if on {
        if let Some(m) = regs() {
            rps_set(&m, RPS_MAX.load(Ordering::Relaxed));
        }
    }
}

/// From the timer interrupt (the boot processor, every tick).
pub fn tick() {
    let hi = RPS_MAX.load(Ordering::Relaxed);
    if hi == 0 {
        return;
    }
    let Some(m) = regs() else { return };
    fw_tick(&m);
    let cur = RPS_CUR.load(Ordering::Relaxed);
    ST_RPS_TICKS.fetch_add(1, Ordering::Relaxed);
    ST_RPS_FREQ_TICKS.fetch_add(cur as u64, Ordering::Relaxed);
    if RPS_PINNED.load(Ordering::Relaxed) {
        return;
    }
    if BUSY.load(Ordering::Relaxed) {
        RPS_BUSY.fetch_add(1, Ordering::Relaxed);
    }
    if RPS_TICKS.fetch_add(1, Ordering::Relaxed) + 1 < RPS_WINDOW {
        return;
    }
    let busy = RPS_BUSY.swap(0, Ordering::Relaxed) * 100 / RPS_WINDOW;
    RPS_TICKS.store(0, Ordering::Relaxed);
    let lo = RPS_MIN.load(Ordering::Relaxed);
    let next = if busy >= 40 {
        hi
    } else if busy < 15 {
        cur.saturating_sub(RPS_STEP).max(lo)
    } else {
        cur
    };
    rps_set(&m, next);
}

fn pace() {
    if let Some(m) = regs() {
        let _ = m.r(MASTER_IRQ);
    }
}

/// Queue `body` on the render engine in the kernel's context; returns its
/// sequence number.
pub fn submit(body: &[u32]) -> Result<u32, Error> {
    submit_to(KERNEL_CTX, body)
}

/// Queue `body` in context `ctx`.
pub fn submit_to(ctx: u32, body: &[u32]) -> Result<u32, Error> {
    let m = regs().ok_or(Error::NoGpu)?;
    let mut reset_once = false;
    let waited = BUSY.load(Ordering::Acquire);
    loop {
        let idle = EVENT.wait(HANG_MS, pace, || {
            process_csb(&m);
            !BUSY.load(Ordering::Acquire)
        });
        if !idle {
            // The request in the way hung: reset, then try again.
            if reset_once || RESETTING.load(Ordering::Acquire) {
                return Err(Error::Stuck);
            }
            reset_once = true;
            crate::println!("igfx: request {} still running after {HANG_MS} ms", LAST_SUBMITTED.load(Ordering::Relaxed));
            let _ = reset();
            continue;
        }
        let mut g = GPU.lock();
        let g = g.as_mut().ok_or(Error::NoGpu)?;
        if BUSY.load(Ordering::Acquire) {
            continue;
        }
        if waited {
            ST_SUBMIT_WAITS.fetch_add(1, Ordering::Relaxed);
            ST_SUBMIT_LAT.fetch_add(crate::os::rdtsc().wrapping_sub(IDLE_TSC.load(Ordering::Relaxed)), Ordering::Relaxed);
        }
        return g.submit_locked(ctx, body);
    }
}

/// Wait for request `seqno`; after `ms` without it the engine is reset.
pub fn wait_seqno(seqno: u32, ms: u64) -> Result<(), Error> {
    let m = regs().ok_or(Error::NoGpu)?;
    if EVENT.wait(ms, pace, || {
        process_csb(&m);
        passed(seqno)
    }) {
        return Ok(());
    }
    crate::println!("igfx: request {seqno} did not finish in {ms} ms (last done {})", last_seqno());
    if RESETTING.load(Ordering::Acquire) {
        return Err(Error::Hang);
    }
    reset()?;
    Err(Error::Hang)
}

/// Whether request `seqno` is done.
pub fn done(seqno: u32) -> bool {
    if let Some(m) = regs() {
        process_csb(&m);
    }
    passed(seqno)
}

/// Wait up to `ms` (u64::MAX: forever) for request `seqno`: Ok(true) when
/// done, Ok(false) when the time ran out. A request running longer than
/// HANG_MS meanwhile is a hang: the engine is reset (its context banned
/// unless it is the kernel's) and everything submitted counts as done.
pub fn wait_for(seqno: u32, ms: u64) -> Result<bool, Error> {
    let m = regs().ok_or(Error::NoGpu)?;
    let start = crate::os::uptime_ms();
    let slept = !passed(seqno);
    if slept {
        rps_boost();
    }
    loop {
        let spent = crate::os::uptime_ms().saturating_sub(start);
        let slice = ms.saturating_sub(spent).min(250);
        if EVENT.wait(slice, pace, || {
            process_csb(&m);
            passed(seqno)
        }) {
            if slept {
                ST_WAITS.fetch_add(1, Ordering::Relaxed);
                ST_WAIT_LAT.fetch_add(crate::os::rdtsc().wrapping_sub(IDLE_TSC.load(Ordering::Relaxed)), Ordering::Relaxed);
            }
            return Ok(true);
        }
        let now = crate::os::uptime_ms();
        let last = LAST_SUBMITTED.load(Ordering::Acquire);
        if !passed(last) && now.saturating_sub(SUBMITTED_AT.load(Ordering::Relaxed)) > HANG_MS && !RESETTING.load(Ordering::Acquire) {
            crate::println!("igfx: request {last} still running after {HANG_MS} ms (last done {})", last_seqno());
            let _ = reset();
            continue;
        }
        if now.saturating_sub(start) >= ms {
            return Ok(passed(seqno));
        }
    }
}

/// The render engine's timestamp (TIMESTAMP_HZ), 64 bits (the upper half
/// read around the lower one, as i915's REG_READ does).
pub fn timestamp() -> Option<u64> {
    let m = regs()?;
    let _fw = FwGuard::new(&m);
    let r = RCS + RING_TIMESTAMP;
    loop {
        let hi = m.r(r + 4);
        let lo = m.r(r);
        if m.r(r + 4) == hi {
            return Some((hi as u64) << 32 | lo as u64);
        }
    }
}

/// The last request submitted (to any context).
pub fn last_seqno_submitted() -> u32 {
    LAST_SUBMITTED.load(Ordering::Acquire)
}

/// What the GPU is, when the driver runs it.
pub fn info() -> Option<Info> {
    with(|g| g.info)
}

/// Resets so far.
pub fn resets() -> u32 {
    with(|g| g.resets).unwrap_or(0)
}

/// Reset the render engine and reload the context workarounds.
pub fn reset() -> Result<(), Error> {
    if RESETTING.swap(true, Ordering::AcqRel) {
        return Err(Error::Stuck);
    }
    let _fw = regs().map(|m| FwGuard::new(&m));
    let ok = GPU.lock().as_mut().map(|g| g.reset_engine());
    let r = match ok {
        None => Err(Error::NoGpu),
        Some(false) => Err(Error::Stuck),
        Some(true) => run_ctx_wa(1000),
    };
    RESETTING.store(false, Ordering::Release);
    r
}

/// Run `body` in the kernel's context and wait for it.
pub fn run(body: &[u32], ms: u64) -> Result<u32, Error> {
    run_on(KERNEL_CTX, body, ms)
}

/// Run `body` in context `ctx` and wait for it.
pub fn run_on(ctx: u32, body: &[u32], ms: u64) -> Result<u32, Error> {
    let s = submit_to(ctx, body)?;
    wait_seqno(s, ms)?;
    Ok(s)
}

/// An empty request in the kernel's context: loads the context
/// workarounds when its image is fresh.
fn run_ctx_wa(ms: u64) -> Result<(), Error> {
    run(&[], ms).map(|_| ())
}

/// The commands that run a batch buffer at `va` in the context's address
/// space, unprivileged (gen8_emit_bb_start).
pub fn bb_start(va: u64) -> [u32; 6] {
    [MI_ARB_ON_OFF | MI_ARB_ENABLE, MI_BATCH_BUFFER_START | MI_BB_PPGTT, va as u32, (va >> 32) as u32, MI_ARB_ON_OFF, MI_NOOP]
}

/// Run the batch buffer at `va` in context `ctx` and wait for it.
pub fn exec(ctx: u32, va: u64, ms: u64) -> Result<u32, Error> {
    run_on(ctx, &bb_start(va), ms)
}

/// A context whose batches run in address space `vm`.
pub fn context_create(vm: Arc<mem::Vm>) -> Result<u32, Error> {
    GPU.lock().as_mut().ok_or(Error::NoGpu)?.new_ctx(vm).ok_or(Error::NoMemory)
}

/// Destroy context `ctx` once its last request is done and the engine
/// has switched away from it.
pub fn context_destroy(ctx: u32) -> Result<(), Error> {
    if ctx == KERNEL_CTX {
        return Err(Error::NoContext);
    }
    let m = regs().ok_or(Error::NoGpu)?;
    let last = with(|g| g.ctxs.get(&ctx).map(|c| c.last)).flatten().ok_or(Error::NoContext)?;
    let _ = wait_seqno(last, 1000);
    EVENT.wait(1000, pace, || {
        process_csb(&m);
        !BUSY.load(Ordering::Acquire)
    });
    let mut g = GPU.lock();
    let g = g.as_mut().ok_or(Error::NoGpu)?;
    let c = g.ctxs.remove(&ctx).ok_or(Error::NoContext)?;
    g.gtt.release(&m, c.image);
    g.gtt.release(&m, c.ring);
    Ok(())
}

/// Whether context `ctx` was banned for hanging the GPU.
pub fn context_banned(ctx: u32) -> Option<bool> {
    with(|g| g.ctxs.get(&ctx).map(|c| c.banned)).flatten()
}

/// Run `f` with the driver state.
pub fn with<R>(f: impl FnOnce(&mut Gpu) -> R) -> Option<R> {
    GPU.lock().as_mut().map(f)
}

impl Gpu {
    pub fn mmio(&self) -> Mmio {
        self.m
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
    /// Map pages for the display engine to read (a buffer object shown
    /// on a plane); their global GTT address.
    pub fn map_scanout(&mut self, pages: &[u64]) -> Option<u32> {
        let m = self.m;
        self.scan.map(&m, pages, SCAN_ALIGN).map(|p| (p * PAGE as u64) as u32)
    }
    /// Undo [`map_scanout`]; the display must no longer read them.
    pub fn unmap_scanout(&mut self, gtt: u32, pages: usize) {
        let m = self.m;
        self.scan.unmap(&m, gtt as u64 / PAGE as u64, pages as u64)
    }
    /// Free pages in the driver's global GTT window.
    pub fn gtt_free_pages(&self) -> u64 {
        self.gtt.free_pages()
    }
    pub fn contexts(&self) -> usize {
        self.ctxs.len()
    }
}

pub fn msi_vector() -> u8 {
    VECTOR.load(Ordering::Relaxed)
}

// ---- The DDK's GPU class ----

fn code(e: Error) -> i32 {
    match e {
        Error::NoGpu => rs2_ddk::GPU_E_NO_GPU,
        Error::Stuck => rs2_ddk::GPU_E_STUCK,
        Error::Hang => rs2_ddk::GPU_E_HANG,
        Error::Banned => rs2_ddk::GPU_E_BANNED,
        Error::NoContext => rs2_ddk::GPU_E_NO_CONTEXT,
        Error::NoMemory => rs2_ddk::GPU_E_NO_MEMORY,
        Error::TooBig => rs2_ddk::GPU_E_TOO_BIG,
    }
}

/// An address space handle: an `Arc<mem::Vm>` the kernel holds.
fn vm_of(h: usize) -> Arc<mem::Vm> {
    let p = h as *const mem::Vm;
    unsafe {
        Arc::increment_strong_count(p);
        Arc::from_raw(p)
    }
}

/// The render engine, for the kernel's i915 interface.
struct Igfx;

impl rs2_ddk::gpu::Gpu for Igfx {
    fn info(&self) -> rs2_ddk::GpuInfo {
        let Some(i) = info() else { return rs2_ddk::GpuInfo::default() };
        rs2_ddk::GpuInfo {
            device: i.device,
            rev: i.rev,
            slice_mask: i.slice_mask,
            subslice_mask: i.subslice_mask,
            eu_mask: i.eu_mask,
            subslices: i.subslices,
            eus: i.eus,
            flags: if kms::present() { rs2_ddk::GPU_FLIP } else { 0 },
            ggtt_size: i.ggtt_size,
            timestamp_hz: TIMESTAMP_HZ,
            ..Default::default()
        }
    }

    fn stats(&self) -> alloc::string::String {
        take_stats()
    }

    fn tick(&self) {
        tick()
    }

    fn rps_pin(&self, on: bool) {
        rps_pin(on)
    }

    fn done(&self, seqno: u32) -> bool {
        done(seqno)
    }

    fn wait(&self, seqno: u32, ms: u64) -> Result<bool, i32> {
        wait_for(seqno, ms).map_err(code)
    }

    fn last_seqno(&self, submitted: bool) -> u32 {
        if submitted { last_seqno_submitted() } else { last_seqno() }
    }

    fn resets(&self) -> u32 {
        resets()
    }

    fn timestamp(&self) -> Option<u64> {
        timestamp()
    }

    fn vm_create(&self) -> Option<usize> {
        mem::Vm::new().map(|v| Arc::into_raw(v) as usize)
    }

    fn vm_destroy(&self, vm: usize) {
        drop(unsafe { Arc::from_raw(vm as *const mem::Vm) });
    }

    fn vm_bind(&self, vm: usize, va: u64, pages: &[u64], cache: u32) -> Result<(), i32> {
        let cache = match cache {
            rs2_ddk::GPU_CACHE_UNCACHED => mem::Cache::Uncached,
            rs2_ddk::GPU_CACHE_DISPLAY => mem::Cache::Display,
            _ => mem::Cache::Cached,
        };
        vm_of(vm).bind(va, pages, cache).map_err(|e| match e {
            mem::VmError::BadAddress => rs2_ddk::GPU_E_BAD_ADDRESS,
            mem::VmError::Busy => rs2_ddk::GPU_E_BUSY,
            mem::VmError::NoMemory => rs2_ddk::GPU_E_NO_MEMORY,
        })
    }

    fn vm_unbind(&self, vm: usize, va: u64) {
        vm_of(vm).unbind(va);
    }

    fn context_create(&self, vm: usize) -> Result<u32, i32> {
        context_create(vm_of(vm)).map_err(code)
    }

    fn context_destroy(&self, id: u32) -> Result<(), i32> {
        context_destroy(id).map_err(code)
    }

    fn context_banned(&self, id: u32) -> Option<bool> {
        context_banned(id)
    }

    fn submit(&self, id: u32, cmds: &[u32]) -> Result<u32, i32> {
        if id == KERNEL_CTX {
            return Err(rs2_ddk::GPU_E_NO_CONTEXT);
        }
        submit_to(id, cmds).map_err(code)
    }

    fn scanout_map(&self, pages: &[u64]) -> Option<u32> {
        with(|g| g.map_scanout(pages)).flatten()
    }

    fn scanout_unmap(&self, gpu: u32, n: usize) {
        with(|g| g.unmap_scanout(gpu, n));
    }

    fn flip(&self, gpu: u32, stride: u32, w: u32, h: u32) -> bool {
        kms::flip(gpu, stride, w, h)
    }

    fn end_flip(&self, from_tick: bool) -> bool {
        if from_tick { kms::try_end_flip() } else { kms::end_flip() }
    }

    fn flip_release(&self, gpu: u32, bytes: u64) -> bool {
        kms::release(gpu, bytes)
    }

    fn flips(&self) -> u64 {
        kms::flips()
    }
}
