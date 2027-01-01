//! The touchpads of laptops as a loadable module, `I2CHID.KMD`
//! (docs/MODULES.md): HID devices on an I2C bus of the chipset, which ACPI
//! lists (`PNP0C50`). `crates/i2chid` has the protocol and the controller
//! (Synopsys DesignWare, in Intel's and AMD's chipsets), `crates/hidreport`
//! the reports.
//!
//! A precision touchpad sends mouse reports until it is told otherwise, and
//! those are used, as with a Surface's Type Cover. There are no interrupts
//! (they come by way of a GPIO controller, which rs2 does not drive): a thread
//! for each device asks it every 8 ms, every 20 ms when it has been still for
//! some seconds.
//!
//! Arguments: `log` writes the report descriptor and the first 200 reports to
//! the kernel log.

#![no_std]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;
use core::fmt::Write;
use core::sync::atomic::{AtomicBool, Ordering};

use i2chid::{Controller, Hid, Host, Timing};
use rs2_ddk::{I2cHidInfo, PciDevice, input, log, pci, thread, time};

rs2_ddk::module! {
    name: "I2C touchpads",
    init: init,
    exit: exit,
}

static LOG: AtomicBool = AtomicBool::new(false);

fn init(args: &str) -> bool {
    LOG.store(args.split_whitespace().any(|a| a.eq_ignore_ascii_case("log")), Ordering::Relaxed);
    thread::spawn("i2chid", || {
        let mut n = 0;
        while let Some(d) = rs2_ddk::acpi::i2c_hid(n) {
            n += 1;
            thread::spawn("i2chid", move || device(&d));
        }
        if n == 0 {
            log!("i2chid: no HID device on an I2C bus");
        }
    })
}

/// (The threads end by themselves when asked to.)
fn exit() {}

struct Regs(*mut u8);

impl Host for Regs {
    fn read(&self, reg: u32) -> u32 {
        unsafe { (self.0.add(reg as usize) as *const u32).read_volatile() }
    }
    fn write(&self, reg: u32, v: u32) {
        unsafe { (self.0.add(reg as usize) as *mut u32).write_volatile(v) }
    }
    fn now(&self) -> u64 {
        time::uptime_ms()
    }
    fn pause(&self) {
        time::sleep_ms(1);
    }
}

// Intel's wrapper around the controller (LPSS): resets, and what it is.
const LPSS_RESETS: u32 = 0x204;
const LPSS_CAPS: u32 = 0x2fc;

fn text(b: &[u8; 16]) -> &str {
    let n = b.iter().position(|&c| c == 0).unwrap_or(16);
    core::str::from_utf8(&b[..n]).unwrap_or("?")
}

fn hex(b: &[u8]) -> String {
    let mut s = String::new();
    for v in b {
        let _ = write!(s, "{v:02x} ");
    }
    s
}

/// The controller's registers, out of reset, and its clock in kHz.
fn registers(d: &I2cHidInfo) -> Option<(Regs, u32)> {
    if d.mmio != 0 {
        // AMD's (AMDI0010, AMDI0019: 150 MHz; AMD0010: 133 MHz).
        let khz = if text(&d.controller) == "AMD0010" { 133_333 } else { 150_000 };
        return Some((Regs(rs2_ddk::mmio_map(d.mmio, 0x1000)), khz));
    }
    let p = pci::Device(PciDevice { bus: d.bus, dev: d.dev, func: d.func, irq: 0xff, vendor: 0, device: 0, class: 0, subclass: 0, progif: 0, _reserved: 0 });
    let id = p.read(0);
    if id as u16 != 0x8086 {
        log!("i2chid: {}: {id:08x} is not a controller of Intel's", p.bdf());
        return None;
    }
    // Out of D3.
    if let Some(pm) = p.find_cap(1) {
        let v = p.read16(pm + 4);
        if v & 3 != 0 {
            p.write16(pm + 4, v & !3);
            time::sleep_ms(10);
        }
    }
    let bar = p.bar(0);
    if bar == 0 || p.read(0x10) & 1 != 0 {
        log!("i2chid: {}: no registers (BAR0 {bar:#x})", p.bdf());
        return None;
    }
    p.enable();
    let r = Regs(rs2_ddk::mmio_map(bar, 0x1000));
    // The function and its DMA engine: into reset and out of it.
    r.write(LPSS_RESETS, 0);
    r.write(LPSS_RESETS, 7);
    time::sleep_ms(1);
    log!("i2chid: {} [{:04x}]: registers at {bar:#x}, LPSS {:#x}", p.bdf(), id >> 16, r.read(LPSS_CAPS));
    Some((r, 133_333))
}

