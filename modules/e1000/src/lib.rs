//! E1000.KMD: Intel 8254x and 82574 gigabit Ethernet ("e1000"/"e1000e"): the
//! default network adapter of QEMU (82540EM, 82574L on q35), VirtualBox
//! (82540EM, 82543GC, 82545EM) and VMware's e1000 (82545EM), and common
//! on real boards of the same era.
//!
//! The legacy descriptor format is used on all of them: a receive ring of
//! [`RX_DESCS`] 2 KB buffers kept owned by the hardware and a transmit
//! ring of [`TX_DESCS`] buffers frames are copied into. The MAC address
//! comes from the receive address registers the hardware loads from its
//! EEPROM at reset, or from the EEPROM itself (through EERD, or on the
//! 82540-82546 by clocking its Microwire interface through EECD when
//! EERD does not answer). Adapters with an MSI
//! capability (the 82574L; QEMU's 82540EM/82545EM have none) interrupt
//! on received frames, receive overruns and link changes: the handler
//! acknowledges ICR and wakes the network thread. The others stay masked
//! and the timer tick polls the descriptors' DD bits (see `net`).
//!
//! When many frames come one by one the adapter is told to leave time
//! between its interrupts ([`Pace`]), so that each brings several. `/ITR:N` (in CONFIG.SYS
//! or for KMOD LOAD) sets N interrupts a second at most whatever the load,
//! 0 as many as there are.
//!
//! A loadable kernel module (docs/MODULES.md): it was the kernel's
//! `drivers/e1000.rs` and now reaches the kernel only through the DDK
//! (`crates/rs2-ddk`). The kernel offers it the Intel functions of
//! [`MODELS`]; unloading it (`KMOD UNLOAD E1000.KMD`) stops every adapter.

#![no_std]

extern crate alloc;

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{fence, AtomicBool, AtomicU32, AtomicU64, Ordering};

use rs2_ddk::dma::Dma;
use rs2_ddk::net::Nic;
use rs2_ddk::sync::SpinLock;
use rs2_ddk::{log, pci, PciMatch};

rs2_ddk::module! {
    name: "Intel PRO/1000 Ethernet",
    init: init,
    pci: [
        PciMatch::id(0x8086, 0x1000), PciMatch::id(0x8086, 0x1001), PciMatch::id(0x8086, 0x1004),
        PciMatch::id(0x8086, 0x1008), PciMatch::id(0x8086, 0x100c), PciMatch::id(0x8086, 0x100e),
        PciMatch::id(0x8086, 0x100f), PciMatch::id(0x8086, 0x1010), PciMatch::id(0x8086, 0x1011),
        PciMatch::id(0x8086, 0x1015), PciMatch::id(0x8086, 0x1016), PciMatch::id(0x8086, 0x1017),
        PciMatch::id(0x8086, 0x101e), PciMatch::id(0x8086, 0x1026), PciMatch::id(0x8086, 0x1027),
        PciMatch::id(0x8086, 0x1028), PciMatch::id(0x8086, 0x1075), PciMatch::id(0x8086, 0x1076),
        PciMatch::id(0x8086, 0x1078), PciMatch::id(0x8086, 0x107c), PciMatch::id(0x8086, 0x10d3),
        PciMatch::id(0x8086, 0x10f6),
    ],
    probe: probe,
    exit: exit,
}

/// `/ITR:N`; [`BY_LOAD`] without it.
static FIXED: AtomicU32 = AtomicU32::new(BY_LOAD);
const BY_LOAD: u32 = u32::MAX;
/// Interrupts that were an adapter's (for the log), and changes of a link.
static INTERRUPTS: AtomicU32 = AtomicU32::new(0);
static LINK_CHANGES: AtomicU32 = AtomicU32::new(0);

