//! ACPI power sources: the batteries (PNP0C0A control-method batteries)
//! and AC adapters (ACPI0003) of the namespace, read by running their AML
//! ([`aml`]) on a kernel thread of their own, the "acpi" thread.
//!
//! At start-up the thread loads the DSDT and SSDTs into the interpreter,
//! tells the firmware rs2 uses the APIC (`_PIC (1)`), sets up the
//! embedded controller ([`crate::ec`], from the ECDT or the PNP0C09
//! device's `_CRS`), runs `_REG` for the address spaces it can reach and
//! the devices' `_INI`. Then it polls: every five seconds (at once after a
//! `Notify` of the device) `_PSR` of the adapters and `_STA`/`_BST` of the
//! batteries, `_BIX` (else `_BIF`) when a battery appears or its AML says
//! the information changed (Notify 0x81); every half second the EC's
//! pending events, whose `_Qxx` methods it runs as the GPE handler would.
//! The results are kept in [`status`] for `APM$` (category 0xC function
//! 0x60) and the Power object: nothing on those paths runs AML.
//!
//! `noaml` on the kernel command line leaves the thread out.
//!
//! [`routing`] uses an interpreter of its own, at PCI set-up, for the
//! interrupt routing of firmware whose tables `aml.rs` cannot read.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use aml::{Interp, Obj};

use crate::aml::{Entry, Gsi, Routing};
use crate::sync::SpinLock;

/// One battery as its AML reports it. Capacities are in `unit`s
/// (mWh or mAh); 0xFFFFFFFF is "unknown" as in ACPI.
#[derive(Clone, Debug, Default)]
pub struct Battery {
    pub path: String,
    pub present: bool,
    /// mWh (false) or mAh (true).
    pub mah: bool,
    pub design: u32,
    pub full: u32,
    pub warning: u32,
    pub low: u32,
    pub voltage: u32,
    pub model: String,
    /// `_BST` state: bit 0 discharging, 1 charging, 2 critical.
    pub state: u32,
    pub rate: u32,
    pub remaining: u32,
}

const UNKNOWN: u32 = 0xffff_ffff;

impl Battery {
    /// Charge in percent of the last full charge.
    pub fn percent(&self) -> Option<u32> {
        let full = if self.full != 0 && self.full != UNKNOWN { self.full } else { self.design };
        if !self.present || full == 0 || full == UNKNOWN || self.remaining == UNKNOWN {
            return None;
        }
        Some((self.remaining as u64 * 100 / full as u64).min(100) as u32)
    }

    pub fn charging(&self) -> bool {
        self.state & 2 != 0
    }

    pub fn discharging(&self) -> bool {
        self.state & 1 != 0
    }

    /// Minutes left on battery (discharging with a known rate).
    pub fn minutes_left(&self) -> Option<u32> {
        if !self.present || !self.discharging() || self.rate == 0 || self.rate == UNKNOWN || self.remaining == UNKNOWN {
            return None;
        }
        Some((self.remaining as u64 * 60 / self.rate as u64).min(0x7ffe) as u32)
    }

    pub fn critical(&self) -> bool {
        self.state & 4 != 0 || (self.low != UNKNOWN && self.low != 0 && self.remaining != UNKNOWN && self.remaining <= self.low)
    }

    pub fn low(&self) -> bool {
        self.warning != UNKNOWN && self.warning != 0 && self.remaining != UNKNOWN && self.remaining <= self.warning
    }
}

#[derive(Clone, Debug, Default)]
pub struct Status {
    /// Some: the AC adapters' `_PSR` (any on line); None: no adapter.
    pub ac: Option<bool>,
    pub batteries: Vec<Battery>,
}

static STATUS: SpinLock<Option<Status>> = SpinLock::new(None);

/// The power sources as last read; None before the ACPI thread has read
/// them, or without any.
pub fn status() -> Option<Status> {
    STATUS.lock().clone()
}

/// `noacpimode`: the machine's events stay the firmware's.
static KEEP_FIRMWARE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

pub fn start(cmdline: &str) {
    // (Nobody is to wait for what will not come.)
    let none = || *I2C_HID.lock() = Some(Vec::new());
    if cmdline.split_whitespace().any(|w| w == "noaml") {
        crate::println!("acpi: AML interpreter off (noaml), the firmware keeps the power button");
        none();
        return;
    }
    if crate::acpi::info().is_none_or(|i| i.aml.is_empty()) {
        none();
        return;
    }
    KEEP_FIRMWARE.store(cmdline.split_whitespace().any(|w| w == "noacpimode"), core::sync::atomic::Ordering::Relaxed);
    crate::task::kthread::spawn("acpi", run);
}

/// The interpreter's access to the machine.
#[derive(Default)]
struct KHost {
    /// Uncached mappings of the physical pages SystemMemory regions use.
    pages: BTreeMap<u64, u64>,
    messages: u32,
    /// Before threads run: `Sleep` waits without the scheduler.
    early: bool,
}

impl KHost {
    fn mem(&mut self, addr: u64) -> *mut u8 {
        let page = addr & !0xfff;
        let va = *self.pages.entry(page).or_insert_with(|| crate::mm::mmio::map(page, 4096) as u64);
        (va + (addr & 0xfff)) as *mut u8
    }
}

fn pci_parts(addr: u64) -> (u8, u8, u8, u16) {
    ((addr >> 24) as u8, (addr >> 19) as u8 & 0x1f, (addr >> 16) as u8 & 7, addr as u16)
}

