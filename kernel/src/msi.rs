//! Message-signalled interrupts (PCI MSI and MSI-X), and PCI INTx lines
//! routed through the IOAPIC by the ACPI namespace (`_PRT`, [`setup_intx`]).
//!
//! Devices with MSI or MSI-X interrupt through messages:
//! a memory write of `data` to
//! `0xFEE0_0000 | destination APIC id << 12` that the LAPIC of that CPU
//! takes as an edge-triggered, fixed-delivery interrupt on vector `data`.
//! MSI (capability 05h) has one address/data pair for 1-32 vectors, MSI-X
//! (capability 11h) a table in a memory BAR with one entry per vector,
//! each with its own mask bit.
//!
//! Vectors [`FIRST`]..=[`LAST`] (except the API gate) are handed out to
//! drivers with a handler and a context word; the trap dispatcher calls
//! [`dispatch`], which acknowledges the LAPIC and runs the handler. A
//! handler runs in interrupt context on whatever CPU the message names:
//! only spin locks (try_lock where a thread may hold
//! the lock), short work, then it wakes the waiting thread ([`Event`]) or
//! posts to a kernel thread.
//!
//! Drivers program their devices while the PCI bus is probed, with
//! interrupts still off and the boot processor as destination, but the
//! messages stay off (MSI disabled, MSI-X function-masked: a message
//! before the LAPIC is set up could not be acknowledged); [`start`] runs
//! once the LAPICs and the other processors are up, spreads the vectors
//! over the online CPUs, turns the messages on and lets [`Event::wait`]
//! block instead of polling. Until then, and for devices without MSI or MSI-X, or with
//! `nomsi` on the kernel command line, the drivers poll as before.

use alloc::vec::Vec;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};

use crate::drivers::pci;
use crate::sync::SpinLock;
use crate::task::WaitQueue;

/// Device vectors: above the ISA IRQs and exceptions, below the IPIs.
pub const FIRST: u8 = 0x30;
pub const LAST: u8 = 0xef;

pub const CAP_MSI: u8 = 0x05;
pub const CAP_MSIX: u8 = 0x11;

/// Handler (fn(usize) as usize, 0 = free) and its context, by vector.
static HANDLERS: [AtomicUsize; 256] = [const { AtomicUsize::new(0) }; 256];
static CONTEXT: [AtomicUsize; 256] = [const { AtomicUsize::new(0) }; 256];
/// Interrupts taken, by vector.
static COUNT: [AtomicU64; 256] = [const { AtomicU64::new(0) }; 256];
/// Where each vector's message is programmed (to retarget it).
static TARGETS: SpinLock<Vec<Target>> = SpinLock::new(Vec::new());
/// MSI-X functions (device, capability) to unmask in [`start`].
static FUNCTIONS: SpinLock<Vec<(pci::Device, u8)>> = SpinLock::new(Vec::new());
static NEXT: SpinLock<u8> = SpinLock::new(FIRST);
/// Vectors given back ([`free`]), used again first.
static FREE: SpinLock<Vec<u8>> = SpinLock::new(Vec::new());
/// MSI-X tables mapped so far: (physical address, entries, where). A
/// driver loaded again finds its device's here.
static TABLES: SpinLock<Vec<(u64, u16, usize)>> = SpinLock::new(Vec::new());
static LIVE: AtomicBool = AtomicBool::new(false);
/// Lost-interrupt safety net: completions found by a timed re-check.
static MISSED: AtomicU64 = AtomicU64::new(0);
/// Waits on armed events that slept, and that had to poll instead.
static BLOCKED: AtomicU64 = AtomicU64::new(0);
static POLLED: AtomicU64 = AtomicU64::new(0);
/// Destination of new vectors until [`start`] spreads them.
static BOOT_APIC: AtomicU32 = AtomicU32::new(u32::MAX);

