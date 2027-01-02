//! xHCI (USB 3) host controllers: root ports, hubs, device enumeration,
//! the interrupt-IN transfers of HID boot keyboards and mice and of hubs,
//! and the bulk transfers of mass storage devices.
//!
//! Bring-up follows the xHCI specification: BIOS hand-off through the USB
//! Legacy Support capability, halt and reset, scratchpad buffers, the
//! device context base address array, a command ring and one event ring
//! (interrupter 0, one segment). At boot the event ring and the port
//! status registers are polled in a loop until the devices present are
//! configured. Afterwards interrupter 0 interrupts through MSI-X (or
//! MSI): the handler does what the tick would (events, port scan,
//! timers, hubs) if it gets the controller lock, and wakes threads
//! waiting for transfers. The timer tick then only polls while an
//! enumeration is in progress and every SCAN_MS (hot-plug safety net,
//! besides port status change events); without MSI it polls every
//! POLL_TICKS as before.
//!
//! Enumeration is asynchronous and event driven so that the same code runs
//! at boot and in the tick: every device (on a root port or behind a hub)
//! has an enumeration step that advances when its command or control
//! transfer completes. Hubs run the port state machine of `hub`; devices
//! behind them get their route string, root port and, for low and full
//! speed devices behind a high-speed hub, its transaction translator in
//! the slot context.
//!
//! Configurations none of those drivers takes are offered to the USB
//! drivers of loadable modules (`crate::ddk::usb`, DDK 2.1; USB Ethernet
//! is `USBNET.KMD`). The module claims up to a bulk-IN, a bulk-OUT and an
//! interrupt-IN endpoint; once they are configured its `attach` runs on
//! a thread and sets the device up through [`func_control`], then starts
//! the endpoints ([`func_start`]). They run asynchronously like the HID
//! endpoints: receive buffers stay queued on the bulk-IN endpoint and
//! completed ones wait for the module ([`func_recv`]), which copies them
//! out and so queues them again; transfers to send go into transmit
//! buffers on the bulk-OUT endpoint ([`func_send`]) that their
//! completion frees; the interrupt-IN endpoint's data goes to the
//! module's `event` entry as it comes. A device whose first configuration
//! has no driver has its other configurations read (QEMU's usb-net lists
//! RNDIS first, Realtek RTL8153 adapters their vendor mode).
//!
//! A module's device can have a stream besides ([`stream_start`], DDK 2.7;
//! a camera's pictures, `USBCAM.KMD`): an isochronous-IN or bulk-IN
//! endpoint of an alternate setting, which is added to the configuration
//! (and so takes its bandwidth) only while it runs.
//!
//! Mass storage transfers are synchronous instead and run in the thread
//! doing the I/O (`storage`): [`bulk`] and [`control`] queue the TRBs under
//! the controller lock, then poll the event ring themselves, dropping the
//! lock and sleeping until the next interrupt between polls (yielding
//! without one). The tick and the interrupt handler only `try_lock`, so
//! they skip a round while a thread polls; whoever sees the completion
//! event stores it in the device, where the waiting thread picks it up.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::fmt::Write;
use core::ptr::{read_volatile, write_volatile};
use core::sync::atomic::{fence, AtomicBool, Ordering};

use super::hub::{self, Hub};
use super::pci;
use super::storage;
use super::usb::{self, speed, Setup};
use super::hid;
use crate::ddk::usb::{Job, Offer};
use crate::fs::block::BlockDev;
use crate::mm::{mmio, phys};
use crate::msi::{self, Event as IrqEvent};
use crate::sync::SpinLock;

const PAGE: usize = 4096;
/// TRBs per ring segment (one page); the last one is the link TRB.
const TRBS: usize = 256;
/// Pages per device: input context, output context, data buffer, EP0
/// ring, then the rings of the other endpoints (interrupt or bulk).
const DEV_PAGES: usize = 4 + MAX_HID;
/// HID interfaces used per device.
const MAX_HID: usize = 4;
/// Offset of the interrupt transfer buffers in the data page (HID
/// reports, then the hub status-change bitmap).
const REPORT_BUF: usize = 2048;
const REPORT_MAX: usize = 256;
const HUB_BUF: usize = REPORT_BUF + MAX_HID * REPORT_MAX;
/// Module-driven functions: the interrupt-IN endpoint's buffer in the
/// data page, the receive buffers (of up to FUNC_RX_MAX_PAGES pages: a
/// frame, or an NCM transfer block) and the transmit buffers (a page
/// each).
const FUNC_INT_BUF: usize = HUB_BUF + 64;
const FUNC_INT_MAX: usize = 64;
const FUNC_RX_BUFS: usize = 8;
const FUNC_RX_MAX_PAGES: usize = 4;
const FUNC_TX_BUFS: usize = 16;
/// The device page of the stream's ring (the function's endpoints have
/// those before it).
const STREAM_RING_PAGE: usize = 7;
/// Memory of a stream's transfers at most: 24 ms of the fastest high-speed
/// endpoint, a few of a SuperSpeed one.
const STREAM_PAGES: usize = 192;
/// Pages of one transfer at most (a SuperSpeed interval is 48 KB).
const STREAM_TD_PAGES: usize = 16;
/// An interrupt every so many packets of an isochronous stream.
const STREAM_BATCH: u64 = 8;
const FUNC_BUF_PAGES: usize = FUNC_RX_BUFS * FUNC_RX_MAX_PAGES + FUNC_TX_BUFS;
/// Time allowed for one command or control transfer.
const STEP_TIMEOUT_MS: u64 = 1000;
/// A command the controller has not completed this long after it reached
/// the head of the command ring is aborted (Linux waits 5 s too). Commands
/// run one after another: without the abort one stuck command (Address
/// Device to a device that does not answer) blocks every later one, and
/// all USB stops (the Surface Dock: `port 7: timed out (step EnableSlot)`
/// for the Type Cover, over and over).
const CMD_TIMEOUT_MS: u64 = 5000;
/// CRCR Command Abort and Command Ring Running.
const CRCR_CA: u32 = 1 << 2;
const CRCR_CRR: u32 = 1 << 3;
const CC_CMD_RING_STOPPED: u8 = 24;
const CC_CMD_ABORTED: u8 = 25;
/// Boot-time wait for devices to appear and be configured (hubs take a
/// while: power-on, debounce and reset of every port, one device at a
/// time).
const BOOT_MIN_MS: u64 = 250;
const BOOT_MAX_MS: u64 = 8000;
/// Enumeration attempts after the first for a device on a root port.
const ENUM_RETRIES: u8 = 2;
/// Hub tiers below the root ports that the route string can describe.
const MAX_DEPTH: u8 = 5;
/// Poll interval (ticks) and port scan interval (ms) after boot.
const POLL_TICKS: u64 = 4;
const SCAN_MS: u64 = 100;
/// Interrupt endpoint errors tolerated before a device is given up.
const MAX_EP_ERRORS: u32 = 16;
/// Reports traced to the serial port per device (evidence that input
/// arrives over USB).
const TRACE_REPORTS: u32 = 12;

// Capability registers.
const CAPLENGTH: usize = 0x00;
const HCSPARAMS1: usize = 0x04;
const HCSPARAMS2: usize = 0x08;
const HCCPARAMS1: usize = 0x10;
const DBOFF: usize = 0x14;
const RTSOFF: usize = 0x18;

// Operational registers.
const USBCMD: usize = 0x00;
const USBSTS: usize = 0x04;
const PAGESIZE: usize = 0x08;
const CRCR: usize = 0x18;
const DCBAAP: usize = 0x30;
const CONFIG: usize = 0x38;
const PORTSC: usize = 0x400;

const CMD_RUN: u32 = 1 << 0;
const CMD_HCRST: u32 = 1 << 1;
const STS_HCH: u32 = 1 << 0;
const STS_HSE: u32 = 1 << 2;
const STS_EINT: u32 = 1 << 3;
const CMD_INTE: u32 = 1 << 2;
const IMAN_IP: u32 = 1 << 0;
const IMAN_IE: u32 = 1 << 1;
const STS_CNR: u32 = 1 << 11;
const STS_HCE: u32 = 1 << 12;

// Interrupter 0 registers (from the runtime base).
const IMAN: usize = 0x20;
const IMOD: usize = 0x24;
const ERSTSZ: usize = 0x28;
const ERSTBA: usize = 0x30;
const ERDP: usize = 0x38;

// PORTSC bits.
const PORT_CCS: u32 = 1 << 0;
const PORT_PED: u32 = 1 << 1;
const PORT_PR: u32 = 1 << 4;
const PORT_PP: u32 = 1 << 9;
const PORT_CSC: u32 = 1 << 17;
const PORT_PRC: u32 = 1 << 21;
/// Warm Port Reset (USB 3 ports).
const PORT_WPR: u32 = 1 << 31;
/// Port Link State: Inactive, Compliance.
const PLS_INACTIVE: u32 = 6;
const PLS_COMPLIANCE: u32 = 10;
/// Port Link State Disabled, written with Link Write Strobe (USB 3 ports).
const PLS_DISABLED: u32 = 4;
const PORT_LWS: u32 = 1 << 16;
/// All RW1C change bits (CSC PEC WRC OCC PRC PLC CEC).
const PORT_CHANGES: u32 = 0x7f << 17;
/// Bits written back unchanged: PP, port indicator, wake enables.
const PORT_PRESERVE: u32 = PORT_PP | 3 << 14 | 7 << 25;

// TRB types.
const TRB_NORMAL: u32 = 1;
const TRB_SETUP: u32 = 2;
const TRB_DATA: u32 = 3;
const TRB_STATUS: u32 = 4;
const TRB_ISOCH: u32 = 5;
const TRB_LINK: u32 = 6;
const TRB_ENABLE_SLOT: u32 = 9;
const TRB_DISABLE_SLOT: u32 = 10;
const TRB_ADDRESS: u32 = 11;
const TRB_CONFIGURE: u32 = 12;
const TRB_EVALUATE: u32 = 13;
const TRB_RESET_EP: u32 = 14;
const TRB_STOP_EP: u32 = 15;
const TRB_SET_DEQ: u32 = 16;
const TRB_NOOP_CMD: u32 = 23;
const EV_TRANSFER: u32 = 32;
const EV_COMMAND: u32 = 33;
const EV_PORT: u32 = 34;
const EV_HOST: u32 = 37;

// TRB control bits.
const TRB_CYCLE: u32 = 1 << 0;
const TRB_TC: u32 = 1 << 1;
const TRB_ISP: u32 = 1 << 2;
const TRB_CH: u32 = 1 << 4;
const TRB_IOC: u32 = 1 << 5;
const TRB_IDT: u32 = 1 << 6;
/// The event of this TRB raises no interrupt.
const TRB_BEI: u32 = 1 << 9;
/// Isochronous: in the next interval there is.
const TRB_SIA: u32 = 1 << 31;
const TRB_DIR_IN: u32 = 1 << 16;

// Completion codes.
const CC_SUCCESS: u8 = 1;
const CC_STALL: u8 = 6;
const CC_NO_RESOURCES: u8 = 7;
const CC_NO_BANDWIDTH: u8 = 8;
const CC_SHORT: u8 = 13;
const CC_RING_UNDERRUN: u8 = 14;
const CC_RING_OVERRUN: u8 = 15;
const CC_MISSED_SERVICE: u8 = 23;
const CC_STOPPED: u8 = 26;
const CC_STOPPED_LENGTH: u8 = 27;
const CC_STOPPED_SHORT: u8 = 28;

// Endpoint types (endpoint context).
const EP_BULK_OUT: u32 = 2;
const EP_CONTROL: u32 = 4;
const EP_ISOCH_IN: u32 = 5;
const EP_BULK_IN: u32 = 6;
const EP_INTERRUPT_IN: u32 = 7;

fn rd32(base: *mut u8, off: usize) -> u32 {
    unsafe { read_volatile(base.add(off) as *const u32) }
}

fn wr32(base: *mut u8, off: usize, v: u32) {
    unsafe { write_volatile(base.add(off) as *mut u32, v) }
}

fn wr64(base: *mut u8, off: usize, v: u64) {
    wr32(base, off, v as u32);
    wr32(base, off + 4, (v >> 32) as u32);
}

/// Milliseconds that also advance with interrupts disabled (during boot):
/// while the tick count stands still the PIT channel 0 counter, which runs
/// as the tick source, is sampled instead. Each sample counts at least a
/// microsecond, in case the PIT is not running.
struct Clock {
    ticks: u64,
    pit: u16,
    us: u64,
}

const PIT_HZ: u64 = 1_193_182;

fn pit_counter() -> u16 {
    unsafe {
        crate::arch::outb(0x43, 0x00); // latch channel 0
        let lo = crate::arch::inb(0x40) as u16;
        let hi = crate::arch::inb(0x40) as u16;
        hi << 8 | lo
    }
}

impl Clock {
    fn new() -> Clock {
        Clock { ticks: crate::irq::ticks(), pit: pit_counter(), us: 0 }
    }

    fn now_ms(&mut self) -> u64 {
        let t = crate::irq::ticks();
        if t != self.ticks {
            self.us += (t - self.ticks) * 1_000_000 / crate::irq::HZ;
            self.ticks = t;
        } else {
            let div = (PIT_HZ / crate::irq::HZ) as u32;
            let now = pit_counter();
            let d = (self.pit as u32 + div - now as u32) % div;
            self.pit = now;
            self.us += (d as u64 * 1_000_000 / PIT_HZ).max(1);
        }
        self.us / 1000
    }

    /// Busy-wait up to `ms` for `cond`.
    fn wait(&mut self, ms: u64, mut cond: impl FnMut() -> bool) -> bool {
        let end = self.now_ms() + ms;
        while self.now_ms() < end {
            if cond() {
                return true;
            }
            core::hint::spin_loop();
        }
        cond()
    }
}

/// A producer ring (command or transfer) of one segment closed by a link
/// TRB that toggles the cycle state.
struct Ring {
    base: u64,
    idx: usize,
    cycle: bool,
}

impl Ring {
    /// Ring in the page at `base`, which is cleared: a device that gets
    /// another driver has its rings in the same pages again, and what is
    /// left of the old ones carries the cycle bit the controller waits for
    /// (it would go on past the new entries into them).
    fn new(base: u64) -> Ring {
        unsafe { core::ptr::write_bytes(phys::phys_to_virt(base), 0, TRBS * 16) };
        let link = unsafe { phys::phys_to_virt(base).add((TRBS - 1) * 16) as *mut u32 };
        unsafe {
            write_volatile(link, base as u32);
            write_volatile(link.add(1), (base >> 32) as u32);
            write_volatile(link.add(3), TRB_LINK << 10 | TRB_TC);
        }
        Ring { base, idx: 0, cycle: true }
    }

    /// Enqueue one TRB (the cycle bit is added); returns its address.
    fn push(&mut self, param: u64, status: u32, control: u32) -> u64 {
        let addr = self.base + (self.idx * 16) as u64;
        let p = phys::phys_to_virt(addr) as *mut u32;
        let cycle = if self.cycle { TRB_CYCLE } else { 0 };
        unsafe {
            write_volatile(p, param as u32);
            write_volatile(p.add(1), (param >> 32) as u32);
            write_volatile(p.add(2), status);
            fence(Ordering::SeqCst);
            write_volatile(p.add(3), control | cycle);
        }
        self.idx += 1;
        if self.idx == TRBS - 1 {
            // Hand the link TRB over and wrap; it is part of a TD that
            // continues past it.
            let link = unsafe { phys::phys_to_virt(self.base).add((TRBS - 1) * 16) as *mut u32 };
            let chain = control & TRB_CH;
            unsafe { write_volatile(link.add(3), TRB_LINK << 10 | TRB_TC | chain | cycle) };
            self.idx = 0;
            self.cycle = !self.cycle;
        }
        fence(Ordering::SeqCst);
        addr
    }

    /// Dequeue pointer for Set TR Dequeue Pointer: the next free TRB.
    fn enqueue_ptr(&self) -> u64 {
        self.base + (self.idx * 16) as u64 | self.cycle as u64
    }
}

/// An event TRB.
#[derive(Clone, Copy)]
struct Event {
    param: u64,
    status: u32,
    control: u32,
}

impl Event {
    fn kind(&self) -> u32 {
        (self.control >> 10) & 0x3f
    }

    fn code(&self) -> u8 {
        (self.status >> 24) as u8
    }

    fn slot(&self) -> u8 {
        (self.control >> 24) as u8
    }

    fn endpoint(&self) -> u8 {
        ((self.control >> 16) & 0x1f) as u8
    }
}

/// Enumeration and run state of a device.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Step {
    /// Connect debounce before the port reset (root ports).
    Debounce(u64),
    Reset,
    /// Reset recovery.
    Settle(u64),
    EnableSlot,
    Address,
    /// SET_ADDRESS recovery before the first request at the new address
    /// (USB 2.0 9.2.6.3 allows 2 ms; Linux waits 10).
    Addressed(u64),
    DevDesc8,
    Evaluate,
    DevDesc,
    ConfigHead,
    Config,
    SetConfig,
    SetProtocol(u8),
    /// A HID interface that is not a boot device: its report descriptor.
    ReportDesc(u8),
    SetIdle(u8),
    HubDesc,
    HubDepth,
    Configure,
    /// A module driver went away: its endpoints are dropped, then the
    /// device waits for another driver (Unused).
    Deconfigure,
    /// Recovering EP0 after a stall, then continuing the saved step.
    Ep0Reset,
    Ep0Dequeue,
    Running,
    /// Enumerated, no driver.
    Unused,
    Failed,
}

/// A HID interface in use.
struct Hid {
    iface: usb::HidIface,
    kind: hid::Kind,
    /// Report protocol (not a boot device): where its mouse and keyboard
    /// are in its reports; None until the report descriptor is read.
    layout: Option<super::hidreport::Found>,
    /// Boot protocol (SET_PROTOCOL 0); else the report descriptor.
    boot: bool,
    dci: u8,
    ring: Ring,
    len: u16,
    handle: u32,
    errors: u32,
}

