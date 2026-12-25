//! virtio-input as a loadable module, `VIOINPUT.KMD` (docs/MODULES.md):
//! keyboards, mice, tablets (absolute pointing devices) and touch screens
//! (multitouch devices: QEMU's virtio-multitouch-pci), PCI 1af4:1052.
//!
//! The device sends Linux evdev events (type, code, value) on its event
//! queue, which is kept full of 8-byte buffers and drained from its
//! interrupt (MSI-X, else INTx) and from the module's thread, which polls
//! every 10 ms when there is no interrupt and every 100 ms as a safety net
//! when there is. Key events become set-1 scan codes, as USB keyboards
//! send; relative motion and absolute positions (tablets: exact pointer
//! placement in a VM, without grabbing the host mouse) go to the DDK's
//! input class, scaled by the axis ranges the device reports (ABS_INFO).
//! Motion and buttons are collected until SYN_REPORT, so one report is one
//! pointer event. The status queue (LEDs) is not used.
//!
//! A touch screen's first contact (slot 0: ABS_MT_SLOT, ABS_MT_TRACKING_ID
//! -1 when the finger lifts, ABS_MT_POSITION_X/Y, ABS_MT_PRESSURE or
//! ABS_PRESSURE when the device measures it; BTN_TOUCH for single-touch
//! panels) goes to the kernel's touch layer (`ddk_input_touch`, DDK 2.3),
//! which calibrates it and makes pointer motion and button 1 of it.
//!
//! A device is started (DRIVER_OK) by the module's thread, which runs once
//! the kernel starts module threads, after the PS/2 devices are enabled:
//! QEMU sends pointer events to the pointing device activated last, and
//! only routes the host's absolute pointer to a tablet if that is the one.
//!
//! The transport is the DDK's module-side virtio library
//! (`rs2_ddk::virtio`); the kernel's own virtio driver no longer takes
//! input devices.

#![no_std]

extern crate alloc;

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use rs2_ddk::dma::Dma;
use rs2_ddk::input::{self, Handle};
use rs2_ddk::sync::SpinLock;
use rs2_ddk::virtio::{self, Buf, Device, Isr, Virtqueue};
use rs2_ddk::{log, pci, PciMatch, IRQ_INTX};

rs2_ddk::module! {
    name: "virtio-input",
    pci: [PciMatch::id(virtio::VENDOR, virtio::device_id(18))],
    probe: probe,
    exit: exit,
}

// Configuration: select, subsel, size, then the data union at 8.
const CFG_SELECT: usize = 0;
const CFG_SUBSEL: usize = 1;
const CFG_SIZE: usize = 2;
const CFG_DATA: usize = 8;
const CFG_ID_NAME: u8 = 0x01;
const CFG_EV_BITS: u8 = 0x11;
const CFG_ABS_INFO: u8 = 0x12;

// Event types and codes.
const EV_SYN: u16 = 0;
const EV_KEY: u16 = 1;
const EV_REL: u16 = 2;
const EV_ABS: u16 = 3;
const SYN_REPORT: u16 = 0;
const REL_X: u16 = 0;
const REL_Y: u16 = 1;
const REL_HWHEEL: u16 = 6;
const REL_WHEEL: u16 = 8;
const ABS_X: u16 = 0;
const ABS_Y: u16 = 1;
const ABS_PRESSURE: u16 = 0x18;
const ABS_MT_SLOT: u16 = 0x2f;
const ABS_MT_POSITION_X: u16 = 0x35;
const ABS_MT_POSITION_Y: u16 = 0x36;
const ABS_MT_TRACKING_ID: u16 = 0x39;
const ABS_MT_PRESSURE: u16 = 0x3a;
const BTN_TOUCH: u16 = 0x14a;
const BTN_LEFT: u16 = 0x110;
const BTN_RIGHT: u16 = 0x111;
const BTN_MIDDLE: u16 = 0x112;
const KEY_A: u16 = 30;
const KEY_LEFTCTRL: u16 = 29;
const KEY_RIGHTCTRL: u16 = 97;
const KEY_PAUSE: u16 = 119;

/// Event buffers kept on the queue.
const EVENTS: u16 = 64;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Keyboard,
    Mouse,
    Tablet,
    Touch,
}