#[derive(Clone, Copy)]
enum Slot {
    /// MSI capability at `cap` (one vector).
    Msi { dev: pci::Device, cap: u8 },
    /// MSI-X table entry (virtual address of its first dword), of the
    /// function's capability at `cap`.
    MsiX { entry: usize, dev: pci::Device, cap: u8 },
}

struct Target {
    vector: u8,
    slot: Slot,
    apic: u32,
}

unsafe impl Send for Target {}

/// Whether message-signalled interrupts may be used (not `nomsi`).
pub fn enabled() -> bool {
    !crate::boot_info().cmdline().split_whitespace().any(|w| w.eq_ignore_ascii_case("nomsi"))
}

/// Whether interrupts are delivered: waiting threads may block.
pub fn live() -> bool {
    LIVE.load(Ordering::Acquire)
}

fn boot_apic() -> u32 {
    let a = BOOT_APIC.load(Ordering::Relaxed);
    if a != u32::MAX {
        return a;
    }
    // The initial APIC id (CPUID 1), also before the LAPIC is mapped.
    let id = crate::arch::cpuid(1, 0).1 >> 24;
    BOOT_APIC.store(id, Ordering::Relaxed);
    id
}

/// Allocate a vector for `handler(ctx)`.
pub fn alloc(handler: fn(usize), ctx: usize) -> Option<u8> {
    if !enabled() {
        return None;
    }
    alloc_vector(handler, ctx)
}

fn alloc_vector(handler: fn(usize), ctx: usize) -> Option<u8> {
    let again = FREE.lock().pop();
    if let Some(v) = again {
        CONTEXT[v as usize].store(ctx, Ordering::Relaxed);
        HANDLERS[v as usize].store(handler as usize, Ordering::Release);
        return Some(v);
    }
    let mut next = NEXT.lock();
    while *next <= LAST {
        let v = *next;
        *next += 1;
        if v == crate::arch::idt::API_VECTOR {
            continue;
        }
        CONTEXT[v as usize].store(ctx, Ordering::Relaxed);
        HANDLERS[v as usize].store(handler as usize, Ordering::Release);
        return Some(v);
    }
    crate::println!("msi: out of interrupt vectors");
    None
}

/// Give the message vector `v` ([`setup`]) back: its device's message is
/// turned off, and no handler of it runs any more when this returns, so
/// what its context points to can be freed. The device should be stopped
/// already: a message still under way finds no handler, or the next
/// owner's. Thread context.
pub fn free(v: u8) {
    HANDLERS[v as usize].store(0, Ordering::SeqCst);
    {
        let mut ts = TARGETS.lock();
        let mut gone = Vec::new();
        ts.retain(|t| {
            if t.vector == v {
                gone.push(t.slot);
            }
            t.vector != v
        });
        for s in gone {
            match s {
                Slot::Msi { dev, cap } => {
                    dev.write16(cap + 2, dev.read16(cap + 2) & !1);
                    // (An answer comes after the messages sent before it.)
                    dev.read(cap);
                }
                Slot::MsiX { entry, dev, cap } => {
                    entry_mask(entry as *mut u32, true);
                    unsafe { read_volatile((entry as *const u32).add(3)) };
                    let same = |d: &pci::Device| (d.bus, d.dev, d.func) == (dev.bus, dev.dev, dev.func);
                    if !ts.iter().any(|t| matches!(&t.slot, Slot::MsiX { dev, .. } if same(dev))) {
                        dev.write16(cap + 2, dev.read16(cap + 2) & !(1 << 15));
                        FUNCTIONS.lock().retain(|(d, _)| !same(d));
                    }
                }
            }
        }
    }
    quiesce();
    crate::iommu::interrupts::forget_vector(v);
    COUNT[v as usize].store(0, Ordering::Relaxed);
    FREE.lock().push(v);
}

