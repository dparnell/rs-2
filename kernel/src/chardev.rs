//! Character devices: the serial ports COM1-COM4 (16550 UARTs), the
//! printer ports LPT1-LPT3, CLOCK$ and RANDOM$ (entropy from virtio-rng
//! or RDRAND).
//!
//! COM ports receive on their interrupt (IRQ 4 for COM1/COM3, IRQ 3 for
//! COM2/COM4) into a buffer and transmit polled. COM1 is also the
//! kernel's debug log: programs may open it, but the log keeps writing to
//! it, so tests use COM2. The DCB read timeout modes (normal, wait for
//! something, no wait) are honoured for DosRead.
//!
//! The printer ports drive the parallel ports `parport` finds (QEMU's
//! `-parallel`, VMware's parallel0, real ones through ACPI or PCI);
//! without a port they are sinks. CLOCK$ reads and writes the DOS clock
//! record:
//! days since 1980-01-01, minutes, hours, hundredths, seconds.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::api::err;
use crate::arch::idt::TrapFrame;
use crate::arch::{inb, outb};
use crate::sync::SpinLock;
use crate::task::WaitQueue;

const BASES: [u16; 4] = [0x3f8, 0x2f8, 0x3e8, 0x2e8];
const IRQS: [u8; 4] = [4, 3, 4, 3];
const RX_MAX: usize = 4096;

/// DCBINFO (11 bytes).
#[derive(Clone, Copy)]
pub struct Dcb {
    pub write_timeout: u16,
    pub read_timeout: u16,
    pub handshake: u8,
    pub flow: u8,
    pub timeout: u8,
    pub error_char: u8,
    pub break_char: u8,
    pub xon: u8,
    pub xoff: u8,
}

impl Dcb {
    pub fn bytes(&self) -> [u8; 11] {
        let w = self.write_timeout.to_le_bytes();
        let r = self.read_timeout.to_le_bytes();
        [w[0], w[1], r[0], r[1], self.handshake, self.flow, self.timeout, self.error_char, self.break_char, self.xon, self.xoff]
    }

    pub fn from_bytes(b: &[u8]) -> Dcb {
        Dcb {
            write_timeout: u16::from_le_bytes([b[0], b[1]]),
            read_timeout: u16::from_le_bytes([b[2], b[3]]),
            handshake: b[4],
            flow: b[5],
            timeout: b[6],
            error_char: b[7],
            break_char: b[8],
            xon: b[9],
            xoff: b[10],
        }
    }
}

struct Port {
    present: bool,
    baud: u32,
    data_bits: u8,
    /// 0 none, 1 odd, 2 even, 3 mark, 4 space.
    parity: u8,
    /// 0 = 1, 1 = 1.5, 2 = 2 stop bits.
    stop_bits: u8,
    brk: bool,
    mcr: u8,
    dcb: Dcb,
    rx: VecDeque<u8>,
    /// COM error word (RX_QUE_OVERRUN, RX_HARDWARE_OVERRUN, PARITY_ERROR,
    /// FRAMING_ERROR) and COM event word since last asked.
    errors: u16,
    events: u16,
    irq_on: bool,
    /// Transmission stopped (ASYNC_STOPTRANSMIT, as if XOFF came).
    tx_stopped: bool,
    /// Enhanced mode flags (ASYNC_SETENHANCEDMODEPARMS).
    enhanced: u8,
}

const DEFAULT_DCB: Dcb = Dcb {
    write_timeout: 6000,
    read_timeout: 6000,
    handshake: 0x01, // DTR control
    flow: 0x40,      // RTS control
    timeout: 0x02,   // normal read timeout
    error_char: 0,
    break_char: 0,
    xon: 0x11,
    xoff: 0x13,
};

const fn port() -> Port {
    Port {
        present: false,
        baud: 9600,
        data_bits: 8,
        parity: 0,
        stop_bits: 0,
        brk: false,
        mcr: 0x0b,
        dcb: DEFAULT_DCB,
        rx: VecDeque::new(),
        errors: 0,
        events: 0,
        irq_on: false,
        tx_stopped: false,
        enhanced: 0,
    }
}

static PORTS: [SpinLock<Port>; 4] = [SpinLock::new(port()), SpinLock::new(port()), SpinLock::new(port()), SpinLock::new(port())];
static RX_WAIT: WaitQueue = WaitQueue::new();