fn init(args: &str) -> bool {
    for w in args.split_whitespace() {
        let n = w.get(..5).filter(|k| k.eq_ignore_ascii_case("/ITR:")).and_then(|_| w[5..].parse().ok());
        match n {
            Some(n) => FIXED.store(n, Ordering::Relaxed),
            None => log!("e1000: {w}: not known"),
        }
    }
    true
}

/// The adapters this module runs, for [`exit`].
static RUNNING: SpinLock<Vec<(rs2_ddk::PciDevice, Arc<E1000>)>> = SpinLock::new(Vec::new());

/// Unloading: stop every adapter (no more DMA or interrupts). The kernel
/// frees them afterwards.
fn exit() {
    // (Taken first: in the `for` line the lock would be held throughout.)
    let all = core::mem::take(&mut *RUNNING.lock());
    for (d, nic) in all {
        shut_down(&pci::Device(d), &nic.regs);
        let r = nic.rings.lock();
        log!("{}: stopped; {} interrupts, {} frames received, {} sent", nic.name, INTERRUPTS.load(Ordering::Relaxed), r.received, r.sent);
    }
}

/// Leave the adapter quiet: receive and transmit off, interrupts masked,
/// no bus mastering.
fn shut_down(d: &pci::Device, regs: &Regs) {
    regs.w(IMC, u32::MAX);
    regs.w(RCTL, 0);
    regs.w(TCTL, 0);
    let _ = regs.r(STATUS);
    d.write(0x04, (d.read(0x04) & 0xffff & !(1 << 2)) | 1 << 10);
}

// Registers.
const CTRL: usize = 0x0000;
const STATUS: usize = 0x0008;
const EECD: usize = 0x0010;
const EERD: usize = 0x0014;
const ICR: usize = 0x00c0;
/// Least time between interrupts, in units of 256 ns (82540 and later).
const ITR: usize = 0x00c4;
const IMS: usize = 0x00d0;
const IMC: usize = 0x00d8;
const RCTL: usize = 0x0100;
const TCTL: usize = 0x0400;
const TIPG: usize = 0x0410;
const RDBAL: usize = 0x2800;
const RDBAH: usize = 0x2804;
const RDLEN: usize = 0x2808;
const RDH: usize = 0x2810;
const RDT: usize = 0x2818;
const TDBAL: usize = 0x3800;
const TDBAH: usize = 0x3804;
const TDLEN: usize = 0x3808;
const TDH: usize = 0x3810;
const TDT: usize = 0x3818;
const MTA: usize = 0x5200;
const RAL0: usize = 0x5400;
const RAH0: usize = 0x5404;

const CTRL_LRST: u32 = 1 << 3;
const CTRL_ASDE: u32 = 1 << 5;
const CTRL_SLU: u32 = 1 << 6;
const CTRL_ILOS: u32 = 1 << 7;
const CTRL_RST: u32 = 1 << 26;
const CTRL_VME: u32 = 1 << 30;
const CTRL_PHY_RST: u32 = 1 << 31;
const STATUS_LU: u32 = 1 << 1;
const RCTL_EN: u32 = 1 << 1;
/// All multicast: the stack picks its groups.
const RCTL_MPE: u32 = 1 << 4;
const RCTL_BAM: u32 = 1 << 15;
const RCTL_SECRC: u32 = 1 << 26;
const TCTL_EN: u32 = 1 << 1;
const TCTL_PSP: u32 = 1 << 3;
const RAH_AV: u32 = 1 << 31;
// EEPROM control (bit-banged Microwire interface).
const EECD_SK: u32 = 1 << 0;
const EECD_CS: u32 = 1 << 1;
const EECD_DI: u32 = 1 << 2;
const EECD_DO: u32 = 1 << 3;
const EECD_REQ: u32 = 1 << 6;
const EECD_GNT: u32 = 1 << 7;
/// Microwire part with 256 words (8 address bits) rather than 64.
const EECD_SIZE: u32 = 1 << 9;
/// Interrupt causes: link status change, receive descriptor minimum
/// threshold, receiver overrun, receive timer (frame received).
const INT_LINK: u32 = 1 << 2;
const INT_CAUSES: u32 = INT_LINK | 1 << 4 | 1 << 6 | 1 << 7;

