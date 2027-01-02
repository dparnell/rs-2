//! Intel's "gen3" WiFi chips: the AX211 in laptops with a 12th to 14th
//! generation Core (8086:51F1 and relatives; the WiFi half is in the
//! processor's companion chip, the radio on a small card). Commands,
//! notifications and frames are in `crates/wlan` (`wlan::iwx`); this
//! module moves them. The reference is the iwx driver of OpenBSD and
//! FreeBSD (`if_iwx.c`).
//!
//! * Registers are in BAR 0. Some of the chip's inside is reached through
//!   an address and a data register ([`Card::prph_write`]).
//! * The host puts the firmware's sections in memory with a table of
//!   their addresses ([`Boot`]); the chip's own loader fetches them. It
//!   says "alive", wants the platform's data (PNVM), and reports its
//!   calibration done.
//! * Everything to the chip goes through rings of 256 descriptors: queue
//!   0 for commands, one for management frames and one for data (the
//!   firmware picks their numbers, when a network is joined).
//! * Everything from it arrives in 512 buffers of 4 KB: answers,
//!   notifications and 802.11 frames, in that order of arrival.
//!
//! The chip encrypts, acknowledges, aggregates and picks the rates; the
//! host authenticates, associates, puts received aggregates in order and
//! looks for replayed frames. Power saving stays off.
//!
//! A firmware that fails is started again ([`Card::recover`]).

#![no_std]

extern crate alloc;

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{fence, AtomicBool, AtomicU32, AtomicU64, Ordering};

use rs2_ddk::dma::Dma;
use rs2_ddk::sync::{Mutex, SpinLock};
use rs2_ddk::wlan::{self as ddk_wlan, Error as WlanError, Event as WlanEvent, Wlan};
use rs2_ddk::{pci, time, wlog, PciMatch};
use wlan::ie::Bss;
use wlan::iwx::{self as ix, Chan, Cmd, Link, Mode};
use wlan::reorder::Reorder;

/// linux-firmware's iwlwifi-so-a0-gf-a0-77.ucode and .pnvm.
pub const FIRMWARE: &str = "C:\\RS2\\FIRMWARE\\IWLSOGF.BIN";
pub const PNVM: &str = "C:\\RS2\\FIRMWARE\\IWLSOGF.PNV";

const INTEL: u16 = 0x8086;

rs2_ddk::module! {
    name: "Intel AX211 WiFi",
    pci: [PciMatch::id(INTEL, 0x51f0), PciMatch::id(INTEL, 0x51f1), PciMatch::id(INTEL, 0x54f0)],
    probe: probe,
    exit: exit,
}

static RUNNING: SpinLock<Vec<Arc<Card>>> = SpinLock::new(Vec::new());

/// Unloading: leave the network and stop the chip, so that it no longer
/// writes to the memory the kernel frees afterwards.
fn exit() {
    // (Taken first: in the `for` line the lock would be held throughout.)
    let all = core::mem::take(&mut *RUNNING.lock());
    for card in all {
        card.disconnect();
        let mut g = card.inner.lock();
        g.up = false;
        card.stop_device();
        let d = &card.dev;
        d.write(0x04, (d.read(0x04) & 0xffff & !0x4) | 0x400);
        wlog!("{}: stopped", card.name);
    }
}

// Registers (BAR 0).
const HW_IF_CONFIG: usize = 0x000;
const INT_COALESCING: usize = 0x004;
const INT: usize = 0x008;
const INT_MASK: usize = 0x00c;
const FH_INT_STATUS: usize = 0x010;
const RESET: usize = 0x020;
const GP_CNTRL: usize = 0x024;
const HW_REV: usize = 0x028;
const DRV_GP1_CLR: usize = 0x05c;
const MBOX_SET: usize = 0x088;
const HW_RF_ID: usize = 0x09c;
const SHADOW_CTRL: usize = 0x0a8;
const GIO_CHICKEN: usize = 0x100;
const CTXT_INFO_ADDR: usize = 0x118;
const IML_DATA_ADDR: usize = 0x120;
const IML_SIZE: usize = 0x128;
const HPET_MEM: usize = 0x240;
const LINK_PWR_MGMT: usize = 0x250;
const MAC_ADDR: usize = 0x380;
const MEM_RADDR: usize = 0x40c;
const MEM_RDAT: usize = 0x41c;
const PRPH_WADDR: usize = 0x444;
const PRPH_RADDR: usize = 0x448;
const PRPH_WDAT: usize = 0x44c;
const PRPH_RDAT: usize = 0x450;
const WRPTR: usize = 0x460;
const RX_WIDX: usize = 0x1c80;
const MSIX_FH_CAUSES: usize = 0x2800;
const MSIX_FH_MASK: usize = 0x2804;
const MSIX_HW_CAUSES: usize = 0x2808;
const MSIX_HW_MASK: usize = 0x280c;
const MSIX_AUTOMASK: usize = 0x2810;
const MSIX_RX_IVAR: usize = 0x2880;
const MSIX_IVAR: usize = 0x2890;
const BAR0_SIZE: u64 = 0x4000;

// Bits of HW_IF_CONFIG, GP_CNTRL and RESET.
const AUTO_BOOT: u32 = 1 << 1;
const HAP_WAKE: u32 = 1 << 19;
const NIC_READY: u32 = 1 << 22;
const PREPARE: u32 = 1 << 27;
const ENABLE_PME: u32 = 1 << 28;
const CLOCK_READY: u32 = 1 << 0;
const INIT_DONE: u32 = 1 << 2;
const ACCESS_REQ: u32 = 1 << 3;
const GOING_TO_SLEEP: u32 = 1 << 4;
/// Set while the radio is allowed.
const RADIO_ON: u32 = 1 << 27;
const SW_RESET: u32 = 1 << 7;
const MASTER_DISABLED: u32 = 1 << 8;
const STOP_MASTER: u32 = 1 << 9;

// Inside the UMAC (`prph_write` adds its base).
const UREG_CHICK: u32 = 0xa0_5c00;
const UREG_DOORBELL: u32 = 0xa0_5c04;
const UREG_CPU_INIT_RUN: u32 = 0xa0_5c44;
const RFH_STATUS: u32 = 0xa0_7824;
const RFH_DMA_CFG: u32 = 0xa0_7880;
const UMAC_BASE: u32 = 0x30_0000;

// Interrupt causes.
const FH_ERR: u32 = 1 << 21;
const HW_ALIVE: u32 = 1 << 0;
const HW_RF_KILL: u32 = 1 << 7;
const HW_ERRORS: u32 = 1 << 5 | 1 << 25 | 1 << 29;

/// Radio type "GF" (AX210/AX211), which the firmware file is for.
const RF_GF: u16 = 0x10d;

const RX_BUFS: usize = 512;
const RX_BUF: usize = 4096;
/// Receive buffers per piece of memory.
const RX_CHUNK: usize = 32;
const SLOTS: usize = 256;
const TFD: usize = 256;
const TX_CMD: usize = 128;
const TX_DATA: usize = 2048;
const FIRST_TB: usize = 20;
const CMD_BUFS: usize = 4;
/// Receive window of a block-ack session.
const BA_WINDOW: u16 = 64;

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

    fn w8(&self, off: usize, v: u8) {
        unsafe { write_volatile(self.0.add(off), v) }
    }

    fn set(&self, off: usize, bits: u32) {
        self.w(off, self.r(off) | bits);
    }

    fn clear(&self, off: usize, bits: u32) {
        self.w(off, self.r(off) & !bits);
    }

    /// Wait until the bits `mask` are `want`.
    fn poll(&self, off: usize, want: u32, mask: u32, us: u64) -> bool {
        spin_until(us, || self.r(off) & mask == want)
    }
}

/// Microseconds since some point (the time-stamp counter).
fn now_us() -> u64 {
    match rs2_ddk::kernel::tsc_per_ms() {
        0 => time::uptime_ms() * 1000,
        n => (rs2_ddk::kernel::rdtsc() as u128 * 1000 / n as u128) as u64,
    }
}

fn spin_until(us: u64, mut cond: impl FnMut() -> bool) -> bool {
    let t0 = now_us();
    loop {
        if cond() {
            return true;
        }
        if now_us().wrapping_sub(t0) > us {
            return cond();
        }
        core::hint::spin_loop();
    }
}

fn no_memory() -> WlanError {
    WlanError::Failed("out of memory".into())
}

fn dma(n: usize) -> Result<Dma, WlanError> {
    let d = Dma::new(n).ok_or_else(no_memory)?;
    unsafe { core::ptr::write_bytes(d.ptr(0), 0, n) };
    Ok(d)
}

fn hex(b: &[u8]) -> String {
    let mut s = String::new();
    for x in b {
        s.push_str(&alloc::format!("{x:02x} "));
    }
    s
}

/// One transmit queue.
struct Ring {
    /// The firmware's number for it.
    queue: u16,
    tfd: Dma,
    /// The length of each frame, for the chip's scheduler.
    counts: Dma,
    cmd: Dma,
    data: Dma,
    /// Free-running, as the chip counts (modulo 65536).
    write: u16,
    read: u16,
    /// When the chip last took something back (uptime ms).
    moved: u64,
}

impl Ring {
    fn new() -> Result<Ring, WlanError> {
        Ok(Ring { queue: 0, tfd: dma(SLOTS * TFD)?, counts: dma(2048)?, cmd: dma(SLOTS * TX_CMD)?, data: dma(SLOTS * TX_DATA)?, write: 0, read: 0, moved: 0 })
    }