impl aml::Host for KHost {
    fn read(&mut self, space: u8, addr: u64, bits: u8) -> Option<u64> {
        use crate::arch::{inb, inl, inw};
        Some(match space {
            aml::space::MEMORY => unsafe {
                let p = self.mem(addr);
                match bits {
                    8 => p.read_volatile() as u64,
                    16 => (p as *mut u16).read_volatile() as u64,
                    32 => (p as *mut u32).read_volatile() as u64,
                    _ => (p as *mut u64).read_volatile(),
                }
            },
            aml::space::IO => unsafe {
                let port = addr as u16;
                match bits {
                    8 => inb(port) as u64,
                    16 => inw(port) as u64,
                    32 => inl(port) as u64,
                    _ => inl(port) as u64 | (inl(port + 4) as u64) << 32,
                }
            },
            aml::space::PCI => {
                let (bus, dev, func, off) = pci_parts(addr);
                if off >= 256 {
                    return Some(u64::MAX >> (64 - bits as u32));
                }
                let mut v = 0u64;
                for i in 0..(bits as u16 / 8) {
                    let o = off + i;
                    let d = crate::drivers::pci::read32(bus, dev, func, (o & !3) as u8);
                    v |= ((d >> ((o & 3) * 8)) as u64 & 0xff) << (8 * i);
                }
                v
            }
            aml::space::EC => {
                let ec = crate::ec::get()?;
                let mut v = 0u64;
                for i in 0..(bits as u64 / 8) {
                    v |= (ec.read((addr + i) as u8)? as u64) << (8 * i);
                }
                v
            }
            _ => return None,
        })
    }

    fn write(&mut self, space: u8, addr: u64, bits: u8, value: u64) -> bool {
        use crate::arch::{outb, outl, outw};
        match space {
            aml::space::MEMORY => unsafe {
                let p = self.mem(addr);
                match bits {
                    8 => p.write_volatile(value as u8),
                    16 => (p as *mut u16).write_volatile(value as u16),
                    32 => (p as *mut u32).write_volatile(value as u32),
                    _ => (p as *mut u64).write_volatile(value),
                }
            },
            aml::space::IO => unsafe {
                let port = addr as u16;
                match bits {
                    8 => outb(port, value as u8),
                    16 => outw(port, value as u16),
                    32 => outl(port, value as u32),
                    _ => {
                        outl(port, value as u32);
                        outl(port + 4, (value >> 32) as u32);
                    }
                }
            },
            aml::space::PCI => {
                let (bus, dev, func, off) = pci_parts(addr);
                if off >= 256 {
                    return true;
                }
                for i in 0..(bits as u16 / 8) {
                    let o = off + i;
                    let a = (o & !3) as u8;
                    let sh = (o & 3) * 8;
                    let d = crate::drivers::pci::read32(bus, dev, func, a);
                    let d = (d & !(0xff << sh)) | (((value >> (8 * i)) as u32 & 0xff) << sh);
                    crate::drivers::pci::write32(bus, dev, func, a, d);
                }
            }
            aml::space::EC => {
                let Some(ec) = crate::ec::get() else { return false };
                for i in 0..(bits as u64 / 8) {
                    if !ec.write((addr + i) as u8, (value >> (8 * i)) as u8) {
                        return false;
                    }
                }
            }
            _ => return false,
        }
        true
    }

    fn sleep_ms(&mut self, ms: u64) {
        if self.early {
            return self.stall_us(ms.min(100) * 1000);
        }
        crate::task::sched::sleep_ms(ms);
    }

    fn stall_us(&mut self, us: u64) {
        if self.early {
            // The clock may stand still yet: about 1 us for each access.
            for _ in 0..us {
                unsafe { crate::arch::inb(0x80) };
            }
            return;
        }
        let end = crate::rtc::mono_scaled(1_000_000) + us;
        while crate::rtc::mono_scaled(1_000_000) < end {
            core::hint::spin_loop();
        }
    }

    fn timer(&mut self) -> u64 {
        crate::rtc::mono_scaled(10_000_000)
    }

    fn debug(&mut self, s: &str) {
        // Firmware can be chatty: the first hundred lines.
        self.messages += 1;
        if self.messages <= 100 {
            crate::println!("{s}");
        }
    }
}

/// An ACPI path as the ECDT gives it ("\\_SB.PCI0.EC0") in the
/// interpreter's form ("_SB_.PCI0.EC0_").
fn interp_path(s: &str) -> String {
    s.trim_start_matches('\\')
        .split('.')
        .filter(|x| !x.is_empty())
        .map(|seg| {
            let mut v: String = seg.chars().take(4).collect();
            while v.len() < 4 {
                v.push('_');
            }
            v
        })
        .collect::<Vec<_>>()
        .join(".")
}

/// The first two I/O ports of a resource template (I/O port and fixed
/// I/O descriptors).
fn io_ports(res: &[u8]) -> Vec<u16> {
    let mut v = Vec::new();
    let mut i = 0;
    while i < res.len() {
        let t = res[i];
        if t & 0x80 == 0 {
            let (kind, len) = ((t >> 3) & 0xf, (t & 7) as usize);
            if kind == 0xf {
                break;
            }
            if kind == 8 && len >= 7 && i + 3 < res.len() {
                v.push(u16::from_le_bytes([res[i + 2], res[i + 3]]));
            } else if kind == 9 && len >= 3 && i + 2 < res.len() {
                v.push(u16::from_le_bytes([res[i + 1], res[i + 2]]));
            }
            i += 1 + len;
        } else {
            if i + 2 >= res.len() {
                break;
            }
            i += 3 + u16::from_le_bytes([res[i + 1], res[i + 2]]) as usize;
        }
    }
    v
}