/// A hub: its port state machine and status-change endpoint.
struct HubDev {
    hub: Hub,
    ep: usb::Endpoint,
    ring: Ring,
    /// Device index behind each downstream port.
    children: [Option<usize>; hub::MAX_PORTS as usize + 1],
    errors: u32,
}

/// A mass storage (Bulk-Only) interface and its bulk endpoints.
struct Msc {
    iface: u8,
    ep_in: usb::Endpoint,
    ep_out: usb::Endpoint,
    ring_in: Ring,
    ring_out: Ring,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RxState {
    Idle,
    Queued,
    Ready,
}

/// A receive buffer of a module-driven function.
#[derive(Clone, Copy)]
struct RxBuf {
    state: RxState,
    /// Its TRBs while queued.
    trbs: [u64; FUNC_RX_MAX_PAGES],
    len: usize,
}

/// A configuration a module's USB driver claimed: its endpoints and the
/// buffers of their transfers.
struct FuncDev {
    drv: crate::ddk::usb::Driver,
    info: rs2_ddk::UsbDeviceInfo,
    /// The configuration descriptor, for `attach`.
    config: Vec<u8>,
    ep_in: Option<usb::Endpoint>,
    ep_out: Option<usb::Endpoint>,
    ep_int: Option<usb::Endpoint>,
    ring_in: Ring,
    ring_out: Ring,
    ring_int: Ring,
    /// FUNC_BUF_PAGES contiguous pages: receive buffers, then transmit
    /// buffers.
    bufs: u64,
    /// Pages of each receive buffer.
    rx_pages: usize,
    rx: [RxBuf; FUNC_RX_BUFS],
    /// Completed receive buffers in arrival order (a ring).
    ready: [u8; FUNC_RX_BUFS],
    ready_head: usize,
    ready_len: usize,
    /// TRB of each transmit buffer's transfer in flight (0: free).
    tx: [u64; FUNC_TX_BUFS],
    tx_next: usize,
    errors: u32,
    /// The module started the endpoints.
    started: bool,
    /// Its `attach` succeeded: it is told when the device goes.
    attached: bool,
    /// An endpoint was configured: the slot has to be deconfigured.
    configured: bool,
    stream: Option<Stream>,
    /// The stream's interface.
    stream_iface: u8,
}

/// A stream's transfer: what came.
#[derive(Clone, Copy, Default)]
struct StreamTd {
    /// Its first TRB's place in the ring.
    trb: usize,
    len: usize,
    error: bool,
}

/// A stream ([`stream_start`]). Its transfers go round: those numbered
/// `read..done` have arrived and wait for the module, `done..queued` are
/// the controller's; number n uses slot n % `tds.len()`.
struct Stream {
    dci: u8,
    /// bEndpointAddress.
    address: u8,
    /// The interface's setting it is in.
    alternate: u8,
    isoch: bool,
    mps: usize,
    /// Packets per burst (SuperSpeed; else 1).
    burst: usize,
    ring: Ring,
    /// `td_pages` for each transfer.
    pages: Vec<u64>,
    td_pages: usize,
    /// Bytes of a transfer.
    size: usize,
    tds: Vec<StreamTd>,
    read: u64,
    done: u64,
    queued: u64,
    /// Transfers may be queued: not while it is set up, recovers from an
    /// error or ends.
    running: bool,
    errors: u32,
}

impl Stream {
    /// Bytes of a transfer's TRB `k`.
    fn trb_len(&self, k: usize) -> usize {
        (self.size - k * PAGE).min(PAGE)
    }

    fn page(&self, slot: usize, k: usize) -> u64 {
        self.pages[slot * self.td_pages + k]
    }
}

impl FuncDev {
    fn rx_buf(&self, b: usize) -> u64 {
        self.bufs + (b * FUNC_RX_MAX_PAGES * PAGE) as u64
    }

    fn tx_buf(&self, b: usize) -> u64 {
        self.bufs + ((FUNC_RX_BUFS * FUNC_RX_MAX_PAGES + b) * PAGE) as u64
    }

    fn is_ep(&self, dci: u8) -> bool {
        [self.ep_in, self.ep_out, self.ep_int].iter().flatten().any(|e| e.dci() == dci) || self.stream.as_ref().is_some_and(|s| s.dci == dci)
    }
}

/// Whether a configuration has a driver.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Choice {
    Taken,
    Nobody,
    /// A module's, in a process, is being asked.
    Later,
}

/// A transfer started from thread context, and its outcome.
struct SyncXfer {
    dci: u8,
    /// TRB addresses and data lengths of the TD (control transfers:
    /// setup, data, status).
    trbs: Vec<(u64, u32)>,
    /// Bytes moved when a short packet ended the data early.
    short: Option<usize>,
    /// Completion code and bytes transferred.
    done: Option<(u8, usize)>,
}

struct Device {
    /// Distinguishes this device from a later one in the same place.
    epoch: u32,
    speed: u8,
    slot: u8,
    step: Step,
    /// Step to continue after EP0 stall recovery.
    resume: Step,
    deadline: u64,
    /// DEV_PAGES contiguous pages, 0 until a slot is enabled.
    mem: u64,
    ep0: Ring,
    mps0: u16,
    /// Status stage TRB of the control transfer in flight.
    status_trb: u64,
    desc: usb::DeviceDesc,
    config: u8,
    /// The device's class, or its first interface's when the device
    /// leaves it to the interfaces (for the resource manager).
    iface_class: u8,
    /// Root hub port (1-based) the device is reached through.
    root_port: u8,
    /// Route string: the hub port of each tier, one nibble per tier.
    route: u32,
    /// Hubs between the root port and the device.
    depth: u8,
    /// Parent hub (device index) and its port.
    parent: Option<(usize, u8)>,
    /// Transaction translator (high-speed hub slot and port) of a low or
    /// full speed device behind a high-speed hub; 0 if none.
    tt: (u8, u8),
    hids: Vec<Hid>,
    hub: Option<HubDev>,
    msc: Option<Msc>,
    func: Option<FuncDev>,
    /// What drivers in processes said to a configuration: the driver's gate,
    /// the configuration's index, what it claims.
    answers: Vec<(u32, u8, Option<rs2_ddk::UsbClaim>)>,
    /// Index of the configuration being read or used, and its length.
    config_index: u8,
    config_len: u16,
    /// Read again for a module driver that registered: no "no driver"
    /// message if there still is none.
    reprobing: bool,
    /// LED state last sent; a SET_REPORT (or hub request) is in flight.
    leds: u8,
    ctl_busy: bool,
    reports: u32,
    sync: Option<SyncXfer>,
}

impl Device {
    fn new(epoch: u32, root_port: u8, step: Step) -> Device {
        Device {
            epoch,
            speed: 0,
            slot: 0,
            step,
            resume: Step::Failed,
            deadline: 0,
            mem: 0,
            ep0: Ring { base: 0, idx: 0, cycle: true },
            mps0: 8,
            status_trb: 0,
            desc: usb::DeviceDesc::default(),
            config: 0,
            iface_class: 0,
            root_port,
            route: 0,
            depth: 0,
            parent: None,
            tt: (0, 0),
            hids: Vec::new(),
            hub: None,
            msc: None,
            func: None,
            answers: Vec::new(),
            config_index: 0,
            config_len: 0,
            reprobing: false,
            leds: 0,
            ctl_busy: false,
            reports: 0,
            sync: None,
        }
    }

    fn page(&self, n: usize) -> u64 {
        self.mem + (n * PAGE) as u64
    }

    fn in_ctx(&self) -> u64 {
        self.page(0)
    }

    fn out_ctx(&self) -> u64 {
        self.page(1)
    }

    fn data(&self) -> u64 {
        self.page(2)
    }

    fn data_slice(&self, len: usize) -> &[u8] {
        unsafe { core::slice::from_raw_parts(phys::phys_to_virt(self.data()), len.min(REPORT_BUF)) }
    }

    /// The transfer ring of endpoint `dci`.
    fn ring(&mut self, dci: u8) -> Option<&mut Ring> {
        if dci == 1 {
            return Some(&mut self.ep0);
        }
        if let Some(n) = self.hids.iter().position(|h| h.dci == dci) {
            return Some(&mut self.hids[n].ring);
        }
        if self.hub.as_ref().is_some_and(|h| h.ep.dci() == dci) {
            return self.hub.as_mut().map(|h| &mut h.ring);
        }
        if let Some(f) = self.func.as_mut() {
            if f.ep_in.is_some_and(|e| e.dci() == dci) {
                return Some(&mut f.ring_in);
            } else if f.ep_out.is_some_and(|e| e.dci() == dci) {
                return Some(&mut f.ring_out);
            } else if f.ep_int.is_some_and(|e| e.dci() == dci) {
                return Some(&mut f.ring_int);
            } else if let Some(s) = f.stream.as_mut().filter(|s| s.dci == dci) {
                return Some(&mut s.ring);
            }
        }
        let m = self.msc.as_mut()?;
        if m.ep_in.dci() == dci {
            Some(&mut m.ring_in)
        } else if m.ep_out.dci() == dci {
            Some(&mut m.ring_out)
        } else {
            None
        }
    }

    /// Whether `dci` is a bulk endpoint (used only from thread context).
    fn is_bulk(&self, dci: u8) -> bool {
        self.msc.as_ref().is_some_and(|m| m.ep_in.dci() == dci || m.ep_out.dci() == dci)
    }

    /// "1" for root port 1, "1.3.2" behind hubs.
    fn path(&self) -> String {
        let mut s = String::new();
        let _ = write!(s, "{}", self.root_port);
        for t in 0..self.depth {
            let _ = write!(s, ".{}", (self.route >> (4 * t)) & 0xf);
        }
        s
    }
}

/// Commands in flight, with what they were for.
#[derive(Clone, Copy)]
enum Cmd {
    /// Part of the device's enumeration (its current step).
    Step,
    /// Interrupt endpoint `dci` recovery after an error.
    EpReset(u8),
    EpDequeue(u8),
    /// Slot of a removed device; its memory (and a network adapter's
    /// buffers) is freed on completion.
    DisableSlot(u64, u64),
    /// Issued from thread context; the completion code is kept in
    /// `sync_cmds`.
    Sync,
}

struct Ctrl {
    name: String,
    /// The PCI function (bus, device, function).
    bdf: (u8, u8, u8),
    /// Position in CTRLS.
    index: usize,
    op: *mut u8,
    rt: *mut u8,
    db: *mut u8,
    /// Context size: 32 or 64 bytes.
    csz: usize,
    ports: usize,
    /// Physical address limit for DMA memory (no 64-bit addressing).
    limit: u64,
    dcbaa: u64,
    cmd: Ring,
    ev_base: u64,
    ev_idx: usize,
    ev_cycle: bool,
    cmds: Vec<(u64, usize, u32, Cmd)>,
    /// Streams of removed devices, by the Disable Slot command after which
    /// their memory is free.
    old_streams: Vec<(u64, Stream)>,
    /// The controller follows xHCI 1.0 or later.
    v1: bool,
    /// The command at the head of the ring and since when it is there.
    head: (u64, u64),
    /// A Command Abort was asked for at this time (0: none).
    aborting: u64,
    /// The root port of the device whose command hung was disabled at
    /// this time (0: not done for the command at the head).
    disabled: u64,
    /// Root ports (1-based) left alone: a command for their device hung.
    skip: Vec<u8>,
    /// During boot: a command hung past the abort; reset the controller
    /// and enumerate again without its port (probe).
    restart: bool,
    /// Enumeration retries used on each root port while connected.
    retries: Vec<u8>,
    /// Failed devices (index, epoch) to forget so they are found again.
    retry: Vec<(usize, u32)>,
    /// All devices; `root` and the hubs' children index into this.
    devs: Vec<Option<Device>>,
    /// Device on each root port.
    root: Vec<Option<usize>>,
    next_epoch: u32,
    clock: Clock,
    last_scan: u64,
    dead: bool,
    booting: bool,
    /// Mass storage devices configured during boot, set up once the
    /// controller is registered.
    new_storage: Vec<usize>,
    /// Completion codes of thread-context commands, by TRB address.
    sync_cmds: Vec<(u64, u8)>,
    /// Signalled by interrupter 0's interrupt, if it has one.
    irq: Option<&'static IrqEvent>,
    /// A port status change event arrived: scan the ports now.
    port_event: bool,
}

/// What the interrupt handler needs without the controller lock.
struct IrqCtx {
    index: usize,
    op: *mut u8,
    rt: *mut u8,
    event: IrqEvent,
}

unsafe impl Sync for IrqCtx {}

/// Interrupter 0: acknowledge, process the event ring like the tick does
/// (if no thread holds the controller), wake transfer waiters.
fn interrupt(ctx: usize) {
    let x = unsafe { &*(ctx as *const IrqCtx) };
    wr32(x.op, USBSTS, STS_EINT);
    wr32(x.rt, IMAN, IMAN_IE | IMAN_IP);
    if let Some(mut cs) = CTRLS.try_lock() {
        if let Some(c) = cs.get_mut(x.index) {
            c.poll();
        }
    }
    x.event.signal();
}

unsafe impl Send for Ctrl {}

static CTRLS: SpinLock<Vec<Ctrl>> = SpinLock::new(Vec::new());

/// `xhcistall` (testing the command watchdog in QEMU, whose commands never
/// hang): the first Address Device is queued with the wrong cycle bit, so
/// the controller stops in front of it as before a command that does not
/// complete. STALLED is that TRB.
static STALL_ARMED: AtomicBool = AtomicBool::new(false);
/// `xhcistall=hard`: the hung command also ignores the port being
/// disabled and Command Abort, as on the Surface Dock (QEMU's ring is not
/// running in front of the stalled TRB, and an abort written then would
/// move its dequeue pointer: the abort is not written).
static STALL_HARD: AtomicBool = AtomicBool::new(false);
/// `xhcifail`: the first device's enumeration fails once (testing the
/// retry in QEMU).
static FAIL_ARMED: AtomicBool = AtomicBool::new(false);
static STALLED: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Size of memory BAR 0 (sized with decoding off).
fn bar_size(dev: &pci::Device) -> u64 {
    let cmd = dev.read(0x04);
    dev.write(0x04, cmd & !0x2);
    let lo = dev.read(0x10);
    dev.write(0x10, 0xffff_ffff);
    let mask = dev.read(0x10) & !0xf;
    dev.write(0x10, lo);
    dev.write(0x04, cmd);
    if mask == 0 {
        0x10000
    } else {
        (!mask as u64 + 1) & 0xffff_ffff
    }
}

/// Take the controller from the BIOS (USB Legacy Support capability) and
/// switch off its SMIs.
fn bios_handoff(cap: *mut u8, clock: &mut Clock) {
    let mut off = ((rd32(cap, HCCPARAMS1) >> 16) as usize) * 4;
    while off != 0 {
        let v = rd32(cap, off);
        if v & 0xff == 1 {
            if v & (1 << 16) != 0 {
                unsafe { write_volatile(cap.add(off + 3), 1u8) };
                let ok = clock.wait(1000, || rd32(cap, off) & (1 << 16) == 0);
                if !ok {
                    crate::println!("xhci: BIOS did not release the controller, taking it");
                    unsafe { write_volatile(cap.add(off + 2), 0u8) };
                }
            } else {
                unsafe { write_volatile(cap.add(off + 3), 1u8) };
            }
            let c = rd32(cap, off + 4);
            wr32(cap, off + 4, (c & !(1 | 1 << 4 | 7 << 13)) | 7 << 29);
        }
        let next = ((v >> 8) & 0xff) as usize;
        if next == 0 {
            break;
        }
        off += next * 4;
    }
}

/// Intel 7/8/9-series chipsets power up with their ports routed to the
/// EHCI controllers; route every port that can switch to the xHCI
/// (XUSB2PR/USB3_PSSEN from their masks XUSB2PRM/USB3PRM).
fn intel_port_routing(dev: &pci::Device) {
    const SWITCHABLE: [u16; 5] = [0x1e31, 0x8c31, 0x9c31, 0x8cb1, 0x9cb1];
    if dev.vendor != 0x8086 || !SWITCHABLE.contains(&dev.device) {
        return;
    }
    let usb3 = dev.read(0xdc) & 0xf;
    dev.write(0xd8, (dev.read(0xd8) & !0xf) | usb3);
    let usb2 = dev.read(0xd4) & 0x7fff;
    dev.write(0xd0, (dev.read(0xd0) & !0x7fff) | usb2);
}

fn alloc_pages(n: usize, limit: u64) -> Option<u64> {
    phys::alloc_contig(n as u64, limit)
}


/// Initialise the controller, configure the devices present and set up
/// the mass storage devices among them. Returns their logical units as
/// block devices, with whether each is an optical drive.
pub fn probe(dev: &pci::Device) -> Vec<(Arc<dyn BlockDev>, bool)> {
    for w in crate::boot_info().cmdline().split_whitespace() {
        if w == "xhcistall" || w == "xhcistall=hard" {
            STALL_ARMED.store(true, Ordering::Relaxed);
            STALL_HARD.store(w.ends_with("hard"), Ordering::Relaxed);
        }
        if w == "xhcifail" {
            FAIL_ARMED.store(true, Ordering::Relaxed);
        }
    }
    let Some(mut c) = start(dev) else { return Vec::new() };
    // Interrupter 0 through MSI-X entry 0 or MSI; the messages flow once
    // the kernel is up (msi::start), boot enumeration polls.
    let ctx: &'static IrqCtx = alloc::boxed::Box::leak(alloc::boxed::Box::new(IrqCtx {
        index: CTRLS.lock().len(),
        op: c.op,
        rt: c.rt,
        event: IrqEvent::new(),
    }));
    if let Some((v, kind)) = msi::setup(dev, true, interrupt, ctx as *const IrqCtx as usize) {
        ctx.event.arm();
        c.irq = Some(&ctx.event);
        wr32(c.rt, IMAN, IMAN_IE | IMAN_IP);
        wr32(c.op, USBCMD, rd32(c.op, USBCMD) | CMD_INTE);
        crate::println!("{}: {kind} vector {v:#x}", c.name);
    }
    c.booting = true;
    c.boot_enumerate();
    if c.restart {
        c = match restart(dev, c) {
            Some(n) => n,
            None => return Vec::new(),
        };
        c.booting = true;
        c.boot_enumerate();
    }
    c.booting = false;
    let pending = core::mem::take(&mut c.new_storage);
    let idx = {
        let mut cs = CTRLS.lock();
        c.index = cs.len();
        cs.push(c);
        cs.len() - 1
    };
    let mut out = Vec::new();
    for i in pending {
        if let Some(info) = storage_info(idx, i) {
            let h = info.handle;
            let units = storage::attach(info);
            crate::resmgr::note_usb_storage(h, &units);
            out.extend(units);
        }
    }
    out
}