    fn pending(&self) -> usize {
        self.write.wrapping_sub(self.read) as usize
    }

    fn put(&mut self, regs: &Regs, flags: u16, rate: u32, header: &[u8], body: [&[u8]; 2]) -> bool {
        let n = body[0].len() + body[1].len();
        if self.pending() >= SLOTS - 8 || n > TX_DATA {
            return false;
        }
        let slot = self.write as usize % SLOTS;
        let c = ix::tx_command(self.queue as u8, slot as u8, flags, rate, header, header.len() + n);
        self.cmd.write(slot * TX_CMD, &c);
        self.data.write(slot * TX_DATA, body[0]);
        self.data.write(slot * TX_DATA + body[0].len(), body[1]);
        let at = self.cmd.addr(slot * TX_CMD);
        let count = tfd(&self.tfd, slot, &[(at, FIRST_TB), (at + FIRST_TB as u64, c.len() - FIRST_TB), (self.data.addr(slot * TX_DATA), n)]);
        self.counts.write(slot * 2, &ix::byte_count(header.len() + n, count).to_le_bytes());
        fence(Ordering::SeqCst);
        if self.pending() == 0 {
            self.moved = time::uptime_ms();
        }
        self.write = self.write.wrapping_add(1);
        regs.w(WRPTR, (self.queue as u32) << 16 | self.write as u32);
        true
    }

    /// Everything before `end` has been sent.
    fn done(&mut self, end: u16) -> usize {
        let n = end.wrapping_sub(self.read) as usize;
        if n == 0 || n > self.pending() {
            return 0;
        }
        self.read = end;
        self.moved = time::uptime_ms();
        n
    }
}

/// Fill in descriptor `slot`: the buffers (address, length).
fn tfd(ring: &Dma, slot: usize, bufs: &[(u64, usize)]) -> usize {
    let mut d = [0u8; 2 + 10 * 3];
    let mut n = 0;
    for &(a, len) in bufs.iter().filter(|b| b.1 > 0) {
        d[2 + 10 * n..4 + 10 * n].copy_from_slice(&(len as u16).to_le_bytes());
        d[4 + 10 * n..12 + 10 * n].copy_from_slice(&a.to_le_bytes());
        n += 1;
    }
    d[0] = n as u8;
    ring.write(slot * TFD, &d);
    n
}

/// The transmit queues of the network joined.
#[derive(Default)]
struct Tx {
    mgmt: Option<Ring>,
    data: Option<Ring>,
    /// Sequence numbers: without and with a traffic class.
    seq: [u16; 2],
}

/// A received frame on its way through the reorder window.
struct Item {
    frames: Vec<Vec<u8>>,
    /// Packet number and which counter it goes with.
    pn: Option<(u64, usize)>,
}

/// The receiving side.
struct Rx {
    /// (free descriptors, used descriptors, status, buffers)
    ring: Option<(Dma, Dma, Dma, Vec<Dma>)>,
    at: usize,
    reorder: Reorder<Item>,
    /// The traffic class of each block-ack session (255: none).
    baids: [u8; 32],
    /// The last packet numbers: by traffic class for the pairwise key,
    /// then by number for the group keys.
    pn: [u64; 20],
    last_seq: [u16; 17],
    /// The A-MSDU being put together: sequence number, traffic class.
    amsdu: Option<(u16, u8, Item)>,
}

impl Rx {
    fn forget(&mut self) {
        self.reorder = Reorder::new();
        self.baids = [255; 32];
        self.pn = [0; 20];
        self.last_seq = [0xffff; 17];
        self.amsdu = None;
    }
}

/// What the chip reads while it starts, and its paging memory.
struct Boot {
    _info: Dma,
    scratch: Dma,
    _context: Dma,
    _paging: Vec<Dma>,
    /// Loaded once it is alive.
    image: Vec<Dma>,
    _pnvm: Option<Dma>,
}

/// The command queue.
struct Commands {
    tfd: Dma,
    buf: Dma,
    write: u16,
}

// What has been set up for a network, in this order.
const HAVE_MAC: u32 = 1;
const HAVE_BINDING: u32 = 2;
const HAVE_STATION: u32 = 4;
const HAVE_MGMT: u32 = 8;
const HAVE_DATA: u32 = 16;

struct Inner {
    up: bool,
    boot: Option<Boot>,
    commands: Option<Commands>,
    tx_ant: u32,
    rx_ant: u32,
    channels: Vec<u8>,
    have: u32,
    /// The band PHY context 0 is on (2.4 GHz).
    phy_2ghz: bool,
    bss: Option<Bss>,
}

/// The answer to the command under way.
#[derive(Default)]
struct Answer {
    want: Option<(u8, u8)>,
    got: Option<(bool, Vec<u8>)>,
}

// Notifications waited for.
const NOTE_ALIVE: u32 = 1;
const NOTE_PNVM: u32 = 2;
const NOTE_INIT: u32 = 4;
const NOTE_SCAN: u32 = 8;
const NOTE_SESSION: u32 = 16;

pub struct Card {
    name: String,
    dev: pci::Device,
    regs: Regs,
    inner: Mutex<Inner>,
    rx: Mutex<Rx>,
    tx: SpinLock<Tx>,
    answer: SpinLock<Answer>,
    notes: AtomicU32,
    alive: SpinLock<ix::Alive>,
    /// The firmware has failed.
    dead: AtomicBool,
    recover_at: AtomicU64,
    failures: AtomicU32,
    mac: SpinLock<[u8; 6]>,
    version: SpinLock<String>,
    /// Beacons and probe answers are wanted (a scan).
    collecting: AtomicBool,
    beacons: SpinLock<Vec<Bss>>,
    /// A join is under way: it takes the management frames.
    joining: AtomicBool,
    mgmt: SpinLock<VecDeque<Vec<u8>>>,
    /// What the chip last said about frames sent.
    report: SpinLock<String>,
    /// The firmware keeps to the channel for a join.
    session: AtomicBool,
    /// The network joined (or being joined).
    bssid: SpinLock<Option<[u8; 6]>>,
    /// Its clock, DTIM count and DTIM period.
    timing: SpinLock<Option<(u64, u8, u8)>>,
    /// Frames are encrypted.
    keyed: AtomicBool,
    qos: AtomicBool,
    rxq: SpinLock<VecDeque<Vec<u8>>>,
    lost: SpinLock<Option<(&'static str, u16)>>,
    standard: SpinLock<&'static str>,
    signal: AtomicU32,
    rate: AtomicU32,
    msix: AtomicBool,
    rx_frames: AtomicU64,
    tx_frames: AtomicU64,
    tx_failed: AtomicU64,
    tx_dropped: AtomicU64,
    rx_bad: AtomicU64,
    replays: AtomicU64,
}

static IRQS: AtomicU64 = AtomicU64::new(0);

/// The chip masks its interrupt until [`Card::service`] has been through.
unsafe extern "C" fn interrupt(_ctx: usize) {
    IRQS.fetch_add(1, Ordering::Relaxed);
    ddk_wlan::kick();
}

/// Put the function in D0 if it sleeps.
fn power_up(d: &pci::Device) {
    let Some(pm) = d.find_cap(1) else { return };
    let pmcsr = d.read(pm + 4);
    if pmcsr & 3 != 0 {
        d.write(pm + 4, pmcsr & !0x8003);
        time::delay_ms(10);
    }
}

fn probe(d: &pci::Device) -> bool {
    let name = alloc::format!("AX211 {}", d.bdf());
    power_up(d);
    d.enable();
    d.set_intx_disabled(true);
    // PCI configuration retries must not time out (register 0x41).
    d.write(0x40, d.read(0x40) & !0xff00);
    let base = d.bar(0);
    if base == 0 || d.read(0x10) & 1 != 0 {
        wlog!("{name}: BAR 0 is not memory ({:#x})", d.read(0x10));
        return false;
    }
    let regs = Regs(rs2_ddk::mmio_map(base, BAR0_SIZE));
    let card = Arc::new(Card {
        name,
        dev: *d,
        regs,
        inner: Mutex::new(Inner { up: false, boot: None, commands: None, tx_ant: 3, rx_ant: 3, channels: Vec::new(), have: 0, phy_2ghz: true, bss: None }),
        rx: Mutex::new(Rx { ring: None, at: 0, reorder: Reorder::new(), baids: [255; 32], pn: [0; 20], last_seq: [0xffff; 17], amsdu: None }),
        tx: SpinLock::new(Tx { mgmt: None, data: None, seq: [0; 2] }),
        answer: SpinLock::new(Answer { want: None, got: None }),
        notes: AtomicU32::new(0),
        alive: SpinLock::new(ix::Alive::default()),
        dead: AtomicBool::new(false),
        recover_at: AtomicU64::new(0),
        failures: AtomicU32::new(0),
        mac: SpinLock::new([0; 6]),
        version: SpinLock::new(String::new()),
        collecting: AtomicBool::new(false),
        beacons: SpinLock::new(Vec::new()),
        joining: AtomicBool::new(false),
        mgmt: SpinLock::new(VecDeque::new()),
        report: SpinLock::new(String::new()),
        session: AtomicBool::new(false),
        bssid: SpinLock::new(None),
        timing: SpinLock::new(None),
        keyed: AtomicBool::new(false),
        qos: AtomicBool::new(false),
        rxq: SpinLock::new(VecDeque::new()),
        lost: SpinLock::new(None),
        standard: SpinLock::new(""),
        signal: AtomicU32::new(0),
        rate: AtomicU32::new(0),
        msix: AtomicBool::new(false),
        rx_frames: AtomicU64::new(0),
        tx_frames: AtomicU64::new(0),
        tx_failed: AtomicU64::new(0),
        tx_dropped: AtomicU64::new(0),
        rx_bad: AtomicU64::new(0),
        replays: AtomicU64::new(0),
    });
    // The chip is used as with MSI-X either way; without it the WiFi
    // thread's polling finds what arrived.
    if d.find_cap(0x11).is_some() {
        if let Some(i) = rs2_ddk::irq::setup(d, rs2_ddk::IRQ_WANT_MSIX, interrupt, 0) {
            wlog!("{}: interrupt vector {:#x}", card.name, i.number);
            card.msix.store(true, Ordering::Relaxed);
        }
    }
    if !card.msix.load(Ordering::Relaxed) {
        wlog!("{}: no MSI-X; polled", card.name);
    }
    RUNNING.lock().push(card.clone());
    if !ddk_wlan::register(card) {
        RUNNING.lock().pop();
        return false;
    }
    true
}

/// Starting and stopping the chip.
impl Card {
    fn prph_write(&self, a: u32, v: u32) {
        self.regs.w(PRPH_WADDR, (a + UMAC_BASE) & 0xff_ffff | 3 << 24);
        self.regs.w(PRPH_WDAT, v);
    }