struct Dev {
    name: String,
    kind: Kind,
    handle: Handle,
    q: Virtqueue,
    mem: Dma,
    /// ABS_X and ABS_Y ranges (min, max).
    range: [(i32, i32); 2],
    buttons: u8,
    dx: i32,
    dy: i32,
    /// Wheel notches of the report: up, right.
    wheel: (i32, i32),
    x: i32,
    y: i32,
    rel: bool,
    abs: bool,
    /// Touch screens: the slot the events are for, whether slot 0 has a
    /// finger, its pressure (None: not measured) and the pressure range.
    slot: i32,
    contact: bool,
    pressure: Option<i32>,
    prange: (i32, i32),
    touch_changed: bool,
    buttons_changed: bool,
    /// Ctrl keys held (bit 0 left, bit 1 right), for Ctrl+Pause.
    ctrl: u8,
    seen: bool,
    /// DRIVER_OK has been set (by the module's thread).
    started: bool,
    dev: Device,
}

static DEVS: SpinLock<Vec<Dev>> = SpinLock::new(Vec::new());
/// A device has no interrupt: the thread polls often.
static POLLED: AtomicBool = AtomicBool::new(false);
/// The poll thread is running.
static THREAD: AtomicBool = AtomicBool::new(false);

/// What a batch of events asks for, done after the device lock is gone.
#[derive(Clone, Copy)]
enum Action {
    /// A set-1 scan code (bit 7 = release) and whether it is E0-prefixed.
    Scancode(Handle, u8, bool),
    Rel(Handle, u8, i32, i32),
    Abs(Handle, u8, u32, u32, u32, u32),
    Wheel(Handle, i32, i32),
    Touch(Handle, bool, u32, u32, u32, u32, u32),
}

struct Actions {
    v: [Option<Action>; 64],
    n: usize,
}

impl Actions {
    fn push(&mut self, a: Action) {
        if self.n < self.v.len() {
            self.v[self.n] = Some(a);
            self.n += 1;
        }
    }

    fn key(&mut self, h: Handle, sc: u16, release: bool) {
        self.push(Action::Scancode(h, sc as u8 | if release { 0x80 } else { 0 }, sc & 0x100 != 0));
    }

    fn run(&self) {
        for a in self.v[..self.n].iter().flatten() {
            match *a {
                Action::Scancode(h, b, ext) => h.key(b, ext),
                Action::Rel(h, b, dx, dy) => h.pointer(b, dx, dy),
                Action::Abs(h, b, x, y, mx, my) => h.pointer_abs(b, x, y, mx, my),
                Action::Wheel(h, v, w) => h.wheel(v, w),
                Action::Touch(h, c, x, y, mx, my, z) => h.touch(c, x, y, mx, my, z),
            }
        }
    }
}

/// Set-1 scancode of a Linux key code; bit 8 = 0xE0 prefix.
fn key_scancode(code: u16) -> Option<u16> {
    const E: u16 = 0x100;
    Some(match code {
        // KEY_ESC..KEY_KPDOT are the set-1 codes themselves.
        1..=83 => code,
        86 => 0x56, // 102nd key
        87 => 0x57, // F11
        88 => 0x58, // F12
        96 => E | 0x1c, // keypad Enter
        97 => E | 0x1d, // right Ctrl
        98 => E | 0x35, // keypad /
        99 => E | 0x37, // SysRq / Print Screen
        100 => E | 0x38, // right Alt
        102 => E | 0x47, // Home
        103 => E | 0x48, // Up
        104 => E | 0x49, // Page Up
        105 => E | 0x4b, // Left
        106 => E | 0x4d, // Right
        107 => E | 0x4f, // End
        108 => E | 0x50, // Down
        109 => E | 0x51, // Page Down
        110 => E | 0x52, // Insert
        111 => E | 0x53, // Delete
        125 => E | 0x5b, // left GUI
        126 => E | 0x5c, // right GUI
        127 => E | 0x5d, // Application
        _ => return None,
    })
}

