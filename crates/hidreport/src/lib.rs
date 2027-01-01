//! HID report descriptors: find the mouse and the keyboard in a device
//! that is not a boot device, and read their reports.
//!
//! A Surface Type Cover's touchpad is a "precision touchpad": its
//! interface is not a boot mouse, and its report descriptor holds a
//! digitizer (fingers, contacts) and an ordinary Mouse application
//! collection. Until the host switches it to touchpad mode with a feature
//! report (which we never do) it sends mouse reports, which are all this
//! needs. Its keyboard is on the same interface, under its own report
//! ID, so it is no boot keyboard either. Tablets (QEMU's usb-tablet, KVM switches) are mice with absolute
//! X and Y.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

use alloc::vec::Vec;

/// One field of an input report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Field {
    /// Bit offset after the report ID byte.
    pub bit: u32,
    pub size: u32,
    pub signed: bool,
    pub min: i32,
    pub max: i32,
    pub relative: bool,
}

impl Field {
    pub fn read(&self, data: &[u8]) -> Option<i32> {
        if self.size == 0 || self.size > 32 {
            return None;
        }
        let mut v: u64 = 0;
        for k in 0..self.size {
            let b = self.bit + k;
            let byte = *data.get((b / 8) as usize)?;
            v |= (((byte >> (b % 8)) & 1) as u64) << k;
        }
        Some(if self.signed && self.size < 64 && v & (1 << (self.size - 1)) != 0 {
            (v as i64 - (1i64 << self.size)) as i32
        } else {
            v as i32
        })
    }
}

/// Where a mouse's buttons, X, Y and wheel are in its reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MouseLayout {
    /// The report ID its reports start with, if the device uses IDs.
    pub id: Option<u8>,
    /// Buttons 1-3 (bit offset of each).
    pub buttons: [Option<u32>; 3],
    pub x: Field,
    pub y: Field,
    pub wheel: Option<Field>,
    /// The horizontal wheel (Consumer AC Pan).
    pub pan: Option<Field>,
}

impl MouseLayout {
    /// The payload of `report` if it is one of this mouse's.
    pub fn payload<'a>(&self, report: &'a [u8]) -> Option<&'a [u8]> {
        match self.id {
            Some(id) => (report.first() == Some(&id)).then(|| &report[1..]),
            None => Some(report),
        }
    }

    pub fn buttons(&self, p: &[u8]) -> u8 {
        let mut b = 0;
        for (n, bit) in self.buttons.iter().enumerate() {
            if let Some(bit) = bit {
                if p.get((bit / 8) as usize).is_some_and(|&v| v >> (bit % 8) & 1 != 0) {
                    b |= 1 << n;
                }
            }
        }
        b
    }
}

/// Where a keyboard's modifiers and keys are in its reports.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KbdLayout {
    pub id: Option<u8>,
    /// Bit of each modifier (usages E0h-E7h: left Ctrl ... right GUI).
    pub mods: [Option<u32>; 8],
    /// Key array: bit offset, bits per entry, entries, and the usage of
    /// value `logical minimum`.
    pub array: Option<(u32, u32, u32, i32, u32)>,
    /// Key bitmap (one bit per usage): bit offset, first usage, count.
    pub bitmap: Option<(u32, u32, u32)>,
}

impl KbdLayout {
    /// `report` as a boot keyboard report (modifiers, 0, six usages), if
    /// it is one of this keyboard's.
    pub fn boot_report(&self, report: &[u8]) -> Option<[u8; 8]> {
        let p = match self.id {
            Some(id) => (report.first() == Some(&id)).then(|| &report[1..])?,
            None => report,
        };
        let bit = |b: u32| p.get((b / 8) as usize).is_some_and(|&v| v >> (b % 8) & 1 != 0);
        let mut out = [0u8; 8];
        for (n, m) in self.mods.iter().enumerate() {
            if m.is_some_and(bit) {
                out[0] |= 1 << n;
            }
        }
        let mut keys = 2;
        let mut add = |u: u32| {
            // Modifiers reported as keys go in the modifier byte.
            if (0xe0..=0xe7).contains(&u) {
                out[0] |= 1 << (u - 0xe0);
            } else if u > 0 && u < 0xe0 && keys < 8 {
                out[keys] = u as u8;
                keys += 1;
            }
        };
        if let Some((at, size, count, min, base)) = self.array {
            for k in 0..count {
                let f = Field { bit: at + k * size, size, signed: min < 0, min, max: 0, relative: false };
                if let Some(v) = f.read(p) {
                    let u = v - min + base as i32;
                    if v >= min && u > 0 {
                        add(u as u32);
                    }
                }
            }
        }
        if let Some((at, first, count)) = self.bitmap {
            for k in 0..count {
                if bit(at + k) {
                    add(first + k);
                }
            }
        }
        Some(out)
    }
}