    fn prph_read(&self, a: u32) -> u32 {
        self.regs.w(PRPH_RADDR, (a + UMAC_BASE) & 0xff_ffff | 3 << 24);
        self.regs.r(PRPH_RDAT)
    }

    /// Keep the chip awake, for the registers behind PRPH and its memory.
    fn hold(&self) -> bool {
        self.regs.set(GP_CNTRL, ACCESS_REQ);
        spin_until(2, || false);
        self.regs.poll(GP_CNTRL, CLOCK_READY, CLOCK_READY | GOING_TO_SLEEP, 150_000)
    }

    fn release(&self) {
        self.regs.clear(GP_CNTRL, ACCESS_REQ);
    }

    fn hw_ready(&self) -> bool {
        let r = &self.regs;
        r.set(HW_IF_CONFIG, NIC_READY);
        let ok = r.poll(HW_IF_CONFIG, NIC_READY, NIC_READY, 50);
        if ok {
            // The operating system is alive (for the management engine).
            r.set(MBOX_SET, 0x20);
        }
        ok
    }

    /// Take the chip over from the management engine.
    fn prepare(&self) -> bool {
        if self.hw_ready() {
            return true;
        }
        let r = &self.regs;
        r.set(LINK_PWR_MGMT, 1 << 31);
        time::sleep_ms(1);
        for _ in 0..10 {
            r.set(HW_IF_CONFIG, PREPARE);
            for _ in 0..75 {
                if self.hw_ready() {
                    return true;
                }
                time::sleep_ms(2);
            }
            time::sleep_ms(25);
        }
        false
    }

    fn clock_on(&self) -> bool {
        let r = &self.regs;
        r.set(GIO_CHICKEN, 1 << 23);
        r.set(HPET_MEM, 0xffff_0000);
        r.set(HW_IF_CONFIG, HAP_WAKE);
        r.set(GP_CNTRL, INIT_DONE);
        r.poll(GP_CNTRL, CLOCK_READY, CLOCK_READY, 25_000)
    }

    /// Every cause on vector 0.
    fn route_interrupts(&self) {
        let r = &self.regs;
        if self.hold() {
            self.prph_write(UREG_CHICK, 1 << 25);
            self.release();
        }
        r.w(MSIX_FH_MASK, !0);
        r.w(MSIX_HW_MASK, !0);
        const NO_AUTO_CLEAR: u8 = 0x80;
        for i in 0..2 {
            r.w8(MSIX_RX_IVAR + i, NO_AUTO_CLEAR);
        }
        for i in [0x00, 0x01, 0x03, 0x05, 0x10, 0x11, 0x12, 0x16, 0x17, 0x18, 0x29, 0x2a, 0x2b, 0x2d, 0x2e] {
            r.w8(MSIX_IVAR + i, NO_AUTO_CLEAR);
        }
        r.clear(MSIX_FH_MASK, 3 | 1 << 19 | FH_ERR);
        r.clear(MSIX_HW_MASK, HW_ALIVE | HW_RF_KILL | HW_ERRORS | 1 << 1 | 1 << 2 | 1 << 6);
    }

    fn version_text(&self) -> String {
        self.version.lock().clone()
    }

    fn radio_on(&self) -> bool {
        self.regs.r(GP_CNTRL) & RADIO_ON != 0
    }

    /// Stop the chip's DMA and put it to rest. Afterwards it touches no
    /// memory.
    fn stop_device(&self) {
        let r = &self.regs;
        if r.r(HW_REV) == u32::MAX {
            return;
        }
        r.w(MSIX_FH_MASK, !0);
        r.w(MSIX_HW_MASK, !0);
        if r.r(GP_CNTRL) & INIT_DONE != 0 && self.hold() {
            self.prph_write(RFH_DMA_CFG, 0);
            spin_until(1000, || self.prph_read(RFH_STATUS) & 1 << 31 != 0);
        }
        self.release();
        r.set(LINK_PWR_MGMT, 1 << 31);
        r.set(HW_IF_CONFIG, PREPARE | ENABLE_PME);
        time::delay_ms(1);
        r.clear(LINK_PWR_MGMT, 1 << 31);
        time::delay_ms(5);
        r.set(RESET, STOP_MASTER);
        if !r.poll(RESET, MASTER_DISABLED, MASTER_DISABLED, 1000) {
            wlog!("{}: the chip's DMA did not stop by itself", self.name);
        }
        r.clear(GP_CNTRL, INIT_DONE);
        r.set(RESET, SW_RESET);
        time::delay_ms(5);
        self.forget_queues();
        let mut rx = self.rx.lock();
        rx.ring = None;
        rx.at = 0;
        rx.forget();
    }

    /// Hand the chip its firmware and wait until it runs.
    fn boot(&self, g: &mut Inner) -> Result<ix::Alive, WlanError> {
        let r = &self.regs;
        let file = rs2_ddk::fs::read(FIRMWARE).ok_or_else(|| WlanError::NoFirmware(FIRMWARE.into()))?;
        let fw = ix::Firmware::parse(&file).ok_or_else(|| WlanError::Failed(alloc::format!("{FIRMWARE} is not a firmware file for this chip")))?;
        *self.version.lock() = alloc::format!("{}.{:08x}", fw.version.0, fw.version.1);
        g.tx_ant = fw.tx_ant();
        g.rx_ant = fw.rx_ant();
        let load = |v: &[&[u8]]| -> Result<Vec<Dma>, WlanError> {
            v.iter()
                .map(|s| {
                    let d = dma(s.len())?;
                    d.write(0, s);
                    Ok(d)
                })
                .collect()
        };
        let (lmac, umac, paging) = (load(&fw.lmac)?, load(&fw.umac)?, load(&fw.paging)?);
        let iml = dma(fw.iml.len())?;
        iml.write(0, fw.iml);

        // The receive ring.
        let (free, used, status) = (dma(RX_BUFS * 16)?, dma(RX_BUFS * 32)?, dma(4096)?);
        let bufs = (0..RX_BUFS / RX_CHUNK).map(|_| dma(RX_CHUNK * RX_BUF)).collect::<Result<Vec<_>, _>>()?;
        for i in 0..RX_BUFS {
            let b = &bufs[i / RX_CHUNK];
            b.write(i % RX_CHUNK * RX_BUF, &ix::PACKET_INVALID.to_le_bytes());
            free.write(i * 16, &(i as u16).to_le_bytes());
            free.write(i * 16 + 8, &b.addr(i % RX_CHUNK * RX_BUF).to_le_bytes());
        }
        let commands = Commands { tfd: dma(SLOTS * TFD)?, buf: dma(CMD_BUFS * 4096)?, write: 0 };

        // What the chip's loader reads: the "scratch" area ...
        let scratch = dma(SCRATCH)?;
        let put = |at: usize, v: u64| scratch.write(at, &v.to_le_bytes());
        scratch.write(0, &(r.r(HW_REV) as u16).to_le_bytes());
        scratch.write(4, &(SCRATCH as u16 / 4).to_le_bytes());
        // 4 KB buffers, 256-byte descriptors, memory for what the
        // firmware keeps with the host.
        scratch.write(8, &(0x1_0000u32 | 0x2_0000 | 0xc_0000 | 2).to_le_bytes());
        put(48, free.addr(0));
        for (at, v) in [(124, &umac), (124 + 512, &lmac), (124 + 1024, &paging)] {
            for (i, d) in v.iter().enumerate() {
                put(at + 8 * i, d.addr(0));
            }
        }
        // ... and the table that leads to it and the rings.
        let info = dma(4096)?;
        let context = dma(4096)?;
        let q = |at: usize, v: u64| context.write(at, &v.to_le_bytes());
        q(8, info.addr(0));
        q(16, status.addr(0));
        q(24, info.addr(2048));
        q(32, info.addr(3072));
        q(52, commands.tfd.addr(0));
        q(60, used.addr(0));
        context.write(68, &((SLOTS.ilog2() - 3) as u16).to_le_bytes());
        context.write(70, &(RX_BUFS.ilog2() as u16).to_le_bytes());
        q(88, scratch.addr(0));
        context.write(96, &(SCRATCH as u32).to_le_bytes());
        {
            let mut rx = self.rx.lock();
            rx.ring = Some((free, used, status, bufs));
            rx.at = 0;
            rx.forget();
        }
        let mut image = lmac;
        image.extend(umac);
        g.commands = Some(commands);
        let addr = (context.addr(0), iml.addr(0));
        image.push(iml);
        g.boot = Some(Boot { _info: info, scratch, _context: context, _paging: paging, image, _pnvm: None });
        fence(Ordering::SeqCst);

        self.notes.store(0, Ordering::Release);
        for (at, v) in [(CTXT_INFO_ADDR, addr.0), (IML_DATA_ADDR, addr.1)] {
            r.w(at, v as u32);
            r.w(at + 4, (v >> 32) as u32);
        }
        r.w(IML_SIZE, fw.iml.len() as u32);
        r.set(HW_IF_CONFIG, AUTO_BOOT);
        if !self.hold() {
            return Err(WlanError::Timeout("access to the chip".into()));
        }
        self.prph_write(UREG_CPU_INIT_RUN, 1);
        self.release();
        self.wait(NOTE_ALIVE, 2000, "the firmware's start")?;
        let a = *self.alive.lock();
        if !a.ok {
            return Err(WlanError::Failed(alloc::format!("the firmware did not start (status {:#x})", a.status)));
        }
        if let Some(b) = &mut g.boot {
            b.image.clear();
        }
        Ok(a)
    }