/// Wait until every interrupt handler running now has returned: what was
/// taken from the handlers before is not used after. Thread context.
pub fn quiesce() {
    for c in crate::smp::online() {
        let mut n = 0u32;
        while c.irq_depth.load(Ordering::SeqCst) != 0 {
            crate::smp::service_tlb();
            core::hint::spin_loop();
            n += 1;
            if n % 1000 == 0 {
                crate::task::sched::yield_now();
            }
        }
    }
}

/// The message of `dev` for `vector` to the LAPIC `apic`: (address, data).
/// With remapping the address names an entry of the IOMMU's.
fn message(dev: &pci::Device, vector: u8, apic: u32) -> (u64, u32) {
    (crate::iommu::interrupts::message(dev, vector, apic), vector as u32)
}

/// The IOMMU remaps interrupts from now on: give every device its new
/// address. Nothing else of a message changes, so none is lost.
pub fn rewrite() {
    for t in TARGETS.lock().iter() {
        match t.slot {
            Slot::Msi { dev, cap } => dev.write(cap + 4, message(&dev, t.vector, t.apic).0 as u32),
            Slot::MsiX { entry, dev, .. } => unsafe { write_volatile(entry as *mut u32, message(&dev, t.vector, t.apic).0 as u32) },
        }
    }
}

/// Interrupt on a device vector (from the trap dispatcher).
pub fn dispatch(vector: u8) {
    // A level-triggered line (PCI INTx) is acknowledged after the handler
    // has quietened the device, or the IOAPIC would deliver it again.
    let level = LEVEL[vector as usize].load(Ordering::Relaxed);
    if crate::apic::active() && !level {
        crate::apic::eoi();
    }
    let h = HANDLERS[vector as usize].load(Ordering::Acquire);
    if h != 0 {
        COUNT[vector as usize].fetch_add(1, Ordering::Relaxed);
        crate::api::perf::interrupt(crate::smp::this().index());
        let f: fn(usize) = unsafe { core::mem::transmute(h) };
        f(CONTEXT[vector as usize].load(Ordering::Relaxed));
    }
    if crate::apic::active() && level {
        crate::apic::eoi();
    }
}

// ---- PCI INTx through the IOAPIC ----

/// Vectors of level-triggered (INTx) lines.
static LEVEL: [AtomicBool; 256] = [const { AtomicBool::new(false) }; 256];

/// An INTx line: its GSI, how it is triggered, its vector and the
/// handlers of the devices sharing it.
struct Line {
    gsi: u32,
    level: bool,
    active_low: bool,
    vector: u8,
    handlers: Vec<(fn(usize), usize)>,
}

static LINES: SpinLock<Vec<Line>> = SpinLock::new(Vec::new());

/// Run the handlers of the devices on the INTx line of `vector`.
fn intx_dispatch(vector: usize) {
    // lock, not try_lock: a holder has interrupts off, so it is never this
    // CPU's interrupted thread; another CPU dispatching its own line must
    // not make this one skip its handlers.
    let g = LINES.lock();
    let hs: Vec<(fn(usize), usize)> = g.iter().filter(|l| l.vector as usize == vector).flat_map(|l| l.handlers.iter().copied()).collect();
    drop(g);
    for (h, c) in hs {
        h(c);
    }
}

/// Whether PCI INTx may be used (not `nointx`).
pub fn intx_enabled() -> bool {
    !crate::boot_info().cmdline().split_whitespace().any(|w| w.eq_ignore_ascii_case("nointx"))
}

fn intx_route(dev: &pci::Device) -> Option<crate::aml::Gsi> {
    if !intx_enabled() || crate::acpi::info().is_none_or(|i| i.ioapics.is_empty()) {
        return None;
    }
    let pin = (dev.read(0x3c) >> 8) as u8;
    let line = dev.read(0x3c) as u8;
    crate::acpi::pci_routing()?.route(dev.bus, dev.dev, pin, line)
}

/// The GSI [`setup_intx`] would use for `dev`.
pub fn route_intx(dev: &pci::Device) -> Option<u32> {
    intx_route(dev).map(|g| g.gsi)
}