// Descriptor bits.
const TX_EOP: u8 = 1;
const TX_IFCS: u8 = 2;
const TX_RS: u8 = 8;
const DD: u8 = 1;
const RX_EOP: u8 = 2;
/// CRC, symbol, sequence, carrier extension and RX data errors.
const RX_FRAME_ERRORS: u8 = 0x97;

const RX_DESCS: usize = 128;
const TX_DESCS: usize = 64;
const BUF: usize = 2048;
const BAR_SIZE: u64 = 0x20000;

/// Supported devices: (device id, name, EEPROM read through EERD with
/// the newer layout (address << 2, done bit 1)).
const MODELS: &[(u16, &str, bool)] = &[
    (0x1000, "82542", false),
    (0x1001, "82543GC", false),
    (0x1004, "82543GC", false),
    (0x1008, "82544EI", false),
    (0x100c, "82544GC", false),
    (0x100e, "82540EM", false),
    (0x100f, "82545EM", false),
    (0x1010, "82546EB", false),
    (0x1011, "82545EM", false),
    (0x1015, "82540EM", false),
    (0x1016, "82540EP", false),
    (0x1017, "82540EP", false),
    (0x101e, "82540EP", false),
    (0x1026, "82545GM", false),
    (0x1027, "82545GM", false),
    (0x1028, "82545GM", false),
    (0x1075, "82547GI", true),
    (0x1076, "82541GI", true),
    (0x1078, "82541ER", true),
    (0x107c, "82541PI", true),
    (0x10d3, "82574L", true),
    (0x10f6, "82574LA", true),
];

fn model(d: &pci::Device) -> Option<(&'static str, bool)> {
    if d.0.vendor != 0x8086 {
        return None;
    }
    MODELS.iter().find(|m| m.0 == d.0.device).map(|m| (m.1, m.2))
}

struct Regs(*mut u8);

unsafe impl Send for Regs {}
unsafe impl Sync for Regs {}

impl Regs {
    fn r(&self, off: usize) -> u32 {
        unsafe { read_volatile(self.0.add(off) as *const u32) }
    }

    fn w(&self, off: usize, v: u32) {
        unsafe { write_volatile(self.0.add(off) as *mut u32, v) }
    }
}

/// How often the adapter may interrupt, by how many frames come.
///
/// Whenever there is something, unless many frames come and each interrupt
/// brings only one or two: then 8000 times a second, and with very many
/// frames 16000 times. Where they come in larger lots by themselves (QEMU:
/// twenty) a limit gains nothing, and the wait costs throughput. The first
/// frame after a pause is never delayed: the time runs from the interrupt
/// before.
struct Pace {
    since: u64,
    frames: u64,
    lots: u64,
    itr: u32,
}

impl Pace {
    fn new() -> Pace {
        Pace { since: rs2_ddk::kernel::rdtsc(), frames: 0, lots: 0, itr: 0 }
    }

    /// `n` frames were received; the new value for [`ITR`] when it changes.
    fn received(&mut self, n: usize) -> Option<u32> {
        self.frames += n as u64;
        self.lots += 1;
        let (now, ms) = (rs2_ddk::kernel::rdtsc(), rs2_ddk::kernel::tsc_per_ms());
        let span = now.wrapping_sub(self.since);
        if ms == 0 || span < 2 * ms {
            return None;
        }
        let rate = self.frames * ms / span;
        // Once there is a limit the lots grow: that is no reason to lift it.
        let small = self.frames <= self.lots * if self.itr == 0 { 2 } else { 12 };
        let itr = match rate {
            8..=99 if small => itr_of(8000),
            100.. if small => itr_of(16000),
            _ => 0,
        };
        self.since = now;
        (self.frames, self.lots) = (0, 0);
        (core::mem::replace(&mut self.itr, itr) != itr).then_some(itr)
    }
}

