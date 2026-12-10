//! Parallel ports as a loadable module, `PARPORT.KMD` (docs/MODULES.md):
//! the hardware behind LPT1-LPT3, as IBM's PRINT01.SYS drives it (its
//! disassembly studied with print01.sym; the notes are in docs/PRINTING.md
//! "The parallel port driver"), with the IEEE 1284 modes of IBM's
//! PAR1284.SYS (known here from its symbol file). The kernel keeps the
//! LPT devices, their IOCtl settings, the spooler and the hard-error
//! pop-up (`kernel/src/parport.rs`) and calls this module through the
//! DDK's parallel port class (DDK 2.1) for the port itself.
//!
//! Ports are found through ACPI (PNP0400/PNP0401 devices: the I/O range
//! of `_CRS`, a second range at base+400h for the ECP registers, the
//! interrupt), PCI parallel cards (class 07h subclass 01h: BAR 0 the
//! port, BAR 1 the ECP registers, offered to this module's probe) and,
//! for what neither lists, by probing the standard addresses (whose data
//! latch reads back). The BIOS data area that PRINT01 reads (40:08) is
//! not filled under UEFI. 378h is LPT1, 278h LPT2 and 3BCh LPT3; other
//! ports take the free names in the order found. The search runs when
//! the kernel first asks (at boot after ACPI and PCI).
//!
//! Output (compatibility mode) puts each byte on the data lines and
//! strobes it once the printer reports ready (not busy, selected, paper,
//! no fault); the printer's acknowledge pulse interrupts (control bit
//! 10h, the port's ISA level, or a card's PCI interrupt) and wakes the
//! writing thread, which sleeps meanwhile. A port without a usable
//! interrupt is polled a millisecond at a time.
//!
//! Ports with an ECP chip (an extended control register at base+402h
//! that behaves as one) write through the chip's FIFO by default
//! (PRT_SETDATAXFERMODE 1: the chip handshakes each byte itself) and in
//! ECP mode when asked (PRT_SETCOMMMODE 4: IEEE 1284 negotiation, then
//! the ECP data FIFO; the compatibility FIFO when the printer refuses);
//! EPP ports write through the EPP data register (compatibility mode
//! when nothing answers). The IEEE 1284 device ID is read in byte mode
//! on bidirectional ports, else in nibble mode (PRT_QUERDEVICEID). The
//! protocol steps are in crates/parport (`ieee1284` here), host-tested
//! against a simulated port; this file gives them port I/O, sleeping
//! and the interrupt.
//!
//! Kernel command line: `lptpoll` polls every port (no interrupts);
//! `lptstall=BYTES,MS` makes the ports report "out of paper" for MS ms
//! after every BYTES bytes (testing the timeout: QEMU's port is never
//! busy).

#![no_std]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};

use ieee1284::{CAP_BYTE, CAP_ECP, CAP_EPP, CTR_IDLE, CTR_INTEN, CTR_SELECT, ECR_NOINTR, ECR_PS2, STS_ACK, STS_BUSY, STS_ERROR, STS_PAPER, STS_SELECT, Waited};
use rs2_ddk::parport::{self, Ports};
use rs2_ddk::port::{inb, outb};
use rs2_ddk::sync::SpinLock;
use rs2_ddk::{acpi, irq, kernel, log, pci, thread, time, Event, ParportInfo, ParportWrite, PciMatch, IRQ_WANT_INTX, PARPORT_NO_IRQ};

rs2_ddk::module! {
    name: "parallel ports",
    init: init,
    pci: [PciMatch::class(7, 1)],
    probe: probe,
    exit: exit,
}

const NPORTS: usize = 3;
const STD_BASES: [u16; NPORTS] = [0x378, 0x278, 0x3bc];

/// PRT_SETCOMMMODE values.
const COMM_EPP: u8 = 3;
const COMM_ECP: u8 = 4;
/// PRT_SETDATAXFERMODE: the ECP chip's FIFO.
const XFER_FIFO: u8 = 1;

const BAD_COMMAND: u32 = ieee1284::BAD_COMMAND;

