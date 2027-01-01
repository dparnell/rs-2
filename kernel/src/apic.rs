//! Local APIC and IOAPIC.
//!
//! Replaces the 8259 PICs once ACPI has described the interrupt
//! controllers: the LAPIC timer drives the scheduler tick and legacy ISA
//! interrupts are routed through the IOAPIC to the same vectors the PIC used
//! (IRQ_BASE + irq), so the rest of the kernel does not care which is
//! active.
//!
//! Where the processor has it, the local APIC runs in x2APIC mode: its
//! registers are MSRs instead of a memory page, an IPI is one write with no
//! wait for the previous one to be accepted, and in a virtual machine an
//! EOI or IPI costs far less than an emulated MMIO access (hypervisors
//! virtualise the MSRs). `nox2apic` on the kernel command line keeps the
//! xAPIC page; firmware that left x2APIC on is followed (there is no way
//! back without turning the APIC off).

use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use crate::arch::{inb, outb};
use crate::trap::IRQ_BASE;

static ACTIVE: AtomicBool = AtomicBool::new(false);
static LAPIC: AtomicU64 = AtomicU64::new(0);
static IOAPIC: AtomicU64 = AtomicU64::new(0);
/// LAPIC timer count per kernel tick (calibrated on the boot processor).
static TIMER_COUNT: AtomicU64 = AtomicU64::new(0);

pub const SPURIOUS: u8 = 0xff;

/// The local APICs are in x2APIC mode (all of them: the boot processor
/// decides, the others follow in [`init_ap`]).
static X2: AtomicBool = AtomicBool::new(false);
const MSR_APIC_BASE: u32 = 0x1b;
const APIC_BASE_ENABLE: u64 = 1 << 11;
const APIC_BASE_X2: u64 = 1 << 10;
/// An xAPIC register's MSR in x2APIC mode.
const fn x2_msr(off: usize) -> u32 {
    0x800 + (off >> 4) as u32
}

pub fn x2apic() -> bool {
    X2.load(Ordering::Relaxed)
}

fn lapic_reg(off: usize) -> *mut u32 {
    (LAPIC.load(Ordering::Relaxed) as usize + off) as *mut u32
}

fn lapic_read(off: usize) -> u32 {
    if x2apic() {
        return unsafe { crate::arch::rdmsr(x2_msr(off)) } as u32;
    }
    unsafe { read_volatile(lapic_reg(off)) }
}

fn lapic_write(off: usize, v: u32) {
    if x2apic() {
        return unsafe { crate::arch::wrmsr(x2_msr(off), v as u64) };
    }
    unsafe { write_volatile(lapic_reg(off), v) }
}

/// Turn x2APIC mode on for this processor (the boot processor decides
/// with `choose`; the others do as it did).
fn enter_x2(choose: bool) {
    let base = unsafe { crate::arch::rdmsr(MSR_APIC_BASE) };
    if choose {
        let has = crate::arch::cpuid(1, 0).2 & (1 << 21) != 0;
        let off = crate::boot_info().cmdline().split_whitespace().any(|w| w.eq_ignore_ascii_case("nox2apic"));
        // (Firmware may have turned it on already: then it stays.)
        X2.store(base & APIC_BASE_X2 != 0 || (has && !off), Ordering::Relaxed);
    }
    if x2apic() && base & APIC_BASE_X2 == 0 {
        // From xAPIC mode (enabled first), never straight from disabled.
        unsafe {
            crate::arch::wrmsr(MSR_APIC_BASE, base | APIC_BASE_ENABLE);
            crate::arch::wrmsr(MSR_APIC_BASE, base | APIC_BASE_ENABLE | APIC_BASE_X2);
        }
    }
}

/// Its registers are reached through an index: one at a time.
static PIN_LOCK: crate::sync::SpinLock<()> = crate::sync::SpinLock::new(());

/// Write an input's entry (its lower half `lo`), for this processor.
fn write_pin(pin: u32, lo: u32) {
    let _g = PIN_LOCK.lock();
    let hi = crate::iommu::interrupts::pin(lo as u8, id() as u32, lo & 1 << 15 != 0);
    ioapic_write(0x10 + pin * 2 + 1, hi);
    ioapic_write(0x10 + pin * 2, lo);
}

