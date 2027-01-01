//! HID over I2C (Microsoft's "HID over I2C Protocol Specification" 1.0), by
//! which laptops connect touchpads and touch screens, on the I2C controllers
//! of Intel and AMD chipsets (Synopsys DesignWare), without interrupts.
//!
//! [`acpi`] reads what ACPI says of such a device, [`Controller`] is the
//! controller, [`Hid`] the device's protocol.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

pub mod acpi;

use alloc::vec;
use alloc::vec::Vec;

/// The controller's registers, and time.
pub trait Host {
    fn read(&self, reg: u32) -> u32;
    fn write(&self, reg: u32, v: u32);
    /// Milliseconds, from any start.
    fn now(&self) -> u64;
    /// Let about a millisecond go by.
    fn pause(&self);
}

const CON: u32 = 0x00;
const TAR: u32 = 0x04;
const DATA_CMD: u32 = 0x10;
const SS_HCNT: u32 = 0x14;
const SS_LCNT: u32 = 0x18;
const FS_HCNT: u32 = 0x1c;
const FS_LCNT: u32 = 0x20;
const INTR_MASK: u32 = 0x30;
const RAW_INTR: u32 = 0x34;
const RX_TL: u32 = 0x38;
const TX_TL: u32 = 0x3c;
const CLR_INTR: u32 = 0x40;
const CLR_TX_ABRT: u32 = 0x54;
const ENABLE: u32 = 0x6c;
const STATUS: u32 = 0x70;
const TXFLR: u32 = 0x74;
const RXFLR: u32 = 0x78;
const SDA_HOLD: u32 = 0x7c;
const TX_ABRT_SOURCE: u32 = 0x80;
const ENABLE_STATUS: u32 = 0x9c;
const COMP_PARAM_1: u32 = 0xf4;
const COMP_TYPE: u32 = 0xfc;

/// What COMP_TYPE reads on these controllers ("DW" and a number).
const DESIGNWARE: u32 = 0x4457_0140;

const CMD_READ: u32 = 1 << 8;
const CMD_STOP: u32 = 1 << 9;
const CMD_RESTART: u32 = 1 << 10;
const RAW_TX_ABRT: u32 = 1 << 6;
const STATUS_MASTER_BUSY: u32 = 1 << 5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Error {
    /// The registers are not a DesignWare controller's (what was read).
    NotDesignWare(u32),
    /// The controller stopped the transfer (TX_ABRT_SOURCE): bit 0, nobody
    /// answers at the address.
    Abort(u32),
    Timeout,
    /// The device's descriptor makes no sense.
    Descriptor,
}

pub type Result<T> = core::result::Result<T, Error>;

/// The bus's timing, in the controller's clock cycles.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Timing {
    pub fast: bool,
    pub high: u16,
    pub low: u16,
    pub sda_hold: u32,
}

impl Timing {
    /// For `speed` bits a second with a clock of `khz`, from the I2C
    /// specification's times and the edges' (`fall_sda`, `fall_scl`, ns).
    pub fn of(speed: u32, khz: u32, fall_sda: u32, fall_scl: u32, hold: u32) -> Timing {
        let fast = speed == 0 || speed > 100_000;
        let (high, low) = if fast { (600, 1300) } else { (4000, 4700) };
        let cycles = |ns: u32| ((khz as u64 * ns as u64 + 500_000) / 1_000_000) as u32;
        Timing {
            fast,
            high: cycles(high + fall_sda).saturating_sub(3).clamp(6, 0xffff) as u16,
            low: cycles(low + fall_scl).saturating_sub(1).clamp(8, 0xffff) as u16,
            sda_hold: cycles(hold).max(1),
        }
    }
}

pub struct Controller<H> {
    pub host: H,
    timing: Timing,
    tx_depth: usize,
    rx_depth: usize,
}

impl<H: Host> Controller<H> {
    pub fn new(host: H, timing: Timing) -> Result<Self> {
        let kind = host.read(COMP_TYPE);
        if kind != DESIGNWARE {
            return Err(Error::NotDesignWare(kind));
        }
        let p = host.read(COMP_PARAM_1);
        let depth = |v: u32| (v & 0xff) as usize + 1;
        // (Zero where the parameters were not built in: then the smallest.)
        let (tx_depth, rx_depth) = if p == 0 { (8, 8) } else { (depth(p >> 16), depth(p >> 8)) };
        Ok(Controller { host, timing, tx_depth, rx_depth })
    }

    pub fn depths(&self) -> (usize, usize) {
        (self.tx_depth, self.rx_depth)
    }

    fn enable(&self, on: bool) -> Result<()> {
        self.host.write(ENABLE, on as u32);
        let t = self.host.now();
        while self.host.read(ENABLE_STATUS) & 1 != on as u32 {
            if self.host.now() - t > 50 {
                return Err(Error::Timeout);
            }
            self.host.pause();
        }
        Ok(())
    }