/// Where a pen's state is in its reports (a digitizer's Pen collection).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PenLayout {
    pub id: Option<u8>,
    in_range: Option<u32>,
    tip: Option<u32>,
    barrel: Option<u32>,
    barrel2: Option<u32>,
    eraser: Option<u32>,
    pub x: Field,
    pub y: Field,
    pub pressure: Option<Field>,
}

/// What a pen says in one report.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Pen {
    /// Near enough for its place to be known; X and Y mean nothing otherwise.
    pub in_range: bool,
    /// The tip or the eraser touches.
    pub down: bool,
    pub barrel: bool,
    pub barrel2: bool,
    pub x: i32,
    pub y: i32,
    pub pressure: i32,
}

impl PenLayout {
    fn empty(id: Option<u8>) -> PenLayout {
        let none = MouseLayout::empty(id).x;
        PenLayout { id, in_range: None, tip: None, barrel: None, barrel2: None, eraser: None, x: none, y: none, pressure: None }
    }

    /// The pen's state, if `report` is one of its.
    pub fn read(&self, report: &[u8]) -> Option<Pen> {
        let p = match self.id {
            Some(id) => (report.first() == Some(&id)).then(|| &report[1..])?,
            None => report,
        };
        let bit = |b: Option<u32>| b.is_some_and(|b| p.get((b / 8) as usize).is_some_and(|&v| v >> (b % 8) & 1 != 0));
        let down = bit(self.tip) || bit(self.eraser);
        Some(Pen {
            in_range: self.in_range.is_none() || bit(self.in_range),
            down,
            barrel: bit(self.barrel),
            barrel2: bit(self.barrel2),
            x: self.x.read(p)?,
            y: self.y.read(p)?,
            pressure: self.pressure.and_then(|f| f.read(p)).unwrap_or(0),
        })
    }
}

impl Pen {
    /// As a mouse's buttons: the tip is button 1; with the button on the
    /// barrel held it is button 2, and so is that button on its own.
    pub fn buttons(&self) -> u8 {
        match (self.in_range, self.barrel, self.down) {
            (false, ..) => 0,
            (_, true, _) => 2,
            (_, _, down) => down as u8,
        }
    }
}

/// What a report descriptor holds that we can use.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Found {
    pub mouse: Option<MouseLayout>,
    pub keyboard: Option<KbdLayout>,
    /// The first finger of a touch screen, as a mouse with absolute X and
    /// Y whose button 1 is "touching".
    pub touch: Option<MouseLayout>,
    pub pen: Option<PenLayout>,
}

impl MouseLayout {
    /// Nothing known yet but the report ID.
    fn empty(id: Option<u8>) -> MouseLayout {
        let none = Field { bit: 0, size: 0, signed: false, min: 0, max: 0, relative: true };
        MouseLayout { id, buttons: [None; 3], x: none, y: none, wheel: None, pan: None }
    }
}

const PAGE_DIGITIZER: u32 = 0x0d;
const USAGE_TOUCH_SCREEN: u32 = 4;
const USAGE_PEN: u32 = 2;
const USAGE_PRESSURE: u32 = 0x30;
const USAGE_IN_RANGE: u32 = 0x32;
const USAGE_TIP: u32 = 0x42;
const USAGE_BARREL: u32 = 0x44;
const USAGE_ERASER: u32 = 0x45;
const USAGE_BARREL2: u32 = 0x5a;

const PAGE_KEYS: u32 = 7;
const USAGE_KEYBOARD: u32 = 6;
const PAGE_DESKTOP: u32 = 1;
const PAGE_BUTTON: u32 = 9;
const USAGE_MOUSE: u32 = 2;
const USAGE_X: u32 = 0x30;
const USAGE_Y: u32 = 0x31;
const USAGE_WHEEL: u32 = 0x38;
const PAGE_CONSUMER: u32 = 0x0c;
const USAGE_AC_PAN: u32 = 0x238;

#[derive(Clone, Copy, Default)]
struct Globals {
    page: u32,
    min: i32,
    max: i32,
    size: u32,
    count: u32,
    id: u8,
}

/// The first Mouse application collection in report descriptor `d` with
/// an X and a Y, or None.
pub fn find_mouse(d: &[u8]) -> Option<MouseLayout> {
    parse(d).mouse
}