/// Find the UARTs (scratch register test). COM1 keeps the debug log's
/// 115200 8N1 setup.
pub fn init() {
    crate::parport::init();
    for i in 0..4 {
        let b = BASES[i];
        let present = unsafe {
            outb(b + 7, 0x5a);
            let a = inb(b + 7) == 0x5a;
            outb(b + 7, 0xa5);
            a && inb(b + 7) == 0xa5
        };
        let mut p = PORTS[i].lock();
        p.present = present;
        if !present {
            continue;
        }
        if i == 0 {
            p.baud = 115200;
        } else {
            program(b, &p);
        }
    }
    let found: Vec<usize> = (0..4).filter(|&i| PORTS[i].lock().present).map(|i| i + 1).collect();
    crate::println!("serial ports: {:?}", found);
}

/// The UART's registers of each port: a line setting (several writes with
/// the divisor latch open) and a transmitted byte must not interleave on
/// two CPUs. COM1's is the kernel log's too (serial.rs).
fn hw(i: usize) -> &'static crate::sync::SpinLock<()> {
    static HW: [crate::sync::SpinLock<()>; 3] = [const { crate::sync::SpinLock::new(()) }; 3];
    if i == 0 { &crate::serial::COM1_HW } else { &HW[(i - 1).min(2)] }
}

/// Write the line settings to the UART.
fn program(base: u16, p: &Port) {
    let _hw = hw(BASES.iter().position(|&b| b == base).unwrap_or(0));
    let div = (115200 / p.baud.max(1)).clamp(1, 0xffff) as u16;
    let parity = match p.parity {
        1 => 0x08,
        2 => 0x18,
        3 => 0x28,
        4 => 0x38,
        _ => 0,
    };
    let lcr = (p.data_bits.clamp(5, 8) - 5) | if p.stop_bits > 0 { 4 } else { 0 } | parity | if p.brk { 0x40 } else { 0 };
    unsafe {
        outb(base + 3, 0x80);
        outb(base, div as u8);
        outb(base + 1, (div >> 8) as u8);
        outb(base + 3, lcr);
        outb(base + 2, 0xc1); // FIFO on, 14-byte trigger (pending input kept)
        outb(base + 4, p.mcr | 0x08);
        outb(base + 1, if p.irq_on { 0x01 } else { 0x00 });
    }
}

fn irq3(_f: &mut TrapFrame) {
    service(1);
    service(3);
}

fn irq4(_f: &mut TrapFrame) {
    service(0);
    service(2);
}

/// Move received bytes into the buffer.
fn service(i: usize) {
    let mut p = PORTS[i].lock();
    if !p.present || !p.irq_on {
        return;
    }
    let b = BASES[i];
    let mut got = false;
    unsafe {
        let _ = inb(b + 2);
        for _ in 0..64 {
            let lsr = inb(b + 5);
            if lsr & 0x1e != 0 {
                p.errors |= ((lsr & 0x02 != 0) as u16) << 1 | ((lsr & 0x04 != 0) as u16) << 2 | ((lsr & 0x08 != 0) as u16) << 3;
                if lsr & 0x10 != 0 {
                    p.events |= 0x0040; // BREAK_DETECTED
                }
                if lsr & 0x0e != 0 {
                    p.events |= 0x0080; // ERROR_OCCURRED
                }
            }
            if lsr & 1 == 0 {
                break;
            }
            let c = inb(b);
            if p.rx.len() >= RX_MAX {
                p.errors |= 0x0001; // RX_QUE_OVERRUN
                continue;
            }
            p.rx.push_back(c);
            p.events |= 0x0001; // CHAR_RECEIVED
            got = true;
        }
        let _ = inb(b + 6);
    }
    drop(p);
    if got {
        RX_WAIT.wake_all();
    }
}

/// Port number (0-based) for a COMn device name.
pub fn com_index(name: &str) -> Option<usize> {
    let n = name.strip_prefix("COM")?.parse::<usize>().ok()?;
    (1..=4).contains(&n).then_some(n - 1)
}

pub fn com_present(i: usize) -> bool {
    i < 4 && PORTS[i].lock().present
}

/// A program opened COMn: start receiving.
pub fn com_open(i: usize) -> Result<(), u32> {
    if !com_present(i) {
        return Err(err::FILE_NOT_FOUND);
    }
    let first = {
        let mut p = PORTS[i].lock();
        let first = !p.irq_on;
        p.irq_on = true;
        if i == 0 {
            unsafe { outb(BASES[0] + 1, 0x01) };
        } else {
            program(BASES[i], &p);
        }
        first
    };
    if first {
        crate::irq::register(IRQS[i], if IRQS[i] == 3 { irq3 } else { irq4 });
    }
    Ok(())
}