fn itr_of(per_second: u32) -> u32 {
    if per_second == 0 { 0 } else { (1_000_000_000 / 256 / per_second).clamp(1, 0xffff) }
}

struct Rings {
    received: u64,
    sent: u64,
    /// None: the adapter has no [`ITR`], no interrupt, or a fixed one.
    pace: Option<Pace>,
    rx: Dma,
    rxbuf: Dma,
    rx_next: usize,
    tx: Dma,
    txbuf: Dma,
    tx_next: usize,
}

impl Rings {
    fn rx_status(&self, i: usize) -> u8 {
        unsafe { read_volatile(self.rx.ptr(i * 16 + 12)) }
    }
}

pub struct E1000 {
    name: String,
    mac: [u8; 6],
    regs: Regs,
    rings: SpinLock<Rings>,
    /// Receive interrupts through MSI.
    irq: bool,
    /// The link as it was read last, when (time-stamp counter, 0: never)
    /// and at which of [`LINK_CHANGES`]: each read of a register takes a
    /// virtual machine's processor out to its host.
    link: AtomicBool,
    link_read: AtomicU64,
    link_change: AtomicU32,
}

/// MSI or INTx handler: acknowledge the causes and wake the network
/// thread. The context is the register window.
unsafe extern "C" fn interrupt(regs: usize) {
    let r = Regs(regs as *mut u8);
    let icr = r.r(ICR);
    if icr == 0 {
        // A shared INTx line: not ours.
        return;
    }
    r.w(ICR, icr);
    INTERRUPTS.fetch_add(1, Ordering::Relaxed);
    if icr & INT_LINK != 0 {
        LINK_CHANGES.fetch_add(1, Ordering::Relaxed);
    }
    rs2_ddk::net::kick();
}

fn delay_ms(ms: u64) {
    rs2_ddk::time::delay_ms(ms);
}

/// Read an EEPROM word: through EERD, or on the older parts (82540 to
/// 82546) whose emulations may lack EERD, by clocking the Microwire
/// interface through EECD.
fn eeprom(regs: &Regs, word: u32, new_layout: bool) -> Option<u16> {
    eerd(regs, word, new_layout).or_else(|| if new_layout { None } else { microwire(regs, word) })
}

fn eerd(regs: &Regs, word: u32, new_layout: bool) -> Option<u16> {
    let (start, shift, done) = if new_layout { (1, 2, 1 << 1) } else { (1, 8, 1 << 4) };
    regs.w(EERD, start | word << shift);
    for _ in 0..100_000 {
        let v = regs.r(EERD);
        if v & done != 0 {
            return Some((v >> 16) as u16);
        }
        core::hint::spin_loop();
    }
    None
}

fn eecd_set(regs: &Regs, v: u32) {
    regs.w(EECD, v);
    let _ = regs.r(STATUS);
    for _ in 0..50 {
        core::hint::spin_loop();
    }
}

/// Clock `n` bits of `v` out to the EEPROM, most significant first.
fn microwire_out(regs: &Regs, v: u32, n: u32) {
    let mut e = regs.r(EECD) & !(EECD_DI | EECD_SK);
    for b in (0..n).rev() {
        e = if v >> b & 1 != 0 { e | EECD_DI } else { e & !EECD_DI };
        eecd_set(regs, e);
        eecd_set(regs, e | EECD_SK);
        eecd_set(regs, e);
    }
    eecd_set(regs, e & !EECD_DI);
}