/// The first Mouse application collection with an X and a Y, and the
/// first Keyboard application collection with keys, in report
/// descriptor `d`.
pub fn parse(d: &[u8]) -> Found {
    let mut g = Globals::default();
    let mut stack: Vec<Globals> = Vec::new();
    // Local items: usages (page << 16 | usage) and a usage range.
    let mut usages: Vec<u32> = Vec::new();
    let mut range: (Option<u32>, Option<u32>) = (None, None);
    // Collections open: 1 = a Mouse application, 2 = a Keyboard one, 3 = a
    // Touch Screen, 4 = a Pen.
    let mut depth: Vec<u8> = Vec::new();
    let mut kbd: Option<KbdLayout> = None;
    let mut kcur: Option<KbdLayout> = None;
    // Input bits used so far per report ID.
    let mut offsets: Vec<(u8, u32)> = Vec::new();
    let mut found: Option<MouseLayout> = None;
    let mut cur: Option<MouseLayout> = None;
    let mut touch: Option<MouseLayout> = None;
    let mut tcur: Option<MouseLayout> = None;
    let mut pen: Option<PenLayout> = None;
    let mut pcur: Option<PenLayout> = None;
    let mut off = 0;
    while off < d.len() {
        let b = d[off];
        if b == 0xfe {
            // Long item: size, tag, data.
            let Some(&n) = d.get(off + 1) else { break };
            let n = n as usize;
            off += 3 + n;
            continue;
        }
        let n = [0, 1, 2, 4][(b & 3) as usize];
        if off + 1 + n > d.len() {
            break;
        }
        let raw = &d[off + 1..off + 1 + n];
        let mut u: u32 = 0;
        for (k, &x) in raw.iter().enumerate() {
            u |= (x as u32) << (8 * k);
        }
        let sv = match n {
            1 => raw[0] as i8 as i32,
            2 => u as u16 as i16 as i32,
            4 => u as i32,
            _ => 0,
        };
        off += 1 + n;
        let (kind, tag) = ((b >> 2) & 3, b >> 4);
        let full = |usage: u32, n: usize, page: u32| if n == 4 { usage } else { page << 16 | usage };
        match kind {
            // Main.
            0 => {
                match tag {
                    // Input.
                    8 => {
                        let id = g.id;
                        let at = match offsets.iter().position(|o| o.0 == id) {
                            Some(p) => p,
                            None => {
                                offsets.push((id, 0));
                                offsets.len() - 1
                            }
                        };
                        let constant = u & 1 != 0;
                        let relative = u & 4 != 0;
                        if let (Some(lo), Some(hi)) = range {
                            for x in lo..=hi.min(lo + 255) {
                                usages.push(x);
                            }
                        }
                        let in_mouse = depth.contains(&1);
                        let in_kbd = depth.contains(&2);
                        let array = u & 2 == 0;
                        if in_kbd && !constant && g.page == PAGE_KEYS && g.size > 0 {
                            let base = offsets[at].1;
                            let k = kcur.get_or_insert(KbdLayout { id: (id != 0).then_some(id), mods: [None; 8], array: None, bitmap: None });
                            if k.id == (id != 0).then_some(id) {
                                if array {
                                    let first = range.0.or(usages.first().copied()).unwrap_or(PAGE_KEYS << 16) & 0xffff;
                                    if k.array.is_none() {
                                        k.array = Some((base, g.size, g.count, g.min, first));
                                    }
                                } else if g.size == 1 {
                                    for n in 0..g.count {
                                        let usage = if usages.is_empty() { None } else { Some(usages[(n as usize).min(usages.len() - 1)] & 0xffff) };
                                        match usage {
                                            Some(u @ 0xe0..=0xe7) => k.mods[(u - 0xe0) as usize] = Some(base + n),
                                            Some(u) if n == 0 && k.bitmap.is_none() => k.bitmap = Some((base, u, g.count)),
                                            _ => {}
                                        }
                                    }
                                }
                            }
                        }
                        if depth.contains(&3) && !constant && touch.is_none() {
                            for (k, &usage) in usages.iter().enumerate().take(g.count as usize) {
                                let bit = offsets[at].1 + k as u32 * g.size;
                                let id = (id != 0).then_some(id);
                                let t = tcur.get_or_insert(MouseLayout::empty(id));
                                if t.id != id {
                                    continue;
                                }
                                // The first of each: the first finger's.
                                let f = Field { bit, size: g.size, signed: g.min < 0, min: g.min, max: g.max, relative };
                                match (usage >> 16, usage & 0xffff) {
                                    (PAGE_DIGITIZER, USAGE_TIP) if t.buttons[0].is_none() => t.buttons[0] = Some(bit),
                                    (PAGE_DESKTOP, USAGE_X) if t.x.size == 0 && !relative => t.x = f,
                                    (PAGE_DESKTOP, USAGE_Y) if t.y.size == 0 && !relative => t.y = f,
                                    _ => {}
                                }
                            }
                        }
                        if depth.contains(&4) && !constant && pen.is_none() {
                            for (k, &usage) in usages.iter().enumerate().take(g.count as usize) {
                                let bit = offsets[at].1 + k as u32 * g.size;
                                let id = (id != 0).then_some(id);
                                let t = pcur.get_or_insert(PenLayout::empty(id));
                                if t.id != id {
                                    continue;
                                }
                                let f = Field { bit, size: g.size, signed: g.min < 0, min: g.min, max: g.max, relative };
                                match (usage >> 16, usage & 0xffff) {
                                    (PAGE_DIGITIZER, USAGE_IN_RANGE) => t.in_range = Some(bit),
                                    (PAGE_DIGITIZER, USAGE_TIP) => t.tip = Some(bit),
                                    (PAGE_DIGITIZER, USAGE_BARREL) => t.barrel = Some(bit),
                                    (PAGE_DIGITIZER, USAGE_BARREL2) => t.barrel2 = Some(bit),
                                    (PAGE_DIGITIZER, USAGE_ERASER) => t.eraser = Some(bit),
                                    (PAGE_DIGITIZER, USAGE_PRESSURE) => t.pressure = Some(f),
                                    (PAGE_DESKTOP, USAGE_X) if !relative => t.x = f,
                                    (PAGE_DESKTOP, USAGE_Y) if !relative => t.y = f,
                                    _ => {}
                                }
                            }
                        }
                        for k in 0..g.count {
                            let bit = offsets[at].1 + k * g.size;
                            if constant || !in_mouse || usages.is_empty() {
                                continue;
                            }
                            let usage = usages[(k as usize).min(usages.len() - 1)];
                            let (page, id16) = (usage >> 16, usage & 0xffff);
                            let f = Field { bit, size: g.size, signed: g.min < 0, min: g.min, max: g.max, relative };
                            let m = cur.get_or_insert(MouseLayout::empty((id != 0).then_some(id)));
                            if m.id != (id != 0).then_some(id) {
                                // Another report of the same collection.
                                continue;
                            }
                            match (page, id16) {
                                (PAGE_BUTTON, 1..=3) => m.buttons[id16 as usize - 1] = Some(bit),
                                (PAGE_DESKTOP, USAGE_X) if m.x.size == 0 => m.x = f,
                                (PAGE_DESKTOP, USAGE_Y) if m.y.size == 0 => m.y = f,
                                (PAGE_DESKTOP, USAGE_WHEEL) if m.wheel.is_none() => m.wheel = Some(f),
                                (PAGE_CONSUMER, USAGE_AC_PAN) if m.pan.is_none() => m.pan = Some(f),
                                _ => {}
                            }
                        }
                        offsets[at].1 += g.count * g.size;
                    }
                    // Collection: 1 = application.
                    0xa => {
                        let usage = usages.first().copied().or(range.0);
                        let app = |x: u32| u == 1 && usage == Some(PAGE_DESKTOP << 16 | x);
                        depth.push(if app(USAGE_MOUSE) {
                            1
                        } else if app(USAGE_KEYBOARD) {
                            2
                        } else if u == 1 && usage == Some(PAGE_DIGITIZER << 16 | USAGE_TOUCH_SCREEN) {
                            3
                        } else if u == 1 && usage == Some(PAGE_DIGITIZER << 16 | USAGE_PEN) {
                            4
                        } else {
                            0
                        });
                    }
                    // End collection.
                    0xc => match depth.pop() {
                        Some(1) => {
                            if let Some(m) = cur.take() {
                                if m.x.size != 0 && m.y.size != 0 && found.is_none() {
                                    found = Some(m);
                                }
                            }
                        }
                        Some(2) => {
                            if let Some(k) = kcur.take() {
                                if (k.array.is_some() || k.bitmap.is_some()) && kbd.is_none() {
                                    kbd = Some(k);
                                }
                            }
                        }
                        Some(3) => {
                            touch = touch.or(tcur.take().filter(|t| t.buttons[0].is_some() && t.x.size != 0 && t.y.size != 0));
                        }
                        Some(4) => {
                            pen = pen.or(pcur.take().filter(|t| t.tip.is_some() && t.x.size != 0 && t.y.size != 0));
                        }
                        _ => {}
                    },
                    _ => {}
                }
                usages.clear();
                range = (None, None);
            }
            // Global.
            1 => match tag {
                0 => g.page = u,
                1 => g.min = sv,
                // A maximum that only fits unsigned (0xff with one byte).
                2 => g.max = if g.min >= 0 { u as i32 } else { sv },
                7 => g.size = u,
                8 => g.id = u as u8,
                9 => g.count = u,
                0xa => stack.push(g),
                0xb => g = stack.pop().unwrap_or(g),
                _ => {}
            },
            // Local.
            2 => match tag {
                0 => usages.push(full(u, n, g.page)),
                1 => range.0 = Some(full(u, n, g.page)),
                2 => range.1 = Some(full(u, n, g.page)),
                _ => {}
            },
            _ => {}
        }
    }
    Found { mouse: found, keyboard: kbd, touch, pen }
}