    /// Give the firmware the platform's data.
    fn platform_data(&self, g: &mut Inner, a: &ix::Alive, mac_type: u16, rf: u16) -> Result<(), WlanError> {
        if a.sku == [0; 3] {
            return Ok(());
        }
        match rs2_ddk::fs::read(PNVM).as_deref().and_then(|f| ix::pnvm(f, a.sku, mac_type, rf)) {
            Some((data, version)) => {
                let d = dma(data.len())?;
                d.write(0, &data);
                if let Some(b) = &mut g.boot {
                    b.scratch.write(16, &d.addr(0).to_le_bytes());
                    b.scratch.write(24, &(data.len() as u32).to_le_bytes());
                    b._pnvm = Some(d);
                }
                fence(Ordering::SeqCst);
                wlog!("{}: platform data {version:08x}, {} bytes", self.name, data.len());
            }
            None => wlog!("{}: {PNVM} has nothing for this chip (SKU {:x} {:x} {:x}); going on without", self.name, a.sku[0], a.sku[1], a.sku[2]),
        }
        if !self.hold() {
            return Err(WlanError::Timeout("access to the chip".into()));
        }
        self.prph_write(UREG_DOORBELL, 1 << 20);
        let w = self.wait(NOTE_PNVM, 2000, "the platform data");
        self.release();
        w
    }

    fn init(&self, g: &mut Inner) -> Result<String, WlanError> {
        let r = &self.regs;
        let (rev, rf) = (r.r(HW_REV), r.r(HW_RF_ID));
        if rev == u32::MAX {
            return Err(WlanError::Failed("the chip does not answer".into()));
        }
        let (mac_type, rf_id) = ((rev & 0xfff0) as u16 >> 4, (rf >> 12 & 0xfff) as u16);
        wlog!("{}: chip {rev:#x} (type {mac_type:#x}), radio {rf:#x} (type {rf_id:#x}), registers at {:#x}", self.name, self.dev.bar(0));
        if !self.prepare() {
            return Err(WlanError::Timeout("taking the chip over".into()));
        }
        r.set(RESET, SW_RESET);
        time::sleep_ms(6);
        if !self.clock_on() {
            return Err(WlanError::Timeout("the chip's clock".into()));
        }
        // (The radio's type reads as 0 while the chip is off.)
        let rf = r.r(HW_RF_ID);
        let rf_id = (rf >> 12 & 0xfff) as u16;
        if rf_id != RF_GF {
            return Err(WlanError::Failed(alloc::format!("radio type {rf_id:#x} ({rf:#x}) is not an AX211's")));
        }
        self.route_interrupts();
        if !self.radio_on() {
            return Err(WlanError::Failed("the radio is switched off (a key or switch of the computer)".into()));
        }
        r.w(INT, !0);
        r.w(INT_MASK, 0);
        r.w(FH_INT_STATUS, !0);
        r.w(DRV_GP1_CLR, 2);
        r.w(DRV_GP1_CLR, 4);
        r.w(INT, !0);
        r.w8(INT_COALESCING, 0x40);
        r.set(SHADOW_CTRL, 0x800f_ffff);
        self.dead.store(false, Ordering::Release);

        let t0 = time::uptime_ms();
        let a = self.boot(g)?;
        wlog!("{}: firmware {} runs ({} ms; UMAC {}.{:x})", self.name, self.version_text(), time::uptime_ms() - t0, a.umac.0, a.umac.1);
        self.platform_data(g, &a, mac_type, rf_id)?;
        self.command(g, ix::INIT_EXTENDED_CFG, &2u32.to_le_bytes())?;
        self.command(g, ix::NVM_COMPLETE, &[0; 4])?;
        self.wait(NOTE_INIT, 3000, "the radio's calibration")?;
        let info = self.command(g, ix::NVM_GET_INFO, &[0; 4])?;
        let nvm = ix::nvm_info(&info).ok_or_else(|| WlanError::Failed("short NVM information".into()))?;
        if !self.hold() {
            return Err(WlanError::Timeout("access to the chip".into()));
        }
        let at = |o: usize| ix::mac_address(r.r(MAC_ADDR + o), r.r(MAC_ADDR + o + 4));
        // The maker's address, else the chip's own.
        let mac = at(8).or_else(|| at(0));
        self.release();
        let mac = mac.ok_or_else(|| WlanError::Failed("the chip has no address".into()))?;
        *self.mac.lock() = mac;
        g.channels = nvm.channels.clone();
        g.channels.retain(|c| !(65..100).contains(c));
        g.have = 0;

        self.command(g, ix::TX_ANT, &g.tx_ant.to_le_bytes())?;
        // Sharing the air with Bluetooth, by the firmware's rules.
        self.command(g, ix::BT_CONFIG, &ix::Body::new(8).w(0, 1).w(4, 0x14).0)?;
        // The companion chip's wake-up times.
        self.command(g, ix::SOC_CONFIG, &ix::Body::new(8).w(0, 0xa).w(4, 12_000).0)?;
        for id in 0..3 {
            self.command(g, ix::PHY_CONTEXT, &ix::phy_context(id, ix::ACTION_ADD, Chan::narrow(1)))?;
            self.command(g, ix::RLC_CONFIG, &ix::rlc_config(id, g.rx_ant, 1, 1))?;
        }
        g.phy_2ghz = true;
        let ltr = self.dev.find_cap(0x10).is_some_and(|c| self.dev.read(c + 0x28) & 1 << 10 != 0);
        if ltr {
            self.command(g, ix::LTR_CONFIG, &ix::Body::new(32).w(0, 1).0)?;
        }
        // Temperature limits are the firmware's business.
        self.command(g, ix::TEMP_THRESHOLDS, &[0; 20])?;
        self.command(g, ix::POWER_TABLE, &[0; 4])?;
        if nvm.lar {
            // The country: whatever the firmware finds out ("ZZ").
            let m = self.command(g, ix::MCC_UPDATE, &ix::Body::new(28).h(0, 0x5a5a).b(2, 0x10).0)?;
            wlog!("{}: country {}", self.name, hex(&m[..m.len().min(20)]));
        }
        self.command(g, ix::SCAN_CFG, &ix::scan_config(g.tx_ant, g.rx_ant))?;
        self.command(g, ix::BEACON_FILTER, &[0; 60])?;
        g.up = true;
        self.failures.store(0, Ordering::Relaxed);
        Ok(alloc::format!("firmware {}, MAC {}, {} channels, {} ms", self.version_text(), wlan::MacFmt(mac), g.channels.len(), time::uptime_ms() - t0))
    }

    /// [`Card::init`]; on failure the chip is stopped again.
    fn bring_up(&self, g: &mut Inner) -> Result<String, WlanError> {
        g.up = false;
        let r = self.init(g);
        if r.is_err() {
            let x = &self.regs;
            wlog!("{}: start failed: GP_CNTRL {:#x}, HW_IF_CONFIG {:#x}, causes {:#x} {:#x}", self.name, x.r(GP_CNTRL), x.r(HW_IF_CONFIG), x.r(MSIX_FH_CAUSES), x.r(MSIX_HW_CAUSES));
            self.stop_device();
            g.commands = None;
            g.boot = None;
        }
        r
    }

    /// The firmware failed: start it again. The connection manager joins
    /// the network again once it is told that the link is gone.
    fn recover(&self) {
        let now = time::uptime_ms();
        if now < self.recover_at.load(Ordering::Relaxed) {
            return;
        }
        let n = self.failures.fetch_add(1, Ordering::Relaxed);
        self.recover_at.store(now + 2000 * (n as u64 + 1).min(30), Ordering::Relaxed);
        let mut g = self.inner.lock();
        self.forget_network(&mut g);
        self.stop_device();
        wlog!("{}: starting the chip again", self.name);
        match self.bring_up(&mut g) {
            Ok(s) => wlog!("{}: {s}", self.name),
            Err(e) => {
                wlog!("{}: {e}", self.name);
                self.dead.store(true, Ordering::Release);
            }
        }
    }