/// DosRead from COMn.
pub fn com_read(i: usize, len: usize) -> Vec<u8> {
    let (mode, timeout) = {
        let p = PORTS[i].lock();
        (p.dcb.timeout & 0x06, (p.dcb.read_timeout as u64 + 1) * 10)
    };
    let mut out = Vec::new();
    let take = |out: &mut Vec<u8>| {
        let mut p = PORTS[i].lock();
        while out.len() < len {
            match p.rx.pop_front() {
                Some(c) => out.push(c),
                None => break,
            }
        }
    };
    take(&mut out);
    if mode == 0x06 {
        return out;
    }
    while out.len() < len {
        // Normal: the timeout runs from the last character received.
        let deadline = crate::irq::ticks() + timeout * crate::irq::HZ / 1000;
        let arrived = RX_WAIT.wait_until(Some(deadline), || !PORTS[i].lock().rx.is_empty());
        if !arrived {
            break;
        }
        take(&mut out);
        if mode == 0x04 {
            break;
        }
    }
    out
}

/// DosWrite to COMn: transmit polled.
pub fn com_write(i: usize, data: &[u8]) -> usize {
    let b = BASES[i];
    let mut n = 0;
    // Stopped transmission waits for ASYNC_STARTTRANSMIT up to the write
    // timeout (hundredths of a second, plus one).
    let (stopped, timeout) = {
        let p = PORTS[i].lock();
        (p.tx_stopped, (p.dcb.write_timeout as u64 + 1) * 10)
    };
    if stopped && !data.is_empty() {
        let deadline = crate::irq::ticks() + timeout * crate::irq::HZ / 1000;
        if !RX_WAIT.wait_until(Some(deadline), || !PORTS[i].lock().tx_stopped) {
            return 0;
        }
    }
    for &c in data {
        let mut spins = 0u32;
        let g = hw(i).lock();
        while unsafe { inb(b + 5) } & 0x20 == 0 {
            spins += 1;
            if spins > 2_000_000 {
                return n;
            }
            core::hint::spin_loop();
        }
        unsafe { outb(b, c) };
        drop(g);
        n += 1;
    }
    if n > 0 {
        PORTS[i].lock().events |= 0x0004; // LAST_CHAR_SENT
    }
    n
}

/// The modem status register, its change bits folded into the COM
/// events (reading it clears them).
fn msr(p: &mut Port, base: u16) -> u8 {
    let m = unsafe { inb(base + 6) };
    for (bit, ev) in [(0x01, 0x0008), (0x02, 0x0010), (0x08, 0x0020), (0x04, 0x0100)] {
        if m & bit != 0 {
            p.events |= ev; // CTS, DSR, DCD changed, RI
        }
    }
    m
}