#[cfg(test)]
mod touch {
    use super::*;

    /// The main touch screen of an ASUS Zenbook UX8402 (ELAN9008).
    pub(super) const SCREEN: &[u8] = &[
        0x05, 0x0d, 0x09, 0x04, 0xa1, 0x01, 0x85, 0x01, 0x09, 0x22, 0xa1, 0x02, 0x09, 0x42, 0x15, 0x00,
        0x25, 0x01, 0x75, 0x01, 0x95, 0x01, 0x81, 0x02, 0x75, 0x01, 0x81, 0x03, 0x75, 0x06, 0x09, 0x51,
        0x25, 0x3f, 0x81, 0x02, 0x26, 0xff, 0x00, 0x75, 0x08, 0x09, 0x48, 0x81, 0x02, 0x09, 0x49, 0x81,
        0x02, 0x95, 0x01, 0x05, 0x01, 0xa4, 0x26, 0x10, 0x0e, 0x75, 0x10, 0x55, 0x0f, 0x65, 0x11, 0x09,
        0x30, 0x35, 0x00, 0x46, 0x38, 0x01, 0x95, 0x02, 0x81, 0x02, 0x26, 0xd0, 0x08, 0x46, 0xc3, 0x00,
        0x09, 0x31, 0x81, 0x02, 0xb4, 0xc0, 0x05, 0x0d, 0x09, 0x22, 0xa1, 0x02, 0x05, 0x0d, 0x09, 0x42,
        0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x01, 0x81, 0x02, 0x75, 0x01, 0x81, 0x03, 0x75, 0x06,
        0x09, 0x51, 0x25, 0x3f, 0x81, 0x02, 0x26, 0xff, 0x00, 0x75, 0x08, 0x09, 0x48, 0x81, 0x02, 0x09,
        0x49, 0x81, 0x02, 0x95, 0x01, 0x05, 0x01, 0xa4, 0x26, 0x10, 0x0e, 0x75, 0x10, 0x55, 0x0f, 0x65,
        0x11, 0x09, 0x30, 0x35, 0x00, 0x46, 0x38, 0x01, 0x95, 0x02, 0x81, 0x02, 0x26, 0xd0, 0x08, 0x46,
        0xc3, 0x00, 0x09, 0x31, 0x81, 0x02, 0xb4, 0xc0, 0x05, 0x0d, 0x09, 0x22, 0xa1, 0x02, 0x05, 0x0d,
        0x09, 0x42, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x01, 0x81, 0x02, 0x75, 0x01, 0x81, 0x03,
        0x75, 0x06, 0x09, 0x51, 0x25, 0x3f, 0x81, 0x02, 0x26, 0xff, 0x00, 0x75, 0x08, 0x09, 0x48, 0x81,
        0x02, 0x09, 0x49, 0x81, 0x02, 0x95, 0x01, 0x05, 0x01, 0xa4, 0x26, 0x10, 0x0e, 0x75, 0x10, 0x55,
        0x0f, 0x65, 0x11, 0x09, 0x30, 0x35, 0x00, 0x46, 0x38, 0x01, 0x95, 0x02, 0x81, 0x02, 0x26, 0xd0,
        0x08, 0x46, 0xc3, 0x00, 0x09, 0x31, 0x81, 0x02, 0xb4, 0xc0, 0x05, 0x0d, 0x09, 0x22, 0xa1, 0x02,
        0x05, 0x0d, 0x09, 0x42, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x01, 0x81, 0x02, 0x75, 0x01,
        0x81, 0x03, 0x75, 0x06, 0x09, 0x51, 0x25, 0x3f, 0x81, 0x02, 0x26, 0xff, 0x00, 0x75, 0x08, 0x09,
        0x48, 0x81, 0x02, 0x09, 0x49, 0x81, 0x02, 0x95, 0x01, 0x05, 0x01, 0xa4, 0x26, 0x10, 0x0e, 0x75,
        0x10, 0x55, 0x0f, 0x65, 0x11, 0x09, 0x30, 0x35, 0x00, 0x46, 0x38, 0x01, 0x95, 0x02, 0x81, 0x02,
        0x26, 0xd0, 0x08, 0x46, 0xc3, 0x00, 0x09, 0x31, 0x81, 0x02, 0xb4, 0xc0, 0x05, 0x0d, 0x09, 0x22,
        0xa1, 0x02, 0x05, 0x0d, 0x09, 0x42, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x01, 0x81, 0x02,
        0x75, 0x01, 0x81, 0x03, 0x75, 0x06, 0x09, 0x51, 0x25, 0x3f, 0x81, 0x02, 0x26, 0xff, 0x00, 0x75,
        0x08, 0x09, 0x48, 0x81, 0x02, 0x09, 0x49, 0x81, 0x02, 0x95, 0x01, 0x05, 0x01, 0xa4, 0x26, 0x10,
        0x0e, 0x75, 0x10, 0x55, 0x0f, 0x65, 0x11, 0x09, 0x30, 0x35, 0x00, 0x46, 0x38, 0x01, 0x95, 0x02,
        0x81, 0x02, 0x26, 0xd0, 0x08, 0x46, 0xc3, 0x00, 0x09, 0x31, 0x81, 0x02, 0xb4, 0xc0, 0x05, 0x0d,
        0x09, 0x56, 0x55, 0x00, 0x65, 0x00, 0x27, 0xff, 0xff, 0xff, 0x7f, 0x95, 0x01, 0x75, 0x20, 0x81,
        0x02, 0x09, 0x54, 0x25, 0x7f, 0x95, 0x01, 0x75, 0x08, 0x81, 0x02, 0x85, 0x0a, 0x09, 0x55, 0x25,
        0x0a, 0xb1, 0x02, 0x85, 0x44, 0x06, 0x00, 0xff, 0x09, 0xc5, 0x16, 0x00, 0x00, 0x26, 0xff, 0x00,
        0x75, 0x08, 0x96, 0x00, 0x01, 0xb1, 0x02, 0xc0, 0x06, 0xff, 0x01, 0x09, 0x01, 0xa1, 0x01, 0x85,
        0x02, 0x16, 0x00, 0x00, 0x26, 0xff, 0x00, 0x75, 0x08, 0x95, 0x40, 0x09, 0x00, 0x81, 0x02, 0xc0,
        0x06, 0x00, 0xff, 0x09, 0x01, 0xa1, 0x01, 0x85, 0x03, 0x75, 0x08, 0x95, 0x20, 0x09, 0x01, 0x91,
        0x02, 0xc0, 0x06, 0x00, 0xff, 0x09, 0x01, 0xa1, 0x01, 0x85, 0x06, 0x09, 0x03, 0x75, 0x08, 0x95,
        0x12, 0x91, 0x02, 0x09, 0x04, 0x75, 0x08, 0x95, 0x03, 0xb1, 0x02, 0xc0, 0x06, 0x01, 0xff, 0x09,
        0x01, 0xa1, 0x01, 0x85, 0x04, 0x15, 0x00, 0x26, 0xff, 0x00, 0x75, 0x08, 0x95, 0x13, 0x09, 0x00,
        0x81, 0x02, 0xc0, 0x05, 0x0d, 0x09, 0x02, 0xa1, 0x01, 0x85, 0x07, 0x35, 0x00, 0x09, 0x20, 0xa1,
        0x00, 0x09, 0x32, 0x09, 0x42, 0x09, 0x44, 0x09, 0x3c, 0x09, 0x45, 0x09, 0x5a, 0x15, 0x00, 0x25,
        0x01, 0x75, 0x01, 0x95, 0x06, 0x81, 0x02, 0x95, 0x02, 0x81, 0x03, 0x05, 0x01, 0x09, 0x30, 0x75,
        0x10, 0x95, 0x01, 0xa4, 0x55, 0x0f, 0x65, 0x11, 0x46, 0x38, 0x01, 0x26, 0x00, 0x4b, 0x81, 0x42,
        0x09, 0x31, 0x46, 0xc3, 0x00, 0x26, 0x00, 0x2f, 0x81, 0x42, 0xb4, 0x05, 0x0d, 0x09, 0x30, 0x26,
        0x00, 0x10, 0x81, 0x02, 0x75, 0x08, 0x95, 0x01, 0x09, 0x3b, 0x25, 0x64, 0x81, 0x42, 0x75, 0x10,
        0x95, 0x01, 0x09, 0x3d, 0xa4, 0x65, 0x14, 0x55, 0x0e, 0x36, 0xd8, 0xdc, 0x46, 0x28, 0x23, 0x16,
        0xd8, 0xdc, 0x26, 0x28, 0x23, 0x81, 0x02, 0x09, 0x3e, 0x81, 0x02, 0x35, 0x00, 0x47, 0xa0, 0x8c,
        0x00, 0x00, 0x15, 0x00, 0x27, 0xa0, 0x8c, 0x00, 0x00, 0x09, 0x3f, 0x81, 0x02, 0xb4, 0x09, 0x56,
        0x55, 0x0c, 0x66, 0x01, 0x10, 0x27, 0xff, 0xff, 0x00, 0x00, 0x47, 0xff, 0xff, 0x00, 0x00, 0x96,
        0x01, 0x00, 0x75, 0x10, 0x81, 0x02, 0x06, 0x00, 0xff, 0x75, 0x08, 0x95, 0x02, 0x09, 0x01, 0x81,
        0x02, 0xc0, 0xc0, 0x06, 0x00, 0xff, 0x09, 0x81, 0xa1, 0x01, 0x85, 0x17, 0x75, 0x08, 0x95, 0x40,
        0x09, 0x05, 0x81, 0x02, 0xc0, 0x75, 0x08, 0x15, 0x00, 0x26, 0xff, 0x00, 0x06, 0x0b, 0xff, 0x09,
        0x0b, 0xa1, 0x01, 0x95, 0x02, 0x09, 0x48, 0x85, 0x48, 0xb1, 0x02, 0x95, 0x0f, 0x09, 0x29, 0x85,
        0x29, 0xb1, 0x02, 0x95, 0x1f, 0x09, 0x2a, 0x85, 0x2a, 0xb1, 0x02, 0x95, 0x3e, 0x09, 0x2b, 0x85,
        0x2b, 0xb1, 0x02, 0x95, 0xfe, 0x09, 0x2c, 0x85, 0x2c, 0xb1, 0x02, 0x96, 0xfe, 0x01, 0x09, 0x2d,
        0x85, 0x2d, 0xb1, 0x02, 0x95, 0x0f, 0x09, 0x2e, 0x85, 0x2e, 0x81, 0x02, 0x95, 0x1f, 0x09, 0x2f,
        0x85, 0x2f, 0x81, 0x02, 0x95, 0x3e, 0x09, 0x30, 0x85, 0x30, 0x81, 0x02, 0x95, 0xfe, 0x09, 0x31,
        0x85, 0x31, 0x81, 0x02, 0x96, 0xfe, 0x01, 0x09, 0x32, 0x85, 0x32, 0x81, 0x02, 0x96, 0xfe, 0x03,
        0x09, 0x33, 0x85, 0x33, 0x81, 0x02, 0x96, 0xfe, 0x07, 0x09, 0x34, 0x85, 0x34, 0x81, 0x02, 0x96,
        0xfe, 0x0f, 0x09, 0x35, 0x85, 0x35, 0x81, 0x02, 0x96, 0x3f, 0x1d, 0x09, 0x36, 0x85, 0x36, 0x81,
        0x02, 0xc0, 0x06, 0x0f, 0xff, 0x09, 0x60, 0xa1, 0x01, 0x85, 0x19, 0x75, 0x08, 0x95, 0x04, 0x15,
        0x00, 0x26, 0xff, 0x00, 0x09, 0x00, 0x91, 0x02, 0x85, 0x19, 0x75, 0x08, 0x95, 0x04, 0x15, 0x00,
        0x26, 0xff, 0x00, 0x09, 0xc6, 0x81, 0x02, 0xc0, 0x06, 0x0f, 0xff, 0x09, 0x50, 0xa1, 0x01, 0x85,
        0x22, 0x75, 0x20, 0x95, 0x01, 0x17, 0x00, 0x00, 0x00, 0x80, 0x27, 0xff, 0xff, 0xff, 0x7f, 0x09,
        0x72, 0x81, 0x02, 0x09, 0x73, 0x81, 0x02, 0x09, 0x74, 0x81, 0x02, 0x09, 0x75, 0x81, 0x02, 0xc0,
    ];

