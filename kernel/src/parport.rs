//! Parallel ports LPT1-LPT3 as OS/2 programs see them: output, the
//! category 5 (printer) IOCtls of IBM's PRINT01.SYS and their settings,
//! and the hard-error pop-up when the printer stops (docs/PRINTING.md
//! "The parallel port driver").
//!
//! The hardware is a loadable module's (DDK 2.1, `crate::ddk::parport`):
//! `PARPORT.KMD` (`modules/parport`) finds the ports (ACPI, PCI cards,
//! the standard addresses) and runs the IEEE 1284 modes and the
//! interrupts. Without it LPT1-LPT3 have no port: output goes nowhere
//! (counted, traced with `apitrace`) unless the spooler takes it.
//!
//! As PRINT01, a printer that makes no progress for the port's timeout
//! (PRT_SETIRQTIMEOUT, seconds, 120 by default) ends the write with an
//! error from its status lines (20 no printer answering, 28 out of paper,
//! 29 write fault) through the hard-error pop-up, unless infinite retry
//! is on (PRT_SETINFINITERETRY), which waits as long as it takes.

use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use ieee1284::{CAP_BYTE, CAP_ECP, CAP_EPP};
use rs2_ddk::{ParportWrite, PARPORT_NO_IRQ};

use crate::ddk::parport as hw;
use crate::sync::SpinLock;
use crate::task::WaitQueue;

pub const NPORTS: usize = 3;

/// PRT_SETCOMMMODE / PRT_QUERYCOMMMODE values.
pub const COMM_COMPAT: u8 = 0;
pub const COMM_NIBBLE: u8 = 1;
pub const COMM_BYTE: u8 = 2;
pub const COMM_EPP: u8 = 3;
pub const COMM_ECP: u8 = 4;
/// PRT_SETDATAXFERMODE / PRT_QUERYDATAXFERMODE values.
pub const XFER_PIO: u8 = 0;
pub const XFER_FIFO: u8 = 1;

// Errors (OS/2 error codes; device errors are 19 + the driver's code).
const INVALID_FUNCTION: u32 = 1;
const INVALID_HANDLE: u32 = 6;
const BAD_COMMAND: u32 = ieee1284::BAD_COMMAND;
/// Also: the driver's process ended while it printed. What it had been
/// given last may be on paper or not, so whoever prints decides.
pub const WRITE_FAULT: u32 = ieee1284::WRITE_FAULT;
const INVALID_PARAMETER: u32 = 87;
const INTERRUPT: u32 = ieee1284::INTERRUPT;

/// PRT_GETPRINTERSTATUS bits.
const PRINTER_TIMEOUT: u8 = 0x01;
const PRINTER_SELECTED: u8 = 0x10;
const PRINTER_NOT_BUSY: u8 = 0x80;

/// The default timeout, seconds (PRINT01's, `/TOU:` on its DEVICE line).
const DEFAULT_TIMEOUT: u16 = 120;

/// A port found (by the module).
#[derive(Clone, Debug)]
pub struct Info {
    pub base: u16,
    /// The extended control register (0: none, not an ECP port).
    pub ecr: u16,
    pub irq: Option<u8>,
    /// A PCI card (a PCI function in the resource manager's tree).
    pub pci: bool,
    pub caps: u8,
}

/// A port's IOCtl settings (kept with or without the hardware).
struct Port {
    /// Characters per line, lines per inch (PRT_SETFRAMECTL).
    frame: [u8; 2],
    infinite_retry: bool,
    timeout_s: u16,
    /// Active code page and font (PRT_ACTIVATEFONT).
    font: [u16; 2],
    title: Vec<u8>,
    comm: u8,
    /// None: the default for the port (the ECP chip's FIFO if it has
    /// one), until PRT_SETDATAXFERMODE.
    xfer: Option<u8>,
    /// The last write ended on the timeout (PRINTER_TIMEOUT).
    timed_out: bool,
}

const fn port() -> Port {
    Port {
        frame: [80, 6],
        infinite_retry: false,
        timeout_s: DEFAULT_TIMEOUT,
        font: [0, 0],
        title: Vec::new(),
        comm: COMM_COMPAT,
        xfer: None,
        timed_out: false,
    }
}

static PORTS: [SpinLock<Port>; NPORTS] = [const { SpinLock::new(port()) }; NPORTS];
/// One writer per port at a time; others sleep.
static OWNER: [AtomicBool; NPORTS] = [const { AtomicBool::new(false) }; NPORTS];
static OWNER_WAIT: WaitQueue = WaitQueue::new();