type Aml = Interp<KHost>;

/// Find and start the embedded controller; returns its device path.
fn setup_ec(it: &mut Aml) -> Option<String> {
    let info = crate::acpi::info()?;
    if let Some(e) = &info.ecdt {
        crate::ec::init(e.data, e.command, e.gpe as u32);
        return Some(interp_path(&e.id));
    }
    for d in it.find_devices("PNP0C09") {
        if it.sta(&d) & 1 == 0 {
            continue;
        }
        let Ok(crs) = it.eval(&format!("{d}._CRS"), vec![]) else { continue };
        let ports = io_ports(&crs.bytes().unwrap_or_default());
        if ports.len() < 2 {
            continue;
        }
        let gpe = it.eval_int(&format!("{d}._GPE"), vec![]).unwrap_or(u64::MAX) as u32;
        crate::ec::init(ports[0], ports[1], gpe);
        return Some(d);
    }
    None
}

/// The PCI interrupt routing, by running each PCI root's and bridge's
/// `_PRT` for APIC mode. At PCI set-up: no thread and no `_INI` has run.
pub fn routing(info: &crate::acpi::Info) -> Routing {
    let mut it: Box<Aml> = Box::new(Interp::new(KHost { early: true, ..Default::default() }, info.dsdt_revision));
    for &(a, n) in &info.aml {
        let block = unsafe { core::slice::from_raw_parts(crate::mm::phys::phys_to_virt(a) as *const u8, n) };
        it.load(block);
    }
    if it.exists("_PIC") {
        let _ = it.eval("_PIC", vec![Obj::Int(1)]);
    }
    let mut buses = BTreeMap::new();
    let mut tables: Vec<(u8, Vec<Entry>)> = Vec::new();
    for dev in it.devices() {
        let prt = format!("{dev}._PRT");
        if !it.exists(&prt) {
            continue;
        }
        let rows = match it.eval(&prt, vec![]) {
            Ok(o) => o.elements().unwrap_or_default(),
            Err(e) => {
                crate::println!("acpi: {prt}: {e:?}");
                continue;
            }
        };
        let Some(bus) = bus_below(&mut it, &dev, &mut buses) else { continue };
        let mut v = Vec::new();
        for row in rows {
            let Some(f) = row.elements() else { continue };
            let (Some(adr), Some(pin)) = (f.first().and_then(Obj::int), f.get(1).and_then(Obj::int)) else { continue };
            let to = match (f.get(2), f.get(3).and_then(Obj::int)) {
                (Some(Obj::Int(0)), Some(gsi)) => Some(Gsi { gsi: gsi as u32, level: true, active_low: true }),
                (Some(Obj::NameRef(link)), _) => link_interrupt(&mut it, link),
                _ => None,
            };
            v.push(Entry { dev: (adr >> 16) as u8, pin: pin as u8, to });
        }
        if !v.is_empty() && !tables.iter().any(|(b, _)| *b == bus) {
            tables.push((bus, v));
        }
    }
    Routing::of(tables)
}

/// The bus below the PCI root or bridge `dev`; None when it is neither or
/// not there.
fn bus_below(it: &mut Aml, dev: &str, known: &mut BTreeMap<String, Option<u8>>) -> Option<u8> {
    if let Some(b) = known.get(dev) {
        return *b;
    }
    let bus = if it.ids(dev).iter().any(|i| i == "PNP0A03" || i == "PNP0A08") {
        Some(it.eval_int(&format!("{dev}._BBN"), vec![]).unwrap_or(0) as u8)
    } else {
        dev.rsplit_once('.').and_then(|(up, _)| {
            let adr = it.eval_int(&format!("{dev}._ADR"), vec![]).ok()?;
            let bus = bus_below(it, up, known)?;
            let read = |r| crate::drivers::pci::read32(bus, (adr >> 16) as u8 & 31, adr as u8 & 7, r);
            if read(0) & 0xffff == 0xffff || read(0x0c) >> 16 & 0x7f != 1 {
                return None;
            }
            Some((read(0x18) >> 8) as u8).filter(|b| *b != 0)
        })
    };
    known.insert(String::from(dev), bus);
    bus
}

/// The interrupt a link device has now (`_CRS`), else the only one it may
/// have (`_PRS`).
fn link_interrupt(it: &mut Aml, link: &str) -> Option<Gsi> {
    // A package may name a device defined after it: the path is then the
    // package's scope, and the device in one of those above.
    let (scope, name) = link.rsplit_once('.').unwrap_or(("", link));
    let mut scope = Some(scope);
    let link = loop {
        let up = scope?;
        let path = if up.is_empty() { String::from(name) } else { format!("{up}.{name}") };
        if it.exists(&path) {
            break path;
        }
        scope = if up.is_empty() { None } else { Some(up.rsplit_once('.').map_or("", |(u, _)| u)) };
    };
    let mut res = |n: &str| it.eval(&format!("{link}.{n}"), vec![]).ok().and_then(|o| o.bytes());
    let now = res("_CRS").and_then(|b| crate::aml::interrupt_of(&b)).filter(|g| g.gsi != 0);
    now.or_else(|| res("_PRS").filter(|b| crate::aml::count_interrupts(b) == 1).and_then(|b| crate::aml::interrupt_of(&b)))
}