/// A port found.
#[derive(Clone, Debug)]
struct Info {
    base: u16,
    /// The extended control register (0: none, not an ECP port).
    ecr: u16,
    /// ISA interrupt level (ACPI or the standard one).
    irq: Option<u8>,
    source: &'static str,
    pci: Option<pci::Device>,
    caps: u8,
}

impl Info {
    fn regs(&self) -> ieee1284::Port {
        ieee1284::Port { base: self.base, ecr: self.ecr }
    }
}

#[derive(Default)]
struct Modes {
    /// The printer did not negotiate ECP mode, or no EPP peripheral
    /// answered: output in compatibility mode until the mode is set again
    /// or the printer is initialised.
    ecp_refused: bool,
    epp_failed: bool,
}

/// The ports, found once.
static FOUND: SpinLock<Option<[Option<Info>; NPORTS]>> = SpinLock::new(None);
/// The search runs once; a caller on another CPU waits for it.
static SEARCHING: AtomicBool = AtomicBool::new(false);
static MODES: [SpinLock<Modes>; NPORTS] = [const { SpinLock::new(Modes { ecp_refused: false, epp_failed: false }) }; NPORTS];
/// PCI parallel cards offered to `probe`.
static CARDS: SpinLock<Vec<pci::Device>> = SpinLock::new(Vec::new());
/// Interrupt-driven: the handler is installed and ACK interrupts enabled.
static IRQ_ON: [AtomicBool; NPORTS] = [const { AtomicBool::new(false) }; NPORTS];
/// Interrupts taken, by port (the ISA handler signals every
/// interrupt-driven port on its level: the waiters check their status
/// lines).
static SIGNALS: [AtomicU64; NPORTS] = [const { AtomicU64::new(0) }; NPORTS];
/// 0 not tried, 1 interrupt-driven, 2 polled.
static IRQ_STATE: [AtomicU8; NPORTS] = [const { AtomicU8::new(0) }; NPORTS];
/// Bytes written, by port, and acknowledge interrupts.
static SENT: [AtomicU64; NPORTS] = [const { AtomicU64::new(0) }; NPORTS];
static ACKED: [AtomicU64; NPORTS] = [const { AtomicU64::new(0) }; NPORTS];
/// Wakes the port's writer; made in `init`.
static WAKE: SpinLock<[Option<&'static Event>; NPORTS]> = SpinLock::new([None; NPORTS]);
/// ISA levels taken (the handler signals each port on the level).
static LEVELS: SpinLock<[Option<u8>; NPORTS]> = SpinLock::new([None; NPORTS]);

// Testing the timeout without a printer that runs out of paper:
// `lptstall=BYTES,MS` on the kernel command line makes every port report
// "out of paper" for MS milliseconds after each BYTES bytes.
static STALL_EVERY: AtomicU64 = AtomicU64::new(0);
static STALL_MS: AtomicU64 = AtomicU64::new(0);
static STALL_UNTIL: AtomicU64 = AtomicU64::new(0);
static STALL_NEXT: AtomicU64 = AtomicU64::new(0);

fn status(base: u16) -> u8 {
    if STALL_EVERY.load(Ordering::Relaxed) != 0 && time::uptime_ms() < STALL_UNTIL.load(Ordering::Relaxed) {
        // A stalled printer (test): busy, out of paper, selected.
        return STS_PAPER | STS_SELECT | STS_ERROR | STS_ACK;
    }
    unsafe { inb(base + 1) }
}

/// Before byte number `sent` of a port: start a test stall when due.
fn stall_check(sent: u64) {
    let every = STALL_EVERY.load(Ordering::Relaxed);
    if every != 0 && sent >= STALL_NEXT.load(Ordering::Relaxed) {
        STALL_NEXT.store(sent + every, Ordering::Relaxed);
        STALL_UNTIL.store(time::uptime_ms() + STALL_MS.load(Ordering::Relaxed), Ordering::Relaxed);
        log!("parport: test stall at byte {sent}");
    }
}

fn wake(n: usize) -> Option<&'static Event> {
    WAKE.lock()[n]
}