    #[test]
    fn first_finger_is_a_pointer() {
        let f = parse(SCREEN);
        assert!(f.mouse.is_none());
        let t = f.touch.unwrap();
        assert_eq!((t.id, t.x.max, t.y.max), (Some(1), 3600, 2256));
        // As it sent them: a finger down, and lifted.
        for (first, down) in [(0x07, 1), (0x04, 0)] {
            let r = [1, first, 3, 2, 0xdb, 5, 0xdb, 5, 0x31, 5, 0x31, 5, 0, 0];
            let p = t.payload(&r).unwrap();
            assert_eq!((t.buttons(p), t.x.read(p), t.y.read(p)), (down, Some(0x5db), Some(0x531)));
        }
        assert!(t.payload(&[7, 0, 0]).is_none());
    }
}

#[cfg(test)]
mod pen {
    use super::*;

    /// The pen of an ASUS Zenbook UX8402's main screen (ELAN9008).
    const MAIN: &[u8] = &[
        0x05, 0x0d, 0x09, 0x02, 0xa1, 0x01, 0x85, 0x07, 0x35, 0x00, 0x09, 0x20, 0xa1, 0x00, 0x09, 0x32,
        0x09, 0x42, 0x09, 0x44, 0x09, 0x3c, 0x09, 0x45, 0x09, 0x5a, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01,
        0x95, 0x06, 0x81, 0x02, 0x95, 0x02, 0x81, 0x03, 0x05, 0x01, 0x09, 0x30, 0x75, 0x10, 0x95, 0x01,
        0xa4, 0x55, 0x0f, 0x65, 0x11, 0x46, 0x38, 0x01, 0x26, 0x00, 0x4b, 0x81, 0x42, 0x09, 0x31, 0x46,
        0xc3, 0x00, 0x26, 0x00, 0x2f, 0x81, 0x42, 0xb4, 0x05, 0x0d, 0x09, 0x30, 0x26, 0x00, 0x10, 0x81,
        0x02, 0x75, 0x08, 0x95, 0x01, 0x09, 0x3b, 0x25, 0x64, 0x81, 0x42, 0x75, 0x10, 0x95, 0x01, 0x09,
        0x3d, 0xa4, 0x65, 0x14, 0x55, 0x0e, 0x36, 0xd8, 0xdc, 0x46, 0x28, 0x23, 0x16, 0xd8, 0xdc, 0x26,
        0x28, 0x23, 0x81, 0x02, 0x09, 0x3e, 0x81, 0x02, 0x35, 0x00, 0x47, 0xa0, 0x8c, 0x00, 0x00, 0x15,
        0x00, 0x27, 0xa0, 0x8c, 0x00, 0x00, 0x09, 0x3f, 0x81, 0x02, 0xb4, 0x09, 0x56, 0x55, 0x0c, 0x66,
        0x01, 0x10, 0x27, 0xff, 0xff, 0x00, 0x00, 0x47, 0xff, 0xff, 0x00, 0x00, 0x96, 0x01, 0x00, 0x75,
        0x10, 0x81, 0x02, 0x06, 0x00, 0xff, 0x75, 0x08, 0x95, 0x02, 0x09, 0x01, 0x81, 0x02, 0xc0, 0xc0,
    ];