fn int_at(v: &[Obj], i: usize) -> u32 {
    v.get(i).and_then(|o| o.int()).map_or(UNKNOWN, |n| n as u32)
}

fn read_info(it: &mut Aml, b: &mut Battery) {
    let bix = format!("{}._BIX", b.path);
    let (v, base, model) = if it.exists(&bix) {
        (it.eval(&bix, vec![]).ok().and_then(|o| o.elements()), 1, 16)
    } else {
        (it.eval(&format!("{}._BIF", b.path), vec![]).ok().and_then(|o| o.elements()), 0, 9)
    };
    let Some(v) = v else { return };
    b.mah = int_at(&v, base) == 1;
    b.design = int_at(&v, base + 1);
    b.full = int_at(&v, base + 2);
    b.voltage = int_at(&v, base + 4);
    b.warning = int_at(&v, base + 5);
    b.low = int_at(&v, base + 6);
    b.model = v.get(model).and_then(|o| o.text()).unwrap_or_default();
}

fn read_state(it: &mut Aml, b: &mut Battery) {
    let Some(v) = it.eval(&format!("{}._BST", b.path), vec![]).ok().and_then(|o| o.elements()) else { return };
    b.state = int_at(&v, 0);
    b.rate = int_at(&v, 1);
    b.remaining = int_at(&v, 2);
    if b.voltage == UNKNOWN || int_at(&v, 3) != UNKNOWN {
        b.voltage = int_at(&v, 3);
    }
}

/// The HID devices on I2C buses; None: not looked for yet.
static I2C_HID: SpinLock<Option<Vec<rs2_ddk::I2cHidInfo>>> = SpinLock::new(None);

pub fn i2c_hid() -> Option<Vec<rs2_ddk::I2cHidInfo>> {
    I2C_HID.lock().clone()
}

/// Full power for `dev`: the power resources of its `_PR0`, then `_PS0`.
fn power_up(it: &mut Aml, dev: &str) {
    let needs = format!("{dev}._PR0");
    if it.exists(&needs) {
        for r in it.eval(&needs, vec![]).ok().and_then(|o| o.elements()).unwrap_or_default() {
            if let Obj::NameRef(p) = r {
                if let Err(e) = it.eval(&format!("{p}._ON_"), vec![]) {
                    crate::println!("acpi: {p}._ON_: {e:?}");
                }
            }
        }
    }
    let on = format!("{dev}._PS0");
    if it.exists(&on) {
        if let Err(e) = it.eval(&on, vec![]) {
            crate::println!("acpi: {on}: {e:?}");
        }
    }
}

/// Give the PCI function `at` (`path` in ACPI) an address for its registers
/// where the firmware left that to the operating system (Intel laptops' I2C
/// controllers): a free place in the PCI root's memory above 4 GB.
fn give_address(it: &mut Aml, path: &str, at: (u8, u8, u8)) {
    use crate::drivers::pci;
    let all = pci::enumerate();
    let Some(d) = all.iter().find(|d| (d.bus, d.dev, d.func) == at) else {
        crate::println!("acpi: {path}: no PCI function {:02x}:{:02x}.{}", at.0, at.1, at.2);
        return;
    };
    // Awake first: waking up may clear the address.
    if let Some(pm) = d.find_cap(1) {
        let v = d.read16(pm + 4);
        if v & 3 != 0 {
            d.write16(pm + 4, v & !3);
            crate::task::sched::sleep_ms(10);
        }
    }
    let low = d.read(0x10);
    // (Only a 64-bit memory address, and only on the root's own bus.)
    if d.bar(0) != 0 || low & 7 != 4 {
        return;
    }
    let mut root = path;
    while let Some((up, _)) = root.rsplit_once('.') {
        root = up;
        if it.ids(root).iter().any(|i| i == "PNP0A03" || i == "PNP0A08") {
            break;
        }
    }
    let crs = it.eval(&format!("{root}._CRS"), vec![]).ok().and_then(|o| o.bytes()).unwrap_or_default();
    let windows = i2chid::acpi::resources(&crs).windows;
    let mut used = Vec::new();
    for p in &all {
        if p.class == 6 && p.subclass == 4 {
            // A bridge: what it passes on above 4 GB.
            let v = p.read(0x24);
            let base = (p.read(0x28) as u64) << 32 | (v & 0xfff0) as u64 * 0x1_0000;
            let last = (p.read(0x2c) as u64) << 32 | (v >> 16 & 0xfff0) as u64 * 0x1_0000 | 0xf_ffff;
            if base != 0 && base <= last {
                used.push((base, last - base + 1));
            }
            continue;
        }
        let mut n = 0;
        while n < 6 {
            let v = p.read(0x10 + n * 4);
            if v & 7 == 4 {
                // A range is aligned to its size, so that is an upper bound of
                // it; 4 GB is more than anything beside the bridges has.
                let b = p.bar(n);
                if b != 0 {
                    used.push((b, (1u64 << b.trailing_zeros()).min(1 << 32)));
                }
                n += 1;
            }
            n += 1;
        }
    }
    // Its size, with its decoding off.
    let cmd = d.read(4) & 0xffff;
    d.write(4, cmd & !7);
    d.write(0x10, !0);
    let size = (!(d.read(0x10) & !0xf) as u64 + 1).max(0x1000);
    let place = windows.iter().find_map(|&w| i2chid::acpi::free_range(w, &used, size)).filter(|_| size.is_power_of_two() && size <= 1 << 20);
    let a = place.unwrap_or(0);
    d.write(0x10, a as u32);
    d.write(0x14, (a >> 32) as u32);
    d.write(4, cmd);
    match place {
        Some(a) => crate::println!("acpi: {path}: registers ({size:#x} bytes) put at {a:#x}"),
        None => crate::println!("acpi: {path}: no place for its registers ({size:#x} bytes; windows {windows:x?})"),
    }
}