/// Interrupts are remapped from now on: have the inputs in use say so. Only
/// the upper halves change, so none is lost.
pub fn rewrite_pins() {
    for pin in 0..PINS.load(Ordering::Relaxed) {
        let _g = PIN_LOCK.lock();
        let (lo, hi) = (ioapic_read(0x10 + pin * 2), ioapic_read(0x10 + pin * 2 + 1));
        if lo as u8 != 0 && hi & 1 << 16 == 0 {
            ioapic_write(0x10 + pin * 2 + 1, crate::iommu::interrupts::pin(lo as u8, hi >> 24, lo & 1 << 15 != 0));
        }
    }
}

fn ioapic_write(reg: u32, v: u32) {
    let base = IOAPIC.load(Ordering::Relaxed) as *mut u32;
    unsafe {
        write_volatile(base, reg);
        write_volatile(base.add(4), v);
    }
}

fn ioapic_read(reg: u32) -> u32 {
    let base = IOAPIC.load(Ordering::Relaxed) as *mut u32;
    unsafe {
        write_volatile(base, reg);
        read_volatile(base.add(4))
    }
}

pub fn active() -> bool {
    ACTIVE.load(Ordering::Relaxed)
}

pub fn eoi() {
    lapic_write(0xb0, 0);
}

pub fn id() -> u8 {
    if x2apic() {
        // (The whole register is the ID; MADT IDs are 8 bits.)
        return lapic_read(0x20) as u8;
    }
    (lapic_read(0x20) >> 24) as u8
}

/// Route ISA `irq` to its usual vector, honouring ACPI overrides.
pub fn route_irq(irq: u8) {
    let Some(info) = crate::acpi::info() else { return };
    let mut gsi = irq as u32;
    let mut flags = 0u16;
    if let Some(o) = info.overrides.iter().find(|o| o.irq == irq) {
        gsi = o.gsi;
        flags = o.flags;
    }
    let Some(io) = info.ioapics.iter().find(|i| gsi >= i.gsi_base) else { return };
    let pin = gsi - io.gsi_base;
    let mut lo = (IRQ_BASE as u32) + irq as u32;
    // Polarity: 3 = active low. Trigger: 3 = level.
    if flags & 3 == 3 {
        lo |= 1 << 13;
    }
    if (flags >> 2) & 3 == 3 {
        lo |= 1 << 15;
    }
    write_pin(pin, lo);
}

/// Enable this application processor's LAPIC with the same periodic
/// timer as the boot processor.
pub fn init_ap() {
    enter_x2(false);
    lapic_write(0x80, 0);
    lapic_write(0xf0, 0x100 | SPURIOUS as u32);
    lapic_write(0x3e0, 0x3);
    lapic_write(0x320, (1 << 17) | IRQ_BASE as u32);
    lapic_write(0x380, TIMER_COUNT.load(Ordering::Relaxed) as u32);
}

/// Stop this CPU's timer: an idle processor other than the boot one
/// waits for an interrupt without the periodic tick (see
/// [`crate::cpupower`]).
pub fn timer_stop() {
    lapic_write(0x380, 0);
}

/// Restart this CPU's periodic timer.
pub fn timer_start() {
    timer_every(1);
}

/// Have this CPU's timer interrupt every `ticks` ticks from now on.
pub fn timer_every(ticks: u64) {
    lapic_write(0x380, (TIMER_COUNT.load(Ordering::Relaxed) * ticks).clamp(1, u32::MAX as u64) as u32);
}

fn icr(dest: u32, low: u32) {
    if x2apic() {
        // One write, nothing to wait for. WRMSR to the ICR does not order
        // the memory writes before it (Intel SDM 10.12.3): fence them, as
        // the target reads what they wrote (TLB shootdown counters).
        unsafe {
            core::arch::asm!("mfence", "lfence", options(nostack, preserves_flags));
            crate::arch::wrmsr(x2_msr(0x300), (dest as u64) << 32 | low as u64);
        }
        return;
    }
    // Wait for a previous IPI to be accepted (delivery status), then:
    // destination and command are two writes: an interrupt between them
    // whose handler sends an IPI (the timer wakes a thread) would send
    // this one to its destination.
    crate::arch::without_interrupts(|| {
        while lapic_read(0x300) & (1 << 12) != 0 {
            core::hint::spin_loop();
        }
        lapic_write(0x310, dest << 24);
        lapic_write(0x300, low);
    });
}

/// Fixed-delivery IPI.
pub fn send_ipi(dest: u32, vector: u8) {
    icr(dest, vector as u32);
}

/// INIT IPI (assert, level).
pub fn send_init(dest: u32) {
    icr(dest, 0x4500);
}