    /// Write `w` to the device at `addr`, then read `r.len()` bytes from it,
    /// in one transaction.
    pub fn transfer(&self, addr: u16, w: &[u8], r: &mut [u8]) -> Result<()> {
        let h = &self.host;
        self.enable(false)?;
        // Master, no slave, restarts allowed; the speed.
        h.write(CON, 1 | if self.timing.fast { 2 << 1 } else { 1 << 1 } | 1 << 5 | 1 << 6);
        let (high, low) = if self.timing.fast { (FS_HCNT, FS_LCNT) } else { (SS_HCNT, SS_LCNT) };
        h.write(high, self.timing.high as u32);
        h.write(low, self.timing.low as u32);
        h.write(SDA_HOLD, self.timing.sda_hold & 0xffff | 1 << 16);
        h.write(RX_TL, 0);
        h.write(TX_TL, 0);
        h.write(TAR, addr as u32);
        h.write(INTR_MASK, 0);
        h.read(CLR_INTR);
        self.enable(true)?;
        let out = self.run(w, r);
        let _ = self.enable(false);
        out
    }

    fn run(&self, w: &[u8], r: &mut [u8]) -> Result<()> {
        let h = &self.host;
        let all = w.len() + r.len();
        let (mut sent, mut got) = (0, 0);
        let mut t = h.now();
        loop {
            let before = (sent, got);
            let mut room = self.tx_depth.saturating_sub(h.read(TXFLR) as usize);
            while sent < all && room > 0 {
                // No more reads on their way than the FIFO takes.
                let reading = sent >= w.len();
                if reading && sent - w.len() - got >= self.rx_depth {
                    break;
                }
                let mut c = if reading { CMD_READ } else { w[sent] as u32 };
                if reading && sent == w.len() && !w.is_empty() {
                    c |= CMD_RESTART;
                }
                if sent + 1 == all {
                    c |= CMD_STOP;
                }
                h.write(DATA_CMD, c);
                sent += 1;
                room -= 1;
            }
            if h.read(RAW_INTR) & RAW_TX_ABRT != 0 {
                let why = h.read(TX_ABRT_SOURCE);
                h.read(CLR_TX_ABRT);
                return Err(Error::Abort(why));
            }
            for _ in 0..h.read(RXFLR) {
                let b = h.read(DATA_CMD) as u8;
                if got < r.len() {
                    r[got] = b;
                    got += 1;
                }
            }
            if sent == all && got == r.len() && h.read(TXFLR) == 0 && h.read(STATUS) & STATUS_MASTER_BUSY == 0 {
                // (An abort of the last byte written comes at the end.)
                if h.read(RAW_INTR) & RAW_TX_ABRT != 0 {
                    continue;
                }
                return Ok(());
            }
            if before != (sent, got) {
                t = h.now();
            } else if h.now() - t > 100 {
                return Err(Error::Timeout);
            }
            h.pause();
        }
    }
}

/// The HID descriptor.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Descriptor {
    pub report_len: u16,
    pub report_reg: u16,
    pub input_reg: u16,
    pub max_input: u16,
    pub output_reg: u16,
    pub max_output: u16,
    pub command_reg: u16,
    pub data_reg: u16,
    pub vendor: u16,
    pub product: u16,
    pub version: u16,
}

impl Descriptor {
    pub fn parse(b: &[u8]) -> Option<Descriptor> {
        let w = |i: usize| b.get(i * 2..i * 2 + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
        // Its length, and version 1.0 of the protocol.
        if w(0)? < 26 || w(1)? != 0x0100 {
            return None;
        }
        let d = Descriptor {
            report_len: w(2)?,
            report_reg: w(3)?,
            input_reg: w(4)?,
            max_input: w(5)?,
            output_reg: w(6)?,
            max_output: w(7)?,
            command_reg: w(8)?,
            data_reg: w(9)?,
            vendor: w(10)?,
            product: w(11)?,
            version: w(12)?,
        };
        (d.report_len != 0 && d.max_input > 2).then_some(d)
    }
}

const RESET: u8 = 1;
const GET_REPORT: u8 = 2;
const SET_REPORT: u8 = 3;
const SET_POWER: u8 = 8;
const FEATURE: u8 = 3;

/// One device.
pub struct Hid<'a, H> {
    pub bus: &'a Controller<H>,
    pub addr: u16,
    pub desc: Descriptor,
}