/// Find the touchpads and touch screens on I2C buses (`PNP0C50`), and switch
/// them and their controllers on.
fn find_i2c_hid(it: &mut Aml) -> Vec<rs2_ddk::I2cHidInfo> {
    let mut all = Vec::new();
    for dev in it.find_devices("PNP0C50") {
        // (A laptop's tables list every touchpad it may have been built with.)
        if it.sta(&dev) & 1 == 0 {
            continue;
        }
        let crs = it.eval(&format!("{dev}._CRS"), vec![]).ok().and_then(|o| o.bytes()).unwrap_or_default();
        let res = i2chid::acpi::resources(&crs);
        let Some(bus) = i2chid::acpi::path(&res.controller, &dev, |p| it.exists(p)) else {
            crate::println!("acpi: {dev}: no I2C bus ({:?}, {} bytes of _CRS)", res.controller, crs.len());
            continue;
        };
        let args = vec![Obj::buffer(i2chid::acpi::DSM.to_vec()), Obj::Int(1), Obj::Int(1), Obj::package(vec![])];
        let desc_reg = match it.eval(&format!("{dev}._DSM"), args) {
            Ok(Obj::Int(r)) => r as u16,
            r => {
                crate::println!("acpi: {dev}._DSM: {r:?}");
                continue;
            }
        };
        let mut d = rs2_ddk::I2cHidInfo { speed: res.speed, addr: res.addr, desc_reg, gpio: res.gpio.unwrap_or(0xffff), ..Default::default() };
        let crs = it.eval(&format!("{bus}._CRS"), vec![]).ok().and_then(|o| o.bytes()).unwrap_or_default();
        let adr = it.exists(&format!("{bus}._ADR")).then(|| it.eval_int(&format!("{bus}._ADR"), vec![]).ok()).flatten();
        if let Some(&(base, _)) = i2chid::acpi::resources(&crs).memory.first().filter(|_| adr.is_none()) {
            d.mmio = base;
        } else if let (Some(adr), Some(n)) = (adr, bus.rsplit_once('.').and_then(|(up, _)| bus_below(it, up, &mut BTreeMap::new()))) {
            (d.bus, d.dev, d.func) = (n, (adr >> 16) as u8 & 31, adr as u8 & 7);
        } else {
            crate::println!("acpi: {dev}: {bus} is neither a PCI function nor has registers");
            continue;
        }
        // The controller's timing: a package of high, low and hold.
        let timing = format!("{bus}.{}", if res.speed > 100_000 { "FMCN" } else { "SSCN" });
        if it.exists(&timing) {
            let v: Vec<u64> = it.eval(&timing, vec![]).ok().and_then(|o| o.elements()).unwrap_or_default().iter().filter_map(Obj::int).collect();
            if let [high, low, hold] = v[..] {
                (d.high, d.low, d.sda_hold) = (high as u16, low as u16, hold as u32);
            }
        }
        let text = |s: Option<String>| {
            let mut b = [0u8; 16];
            let s = s.unwrap_or_default();
            let n = s.len().min(15);
            b[..n].copy_from_slice(&s.as_bytes()[..n]);
            b
        };
        d.hid = text(it.ids(&dev).into_iter().next());
        d.controller = text(it.ids(&bus).into_iter().next());
        power_up(it, &bus);
        if d.mmio == 0 {
            give_address(it, &bus, (d.bus, d.dev, d.func));
        }
        power_up(it, &dev);
        crate::println!(
            "acpi: {dev}: HID on {bus} (pci {:02x}:{:02x}.{}, registers {:#x}), address {:#x}, {} bit/s, descriptor {desc_reg:#x}, pin {:#x}, timing {}/{}/{}",
            d.bus, d.dev, d.func, d.mmio, d.addr, d.speed, d.gpio, d.high, d.low, d.sda_hold
        );
        all.push(d);
    }
    all
}

/// Methods to call for somebody who writes a driver ([`try_later`]).
static TRIES: SpinLock<Vec<String>> = SpinLock::new(Vec::new());

/// Have the ACPI thread evaluate `line`, `PATH[,argument...]`, and log what
/// comes back: an argument is a number, or a buffer of 32-bit numbers,
/// `[1;2;3]`.
pub fn try_later(line: &str) {
    TRIES.lock().push(String::from(line));
}