/// The port I/O the protocol code (crates/parport) runs on: the port's
/// registers (the status read through the test stall), waits that sleep
/// until the port's interrupt or a millisecond passes.
struct Hw {
    /// The LPT index (interrupt signals), or NPORTS while probing.
    n: usize,
    base: u16,
    /// Bytes sent before this write (the test stalls count them).
    sent: u64,
}

impl Hw {
    fn new(n: usize, base: u16) -> Hw {
        Hw { n, base, sent: if n < NPORTS { SENT[n].load(Ordering::Relaxed) } else { 0 } }
    }
}

impl ieee1284::Io for Hw {
    fn inb(&mut self, port: u16) -> u8 {
        if port == self.base + 1 { status(self.base) } else { unsafe { inb(port) } }
    }

    fn outb(&mut self, port: u16, v: u8) {
        unsafe { outb(port, v) }
    }

    fn deadline(&mut self, ms: u64) -> u64 {
        time::uptime_ms() + ms.max(1)
    }

    fn expired(&mut self, d: u64) -> bool {
        time::uptime_ms() >= d
    }

    fn mark(&mut self) -> u64 {
        if self.n < NPORTS { SIGNALS[self.n].load(Ordering::Acquire) } else { 0 }
    }

    /// Sleep until the port's interrupt (re-checking every 50 ms) or,
    /// polled, a millisecond; yield where sleeping is not allowed.
    fn pause(&mut self, d: u64, mark: u64) -> bool {
        if !thread::may_sleep() {
            time::yield_now();
            return true;
        }
        if thread::interrupted() {
            return false;
        }
        let n = self.n;
        if n >= NPORTS || !IRQ_ON[n].load(Ordering::Acquire) {
            time::sleep_ms(1);
            return true;
        }
        if SIGNALS[n].load(Ordering::Acquire) != mark {
            return true;
        }
        let left = d.saturating_sub(time::uptime_ms()).clamp(1, 50);
        match wake(n) {
            Some(e) => {
                e.wait(left);
            }
            None => time::sleep_ms(1),
        }
        true
    }

    fn before_byte(&mut self, i: usize) {
        stall_check(self.sent + i as u64);
    }
}

fn caps_text(caps: u8) -> String {
    let mut s = String::from("SPP, nibble");
    for (b, t) in [(CAP_BYTE, ", byte"), (CAP_EPP, ", EPP"), (CAP_ECP, ", ECP")] {
        if caps & b != 0 {
            s.push_str(t);
        }
    }
    s
}

/// The ports ACPI lists: (base, ECR, IRQ).
fn acpi_ports() -> Vec<(u16, u16, Option<u8>)> {
    let mut v = Vec::new();
    for hid in ["PNP0400", "PNP0401"] {
        for k in 0.. {
            let Some(a) = acpi::device(hid, k) else { break };
            let ios = &a.io_base[..(a.io_count as usize).min(4)];
            let Some(&base) = ios.first() else { continue };
            let ecr = ios.iter().find(|&&b| b == base + 0x400).map_or(0, |b| b + 2);
            v.push((base, ecr, (a.irq != PARPORT_NO_IRQ).then_some(a.irq)));
        }
    }
    v
}

/// The ports, found on first use.
fn ports() -> [Option<Info>; NPORTS] {
    loop {
        if let Some(p) = FOUND.lock().as_ref() {
            return p.clone();
        }
        if !SEARCHING.swap(true, Ordering::AcqRel) {
            let found = search();
            *FOUND.lock() = Some(found.clone());
            return found;
        }
        time::yield_now();
    }
}