fn microwire(regs: &Regs, word: u32) -> Option<u16> {
    let e = regs.r(EECD);
    regs.w(EECD, e | EECD_REQ);
    let mut granted = false;
    for _ in 0..1000 {
        if regs.r(EECD) & EECD_GNT != 0 {
            granted = true;
            break;
        }
        for _ in 0..100 {
            core::hint::spin_loop();
        }
    }
    if !granted {
        regs.w(EECD, e & !EECD_REQ);
        return None;
    }
    let addr_bits = if e & EECD_SIZE != 0 { 8 } else { 6 };
    let e = (regs.r(EECD) | EECD_REQ) & !(EECD_DI | EECD_SK);
    eecd_set(regs, e);
    eecd_set(regs, e | EECD_CS);
    // READ opcode (110), the address, then 16 data bits.
    microwire_out(regs, 0b110, 3);
    microwire_out(regs, word, addr_bits);
    let mut v = 0u16;
    let e = regs.r(EECD) & !(EECD_DI | EECD_SK);
    for _ in 0..16 {
        eecd_set(regs, e | EECD_SK);
        v = v << 1 | (regs.r(EECD) & EECD_DO != 0) as u16;
        eecd_set(regs, e);
    }
    eecd_set(regs, e & !(EECD_CS | EECD_SK));
    eecd_set(regs, e & !(EECD_CS | EECD_SK | EECD_REQ));
    Some(v)
}

fn read_mac(regs: &Regs, new_layout: bool) -> Option<[u8; 6]> {
    let (lo, hi) = (regs.r(RAL0), regs.r(RAH0));
    let mut mac = [lo as u8, (lo >> 8) as u8, (lo >> 16) as u8, (lo >> 24) as u8, hi as u8, (hi >> 8) as u8];
    if hi & RAH_AV == 0 || mac == [0; 6] || mac == [0xff; 6] {
        for w in 0..3 {
            let v = eeprom(regs, w as u32, new_layout)?;
            mac[w * 2] = v as u8;
            mac[w * 2 + 1] = (v >> 8) as u8;
        }
        regs.w(RAL0, u32::from_le_bytes([mac[0], mac[1], mac[2], mac[3]]));
        regs.w(RAH0, u16::from_le_bytes([mac[4], mac[5]]) as u32 | RAH_AV);
    }
    (mac != [0; 6] && mac[0] & 1 == 0).then_some(mac)
}