fn try_now(it: &mut Aml, line: &str) {
    let number = |s: &str| s.strip_prefix("0x").map_or_else(|| s.parse().ok(), |h| u64::from_str_radix(h, 16).ok());
    let mut parts = line.split(',');
    let path = parts.next().unwrap_or("");
    let mut args = Vec::new();
    for p in parts {
        let arg = match p.strip_prefix('[').and_then(|p| p.strip_suffix(']')) {
            Some(list) => list.split(';').map(number).collect::<Option<Vec<u64>>>().map(|v| Obj::buffer(v.iter().flat_map(|&x| (x as u32).to_le_bytes()).collect())),
            None => number(p).map(Obj::Int),
        };
        let Some(arg) = arg else {
            crate::println!("acpi: {line}: {p} is not a number");
            return;
        };
        args.push(arg);
    }
    fn show(o: &Obj, out: &mut String) {
        if let Some(v) = o.int() {
            out.push_str(&format!("{v:#x}"));
        } else if let Some(b) = o.bytes() {
            out.push_str(&format!("{b:02x?}"));
        } else if let Obj::NameRef(p) = o {
            out.push_str(p);
        } else if let Some(v) = o.elements() {
            out.push('{');
            for e in &v {
                show(e, out);
                out.push(' ');
            }
            out.push('}');
        } else {
            out.push_str(&o.text().unwrap_or_else(|| String::from("something else")));
        }
    }
    if path == "IDLE" {
        let n = |i: usize| args.get(i).and_then(|a| a.int());
        crate::cpupower::idle_report(n(0), n(1), n(2), n(3));
        return;
    }
    if path == "TABLES" {
        for (s, t) in crate::acpi::info().into_iter().flat_map(|i| &i.tables) {
            let n = unsafe { (crate::mm::phys::phys_to_virt(t + 4) as *const u32).read_unaligned() };
            crate::println!("acpi: table {} at {t:#x}, {n:#x} bytes", s.escape_ascii());
        }
        return;
    }
    if path.ends_with('*') {
        let all: Vec<String> = it.paths().map(|(p, _)| p.clone()).filter(|p| p.contains(path.trim_end_matches('*'))).take(200).collect();
        crate::println!("acpi: {line}: {}", all.join(" "));
        return;
    }
    let mut out = String::new();
    match it.eval(path, args) {
        Ok(o) => show(&o, &mut out),
        Err(e) => out = format!("{e:?}"),
    }
    crate::println!("acpi: {line} = {out}");
}

/// What was asked of the second screen's light: 0 nothing, 1 off, 2 on.
static SECOND_SCREEN: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

/// Have the firmware turn a laptop's second screen's light on or off (the
/// ACPI thread does, within a second).
pub fn second_screen(on: bool) {
    SECOND_SCREEN.store(1 + on as u8, core::sync::atomic::Ordering::Release);
}

/// ASUS's firmware interface: the method behind its WMI GUID
/// 97845ED0-4E6D-11DE-8A39-0800200C9A66 (Linux's asus-wmi).
struct Asus(String);

impl Asus {
    const GUID: [u8; 16] = [0xd0, 0x5e, 0x84, 0x97, 0x6d, 0x4e, 0xde, 0x11, 0x8a, 0x39, 0x08, 0x00, 0x20, 0x0c, 0x9a, 0x66];
    const GET: u32 = 0x5354_5344;
    const SET: u32 = 0x5356_4544;
    const POWER: u32 = 0x0005_0031;
    const LIGHT: u32 = 0x0005_0032;

    fn find(it: &mut Aml) -> Option<Asus> {
        for d in it.find_devices("PNP0C14") {
            let Some(b) = it.eval(&format!("{d}._WDG"), vec![]).ok().and_then(|o| o.bytes()) else { continue };
            // GUID, object ID, instances, flags (2: a method).
            if let Some(g) = b.chunks_exact(20).find(|g| g[..16] == Self::GUID && g[19] & 2 != 0) {
                return Some(Asus(format!("{d}.WM{}{}", g[16] as char, g[17] as char)));
            }
        }
        None
    }

    fn call(&self, it: &mut Aml, what: u32, device: u32, v: u32) -> Option<u32> {
        let args: Vec<u8> = [device, v, 0].iter().flat_map(|x| x.to_le_bytes()).collect();
        match it.eval(&self.0, vec![Obj::Int(0), Obj::Int(what as u64), Obj::buffer(args)]) {
            Ok(o) => o.int().map(|r| r as u32).filter(|&r| r != 0xffff_fffe),
            Err(e) => {
                crate::println!("acpi: {}: {e:?}", self.0);
                None
            }
        }
    }

    /// The light of the second screen. It is turned on by a brightness, and
    /// keeps the one it has if it is on.
    fn light(&self, it: &mut Aml, on: bool) {
        let was = self.call(it, Self::GET, Self::POWER, 0);
        let Some(p) = was.filter(|p| p & 1 << 16 != 0) else {
            crate::println!("acpi: the firmware has no second screen's light ({was:x?})");
            return;
        };
        let bright = self.call(it, Self::GET, Self::LIGHT, 0);
        let done = match (on, p & 1 != 0) {
            (true, false) => self.call(it, Self::SET, Self::LIGHT, 128),
            (false, true) => self.call(it, Self::SET, Self::POWER, 0),
            _ => Some(1),
        };
        let now = self.call(it, Self::GET, Self::POWER, 0);
        crate::println!("acpi: second screen's light {}: was {p:#x} at {bright:x?}, {done:x?}, now {now:x?}", if on { "on" } else { "off" });
    }
}

/// A card in a slot whose power the firmware can cut (`_PR3` of its port).
#[derive(Default)]
struct Card {
    /// What was asked for, and how it is.
    want_off: bool,
    off: bool,
    /// The ACPI thread is at it.
    busy: bool,
    /// Each function's configuration space, from before.
    saved: Vec<(u8, [u32; 64])>,
}