    /// The first words of the firmware's two error tables.
    fn log_error(&self) {
        let a = *self.alive.lock();
        if !self.hold() {
            return;
        }
        for (what, at) in [("LMAC", a.lmac_error_table), ("UMAC", a.umac_error_table)] {
            if at < 0x40_0000 {
                continue;
            }
            self.regs.w(MEM_RADDR, at);
            let mut s = String::new();
            for _ in 0..24 {
                s.push_str(&alloc::format!(" {:x}", self.regs.r(MEM_RDAT)));
            }
            wlog!("{}: {what} error table:{s}", self.name);
        }
        self.release();
    }
}

const SCRATCH: usize = 1660;

/// Commands and what arrives.
impl Card {
    /// Send a command and wait for the answer.
    fn command(&self, g: &mut Inner, c: Cmd, body: &[u8]) -> Result<Vec<u8>, WlanError> {
        let name = ix::command_name(c);
        if self.dead.load(Ordering::Acquire) {
            return Err(WlanError::NotReady);
        }
        let q = g.commands.as_mut().ok_or(WlanError::NotReady)?;
        let slot = q.write as usize % SLOTS;
        let buf = slot % CMD_BUFS * 4096;
        q.buf.write(buf, &ix::command_header(c, slot as u8, body.len()));
        q.buf.write(buf + 8, body);
        let n = 8 + body.len();
        let at = q.buf.addr(buf);
        let first = n.min(FIRST_TB);
        tfd(&q.tfd, slot, &[(at, first), (at + first as u64, n - first)]);
        *self.answer.lock() = Answer { want: Some((c.1, slot as u8)), got: None };
        fence(Ordering::SeqCst);
        q.write = q.write.wrapping_add(1);
        self.regs.w(WRPTR, q.write as u32);
        let t0 = time::uptime_ms();
        let mut tries = 0;
        loop {
            self.service();
            if let Some((ok, data)) = self.answer.lock().got.take() {
                return if ok { Ok(data) } else { Err(WlanError::Refused(name.into(), 0x40)) };
            }
            if self.dead.load(Ordering::Acquire) {
                return Err(WlanError::Failed(alloc::format!("the firmware failed at {name}")));
            }
            if time::uptime_ms() - t0 > 2000 {
                wlog!("{}: {name} ({:#x} {:#x}) not answered", self.name, c.0, c.1);
                self.dead.store(true, Ordering::Release);
                self.log_error();
                return Err(WlanError::Timeout(name.into()));
            }
            tries += 1;
            if tries < 50 {
                spin_until(20, || false);
            } else {
                time::sleep_ms(1);
            }
        }
    }

    /// A command whose answer is a status that must be 0.
    fn command_ok(&self, g: &mut Inner, c: Cmd, body: &[u8]) -> Result<(), WlanError> {
        let a = self.command(g, c, body)?;
        match a.get(..4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])) {
            0 => Ok(()),
            s => Err(WlanError::Refused(ix::command_name(c).into(), s as u16)),
        }
    }

    fn command_sta(&self, g: &mut Inner, c: Cmd, body: &[u8]) -> Result<(), WlanError> {
        let a = self.command(g, c, body)?;
        if ix::sta_ok(&a) { Ok(()) } else { Err(WlanError::Refused(ix::command_name(c).into(), a.first().copied().unwrap_or(0) as u16)) }
    }

    fn wait(&self, note: u32, ms: u64, what: &str) -> Result<(), WlanError> {
        let t0 = time::uptime_ms();
        loop {
            self.service();
            if self.notes.load(Ordering::Acquire) & note != 0 {
                return Ok(());
            }
            if self.dead.load(Ordering::Acquire) {
                return Err(WlanError::Failed(alloc::format!("the firmware failed ({what})")));
            }
            if time::uptime_ms() - t0 > ms {
                return Err(WlanError::Timeout(what.into()));
            }
            time::sleep_ms(1);
        }
    }

    /// Look at the chip: errors, then everything that has arrived.
    fn service(&self) {
        let r = &self.regs;
        let mut rx = self.rx.lock();
        if rx.ring.is_none() {
            return;
        }
        let (fh, hw) = (r.r(MSIX_FH_CAUSES), r.r(MSIX_HW_CAUSES));
        if fh == u32::MAX && hw == u32::MAX {
            if !self.dead.swap(true, Ordering::AcqRel) {
                wlog!("{}: the chip is gone", self.name);
            }
            return;
        }
        if fh != 0 {
            r.w(MSIX_FH_CAUSES, fh);
        }
        if hw != 0 {
            r.w(MSIX_HW_CAUSES, hw);
        }
        if hw & HW_ALIVE != 0 {
            // The firmware has set its receiver up: here are buffers.
            r.w(RX_WIDX, 8);
        }
        self.receive(&mut rx);
        if (fh & FH_ERR != 0 || hw & HW_ERRORS != 0) && !self.dead.swap(true, Ordering::AcqRel) {
            wlog!("{}: the firmware failed (causes {fh:#x} {hw:#x})", self.name);
            self.log_error();
        }
        if hw & HW_RF_KILL != 0 {
            wlog!("{}: the radio is {}", self.name, if self.radio_on() { "on" } else { "switched off" });
        }
        // Interrupts again.
        r.w(MSIX_AUTOMASK, 1);
    }

    fn receive(&self, rx: &mut Rx) {
        let Some(ring) = rx.ring.take() else { return };
        let closed = || unsafe { read_volatile(ring.2.ptr(0) as *const u16) } as usize % RX_BUFS;
        let mut end = closed();
        let start = rx.at;
        while rx.at != end {
            fence(Ordering::SeqCst);
            // (The chip hands the buffers back in the order they went
            // in; the descriptor says which it is all the same.)
            let d = ring.1.bytes(rx.at * 32 + 4, 2);
            let i = u16::from_le_bytes([d[0], d[1]]) as usize % RX_BUFS;
            let (b, at) = (&ring.3[i / RX_CHUNK], i % RX_CHUNK * RX_BUF);
            if let Some(p) = ix::packet(b.bytes(at, RX_BUF)) {
                self.packet(rx, &p);
            }
            b.write(at, &ix::PACKET_INVALID.to_le_bytes());
            // The same buffer for this place in the ring again.
            ring.0.write(rx.at * 16, &(i as u16).to_le_bytes());
            ring.0.write(rx.at * 16 + 8, &b.addr(at).to_le_bytes());
            rx.at = (rx.at + 1) % RX_BUFS;
            if rx.at == end {
                end = closed();
            }
        }
        if rx.at != start {
            fence(Ordering::SeqCst);
            // In steps of eight, one behind.
            self.regs.w(RX_WIDX, ((rx.at + RX_BUFS - 1) % RX_BUFS & !7) as u32);
        }
        rx.ring = Some(ring);
        let mut out = Vec::new();
        rx.reorder.tick(time::uptime_ms(), &mut out);
        self.deliver(rx, out);
    }

    fn note(&self, bit: u32) {
        self.notes.fetch_or(bit, Ordering::AcqRel);
    }

    fn packet(&self, rx: &mut Rx, p: &ix::Packet) {
        if p.queue == 0 {
            let mut a = self.answer.lock();
            if a.want == Some((p.code, p.slot)) {
                a.want = None;
                a.got = Some((p.flags & 0x40 == 0, p.data.to_vec()));
                return;
            }
        }
        let d = p.data;
        let word = |at: usize| d.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        match ((p.flags, p.code), p.code) {
            (ix::PNVM_COMPLETE, _) => self.note(NOTE_PNVM),
            (ix::SESSION_PROTECTION, _) => {
                if word(4) != 0 && word(8) != 0 {
                    self.note(NOTE_SESSION);
                } else {
                    self.session.store(false, Ordering::Release);
                }
            }
            (ix::TLC_UPDATE, _) => {
                if word(4) & 1 != 0 {
                    self.rate.store(word(8), Ordering::Relaxed);
                }
            }
            (ix::CT_KILL, _) => wlog!("{}: the chip is too hot", self.name),
            ((0 | 1, _), ix::ALIVE) => {
                if let Some(a) = ix::alive(d) {
                    *self.alive.lock() = a;
                }
                self.note(NOTE_ALIVE);
            }
            ((0 | 1, _), ix::INIT_COMPLETE) => self.note(NOTE_INIT),
            ((0 | 1, _), ix::SCAN_COMPLETE) => self.note(NOTE_SCAN),
            ((0 | 1, _), ix::REPLY_ERROR) => wlog!("{}: the firmware reports error {:#x} for command {:#x}", self.name, word(0), word(4) & 0xff),
            ((0 | 1, _), ix::RX_MPDU) => match ix::mpdu(d) {
                Some(m) => self.frame(rx, &m),
                None => {
                    self.rx_bad.fetch_add(1, Ordering::Relaxed);
                }
            },
            ((0 | 1, _), ix::FRAME_RELEASE) => self.release_to(rx, word(0) as u8 as usize, (word(0) >> 16) as u16),
            ((0 | 1, _), ix::BAR_RELEASE) => self.release_to(rx, (word(4) >> 24 & 0x3f) as usize, (word(4) & 0xfff) as u16),
            ((0 | 1, _), ix::TX_DONE) => {
                if let Some((ok, end)) = ix::tx_done(d) {
                    if !ok {
                        self.tx_failed.fetch_add(1, Ordering::Relaxed);
                        if self.joining.load(Ordering::Acquire) {
                            wlog!("{}: a frame of the join was not sent (status {:#x}, {} tries)", self.name, word(40) & 0xff, d.get(3).copied().unwrap_or(0) as u32 + 1);
                        }
                    }
                    if let Some(e) = end {
                        self.sent(p.queue as u16, e);
                    }
                }
            }
            ((0 | 1, _), ix::BA_NOTIF) => {
                let text = alloc::format!("BA {}", hex(&d[..d.len().min(72)]));
                let old = core::mem::replace(&mut *self.report.lock(), text);
                drop(old);
                ix::block_acks(d).for_each(|(q, end)| self.sent(q, end))
            }
            ((0 | 1, _), ix::MISSED_BEACONS) => {
                // Two seconds without anything from the access point.
                if word(4) >= 20 && self.bssid.lock().is_some() {
                    self.link_lost("the access point's beacons stopped", 0);
                }
            }
            _ => {}
        }
    }

    fn sent(&self, queue: u16, end: u16) {
        let mut t = self.tx.lock();
        let Tx { mgmt, data, .. } = &mut *t;
        for q in [mgmt, data].into_iter().flatten() {
            if q.queue == queue {
                q.done(end);
            }
        }
    }

    fn link_lost(&self, why: &'static str, reason: u16) {
        self.lost.lock().get_or_insert((why, reason));
    }

    /// An 802.11 frame.
    fn frame(&self, rx: &mut Rx, m: &ix::Mpdu) {
        let bssid = *self.bssid.lock();
        let ours = bssid.is_some_and(|b| b == m.bssid());
        if ours {
            self.signal.store(-(m.rssi as i32) as u32, Ordering::Relaxed);
        }
        if !m.is_data() {
            let whole = [m.header, m.body].concat();
            if matches!(m.subtype(), ix::SUB_BEACON | ix::SUB_PROBE_RESP) {
                if ours {
                    if let Some(t) = ix::beacon_timing(&whole) {
                        *self.timing.lock() = Some(t);
                    }
                }
                if self.collecting.load(Ordering::Acquire) {
                    if let Some(b) = ix::beacon(&whole, m.rssi, m.channel) {
                        let mut v = self.beacons.lock();
                        let room = v.len() < 256;
                        match v.iter_mut().find(|x| x.bssid == b.bssid) {
                            // A hidden network's name is only in its
                            // probe answers.
                            Some(x) if b.hidden() && !x.hidden() => {}
                            Some(x) => *x = b,
                            None if room => v.push(b),
                            None => {}
                        }
                    }
                }
            } else if ours && (m.group() || m.header[4..10] == *self.mac.lock()) {
                let mut q = self.mgmt.lock();
                if q.len() < 32 {
                    q.push_back(whole);
                }
            }
            return;
        }
        self.rx_frames.fetch_add(1, Ordering::Relaxed);
        // Fragments are not put together (no access point sends any).
        if !ours || m.header[1] & 4 != 0 || m.header[22] & 15 != 0 {
            return;
        }
        let tid = m.tid().unwrap_or(0);
        if !m.group() && m.amsdu.is_none() {
            let last = &mut rx.last_seq[m.tid().map_or(16, |t| t as usize)];
            if m.retry() && *last == m.seq() {
                return;
            }
            *last = m.seq();
        }
        let Some(e) = ix::ethernet(m) else { return };
        // What the access point repeats of our own.
        if e[6..12] == *self.mac.lock() {
            return;
        }
        if self.keyed.load(Ordering::Acquire) && m.pn.is_none() && e[12..14] != [0x88, 0x8e] {
            self.rx_bad.fetch_add(1, Ordering::Relaxed);
            return;
        }
        let pn = m.pn.map(|pn| (pn, if m.group() { 16 + m.key_id as usize } else { tid as usize }));
        let mut item = Item { frames: alloc::vec![e], pn };
        if let Some((n, last)) = m.amsdu {
            // The chip splits an A-MSDU; its parts stay together.
            if n > 0 {
                match rx.amsdu.take() {
                    Some((s, t, mut whole)) if s == m.seq() && t == tid => {
                        whole.frames.append(&mut item.frames);
                        item = whole;
                    }
                    _ => {}
                }
            }
            if !last {
                rx.amsdu = Some((m.seq(), tid, item));
                return;
            }
        }
        let mut out = Vec::new();
        if m.baid != 0x7f && !m.group() && rx.reorder.active(tid) {
            let now = time::uptime_ms();
            rx.reorder.rx(tid, m.seq(), item, now, &mut out);
            rx.reorder.bar(tid, m.nssn, now, &mut out);
        } else {
            out.push(item);
        }
        self.deliver(rx, out);
    }

    /// The firmware says that frames before `nssn` will not come again.
    fn release_to(&self, rx: &mut Rx, baid: usize, nssn: u16) {
        let Some(&tid) = rx.baids.get(baid).filter(|t| **t != 255) else { return };
        let mut out = Vec::new();
        rx.reorder.bar(tid, nssn, time::uptime_ms(), &mut out);
        self.deliver(rx, out);
    }

    /// Frames in order: drop replayed ones and hand on the rest.
    fn deliver(&self, rx: &mut Rx, items: Vec<Item>) {
        for i in items {
            if let Some((pn, k)) = i.pn {
                if pn <= rx.pn[k] {
                    self.replays.fetch_add(1, Ordering::Relaxed);
                    continue;
                }
                rx.pn[k] = pn;
            }
            let mut q = self.rxq.lock();
            for f in i.frames {
                if q.len() < 1024 {
                    q.push_back(f);
                }
            }
        }
    }
}