fn search() -> [Option<Info>; NPORTS] {
    let probe = |base: u16| ieee1284::latch_ok(&mut Hw::new(NPORTS, base), &ieee1284::Port { base, ecr: 0 });
    let mut found: Vec<Info> = Vec::new();
    for (base, ecr, irq) in acpi_ports() {
        if probe(base) {
            found.push(Info { base, ecr, irq, source: "ACPI", pci: None, caps: 0 });
        }
    }
    let cards: Vec<pci::Device> = CARDS.lock().clone();
    for d in cards {
        let i = d.0;
        let (bar0, bar1) = (d.read(0x10), d.read(0x14));
        let (base, ecr) = match ieee1284::pci_port(i.class, i.subclass, i.progif, bar0, bar1) {
            Ok(x) => x,
            Err(why) => {
                log!("PCI parallel port {:04x}:{:04x} at {}: {why}, not used", i.vendor, i.device, d.bdf());
                continue;
            }
        };
        if found.iter().any(|f| f.base == base) {
            continue;
        }
        d.enable();
        if probe(base) {
            found.push(Info { base, ecr, irq: None, source: "PCI", pci: Some(d), caps: 0 });
        }
    }
    for (i, &base) in STD_BASES.iter().enumerate() {
        if !found.iter().any(|f| f.base == base) && probe(base) {
            // PRINT01: IRQ 5 for 278h, 7 for the others.
            found.push(Info { base, ecr: 0, irq: Some(if i == 1 { 5 } else { 7 }), source: "probe", pci: None, caps: 0 });
        }
    }
    // ECP registers where ACPI or the card did not say: at base+402h
    // (not on a PCI card, whose base+400h may be anything).
    for f in found.iter_mut() {
        let mut hw = Hw::new(NPORTS, f.base);
        if f.ecr == 0 && f.pci.is_none() && ieee1284::ecr_ok(&mut hw, f.base, f.base + 0x402) {
            f.ecr = f.base + 0x402;
        } else if f.ecr != 0 && !ieee1284::ecr_ok(&mut hw, f.base, f.ecr) {
            f.ecr = 0;
        }
        f.caps = ieee1284::capabilities(&mut hw, &f.regs());
    }
    // Names: the standard addresses keep theirs, others take free ones.
    let mut slots: [Option<Info>; NPORTS] = [None, None, None];
    let mut rest = Vec::new();
    for f in found {
        match STD_BASES.iter().position(|&b| b == f.base) {
            Some(i) if slots[i].is_none() => slots[i] = Some(f),
            _ => rest.push(f),
        }
    }
    for f in rest {
        match slots.iter().position(|s| s.is_none()) {
            Some(i) => slots[i] = Some(f),
            None => log!("parallel port at {:#x} ({}): no LPT name left", f.base, f.source),
        }
    }
    for (i, s) in slots.iter().enumerate() {
        let Some(f) = s else { continue };
        log!(
            "LPT{}: parallel port at {:#x} ({}), {}{}, IRQ {}, status {:#04x}",
            i + 1,
            f.base,
            f.source,
            caps_text(f.caps),
            if f.ecr != 0 { alloc::format!(", ECR at {:#x}", f.ecr) } else { String::new() },
            f.irq.map_or(String::from("none"), |q| alloc::format!("{q}")),
            status(f.base)
        );
    }
    if slots.iter().all(|s| s.is_none()) {
        log!("parport: no parallel ports");
    }
    slots
}

fn port_info(n: usize) -> Option<Info> {
    if n >= NPORTS {
        return None;
    }
    ports()[n].clone()
}

// ---- Interrupts ----

/// An ISA level: every interrupt-driven port on it checks its lines.
unsafe extern "C" fn isa_handler(level: usize) {
    let levels = *LEVELS.lock();
    for p in 0..NPORTS {
        if levels[p] == Some(level as u8) && IRQ_ON[p].load(Ordering::Acquire) {
            signal(p);
        }
    }
}

unsafe extern "C" fn pci_handler(n: usize) {
    if n < NPORTS && IRQ_ON[n].load(Ordering::Acquire) {
        signal(n);
    }
}

fn signal(p: usize) {
    ACKED[p].fetch_add(1, Ordering::Relaxed);
    SIGNALS[p].fetch_add(1, Ordering::AcqRel);
    if let Some(e) = wake(p) {
        e.signal();
    }
}