/// Category 1 (ASYNC) IOCtls on COMn; returns the data to give back.
pub fn com_ioctl(i: usize, f: u32, params: &[u8]) -> Result<Vec<u8>, u32> {
    let b = BASES[i];
    let mut p = PORTS[i].lock();
    let word = |v: u16| v.to_le_bytes().to_vec();
    let need = |n: usize| if params.len() < n { Err(err::INVALID_PARAMETER) } else { Ok(()) };
    let set_baud = |p: &mut Port, baud: u32| -> Result<(), u32> {
        if !(10..=115200).contains(&baud) || 115200 % baud > baud / 50 {
            return Err(err::INVALID_PARAMETER);
        }
        p.baud = baud;
        Ok(())
    };
    let r = match f {
        0x41 => {
            need(2)?;
            set_baud(&mut p, u16::from_le_bytes([params[0], params[1]]) as u32)?;
            Vec::new()
        }
        0x43 => {
            need(4)?;
            set_baud(&mut p, u32::from_le_bytes([params[0], params[1], params[2], params[3]]))?;
            Vec::new()
        }
        0x61 => word(p.baud.min(0xffff) as u16),
        0x63 => {
            let mut v = Vec::new();
            for x in [p.baud, 10, 115200] {
                v.extend_from_slice(&x.to_le_bytes());
                v.push(0);
            }
            v
        }
        0x42 => {
            need(3)?;
            let (d, par, st) = (params[0], params[1], params[2]);
            if !(5..=8).contains(&d) || par > 4 || st > 2 || (st == 1 && d != 5) || (st == 2 && d == 5) {
                return Err(err::INVALID_PARAMETER);
            }
            p.data_bits = d;
            p.parity = par;
            p.stop_bits = st;
            Vec::new()
        }
        0x62 => alloc::vec![p.data_bits, p.parity, p.stop_bits, p.brk as u8],
        0x44 => {
            need(1)?;
            drop(p);
            com_write(i, &params[..1]);
            return Ok(Vec::new());
        }
        0x45 | 0x4b => {
            p.brk = f == 0x4b;
            word(core::mem::take(&mut p.errors))
        }
        0x46 => {
            need(2)?;
            let (on, off) = (params[0] & 3, params[1] | !3);
            p.mcr = (p.mcr | on) & off;
            word(0)
        }
        0x47 | 0x48 => {
            p.tx_stopped = f == 0x47;
            if f == 0x48 {
                drop(p);
                RX_WAIT.wake_all();
                return Ok(Vec::new());
            }
            Vec::new()
        }
        0x53 => {
            need(11)?;
            p.dcb = Dcb::from_bytes(params);
            Vec::new()
        }
        0x73 => p.dcb.bytes().to_vec(),
        // Enhanced mode (DMA, on the UARTs that have it): a 16550 has
        // none, so it cannot be enabled. Parameters and data: BYTE flags,
        // ULONG reserved.
        0x54 => {
            need(5)?;
            if params[0] & 0x02 != 0 {
                return Err(err::INVALID_PARAMETER);
            }
            p.enhanced = params[0] & !0x03;
            Vec::new()
        }
        0x74 => alloc::vec![p.enhanced, 0, 0, 0, 0],
        // COMMSTATUS: waiting for XON (stopped), waiting while the break
        // is on.
        0x64 => alloc::vec![if p.tx_stopped { 0x08 } else { 0 } | if p.brk { 0x20 } else { 0 }],
        0x65 => alloc::vec![if unsafe { inb(b + 5) } & 0x40 == 0 { 0x04 } else { 0 }],
        0x66 => alloc::vec![p.mcr & 3],
        0x67 => alloc::vec![msr(&mut p, b) & 0xf0],
        0x68 => {
            let mut v = word(p.rx.len() as u16);
            v.extend_from_slice(&(RX_MAX as u16).to_le_bytes());
            v
        }
        0x69 => {
            let mut v = word(0);
            v.extend_from_slice(&(RX_MAX as u16).to_le_bytes());
            v
        }
        0x6d => word(core::mem::take(&mut p.errors)),
        0x72 => {
            msr(&mut p, b);
            word(core::mem::take(&mut p.events))
        }
        _ => return Err(err::INVALID_FUNCTION),
    };
    // COM1 carries the kernel log too; it changes all the same.
    if matches!(f, 0x41 | 0x43 | 0x42 | 0x45 | 0x4b | 0x46) {
        program(b, &p);
    }
    Ok(r)
}

/// Category 0xB (general) IOCtls: flush the input (1) or output (2)
/// buffer; the serial ports take no monitors (0x60).
pub fn com_general(i: usize, f: u32) -> Result<(), u32> {
    match f {
        1 => {
            PORTS[i].lock().rx.clear();
            Ok(())
        }
        2 => Ok(()),
        0x60 => Err(165), // ERROR_MONITORS_NOT_SUPPORTED
        _ => Err(err::INVALID_FUNCTION),
    }
}

// ---- Printer ports ----

static LPT_BYTES: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(0);

/// Whether port `n` (0-based) has a parallel port (`parport`).
pub(crate) fn lpt_present(n: usize) -> bool {
    crate::parport::present(n)
}

/// Output to LPTn (0-based): (error, bytes taken). Without a port the
/// bytes go nowhere (counted, traced with `apitrace`).
pub fn lpt_write_rc(n: usize, data: &[u8]) -> (u32, usize) {
    LPT_BYTES.fetch_add(data.len() as u64, core::sync::atomic::Ordering::Relaxed);
    if crate::api::tracing() {
        crate::trace!("LPT{}: {} bytes", n + 1, data.len());
    }
    crate::parport::write(n, data)
}

/// Output to LPTn; returns the bytes taken.
pub fn lpt_write(n: usize, data: &[u8]) -> usize {
    lpt_write_rc(n, data).1
}