/// Networks.
impl Card {
    fn send_mgmt(&self, frame: &[u8], channel: u8) -> bool {
        let mut t = self.tx.lock();
        t.seq[0] = t.seq[0].wrapping_add(1) & 0xfff;
        let mut h = [0u8; 24];
        h.copy_from_slice(&frame[..24]);
        h[22..24].copy_from_slice(&(t.seq[0] << 4).to_le_bytes());
        let Some(q) = t.mgmt.as_mut() else { return false };
        q.put(&self.regs, ix::TX_CMD_RATE | ix::TX_NO_ENCRYPTION, ix::mgmt_rate(channel), &h, [&frame[24..], &[]])
    }

    /// The next management frame of subtype `sub` from the network.
    fn wait_mgmt(&self, sub: u8, ms: u64) -> Option<Vec<u8>> {
        let t0 = time::uptime_ms();
        loop {
            self.service();
            while let Some(f) = self.mgmt.lock().pop_front() {
                if f[0] & 0xf0 == sub || matches!(f[0] & 0xf0, ix::SUB_DEAUTH | ix::SUB_DISASSOC) {
                    return Some(f);
                }
            }
            if time::uptime_ms() - t0 > ms || self.dead.load(Ordering::Acquire) {
                return None;
            }
            time::sleep_ms(1);
        }
    }

    /// Ask for a transmit queue for traffic class `tid`.
    fn add_queue(&self, g: &mut Inner, tid: u8) -> Result<Ring, WlanError> {
        let mut q = Ring::new()?;
        let a = self.command(g, ix::SCD_QUEUE, &ix::queue_add(tid, q.tfd.addr(0), q.counts.addr(0), SLOTS))?;
        let (n, at) = ix::queue_answer(&a).ok_or_else(|| WlanError::Failed("short queue answer".into()))?;
        q.queue = n;
        q.write = at;
        q.read = at;
        Ok(q)
    }

    fn set_channel(&self, g: &mut Inner, c: Chan, chains: u32) -> Result<(), WlanError> {
        if g.phy_2ghz != c.is_2ghz() {
            // Another band: the context is made anew.
            let old = Chan::narrow(if g.phy_2ghz { 1 } else { 36 });
            self.command(g, ix::PHY_CONTEXT, &ix::phy_context(0, ix::ACTION_REMOVE, old))?;
            self.command(g, ix::PHY_CONTEXT, &ix::phy_context(0, ix::ACTION_ADD, c))?;
            g.phy_2ghz = c.is_2ghz();
        } else {
            self.command(g, ix::PHY_CONTEXT, &ix::phy_context(0, ix::ACTION_MODIFY, c))?;
        }
        self.command(g, ix::RLC_CONFIG, &ix::rlc_config(0, g.rx_ant, chains, chains))?;
        Ok(())
    }

    /// (Their memory is freed after the lock is let go.)
    fn forget_queues(&self) {
        let old = core::mem::take(&mut *self.tx.lock());
        drop(old);
    }

    fn forget_network(&self, g: &mut Inner) {
        self.session.store(false, Ordering::Release);
        g.have = 0;
        g.bss = None;
        *self.bssid.lock() = None;
        *self.timing.lock() = None;
        *self.standard.lock() = "";
        self.keyed.store(false, Ordering::Release);
        self.rate.store(0, Ordering::Relaxed);
        self.forget_queues();
        self.rx.lock().forget();
        self.mgmt.lock().clear();
    }