impl Dev {
    fn event(&mut self, typ: u16, code: u16, value: i32, acts: &mut Actions) {
        match typ {
            EV_KEY if self.kind == Kind::Touch && code == BTN_TOUCH => {
                self.contact = value != 0;
                self.touch_changed = true;
            }
            // QEMU's multitouch device also takes the mouse buttons of
            // its window (the tablet keeps the motion): buttons below.
            EV_ABS if self.kind == Kind::Touch => {
                match code {
                    ABS_MT_SLOT => self.slot = value,
                    _ if self.slot != 0 && code >= ABS_MT_SLOT => return,
                    ABS_MT_TRACKING_ID => self.contact = value >= 0,
                    ABS_MT_POSITION_X | ABS_X => self.x = value,
                    ABS_MT_POSITION_Y | ABS_Y => self.y = value,
                    ABS_MT_PRESSURE | ABS_PRESSURE => self.pressure = Some(value),
                    _ => return,
                }
                self.touch_changed = true;
            }
            EV_KEY => match code {
                BTN_LEFT | BTN_RIGHT | BTN_MIDDLE => {
                    let bit = match code {
                        BTN_LEFT => 1,
                        BTN_RIGHT => 2,
                        _ => 4,
                    };
                    let old = self.buttons;
                    if value != 0 { self.buttons |= bit } else { self.buttons &= !bit }
                    self.buttons_changed |= old != self.buttons;
                }
                KEY_PAUSE => {
                    // Only Ctrl+Pause (Break) means anything to the console.
                    if self.ctrl != 0 {
                        acts.key(self.handle, 0x146, value == 0);
                    }
                }
                _ => {
                    let bit = match code {
                        KEY_LEFTCTRL => 1,
                        KEY_RIGHTCTRL => 2,
                        _ => 0,
                    };
                    if value != 0 { self.ctrl |= bit } else { self.ctrl &= !bit }
                    // Value 2 is autorepeat: a make code again, as PS/2 sends.
                    if let Some(sc) = key_scancode(code) {
                        acts.key(self.handle, sc, value == 0);
                    }
                }
            },
            EV_REL => match code {
                REL_X => {
                    self.dx += value;
                    self.rel = true;
                }
                REL_Y => {
                    self.dy += value;
                    self.rel = true;
                }
                REL_WHEEL => self.wheel.0 += value,
                REL_HWHEEL => self.wheel.1 += value,
                _ => {}
            },
            EV_ABS => match code {
                ABS_X => {
                    self.x = value;
                    self.abs = true;
                }
                ABS_Y => {
                    self.y = value;
                    self.abs = true;
                }
                _ => {}
            },
            EV_SYN if code == SYN_REPORT => self.report(acts),
            _ => {}
        }
    }

    /// End of a report: one pointer event for its motion and buttons.
    fn report(&mut self, acts: &mut Actions) {
        if self.kind == Kind::Touch {
            if core::mem::replace(&mut self.touch_changed, false) {
                let axis = |v: i32, (min, max): (i32, i32)| ((v.clamp(min, max) - min) as u32, (max - min).max(1) as u32);
                let (x, mx) = axis(self.x, self.range[0]);
                let (y, my) = axis(self.y, self.range[1]);
                let z = match self.pressure {
                    Some(p) => {
                        let (lo, hi) = self.prange;
                        ((p.clamp(lo, hi) - lo) as u64 * 255 / (hi - lo).max(1) as u64) as u32
                    }
                    None => input::TOUCH_FULL_PRESSURE,
                };
                acts.push(Action::Touch(self.handle, self.contact, x, y, mx, my, z));
            }
            // Mouse buttons where the pointer is.
            if core::mem::replace(&mut self.buttons_changed, false) {
                acts.push(Action::Rel(self.handle, self.buttons, 0, 0));
            }
            return;
        }
        if self.abs || (self.buttons_changed && self.kind == Kind::Tablet) {
            let axis = |v: i32, (min, max): (i32, i32)| ((v.clamp(min, max) - min) as u32, (max - min).max(1) as u32);
            let (x, mx) = axis(self.x, self.range[0]);
            let (y, my) = axis(self.y, self.range[1]);
            acts.push(Action::Abs(self.handle, self.buttons, x, y, mx, my));
        } else if self.rel || self.buttons_changed {
            acts.push(Action::Rel(self.handle, self.buttons, self.dx, self.dy));
        }
        if self.wheel != (0, 0) {
            acts.push(Action::Wheel(self.handle, self.wheel.0, self.wheel.1));
        }
        self.wheel = (0, 0);
        self.dx = 0;
        self.dy = 0;
        self.rel = false;
        self.abs = false;
        self.buttons_changed = false;
    }

    /// Take the events the device has delivered and give the buffers back.
    fn drain(&mut self, acts: &mut Actions) {
        if !self.started {
            return;
        }
        let mut n = 0;
        while let Some(u) = self.q.pop() {
            let off = (u.addr - self.mem.addr(0)) as usize;
            if u.len >= 8 && off + 8 <= self.mem_len() {
                let b = self.mem.bytes(off, 8);
                let typ = u16::from_le_bytes([b[0], b[1]]);
                let code = u16::from_le_bytes([b[2], b[3]]);
                let value = i32::from_le_bytes([b[4], b[5], b[6], b[7]]);
                self.event(typ, code, value, acts);
            }
            let _ = self.q.add(&[Buf::into(u.addr, 8)]);
            n += 1;
            if n >= EVENTS as usize {
                break;
            }
        }
        if n > 0 {
            self.q.kick();
            if !self.seen {
                self.seen = true;
                log!("virtio-input {}: {}: first events", self.dev.name(), self.name);
            }
        }
    }