/// A command hung during boot past its port being disabled and an abort
/// (the controller stops every later command behind it): reset the
/// controller and start again, leaving the ports in `skip` alone. The old
/// controller's memory is not reused (a few pages, once).
fn restart(dev: &pci::Device, mut old: Ctrl) -> Option<Ctrl> {
    crate::println!("{}: reset; root port(s) {:?} left alone", old.name, old.skip);
    // What the old enumeration set up goes; device handles stay unique.
    for d in old.devs.iter().flatten() {
        for h in &d.hids {
            hid::detach(h.handle);
        }
        // Module drivers are not attached during boot yet (their thread
        // starts later): queued attaches find the old devices gone.
    }
    old.new_storage.clear();
    let mut c = start(dev)?;
    c.skip = core::mem::take(&mut old.skip);
    c.next_epoch = old.next_epoch;
    c.irq = old.irq;
    if c.irq.is_some() {
        wr32(c.rt, IMAN, IMAN_IE | IMAN_IP);
        wr32(c.op, USBCMD, rd32(c.op, USBCMD) | CMD_INTE);
    }
    changed();
    Some(c)
}

/// Bring the controller up: reset, memory structures, run, port power.
fn start(dev: &pci::Device) -> Option<Ctrl> {
    dev.enable();
    // Polled: mask legacy INTx.
    dev.write(0x04, (dev.read(0x04) & 0xffff) | 1 << 10);
    let bar = dev.bar(0);
    if bar == 0 {
        return None;
    }
    let size = bar_size(dev).max(0x1000);
    let cap = mmio::map(bar, size);
    let mut clock = Clock::new();
    let caplen = (rd32(cap, CAPLENGTH) & 0xff) as usize;
    let hcs1 = rd32(cap, HCSPARAMS1);
    let hcs2 = rd32(cap, HCSPARAMS2);
    let hcc1 = rd32(cap, HCCPARAMS1);
    let max_slots = (hcs1 & 0xff) as usize;
    let ports = (hcs1 >> 24) as usize;
    let op = unsafe { cap.add(caplen) };
    let rt = unsafe { cap.add((rd32(cap, RTSOFF) & !0x1f) as usize) };
    let db = unsafe { cap.add((rd32(cap, DBOFF) & !0x3) as usize) };
    let csz = if hcc1 & (1 << 2) != 0 { 64 } else { 32 };
    let limit = if hcc1 & 1 != 0 { u64::MAX } else { 1 << 32 };
    let name = alloc::format!("xhci {:02x}:{:02x}.{}", dev.bus, dev.dev, dev.func);

    bios_handoff(cap, &mut clock);
    intel_port_routing(dev);
    // Halt, then reset.
    if rd32(op, USBSTS) & STS_HCH == 0 {
        wr32(op, USBCMD, rd32(op, USBCMD) & !CMD_RUN);
        if !clock.wait(100, || rd32(op, USBSTS) & STS_HCH != 0) {
            crate::println!("{name}: does not halt");
            return None;
        }
    }
    wr32(op, USBCMD, CMD_HCRST);
    // Some controllers must not be touched right after the reset.
    clock.wait(2, || false);
    if !clock.wait(1000, || rd32(op, USBCMD) & CMD_HCRST == 0 && rd32(op, USBSTS) & STS_CNR == 0) {
        crate::println!("{name}: reset timed out");
        return None;
    }
    let page_bits = rd32(op, PAGESIZE) & 0xffff;
    let hc_page = PAGE << page_bits.trailing_zeros().min(15);
    let scratch = (((hcs2 >> 21) & 0x1f) << 5 | (hcs2 >> 27) & 0x1f) as usize;

    // DCBAA, command ring, event ring, ERST.
    let mem = alloc_pages(4, limit)?;
    let dcbaa = mem;
    let cmd_ring = mem + PAGE as u64;
    let ev_base = mem + 2 * PAGE as u64;
    let erst = mem + 3 * PAGE as u64;
    if scratch > 0 {
        let per = hc_page / PAGE;
        let arr_pages = (scratch * 8).div_ceil(PAGE);
        // Over-allocate to align the buffers to the controller page size.
        let arr = alloc_pages(arr_pages, limit)?;
        let bufs = alloc_pages(scratch * per + per - 1, limit)?;
        let first = (bufs + hc_page as u64 - 1) & !(hc_page as u64 - 1);
        let a = phys::phys_to_virt(arr) as *mut u64;
        for i in 0..scratch {
            unsafe { write_volatile(a.add(i), first + (i * hc_page) as u64) };
        }
        unsafe { write_volatile(phys::phys_to_virt(dcbaa) as *mut u64, arr) };
    }
    unsafe {
        let e = phys::phys_to_virt(erst) as *mut u32;
        write_volatile(e, ev_base as u32);
        write_volatile(e.add(1), (ev_base >> 32) as u32);
        write_volatile(e.add(2), TRBS as u32);
    }
    let slots = max_slots.min(255);
    wr32(op, CONFIG, (rd32(op, CONFIG) & !0xff) | slots as u32);
    wr64(op, DCBAAP, dcbaa);
    let cmd = Ring::new(cmd_ring);
    wr64(op, CRCR, cmd_ring | 1);
    wr32(rt, IMAN, 0);
    wr32(rt, IMOD, 0);
    wr32(rt, ERSTSZ, 1);
    wr64(rt, ERDP, ev_base);
    wr64(rt, ERSTBA, erst);
    fence(Ordering::SeqCst);
    wr32(op, USBCMD, CMD_RUN);
    if !clock.wait(100, || rd32(op, USBSTS) & STS_HCH == 0) {
        crate::println!("{name}: does not start");
        return None;
    }
    crate::println!("{name}: {ports} ports, {slots} slots, {csz}-byte contexts, {scratch} scratchpads");

    let c = Ctrl {
        name,
        bdf: (dev.bus, dev.dev, dev.func),
        op,
        rt,
        db,
        csz,
        ports,
        limit,
        dcbaa,
        cmd,
        ev_base,
        ev_idx: 0,
        ev_cycle: true,
        cmds: Vec::new(),
        old_streams: Vec::new(),
        v1: rd32(cap, CAPLENGTH) >> 16 >= 0x100,
        head: (0, 0),
        aborting: 0,
        disabled: 0,
        skip: Vec::new(),
        restart: false,
        retries: alloc::vec![0; ports],
        retry: Vec::new(),
        devs: Vec::new(),
        root: (0..ports).map(|_| None).collect(),
        next_epoch: 1,
        clock,
        last_scan: 0,
        dead: false,
        booting: false,
        new_storage: Vec::new(),
        sync_cmds: Vec::new(),
        index: 0,
        irq: None,
        port_event: false,
    };
    // Power the ports (when the controller switches port power).
    if hcc1 & (1 << 3) != 0 {
        for p in 0..ports {
            let sc = c.portsc(p);
            if sc & PORT_PP == 0 {
                c.port_write(p, PORT_PP);
            }
        }
    }
    Some(c)
}

/// Poll the controllers that need it; called from the timer interrupt.
/// One with an interrupt only while something is being enumerated and
/// every SCAN_MS.
pub fn tick() {
    let now = crate::irq::ticks();
    if now % POLL_TICKS != 0 {
        return;
    }
    let Some(mut cs) = CTRLS.try_lock() else { return };
    if cs.is_empty() {
        return;
    }
    let scan = now % (SCAN_MS * crate::irq::HZ / 1000) == 0;
    for c in cs.iter_mut() {
        if c.irq.is_none() || scan || c.busy() {
            c.poll();
        }
    }
    drop(cs);
    hid::tick();
}

impl Ctrl {
    fn portsc(&self, p: usize) -> u32 {
        rd32(self.op, PORTSC + p * 0x10)
    }

    /// Write PORTSC: preserved bits plus `bits` (RW1C change bits, PR...).
    fn port_write(&self, p: usize, bits: u32) {
        let v = (self.portsc(p) & PORT_PRESERVE) | bits;
        wr32(self.op, PORTSC + p * 0x10, v);
    }

    fn ring_doorbell(&self, slot: u8, target: u8) {
        fence(Ordering::SeqCst);
        wr32(self.db, slot as usize * 4, target as u32);
    }

    fn now(&mut self) -> u64 {
        self.clock.now_ms()
    }

    fn dev(&mut self, i: usize) -> &mut Device {
        self.devs[i].as_mut().unwrap()
    }

    /// Poll at boot until the connected devices are configured.
    fn boot_enumerate(&mut self) {
        let start = self.now();
        loop {
            self.poll_once(true);
            let t = self.now() - start;
            let busy = self.devs.iter().flatten().any(|d| {
                let hub_busy = d.step == Step::Running && d.hub.as_ref().is_some_and(|h| !h.hub.settled());
                hub_busy || !matches!(d.step, Step::Running | Step::Unused | Step::Failed)
            });
            // A hung command being recovered from finishes first (its
            // steps are bounded by the watchdog).
            let recovering = self.disabled != 0 || self.aborting != 0;
            if (t >= BOOT_MIN_MS && !busy) || (t >= BOOT_MAX_MS && !recovering) || self.dead || self.restart {
                break;
            }
            core::hint::spin_loop();
        }
    }

    fn poll(&mut self) {
        self.poll_once(false);
    }

    /// Enumeration or a request in progress: time-driven steps need the
    /// tick.
    fn busy(&self) -> bool {
        !self.cmds.is_empty()
            || self.devs.iter().flatten().any(|d| {
                let hub_busy = d.step == Step::Running && d.hub.as_ref().is_some_and(|h| !h.hub.settled());
                hub_busy || d.ctl_busy || !matches!(d.step, Step::Running | Step::Unused | Step::Failed)
            })
    }

    fn poll_once(&mut self, booting: bool) {
        if self.dead {
            return;
        }
        let now = self.now();
        if booting || now >= self.last_scan + SCAN_MS {
            self.last_scan = now;
            let sts = rd32(self.op, USBSTS);
            if sts & (STS_HSE | STS_HCE) != 0 {
                crate::println!("{}: host controller error (USBSTS {sts:#x}), stopped", self.name);
                self.dead = true;
                return;
            }
            self.scan_ports(now);
        }
        self.events();
        if self.port_event {
            self.port_event = false;
            self.scan_ports(now);
        }
        self.timers(now);
        self.hubs(now);
        self.leds();
    }

    /// Notice connects and disconnects on the root ports.
    fn scan_ports(&mut self, now: u64) {
        for p in 0..self.ports {
            let sc = self.portsc(p);
            if sc & PORT_CSC != 0 {
                self.port_write(p, PORT_CSC);
                if let Some(i) = self.root[p] {
                    self.remove(i);
                }
            }
            let connected = sc & PORT_CCS != 0;
            if !connected {
                self.retries[p] = 0;
                if let Some(i) = self.root[p] {
                    self.remove(i);
                }
            }
            if connected && self.root[p].is_none() && !self.skip.contains(&((p + 1) as u8)) {
                let i = self.add(Step::Debounce(now + 100), (p + 1) as u8);
                self.root[p] = Some(i);
            }
        }
    }

    /// A new device entry in `step`; returns its index.
    fn add(&mut self, step: Step, root_port: u8) -> usize {
        let epoch = self.next_epoch;
        self.next_epoch += 1;
        let d = Device::new(epoch, root_port, step);
        match self.devs.iter().position(|d| d.is_none()) {
            Some(i) => {
                self.devs[i] = Some(d);
                i
            }
            None => {
                self.devs.push(Some(d));
                self.devs.len() - 1
            }
        }
    }

    /// A hub reset its port `port` and the device there is ready to be
    /// addressed.
    fn attach_child(&mut self, h: usize, port: u8, speed: u8) {
        let hd = self.dev(h);
        let (root_port, depth, route, hub_speed, hub_slot, hub_tt) = (hd.root_port, hd.depth, hd.route, hd.speed, hd.slot, hd.tt);
        let tt = match speed {
            speed::LOW | speed::FULL if hub_speed == speed::HIGH => (hub_slot, port),
            speed::LOW | speed::FULL => hub_tt,
            _ => (0, 0),
        };
        let now = self.now();
        let i = self.add(Step::Settle(now), root_port);
        let d = self.dev(i);
        d.speed = speed;
        d.depth = depth + 1;
        d.route = route | (port as u32) << (4 * depth);
        d.parent = Some((h, port));
        d.tt = tt;
        if let Some(hub) = self.dev(h).hub.as_mut() {
            hub.children[port as usize] = Some(i);
        }
    }

    fn detach_child(&mut self, h: usize, port: u8) {
        let child = self.dev(h).hub.as_mut().and_then(|hub| hub.children[port as usize].take());
        if let Some(c) = child {
            self.remove(c);
        }
    }

    /// Forget device `i` (and everything behind it) and release its slot.
    fn remove(&mut self, i: usize) {
        let Some(mut d) = self.devs[i].take() else { return };
        if matches!(d.step, Step::Running | Step::Unused) {
            changed();
        }
        match d.parent {
            None => {
                let p = d.root_port as usize - 1;
                if self.root[p] == Some(i) {
                    self.root[p] = None;
                }
            }
            Some((h, port)) => {
                if let Some(hub) = self.devs[h].as_mut().and_then(|hd| hd.hub.as_mut()) {
                    if hub.children[port as usize] == Some(i) {
                        hub.children[port as usize] = None;
                    }
                }
            }
        }
        if let Some(hub) = &d.hub {
            for c in hub.children.iter().flatten() {
                self.remove(*c);
            }
        }
        for h in &d.hids {
            hid::detach(h.handle);
        }
        if let Some(f) = &d.func {
            if f.attached {
                let h = Handle { ctrl: self.index, dev: i, epoch: d.epoch };
                f.drv.event(h.to_u64(), rs2_ddk::USB_EVENT_GONE, &[]);
            }
        }
        if matches!(d.step, Step::Running) {
            crate::println!("{}: port {} device removed", self.name, d.path());
            if d.msc.is_some() {
                STORAGE_EVENTS.post(StorageEvent::Removed(Handle { ctrl: self.index, dev: i, epoch: d.epoch }));
            }
        }
        if d.slot != 0 {
            let trb = self.cmd.push(0, 0, TRB_DISABLE_SLOT << 10 | (d.slot as u32) << 24);
            self.cmds.push((trb, i, 0, Cmd::DisableSlot(d.mem, d.func.as_ref().map_or(0, |f| f.bufs))));
            if let Some(s) = d.func.as_mut().and_then(|f| f.stream.take()) {
                self.old_streams.push((trb, s));
            }
            self.ring_doorbell(0, 0);
        } else {
            if d.mem != 0 {
                free_pages(d.mem);
            }
            if let Some(f) = &d.func {
                free_func(f.bufs);
            }
        }
    }

    fn fail(&mut self, i: usize, why: &str) {
        let name = self.name.clone();
        // A device on a root port that fails before it runs is tried again
        // from a port reset, up to ENUM_RETRIES times while it stays
        // connected (Linux does too; the Surface Dock's USB 2 hub failed
        // its first request with a transaction error).
        let retry = self.devs[i].as_ref().and_then(|d| {
            let p = d.root_port as usize - 1;
            let early = d.parent.is_none() && !matches!(d.step, Step::Running | Step::Unused | Step::Failed);
            (early && self.retries[p] < ENUM_RETRIES && !self.skip.contains(&d.root_port)).then_some((p, d.epoch))
        });
        let dead_link = self.devs[i].as_ref().and_then(|d| {
            let p = d.root_port as usize - 1;
            (d.parent.is_none() && d.step == Step::Reset && self.portsc(p) >> 10 & 0xf >= 4).then_some(p)
        });
        if let Some(d) = self.devs[i].as_mut() {
            let again = retry.map_or(String::new(), |(p, _)| alloc::format!("; trying again ({} of {ENUM_RETRIES})", self.retries[p] + 1));
            // The root port's state: speed, link state, enabled.
            let sc = if d.parent.is_none() { alloc::format!(", PORTSC {:#x}", rd32(self.op, PORTSC + (d.root_port as usize - 1) * 0x10)) } else { String::new() };
            crate::println!("{name}: port {}: {why} (step {:?}{sc}){again}", d.path(), d.step);
            d.step = Step::Failed;
            let h = Handle { ctrl: self.index, dev: i, epoch: d.epoch };
            if let Some(f) = d.func.as_mut().filter(|f| f.attached) {
                f.attached = false;
                f.drv.event(h.to_u64(), rs2_ddk::USB_EVENT_GONE, &[]);
            }
        }
        if let Some((p, epoch)) = retry {
            self.retries[p] += 1;
            self.retry.push((i, epoch));
        } else if let Some(p) = dead_link {
            // A hub that sees no USB 3 above it lets its devices connect by
            // USB 2, which has a port of its own and may well work.
            crate::println!("{name}: port {}: its USB 3 link is switched off; what is there may connect by USB 2", p + 1);
            self.port_write(p, PORT_LWS | PLS_DISABLED << 5);
        }
    }