/// Set up an adapter and register it with the network layer; false if it
/// cannot be used.
fn probe(d: &pci::Device) -> bool {
    let Some((model, new_layout)) = model(d) else { return false };
    let name = alloc::format!("e1000 {model} {}", d.bdf());
    if d.read(0x10) & 1 != 0 {
        log!("{name}: BAR 0 is not memory");
        return false;
    }
    d.enable();
    // Interrupts masked at the PCI level too (INTx disable).
    d.set_intx_disabled(true);
    let base = d.bar(0);
    if base == 0 {
        return false;
    }
    let regs = Regs(rs2_ddk::mmio_map(base, BAR_SIZE));
    if regs.0.is_null() {
        log!("{name}: cannot map BAR 0 at {base:#x}");
        return false;
    }
    regs.w(IMC, u32::MAX);
    regs.w(CTRL, regs.r(CTRL) | CTRL_RST);
    delay_ms(2);
    for _ in 0..100 {
        if regs.r(CTRL) & CTRL_RST == 0 {
            break;
        }
        delay_ms(1);
    }
    // Let the EEPROM auto-load finish.
    delay_ms(10);
    regs.w(IMC, u32::MAX);
    let _ = regs.r(ICR);
    let ctrl = regs.r(CTRL) & !(CTRL_LRST | CTRL_PHY_RST | CTRL_VME | CTRL_ILOS);
    regs.w(CTRL, ctrl | CTRL_SLU | CTRL_ASDE);
    let Some(mac) = read_mac(&regs, new_layout) else {
        log!("{name}: no MAC address");
        shut_down(d, &regs);
        return false;
    };
    for i in 0..128 {
        regs.w(MTA + i * 4, 0);
    }
    let (Some(rx), Some(rxbuf), Some(tx), Some(txbuf)) =
        (Dma::new(RX_DESCS * 16), Dma::new(RX_DESCS * BUF), Dma::new(TX_DESCS * 16), Dma::new(TX_DESCS * BUF))
    else {
        log!("{name}: out of memory");
        shut_down(d, &regs);
        return false;
    };
    for i in 0..RX_DESCS {
        unsafe {
            write_volatile(rx.ptr(i * 16) as *mut u64, rxbuf.addr(i * BUF));
            write_volatile(rx.ptr(i * 16 + 8) as *mut u64, 0);
        }
    }
    for i in 0..TX_DESCS {
        unsafe {
            write_volatile(tx.ptr(i * 16) as *mut u64, txbuf.addr(i * BUF));
            write_volatile(tx.ptr(i * 16 + 8) as *mut u64, 0);
            // Free (done) until used.
            write_volatile(tx.ptr(i * 16 + 12), DD);
        }
    }
    fence(Ordering::SeqCst);
    regs.w(RDBAL, rx.base as u32);
    regs.w(RDBAH, (rx.base >> 32) as u32);
    regs.w(RDLEN, (RX_DESCS * 16) as u32);
    regs.w(RDH, 0);
    regs.w(RDT, (RX_DESCS - 1) as u32);
    regs.w(RCTL, RCTL_EN | RCTL_MPE | RCTL_BAM | RCTL_SECRC);
    regs.w(TDBAL, tx.base as u32);
    regs.w(TDBAH, (tx.base >> 32) as u32);
    regs.w(TDLEN, (TX_DESCS * 16) as u32);
    regs.w(TDH, 0);
    regs.w(TDT, 0);
    regs.w(TCTL, TCTL_EN | TCTL_PSP | 0x10 << 4 | 0x40 << 12);
    regs.w(TIPG, 10 | 8 << 10 | 6 << 20);
    // MSI (the 82574L), else the INTx pin routed by ACPI (the 8254x).
    let irq = match rs2_ddk::irq::setup(d, rs2_ddk::IRQ_WANT_MSI | rs2_ddk::IRQ_WANT_INTX, interrupt, regs.0 as usize) {
        Some(info) => {
            if info.kind == rs2_ddk::IRQ_INTX {
                log!("{name}: INTx on GSI {}", info.number);
            } else {
                log!("{name}: MSI vector {:#x}", info.number);
            }
            let _ = regs.r(ICR);
            regs.w(IMS, INT_CAUSES);
            true
        }
        None => false,
    };
    // (The 82542 to 82544 have no ITR.)
    let mut pace = None;
    if irq && !matches!(d.0.device, 0x1000 | 0x1001 | 0x1004 | 0x1008 | 0x100c) {
        match FIXED.load(Ordering::Relaxed) {
            BY_LOAD => {
                regs.w(ITR, 0);
                pace = Some(Pace::new());
            }
            n => regs.w(ITR, itr_of(n)),
        }
    }
    let nic = Arc::new(E1000 {
        name,
        mac,
        regs,
        irq,
        link: AtomicBool::new(false),
        link_read: AtomicU64::new(0),
        link_change: AtomicU32::new(0),
        rings: SpinLock::new(Rings { received: 0, sent: 0, pace, rx, rxbuf, rx_next: 0, tx, txbuf, tx_next: 0 }),
    });
    RUNNING.lock().push((d.0, nic.clone()));
    if rs2_ddk::net::register(nic) {
        true
    } else {
        let (d, nic) = RUNNING.lock().pop().unwrap();
        shut_down(&pci::Device(d), &nic.regs);
        false
    }
}

impl Nic for E1000 {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn mac(&self) -> [u8; 6] {
        self.mac
    }