    fn mem_len(&self) -> usize {
        self.q.size() as usize * 8
    }
}

/// Query a configuration item; returns its bytes.
fn config(dev: &Device, select: u8, subsel: u8) -> Vec<u8> {
    dev.cfg_write8(CFG_SELECT, select);
    dev.cfg_write8(CFG_SUBSEL, subsel);
    let size = (dev.cfg8(CFG_SIZE) as usize).min(128);
    let mut v = alloc::vec![0u8; size];
    dev.cfg_read(CFG_DATA, &mut v);
    v
}

fn has_bit(bits: &[u8], n: u16) -> bool {
    bits.get(n as usize / 8).is_some_and(|b| b & (1 << (n % 8)) != 0)
}

/// Range of an absolute axis.
fn abs_range(dev: &Device, axis: u8) -> (i32, i32) {
    let v = config(dev, CFG_ABS_INFO, axis);
    if v.len() < 8 {
        return (0, 0x7fff);
    }
    let min = i32::from_le_bytes([v[0], v[1], v[2], v[3]]);
    let max = i32::from_le_bytes([v[4], v[5], v[6], v[7]]);
    if max > min { (min, max) } else { (0, 0x7fff) }
}

/// What the interrupt handler needs: the ISR register to acknowledge
/// (and check) an INTx interrupt with.
struct IrqCtx {
    isr: Isr,
    intx: AtomicBool,
}

unsafe extern "C" fn on_irq(ctx: usize) {
    let c = unsafe { &*(ctx as *const IrqCtx) };
    // A shared INTx line: only if this device asked.
    if c.intx.load(Ordering::Relaxed) && c.isr.read() & 1 == 0 {
        return;
    }
    poll();
}

/// The input device seen by the kernel: nothing to ask of it (the LED
/// status queue is not used).
struct Input;

impl input::Device for Input {}