    /// Deadlines: debounce, reset completion, recovery, timeouts.
    fn timers(&mut self, now: u64) {
        self.command_watchdog(now);
        // Failed devices to try again: forgotten here, found again by the
        // next port scan.
        for (i, epoch) in core::mem::take(&mut self.retry) {
            if self.devs[i].as_ref().is_some_and(|d| d.epoch == epoch && d.step == Step::Failed) {
                self.remove(i);
            }
        }
        for i in 0..self.devs.len() {
            let Some(d) = self.devs[i].as_ref() else { continue };
            let (step, deadline, p) = (d.step, d.deadline, d.root_port as usize - 1);
            let hub_waiting = d.hub.is_some() && d.ctl_busy;
            match step {
                Step::Debounce(t) if now >= t => {
                    // Reset every port, USB 3 ports too (they enable
                    // themselves): a device the firmware configured keeps
                    // its address and configuration until a reset, and the
                    // Surface Dock's USB 3 hub then never completed Address
                    // Device. A USB 3 link that is not usable gets a warm
                    // reset.
                    let sc = self.portsc(p);
                    let pls = sc >> 5 & 0xf;
                    let warm = sc & PORT_PED == 0 && matches!(pls, PLS_INACTIVE | PLS_COMPLIANCE);
                    // ... and one that an ordinary reset did not bring up.
                    let warm = warm || (self.retries[p] > 0 && sc >> 10 & 0xf >= 4);
                    let d = self.dev(i);
                    d.step = Step::Reset;
                    d.deadline = now + 500;
                    if self.retries[p] > 0 {
                        crate::println!("{}: port {}: {} reset, PORTSC {sc:#x}", self.name, p + 1, if warm { "warm" } else { "port" });
                    }
                    // (With the changes so far cleared: the end of an earlier
                    // reset, the firmware's say, is not this one's.)
                    self.port_write(p, PORT_CHANGES & !PORT_CSC | if warm { PORT_WPR } else { PORT_PR });
                }
                Step::Reset => {
                    let sc = self.portsc(p);
                    // (A USB 3 link may take a while longer to come up.)
                    let training = sc & PORT_PED == 0 && sc >> 10 & 0xf >= 4 && now < deadline;
                    if sc & PORT_PRC != 0 && sc & PORT_PR == 0 && !training {
                        self.port_write(p, sc & PORT_CHANGES & !PORT_CSC);
                        if sc & PORT_PED != 0 {
                            self.dev(i).step = Step::Settle(now + 10);
                        } else {
                            self.fail(i, "port not enabled after reset");
                        }
                    } else if now >= deadline {
                        self.fail(i, "port reset timed out");
                    }
                }
                Step::Settle(t) if now >= t && FAIL_ARMED.swap(false, Ordering::Relaxed) => self.fail(i, "failed on purpose (xhcifail)"),
                Step::Settle(t) if now >= t => self.enable_slot(i),
                Step::Addressed(t) if now >= t => self.get_device_desc8(i),
                Step::Addressed(_) => {}
                Step::Running if hub_waiting && now >= deadline => self.fail(i, "hub request timed out"),
                Step::Debounce(_) | Step::Settle(_) | Step::Running | Step::Unused | Step::Failed => {}
                _ => {
                    // A step waiting for its command: the command's own
                    // timeout (the watchdog) applies; it may be queued
                    // behind others.
                    let epoch = d.epoch;
                    let queued = self.cmds.iter().any(|c| c.1 == i && c.2 == epoch && matches!(c.3, Cmd::Step));
                    if queued {
                        self.dev(i).deadline = now + STEP_TIMEOUT_MS;
                    } else if now >= deadline {
                        self.fail(i, "timed out");
                    }
                }
            }
        }
    }

    /// No device is at the default address: nothing between a port reset
    /// and the completion of Address Device behind a hub.
    fn may_reset(&self) -> bool {
        !self.devs.iter().flatten().any(|d| {
            let early = matches!(d.step, Step::Settle(_) | Step::EnableSlot | Step::Address);
            (d.parent.is_some() && early) || d.hub.as_ref().is_some_and(|h| h.hub.resetting())
        })
    }

    /// Advance the port state machines of the running hubs.
    fn hubs(&mut self, now: u64) {
        for i in 0..self.devs.len() {
            loop {
                let may_reset = self.may_reset();
                let Some(d) = self.devs[i].as_mut() else { break };
                if d.step != Step::Running || d.ctl_busy {
                    break;
                }
                let Some(h) = d.hub.as_mut() else { break };
                match h.hub.poll(now, may_reset) {
                    None => break,
                    Some(hub::Action::Control(s)) => {
                        d.ctl_busy = true;
                        self.control(i, s);
                        break;
                    }
                    Some(hub::Action::Attach { port, speed }) => self.attach_child(i, port, speed),
                    Some(hub::Action::Detach(port)) => self.detach_child(i, port),
                }
            }
        }
    }

    /// A command at the head of the ring that the controller has not
    /// completed in CMD_TIMEOUT_MS. First its device's root port is
    /// disabled (a device holding off SET_ADDRESS keeps Address Device
    /// waiting; the Surface Dock's USB 3 hub did) and the port is left
    /// alone from then on. If the command is still there a second later it
    /// is aborted: it completes as aborted and the ring stops, to be
    /// started again (command_done). An abort the controller does not
    /// answer either gives the controller up, or during boot has it reset
    /// and enumerated again without that port (probe).
    fn command_watchdog(&mut self, now: u64) {
        let Some(&(trb, i, _, _)) = self.cmds.first() else {
            self.head = (0, now);
            self.disabled = 0;
            return;
        };
        if self.head.0 != trb {
            self.head = (trb, now);
            self.disabled = 0;
            return;
        }
        let hard = STALLED.load(Ordering::Relaxed) == trb && STALL_HARD.load(Ordering::Relaxed);
        if self.aborting != 0 {
            if now >= self.aborting + CMD_TIMEOUT_MS {
                let running = rd32(self.op, CRCR) & CRCR_CRR != 0;
                if self.booting && !self.skip.is_empty() {
                    crate::println!("{}: the command ring did not stop after the abort (running: {running}); resetting the controller", self.name);
                    self.restart = true;
                } else {
                    crate::println!("{}: the command ring did not stop after the abort (running: {running}), stopped", self.name);
                    self.dead = true;
                }
            }
            return;
        }
        if now < self.head.1 + CMD_TIMEOUT_MS {
            return;
        }
        let dev = self.devs.get(i).and_then(|d| d.as_ref());
        let root = dev.map_or(0, |d| d.root_port);
        if self.disabled == 0 {
            let ty = unsafe { read_volatile((phys::phys_to_virt(trb) as *const u32).add(3)) } >> 10 & 0x3f;
            let who = dev.map_or(String::from("?"), |d| alloc::format!("port {} slot {} (step {:?})", d.path(), d.slot, d.step));
            let sc = if root != 0 { self.portsc(root as usize - 1) } else { 0 };
            let crcr = rd32(self.op, CRCR);
            crate::println!("{}: command type {ty} for {who} not completed in {CMD_TIMEOUT_MS} ms (root PORTSC {sc:#x}, CRCR {crcr:#x})", self.name);
            self.disabled = now;
            if root != 0 {
                // USB 3 ports are disabled through their link state,
                // USB 2 ports by writing PED.
                let p = root as usize - 1;
                let ss = sc >> 10 & 0xf >= 4;
                self.port_write(p, if ss { PORT_LWS | PLS_DISABLED << 5 } else { PORT_PED });
                if !self.skip.contains(&root) {
                    self.skip.push(root);
                }
                crate::println!("{}: root port {root} disabled and left alone (PORTSC now {:#x})", self.name, self.portsc(p));
                return;
            }
        }
        if now < self.disabled + 1000 {
            return;
        }
        let crcr = rd32(self.op, CRCR);
        crate::println!("{}: the command is still not completed (CRCR {crcr:#x}); aborting it", self.name);
        if crcr & CRCR_CRR == 0 && !hard {
            // The ring is not running (it never fetched the command): an
            // abort has no effect and no event comes. Skip the command as
            // a stopped ring would.
            let status = (CC_CMD_RING_STOPPED as u32) << 24;
            self.command_done(Event { param: trb, status, control: EV_COMMAND << 10 });
            return;
        }
        self.aborting = now;
        if !hard {
            // The low half only: its pointer bits are ignored while the
            // ring runs.
            wr32(self.op, CRCR, CRCR_CA);
        }
    }

    fn command(&mut self, i: usize, kind: Cmd, param: u64, control: u32) -> u64 {
        let epoch = self.devs[i].as_ref().map_or(0, |d| d.epoch);
        let trb = self.cmd.push(param, 0, control);
        if control >> 10 & 0x3f == TRB_ADDRESS && STALL_ARMED.swap(false, Ordering::Relaxed) {
            let p = phys::phys_to_virt(trb) as *mut u32;
            unsafe { write_volatile(p.add(3), read_volatile(p.add(3)) ^ TRB_CYCLE) };
            STALLED.store(trb, Ordering::Relaxed);
        }
        self.cmds.push((trb, i, epoch, kind));
        let now = self.now();
        if let Some(d) = self.devs[i].as_mut() {
            if matches!(kind, Cmd::Step) {
                d.deadline = now + STEP_TIMEOUT_MS;
            }
        }
        self.ring_doorbell(0, 0);
        trb
    }

    /// Start a control transfer on EP0 with the data page as buffer;
    /// completion advances the step.
    fn control(&mut self, i: usize, s: Setup) {
        let now = self.now();
        let Some(d) = self.devs[i].as_mut() else { return };
        let len = s.length as usize;
        let data = d.data();
        if s.is_in() {
            unsafe { core::ptr::write_bytes(phys::phys_to_virt(data), 0, len.min(REPORT_BUF)) };
        }
        let (_, status) = push_control(&mut d.ep0, s, data);
        d.status_trb = status;
        d.deadline = now + STEP_TIMEOUT_MS;
        let slot = d.slot;
        self.ring_doorbell(slot, 1);
    }

    /// Consume the event ring.
    fn events(&mut self) {
        let mut any = false;
        loop {
            let p = phys::phys_to_virt(self.ev_base + (self.ev_idx * 16) as u64) as *const u32;
            let control = unsafe { read_volatile(p.add(3)) };
            if (control & TRB_CYCLE != 0) != self.ev_cycle {
                break;
            }
            fence(Ordering::SeqCst);
            let ev = unsafe {
                Event {
                    param: read_volatile(p) as u64 | (read_volatile(p.add(1)) as u64) << 32,
                    status: read_volatile(p.add(2)),
                    control,
                }
            };
            self.ev_idx += 1;
            if self.ev_idx == TRBS {
                self.ev_idx = 0;
                self.ev_cycle = !self.ev_cycle;
            }
            any = true;
            self.event(ev);
        }
        if any || self.irq.is_some() {
            // Update the dequeue pointer, clearing Event Handler Busy
            // (which blocks further interrupts until cleared).
            wr64(self.rt, ERDP, self.ev_base + (self.ev_idx * 16) as u64 | 1 << 3);
        }
    }

    fn event(&mut self, ev: Event) {
        match ev.kind() {
            EV_COMMAND => self.command_done(ev),
            EV_TRANSFER => self.transfer_done(ev),
            // The port registers are scanned (now, with interrupts).
            EV_PORT => self.port_event = true,
            EV_HOST => crate::println!("{}: host controller event {}", self.name, ev.code()),
            _ => {}
        }
    }

    fn command_done(&mut self, ev: Event) {
        if ev.code() == CC_CMD_RING_STOPPED {
            // After an abort: start the ring again on what is left. A ring
            // that stopped on the command it was told to abort did not run
            // it: that command becomes a no-op and fails as aborted, or the
            // ring would start on it again.
            crate::println!("{}: command ring stopped", self.name);
            self.aborting = 0;
            let mut noop = false;
            if let Some(n) = self.cmds.iter().position(|c| c.0 == ev.param) {
                if n == 0 {
                    noop = true;
                    let p = phys::phys_to_virt(ev.param) as *mut u32;
                    unsafe {
                        let mut cycle = read_volatile(p.add(3)) & TRB_CYCLE;
                        if STALLED.swap(0, Ordering::Relaxed) == ev.param {
                            cycle ^= TRB_CYCLE;
                        }
                        write_volatile(p, 0);
                        write_volatile(p.add(1), 0);
                        write_volatile(p.add(2), 0);
                        write_volatile(p.add(3), TRB_NOOP_CMD << 10 | cycle);
                    }
                    fence(Ordering::SeqCst);
                    let status = (CC_CMD_ABORTED as u32) << 24;
                    let ev = Event { param: ev.param, status, control: EV_COMMAND << 10 | ev.control & 0xff00_0000 };
                    self.command_done(ev);
                    // The no-op's own completion finds no command.
                }
            }
            if noop || !self.cmds.is_empty() {
                self.ring_doorbell(0, 0);
            }
            return;
        }
        if ev.code() == CC_CMD_ABORTED {
            crate::println!("{}: command aborted", self.name);
        }
        let Some(n) = self.cmds.iter().position(|c| c.0 == ev.param) else { return };
        let (trb, i, epoch, kind) = self.cmds.remove(n);
        match kind {
            Cmd::DisableSlot(mem, bufs) => {
                if ev.slot() != 0 {
                    unsafe { write_volatile((phys::phys_to_virt(self.dcbaa) as *mut u64).add(ev.slot() as usize), 0) };
                }
                if mem != 0 {
                    free_pages(mem);
                }
                if bufs != 0 {
                    free_func(bufs);
                }
                if let Some(n) = self.old_streams.iter().position(|s| s.0 == trb) {
                    free_stream(self.old_streams.swap_remove(n).1);
                }
                return;
            }
            Cmd::Sync => {
                self.sync_cmds.push((trb, ev.code()));
                return;
            }
            _ => {}
        }
        if !self.devs[i].as_ref().is_some_and(|d| d.epoch == epoch) {
            return; // the device is gone
        }
        match kind {
            Cmd::Step => self.step_command_done(i, ev),
            Cmd::EpReset(dci) => {
                let d = self.dev(i);
                let slot = d.slot;
                let Some(deq) = d.ring(dci).map(|r| r.enqueue_ptr()) else { return };
                let ctl = TRB_SET_DEQ << 10 | (slot as u32) << 24 | (dci as u32) << 16;
                self.command(i, Cmd::EpDequeue(dci), deq, ctl);
            }
            Cmd::EpDequeue(dci) => self.restart_endpoint(i, dci),
            Cmd::DisableSlot(..) | Cmd::Sync => {}
        }
    }

    fn step_command_done(&mut self, i: usize, ev: Event) {
        let step = self.dev(i).step;
        if ev.code() != CC_SUCCESS {
            let why = alloc::format!("command failed, completion code {}", ev.code());
            self.fail(i, &why);
            return;
        }
        match step {
            Step::EnableSlot => self.address_device(i, ev.slot()),
            Step::Address => {
                let now = self.now();
                self.dev(i).step = Step::Addressed(now + 10);
            }
            Step::Evaluate => self.get_device_desc(i),
            Step::Configure => self.start_running(i),
            Step::Deconfigure => self.deconfigured(i),
            Step::Ep0Reset => {
                let d = self.dev(i);
                let ctl = TRB_SET_DEQ << 10 | (d.slot as u32) << 24 | 1 << 16;
                let deq = d.ep0.enqueue_ptr();
                d.step = Step::Ep0Dequeue;
                self.command(i, Cmd::Step, deq, ctl);
            }
            Step::Ep0Dequeue => {
                let d = self.dev(i);
                d.step = d.resume;
                if d.step == Step::Running {
                    // A stalled LED report (the keyboard has no LEDs) or
                    // hub request.
                    d.ctl_busy = false;
                    if let Some(h) = d.hub.as_mut() {
                        h.hub.failed();
                    }
                } else {
                    // A stalled optional request: carry on.
                    self.control_done(i);
                }
            }
            _ => {}
        }
    }

    fn transfer_done(&mut self, ev: Event) {
        let slot = ev.slot();
        let Some(i) = self.devs.iter().position(|d| d.as_ref().is_some_and(|d| d.slot == slot && slot != 0)) else {
            return;
        };
        let dci = ev.endpoint();
        if self.sync_event(i, dci, &ev) {
            return;
        }
        let code = ev.code();
        if dci == 1 {
            let d = self.dev(i);
            if code == CC_SUCCESS && ev.param == d.status_trb {
                self.control_done(i);
            } else if !matches!(code, CC_SUCCESS | CC_SHORT | CC_STOPPED | CC_STOPPED_LENGTH) {
                self.control_error(i, code);
            }
            return;
        }
        let ok = code == CC_SUCCESS || code == CC_SHORT;
        let d = self.dev(i);
        if d.func.as_ref().is_some_and(|f| f.is_ep(dci)) {
            self.func_event(i, dci, &ev);
            return;
        }
        if d.hub.as_ref().is_some_and(|h| h.ep.dci() == dci) {
            if ok {
                self.hub_changed(i, &ev);
            } else {
                let h = d.hub.as_mut().unwrap();
                h.errors += 1;
                let errors = h.errors;
                self.endpoint_error(i, dci, errors);
            }
            return;
        }
        let Some(n) = d.hids.iter().position(|h| h.dci == dci) else { return };
        if ok {
            let data = d.data();
            let h = &mut d.hids[n];
            h.errors = 0;
            let got = (h.len as usize).saturating_sub((ev.status & 0xff_ffff) as usize);
            let off = REPORT_BUF + n * REPORT_MAX;
            let mut report = [0u8; REPORT_MAX];
            let src = unsafe { core::slice::from_raw_parts(phys::phys_to_virt(data).add(off), got) };
            report[..got].copy_from_slice(src);
            let (handle, kind) = (h.handle, h.kind);
            if d.reports < TRACE_REPORTS {
                d.reports += 1;
                crate::trace!("usb: slot {slot} {kind:?} report {:02x?}", &report[..got]);
            }
            self.queue_interrupt(i, dci);
            hid::report(handle, &report[..got]);
        } else {
            let h = &mut d.hids[n];
            h.errors += 1;
            let errors = h.errors;
            self.endpoint_error(i, dci, errors);
        }
    }