/// The spooler's port pipe (PMSPL's spooler thread serves it): a
/// program that opens a printer port while the spooler runs prints a
/// job, as OS/2's printer device driver hands such output to the
/// spooler. The kernel connects, sends `LPTn\0program\0pid\0` and gets
/// one byte back: 0 when the port's printer spools, else the port is
/// used directly. The connection then carries messages, each a kind
/// byte, a 32-bit length and that many bytes: `SPOOL_DATA` the output,
/// `SPOOL_JOB` (no bytes) asks for the job's id, which the spooler
/// answers with 4 bytes (0: no job could be made). Closing the
/// connection (the handle's last close) ends the job.
pub const SPOOL_PIPE: &str = "\\PIPE\\SPOOLER\\PORT";
pub const SPOOL_DATA: u8 = 0;
pub const SPOOL_JOB: u8 = 1;

/// A printer port handle the spooler serves: the connection, and a lock
/// keeping each message whole (threads of a process share the handle);
/// the flag says the connection was given up.
pub struct SpoolConn {
    end: alloc::sync::Arc<crate::npipe::End>,
    io: crate::sync::Mutex<bool>,
}

impl SpoolConn {
    /// One message, under the lock; false (and the connection given up)
    /// if it did not go whole.
    fn send(&self, broken: &mut bool, kind: u8, data: &[u8]) -> bool {
        if *broken {
            return false;
        }
        let mut m = Vec::with_capacity(5 + data.len());
        m.push(kind);
        m.extend_from_slice(&(data.len() as u32).to_le_bytes());
        m.extend_from_slice(data);
        if self.end.write(&m) != Ok(m.len()) {
            *broken = true;
        }
        !*broken
    }

    /// Output for the job. The spooler gone, the output is dropped, as a
    /// port that went away.
    pub fn write(&self, data: &[u8]) -> usize {
        let mut broken = self.io.lock();
        self.send(&mut broken, SPOOL_DATA, data);
        data.len()
    }

    /// The spooler's job id for this handle (PRT_QUERYJOBHANDLE); the
    /// spooler starts the job if no byte has come yet.
    pub fn job(&self) -> Option<u32> {
        let mut broken = self.io.lock();
        if !self.send(&mut broken, SPOOL_JOB, &[]) {
            return None;
        }
        let mut v = Vec::new();
        while v.len() < 4 {
            match self.end.read(4 - v.len()) {
                Ok((d, _)) if !d.is_empty() => v.extend_from_slice(&d),
                _ => {
                    *broken = true;
                    return None;
                }
            }
        }
        Some(u32::from_le_bytes([v[0], v[1], v[2], v[3]])).filter(|&j| j != 0)
    }
}

/// Connect a printer port opened by the current process to the spooler,
/// None when the output goes to the port itself (no spooler, the port's
/// printer is not spooled, or the spooler opening its own port).
pub fn lpt_spool_open(n: u8) -> Option<alloc::sync::Arc<SpoolConn>> {
    let p = crate::task::sched::current_opt().and_then(|t| t.process())?;
    if crate::npipe::served_by(SPOOL_PIPE, p.pid) {
        return None;
    }
    let end = match crate::npipe::open(SPOOL_PIPE) {
        Ok(e) => e,
        Err(crate::npipe::ERROR_PIPE_BUSY) => {
            // Every instance busy: wait for one.
            if crate::npipe::wait(SPOOL_PIPE, 5000) != 0 {
                return None;
            }
            crate::npipe::open(SPOOL_PIPE).ok()?
        }
        Err(_) => return None,
    };
    // A DOS session's document is its title, other programs' their name.
    let mut prog: alloc::string::String = p.exe.name.rsplit(['\\', '/']).next().unwrap_or("").into();
    if prog.eq_ignore_ascii_case("VDM.EXE") || prog.eq_ignore_ascii_case("VDM") {
        if let Some((_, t)) = crate::session::info(crate::session::current()) {
            prog = t;
        }
    }
    let req = alloc::format!("LPT{}\0{}\0{}\0", n + 1, prog, p.pid);
    end.write(req.as_bytes()).ok()?;
    match end.read(1) {
        Ok((v, _)) if v.first() == Some(&0) => Some(alloc::sync::Arc::new(SpoolConn { end, io: crate::sync::Mutex::new(false) })),
        _ => None,
    }
}

// ---- CLOCK$ ----