    /// Undo what [`Card::join`] set up, as far as it came.
    fn leave(&self, g: &mut Inner) {
        let have = g.have;
        let bss = g.bss.take();
        // A time event, a block-ack session or queued frames left behind
        // make the firmware fail when the station or the binding goes.
        for tid in 0..16 {
            self.end_block_ack(g, tid);
        }
        let mut run = |c: Cmd, body: &[u8]| {
            if let Err(e) = self.command(g, c, body) {
                wlog!("{}: {}: {e}", self.name, ix::command_name(c));
            }
        };
        if self.session.swap(false, Ordering::AcqRel) {
            run(ix::SESSION_PROTECT, &ix::session_end());
        }
        if have & HAVE_STATION != 0 {
            run(ix::ADD_STA, &ix::drain_sta(true));
            run(ix::TXPATH_FLUSH, &ix::flush_queues());
            run(ix::ADD_STA, &ix::drain_sta(false));
        }
        if have & HAVE_DATA != 0 {
            run(ix::SCD_QUEUE, &ix::queue_remove(0));
        }
        if have & HAVE_MGMT != 0 {
            run(ix::SCD_QUEUE, &ix::queue_remove(ix::TID_MGMT));
        }
        if have & HAVE_STATION != 0 {
            run(ix::REMOVE_STA, &ix::remove_sta());
        }
        if have & HAVE_BINDING != 0 {
            run(ix::BINDING, &ix::binding(ix::ACTION_REMOVE));
        }
        if let (true, Some(b)) = (have & HAVE_MAC != 0, &bss) {
            run(ix::MAC_CONTEXT, &ix::mac_context([0; 6], b, ix::ACTION_REMOVE, None));
        }
        self.forget_network(g);
    }

    /// Authenticate with and associate to `bss`, using at most `limit`.
    fn join(&self, g: &mut Inner, bss: &Bss, rsn_ie: Option<&[u8]>, limit: Mode) -> Result<(u16, Link), WlanError> {
        let mac = *self.mac.lock();
        let ch = bss.channel;
        let link = Link::new(bss, limit);
        self.set_channel(g, Chan::narrow(ch), 1)?;
        g.bss = Some(bss.clone());
        self.command(g, ix::MAC_CONTEXT, &ix::mac_context(mac, bss, ix::ACTION_ADD, None))?;
        g.have |= HAVE_MAC;
        self.command_ok(g, ix::BINDING, &ix::binding(ix::ACTION_ADD))?;
        g.have |= HAVE_BINDING;
        self.command_sta(g, ix::ADD_STA, &ix::add_sta(bss.bssid, None))?;
        g.have |= HAVE_STATION;
        let q = self.add_queue(g, ix::TID_MGMT)?;
        g.have |= HAVE_MGMT;
        self.tx.lock().mgmt = Some(q);
        *self.bssid.lock() = Some(bss.bssid);

        // Stay on the channel until this is done.
        self.notes.fetch_and(!NOTE_SESSION, Ordering::AcqRel);
        self.command(g, ix::SESSION_PROTECT, &ix::session_protection(bss.beacon_interval.max(100) as u32 * 9))?;
        self.session.store(true, Ordering::Release);
        if let Err(e) = self.wait(NOTE_SESSION, 600, "time on the channel") {
            if self.dead.load(Ordering::Acquire) {
                return Err(e);
            }
            wlog!("{}: {e}; going on", self.name);
        }
        // A beacon, for the access point's clock.
        let t0 = time::uptime_ms();
        while self.timing.lock().is_none() && time::uptime_ms() - t0 < 2 * bss.beacon_interval.max(100) as u64 {
            self.service();
            time::sleep_ms(1);
        }

        let bssid = bss.bssid;
        let failed = self.tx_failed.load(Ordering::Relaxed);
        let ask = |frame: &[u8], sub: u8, what: &str| -> Result<Vec<u8>, WlanError> {
            for _ in 0..3 {
                if !self.send_mgmt(frame, ch) {
                    return Err(WlanError::Failed("the management queue is full".into()));
                }
                match self.wait_mgmt(sub, 250) {
                    Some(f) if f[0] & 0xf0 == sub => return Ok(f),
                    Some(f) => {
                        let why = f.get(24..26).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
                        return Err(WlanError::Failed(alloc::format!("the access point sent us away ({what}, reason {why})")));
                    }
                    None => {}
                }
            }
            // (Acknowledged and not answered: the access point does not want
            // us here. Some send a computer to their 5 GHz side so.)
            let (sent, asked) = self.tx.lock().mgmt.as_ref().map_or((0, 0), |q| (q.read, q.write));
            let failed = self.tx_failed.load(Ordering::Relaxed) - failed;
            wlog!("{}: no answer to {what}: {sent} of {asked} frames done, {failed} not acknowledged", self.name);
            Err(WlanError::Timeout(what.into()))
        };
        let f = ask(&ix::auth_frame(mac, bssid), ix::SUB_AUTH, "authentication")?;
        match ix::auth_response(&f) {
            Some((0, 2, 0)) => {}
            r => return Err(WlanError::Failed(alloc::format!("authentication refused ({r:?})"))),
        }
        let f = ask(&ix::assoc_request(mac, bss, rsn_ie, &link), ix::SUB_ASSOC_RESP, "association")?;
        let aid = match ix::assoc_response(&f) {
            Some((0, aid)) => aid,
            r => return Err(WlanError::Refused("association".into(), r.map_or(0, |r| r.0))),
        };

        // Joined: tell the firmware all about it.
        if link.mode > Mode::Legacy {
            self.set_channel(g, link.chan, 2)?;
        }
        self.command_sta(g, ix::ADD_STA, &ix::add_sta(bssid, Some(&link)))?;
        let (tsf, count, period) = self.timing.lock().unwrap_or((0, 0, 1));
        let assoc = ix::Assoc {
            aid,
            beacon_interval: bss.beacon_interval,
            dtim: period,
            dtim_tsf: tsf + count as u64 * bss.beacon_interval as u64 * 1024,
        };
        self.command(g, ix::MAC_CONTEXT, &ix::mac_context(mac, bss, ix::ACTION_MODIFY, Some(&assoc)))?;
        self.command(g, ix::SMART_FIFO, &ix::smart_fifo(&link))?;
        self.command(g, ix::MCAST_FILTER, &ix::mcast_filter(bssid))?;
        self.command(g, ix::MAC_POWER, &ix::mac_power())?;
        self.command(g, ix::TLC_CONFIG, &link.rate_config())?;
        self.qos.store(bss.wmm(), Ordering::Release);
        if bss.wmm() {
            let q = self.add_queue(g, 0)?;
            g.have |= HAVE_DATA;
            self.tx.lock().data = Some(q);
        }
        Ok((aid, link))
    }

    /// Management frames of the joined network.
    fn manage(&self, f: &[u8]) {
        let sub = f[0] & 0xf0;
        if matches!(sub, ix::SUB_DEAUTH | ix::SUB_DISASSOC) {
            let reason = f.get(24..26).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
            self.link_lost(if sub == ix::SUB_DEAUTH { "deauthenticated" } else { "disassociated" }, reason);
        } else if sub == ix::SUB_ACTION {
            match ix::ba_action(f) {
                Some(ix::BaAction::Add(r)) => self.start_block_ack(&r),
                Some(ix::BaAction::Delete(tid)) => self.stop_block_ack(tid),
                None => {}
            }
        }
    }

    fn start_block_ack(&self, r: &ix::AddBa) {
        let mut g = self.inner.lock();
        let Some(bss) = g.bss.clone() else { return };
        let window = if r.window == 0 { BA_WINDOW } else { r.window.min(BA_WINDOW) };
        self.end_block_ack(&mut g, r.tid);
        let baid = self.command(&mut g, ix::RX_BAID, &ix::baid_add(r.tid, r.ssn, window)).ok().and_then(|a| a.first().copied()).filter(|b| *b < 32);
        let Some(baid) = baid else {
            self.send_mgmt(&ix::addba_response(*self.mac.lock(), bss.bssid, r, None), bss.channel);
            return;
        };
        {
            let mut rx = self.rx.lock();
            let mut held = Vec::new();
            rx.reorder.start(r.tid, r.ssn, window, &mut held);
            rx.baids[baid as usize] = r.tid;
            self.deliver(&mut rx, held);
        }
        self.send_mgmt(&ix::addba_response(*self.mac.lock(), bss.bssid, r, Some(window)), bss.channel);
        wlog!("{}: block ack on TID {} (window {window}, from sequence {})", self.name, r.tid, r.ssn);
    }

    fn end_block_ack(&self, g: &mut Inner, tid: u8) {
        {
            let mut rx = self.rx.lock();
            if !rx.baids.contains(&tid) {
                return;
            }
            rx.baids.iter_mut().filter(|t| **t == tid).for_each(|t| *t = 255);
            let mut held = Vec::new();
            rx.reorder.stop(tid, &mut held);
            self.deliver(&mut rx, held);
        }
        let _ = self.command(g, ix::RX_BAID, &ix::baid_remove(tid));
    }

    fn stop_block_ack(&self, tid: u8) {
        let mut g = self.inner.lock();
        self.end_block_ack(&mut g, tid);
    }