    /// An interrupt endpoint failed: give up after too many errors, else
    /// reset it (it halted) and skip the failed TD.
    fn endpoint_error(&mut self, i: usize, dci: u8, errors: u32) {
        if errors > MAX_EP_ERRORS {
            self.fail(i, "too many interrupt endpoint errors");
            return;
        }
        let slot = self.dev(i).slot;
        let ctl = TRB_RESET_EP << 10 | (slot as u32) << 24 | (dci as u32) << 16;
        self.command(i, Cmd::EpReset(dci), 0, ctl);
    }

    /// The hub's status-change endpoint reported a bitmap.
    fn hub_changed(&mut self, i: usize, ev: &Event) {
        let d = self.dev(i);
        let data = d.data();
        let Some(h) = d.hub.as_mut() else { return };
        h.errors = 0;
        let len = h.ep.max_packet.clamp(1, 8) as usize;
        let got = len.saturating_sub((ev.status & 0xff_ffff) as usize);
        let bitmap = unsafe { core::slice::from_raw_parts(phys::phys_to_virt(data).add(HUB_BUF), got) };
        h.hub.changed(bitmap);
        let dci = h.ep.dci();
        self.queue_interrupt(i, dci);
    }

    /// EP0 failed. Optional requests may stall; anything else fails the
    /// device.
    fn control_error(&mut self, i: usize, code: u8) {
        let d = self.dev(i);
        let tolerable = matches!(
            d.step,
            Step::SetProtocol(_)
                | Step::ReportDesc(_)
                | Step::SetIdle(_)
                | Step::HubDepth
                | Step::Running
        );
        if code == CC_STALL && tolerable {
            d.resume = d.step;
            d.step = Step::Ep0Reset;
            let ctl = TRB_RESET_EP << 10 | (d.slot as u32) << 24 | 1 << 16;
            self.command(i, Cmd::Step, 0, ctl);
            return;
        }
        let why = alloc::format!("control transfer failed, completion code {code}");
        self.fail(i, &why);
    }

    // Enumeration steps.

    fn enable_slot(&mut self, i: usize) {
        let d = self.dev(i);
        if d.parent.is_none() {
            let p = d.root_port as usize - 1;
            let sc = self.portsc(p);
            self.dev(i).speed = ((sc >> 10) & 0xf) as u8;
        }
        let d = self.dev(i);
        d.mps0 = match d.speed {
            speed::HIGH => 64,
            s if s >= speed::SUPER => 512,
            _ => 8,
        };
        d.step = Step::EnableSlot;
        self.command(i, Cmd::Step, 0, TRB_ENABLE_SLOT << 10);
    }

    fn ctx(&self, base: u64, index: usize) -> *mut u32 {
        unsafe { phys::phys_to_virt(base).add(index * self.csz) as *mut u32 }
    }

    /// Fill the EP0 context of the input context.
    fn ep0_context(&self, d: &Device) {
        let ep = self.ctx(d.in_ctx(), 2);
        let ring = d.ep0.base | d.ep0.cycle as u64;
        unsafe {
            write_volatile(ep, 0);
            write_volatile(ep.add(1), 3 << 1 | EP_CONTROL << 3 | (d.mps0 as u32) << 16);
            write_volatile(ep.add(2), ring as u32);
            write_volatile(ep.add(3), (ring >> 32) as u32);
            write_volatile(ep.add(4), 8);
        }
    }

    /// Slot context of the input context with `entries` endpoint
    /// contexts: speed, route, root port, TT and, for a configured hub,
    /// its ports and TT think time.
    fn slot_context(&self, d: &Device, entries: u32) {
        let s = self.ctx(d.in_ctx(), 1);
        let (is_hub, ports, ttt) = match &d.hub {
            Some(h) if h.hub.desc.ports > 0 => {
                let ttt = if d.speed == speed::HIGH { h.hub.desc.tt_think() as u32 } else { 0 };
                (1u32, h.hub.desc.ports as u32, ttt)
            }
            _ => (0, 0, 0),
        };
        unsafe {
            write_volatile(s, d.route & 0xf_ffff | (d.speed as u32) << 20 | is_hub << 26 | entries << 27);
            write_volatile(s.add(1), (d.root_port as u32) << 16 | ports << 24);
            write_volatile(s.add(2), d.tt.0 as u32 | (d.tt.1 as u32) << 8 | ttt << 16);
            write_volatile(s.add(3), 0);
        }
    }

    fn clear_input(&self, d: &Device) {
        unsafe { core::ptr::write_bytes(phys::phys_to_virt(d.in_ctx()), 0, PAGE) };
    }

    fn address_device(&mut self, i: usize, slot: u8) {
        let Some(mem) = alloc_pages(DEV_PAGES, self.limit) else {
            self.fail(i, "out of memory");
            return;
        };
        {
            let d = self.dev(i);
            d.slot = slot;
            d.mem = mem;
            d.ep0 = Ring::new(d.page(3));
        }
        let d = self.devs[i].as_ref().unwrap();
        unsafe { write_volatile((phys::phys_to_virt(self.dcbaa) as *mut u64).add(slot as usize), d.out_ctx()) };
        self.clear_input(d);
        let icc = self.ctx(d.in_ctx(), 0);
        unsafe { write_volatile(icc.add(1), 0b11) };
        self.slot_context(d, 1);
        self.ep0_context(d);
        let ctl = TRB_ADDRESS << 10 | (slot as u32) << 24;
        let in_ctx = d.in_ctx();
        self.dev(i).step = Step::Address;
        self.command(i, Cmd::Step, in_ctx, ctl);
    }

    fn get_device_desc8(&mut self, i: usize) {
        self.dev(i).step = Step::DevDesc8;
        self.control(i, Setup::get_descriptor(usb::DESC_DEVICE, 0, 8));
    }

    fn get_device_desc(&mut self, i: usize) {
        self.dev(i).step = Step::DevDesc;
        self.control(i, Setup::get_descriptor(usb::DESC_DEVICE, 0, 18));
    }

    /// The current control transfer completed: next step.
    fn control_done(&mut self, i: usize) {
        let now = self.now();
        let d = self.dev(i);
        match d.step {
            Step::DevDesc8 => {
                let m = d.data_slice(8)[7];
                let mps = if d.speed >= speed::SUPER { 1u16 << m.min(15) } else { m as u16 };
                if mps != d.mps0 && mps >= 8 {
                    // Tell the controller the real EP0 packet size.
                    d.mps0 = mps;
                    let d = self.devs[i].as_ref().unwrap();
                    self.clear_input(d);
                    unsafe { write_volatile(self.ctx(d.in_ctx(), 0).add(1), 0b10) };
                    self.ep0_context(d);
                    let ctl = TRB_EVALUATE << 10 | (d.slot as u32) << 24;
                    let in_ctx = d.in_ctx();
                    self.dev(i).step = Step::Evaluate;
                    self.command(i, Cmd::Step, in_ctx, ctl);
                } else {
                    self.get_device_desc(i);
                }
            }
            Step::DevDesc => {
                let Some(desc) = usb::parse_device(d.data_slice(18)) else {
                    self.fail(i, "bad device descriptor");
                    return;
                };
                d.desc = desc;
                d.step = Step::ConfigHead;
                self.control(i, Setup::get_descriptor(usb::DESC_CONFIG, 0, 9));
            }
            Step::ConfigHead => {
                let h = d.data_slice(9);
                let total = u16::from_le_bytes([h[2], h[3]]).clamp(9, REPORT_BUF as u16);
                d.config_len = total;
                d.step = Step::Config;
                let index = d.config_index;
                self.control(i, Setup::get_config(index, total));
            }
            Step::Config => {
                let raw = d.data_slice(d.config_len as usize).to_vec();
                let (value, ifaces) = usb::parse_interfaces(&raw);
                d.config = value;
                d.iface_class = if d.desc.class != 0 { d.desc.class } else { ifaces.iter().find(|f| f.alt == 0).map_or(0, |f| f.class) };
                let choice = self.choose_driver(i, &ifaces, &raw);
                if choice == Choice::Later {
                    // `func_answered` goes on from here.
                    self.dev(i).step = Step::Unused;
                    return;
                }
                if choice == Choice::Nobody {
                    let d = self.dev(i);
                    if d.config_index + 1 < d.desc.configs {
                        // Another configuration may have a driver.
                        d.config_index += 1;
                        d.step = Step::ConfigHead;
                        let index = d.config_index;
                        self.control(i, Setup::get_config(index, 9));
                        return;
                    }
                    let name = self.name.clone();
                    let d = self.dev(i);
                    if !d.reprobing {
                        crate::println!(
                            "{name}: port {}: device {:04x}:{:04x} class {:#x} (no driver)",
                            d.path(),
                            d.desc.vendor,
                            d.desc.product,
                            d.desc.class
                        );
                    }
                    d.reprobing = false;
                    d.step = Step::Unused;
                    changed();
                    return;
                }
                self.dev(i).step = Step::SetConfig;
                self.control(i, Setup::set_configuration(value));
            }
            Step::SetConfig => {
                if let Some(h) = &d.hub {
                    let usb3 = h.hub.usb3;
                    d.step = Step::HubDesc;
                    self.control(i, Setup::hub_descriptor(usb3));
                } else if d.hids.is_empty() {
                    self.configure_endpoints(i);
                } else {
                    self.hid_setup(i, 0);
                }
            }
            Step::ReportDesc(n) => {
                let path = d.path();
                let name = self.name.clone();
                let d = self.dev(i);
                let h = &d.hids[n as usize];
                let len = h.iface.report_len as usize;
                let iface = h.iface.iface;
                let mut found = super::hidreport::parse(d.data_slice(len));
                // A boot keyboard on another interface already types.
                if d.hids.iter().any(|h| h.boot && h.kind == hid::Kind::Keyboard) {
                    found.keyboard = None;
                }
                if found.mouse.is_some() || found.keyboard.is_some() {
                    let what = match (&found.mouse, &found.keyboard) {
                        (Some(m), Some(k)) => alloc::format!(
                            "keyboard (report ID {:?}) and {} mouse (report ID {:?})",
                            k.id,
                            if m.x.relative { "relative" } else { "absolute" },
                            m.id
                        ),
                        (Some(m), None) => alloc::format!("{} mouse (report ID {:?})", if m.x.relative { "relative" } else { "absolute" }, m.id),
                        (None, Some(k)) => alloc::format!("keyboard (report ID {:?})", k.id),
                        (None, None) => unreachable!(),
                    };
                    crate::println!("{name}: port {path}: interface {iface}: {what} in its reports");
                    let h = &mut d.hids[n as usize];
                    h.kind = if found.mouse.is_none() { hid::Kind::Keyboard } else { hid::Kind::Mouse };
                    h.layout = Some(found);
                    d.step = Step::SetIdle(n);
                    self.control(i, Setup::set_idle(iface));
                } else {
                    crate::println!("{name}: port {path}: interface {iface}: HID, no mouse or keyboard in its {len}-byte report descriptor");
                    d.hids.remove(n as usize);
                    if (n as usize) < d.hids.len() {
                        self.hid_setup(i, n);
                    } else {
                        self.configure_endpoints(i);
                    }
                }
            }
            Step::SetProtocol(n) => {
                d.step = Step::SetIdle(n);
                let iface = d.hids[n as usize].iface.iface;
                self.control(i, Setup::set_idle(iface));
            }
            Step::SetIdle(n) => {
                if (n as usize) + 1 < d.hids.len() {
                    self.hid_setup(i, n + 1);
                } else {
                    self.configure_endpoints(i);
                }
            }
            Step::HubDesc => {
                let Some(desc) = hub::parse_desc(d.data_slice(32)) else {
                    self.fail(i, "bad hub descriptor");
                    return;
                };
                let depth = d.depth;
                let h = d.hub.as_mut().unwrap();
                h.hub.desc = desc;
                if h.hub.usb3 {
                    d.step = Step::HubDepth;
                    self.control(i, Setup::set_hub_depth(depth));
                } else {
                    self.configure_endpoints(i);
                }
            }
            Step::HubDepth => self.configure_endpoints(i),
            Step::Running => {
                d.ctl_busy = false;
                if d.hub.is_some() {
                    let mut buf = [0u8; 32];
                    buf.copy_from_slice(d.data_slice(32));
                    d.hub.as_mut().unwrap().hub.done(&buf, now);
                } else if d.func.is_none() {
                    crate::trace!("usb: slot {} LEDs set to {:#x}", d.slot, d.leds);
                }
            }
            _ => {}
        }
    }

    /// Pick the driver for a configuration: hub, mass storage (Bulk-Only),
    /// a module's USB driver, or HID boot devices.
    fn choose_driver(&mut self, i: usize, ifaces: &[usb::Interface], raw: &[u8]) -> Choice {
        let name = self.name.clone();
        let d = self.dev(i);
        let alt0 = || ifaces.iter().filter(|f| f.alt == 0);
        if let Some(f) = alt0().find(|f| f.class == usb::CLASS_HUB) {
            let Some(ep) = usb::Endpoint::find(&f.endpoints, usb::EP_INTERRUPT, true) else { return Choice::Nobody };
            if d.depth >= MAX_DEPTH {
                crate::println!("{name}: port {}: hub nested too deeply", d.path());
                return Choice::Nobody;
            }
            let ring = Ring::new(d.page(4));
            let hub = Hub::new(d.speed >= speed::SUPER);
            d.hub = Some(HubDev { hub, ep, ring, children: [None; hub::MAX_PORTS as usize + 1], errors: 0 });
            return Choice::Taken;
        }
        let msc = alt0().find(|f| f.class == usb::CLASS_STORAGE && f.protocol == usb::MSC_BOT);
        if let Some(f) = msc {
            let ep_in = usb::Endpoint::find(&f.endpoints, usb::EP_BULK, true);
            let ep_out = usb::Endpoint::find(&f.endpoints, usb::EP_BULK, false);
            if let (Some(ep_in), Some(ep_out)) = (ep_in, ep_out) {
                if f.subclass != usb::MSC_SCSI {
                    crate::println!("{name}: port {}: mass storage subclass {:#x}, trying SCSI", d.path(), f.subclass);
                }
                let (ring_in, ring_out) = (Ring::new(d.page(4)), Ring::new(d.page(5)));
                d.msc = Some(Msc { iface: f.number, ep_in, ep_out, ring_in, ring_out });
                return Choice::Taken;
            }
        }
        let choice = self.choose_module(i, ifaces, raw);
        if choice != Choice::Nobody {
            return choice;
        }
        let d = self.dev(i);
        let usable = usb::hid_interfaces(ifaces).into_iter().filter(|f| {
            // Boot keyboards and mice as before; anything else only with
            // a report descriptor to look for a mouse in.
            let boot = f.subclass == 1 && matches!(f.protocol, 1 | 2);
            boot || f.report_len > 0
        });
        for (n, f) in usable.take(MAX_HID).enumerate() {
            let boot = f.subclass == 1 && matches!(f.protocol, 1 | 2);
            let kind = if boot { hid::Kind::from_protocol(f.protocol).unwrap() } else { hid::Kind::Mouse };
            let ring = Ring::new(d.page(4 + n));
            let dci = (f.endpoint & 0xf) * 2 + 1;
            let len = f.max_packet.clamp(1, REPORT_MAX as u16);
            d.hids.push(Hid { iface: f, kind, layout: None, boot, dci, ring, len, handle: 0, errors: 0 });
        }
        if d.hids.is_empty() { Choice::Nobody } else { Choice::Taken }
    }

    /// Offer the configuration to the modules' USB drivers.
    fn choose_module(&mut self, i: usize, ifaces: &[usb::Interface], raw: &[u8]) -> Choice {
        let name = self.name.clone();
        let (limit, index) = (self.limit, self.index);
        let d = self.dev(i);
        let info = rs2_ddk::UsbDeviceInfo {
            vendor: d.desc.vendor,
            product: d.desc.product,
            usb: d.desc.usb,
            class: d.desc.class,
            subclass: d.desc.subclass,
            protocol: d.desc.protocol,
            speed: d.speed,
            config_index: d.config_index,
            configs: d.desc.configs,
        };
        let answered = |id| d.answers.iter().find(|a| (a.0, a.1) == (id, info.config_index)).map(|a| a.2);
        let (drv, claim) = match crate::ddk::usb::probe(&info, raw, answered) {
            Offer::Nobody => return Choice::Nobody,
            Offer::Claimed(drv, claim) => (drv, claim),
            Offer::Ask(drv) => {
                let h = Handle { ctrl: index, dev: i, epoch: d.epoch };
                crate::ddk::usb::JOBS.post(Job::Ask(h, drv, info, raw.to_vec()));
                return Choice::Later;
            }
        };
        let find = |addr: u8, kind: u8, is_in: bool| -> Result<Option<usb::Endpoint>, ()> {
            if addr == 0 {
                return Ok(None);
            }
            let e = ifaces.iter().flat_map(|f| f.endpoints.iter()).find(|e| e.address == addr).copied().ok_or(())?;
            if e.kind() == kind && e.is_in() == is_in { Ok(Some(e)) } else { Err(()) }
        };
        let (Ok(ep_in), Ok(ep_out), Ok(ep_int)) =
            (find(claim.bulk_in, usb::EP_BULK, true), find(claim.bulk_out, usb::EP_BULK, false), find(claim.interrupt_in, usb::EP_INTERRUPT, true))
        else {
            crate::println!("{name}: port {}: {} claimed endpoints the configuration does not have", d.path(), drv.name);
            return Choice::Nobody;
        };
        let Some(bufs) = alloc_pages(FUNC_BUF_PAGES, limit) else {
            crate::println!("{name}: port {}: out of memory for {}", self.dev(i).path(), drv.name);
            return Choice::Nobody;
        };
        let d = self.dev(i);
        let idle = RxBuf { state: RxState::Idle, trbs: [0; FUNC_RX_MAX_PAGES], len: 0 };
        d.func = Some(FuncDev {
            drv,
            info,
            config: raw.to_vec(),
            ep_in,
            ep_out,
            ep_int,
            ring_in: Ring::new(d.page(4)),
            ring_out: Ring::new(d.page(5)),
            ring_int: Ring::new(d.page(6)),
            bufs,
            rx_pages: 1,
            rx: [idle; FUNC_RX_BUFS],
            ready: [0; FUNC_RX_BUFS],
            ready_head: 0,
            ready_len: 0,
            tx: [0; FUNC_TX_BUFS],
            tx_next: 0,
            errors: 0,
            started: false,
            attached: false,
            configured: false,
            stream: None,
            stream_iface: 0,
        });
        Choice::Taken
    }