    /// And of its lower one (ELAN9009).
    const LOWER: &[u8] = &[
        0x05, 0x0d, 0x09, 0x02, 0xa1, 0x01, 0x85, 0x07, 0x35, 0x00, 0x09, 0x20, 0xa1, 0x00, 0x09, 0x32,
        0x09, 0x42, 0x09, 0x44, 0x09, 0x3c, 0x09, 0x45, 0x15, 0x00, 0x25, 0x01, 0x75, 0x01, 0x95, 0x05,
        0x81, 0x02, 0x95, 0x03, 0x81, 0x03, 0x05, 0x01, 0x09, 0x30, 0x75, 0x10, 0x95, 0x01, 0xa4, 0x55,
        0x0f, 0x65, 0x11, 0x46, 0x35, 0x01, 0x26, 0x00, 0x4d, 0x81, 0x42, 0x09, 0x31, 0x46, 0x5d, 0x00,
        0x26, 0x00, 0x17, 0x81, 0x42, 0xb4, 0x05, 0x0d, 0x09, 0x30, 0x26, 0x00, 0x10, 0x81, 0x02, 0x75,
        0x08, 0x95, 0x01, 0x09, 0x3b, 0x25, 0x64, 0x81, 0x42, 0x75, 0x10, 0x95, 0x01, 0x09, 0x3d, 0xa4,
        0x65, 0x14, 0x55, 0x0e, 0x36, 0xd8, 0xdc, 0x46, 0x28, 0x23, 0x16, 0xd8, 0xdc, 0x26, 0x28, 0x23,
        0x81, 0x02, 0x09, 0x3e, 0x81, 0x02, 0x35, 0x00, 0x47, 0xa0, 0x8c, 0x00, 0x00, 0x15, 0x00, 0x27,
        0xa0, 0x8c, 0x00, 0x00, 0x09, 0x3f, 0x81, 0x02, 0xb4, 0x06, 0x00, 0xff, 0x75, 0x08, 0x95, 0x02,
        0x09, 0x01, 0x81, 0x02, 0xc0, 0xc0,
    ];