/// Deliver `dev`'s INTx pin to `handler(ctx)`: the pin is routed through
/// the ACPI namespace's `_PRT` to an IOAPIC input, which gets a vector
/// (shared with the other devices on that input). The input is unmasked
/// in [`start`], or at once after it. Returns the GSI, or None when the pin cannot be routed
/// (no IOAPIC, no `_PRT` entry, `nointx`): the driver polls then.
pub fn setup_intx(dev: &pci::Device, handler: fn(usize), ctx: usize) -> Option<u32> {
    let g = intx_route(dev)?;
    let mut lines = LINES.lock();
    if let Some(l) = lines.iter_mut().find(|l| l.gsi == g.gsi) {
        l.handlers.push((handler, ctx));
    } else {
        let v = alloc_vector(intx_dispatch, 0)?;
        CONTEXT[v as usize].store(v as usize, Ordering::Relaxed);
        LEVEL[v as usize].store(g.level, Ordering::Relaxed);
        lines.push(Line { gsi: g.gsi, level: g.level, active_low: g.active_low, vector: v, handlers: alloc::vec![(handler, ctx)] });
        // [`start`] has been already (a module loaded later).
        if live() {
            crate::apic::route_gsi(g.gsi, v, g.level, g.active_low, false);
        }
    }
    dev.set_intx_disabled(false);
    Some(g.gsi)
}

/// Mask or unmask the interrupt input `gsi` ([`setup_intx`]) at the
/// IOAPIC: a level that a driver process has yet to quieten would come
/// again at once. Also from the handler of that input.
pub fn mask_intx(gsi: u32, masked: bool) {
    let lines = LINES.lock();
    if let Some(l) = lines.iter().find(|l| l.gsi == gsi) {
        crate::apic::route_gsi(l.gsi, l.vector, l.level, l.active_low, masked);
    }
}

/// Take a handler [`setup_intx`] added off its line (an unloaded
/// module's). The line and its vector stay.
pub fn remove_intx(handler: fn(usize), ctx: usize) {
    for l in LINES.lock().iter_mut() {
        l.handlers.retain(|&(h, c)| !(h as usize == handler as usize && c == ctx));
    }
}

/// Program and unmask the INTx lines (from [`start`]).
fn start_intx() {
    let lines = LINES.lock();
    for l in lines.iter() {
        if crate::apic::route_gsi(l.gsi, l.vector, l.level, l.active_low, false) {
            crate::println!(
                "intx: GSI {} ({}, active {}) on vector {:#x}, {} device(s)",
                l.gsi,
                if l.level { "level" } else { "edge" },
                if l.active_low { "low" } else { "high" },
                l.vector,
                l.handlers.len()
            );
        }
    }
}

/// Interrupts taken on `vector` so far.
pub fn count(vector: u8) -> u64 {
    COUNT[vector as usize].load(Ordering::Relaxed)
}

/// Device interrupts taken in all.
pub fn total() -> u64 {
    COUNT.iter().map(|c| c.load(Ordering::Relaxed)).sum()
}

/// "0x30 (CPU 0): 12, ...": interrupts taken per allocated vector.
pub fn summary() -> alloc::string::String {
    let ts = TARGETS.lock();
    let mut s = alloc::string::String::new();
    for t in ts.iter() {
        if !s.is_empty() {
            s.push_str(", ");
        }
        s.push_str(&alloc::format!("{:#x} (APIC {}): {}", t.vector, t.apic, count(t.vector)));
    }
    s
}

/// Completions that only a timed re-check found (lost interrupts).
pub fn missed() -> u64 {
    MISSED.load(Ordering::Relaxed)
}

/// Waits on interrupt-driven events so far: (slept, polled because the
/// caller could not sleep).
pub fn waits() -> (u64, u64) {
    (BLOCKED.load(Ordering::Relaxed), POLLED.load(Ordering::Relaxed))
}

fn count_wait(blocked: bool) {
    if live() {
        if blocked { &BLOCKED } else { &POLLED }.fetch_add(1, Ordering::Relaxed);
    }
}