    /// xHCI endpoint interval (2^n * 125 us) for an interrupt endpoint.
    fn interval(speed: u8, b_interval: u8) -> u32 {
        if speed == usb::speed::FULL || speed == usb::speed::LOW {
            // bInterval in frames (ms): log2(ms * 8).
            let us125 = (b_interval.max(1) as u32) * 8;
            (31 - us125.leading_zeros()).clamp(3, 10)
        } else {
            (b_interval.clamp(1, 16) - 1) as u32
        }
    }

    /// Fill endpoint context `dci` of the input context.
    fn ep_context(&self, d: &Device, ep: &usb::Endpoint, kind: u32, ring: u64) {
        let ctx = self.ctx(d.in_ctx(), 1 + ep.dci() as usize);
        let mps = ep.max_packet as u32;
        let burst = ep.max_burst as u32;
        let (interval, esit, avg) = if kind == EP_INTERRUPT_IN {
            (Self::interval(d.speed, ep.interval), mps * (burst + 1), mps)
        } else {
            (0, 0, 3072)
        };
        let ring = ring | 1;
        unsafe {
            write_volatile(ctx, interval << 16 | (esit >> 16) << 24);
            write_volatile(ctx.add(1), 3 << 1 | kind << 3 | burst << 8 | mps << 16);
            write_volatile(ctx.add(2), ring as u32);
            write_volatile(ctx.add(3), (ring >> 32) as u32);
            write_volatile(ctx.add(4), (esit & 0xffff) << 16 | avg);
        }
    }

    /// Start setting up HID interface `n`: boot protocol, or read its
    /// report descriptor.
    fn hid_setup(&mut self, i: usize, n: u8) {
        let d = self.dev(i);
        let h = &d.hids[n as usize];
        let iface = h.iface.iface;
        if h.boot {
            d.step = Step::SetProtocol(n);
            self.control(i, Setup::set_protocol(iface, 0));
        } else {
            let len = h.iface.report_len.min(REPORT_BUF as u16);
            d.step = Step::ReportDesc(n);
            self.control(i, Setup::hid_report_descriptor(iface, len));
        }
    }

    fn configure_endpoints(&mut self, i: usize) {
        let d = self.devs[i].as_ref().unwrap();
        self.clear_input(d);
        let mut eps: Vec<(usb::Endpoint, u32, u64)> = Vec::new();
        for h in &d.hids {
            let ep = usb::Endpoint { address: h.iface.endpoint, attributes: 3, max_packet: h.iface.max_packet, interval: h.iface.interval, max_burst: 0 };
            eps.push((ep, EP_INTERRUPT_IN, h.ring.base));
        }
        if let Some(h) = &d.hub {
            eps.push((h.ep, EP_INTERRUPT_IN, h.ring.base));
        }
        if let Some(m) = &d.msc {
            eps.push((m.ep_in, EP_BULK_IN, m.ring_in.base));
            eps.push((m.ep_out, EP_BULK_OUT, m.ring_out.base));
        }
        if let Some(f) = &d.func {
            if let Some(e) = f.ep_in {
                eps.push((e, EP_BULK_IN, f.ring_in.base));
            }
            if let Some(e) = f.ep_out {
                eps.push((e, EP_BULK_OUT, f.ring_out.base));
            }
            if let Some(e) = f.ep_int {
                eps.push((e, EP_INTERRUPT_IN, f.ring_int.base));
            }
        }
        if d.func.is_some() {
            if eps.is_empty() {
                // (Nothing to tell the controller: not every one takes a
                // configuration without endpoints.)
                self.dev(i).step = Step::Configure;
                self.start_running(i);
                return;
            }
            self.dev(i).func.as_mut().unwrap().configured = true;
        }
        let d = self.devs[i].as_ref().unwrap();
        let mut add = 1u32;
        let mut max_dci = 1;
        for (ep, kind, ring) in &eps {
            add |= 1 << ep.dci();
            max_dci = max_dci.max(ep.dci() as u32);
            self.ep_context(d, ep, *kind, *ring);
        }
        unsafe { write_volatile(self.ctx(d.in_ctx(), 0).add(1), add) };
        self.slot_context(d, max_dci);
        let ctl = TRB_CONFIGURE << 10 | (d.slot as u32) << 24;
        let in_ctx = d.in_ctx();
        self.dev(i).step = Step::Configure;
        self.command(i, Cmd::Step, in_ctx, ctl);
    }

    fn start_running(&mut self, i: usize) {
        let name = self.name.clone();
        let (booting, index) = (self.booting, self.index);
        changed();
        let d = self.dev(i);
        d.step = Step::Running;
        let (path, vendor, product, slot) = (d.path(), d.desc.vendor, d.desc.product, d.slot);
        if let Some(h) = d.hub.as_mut() {
            h.hub.start();
            let (ports, usb3, dci) = (h.hub.desc.ports, h.hub.usb3, h.ep.dci());
            let tt = if d.speed == speed::HIGH { ", TT" } else { "" };
            let kind = if usb3 { "USB 3 hub" } else { "USB 2 hub" };
            crate::println!("{name}: port {path}: {kind} {vendor:04x}:{product:04x}, {ports} ports{tt} (slot {slot})");
            self.queue_interrupt(i, dci);
            return;
        }
        if d.msc.is_some() {
            crate::println!("{name}: port {path}: USB mass storage {vendor:04x}:{product:04x} (slot {slot})");
            if booting {
                self.new_storage.push(i);
            } else {
                // Set up and mounted by the hot-plug kernel thread.
                let h = Handle { ctrl: index, dev: i, epoch: d.epoch };
                STORAGE_EVENTS.post(StorageEvent::Added(h));
            }
            return;
        }
        if let Some(f) = &d.func {
            crate::println!("{name}: port {path}: {vendor:04x}:{product:04x} for {} (slot {slot})", f.drv.name);
            crate::ddk::usb::JOBS.post(Job::Attach(Handle { ctrl: index, dev: i, epoch: d.epoch }));
            return;
        }
        // Force the first LED update.
        d.leds = 0xff;
        for h in d.hids.iter_mut() {
            h.handle = match h.layout {
                Some(l) => hid::attach_report(l),
                None => hid::attach(h.kind),
            };
            crate::println!(
                "{name}: port {path}: USB {:?} {vendor:04x}:{product:04x} (slot {slot}, endpoint {:#x})",
                h.kind,
                h.iface.endpoint
            );
        }
        let dcis: Vec<u8> = d.hids.iter().map(|h| h.dci).collect();
        for dci in dcis {
            self.queue_interrupt(i, dci);
        }
    }

    /// Queue the next interrupt-IN transfer of endpoint `dci` (a HID
    /// interface or a hub's status-change endpoint).
    fn queue_interrupt(&mut self, i: usize, dci: u8) {
        let Some(d) = self.devs[i].as_mut() else { return };
        let (data, slot) = (d.data(), d.slot);
        if let Some(n) = d.hids.iter().position(|h| h.dci == dci) {
            let h = &mut d.hids[n];
            let buf = data + (REPORT_BUF + n * REPORT_MAX) as u64;
            h.ring.push(buf, h.len as u32, TRB_NORMAL << 10 | TRB_IOC | TRB_ISP);
        } else if let Some(h) = d.hub.as_mut().filter(|h| h.ep.dci() == dci) {
            let len = h.ep.max_packet.clamp(1, 8) as u32;
            h.ring.push(data + HUB_BUF as u64, len, TRB_NORMAL << 10 | TRB_IOC | TRB_ISP);
        } else if let Some(f) = d.func.as_mut().filter(|f| f.ep_int.is_some_and(|e| e.dci() == dci)) {
            let e = f.ep_int.unwrap();
            let len = (e.max_packet as usize).clamp(8, FUNC_INT_MAX) as u32;
            f.ring_int.push(data + FUNC_INT_BUF as u64, len, TRB_NORMAL << 10 | TRB_IOC | TRB_ISP);
        } else {
            return;
        }
        self.ring_doorbell(slot, dci);
    }

    /// Keep keyboard LEDs in step with the console lock state.
    fn leds(&mut self) {
        let want = hid::leds();
        for i in 0..self.devs.len() {
            let Some(d) = self.devs[i].as_mut() else { continue };
            if d.step != Step::Running || d.ctl_busy || d.leds == want {
                continue;
            }
            let Some(h) = d.hids.iter().find(|h| h.boot && h.kind == hid::Kind::Keyboard) else { continue };
            let iface = h.iface.iface;
            d.leds = want;
            d.ctl_busy = true;
            unsafe { write_volatile(phys::phys_to_virt(d.data()), want) };
            self.control(i, Setup::set_leds(iface));
        }
    }

    // Module-driven functions.

    /// Queue every idle receive buffer on the bulk-IN endpoint.
    fn func_queue_rx(&mut self, i: usize) {
        let Some(d) = self.devs[i].as_mut() else { return };
        let slot = d.slot;
        let Some(f) = d.func.as_mut().filter(|f| f.started) else { return };
        let Some(ep) = f.ep_in else { return };
        let (dci, mps, pages) = (ep.dci(), ep.max_packet as usize, f.rx_pages);
        let mut any = false;
        for b in 0..FUNC_RX_BUFS {
            if f.rx[b].state != RxState::Idle {
                continue;
            }
            let base = f.rx_buf(b);
            for k in 0..pages {
                let last = k + 1 == pages;
                let flags = TRB_NORMAL << 10 | TRB_ISP | if last { TRB_IOC } else { TRB_CH };
                let status = PAGE as u32 | td_size((pages - 1 - k) * PAGE, mps) << 17;
                f.rx[b].trbs[k] = f.ring_in.push(base + (k * PAGE) as u64, status, flags);
            }
            f.rx[b].state = RxState::Queued;
            any = true;
        }
        if any {
            self.ring_doorbell(slot, dci);
        }
    }

    /// A transfer of a module-driven function completed.
    fn func_event(&mut self, i: usize, dci: u8, ev: &Event) {
        let code = ev.code();
        let ok = code == CC_SUCCESS || code == CC_SHORT;
        let residue = (ev.status & 0xff_ffff) as usize;
        let index = self.index;
        let d = self.dev(i);
        let (data, h) = (d.data(), Handle { ctrl: index, dev: i, epoch: d.epoch });
        let f = d.func.as_mut().unwrap();
        if f.stream.as_ref().is_some_and(|s| s.dci == dci) {
            self.stream_event(i, ev);
            return;
        }
        let failed = if f.ep_in.is_some_and(|e| e.dci() == dci) {
            let pages = f.rx_pages;
            let found = (0..FUNC_RX_BUFS)
                .filter(|&b| f.rx[b].state == RxState::Queued)
                .find_map(|b| f.rx[b].trbs[..pages].iter().position(|&t| t == ev.param).map(|k| (b, k)));
            let Some((b, k)) = found else { return };
            if ok {
                f.errors = 0;
                f.rx[b].state = RxState::Ready;
                f.rx[b].len = k * PAGE + PAGE.saturating_sub(residue.min(PAGE));
                let tail = (f.ready_head + f.ready_len) % FUNC_RX_BUFS;
                f.ready[tail] = b as u8;
                f.ready_len += 1;
                if f.attached {
                    f.drv.event(h.to_u64(), rs2_ddk::USB_EVENT_RECEIVED, &[]);
                }
                false
            } else {
                f.rx[b].state = RxState::Idle;
                true
            }
        } else if f.ep_out.is_some_and(|e| e.dci() == dci) {
            let Some(k) = f.tx.iter().position(|&t| t == ev.param) else { return };
            f.tx[k] = 0;
            if ok {
                f.errors = 0;
            }
            !ok
        } else {
            if ok {
                f.errors = 0;
                let len = f.ep_int.map_or(8, |e| (e.max_packet as usize).clamp(8, FUNC_INT_MAX));
                let got = len.saturating_sub(residue);
                let b = unsafe { core::slice::from_raw_parts(phys::phys_to_virt(data).add(FUNC_INT_BUF), got) };
                let mut copy = [0u8; FUNC_INT_MAX];
                copy[..got].copy_from_slice(b);
                if f.attached {
                    f.drv.event(h.to_u64(), rs2_ddk::USB_EVENT_INTERRUPT, &copy[..got]);
                }
                self.queue_interrupt(i, dci);
                return;
            }
            true
        };
        if failed {
            let f = self.dev(i).func.as_mut().unwrap();
            f.errors += 1;
            let errors = f.errors;
            crate::trace!("usb: slot {} endpoint {dci} completion code {code}", self.dev(i).slot);
            // A stall also halted the device's side.
            let d = self.dev(i);
            if code == CC_STALL && !d.ctl_busy {
                let f = d.func.as_ref().unwrap();
                let ep = [f.ep_in, f.ep_out, f.ep_int].into_iter().flatten().find(|e| e.dci() == dci);
                if let Some(ep) = ep {
                    d.ctl_busy = true;
                    self.control(i, Setup::clear_halt(ep.address));
                }
            }
            self.endpoint_error(i, dci, errors);
        }
    }

    /// The module driving device `i` is gone: drop its endpoints (a
    /// Configure Endpoint command with Deconfigure set); then the device
    /// waits for another driver.
    fn deconfigure(&mut self, i: usize) {
        let d = self.dev(i);
        if let Some(f) = d.func.as_mut() {
            f.attached = false;
            f.started = false;
        }
        if d.step != Step::Running {
            return;
        }
        let ctl = TRB_CONFIGURE << 10 | 1 << 9 | (d.slot as u32) << 24;
        d.step = Step::Deconfigure;
        if d.func.as_ref().is_some_and(|f| !f.configured) {
            self.deconfigured(i);
            return;
        }
        self.command(i, Cmd::Step, 0, ctl);
    }

    /// The endpoints of a module's device are gone: it waits for another
    /// driver.
    fn deconfigured(&mut self, i: usize) {
        let d = self.dev(i);
        let mut again = false;
        if let Some(mut f) = d.func.take() {
            free_func(f.bufs);
            if let Some(s) = f.stream.take() {
                free_stream(s);
            }
            // Another driver may have registered meanwhile (the same
            // one, in a new process).
            again = !crate::ddk::usb::registered(f.drv.gate.id);
        }
        d.step = Step::Unused;
        changed();
        if again {
            self.reread(i);
        }
    }

    // Streams.

    /// Queue every free transfer of a stream.
    fn stream_queue(&mut self, i: usize) {
        let v1 = self.v1;
        let Some(d) = self.devs[i].as_mut() else { return };
        let (slot, fast) = (d.slot, d.speed >= speed::SUPER);
        let Some(s) = d.func.as_mut().and_then(|f| f.stream.as_mut()).filter(|s| s.running) else { return };
        let count = s.tds.len() as u64;
        let mut any = false;
        while s.queued < s.read + count {
            let t = (s.queued % count) as usize;
            s.tds[t] = StreamTd { trb: s.ring.idx, len: 0, error: false };
            for k in 0..s.td_pages {
                let last = k + 1 == s.td_pages;
                let len = s.trb_len(k);
                let mut flags = TRB_ISP | if last { TRB_IOC } else { TRB_CH };
                if s.isoch && s.queued % STREAM_BATCH != STREAM_BATCH - 1 {
                    flags |= TRB_BEI;
                }
                if s.isoch && k == 0 {
                    // Transfer Burst Count, and the packets of the last one.
                    let packets = s.size.div_ceil(s.mps).max(1);
                    let (bursts, rest) = match (v1, fast) {
                        (false, _) => (0, 0),
                        (true, false) => (0, packets - 1),
                        (true, true) => (packets.div_ceil(s.burst) - 1, (packets - 1) % s.burst),
                    };
                    flags |= TRB_ISOCH << 10 | TRB_SIA | (bursts as u32 & 3) << 7 | (rest as u32 & 0xf) << 16;
                } else {
                    flags |= TRB_NORMAL << 10;
                }
                let left = s.size - k * PAGE - len;
                let at = s.page(t, k);
                s.ring.push(at, len as u32 | td_size(left, s.mps) << 17, flags);
            }
            s.queued += 1;
            any = true;
        }
        let dci = s.dci;
        if any {
            self.ring_doorbell(slot, dci);
        }
    }

    /// Something happened on a stream's endpoint.
    fn stream_event(&mut self, i: usize, ev: &Event) {
        let code = ev.code();
        let index = self.index;
        let d = self.dev(i);
        let h = Handle { ctrl: index, dev: i, epoch: d.epoch };
        let f = d.func.as_mut().unwrap();
        let s = f.stream.as_mut().unwrap();
        // The endpoint stopped, or found nothing queued (the doorbell of
        // the next transfer starts it again), or an interval was missed
        // (the transfers skipped are seen when a later one completes).
        if matches!(code, CC_RING_UNDERRUN | CC_RING_OVERRUN | CC_MISSED_SERVICE | CC_STOPPED | CC_STOPPED_LENGTH | CC_STOPPED_SHORT) {
            return;
        }
        let ok = code == CC_SUCCESS || code == CC_SHORT;
        let count = s.tds.len() as u64;
        let at = ev.param.wrapping_sub(s.ring.base) / 16;
        let place = |n: u64| (at as usize + TRBS - 1 - s.tds[(n % count) as usize].trb) % (TRBS - 1);
        // (A second event of a transfer, for its last TRB after a short
        // packet, finds it done.)
        let found = if at < TRBS as u64 - 1 { (s.done..s.queued).find(|&n| place(n) < s.td_pages) } else { None };
        let Some(n) = found else { return };
        let k = place(n);
        for m in s.done..n {
            s.tds[(m % count) as usize].error = true;
        }
        let residue = (ev.status & 0xff_ffff) as usize;
        let len = k * PAGE + s.trb_len(k).saturating_sub(residue);
        let t = &mut s.tds[(n % count) as usize];
        t.error = !ok;
        t.len = if ok { len } else { 0 };
        let empty = s.read == s.done;
        s.done = n + 1;
        let dci = s.dci;
        let halted = !ok && !s.isoch;
        if halted {
            // What is queued behind it goes, and is queued again.
            s.running = false;
            s.errors += 1;
            for m in s.done..s.queued {
                s.tds[(m % count) as usize].error = true;
            }
            s.done = s.queued;
        } else if ok {
            s.errors = 0;
        }
        let (errors, address) = (s.errors, s.address);
        if empty && f.attached {
            f.drv.event(h.to_u64(), rs2_ddk::USB_EVENT_STREAM, &[]);
        }
        if halted {
            crate::trace!("usb: slot {} endpoint {dci} (stream) completion code {code}", d.slot);
            if code == CC_STALL && !d.ctl_busy && d.sync.is_none() {
                d.ctl_busy = true;
                self.control(i, Setup::clear_halt(address));
            }
            self.endpoint_error(i, dci, errors);
        }
    }