/// Devices on one bus take turns (the threads sleep meanwhile).
static BUSY: rs2_ddk::mutex::Mutex<()> = rs2_ddk::mutex::Mutex::new(());

fn device(d: &I2cHidInfo) {
    let name = text(&d.hid);
    let guard = BUSY.lock();
    let Some((regs, khz)) = registers(d) else { return };
    let mut t = Timing::of(d.speed, khz, 171, 208, 42);
    if d.high != 0 && d.low != 0 {
        (t.high, t.low) = (d.high, d.low);
        if d.sda_hold != 0 {
            t.sda_hold = d.sda_hold;
        }
    }
    let bus = match Controller::new(regs, t) {
        Ok(b) => b,
        Err(e) => {
            log!("i2chid: {name}: {e:?}");
            return;
        }
    };
    let hid = match Hid::open(&bus, d.addr, d.desc_reg) {
        Ok(h) => h,
        Err(e) => {
            log!("i2chid: {name} at {:#x}: {e:?} (timing {t:?}, FIFOs {:?})", d.addr, bus.depths());
            return;
        }
    };
    let desc = match hid.start() {
        Ok(r) => r,
        Err(e) => {
            log!("i2chid: {name} {:?}: {e:?}", hid.desc);
            return;
        }
    };
    drop(guard);
    let logging = LOG.load(Ordering::Relaxed);
    if logging {
        for (i, l) in desc.chunks(32).enumerate() {
            log!("i2chid: {name} {:03x}: {}", i * 32, hex(l));
        }
    }
    let found = hidreport::parse(&desc);
    // A very wide touch screen is a laptop's second one, below the main
    // one: its touches are for the part of the desktop that is there.
    let second = found.touch.is_some_and(|t| (t.x.max - t.x.min) > (t.y.max - t.y.min).saturating_mul(5) / 2);
    let touch = found.touch;
    let mouse = touch.or(found.mouse);
    log!(
        "i2chid: {name} {:04x}:{:04x} at {:#x}, reports of {} bytes: {}",
        hid.desc.vendor,
        hid.desc.product,
        d.addr,
        hid.desc.max_input,
        match &mouse {
            _ if second => "the touch screen of a second display",
            Some(_) if touch.is_some() => "a touch screen",
            Some(m) if m.wheel.is_some() => "a mouse with a wheel",
            Some(_) => "a mouse without a wheel",
            None => "no mouse",
        }
    );
    let handle = match (&mouse, logging) {
        (Some(_), _) => input::register(Pad, rs2_ddk::INPUT_POINTER),
        (None, true) => None,
        (None, false) => {
            let _ = hid.power(false);
            return;
        }
    };
    let mut buf = Vec::new();
    let mut left = if logging { 200 } else { 0 };
    let mut active = time::uptime_ms();
    let mut errors = 0;
    while !thread::stopping() {
        let still = time::uptime_ms() - active > 3000;
        time::sleep_ms(if still { 20 } else { 8 });
        let r = {
            let _g = BUSY.lock();
            hid.input(&mut buf)
        };
        let r = match r {
            Ok(r) => {
                errors = 0;
                r
            }
            Err(e) => {
                errors += 1;
                if errors == 1 || errors == 100 {
                    log!("i2chid: {name}: {e:?}{}", if errors == 100 { ", given up" } else { "" });
                }
                if errors == 100 {
                    break;
                }
                continue;
            }
        };
        if r.is_empty() {
            continue;
        }
        active = time::uptime_ms();
        if left > 0 {
            left -= 1;
            log!("i2chid: {name}: {}", hex(r));
        }
        let (Some(m), Some(h)) = (&mouse, &handle) else { continue };
        let Some(p) = m.payload(r) else { continue };
        let (Some(x), Some(y)) = (m.x.read(p), m.y.read(p)) else { continue };
        if m.x.relative {
            h.pointer(m.buttons(p), x, y);
        } else {
            let at = |f: &hidreport::Field, v: i32| ((v - f.min).max(0) as u32, (f.max - f.min).max(1) as u32);
            let ((x, mx), (y, my)) = (at(&m.x, x), at(&m.y, y));
            if touch.is_some() {
                h.pointer_screen(second as u32, m.buttons(p), x, y, mx, my);
            } else {
                h.pointer_abs(m.buttons(p), x, y, mx, my);
            }
        }
        let turn = |f: Option<hidreport::Field>| f.filter(|f| f.relative).and_then(|f| f.read(p)).unwrap_or(0);
        let (v, w) = (turn(m.wheel), turn(m.pan));
        if (v, w) != (0, 0) {
            h.wheel(v, w);
        }
    }
    let _g = BUSY.lock();
    let _ = hid.power(false);
}

struct Pad;
impl input::Device for Pad {}