/// By bus number.
static CARDS: SpinLock<BTreeMap<u8, Card>> = SpinLock::new(BTreeMap::new());

/// Have the power of the card on `bus` cut (the ACPI thread does, within a
/// second), or given back: that is waited for, and false if it fails.
pub fn card_power(bus: u8, on: bool) -> bool {
    {
        let mut all = CARDS.lock();
        if !on {
            all.entry(bus).or_default().want_off = true;
            return true;
        }
        match all.get_mut(&bus) {
            Some(c) => c.want_off = false,
            None => return true,
        }
    }
    for _ in 0..100 {
        if CARDS.lock().get(&bus).is_none_or(|c| !c.off && !c.busy) {
            return true;
        }
        crate::task::sched::sleep_ms(50);
    }
    false
}

/// What was asked of the cards' power.
fn cards(it: &mut Aml) {
    loop {
        let (bus, off, saved) = {
            let mut all = CARDS.lock();
            let Some((&bus, c)) = all.iter_mut().find(|(_, c)| c.want_off != c.off) else { return };
            c.busy = true;
            (bus, c.want_off, core::mem::take(&mut c.saved))
        };
        let done = if off { card_off(it, bus) } else { card_on(it, bus, &saved).map(|_| Vec::new()) };
        let mut all = CARDS.lock();
        let Some(c) = all.get_mut(&bus) else { return };
        c.busy = false;
        match done {
            Ok(v) => (c.off, c.saved) = (off, v),
            Err(e) => {
                // Not tried again until somebody asks.
                (c.want_off, c.saved) = (c.off, saved);
                crate::println!("acpi: the card on bus {bus}: its power stays {}: {e}", if off { "on" } else { "off" });
            }
        }
    }
}

/// The power resources of the slot with `bus` behind it: the `_PR3` of a
/// port on the root's own bus.
fn slot_power(it: &mut Aml, bus: u8) -> Result<Vec<String>, &'static str> {
    use crate::drivers::pci;
    let port = (0..32u8).flat_map(|d| (0..8u8).map(move |f| (d, f))).find(|&(d, f)| {
        let class = pci::read32(0, d, f, 8);
        class >> 16 == 0x0604 && pci::read32(0, d, f, 0x18) >> 8 & 0xff == bus as u32
    });
    let (d, f) = port.ok_or("no port on bus 0 leads to it")?;
    let ports: Vec<String> = it.paths().filter_map(|(p, _)| p.strip_suffix("._PR3").map(String::from)).collect();
    let path = ports.into_iter().find(|p| {
        let root = p.rsplit_once('.').is_some_and(|(up, _)| it.ids(up).iter().any(|i| i == "PNP0A03" || i == "PNP0A08"));
        root && it.eval_int(&format!("{p}._ADR"), vec![]).ok() == Some((d as u64) << 16 | f as u64)
    });
    let path = path.ok_or("the firmware cannot cut its port's power")?;
    let list = it.eval(&format!("{path}._PR3"), vec![]).ok().and_then(|o| o.elements()).unwrap_or_default();
    let list: Vec<String> = list.into_iter().filter_map(|o| if let Obj::NameRef(p) = o { Some(p) } else { None }).collect();
    if list.is_empty() { Err("the firmware names no power for its port") } else { Ok(list) }
}

fn card_off(it: &mut Aml, bus: u8) -> Result<Vec<(u8, [u32; 64])>, &'static str> {
    use crate::drivers::pci;
    let power = slot_power(it, bus)?;
    let all: Vec<pci::Device> = pci::enumerate().into_iter().filter(|d| d.bus == bus).collect();
    if all.is_empty() {
        return Err("it is not there");
    }
    // A function that reads or writes memory has a driver.
    if all.iter().any(|d| d.dev != 0 || d.read(4) & 4 != 0) {
        return Err("it is in use");
    }
    let saved = all.iter().map(|d| (d.func, core::array::from_fn(|i| d.read(i as u8 * 4)))).collect();
    for d in &all {
        if let Some(pm) = d.find_cap(1) {
            d.write16(pm + 4, d.read16(pm + 4) | 3);
        }
    }
    crate::task::sched::sleep_ms(10);
    for p in &power {
        it.eval(&format!("{p}._OFF"), vec![]).map_err(|_| "its power resource's _OFF failed")?;
    }
    crate::println!("acpi: the card on bus {bus} ({:04x}:{:04x}) is not used: its power is off ({})", all[0].vendor, all[0].device, power.join(" "));
    Ok(saved)
}

fn card_on(it: &mut Aml, bus: u8, saved: &[(u8, [u32; 64])]) -> Result<(), &'static str> {
    use crate::drivers::pci;
    for p in &slot_power(it, bus)? {
        it.eval(&format!("{p}._ON_"), vec![]).map_err(|_| "its power resource's _ON failed")?;
    }
    crate::task::sched::sleep_ms(100);
    for (func, was) in saved {
        let read = |r: u8| pci::read32(bus, 0, *func, r);
        let mut left = 100;
        while read(0) != was[0] {
            left -= 1;
            if left == 0 {
                return Err("it does not come back");
            }
            crate::task::sched::sleep_ms(10);
        }
        // Its addresses, the PCI Express controls, and the decoding last.
        for r in (0x0c..0x40u8).step_by(4) {
            pci::write32(bus, 0, *func, r, was[r as usize / 4]);
        }
        let mut cap = was[0x34 / 4] as u8 & 0xfc;
        for _ in 0..48 {
            if cap < 0x40 {
                break;
            }
            let v = was[cap as usize / 4];
            if v & 0xff == 0x10 && cap <= 0xd0 {
                for r in [8, 0x10, 0x28] {
                    pci::write32(bus, 0, *func, cap + r, was[(cap + r) as usize / 4] & 0xffff);
                }
            }
            cap = (v >> 8) as u8 & 0xfc;
        }
        pci::write32(bus, 0, *func, 4, was[1] & 0xffff);
    }
    crate::println!("acpi: the card on bus {bus} has its power back");
    Ok(())
}