    #[test]
    fn both_pens() {
        for (d, x, y) in [(MAIN, 0x4b00, 0x2f00), (LOWER, 0x4d00, 0x1700)] {
            let f = parse(d);
            assert!(f.touch.is_none() && f.mouse.is_none());
            let p = f.pen.unwrap();
            assert_eq!((p.id, p.x.max, p.y.max, p.pressure.unwrap().max), (Some(7), x, y, 4096));
            assert_eq!(p.barrel2.is_some(), d == MAIN);
            // Bits: in range, tip, barrel, inverted, eraser.
            let at = |bits: u8| p.read(&[7, bits, 0x34, 0x12, 0x78, 0x06, 0x00, 0x08, 0, 0, 0]).unwrap();
            let v = at(1);
            assert_eq!((v.in_range, v.down, v.x, v.y, v.pressure), (true, false, 0x1234, 0x678, 0x800));
            assert_eq!([0, 1, 3, 5, 7, 0x19, 2].map(|b| at(b).buttons()), [0, 0, 1, 2, 2, 1, 0]);
            assert!(p.read(&[1, 0, 0, 0, 0, 0, 0, 0]).is_none());
            assert!(p.read(&[7, 3, 0]).is_none());
        }
    }

    #[test]
    fn beside_the_touch_screen() {
        // A touch screen's collection in front must not disturb it.
        let mut d = touch::SCREEN.to_vec();
        d.extend(MAIN);
        let f = parse(&d);
        assert_eq!((f.touch.unwrap().id, f.pen.unwrap().id), (Some(1), Some(7)));
        assert_eq!(f.pen, parse(MAIN).pen);
    }
}