/// Have the module find the ports (at boot, after ACPI and PCI; it logs
/// what it finds).
pub fn init() {
    if !hw::present() {
        if crate::drvproc::chosen("PARPORT.KMD") {
            return;
        }
        crate::println!("parport: no parallel port driver (PARPORT.KMD) loaded");
        return;
    }
    let _ = info(0);
}

/// The port behind LPTn (0-based).
pub fn info(n: usize) -> Option<Info> {
    if n >= NPORTS {
        return None;
    }
    let i = hw::info(n)?;
    Some(Info {
        base: i.base,
        ecr: i.ecr,
        irq: (i.irq != PARPORT_NO_IRQ).then_some(i.irq),
        pci: i.pci != 0,
        caps: i.caps,
    })
}

pub fn present(n: usize) -> bool {
    info(n).is_some()
}

/// Whether the current context may sleep.
pub fn may_sleep() -> bool {
    crate::smp::this().irq_depth.load(Ordering::Relaxed) == 0
        && crate::sync::held_spin_locks() == 0
        && crate::task::sched::current_opt().is_some_and(|t| !t.is_idle())
}

struct Owner(usize);

impl Owner {
    fn take(n: usize) -> Owner {
        while OWNER[n].swap(true, Ordering::AcqRel) {
            if may_sleep() {
                OWNER_WAIT.wait_uninterruptible_until(crate::irq::ticks() + 100, || !OWNER[n].load(Ordering::Acquire));
            } else {
                crate::task::sched::yield_now();
            }
        }
        Owner(n)
    }
}

impl Drop for Owner {
    fn drop(&mut self) {
        OWNER[self.0].store(false, Ordering::Release);
        OWNER_WAIT.wake_all();
    }
}

/// How the port's settings say to send.
fn how(n: usize, caps: u8) -> ParportWrite {
    let p = PORTS[n].lock();
    let xfer = p.xfer.unwrap_or(if caps & CAP_ECP != 0 { XFER_FIFO } else { XFER_PIO });
    ParportWrite { comm: p.comm, xfer, infinite: p.infinite_retry as u8, _reserved: 0, timeout_ms: p.timeout_s.max(1) as u32 * 1000 }
}

/// Output to LPTn (0-based): (error, bytes taken). Without a port the
/// bytes go nowhere.
pub fn write(n: usize, data: &[u8]) -> (u32, usize) {
    // A driver process that ended comes back in a moment.
    hw::await_driver();
    let Some(f) = info(n) else { return if hw::lost() { (WRITE_FAULT, 0) } else { (0, data.len()) } };
    let _own = Owner::take(n);
    let mut done = 0;
    loop {
        let how = how(n, f.caps);
        let (r, k) = match hw::write(n, &data[done..], &how) {
            Some(x) => x,
            // Its process ended before it got this.
            None if hw::await_driver() => continue,
            None if hw::lost() => (WRITE_FAULT, 0),
            // The driver was unloaded meanwhile.
            None => return (0, data.len()),
        };
        done += k;
        match r {
            0 => {
                PORTS[n].lock().timed_out = false;
                return (0, done);
            }
            INTERRUPT => return (INTERRUPT, done),
            // Infinite retry (the FIFO and EPP paths stop on errors):
            // try again a little later, without a pop-up.
            _ if how.infinite != 0 => {
                if crate::task::sched::current_opt().is_some_and(|t| t.exit_requested()) {
                    return (INTERRUPT, done);
                }
                if may_sleep() {
                    crate::task::sched::sleep_ms(100);
                }
            }
            e => {
                PORTS[n].lock().timed_out = true;
                let st = hw::status(n).unwrap_or(0);
                crate::println!("LPT{}: printer stopped after {} of {} bytes, status {:#04x}: error {}", n + 1, done, data.len(), st, e);
                let dev = alloc::format!("LPT{}", n + 1);
                match crate::api::harderr::popup_device(e, &dev) {
                    crate::api::harderr::Action::Retry => {}
                    crate::api::harderr::Action::Fail => return (e, done),
                    crate::api::harderr::Action::End => return (INTERRUPT, done),
                }
            }
        }
    }
}

// ---- Category 5 IOCtls ----

/// The data packet bytes a "set" function reads.
pub fn input_len(f: u32) -> u32 {
    match f {
        0x42 | 0x4e => 2,
        0x44 | 0x52 | 0x53 => 1,
        0x48 | 0x6a => 4,
        _ => 0,
    }
}