// ---- MSI ----

/// Enable single-vector MSI on `dev` for `vector` (INTx is masked).
pub fn enable_msi(dev: &pci::Device, vector: u8) -> bool {
    let Some(cap) = dev.find_cap(CAP_MSI) else { return false };
    let apic = boot_apic();
    let ctl = dev.read16(cap + 2);
    let mut ts = TARGETS.lock();
    // Disabled while programming; one message (MME 0).
    dev.write16(cap + 2, ctl & !(1 | 7 << 4));
    write_msi(dev, cap, vector, apic);
    if ctl & 1 << 8 != 0 {
        // Per-vector masking: unmask vector 0.
        let mask = if ctl & 1 << 7 != 0 { cap + 0x10 } else { cap + 0x0c };
        dev.write(mask, dev.read(mask) & !1);
    }
    dev.set_intx_disabled(true);
    if live() {
        dev.write16(cap + 2, (ctl & !(7 << 4)) | 1);
    }
    ts.push(Target { vector, slot: Slot::Msi { dev: *dev, cap }, apic });
    true
}

fn write_msi(dev: &pci::Device, cap: u8, vector: u8, apic: u32) {
    let (addr, data) = message(dev, vector, apic);
    let ctl = dev.read16(cap + 2);
    dev.write(cap + 4, addr as u32);
    if ctl & 1 << 7 != 0 {
        dev.write(cap + 8, (addr >> 32) as u32);
        dev.write16(cap + 0x0c, data as u16);
    } else {
        dev.write16(cap + 8, data as u16);
    }
}

fn msi_mask(dev: &pci::Device, cap: u8, masked: bool) {
    let ctl = dev.read16(cap + 2);
    if ctl & 1 << 8 == 0 {
        return;
    }
    let off = if ctl & 1 << 7 != 0 { cap + 0x10 } else { cap + 0x0c };
    let m = dev.read(off);
    dev.write(off, if masked { m | 1 } else { m & !1 });
}

// ---- MSI-X ----

/// The MSI-X capability of a device and its mapped vector table.
pub struct MsiX {
    dev: pci::Device,
    cap: u8,
    table: *mut u32,
    size: u16,
}

unsafe impl Send for MsiX {}
unsafe impl Sync for MsiX {}

impl MsiX {
    /// Find and map the MSI-X table of `dev`. All entries start masked.
    pub fn find(dev: &pci::Device) -> Option<MsiX> {
        if !enabled() {
            return None;
        }
        let cap = dev.find_cap(CAP_MSIX)?;
        let ctl = dev.read16(cap + 2);
        let size = (ctl & 0x7ff) + 1;
        let t = dev.read(cap + 4);
        let bir = (t & 7) as u8;
        if bir > 5 || dev.read(0x10 + bir * 4) & 1 != 0 {
            return None;
        }
        let base = dev.bar(bir);
        if base == 0 {
            return None;
        }
        let phys = base + (t & !7) as u64;
        let table = {
            let mut l = TABLES.lock();
            match l.iter().find(|x| (x.0, x.1) == (phys, size)) {
                Some(x) => x.2 as *mut u32,
                None => {
                    let p = crate::mm::mmio::map(phys, size as u64 * 16) as *mut u32;
                    l.push((phys, size, p as usize));
                    p
                }
            }
        };
        let m = MsiX { dev: *dev, cap, table, size };
        for i in 0..size {
            m.mask(i, true);
        }
        Some(m)
    }

    /// Table entries (vectors the device can use).
    pub fn size(&self) -> u16 {
        self.size
    }

    fn entry(&self, i: u16) -> *mut u32 {
        unsafe { self.table.add(i as usize * 4) }
    }