/// Install the interrupt of port `n` on first use; polled when there is
/// none or its level is taken.
fn setup_irq(n: usize, f: &Info) {
    if IRQ_STATE[n].load(Ordering::Acquire) != 0 {
        return;
    }
    // Writers on other CPUs may get here at once: one sets the interrupt
    // up, the others see it done.
    static SETUP: SpinLock<()> = SpinLock::new(());
    let _g = SETUP.lock();
    if IRQ_STATE[n].load(Ordering::Acquire) != 0 {
        return;
    }
    let on = if kernel::cmdline_has("lptpoll") || wake(n).is_none() {
        false
    } else if let Some(d) = &f.pci {
        irq::setup(d, IRQ_WANT_INTX, pci_handler, n).is_some()
    } else if let Some(q) = f.irq.filter(|&q| q < 16 && q != 0 && q != 2) {
        let taken = LEVELS.lock().contains(&Some(q));
        if taken || irq::setup_isa(q, isa_handler, q as usize) {
            LEVELS.lock()[n] = Some(q);
            true
        } else {
            false
        }
    } else {
        false
    };
    IRQ_STATE[n].store(if on { 1 } else { 2 }, Ordering::Release);
    IRQ_ON[n].store(on, Ordering::Release);
    match (on, f.irq) {
        (true, Some(q)) => log!("LPT{}: interrupt-driven output on IRQ {q}", n + 1),
        (true, None) => log!("LPT{}: interrupt-driven output on the card's PCI interrupt", n + 1),
        _ => log!("LPT{}: polled output (no interrupt)", n + 1),
    }
}

// ---- Output ----

/// How the next bytes go out.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Path {
    Spp,
    Fifo,
    Ecp,
    Epp,
}

/// The transfer for the port's modes: ECP mode (unless the printer
/// refused it: then the FIFO), EPP (unless nothing answered), the ECP
/// chip's compatibility FIFO, or a byte at a time.
fn path(n: usize, how: &ParportWrite, caps: u8) -> Path {
    let m = MODES[n].lock();
    match how.comm {
        COMM_ECP if caps & CAP_ECP != 0 && !m.ecp_refused => Path::Ecp,
        COMM_EPP if caps & CAP_EPP != 0 && !m.epp_failed => Path::Epp,
        _ if how.xfer == XFER_FIFO && caps & CAP_ECP != 0 => Path::Fifo,
        _ => Path::Spp,
    }
}

fn write(n: usize, data: &[u8], how: &ParportWrite) -> (u32, usize) {
    let Some(f) = port_info(n) else { return (BAD_COMMAND, 0) };
    setup_irq(n, &f);
    let regs = f.regs();
    let timeout = how.timeout_ms.max(1000) as u64;
    let mut done = 0;
    loop {
        let mut hw = Hw::new(n, f.base);
        let rest = &data[done..];
        let (k, r) = match path(n, how, f.caps) {
            Path::Ecp => match ieee1284::ecp_write(&mut hw, &regs, rest, timeout) {
                // The printer does not negotiate ECP: the compatibility
                // FIFO from now on.
                (0, Err(BAD_COMMAND)) => {
                    log!("LPT{}: the printer does not negotiate ECP mode; compatibility mode through the FIFO", n + 1);
                    MODES[n].lock().ecp_refused = true;
                    continue;
                }
                x => x,
            },
            Path::Epp => match ieee1284::epp_write(&mut hw, &regs, rest) {
                // No EPP peripheral answered: compatibility mode.
                (0, Err(_)) if done == 0 => {
                    log!("LPT{}: no EPP peripheral answers; compatibility mode", n + 1);
                    MODES[n].lock().epp_failed = true;
                    continue;
                }
                x => x,
            },
            Path::Fifo => ieee1284::fifo_write(&mut hw, &regs, rest, timeout),
            Path::Spp => {
                let ctr = CTR_IDLE | if IRQ_ON[n].load(Ordering::Acquire) { CTR_INTEN } else { 0 };
                ieee1284::spp_write(&mut hw, &regs, ctr, rest, timeout, how.infinite != 0)
            }
        };
        done += k;
        let before = SENT[n].fetch_add(k as u64, Ordering::Relaxed);
        if k > 0 && (before == 0 || before / 4096 != (before + k as u64) / 4096) {
            log!(
                "LPT{}: {} bytes sent, {} acknowledge interrupts ({})",
                n + 1,
                SENT[n].load(Ordering::Relaxed),
                ACKED[n].load(Ordering::Relaxed),
                if IRQ_ON[n].load(Ordering::Acquire) { "interrupt-driven" } else { "polled" }
            );
        }
        return match r {
            Ok(()) => (0, done),
            Err(e) => (e, done),
        };
    }
}