/// Valid frames (PRINT01's table) and the bytes that select them on an
/// IBM/Epson printer: DC2 (10 cpi) or SI (condensed), ESC 2 (1/6 inch)
/// or ESC 0 (1/8 inch).
const FRAMES: [([u8; 2], [u8; 3]); 4] = [
    ([80, 6], [0x12, 0x1b, b'2']),
    ([80, 8], [0x12, 0x1b, b'0']),
    ([132, 6], [0x0f, 0x1b, b'2']),
    ([132, 8], [0x0f, 0x1b, b'0']),
];

/// A font that can be activated: the printer's own (code page 0, font
/// 0) or the system's prepared code pages with the printer's font.
fn font_ok(cp: u16, font: u16) -> bool {
    (cp == 0 && font == 0) || (font == 0 && crate::nls::is_prepared(cp))
}

/// No code page switching for this printer (PRINT01 without the
/// spooler's font monitor: a device-specific error 3).
const NO_FONT_SWITCH: u32 = 0xff03;

/// Category 5 on the port itself. `input` holds the data packet of the
/// "set" functions (`input_len`), `title` the job title of
/// PRT_SETPRINTJOBTITLE, `out_max` the data packet's size.
pub fn ioctl(n: usize, f: u32, input: &[u8], title: Option<&[u8]>, out_max: u32) -> Result<Vec<u8>, u32> {
    if n >= NPORTS {
        return Err(INVALID_HANDLE);
    }
    let need = input_len(f) as usize;
    if input.len() < need {
        return Err(INVALID_PARAMETER);
    }
    let port = info(n);
    let word = |v: u16| v.to_le_bytes().to_vec();
    match f {
        // PRT_SETFRAMECTL: one of the four frames; the printer is told.
        0x42 => {
            let fr = [input[0], input[1]];
            let Some(&(_, seq)) = FRAMES.iter().find(|(x, _)| *x == fr) else { return Err(INVALID_PARAMETER) };
            PORTS[n].lock().frame = fr;
            if port.is_some() {
                let (e, _) = write(n, &seq);
                if e != 0 {
                    return Err(e);
                }
            }
            Ok(Vec::new())
        }
        0x62 => Ok(PORTS[n].lock().frame.to_vec()),
        // PRT_SETINFINITERETRY: 0 or 1.
        0x44 => {
            if input[0] > 1 {
                return Err(INVALID_PARAMETER);
            }
            PORTS[n].lock().infinite_retry = input[0] == 1;
            Ok(Vec::new())
        }
        0x64 => Ok(alloc::vec![PORTS[n].lock().infinite_retry as u8]),
        // PRT_INITPRINTER: INIT pulse; the frame is the default again.
        0x46 => {
            if port.is_some() {
                let _own = Owner::take(n);
                hw::init_printer(n);
                hw::reset_modes(n);
            }
            PORTS[n].lock().frame = [80, 6];
            Ok(Vec::new())
        }
        // PRT_ACTIVATEFONT, PRT_QUERYACTIVEFONT, PRT_VERIFYFONT: CPID
        // (code page, font id).
        0x48 => {
            let cp = u16::from_le_bytes([input[0], input[1]]);
            let font = u16::from_le_bytes([input[2], input[3]]);
            if !font_ok(cp, font) {
                return Err(NO_FONT_SWITCH);
            }
            PORTS[n].lock().font = [cp, font];
            Ok(Vec::new())
        }
        0x69 => {
            let [cp, font] = PORTS[n].lock().font;
            let mut v = word(cp);
            v.extend_from_slice(&font.to_le_bytes());
            Ok(v)
        }
        0x6a => {
            let cp = u16::from_le_bytes([input[0], input[1]]);
            let font = u16::from_le_bytes([input[2], input[3]]);
            if font_ok(cp, font) { Ok(Vec::new()) } else { Err(NO_FONT_SWITCH) }
        }
        // PRT_SETPRINTJOBTITLE: ASCIIZ, at most 127 characters kept.
        0x4d => {
            let t = title.ok_or(INVALID_PARAMETER)?;
            let t: Vec<u8> = t.iter().copied().take_while(|&c| c != 0).take(127).collect();
            if crate::api::tracing() {
                crate::trace!("LPT{}: job title {:?}", n + 1, String::from_utf8_lossy(&t));
            }
            PORTS[n].lock().title = t;
            Ok(Vec::new())
        }
        // PRT_SETIRQTIMEOUT / PRT_QUERYIRQTIMEOUT: seconds.
        0x4e => {
            PORTS[n].lock().timeout_s = u16::from_le_bytes([input[0], input[1]]);
            Ok(Vec::new())
        }
        0x6e => Ok(word(PORTS[n].lock().timeout_s)),
        // PRT_SETCOMMMODE / PRT_QUERYCOMMMODE.
        0x52 => {
            let caps = port.as_ref().map_or(0, |i| i.caps);
            let ok = match input[0] {
                COMM_COMPAT | COMM_NIBBLE => true,
                COMM_BYTE => caps & CAP_BYTE != 0,
                COMM_EPP => caps & CAP_EPP != 0,
                COMM_ECP => caps & CAP_ECP != 0,
                _ => false,
            };
            if !ok {
                return Err(INVALID_PARAMETER);
            }
            PORTS[n].lock().comm = input[0];
            // The printer may take the mode now.
            if port.is_some() {
                hw::reset_modes(n);
            }
            Ok(Vec::new())
        }
        0x72 => Ok(alloc::vec![PORTS[n].lock().comm]),
        // PRT_SETDATAXFERMODE / PRT_QUERYDATAXFERMODE: programmed I/O, or
        // the ECP chip's FIFO.
        0x53 => {
            let caps = port.as_ref().map_or(0, |i| i.caps);
            match input[0] {
                XFER_PIO => {}
                XFER_FIFO if caps & CAP_ECP != 0 => {}
                _ => return Err(INVALID_PARAMETER),
            }
            PORTS[n].lock().xfer = Some(input[0]);
            Ok(Vec::new())
        }
        0x73 => Ok(alloc::vec![how(n, port.as_ref().map_or(0, |i| i.caps)).xfer]),
        // PRT_QUERDEVICEID: the IEEE 1284 device ID (byte or nibble mode).
        0x74 => {
            if port.is_none() {
                return Err(BAD_COMMAND);
            }
            let _own = Owner::take(n);
            let mut id = hw::device_id(n, ieee1284::MAX_ID + 2).ok_or(BAD_COMMAND)??;
            if crate::api::tracing() {
                let text = id.get(2..).unwrap_or(&[]);
                crate::trace!("LPT{}: device ID {:?}", n + 1, String::from_utf8_lossy(text));
            }
            id.truncate(out_max as usize);
            Ok(id)
        }
        // PRT_GETPRINTERSTATUS: PRINT01's status (ACK and ERROR made
        // active high, the low bits clear) with the timeout bit after a
        // write that timed out; without a port selected and not busy.
        0x66 => {
            let timed_out = PORTS[n].lock().timed_out as u8 * PRINTER_TIMEOUT;
            let st = match port.and_then(|_| hw::status(n)) {
                Some(raw) => ieee1284::ibm_status(raw) & 0xfc,
                None => PRINTER_NOT_BUSY | PRINTER_SELECTED,
            };
            Ok(alloc::vec![st | timed_out])
        }
        // PRT_QUERYJOBHANDLE: only spooled handles have a job (api/ioctl.rs).
        0x21 => Err(INVALID_FUNCTION),
        _ => Err(INVALID_FUNCTION),
    }
}