/// STARTUP IPI: the AP starts in real mode at `page` << 12.
pub fn send_startup(dest: u32, page: u8) {
    icr(dest, 0x4600 | page as u32);
}

pub fn mask_irq(irq: u8) {
    let Some(info) = crate::acpi::info() else { return };
    let gsi = info.overrides.iter().find(|o| o.irq == irq).map_or(irq as u32, |o| o.gsi);
    let Some(io) = info.ioapics.iter().find(|i| gsi >= i.gsi_base) else { return };
    let pin = gsi - io.gsi_base;
    let _g = PIN_LOCK.lock();
    let lo = ioapic_read(0x10 + pin * 2);
    ioapic_write(0x10 + pin * 2, lo | (1 << 16));
}

/// Inputs of the (first) IOAPIC.
static PINS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// Program the IOAPIC input of `gsi` (a PCI interrupt routed by ACPI)
/// for `vector` on this CPU: level or edge, active low or high, masked
/// or not. False if the GSI is not on the IOAPIC the kernel drives.
pub fn route_gsi(gsi: u32, vector: u8, level: bool, active_low: bool, masked: bool) -> bool {
    let Some(info) = crate::acpi::info() else { return false };
    let Some(io) = info.ioapics.first() else { return false };
    if !active() || gsi < io.gsi_base || gsi - io.gsi_base >= PINS.load(Ordering::Relaxed) {
        return false;
    }
    let pin = gsi - io.gsi_base;
    let mut lo = vector as u32;
    if active_low {
        lo |= 1 << 13;
    }
    if level {
        lo |= 1 << 15;
    }
    if masked {
        lo |= 1 << 16;
    }
    write_pin(pin, lo);
    true
}

/// How long the timer is measured.
const MS: u32 = 50;

/// The LAPIC timer's and the time-stamp counter's counts in [`MS`]
/// milliseconds, and the clock they were timed by: the PIT or, on PCs where
/// it stands still (recent Intel laptops switch its clock off), the ACPI
/// power management timer or the rate CPUID gives. `nopit` on the kernel
/// command line leaves the PIT out.
fn calibrate() -> (u32, u64, &'static str) {
    if !crate::boot_info().cmdline().split_whitespace().any(|w| w == "nopit") {
        if let Some((l, t)) = by_pit() {
            return (l, t, "the PIT");
        }
        crate::println!("apic: the PIT does not count");
    }
    if let Some((l, t)) = by_pm_timer() {
        return (l, t, "the ACPI timer");
    }
    crate::println!("apic: no ACPI timer that counts");
    let (rate, name) = match cpuid_tsc_per_ms() {
        Some(r) => (r, "CPUID's rate"),
        // Wrong, but the machine runs.
        None => (2_000_000, "a guess: 2 GHz"),
    };
    let t0 = start_count();
    while crate::arch::rdtsc().wrapping_sub(t0) < rate * MS as u64 {
        core::hint::spin_loop();
    }
    let (l, t) = counted(t0);
    (l, t, name)
}

/// Whether [`MS`] milliseconds from `tsc0` may not be over yet: twice as long
/// on a processor of 10 GHz, 0.4 s on one of 2.5. By the time-stamp counter,
/// as a port read takes 5 us on some PCs (20 million of them: 105 s on a
/// Zenbook, whose PIT moves a little but never gets to its end).
fn in_time(tsc0: u64) -> bool {
    crate::arch::rdtsc().wrapping_sub(tsc0) < 20_000_000 * MS as u64
}

fn start_count() -> u64 {
    lapic_write(0x380, 0xffff_ffff);
    crate::arch::rdtsc()
}

fn counted(tsc0: u64) -> (u32, u64) {
    (0xffff_ffff - lapic_read(0x390), crate::arch::rdtsc().wrapping_sub(tsc0))
}