/// Pulse INIT low (PRINT01's `initialprt`: about 50 us), then wait up to
/// a second for the printer to come back not busy.
fn init_printer(n: usize) {
    let Some(f) = port_info(n) else { return };
    setup_irq(n, &f);
    let base = f.base;
    unsafe {
        if f.ecr != 0 {
            outb(f.ecr, ECR_PS2 | ECR_NOINTR);
        }
        outb(base + 2, CTR_SELECT);
        for _ in 0..60 {
            let _ = inb(base + 1);
        }
        outb(base + 2, CTR_IDLE | if IRQ_ON[n].load(Ordering::Acquire) { CTR_INTEN } else { 0 });
    }
    let mut hw = Hw::new(n, base);
    let _: Waited = ieee1284::wait_for(&mut hw, 1000, 32, |io| ieee1284::Io::inb(io, base + 1) & STS_BUSY != 0);
}

struct Lpt;

impl Ports for Lpt {
    fn info(&self, n: usize) -> Option<ParportInfo> {
        let f = port_info(n)?;
        let mut source = [0u8; 8];
        source[..f.source.len().min(8)].copy_from_slice(&f.source.as_bytes()[..f.source.len().min(8)]);
        Some(ParportInfo {
            base: f.base,
            ecr: f.ecr,
            irq: f.irq.unwrap_or(PARPORT_NO_IRQ),
            caps: f.caps,
            pci: f.pci.is_some() as u8,
            _reserved: 0,
            source,
        })
    }

    fn write(&self, n: usize, data: &[u8], how: &ParportWrite) -> (u32, usize) {
        write(n, data, how)
    }

    fn init_printer(&self, n: usize) {
        init_printer(n)
    }

    fn device_id(&self, n: usize) -> Result<Vec<u8>, u32> {
        let f = port_info(n).ok_or(BAD_COMMAND)?;
        setup_irq(n, &f);
        ieee1284::device_id(&mut Hw::new(n, f.base), &f.regs(), f.caps)
    }

    fn status(&self, n: usize) -> u8 {
        port_info(n).map_or(0, |f| status(f.base))
    }

    fn reset_modes(&self, n: usize) {
        if n < NPORTS {
            *MODES[n].lock() = Modes::default();
        }
    }

    fn counters(&self, n: usize) -> (u64, u64) {
        if n >= NPORTS {
            return (0, 0);
        }
        (SENT[n].load(Ordering::Relaxed), ACKED[n].load(Ordering::Relaxed))
    }
}

fn init(_args: &str) -> bool {
    if let Some(v) = kernel::cmdline().split_whitespace().find_map(|w| w.strip_prefix("lptstall=").map(String::from)) {
        let mut it = v.split(',').map(|x| x.parse::<u64>().unwrap_or(0));
        let (every, ms) = (it.next().unwrap_or(0), it.next().unwrap_or(0));
        STALL_EVERY.store(every, Ordering::Relaxed);
        STALL_NEXT.store(every, Ordering::Relaxed);
        STALL_MS.store(ms, Ordering::Relaxed);
    }
    {
        let mut w = WAKE.lock();
        for e in w.iter_mut() {
            // Kept for good: an interrupt may still signal it.
            *e = Event::new().map(|e| &*alloc::boxed::Box::leak(alloc::boxed::Box::new(e)));
        }
    }
    parport::register(Lpt)
}

/// A PCI parallel card: found with the others on first use.
fn probe(d: &pci::Device) -> bool {
    CARDS.lock().push(*d);
    true
}

/// Unloading: no more acknowledge interrupts from the ports.
fn exit() {
    let Some(found) = FOUND.lock().clone() else { return };
    for (n, f) in found.iter().enumerate() {
        let Some(f) = f else { continue };
        if IRQ_ON[n].swap(false, Ordering::AcqRel) {
            unsafe { outb(f.base + 2, CTR_IDLE) };
        }
    }
}