    /// Point entry `i` at `vector` and unmask it.
    pub fn set(&self, i: u16, vector: u8) {
        if i >= self.size {
            return;
        }
        let apic = boot_apic();
        let mut ts = TARGETS.lock();
        write_entry(&self.dev, self.entry(i), vector, apic);
        ts.push(Target { vector, slot: Slot::MsiX { entry: self.entry(i) as usize, dev: self.dev, cap: self.cap }, apic });
    }

    pub fn mask(&self, i: u16, masked: bool) {
        if i < self.size {
            entry_mask(self.entry(i), masked);
        }
    }

    /// Turn MSI-X on (and INTx off); the messages flow once [`start`]
    /// lifts the function mask.
    pub fn enable(&self) {
        let ctl = self.dev.read16(self.cap + 2);
        self.dev.set_intx_disabled(true);
        if live() {
            self.dev.write16(self.cap + 2, (ctl | 1 << 15) & !(1 << 14));
        } else {
            self.dev.write16(self.cap + 2, ctl | 1 << 15 | 1 << 14);
            FUNCTIONS.lock().push((self.dev, self.cap));
        }
    }
}

fn entry_mask(e: *mut u32, masked: bool) {
    unsafe {
        let c = read_volatile(e.add(3));
        write_volatile(e.add(3), if masked { c | 1 } else { c & !1 });
    }
}

/// Program an MSI-X entry (masked while it changes) and unmask it.
fn write_entry(dev: &pci::Device, e: *mut u32, vector: u8, apic: u32) {
    let (addr, data) = message(dev, vector, apic);
    entry_mask(e, true);
    unsafe {
        write_volatile(e, addr as u32);
        write_volatile(e.add(1), (addr >> 32) as u32);
        write_volatile(e.add(2), data);
    }
    entry_mask(e, false);
}

/// One vector for `dev`: MSI-X entry 0 if `msix` and the device has it,
/// else MSI. Returns the vector and which kind it is.
pub fn setup(dev: &pci::Device, msix: bool, handler: fn(usize), ctx: usize) -> Option<(u8, &'static str)> {
    if !enabled() {
        return None;
    }
    if msix {
        if let Some(m) = MsiX::find(dev) {
            let v = alloc(handler, ctx)?;
            m.set(0, v);
            m.enable();
            return Some((v, "MSI-X"));
        }
    }
    dev.find_cap(CAP_MSI)?;
    let v = alloc(handler, ctx)?;
    if !enable_msi(dev, v) {
        free(v);
        return None;
    }
    Some((v, "MSI"))
}

/// Mask or unmask the message of `vector` (MSI only with per-vector
/// masking).
pub fn mask(vector: u8, masked: bool) {
    let ts = TARGETS.lock();
    for t in ts.iter().filter(|t| t.vector == vector) {
        match t.slot {
            Slot::Msi { dev, cap } => msi_mask(&dev, cap, masked),
            Slot::MsiX { entry, .. } => entry_mask(entry as *mut u32, masked),
        }
    }
}

/// The LAPICs and the other processors are running: spread the vectors
/// over the online CPUs and let waiting threads block.
pub fn start() {
    if !crate::apic::active() {
        // No LAPIC: messages have nowhere to go; keep polling.
        return;
    }
    let cpus: Vec<u32> = crate::smp::online().map(|c| c.apic_id.load(Ordering::Relaxed)).collect();
    let mut ts = TARGETS.lock();
    for (n, t) in ts.iter_mut().enumerate() {
        let apic = cpus.get(n % cpus.len().max(1)).copied().unwrap_or(t.apic);
        t.apic = apic;
        match t.slot {
            Slot::Msi { dev, cap } => write_msi(&dev, cap, t.vector, apic),
            Slot::MsiX { entry, dev, .. } => write_entry(&dev, entry as *mut u32, t.vector, apic),
        }
    }
    // Messages on: MSI enable, MSI-X function mask off.
    for t in ts.iter() {
        if let Slot::Msi { dev, cap } = t.slot {
            let ctl = dev.read16(cap + 2);
            dev.write16(cap + 2, (ctl & !(7 << 4)) | 1);
        }
    }
    for (dev, cap) in FUNCTIONS.lock().drain(..) {
        let ctl = dev.read16(cap + 2);
        dev.write16(cap + 2, (ctl | 1 << 15) & !(1 << 14));
    }
    let n = ts.len();
    drop(ts);
    start_intx();
    LIVE.store(true, Ordering::Release);
    if n > 0 {
        crate::println!("msi: {n} vector(s) over {} CPU(s)", cpus.len());
    }
}