/// Set up a virtio-input device.
fn probe(d: &pci::Device) -> bool {
    let Some(mut dev) = Device::new(d) else {
        log!("virtio-input {}: no virtio 1.x registers", d.bdf());
        return false;
    };
    if dev.negotiate(0).is_none() {
        return false;
    }
    let name: String = config(&dev, CFG_ID_NAME, 0).iter().take_while(|&&c| c != 0).map(|&c| c as char).collect();
    let abs_bits = config(&dev, CFG_EV_BITS, EV_ABS as u8);
    let mt = has_bit(&abs_bits, ABS_MT_POSITION_X);
    // (QEMU's tablet has BTN_TOUCH besides its mouse buttons.)
    let keys = config(&dev, CFG_EV_BITS, EV_KEY as u8);
    let panel = has_bit(&keys, BTN_TOUCH) && !has_bit(&keys, BTN_LEFT);
    let kind = if mt || panel && has_bit(&abs_bits, ABS_X) {
        Kind::Touch
    } else if has_bit(&abs_bits, ABS_X) {
        Kind::Tablet
    } else if has_bit(&config(&dev, CFG_EV_BITS, EV_REL as u8), REL_X) {
        Kind::Mouse
    } else if has_bit(&config(&dev, CFG_EV_BITS, EV_KEY as u8), KEY_A) {
        Kind::Keyboard
    } else {
        log!("virtio-input {}: {name}: neither keyboard nor pointer, not used", dev.name());
        dev.fail();
        return false;
    };
    let range = match kind {
        Kind::Tablet => [abs_range(&dev, ABS_X as u8), abs_range(&dev, ABS_Y as u8)],
        Kind::Touch if mt => [abs_range(&dev, ABS_MT_POSITION_X as u8), abs_range(&dev, ABS_MT_POSITION_Y as u8)],
        Kind::Touch => [abs_range(&dev, ABS_X as u8), abs_range(&dev, ABS_Y as u8)],
        _ => [(0, 0x7fff); 2],
    };
    let pressure_axis = if mt && has_bit(&abs_bits, ABS_MT_PRESSURE) {
        Some(ABS_MT_PRESSURE)
    } else if has_bit(&abs_bits, ABS_PRESSURE) {
        Some(ABS_PRESSURE)
    } else {
        None
    };
    let prange = pressure_axis.map_or((0, 255), |a| abs_range(&dev, a as u8));
    // Kept for good: an interrupt vector stays assigned after unloading.
    let ctx = Box::leak(Box::new(IrqCtx { isr: dev.isr(), intx: AtomicBool::new(false) }));
    let irq = dev.irq(on_irq, ctx as *const IrqCtx as usize);
    ctx.intx.store(irq.is_some_and(|i| i.kind == IRQ_INTX), Ordering::Relaxed);
    let Some(mut q) = dev.queue(0, EVENTS, irq.is_some()) else {
        log!("virtio-input {}: no event queue", dev.name());
        dev.fail();
        return false;
    };
    let Some(mem) = Dma::new(q.size() as usize * 8) else {
        dev.fail();
        return false;
    };
    for i in 0..q.size() as usize {
        let _ = q.add(&[Buf::into(mem.addr(i * 8), 8)]);
    }
    let kinds = match kind {
        Kind::Keyboard => input::INPUT_KEYBOARD,
        Kind::Touch => input::INPUT_POINTER | input::INPUT_TOUCH,
        _ => input::INPUT_POINTER,
    };
    let Some(handle) = input::register(Input, kinds) else {
        log!("virtio-input {}: the input class refused it", dev.name());
        dev.fail();
        return false;
    };
    let how = match irq {
        Some(i) if i.kind == IRQ_INTX => alloc::format!("INTx on GSI {}", i.number),
        Some(i) => alloc::format!("MSI-X vector {:#x}", i.number),
        None => {
            POLLED.store(true, Ordering::Relaxed);
            String::from("polled")
        }
    };
    match kind {
        Kind::Tablet => log!(
            "virtio-input {}: {name}, tablet (x {}..{}, y {}..{}), {how}",
            dev.name(),
            range[0].0,
            range[0].1,
            range[1].0,
            range[1].1
        ),
        Kind::Touch => log!(
            "virtio-input {}: {name}, touch screen (x {}..{}, y {}..{}, {}), {how}",
            dev.name(),
            range[0].0,
            range[0].1,
            range[1].0,
            range[1].1,
            if pressure_axis.is_some() { "pressure" } else { "no pressure" }
        ),
        _ => log!("virtio-input {}: {name}, {kind:?}, {how}", dev.name()),
    }
    DEVS.lock().push(Dev {
        name,
        kind,
        handle,
        q,
        mem,
        range,
        buttons: 0,
        dx: 0,
        dy: 0,
        wheel: (0, 0),
        x: 0,
        y: 0,
        rel: false,
        abs: false,
        slot: 0,
        contact: false,
        pressure: None,
        prange,
        touch_changed: false,
        buttons_changed: false,
        ctrl: 0,
        seen: false,
        started: false,
        dev,
    });
    if !THREAD.swap(true, Ordering::Relaxed) && !rs2_ddk::thread::spawn("vioinput", run) {
        THREAD.store(false, Ordering::Relaxed);
        log!("virtio-input: no thread: the devices stay stopped");
    }
    true
}

/// The module's thread: start the devices, then poll.
fn run() {
    while !rs2_ddk::thread::stopping() {
        {
            let mut devs = DEVS.lock();
            for d in devs.iter_mut().filter(|d| !d.started) {
                d.started = true;
                d.dev.ready();
                d.q.kick();
            }
        }
        poll();
        rs2_ddk::time::sleep_ms(if POLLED.load(Ordering::Relaxed) { 10 } else { 100 });
    }
}

/// An interrupt found the devices locked: whoever holds them polls again.
static RETRY: AtomicBool = AtomicBool::new(false);

/// Process delivered events (interrupt handler and thread).
fn poll() {
    loop {
        let mut acts = Actions { v: [None; 64], n: 0 };
        {
            let Some(mut devs) = DEVS.try_lock() else {
                RETRY.store(true, Ordering::Relaxed);
                return;
            };
            for d in devs.iter_mut() {
                d.drain(&mut acts);
            }
        }
        acts.run();
        if !RETRY.swap(false, Ordering::Relaxed) {
            break;
        }
    }
}

/// Unloading: stop the devices before their queues' memory is freed.
fn exit() {
    for d in DEVS.lock().drain(..) {
        d.dev.reset();
        log!("virtio-input {}: {} stopped", d.dev.name(), d.name);
    }
}