    /// The input context for a stream's endpoint to be added (`Some`, with
    /// its context's words) or dropped; the Configure Endpoint command.
    fn stream_context(&self, d: &Device, dci: u8, add: Option<[u32; 2]>, ring: u64, esit: u32) -> (u64, u32) {
        self.clear_input(d);
        let f = d.func.as_ref();
        let others = f.iter().flat_map(|f| [f.ep_in, f.ep_out, f.ep_int]).flatten().map(|e| e.dci()).max().unwrap_or(1);
        let icc = self.ctx(d.in_ctx(), 0);
        let entries = if add.is_some() { others.max(dci) } else { others };
        unsafe {
            write_volatile(icc.add(add.is_some() as usize), 1 << dci);
            write_volatile(icc.add(1), read_volatile(icc.add(1)) | 1);
            if let Some([w0, w1]) = add {
                let ctx = self.ctx(d.in_ctx(), 1 + dci as usize);
                write_volatile(ctx, w0);
                write_volatile(ctx.add(1), w1);
                write_volatile(ctx.add(2), ring as u32 | 1);
                write_volatile(ctx.add(3), (ring >> 32) as u32);
                write_volatile(ctx.add(4), (esit & 0xffff) << 16 | if esit != 0 { esit.min(0xffff) } else { 3072 });
            }
        }
        self.slot_context(d, entries as u32);
        (d.in_ctx(), TRB_CONFIGURE << 10 | (d.slot as u32) << 24)
    }

    /// Read the configurations of a device without a driver again.
    fn reread(&mut self, i: usize) {
        let Some(d) = self.devs[i].as_mut().filter(|d| d.step == Step::Unused && d.slot != 0) else { return };
        d.reprobing = true;
        d.config_index = 0;
        d.step = Step::ConfigHead;
        self.control(i, Setup::get_config(0, 9));
    }

    /// Endpoint `dci` was reset after an error and its queue dropped:
    /// queue its transfers again.
    fn restart_endpoint(&mut self, i: usize, dci: u8) {
        let Some(f) = self.devs[i].as_mut().and_then(|d| d.func.as_mut()) else {
            self.queue_interrupt(i, dci);
            return;
        };
        if f.ep_in.is_some_and(|e| e.dci() == dci) {
            for b in f.rx.iter_mut().filter(|b| b.state == RxState::Queued) {
                b.state = RxState::Idle;
            }
            self.func_queue_rx(i);
        } else if f.ep_out.is_some_and(|e| e.dci() == dci) {
            f.tx = [0; FUNC_TX_BUFS];
        } else if let Some(s) = f.stream.as_mut().filter(|s| s.dci == dci) {
            s.running = true;
            self.stream_queue(i);
        } else {
            self.queue_interrupt(i, dci);
        }
    }

    // Thread-context transfers.

    /// A transfer event for a thread-context transfer (or a stray one for
    /// a bulk endpoint): record it. Returns whether it was one.
    fn sync_event(&mut self, i: usize, dci: u8, ev: &Event) -> bool {
        let d = self.dev(i);
        let bulk = d.is_bulk(dci);
        let Some(s) = d.sync.as_mut().filter(|s| s.dci == dci) else { return bulk };
        let Some(k) = s.trbs.iter().position(|t| t.0 == ev.param) else { return bulk };
        if s.done.is_some() {
            return true;
        }
        let code = ev.code();
        let before: usize = s.trbs[..k].iter().map(|t| t.1 as usize).sum();
        let total: usize = s.trbs.iter().map(|t| t.1 as usize).sum();
        let last = k + 1 == s.trbs.len();
        match code {
            CC_SUCCESS | CC_SHORT => {
                if code == CC_SHORT {
                    let residue = (ev.status & 0xff_ffff).min(s.trbs[k].1);
                    s.short = Some(before + (s.trbs[k].1 - residue) as usize);
                }
                // A short packet ends a bulk TD; a control transfer still
                // completes its status stage.
                if last || (code == CC_SHORT && dci != 1) {
                    s.done = Some((CC_SUCCESS, s.short.unwrap_or(total)));
                }
            }
            _ => s.done = Some((code, before)),
        }
        true
    }

    fn alive(&self, h: Handle) -> bool {
        self.devs.get(h.dev).and_then(|d| d.as_ref()).is_some_and(|d| d.epoch == h.epoch && d.step == Step::Running)
    }
}

/// A configured device, as thread-context callers name it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct Handle {
    ctrl: usize,
    dev: usize,
    epoch: u32,
}

impl Handle {
    /// As modules see it (`crate::ddk::usb`): controller, device and
    /// epoch in one word.
    pub fn to_u64(self) -> u64 {
        (self.ctrl as u64 & 0xff) << 56 | (self.dev as u64 & 0xff_ffff) << 32 | self.epoch as u64
    }

    pub fn from_u64(v: u64) -> Handle {
        Handle { ctrl: (v >> 56) as usize, dev: (v >> 32 & 0xff_ffff) as usize, epoch: v as u32 }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum XferError {
    /// The endpoint stalled (and is halted).
    Stall,
    /// The device was removed.
    Gone,
    Timeout,
    /// The bus has no bandwidth left for an endpoint.
    Bandwidth,
    /// Another completion code.
    Failed(u8),
}

/// Bumped whenever a device is configured, found to have no driver or
/// removed: the resource manager rebuilds its tree when it changes.
static GENERATION: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

fn changed() {
    GENERATION.fetch_add(1, Ordering::Relaxed);
}

pub fn generation() -> u32 {
    GENERATION.load(Ordering::Relaxed)
}

/// What a USB device is driven as.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UsbKind {
    Hub { ports: u8, usb3: bool },
    Storage,
    /// Driven by a module's USB driver (its file); the device's or first
    /// interface's class.
    Module { driver: String, class: u8 },
    /// HID boot interfaces (keyboard, mouse or both).
    Hid(Vec<hid::Kind>),
    /// No driver; the device's (or first interface's) class.
    Other { class: u8 },
}

/// A device as the resource manager shows it.
#[derive(Clone, Debug)]
pub struct UsbInfo {
    /// The controller's PCI function.
    pub bdf: (u8, u8, u8),
    pub handle: Handle,
    /// The hub it is on (None: a root port).
    pub parent: Option<Handle>,
    /// "1" for root port 1, "1.3" behind a hub.
    pub path: String,
    pub vendor: u16,
    pub product: u16,
    /// bcdUSB.
    pub usb: u16,
    pub speed: u8,
    pub kind: UsbKind,
}

/// The devices of every controller that were configured (or read and
/// found to have no driver), parents before their children.
pub fn devices() -> Vec<UsbInfo> {
    let cs = CTRLS.lock();
    let mut out = Vec::new();
    for c in cs.iter() {
        let handle = |i: usize| c.devs.get(i).and_then(|d| d.as_ref()).map(|d| Handle { ctrl: c.index, dev: i, epoch: d.epoch });
        // Parents first: by depth.
        let mut list: Vec<(u8, usize)> = c
            .devs
            .iter()
            .enumerate()
            .filter_map(|(i, d)| d.as_ref().filter(|d| matches!(d.step, Step::Running | Step::Unused)).map(|d| (d.depth, i)))
            .collect();
        list.sort();
        for (_, i) in list {
            let d = c.devs[i].as_ref().unwrap();
            let kind = if let Some(h) = &d.hub {
                UsbKind::Hub { ports: h.hub.desc.ports, usb3: h.hub.usb3 }
            } else if d.msc.is_some() {
                UsbKind::Storage
            } else if let Some(f) = &d.func {
                UsbKind::Module { driver: f.drv.name.clone(), class: d.iface_class }
            } else if !d.hids.is_empty() {
                let mut k: Vec<hid::Kind> = d.hids.iter().map(|h| h.kind).collect();
                k.dedup();
                UsbKind::Hid(k)
            } else {
                UsbKind::Other { class: d.iface_class }
            };
            out.push(UsbInfo {
                bdf: c.bdf,
                handle: handle(i).unwrap(),
                parent: d.parent.and_then(|(h, _)| handle(h)),
                path: d.path(),
                vendor: d.desc.vendor,
                product: d.desc.product,
                usb: d.desc.usb,
                speed: d.speed,
                kind,
            });
        }
    }
    out
}

/// What the mass storage driver needs about a Bulk-Only interface.
pub struct StorageDev {
    pub handle: Handle,
    pub iface: u8,
    pub ep_in: usb::Endpoint,
    pub ep_out: usb::Endpoint,
    pub vendor: u16,
    pub product: u16,
    /// "xhci 00:03.0 port 1.2", for messages.
    pub name: String,
}

/// Mass storage devices that came or went after boot.
pub enum StorageEvent {
    Added(Handle),
    Removed(Handle),
}

pub static STORAGE_EVENTS: crate::task::kthread::Inbox<StorageEvent> = crate::task::kthread::Inbox::new();

/// The Bulk-Only interface of a hot-plugged device, if it is still there.
pub fn hotplug_storage(h: Handle) -> Option<StorageDev> {
    let s = storage_info(h.ctrl, h.dev)?;
    (s.handle == h).then_some(s)
}

fn storage_info(ctrl: usize, dev: usize) -> Option<StorageDev> {
    let cs = CTRLS.lock();
    let c = cs.get(ctrl)?;
    let d = c.devs.get(dev)?.as_ref()?;
    let m = d.msc.as_ref()?;
    Some(StorageDev {
        handle: Handle { ctrl, dev, epoch: d.epoch },
        iface: m.iface,
        ep_in: m.ep_in,
        ep_out: m.ep_out,
        vendor: d.desc.vendor,
        product: d.desc.product,
        name: alloc::format!("{} port {}", c.name, d.path()),
    })
}

/// Run `f` on the controller and the live device of `h`.
fn with_dev<T>(h: Handle, f: impl FnOnce(&mut Ctrl) -> T) -> Result<T, XferError> {
    let mut cs = CTRLS.lock();
    let c = cs.get_mut(h.ctrl).ok_or(XferError::Gone)?;
    if !c.alive(h) {
        return Err(XferError::Gone);
    }
    Ok(f(c))
}

/// Poll the controller until `check` returns something, sleeping until
/// the next interrupt between polls (yielding the CPU without one).
fn wait<T>(h: Handle, timeout_ms: u64, mut check: impl FnMut(&mut Ctrl) -> Option<T>) -> Result<T, XferError> {
    let mut deadline = None;
    loop {
        let (irq, seen, left) = {
            let mut cs = CTRLS.lock();
            let c = cs.get_mut(h.ctrl).ok_or(XferError::Gone)?;
            // Interrupts after this point are seen by the wait below.
            let seen = c.irq.map_or(0, |e| e.signals());
            c.poll_once(false);
            if !c.alive(h) {
                return Err(XferError::Gone);
            }
            if let Some(v) = check(c) {
                return Ok(v);
            }
            let now = c.now();
            let end = *deadline.get_or_insert(now + timeout_ms);
            if now >= end {
                return Err(XferError::Timeout);
            }
            (c.irq, seen, end - now)
        };
        match irq {
            // Re-poll at least every 20 ms (a lost interrupt).
            Some(e) => {
                e.wait_signal(seen, left.min(20));
            }
            None => crate::task::sched::yield_now(),
        }
    }
}

/// Wait about `ms` milliseconds (also during boot, with the timer off).
pub fn delay(h: Handle, ms: u64) {
    let _ = wait(h, ms, |_| None::<()>);
}

/// Push a control transfer (setup, optional data, status) for buffer
/// `data`; returns the TRB addresses and lengths and the status TRB.
fn push_control(ring: &mut Ring, s: Setup, data: u64) -> (Vec<(u64, u32)>, u64) {
    let len = s.length as u32;
    let trt = if len == 0 { 0 } else if s.is_in() { 3 } else { 2 };
    let mut trbs = Vec::new();
    trbs.push((ring.push(u64::from_le_bytes(s.bytes()), 8, TRB_SETUP << 10 | TRB_IDT | trt << 16), 0));
    if len > 0 {
        let dir = if s.is_in() { TRB_DIR_IN } else { 0 };
        trbs.push((ring.push(data, len, TRB_DATA << 10 | TRB_ISP | dir), len));
    }
    let status_in = if len > 0 && s.is_in() { 0 } else { TRB_DIR_IN };
    let status = ring.push(0, 0, TRB_STATUS << 10 | TRB_IOC | status_in);
    trbs.push((status, 0));
    (trbs, status)
}

/// Wait for the transfer on `dci` and turn its completion into a result.
fn finish(h: Handle, dci: u8, timeout_ms: u64) -> Result<usize, XferError> {
    let r = wait(h, timeout_ms, |c| c.devs[h.dev].as_ref()?.sync.as_ref()?.done);
    let _ = with_dev(h, |c| c.dev(h.dev).sync = None);
    match r {
        Ok((CC_SUCCESS, n)) => Ok(n),
        Ok((CC_STALL, _)) => Err(XferError::Stall),
        Ok((code, _)) => Err(XferError::Failed(code)),
        Err(XferError::Timeout) => {
            let _ = stop_endpoint(h, dci);
            Err(XferError::Timeout)
        }
        Err(e) => Err(e),
    }
}

/// A control transfer on EP0 from thread context, with `data` (physical,
/// `s.length` bytes) as buffer. Returns the bytes transferred.
pub fn control(h: Handle, s: Setup, data: u64, timeout_ms: u64) -> Result<usize, XferError> {
    with_dev(h, |c| {
        let d = c.dev(h.dev);
        let (trbs, _) = push_control(&mut d.ep0, s, data);
        d.sync = Some(SyncXfer { dci: 1, trbs, short: None, done: None });
        let slot = d.slot;
        c.ring_doorbell(slot, 1);
    })?;
    finish(h, 1, timeout_ms)
}

/// Packets still to come after this TRB, for the TD Size field.
fn td_size(remaining: usize, mps: usize) -> u32 {
    (remaining.div_ceil(mps.max(1)) as u32).min(31)
}

/// A bulk transfer of `len` bytes from or to the physically contiguous
/// buffer `buf` on endpoint `ep`. Returns the bytes transferred.
pub fn bulk(h: Handle, ep: &usb::Endpoint, buf: u64, len: usize, timeout_ms: u64) -> Result<usize, XferError> {
    let dci = ep.dci();
    let mps = ep.max_packet as usize;
    with_dev(h, |c| {
        let d = c.dev(h.dev);
        let slot = d.slot;
        let Some(ring) = d.ring(dci) else { return Err(XferError::Failed(0)) };
        // One TRB per page: no TRB crosses a 64 KB boundary.
        let mut trbs = Vec::new();
        let mut off = 0;
        loop {
            let addr = buf + off as u64;
            let n = (len - off).min(PAGE - (addr as usize & (PAGE - 1)));
            let last = off + n >= len;
            let flags = if last { TRB_IOC } else { TRB_CH };
            let status = n as u32 | td_size(len - off - n, mps) << 17;
            trbs.push((ring.push(addr, status, TRB_NORMAL << 10 | TRB_ISP | flags), n as u32));
            off += n;
            if last {
                break;
            }
        }
        d.sync = Some(SyncXfer { dci, trbs, short: None, done: None });
        c.ring_doorbell(slot, dci);
        Ok(())
    })??;
    finish(h, dci, timeout_ms)
}

/// Issue a command from thread context; returns its completion code.
fn command_sync(h: Handle, param: u64, control: u32) -> Result<u8, XferError> {
    let trb = with_dev(h, |c| c.command(h.dev, Cmd::Sync, param, control))?;
    let found = |c: &mut Ctrl| {
        let n = c.sync_cmds.iter().position(|x| x.0 == trb)?;
        Some(c.sync_cmds.remove(n).1)
    };
    let r = wait(h, STEP_TIMEOUT_MS, found);
    if r.is_err() {
        // Do not let a late completion pile up.
        let _ = with_dev(h, |c| c.sync_cmds.clear());
    }
    r
}

/// Point endpoint `dci` (stopped or halted) past everything queued.
fn set_dequeue(h: Handle, dci: u8) -> Result<(), XferError> {
    let (slot, deq) = with_dev(h, |c| {
        let d = c.dev(h.dev);
        (d.slot, d.ring(dci).map_or(0, |r| r.enqueue_ptr()))
    })?;
    let ctl = TRB_SET_DEQ << 10 | (slot as u32) << 24 | (dci as u32) << 16;
    match command_sync(h, deq, ctl)? {
        CC_SUCCESS => Ok(()),
        code => Err(XferError::Failed(code)),
    }
}

/// Recover endpoint `dci` after a stall or error on the controller side
/// (Reset Endpoint resets its data toggle), dropping what was queued.
/// The device's own halt is cleared with CLEAR_FEATURE by the caller.
pub fn clear_halt(h: Handle, dci: u8) -> Result<(), XferError> {
    let slot = with_dev(h, |c| c.dev(h.dev).slot)?;
    // Fails with a context state error if the endpoint is not halted.
    let _ = command_sync(h, 0, TRB_RESET_EP << 10 | (slot as u32) << 24 | (dci as u32) << 16)?;
    set_dequeue(h, dci)
}

/// Abort what is queued on endpoint `dci` (after a timeout).
fn stop_endpoint(h: Handle, dci: u8) -> Result<(), XferError> {
    let slot = with_dev(h, |c| c.dev(h.dev).slot)?;
    let _ = command_sync(h, 0, TRB_STOP_EP << 10 | (slot as u32) << 24 | (dci as u32) << 16)?;
    set_dequeue(h, dci)
}

fn free_func(bufs: u64) {
    for i in 0..FUNC_BUF_PAGES {
        phys::free(bufs + (i * PAGE) as u64);
    }
}

fn free_stream(s: Stream) {
    for p in s.pages {
        phys::free(p);
    }
}

fn free_pages(mem: u64) {
    for i in 0..DEV_PAGES {
        phys::free(mem + (i * PAGE) as u64);
    }
}

// Module-driven functions (thread context, for `crate::ddk::usb`).

/// What `attach` gets: the driver, the device and its configuration.
pub fn func_attach_info(h: Handle) -> Option<(crate::ddk::usb::Driver, rs2_ddk::UsbDeviceInfo, Vec<u8>)> {
    with_dev(h, |c| {
        let f = c.dev(h.dev).func.as_ref()?;
        Some((f.drv.clone(), f.info, f.config.clone()))
    })
    .ok()
    .flatten()
}

/// The gate of the module that drives the device.
pub fn func_owner(h: Handle) -> Option<u32> {
    with_dev(h, |c| c.dev(h.dev).func.as_ref().map(|f| f.drv.gate.id)).ok().flatten()
}

/// The driver process with gate `id` has said what it claims of
/// configuration `index`: the device goes on where it stopped to ask.
pub fn func_answered(h: Handle, id: u32, index: u8, claim: Option<rs2_ddk::UsbClaim>) {
    const KEPT: usize = 16;
    let mut cs = CTRLS.lock();
    let Some(c) = cs.get_mut(h.ctrl) else { return };
    // (Not `with_dev`: that is for devices that run.)
    let Some(d) = c.devs.get_mut(h.dev).and_then(|d| d.as_mut()).filter(|d| d.epoch == h.epoch) else { return };
    d.answers.retain(|a| (a.0, a.1) != (id, index));
    if d.answers.len() >= KEPT {
        d.answers.remove(0);
    }
    d.answers.push((id, index, claim));
    if d.step == Step::Unused && d.slot != 0 {
        d.config_index = index;
        d.step = Step::ConfigHead;
        c.control(h.dev, Setup::get_config(index, 9));
    }
}

/// The driver's `attach` returned `ok`. If the device went meanwhile, a
/// driver that took it is told now; one that declined it leaves it
/// without a driver.
pub fn func_attached(h: Handle, ok: bool, drv: &crate::ddk::usb::Driver) {
    let mut cs = CTRLS.lock();
    let alive = cs.get_mut(h.ctrl).is_some_and(|c| c.alive(h));
    if !alive {
        drop(cs);
        if ok {
            drv.event(h.to_u64(), rs2_ddk::USB_EVENT_GONE, &[]);
        }
        return;
    }
    let c = &mut cs[h.ctrl];
    let name = c.name.clone();
    let d = c.dev(h.dev);
    let path = d.path();
    // (Its driver's process may have ended, and another one have it now.)
    let Some(f) = d.func.as_mut().filter(|f| f.drv.gate.id == drv.gate.id) else { return };
    if ok {
        f.attached = true;
    } else {
        crate::println!("{name}: port {path}: {} gave the device up", f.drv.name);
        c.deconfigure(h.dev);
    }
}

/// Start the claimed endpoints: receive transfers of up to `rx_size`
/// bytes, the interrupt-IN endpoint.
pub fn func_start(h: Handle, rx_size: usize) -> bool {
    with_dev(h, |c| {
        let d = c.dev(h.dev);
        let Some(f) = d.func.as_mut() else { return false };
        if f.started {
            return true;
        }
        f.rx_pages = rx_size.div_ceil(PAGE).clamp(1, FUNC_RX_MAX_PAGES);
        f.started = true;
        let int = f.ep_int.map(|e| e.dci());
        c.func_queue_rx(h.dev);
        if let Some(dci) = int {
            c.queue_interrupt(h.dev, dci);
        }
        true
    })
    .unwrap_or(false)
}

/// A control transfer for a module (through a bounce page below the
/// controller's address limit); `buf` has room for wLength bytes. A stall is
/// recovered from on our side.
pub fn func_control(h: Handle, setup: [u8; 8], buf: &mut [u8], timeout_ms: u64) -> Result<usize, XferError> {
    let s = Setup {
        request_type: setup[0],
        request: setup[1],
        value: u16::from_le_bytes([setup[2], setup[3]]),
        index: u16::from_le_bytes([setup[4], setup[5]]),
        length: u16::from_le_bytes([setup[6], setup[7]]),
    };
    let len = s.length as usize;
    if len > buf.len() {
        return Err(XferError::Failed(0));
    }
    let limit = with_dev(h, |c| c.limit)?;
    // (Twice the length to be sure of a piece in one 64 KB block, which a
    // TRB's buffer may not leave; one page always is.)
    let need = len.div_ceil(PAGE).max(1);
    let pages = if need == 1 { 1 } else { 2 * need };
    let mem = alloc_pages(pages, limit).ok_or(XferError::Failed(0))?;
    let page = if mem >> 16 == (mem + (need * PAGE) as u64 - 1) >> 16 { mem } else { (mem | 0xffff) + 1 };
    let p = phys::phys_to_virt(page);
    unsafe {
        core::ptr::write_bytes(p, 0, need * PAGE);
        if !s.is_in() {
            core::ptr::copy_nonoverlapping(buf.as_ptr(), p, len);
        }
    }
    let r = control(h, s, page, timeout_ms);
    if let Ok(n) = r
        && s.is_in()
    {
        unsafe { core::ptr::copy_nonoverlapping(p, buf.as_mut_ptr(), n.min(len)) };
    }
    for k in 0..pages {
        phys::free(mem + (k * PAGE) as u64);
    }
    if r == Err(XferError::Stall) {
        let _ = clear_halt(h, 1);
    }
    r.map(|n| n.min(len))
}

/// Queue one bulk-OUT transfer. False if no transmit buffer is free or
/// the device is gone.
pub fn func_send(h: Handle, data: &[u8]) -> bool {
    with_dev(h, |c| {
        let d = c.dev(h.dev);
        let slot = d.slot;
        let Some(f) = d.func.as_mut().filter(|f| f.started) else { return false };
        let Some(ep) = f.ep_out else { return false };
        let k = f.tx_next;
        if f.tx[k] != 0 || data.is_empty() || data.len() > PAGE {
            return false;
        }
        let buf = f.tx_buf(k);
        unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), phys::phys_to_virt(buf), data.len()) };
        f.tx[k] = f.ring_out.push(buf, data.len() as u32, TRB_NORMAL << 10 | TRB_IOC);
        f.tx_next = (k + 1) % FUNC_TX_BUFS;
        c.ring_doorbell(slot, ep.dci());
        true
    })
    .unwrap_or(false)
}