/// The CPU (LAPIC id) `vector` is delivered to.
pub fn destination(vector: u8) -> Option<u32> {
    TARGETS.lock().iter().find(|t| t.vector == vector).map(|t| t.apic)
}

// ---- Waiting for interrupts ----

/// How often a waiting thread re-checks its condition by itself, in
/// ticks: the safety net against a lost interrupt.
const RECHECK_TICKS: u64 = 20;

/// Polls (each with a device register read) before a wait goes to sleep.
const SPIN_POLLS: u32 = 16;

/// Something an interrupt handler signals and threads wait for: a
/// counter of signals, a wait queue and an optional hook that runs in the
/// handler (for consumers that are not waiting threads).
pub struct Event {
    signals: AtomicU64,
    wait: WaitQueue,
    hook: AtomicUsize,
    /// A vector is assigned: waits may block.
    armed: AtomicBool,
}

impl Event {
    pub const fn new() -> Event {
        Event { signals: AtomicU64::new(0), wait: WaitQueue::new(), hook: AtomicUsize::new(0), armed: AtomicBool::new(false) }
    }

    /// A leaked event, for handler contexts.
    pub fn leak() -> &'static Event {
        alloc::boxed::Box::leak(alloc::boxed::Box::new(Event::new()))
    }

    /// Handler for [`alloc`]: the context is an `&'static Event`.
    pub fn handler(ctx: usize) {
        let e = unsafe { &*(ctx as *const Event) };
        e.signal();
    }

    /// Allocate a vector that signals this event.
    pub fn vector(&'static self) -> Option<u8> {
        let v = alloc(Event::handler, self as *const Event as usize)?;
        self.armed.store(true, Ordering::Release);
        Some(v)
    }

    /// Mark as interrupt-driven (the caller set up a vector signalling it).
    pub fn arm(&self) {
        self.armed.store(true, Ordering::Release);
    }

    pub fn armed(&self) -> bool {
        self.armed.load(Ordering::Acquire)
    }

    /// Run `f` in interrupt context on every signal.
    pub fn set_hook(&self, f: fn()) {
        self.hook.store(f as usize, Ordering::Release);
    }

    /// From the interrupt handler: count, run the hook, wake the waiters.
    pub fn signal(&self) {
        self.signals.fetch_add(1, Ordering::AcqRel);
        let h = self.hook.load(Ordering::Acquire);
        if h != 0 {
            let f: fn() = unsafe { core::mem::transmute(h) };
            f();
        }
        self.wait.wake_all();
    }

    pub fn signals(&self) -> u64 {
        self.signals.load(Ordering::Acquire)
    }

    /// Whether a wait right now would block (interrupts are delivered and
    /// the caller is a thread that may sleep). Interrupts being disabled
    /// does not prevent it: API calls run that way (the gate is an
    /// interrupt gate) and the switch restores the flag; interrupt
    /// handlers and spin lock holders may not sleep.
    pub fn can_block(&self) -> bool {
        self.armed()
            && live()
            && crate::smp::this().irq_depth.load(Ordering::Relaxed) == 0
            && crate::sync::held_spin_locks() == 0
            && crate::task::sched::current_opt().is_some_and(|t| !t.is_idle())
    }

    /// Wait up to `ms` milliseconds for `cond`. Interrupt-driven, the
    /// thread sleeps until a signal (re-checking every RECHECK_TICKS in
    /// case one is lost); otherwise `cond` is polled, yielding the CPU,
    /// with `pace` (an uncached device register read) between polls,
    /// which also estimates time while the timer is not running yet.
    /// `cond` runs with the wait queue locked: it may only read the
    /// device, never take a lock an interrupt handler holds.
    pub fn wait(&self, ms: u64, mut pace: impl FnMut(), mut cond: impl FnMut() -> bool) -> bool {
        if !self.can_block() {
            if self.armed() {
                count_wait(false);
            }
            return poll(ms, pace, cond);
        }
        // A fast device answers within a few register reads: catching
        // that saves the sleep and the wake-up (an interrupt, often an IPI).
        for _ in 0..SPIN_POLLS {
            if cond() {
                return true;
            }
            pace();
        }
        count_wait(true);
        let deadline = crate::irq::ticks() + (ms * crate::irq::HZ / 1000).max(1);
        loop {
            if cond() {
                return true;
            }
            let now = crate::irq::ticks();
            if now >= deadline {
                return cond();
            }
            let until = deadline.min(now + RECHECK_TICKS);
            let seen = self.signals();
            // `cond` may consume what it found (a FIFO read): a true result
            // seen while going to sleep must not be checked again.
            let mut met = false;
            let woke = self.wait.wait_uninterruptible_until(until, || {
                met = met || (self.signals() == seen && cond());
                met || self.signals() != seen
            });
            if met {
                return true;
            }
            if !woke && cond() {
                MISSED.fetch_add(1, Ordering::Relaxed);
                return true;
            }
        }
    }

    /// Wait until the signal count differs from `seen` (or `ms` pass).
    /// For drivers whose completion check needs locks: snapshot
    /// [`Event::signals`], check, then wait for the next signal.
    pub fn wait_signal(&self, seen: u64, ms: u64) -> bool {
        if !self.can_block() {
            if self.armed() {
                count_wait(false);
            }
            crate::task::sched::yield_now();
            return true;
        }
        count_wait(true);
        let deadline = crate::irq::ticks() + (ms * crate::irq::HZ / 1000).max(1);
        self.wait.wait_uninterruptible_until(deadline, || self.signals() != seen)
    }
}