/// Category 5 on a handle the spooler serves: the printer is the
/// spooler's business; frame, retry, timeout and font settings are kept
/// for the port as the driver keeps them.
pub fn spool_ioctl(n: usize, f: u32, input: &[u8], title: Option<&[u8]>, out_max: u32) -> Result<Vec<u8>, u32> {
    match f {
        // Selected, not busy.
        0x66 => Ok(alloc::vec![PRINTER_NOT_BUSY | PRINTER_SELECTED]),
        // No output to the port: the frame is only remembered, the
        // printer is not reset.
        0x42 => {
            if input.len() < 2 {
                return Err(INVALID_PARAMETER);
            }
            let fr = [input[0], input[1]];
            if !FRAMES.iter().any(|(x, _)| *x == fr) {
                return Err(INVALID_PARAMETER);
            }
            PORTS[n.min(NPORTS - 1)].lock().frame = fr;
            Ok(Vec::new())
        }
        // The spooler drives the printer: no reset, no 1284 traffic.
        0x46 => Ok(Vec::new()),
        0x74 => Err(BAD_COMMAND),
        _ => ioctl(n.min(NPORTS - 1), f, input, title, out_max),
    }
}

/// Counters: (bytes sent, acknowledge interrupts).
pub fn counters(n: usize) -> (u64, u64) {
    if n >= NPORTS {
        return (0, 0);
    }
    hw::counters(n)
}