impl<'a, H: Host> Hid<'a, H> {
    /// Find the device: its descriptor is at register `reg`.
    pub fn open(bus: &'a Controller<H>, addr: u16, reg: u16) -> Result<Self> {
        let mut b = [0u8; 30];
        let mut r = Ok(());
        // (One that sleeps may miss the first transfers.)
        for _ in 0..5 {
            r = bus.transfer(addr, &reg.to_le_bytes(), &mut b);
            if r.is_ok() {
                break;
            }
            for _ in 0..10 {
                bus.host.pause();
            }
        }
        r?;
        let desc = Descriptor::parse(&b).ok_or(Error::Descriptor)?;
        Ok(Hid { bus, addr, desc })
    }

    /// Switch it on and reset it, and read its report descriptor.
    pub fn start(&self) -> Result<Vec<u8>> {
        self.power(true)?;
        self.command(0, RESET, &[])?;
        // It says that the reset is over with an empty report.
        let t = self.bus.host.now();
        while self.bus.host.now() - t < 1000 {
            let mut b = [0xffu8; 2];
            if self.bus.transfer(self.addr, &[], &mut b).is_ok() && b == [0, 0] {
                break;
            }
            for _ in 0..10 {
                self.bus.host.pause();
            }
        }
        let mut d = vec![0u8; self.desc.report_len as usize];
        self.bus.transfer(self.addr, &self.desc.report_reg.to_le_bytes(), &mut d)?;
        self.power(true)?;
        Ok(d)
    }

    pub fn power(&self, on: bool) -> Result<()> {
        self.command(!on as u8, SET_POWER, &[])
    }

    /// Command `op`, whose first byte is `low`, and what follows it.
    fn command(&self, low: u8, op: u8, more: &[u8]) -> Result<()> {
        let mut w = self.desc.command_reg.to_le_bytes().to_vec();
        w.extend([low, op]);
        w.extend(more);
        self.bus.transfer(self.addr, &w, &mut [])
    }

    /// Kind and ID of a report as a command has them: (first byte, the third
    /// byte for IDs from 15 on).
    fn report_id(kind: u8, id: u8) -> (u8, Option<u8>) {
        if id < 15 { (kind << 4 | id, None) } else { (kind << 4 | 15, Some(id)) }
    }

    /// Set feature report `id` to `data` (without the ID).
    pub fn set_feature(&self, id: u8, data: &[u8]) -> Result<()> {
        let (low, third) = Self::report_id(FEATURE, id);
        let mut w: Vec<u8> = third.into_iter().collect();
        w.extend(self.desc.data_reg.to_le_bytes());
        w.extend((data.len() as u16 + 2 + (id != 0) as u16).to_le_bytes());
        if id != 0 {
            w.push(id);
        }
        w.extend(data);
        self.command(low, SET_REPORT, &w)
    }

    /// Feature report `id`, `len` bytes of it (without the ID).
    pub fn feature(&self, id: u8, len: usize) -> Result<Vec<u8>> {
        let (low, third) = Self::report_id(FEATURE, id);
        let mut w = self.desc.command_reg.to_le_bytes().to_vec();
        w.extend([low, GET_REPORT]);
        w.extend(third);
        w.extend(self.desc.data_reg.to_le_bytes());
        let skip = 2 + (id != 0) as usize;
        let mut b = vec![0u8; len + skip];
        self.bus.transfer(self.addr, &w, &mut b)?;
        Ok(b.split_off(skip))
    }