fn run() {
    let Some(info) = crate::acpi::info() else { return };
    let t0 = crate::rtc::mono_ms();
    let mut it: Box<Aml> = Box::new(Interp::new(KHost::default(), info.dsdt_revision));
    for &(a, n) in &info.aml {
        let block = unsafe { core::slice::from_raw_parts(crate::mm::phys::phys_to_virt(a) as *const u8, n) };
        it.load(block);
    }
    let objects = it.paths().count();
    let ours = !KEEP_FIRMWARE.load(core::sync::atomic::Ordering::Relaxed) && crate::acpi::take_over();
    if it.exists("_PIC") {
        let _ = it.eval("_PIC", vec![Obj::Int(1)]);
    }
    let ec = setup_ec(&mut it);
    for s in [aml::space::MEMORY, aml::space::IO, aml::space::PCI] {
        it.reg(s);
    }
    if ec.is_some() {
        it.reg(aml::space::EC);
    }
    let failed = it.initialize();
    let mut bats: Vec<Battery> =
        it.find_devices("PNP0C0A").into_iter().map(|path| Battery { path, remaining: UNKNOWN, full: UNKNOWN, ..Default::default() }).collect();
    let adapters = it.find_devices("ACPI0003");
    crate::println!(
        "acpi: AML: {objects} objects, {} load errors, {failed} _INI failed, {} battery(ies), {} AC adapter(s), {} ms",
        it.load_errors,
        bats.len(),
        adapters.len(),
        crate::rtc::mono_ms() - t0
    );
    let found = find_i2c_hid(&mut it);
    *I2C_HID.lock() = Some(found);
    let asus = Asus::find(&mut it);
    if let Some(a) = &asus {
        crate::println!("acpi: ASUS's interface: {}", a.0);
    }
    let fixed = ours && crate::acpi::has_power_button();
    let buttons = it.find_devices("PNP0C0C");
    if bats.is_empty() && adapters.is_empty() && ec.is_none() && asus.is_none() && !fixed {
        return;
    }
    let mut next_read = 0u64;
    let mut need_info = true;
    let mut first = true;
    crate::drivers::vmd::idle_links();
    loop {
        // The EC's events: run their _Qxx methods.
        if let (Some(e), Some(path)) = (crate::ec::get(), &ec) {
            for _ in 0..8 {
                if !e.event_pending() {
                    break;
                }
                match e.query() {
                    Some(q) if q != 0 => {
                        let m = format!("{path}._Q{q:02X}");
                        if it.exists(&m) {
                            if let Err(err) = it.eval(&m, vec![]) {
                                crate::println!("acpi: {m}: {err:?}");
                            }
                        }
                    }
                    _ => break,
                }
            }
        }
        match (SECOND_SCREEN.swap(0, core::sync::atomic::Ordering::Acquire), &asus) {
            (0, _) | (_, None) => {}
            (v, Some(a)) => a.light(&mut it, v == 2),
        }
        cards(&mut it);
        let tries = core::mem::take(&mut *TRIES.lock());
        for t in &tries {
            try_now(&mut it, t);
        }
        let mut pressed = fixed && crate::acpi::power_button();
        for (path, v) in it.take_notifications() {
            pressed |= v == 0x80 && buttons.contains(&path);
            if bats.iter().any(|b| b.path == path) || adapters.contains(&path) {
                next_read = 0;
                if v == 0x81 {
                    need_info = true;
                }
            }
        }
        if pressed {
            crate::power::button();
        }
        let now = crate::rtc::mono_ms();
        if now >= next_read {
            next_read = now + 5000;
            let mut st = Status::default();
            if !adapters.is_empty() {
                let mut on = false;
                for a in &adapters {
                    on |= it.eval_int(&format!("{a}._PSR"), vec![]).unwrap_or(0) != 0;
                }
                st.ac = Some(on);
            }
            for b in bats.iter_mut() {
                let present = it.sta(&b.path) & 0x10 != 0;
                if present && (!b.present || need_info) {
                    b.present = true;
                    read_info(&mut it, b);
                }
                b.present = present;
                if present {
                    read_state(&mut it, b);
                }
            }
            need_info = false;
            st.batteries = bats.clone();
            if first {
                first = false;
                for b in &st.batteries {
                    crate::println!(
                        "acpi: battery {}: {}, {}%{}{}",
                        b.path,
                        if b.present { b.model.as_str() } else { "absent" },
                        b.percent().unwrap_or(0),
                        if b.charging() { ", charging" } else { "" },
                        if b.discharging() { ", discharging" } else { "" }
                    );
                }
                if let Some(on) = st.ac {
                    crate::println!("acpi: AC adapter {}", if on { "on line" } else { "off line" });
                }
            }
            *STATUS.lock() = Some(st);
        }
        crate::task::sched::sleep_ms(if ec.is_some() || fixed { 500 } else { 1000 });
    }
}