/// By the PIT's channel 2, polled (counting PIT interrupts is not reliable:
/// under emulation they can arrive late, and the timer then ran 1.5 times
/// slow under QEMU). `None` if it does not count.
fn by_pit() -> Option<(u32, u64)> {
    unsafe fn counter() -> u16 {
        outb(0x43, 0x80); // latch channel 2
        let lo = inb(0x42) as u16;
        (inb(0x42) as u16) << 8 | lo
    }
    unsafe {
        // Gate low (speaker off), channel 2 mode 0, the count for 50 ms.
        let p61 = inb(0x61) & !0x03;
        outb(0x61, p61);
        outb(0x43, 0xb0);
        let count = (1_193_182 * MS / 1000) as u16;
        outb(0x42, count as u8);
        outb(0x42, (count >> 8) as u8);
        // Gate high starts the count; OUT (bit 5) rises at zero.
        outb(0x61, p61 | 0x01);
        let t0 = start_count();
        let first = counter();
        // (Each look takes microseconds.)
        let mut ok = (0..1000).any(|_| counter() != first);
        while ok && inb(0x61) & 0x20 == 0 {
            ok = in_time(t0);
            core::hint::spin_loop();
        }
        let r = counted(t0);
        outb(0x61, p61);
        ok.then_some(r)
    }
}

/// By the ACPI power management timer: 3.579545 MHz, 24 bits at least.
fn by_pm_timer() -> Option<(u32, u64)> {
    let port = crate::acpi::info()?.pm_timer as u16;
    if port == 0 {
        return None;
    }
    let read = || unsafe { crate::arch::inl(port) } & 0xff_ffff;
    let first = read();
    if !(0..1000).any(|_| read() != first) {
        return None;
    }
    let p0 = read();
    let t0 = start_count();
    while read().wrapping_sub(p0) & 0xff_ffff < 3_579_545 / 1000 * MS + 545 * MS / 1000 {
        if !in_time(t0) {
            return None;
        }
        core::hint::spin_loop();
    }
    Some(counted(t0))
}

/// The time-stamp counter's rate as the processor states it: the crystal's
/// times their ratio (leaf 15h), or its base frequency (16h).
pub fn cpuid_tsc_per_ms() -> Option<u64> {
    let max = crate::arch::cpuid(0, 0).0;
    if max >= 0x15 {
        let (den, num, hz, _) = crate::arch::cpuid(0x15, 0);
        if den != 0 && num != 0 && hz != 0 {
            return Some(hz as u64 * num as u64 / den as u64 / 1000);
        }
    }
    let mhz = if max >= 0x16 { crate::arch::cpuid(0x16, 0).0 & 0xffff } else { 0 };
    (mhz != 0).then_some(mhz as u64 * 1000)
}

/// Switch from the PICs to the APICs. The PIT keeps ticking through the
/// PIC (where it runs at all) until the LAPIC timer has been measured.
pub fn init() -> bool {
    let Some(info) = crate::acpi::info() else { return false };
    if info.lapic == 0 || info.ioapics.is_empty() {
        return false;
    }
    LAPIC.store(crate::mm::mmio::map(info.lapic, 4096) as u64, Ordering::Relaxed);
    enter_x2(true);
    IOAPIC.store(crate::mm::mmio::map(info.ioapics[0].address, 4096) as u64, Ordering::Relaxed);
    // Mask every IOAPIC input first.
    let max = (ioapic_read(1) >> 16) & 0xff;
    PINS.store(max + 1, Ordering::Relaxed);
    for pin in 0..=max {
        ioapic_write(0x10 + pin * 2, 1 << 16);
    }
    // Enable the LAPIC.
    lapic_write(0x80, 0);
    lapic_write(0xf0, 0x100 | SPURIOUS as u32);
    crate::bootdiag::note(format_args!("apic: on, measuring its timer"));
    lapic_write(0x3e0, 0x3); // divide by 16
    lapic_write(0x320, 1 << 16); // masked, one shot
    let (elapsed, tsc, clock) = calibrate();
    // The time-stamp counter's rate too: the system clock counts with it.
    crate::rtc::set_tsc_rate(tsc / MS as u64);
    let per_tick = elapsed / MS;
    // Retire the PICs.
    crate::arch::disable_interrupts();
    unsafe {
        outb(0x21, 0xff);
        outb(0xa1, 0xff);
    }
    ACTIVE.store(true, Ordering::Relaxed);
    // Periodic LAPIC timer at the kernel tick rate on IRQ 0's vector.
    TIMER_COUNT.store(per_tick.max(1) as u64, Ordering::Relaxed);
    lapic_write(0x320, (1 << 17) | IRQ_BASE as u32);
    lapic_write(0x380, per_tick.max(1));
    for irq in [1u8, 4, 12] {
        route_irq(irq);
    }
    crate::arch::enable_interrupts();
    crate::println!(
        "apic: {} mode, lapic timer {} counts/tick (measured with {clock}), ioapic {} inputs",
        if x2apic() { "x2APIC" } else { "xAPIC" },
        per_tick,
        max + 1
    );
    true
}