    /// The report that waits, with its ID in front if the device has IDs;
    /// empty when there is none. `buf` keeps the memory between calls.
    pub fn input<'b>(&self, buf: &'b mut Vec<u8>) -> Result<&'b [u8]> {
        buf.clear();
        buf.resize(self.desc.max_input as usize, 0);
        self.bus.transfer(self.addr, &[], buf)?;
        let n = u16::from_le_bytes([buf[0], buf[1]]) as usize;
        // (All ones: nobody drives the bus.)
        Ok(if (3..=buf.len()).contains(&n) { &buf[2..n] } else { &[] })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::VecDeque;

    /// A controller with one device at 0x15, as the two specifications say.
    #[derive(Default)]
    struct Sim {
        on: bool,
        tar: u32,
        now: u64,
        rx: VecDeque<u8>,
        /// The transaction going on: bytes written, then the answer.
        written: Vec<u8>,
        answer: Option<VecDeque<u8>>,
        abort: bool,
        deepest: usize,
        awake: bool,
        reports: VecDeque<Vec<u8>>,
        feature: Vec<u8>,
        log: Vec<String>,
    }

    const REPORT_DESC: [u8; 200] = [0x5a; 200];

    impl Sim {
        fn answer(&mut self) -> VecDeque<u8> {
            let w = std::mem::take(&mut self.written);
            match w[..] {
                [] => {
                    let mut r = self.reports.pop_front().unwrap_or(vec![0, 0]);
                    r.resize(64, 0);
                    r.into()
                }
                [0x20, 0] => {
                    let mut d = Vec::new();
                    for v in [30u16, 0x100, 200, 0x21, 0x24, 40, 0x25, 0, 0x22, 0x23, 0x4f3, 0x3157, 1, 0, 0] {
                        d.extend(v.to_le_bytes());
                    }
                    d.into()
                }
                [0x21, 0] => REPORT_DESC.to_vec().into(),
                [0x22, 0, 0x33, 2, 0x23, 0] => vec![5, 0, 3, self.feature[0], 9].into(),
                _ => panic!("read after {w:x?}"),
            }
        }

        fn stop(&mut self) {
            let w = std::mem::take(&mut self.written);
            self.answer = None;
            match w[..] {
                [] => {}
                [0x22, 0, 0, 8] => self.awake = true,
                [0x22, 0, 0, 1] => {
                    assert!(self.awake);
                    self.log.push("reset".into());
                    self.reports = [vec![0, 0]].into();
                }
                [0x22, 0, 0x33, 3, 0x23, 0, 4, 0, 3, v] => self.feature = vec![v],
                _ => panic!("wrote {w:x?}"),
            }
        }
    }

    struct H(RefCell<Sim>);

    impl Host for H {
        fn read(&self, reg: u32) -> u32 {
            let mut s = self.0.borrow_mut();
            match reg {
                COMP_TYPE => DESIGNWARE,
                COMP_PARAM_1 => 31 << 16 | 15 << 8,
                ENABLE_STATUS => s.on as u32,
                RAW_INTR => (s.abort as u32) << 6,
                TX_ABRT_SOURCE => 1,
                CLR_TX_ABRT => {
                    s.abort = false;
                    0
                }
                RXFLR => s.rx.len() as u32,
                DATA_CMD => s.rx.pop_front().expect("read an empty FIFO") as u32,
                _ => 0,
            }
        }
        fn write(&self, reg: u32, v: u32) {
            let mut s = self.0.borrow_mut();
            match reg {
                ENABLE => s.on = v != 0,
                TAR => {
                    assert!(!s.on);
                    s.tar = v;
                }
                DATA_CMD => {
                    assert!(s.on);
                    if s.tar != 0x15 {
                        s.abort = true;
                        return;
                    }
                    if v & CMD_READ != 0 {
                        assert_eq!(v & CMD_RESTART != 0, s.answer.is_none() && !s.written.is_empty());
                        if s.answer.is_none() {
                            let a = s.answer();
                            s.answer = Some(a);
                        }
                        let b = s.answer.as_mut().unwrap().pop_front().expect("read too much");
                        s.rx.push_back(b);
                        s.deepest = s.deepest.max(s.rx.len());
                    } else {
                        s.written.push(v as u8);
                    }
                    if v & CMD_STOP != 0 {
                        s.stop();
                    }
                }
                _ => {}
            }
        }
        fn now(&self) -> u64 {
            self.0.borrow().now
        }
        fn pause(&self) {
            self.0.borrow_mut().now += 1;
        }
    }

    fn controller() -> Controller<H> {
        Controller::new(H(RefCell::new(Sim::default())), Timing::of(400_000, 133_333, 171, 208, 42)).unwrap()
    }

    #[test]
    fn timing() {
        let t = Timing::of(400_000, 133_333, 171, 208, 42);
        assert_eq!((t.fast, t.high, t.low, t.sda_hold), (true, 100, 200, 6));
        assert!(!Timing::of(100_000, 133_333, 171, 208, 42).fast);
    }

    #[test]
    fn device() {
        let c = controller();
        assert_eq!(c.depths(), (32, 16));
        let d = Hid::open(&c, 0x15, 0x20).unwrap();
        assert_eq!((d.desc.vendor, d.desc.product, d.desc.max_input), (0x4f3, 0x3157, 40));
        assert_eq!(d.start().unwrap(), REPORT_DESC);
        assert_eq!(c.host.0.borrow().log, ["reset"]);
        // Never more on its way than the FIFO takes.
        assert_eq!(c.host.0.borrow().deepest, 16);
        let mut b = Vec::new();
        assert_eq!(d.input(&mut b).unwrap(), []);
        c.host.0.borrow_mut().reports.push_back(vec![6, 0, 1, 2, 3, 4]);
        assert_eq!(d.input(&mut b).unwrap(), [1, 2, 3, 4]);
        c.host.0.borrow_mut().reports.push_back(vec![0xff; 64]);
        assert_eq!(d.input(&mut b).unwrap(), []);
        d.set_feature(3, &[3]).unwrap();
        assert_eq!(d.feature(3, 2).unwrap(), [3, 9]);
    }

    #[test]
    fn nobody_there() {
        let c = controller();
        assert!(matches!(Hid::open(&c, 0x16, 0x20), Err(Error::Abort(1))));
        assert!(Hid::open(&c, 0x15, 0x20).is_ok());
    }
}