    /// The rate the firmware sends at now.
    fn rate_text(&self) -> String {
        let r = self.rate.load(Ordering::Relaxed);
        if r == 0 {
            return String::new();
        }
        let width = 20 << (r >> 11 & 7).min(3);
        let (mcs, nss) = (r & 15, (r >> 4 & 1) + 1);
        match r >> 8 & 7 {
            0 => alloc::format!("802.11b rate {}", r & 7),
            1 => alloc::format!("{} Mbit/s", [6, 9, 12, 18, 24, 36, 48, 54][(r & 7) as usize]),
            2 => alloc::format!("802.11n MCS {}, {width} MHz", r & 0x1f),
            3 => alloc::format!("802.11ac MCS {mcs}, {nss} stream(s), {width} MHz"),
            _ => alloc::format!("{r:#x}"),
        }
    }
}

impl Wlan for Card {
    fn name(&self) -> String {
        self.name.clone()
    }

    fn caps(&self) -> u32 {
        ddk_wlan::WLAN_CAP_2GHZ | ddk_wlan::WLAN_CAP_5GHZ | ddk_wlan::WLAN_CAP_FULL_MAC
    }

    fn mac(&self) -> [u8; 6] {
        *self.mac.lock()
    }

    fn start(&self) -> Result<String, WlanError> {
        let mut g = self.inner.lock();
        self.bring_up(&mut g)
    }

    fn scan(&self, ssid: &[u8], found: &mut dyn FnMut(&ddk_wlan::Bss)) -> Result<(), WlanError> {
        self.beacons.lock().clear();
        self.notes.fetch_and(!NOTE_SCAN, Ordering::AcqRel);
        self.collecting.store(true, Ordering::Release);
        let r = {
            let mut g = self.inner.lock();
            if g.up {
                let req = ix::scan_request(*self.mac.lock(), ssid, &g.channels, g.have != 0);
                self.command(&mut g, ix::SCAN_REQ, &req).map(|_| ())
            } else {
                Err(WlanError::NotReady)
            }
        };
        // (The command lock is free while the chip scans.)
        let r = r.and_then(|_| self.wait(NOTE_SCAN, 20_000, "the scan"));
        self.collecting.store(false, Ordering::Release);
        let list = core::mem::take(&mut *self.beacons.lock());
        r?;
        for b in &list {
            found(&ddk_wlan::Bss { bssid: b.bssid, channel: b.channel, rssi: b.rssi, capability: b.capability, beacon_interval: b.beacon_interval, ies: &b.ies });
        }
        Ok(())
    }

    fn diagnostics(&self) -> Vec<(String, String)> {
        let n = |v: &AtomicU64| alloc::format!("{}", v.load(Ordering::Relaxed));
        let (mgmt, data) = {
            let t = self.tx.lock();
            (t.mgmt.as_ref().map_or(0, |q| q.pending()), t.data.as_ref().map_or(0, |q| q.pending()))
        };
        alloc::vec![
            ("firmware".into(), self.version_text()),
            ("rx_frames".into(), n(&self.rx_frames)),
            ("rx_bad".into(), n(&self.rx_bad)),
            ("rx_replayed".into(), n(&self.replays)),
            ("rx_old".into(), alloc::format!("{}", self.rx.lock().reorder.old)),
            ("tx_frames".into(), n(&self.tx_frames)),
            ("tx_failed".into(), n(&self.tx_failed)),
            ("tx_dropped".into(), n(&self.tx_dropped)),
            ("tx_pending".into(), alloc::format!("{mgmt}+{data}")),
            ("interrupts".into(), n(&IRQS)),
            ("signal_now".into(), alloc::format!("-{} dBm", self.signal.load(Ordering::Relaxed))),
            ("standard".into(), String::from(*self.standard.lock())),
            ("rate".into(), self.rate_text()),
        ]
    }

    fn connect(&self, b: &ddk_wlan::Bss, rsn_ie: Option<&[u8]>) -> Result<u16, WlanError> {
        let bss = &Bss::new(b.bssid, b.rssi, b.beacon_interval, b.capability, b.ies, b.channel);
        let mut g = self.inner.lock();
        if !g.up {
            return Err(WlanError::NotReady);
        }
        self.joining.store(true, Ordering::Release);
        let mut r = Err(WlanError::NotReady);
        for limit in [Mode::Vht, Mode::Legacy] {
            self.leave(&mut g);
            self.rxq.lock().clear();
            self.lost.lock().take();
            r = self.join(&mut g, bss, rsn_ie, limit);
            // A network that refuses what 802.11n/ac adds is joined
            // without it.
            match &r {
                Err(WlanError::Refused(w, s)) if w == "association" => wlog!("{}: association refused (status {s})", self.name),
                _ => break,
            }
        }
        self.joining.store(false, Ordering::Release);
        match r {
            Ok((aid, link)) => {
                *self.standard.lock() = link.name();
                wlog!("{}: associated as {} ({} MHz, {} stream(s))", self.name, link.name(), link.chan.width, link.streams);
                Ok(aid)
            }
            Err(e) => {
                self.leave(&mut g);
                Err(e)
            }
        }
    }

    fn disconnect(&self) {
        let mut g = self.inner.lock();
        let Some(bss) = g.bss.clone() else { return };
        self.keyed.store(false, Ordering::Release);
        if self.send_mgmt(&ix::deauth_frame(*self.mac.lock(), bss.bssid, 3), bss.channel) {
            let t0 = time::uptime_ms();
            while self.tx.lock().mgmt.as_ref().is_some_and(|q| q.pending() > 0) && time::uptime_ms() - t0 < 100 {
                self.service();
                time::sleep_ms(1);
            }
        }
        self.leave(&mut g);
    }

    fn set_key(&self, k: &ddk_wlan::Key) -> Result<(), WlanError> {
        if k.key.len() != 16 {
            return Err(WlanError::Unsupported);
        }
        let mut g = self.inner.lock();
        self.command_sta(&mut g, ix::ADD_STA_KEY, &ix::add_key(k.pairwise, k.index, k.key))?;
        let mut rx = self.rx.lock();
        if k.pairwise {
            rx.pn[..16].fill(0);
            self.keyed.store(true, Ordering::Release);
        } else {
            rx.pn[16 + (k.index & 3) as usize] = k.rsc;
        }
        Ok(())
    }

    fn set_power_save(&self, on: bool) -> Result<(), WlanError> {
        if on { Err(WlanError::Unsupported) } else { Ok(()) }
    }

    fn send(&self, frame: &[u8]) -> bool {
        let Some(bssid) = *self.bssid.lock() else { return false };
        let eapol = frame.len() >= 14 && frame[12..14] == [0x88, 0x8e];
        let keyed = self.keyed.load(Ordering::Acquire);
        let qos = self.qos.load(Ordering::Acquire);
        let mut t = self.tx.lock();
        let seq = t.seq[qos as usize].wrapping_add(1) & 0xfff;
        let Some((h, snap, at)) = ix::data_frame(frame, bssid, qos, seq, keyed) else { return false };
        let Tx { mgmt, data, .. } = &mut *t;
        let Some(q) = (if qos { data } else { mgmt }).as_mut() else { return false };
        let flags = if keyed { 0 } else { ix::TX_NO_ENCRYPTION } | if eapol { ix::TX_HIGH_PRIORITY } else { 0 };
        let ok = q.put(&self.regs, flags, 0, &h, [&snap, &frame[at..]]);
        if ok {
            t.seq[qos as usize] = seq;
        }
        drop(t);
        if ok { &self.tx_frames } else { &self.tx_dropped }.fetch_add(1, Ordering::Relaxed);
        ok
    }

    fn flush_tx(&self, ms: u64) {
        let t0 = time::uptime_ms();
        loop {
            self.service();
            let busy = {
                let t = self.tx.lock();
                [&t.mgmt, &t.data].into_iter().flatten().any(|q| q.pending() > 0)
            };
            if !busy || time::uptime_ms() - t0 > ms {
                return;
            }
            time::sleep_ms(1);
        }
    }

    fn poll(&self, f: &mut dyn FnMut(WlanEvent)) {
        self.service();
        if !self.joining.load(Ordering::Acquire) {
            loop {
                let Some(m) = self.mgmt.lock().pop_front() else { break };
                self.manage(&m);
            }
            let stuck = {
                let t = self.tx.lock();
                let now = time::uptime_ms();
                [&t.mgmt, &t.data].into_iter().flatten().any(|q| q.pending() > 0 && now - q.moved > 10_000)
            };
            if stuck && !self.dead.swap(true, Ordering::AcqRel) {
                let t = self.tx.lock();
                let place = |q: &Option<Ring>| q.as_ref().map_or((0, 0, 0), |q| (q.queue, q.read, q.write));
                let (m, d) = (place(&t.mgmt), place(&t.data));
                drop(t);
                let r = &self.regs;
                wlog!("{}: nothing sent for 10 s (queue, sent, written: {m:?} {d:?}); causes {:#x} {:#x}, last report {}", self.name, r.r(MSIX_FH_CAUSES), r.r(MSIX_HW_CAUSES), self.report.lock().clone());
                self.log_error();
            }
            if self.dead.load(Ordering::Acquire) {
                if self.bssid.lock().is_some() {
                    self.link_lost("the WiFi chip failed", 0);
                }
                if self.regs.r(HW_REV) != u32::MAX {
                    self.recover();
                }
            }
            let lost = self.lost.lock().take();
            if let Some((why, reason)) = lost {
                let mut g = self.inner.lock();
                if g.have != 0 {
                    self.leave(&mut g);
                }
                drop(g);
                f(WlanEvent::Disconnected { why, reason });
            }
        }
        loop {
            let Some(fr) = self.rxq.lock().pop_front() else { break };
            f(WlanEvent::Frame(&fr));
        }
    }
}