/// Poll `cond` for up to `ms` milliseconds, yielding the CPU after the
/// first hundred polls. Before the timer runs (during boot) time is
/// estimated from the polls, each of which includes `pace`.
pub fn poll(ms: u64, mut pace: impl FnMut(), mut cond: impl FnMut() -> bool) -> bool {
    // Under a spin lock interrupts are off and the CPU cannot be given
    // away. On the CPU that runs the clock it stands still meanwhile: the
    // time-stamp counter does not.
    let rate = crate::rtc::tsc_per_ms();
    if rate != 0 && crate::sync::held_spin_locks() != 0 {
        let start = crate::arch::rdtsc();
        loop {
            if cond() {
                return true;
            }
            if crate::arch::rdtsc().wrapping_sub(start) > ms.saturating_mul(rate) {
                return cond();
            }
            pace();
            crate::smp::service_tlb();
            core::hint::spin_loop();
        }
    }
    let t0 = crate::irq::ticks();
    let limit = ms * crate::irq::HZ / 1000;
    let mut polls = 0u64;
    loop {
        if cond() {
            return true;
        }
        pace();
        polls += 1;
        let now = crate::irq::ticks();
        let expired = if now != t0 { now - t0 > limit } else { polls > ms * 1000 };
        if expired {
            return cond();
        }
        if polls > 100 {
            crate::task::sched::yield_now();
            // A program's call (KMOD LOAD) comes here with interrupts off.
            // With no other thread ready the clock would stand still, and
            // this loop with it, for good. Where the CPU may be given away
            // an interrupt may come as well.
            if !crate::arch::interrupts_enabled() && crate::sync::held_spin_locks() == 0 {
                crate::arch::enable_interrupts();
                core::hint::spin_loop();
                crate::arch::disable_interrupts();
            }
        }
        core::hint::spin_loop();
    }
}