    fn link_up(&self) -> bool {
        // An interrupt tells of a change; look every half second even so.
        let (now, changes) = (rs2_ddk::kernel::rdtsc(), LINK_CHANGES.load(Ordering::Relaxed));
        let read = self.link_read.load(Ordering::Relaxed);
        let fresh = read != 0 && now.wrapping_sub(read) < 500 * rs2_ddk::kernel::tsc_per_ms();
        if self.irq && fresh && self.link_change.load(Ordering::Relaxed) == changes {
            return self.link.load(Ordering::Relaxed);
        }
        let up = self.regs.r(STATUS) & STATUS_LU != 0;
        self.link.store(up, Ordering::Relaxed);
        self.link_change.store(changes, Ordering::Relaxed);
        self.link_read.store(now, Ordering::Relaxed);
        up
    }

    fn send(&self, frame: &[u8]) -> bool {
        if frame.len() > BUF || frame.is_empty() {
            return false;
        }
        let mut r = self.rings.lock();
        let i = r.tx_next;
        let d = r.tx.ptr(i * 16);
        if unsafe { read_volatile(d.add(12)) } & DD == 0 {
            return false;
        }
        r.txbuf.write(i * BUF, frame);
        unsafe {
            write_volatile(d.add(8) as *mut u16, frame.len() as u16);
            write_volatile(d.add(10), 0);
            write_volatile(d.add(12), 0);
            write_volatile(d.add(11), TX_EOP | TX_IFCS | TX_RS);
        }
        r.tx_next = (i + 1) % TX_DESCS;
        r.sent += 1;
        fence(Ordering::SeqCst);
        self.regs.w(TDT, r.tx_next as u32);
        true
    }

    fn receive(&self, f: &mut dyn FnMut(&[u8])) -> usize {
        // Copy out under the lock, deliver after it.
        let mut frames: Vec<Vec<u8>> = Vec::new();
        {
            let mut r = self.rings.lock();
            let (first, mut taken) = (r.rx_next, 0);
            while taken < RX_DESCS / 2 {
                let i = r.rx_next;
                let status = r.rx_status(i);
                if status & DD == 0 {
                    break;
                }
                fence(Ordering::SeqCst);
                let d = r.rx.ptr(i * 16);
                let len = unsafe { read_volatile(d.add(8) as *const u16) } as usize;
                let errors = unsafe { read_volatile(d.add(13)) };
                // Frames spanning buffers do not occur with 2 KB buffers
                // and no jumbo frames; drop them if they do.
                // Checksum errors (IPE/TCPE) are the stack's business.
                if status & RX_EOP != 0 && errors & RX_FRAME_ERRORS == 0 && len <= BUF {
                    frames.push(r.rxbuf.bytes(i * BUF, len).to_vec());
                }
                unsafe {
                    write_volatile(d.add(12), 0);
                    write_volatile(d.add(13), 0);
                }
                r.rx_next = (i + 1) % RX_DESCS;
                taken += 1;
                // Given back eight at a time: each write takes a virtual
                // machine out to its host, but all at the end kept the
                // adapter waiting (an eighth of the receiving speed).
                if taken % 8 == 0 {
                    fence(Ordering::SeqCst);
                    self.regs.w(RDT, i as u32);
                }
            }
            if taken != 0 {
                if taken % 8 != 0 {
                    fence(Ordering::SeqCst);
                    self.regs.w(RDT, ((first + taken - 1) % RX_DESCS) as u32);
                }
                r.received += taken as u64;
                if let Some(itr) = r.pace.as_mut().and_then(|p| p.received(taken)) {
                    self.regs.w(ITR, itr);
                }
            }
        }
        for fr in &frames {
            f(fr);
        }
        frames.len()
    }

    fn rx_pending(&self) -> bool {
        self.rings.try_lock().is_some_and(|r| r.rx_status(r.rx_next) & DD != 0)
    }

    fn interrupt_driven(&self) -> bool {
        self.irq
    }
}