/// [`func_recv`] into new memory, at most `cap` bytes.
pub fn func_recv_vec(h: Handle, cap: usize) -> Option<Vec<u8>> {
    // (Most often there is none: nothing is allocated for that.)
    let len = with_dev(h, |c| {
        let f = c.dev(h.dev).func.as_ref().filter(|f| f.ready_len != 0)?;
        Some(f.rx[f.ready[f.ready_head] as usize].len.min(cap))
    })
    .ok()
    .flatten()?;
    let mut v = alloc::vec![0u8; len];
    let n = func_recv(h, &mut v)?;
    v.truncate(n);
    Some(v)
}

/// The oldest received transfer, copied into `buf` (cut to its length);
/// its buffer is queued again. None when none waits.
pub fn func_recv(h: Handle, buf: &mut [u8]) -> Option<usize> {
    with_dev(h, |c| {
        let f = c.dev(h.dev).func.as_mut()?;
        if f.ready_len == 0 {
            return None;
        }
        let b = f.ready[f.ready_head] as usize;
        f.ready_head = (f.ready_head + 1) % FUNC_RX_BUFS;
        f.ready_len -= 1;
        let len = f.rx[b].len.min(f.rx_pages * PAGE);
        let n = len.min(buf.len());
        unsafe { core::ptr::copy_nonoverlapping(phys::phys_to_virt(f.rx_buf(b)), buf.as_mut_ptr(), n) };
        f.rx[b].state = RxState::Idle;
        c.func_queue_rx(h.dev);
        Some(n)
    })
    .ok()
    .flatten()
}

/// Standard request SET_INTERFACE.
const SET_INTERFACE: u8 = 11;

fn select(h: Handle, interface: u8, alternate: u8) -> Result<usize, XferError> {
    let s = Setup { request_type: 0x01, request: SET_INTERFACE, value: alternate as u16, index: interface as u16, length: 0 };
    func_control(h, s.bytes(), &mut [], STEP_TIMEOUT_MS)
}

/// Start a stream on a module's device (DDK 2.7): reserve its endpoint's
/// bandwidth, select the alternate setting, queue transfers.
pub fn stream_start(h: Handle, x: &rs2_ddk::UsbStream) -> Result<(), XferError> {
    let bad = XferError::Failed(0);
    let (kind, dci) = (x.attributes & 3, (x.endpoint & 0xf) * 2 + 1);
    let isoch = kind == 1;
    if x.endpoint & 0x80 == 0 || dci < 3 || !(isoch || kind == usb::EP_BULK) {
        return Err(bad);
    }
    let mps = (x.max_packet & 0x7ff) as usize;
    let (speed, limit) = with_dev(h, |c| {
        let limit = c.limit;
        let d = c.dev(h.dev);
        let free = d.func.as_ref().is_some_and(|f| !f.is_ep(dci) && f.stream.is_none());
        free.then_some((d.speed, limit))
    })?
    .ok_or(bad)?;
    if mps == 0 || mps > 1024 {
        return Err(bad);
    }
    // Packets per burst and bursts per interval; an interval's bytes.
    let (burst, mult) = match speed {
        speed::SUPER.. => (x.burst.min(15) as usize + 1, if isoch { (x.companion & 3) as usize + 1 } else { 1 }),
        speed::HIGH if isoch => ((x.max_packet >> 11 & 3).min(2) as usize + 1, 1),
        _ => (1, 1),
    };
    let mut size = mps * burst * mult;
    if !isoch {
        size = (x.transfer as usize).div_ceil(PAGE).clamp(1, STREAM_TD_PAGES) * PAGE;
    } else if speed >= speed::SUPER && x.bytes_per_interval != 0 {
        size = size.min(x.bytes_per_interval as usize);
    }
    let td_pages = size.div_ceil(PAGE);
    let count = (STREAM_PAGES / td_pages).min((TRBS - 2) / td_pages);
    let interval = match speed {
        _ if !isoch => 0,
        speed::SUPER.. | speed::HIGH => (x.interval.clamp(1, 16) - 1) as u32,
        // Full speed: 2^(n-1) frames.
        _ => (x.interval.clamp(1, 16) + 2).min(18) as u32,
    };
    let (kind, tries) = if isoch { (EP_ISOCH_IN, 0) } else { (EP_BULK_IN, 3) };
    let esit = if isoch { size as u32 } else { 0 };
    let words = [
        interval << 16 | (mult as u32 - 1) << 8 | (esit >> 16) << 24,
        tries << 1 | kind << 3 | (burst as u32 - 1) << 8 | (mps as u32) << 16,
    ];
    let mut pages = Vec::new();
    while pages.len() < count * td_pages {
        let Some(p) = alloc_pages(1, limit) else {
            pages.into_iter().for_each(phys::free);
            return Err(bad);
        };
        pages.push(p);
    }
    let mut new = Some(Stream {
        dci,
        address: x.endpoint,
        alternate: x.alternate,
        isoch,
        mps,
        burst,
        ring: Ring { base: 0, idx: 0, cycle: true },
        pages,
        td_pages,
        size,
        tds: alloc::vec![StreamTd::default(); count],
        read: 0,
        done: 0,
        queued: 0,
        running: false,
        errors: 0,
    });
    let added = with_dev(h, |c| {
        let d = c.dev(h.dev);
        let ring = Ring::new(d.page(STREAM_RING_PAGE));
        let base = ring.base;
        // (Its driver may have gone meanwhile.)
        let f = d.func.as_mut().filter(|f| f.stream.is_none())?;
        let mut s = new.take()?;
        s.ring = ring;
        f.stream = Some(s);
        f.stream_iface = x.interface;
        f.configured = true;
        let d = c.devs[h.dev].as_ref().unwrap();
        Some(c.stream_context(d, dci, Some(words), base, esit))
    });
    let cmd = match added {
        Ok(Some(cmd)) => cmd,
        other => {
            if let Some(s) = new {
                free_stream(s);
            }
            return Err(other.err().unwrap_or(bad));
        }
    };
    match command_sync(h, cmd.0, cmd.1)? {
        CC_SUCCESS => {}
        code => {
            // The endpoint was not added.
            if let Ok(Some(s)) = with_dev(h, |c| c.dev(h.dev).func.as_mut().and_then(|f| f.stream.take())) {
                free_stream(s);
            }
            return Err(if matches!(code, CC_NO_BANDWIDTH | CC_NO_RESOURCES) { XferError::Bandwidth } else { XferError::Failed(code) });
        }
    }
    // (An endpoint of the interface's first setting is there already.
    // Asking for that setting again would stop a webcam that has just been
    // told to send.)
    if x.alternate != 0
        && let Err(e) = select(h, x.interface, x.alternate)
    {
        stream_stop(h);
        return Err(e);
    }
    with_dev(h, |c| {
        if let Some(s) = c.dev(h.dev).func.as_mut().and_then(|f| f.stream.as_mut()) {
            s.running = true;
        }
        c.stream_queue(h.dev);
    })
}

/// The packets that came, oldest first, copied to `buf`; their buffers are
/// queued again. How many.
pub fn stream_recv(h: Handle, buf: &mut [u8], lens: &mut [u32]) -> Result<usize, XferError> {
    with_dev(h, |c| {
        let Some(s) = c.dev(h.dev).func.as_mut().and_then(|f| f.stream.as_mut()) else { return 0 };
        let (mut at, mut n) = (0, 0);
        while s.read < s.done && n < lens.len() {
            let slot = (s.read % s.tds.len() as u64) as usize;
            let t = s.tds[slot];
            if t.len > buf.len() - at && n > 0 {
                break;
            }
            let len = t.len.min(buf.len() - at);
            for (k, piece) in buf[at..at + len].chunks_mut(PAGE).enumerate() {
                let from = phys::phys_to_virt(s.page(slot, k));
                unsafe { core::ptr::copy_nonoverlapping(from, piece.as_mut_ptr(), piece.len()) };
            }
            lens[n] = len as u32 | if t.error { rs2_ddk::USB_PACKET_ERROR } else { 0 };
            at += len;
            n += 1;
            s.read += 1;
        }
        if n > 0 {
            c.stream_queue(h.dev);
        }
        n
    })
}

/// End a device's stream: its endpoint goes, with its bandwidth.
pub fn stream_stop(h: Handle) {
    let found = with_dev(h, |c| {
        let d = c.dev(h.dev);
        let slot = d.slot;
        let f = d.func.as_mut()?;
        let s = f.stream.as_mut()?;
        s.running = false;
        Some((slot, s.dci, s.address, s.alternate, f.stream_iface))
    });
    let Ok(Some((slot, dci, address, alternate, interface))) = found else { return };
    let stopped = command_sync(h, 0, TRB_STOP_EP << 10 | (slot as u32) << 24 | (dci as u32) << 16);
    // How a device learns of it: its setting without the endpoint or, with
    // only one, as Windows and Linux do it, a cleared halt (which also
    // starts the data toggle at 0 again).
    let _ = if alternate != 0 { select(h, interface, 0) } else { func_control(h, Setup::clear_halt(address).bytes(), &mut [], STEP_TIMEOUT_MS) };
    let cmd = with_dev(h, |c| {
        let d = c.devs[h.dev].as_ref().unwrap();
        d.func.as_ref().is_some_and(|f| f.stream.is_some()).then(|| c.stream_context(d, dci, None, 0, 0))
    });
    let Ok(Some(cmd)) = cmd else { return };
    let dropped = command_sync(h, cmd.0, cmd.1);
    if dropped == Err(XferError::Gone) {
        // Its memory went with the device.
        return;
    }
    if let Ok(Some(mut s)) = with_dev(h, |c| c.dev(h.dev).func.as_mut().and_then(|f| f.stream.take())) {
        if dropped != Ok(CC_SUCCESS) {
            crate::println!("usb: slot {slot}: endpoint {dci} does not stop ({stopped:?}, {dropped:?})");
            // The controller may still write to it: not used again.
            s.pages.clear();
        }
        free_stream(s);
    }
}

/// A module's USB driver registered: devices without a driver have their
/// configurations read again.
pub fn reprobe() {
    let mut cs = CTRLS.lock();
    for c in cs.iter_mut() {
        for i in 0..c.devs.len() {
            c.reread(i);
        }
    }
}

/// Module `id`'s USB driver is gone: the devices it drove lose their
/// endpoints and wait for another driver.
pub fn driver_gone(id: u32) {
    let mut cs = CTRLS.lock();
    for c in cs.iter_mut() {
        for i in 0..c.devs.len() {
            if c.devs[i].as_ref().and_then(|d| d.func.as_ref()).is_some_and(|f| f.drv.gate.id == id) {
                c.deconfigure(i);
            }
        }
    }
}