fn days_from_1980(y: u16, m: u8, d: u8) -> u32 {
    let mut days = 0;
    for yy in 1980..y {
        days += if yy % 4 == 0 && (yy % 100 != 0 || yy % 400 == 0) { 366 } else { 365 };
    }
    const CUM: [u32; 12] = [0, 31, 59, 90, 120, 151, 181, 212, 243, 273, 304, 334];
    days += CUM[(m.clamp(1, 12) - 1) as usize] + d as u32 - 1;
    if m > 2 && y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) {
        days += 1;
    }
    days
}

/// The clock record.
pub fn clock_read() -> Vec<u8> {
    let t = crate::rtc::now();
    let days = days_from_1980(t.year, t.month, t.day) as u16;
    let mut v = days.to_le_bytes().to_vec();
    v.extend_from_slice(&[t.minute, t.hour, 0, t.second]);
    v
}

/// Set the clock from a clock record.
pub fn clock_write(b: &[u8]) -> Result<(), u32> {
    if b.len() < 6 || b[2] > 59 || b[3] > 23 || b[5] > 59 {
        return Err(err::INVALID_DATA);
    }
    let mut days = u16::from_le_bytes([b[0], b[1]]) as u32;
    let mut y = 1980u16;
    loop {
        let n = if y % 4 == 0 && (y % 100 != 0 || y % 400 == 0) { 366 } else { 365 };
        if days < n {
            break;
        }
        days -= n;
        y += 1;
    }
    let mut m = 1u8;
    while m < 12 && days_from_1980(y, m + 1, 1) - days_from_1980(y, 1, 1) <= days {
        m += 1;
    }
    let d = (days - (days_from_1980(y, m, 1) - days_from_1980(y, 1, 1)) + 1) as u8;
    let t = crate::rtc::DateTime { year: y, month: m, day: d, hour: b[3], minute: b[2], second: b[5], weekday: crate::rtc::weekday(y, m, d) };
    crate::rtc::set(&t, 0);
    Ok(())
}

// ---- RANDOM$ ----

fn has_rdrand() -> bool {
    crate::arch::cpuid(1, 0).2 & (1 << 30) != 0
}

/// One RDRAND value (retried a few times while the DRNG is exhausted).
fn rdrand() -> Option<u64> {
    for _ in 0..10 {
        let (v, ok): (u64, u8);
        unsafe { core::arch::asm!("rdrand {0}", "setc {1}", out(reg) v, out(reg_byte) ok, options(nomem, nostack)) };
        if ok != 0 {
            return Some(v);
        }
    }
    None
}

/// Whether RANDOM$ has a source: a module's (virtio-rng, VIORNG.KMD), or
/// the CPU's RDRAND.
pub fn random_present() -> bool {
    crate::ddk::entropy::present() || has_rdrand()
}

/// Kernel entropy: `buf` filled from the module sources, the rest from
/// RDRAND.
/// Returns how many bytes could be produced.
pub fn random_fill(buf: &mut [u8]) -> usize {
    let mut n = crate::ddk::entropy::fill(buf);
    if n < buf.len() && has_rdrand() {
        while n < buf.len() {
            let Some(v) = rdrand() else { break };
            let b = v.to_le_bytes();
            let k = (buf.len() - n).min(8);
            buf[n..n + k].copy_from_slice(&b[..k]);
            n += k;
        }
    }
    n
}

/// DosRead from RANDOM$.
pub fn random_read(len: usize) -> Vec<u8> {
    let mut v = alloc::vec![0u8; len.min(64 * 1024)];
    let n = random_fill(&mut v);
    v.truncate(n);
    v
}

// ---- Dispatch for file handles ----

use crate::fs::CharDev;

/// DosRead from a character device.
pub fn read(d: CharDev, len: usize) -> Vec<u8> {
    match d {
        CharDev::Com(n) => com_read(n as usize, len),
        CharDev::Random => random_read(len),
        CharDev::VioPort(k) => crate::drivers::virtio::console::read(k, len),
        _ => Vec::new(),
    }
}

/// DosWrite to a character device; returns the bytes written.
pub fn write(d: CharDev, data: &[u8]) -> usize {
    match d {
        CharDev::Com(n) => com_write(n as usize, data),
        CharDev::Lpt(n) => lpt_write(n as usize, data),
        CharDev::VioPort(k) => crate::drivers::virtio::console::write(k, data),
        CharDev::Random => 0,
        _ => data.len(),
    }
}
