//! The camera's descriptors, raw and as libusb's structures.

use std::ffi::{c_int, c_void};

use crate::OPTIONS;

/// Bytes per 125 us of the alternate settings 1, 2, ...
pub const SIZES: [usize; 6] = [192, 512, 1024, 1600, 2048, 3072];

pub struct Mode {
    pub function: usize,
    /// The format's and frame's numbers, from 1.
    pub format: usize,
    pub frame: usize,
    /// M: Motion JPEG, Y: YUY2, N: NV12, G: grey.
    pub kind: char,
    pub width: u32,
    pub height: u32,
    /// In 100 ns.
    pub intervals: Vec<u32>,
}

impl Mode {
    pub fn name(&self) -> &'static str {
        match self.kind {
            'M' => "Motion JPEG",
            'Y' => "YUY2",
            'N' => "NV12",
            _ => "infrared",
        }
    }

    /// The largest picture, in bytes.
    pub fn largest(&self) -> usize {
        let n = (self.width * self.height) as usize;
        match self.kind {
            'M' => n / 3,
            'Y' => n * 2,
            'N' => n * 3 / 2,
            _ => n,
        }
    }
}

pub struct Usb {
    pub device: Vec<u8>,
    pub config: Vec<u8>,
    pub modes: Vec<Mode>,
}

pub const BOS: [u8; 22] = [5, 15, 22, 0, 2, 7, 16, 2, 2, 0, 0, 0, 10, 16, 3, 0, 0x0e, 0, 1, 10, 0xff, 7];

/// The strings' texts.
pub fn text(n: u8) -> Option<&'static str> {
    ["rs2", "rs2 Test Camera", "0001", "Colour camera", "Infrared camera"].get((n as usize).checked_sub(1)?).copied()
}

pub fn string(n: u8) -> Option<Vec<u8>> {
    let mut b = vec![0, 3];
    if n == 0 {
        b.extend([9, 4]);
    } else {
        b.extend(text(n)?.encode_utf16().flat_map(|u| u.to_le_bytes()));
    }
    b[0] = b.len() as u8;
    Some(b)
}

fn guid(name: &[u8; 4]) -> Vec<u8> {
    [name.as_slice(), &[0, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71]].concat()
}

/// A camera's formats: kind, sizes, pictures a second.
type Formats = Vec<(char, Vec<(u32, u32, Vec<u32>)>)>;

fn formats(function: usize) -> Formats {
    if function == 1 {
        return vec![('G', vec![(340, 340, vec![30, 15])])];
    }
    vec![
        ('M', vec![(1280, 720, vec![30, 15]), (640, 480, vec![30, 15, 5]), (1920, 1080, vec![30]), (320, 240, vec![30])]),
        ('Y', vec![(640, 480, vec![30, 15]), (320, 240, vec![30, 15]), (160, 120, vec![30]), (1280, 720, vec![5])]),
        ('N', vec![(640, 480, vec![30]), (322, 242, vec![15])]),
    ]
}

pub fn build() -> Usb {
    let (o, mut modes) = (&*OPTIONS, Vec::new());
    let functions = 1 + o.two as usize;
    // Class version 1.5 or 1.1.
    let bcd = if o.uvc15 { 0x50 } else { 0x10 };
    let protocol = o.uvc15 as u8;
    let mut c = vec![9, 2, 0, 0, functions as u8 * 2, 1, 0, 0x80, 250];
    for f in 0..functions {
        let (vc, vs) = (f as u8 * 2, f as u8 * 2 + 1);
        let name = 4 + f as u8;
        // The association, and the control interface.
        c.extend([8, 11, vc, 2, 14, 3, protocol, name]);
        c.extend([9, 4, vc, 0, 0, 14, 1, protocol, name]);
        // Terminal 1 (the sensor), unit 2 (processing), terminal 3 (USB).
        let mut units = vec![18, 0x24, 2, 1, 1, 2, 0, 0, 0, 0, 0, 0, 0, 0, 3, 0x0a, 0, 0];
        if o.uvc15 {
            units.extend([13, 0x24, 5, 2, 1, 0, 0, 3, 0x0b, 0x14, 0, 0, 0]);
        } else {
            units.extend([12, 0x24, 5, 2, 1, 0, 0, 2, 0x0b, 0x14, 0, 0]);
        }
        units.extend([9, 0x24, 3, 3, 1, 1, 0, 2, 0]);
        if f == 1 {
            // The infrared one has no controls.
            units = vec![18, 0x24, 2, 1, 1, 2, 0, 0, 0, 0, 0, 0, 0, 0, 3, 0, 0, 0, 9, 0x24, 3, 3, 1, 1, 0, 1, 0];
        }
        let total = (units.len() + 13) as u16;
        c.extend([13, 0x24, 1, bcd, 1, total as u8, (total >> 8) as u8, 0, 0x6c, 0xdc, 2, 1, vs]);
        c.extend(units);
        // Streaming, without an endpoint (or with the bulk one).
        c.extend([9, 4, vs, 0, o.bulk as u8, 14, 2, protocol, 0]);
        let list = formats(f);
        let mut body = Vec::new();
        for (i, (kind, sizes)) in list.iter().enumerate() {
            let (n, k) = (i as u8 + 1, sizes.len() as u8);
            match kind {
                'M' => body.extend([11, 0x24, 6, n, k, 1, 1, 0, 0, 0, 0]),
                _ => {
                    body.extend([27, 0x24, 4, n, k]);
                    body.extend(match kind {
                        'Y' => guid(b"YUY2"),
                        'N' => guid(b"NV12"),
                        // D3DFMT_L8, as Windows Hello's cameras have.
                        _ => vec![50, 0, 0, 0, 2, 0, 0x10, 0, 0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71],
                    });
                    let bits = match kind {
                        'Y' => 16,
                        'N' => 12,
                        _ => 8,
                    };
                    body.extend([bits, 1, 0, 0, 0, 0]);
                }
            }
            for (j, (w, h, rates)) in sizes.iter().enumerate() {
                let m = Mode { function: f, format: i + 1, frame: j + 1, kind: *kind, width: *w, height: *h, intervals: rates.iter().map(|r| 10_000_000 / r).collect() };
                body.extend([26 + 4 * rates.len() as u8, 0x24, if *kind == 'M' { 7 } else { 5 }, j as u8 + 1, 0]);
                body.extend((*w as u16).to_le_bytes());
                body.extend((*h as u16).to_le_bytes());
                let bits = |r: u32| (m.largest() as u32).wrapping_mul(8 * r).to_le_bytes();
                body.extend(bits(*rates.last().unwrap()));
                body.extend(bits(rates[0]));
                body.extend((m.largest() as u32).to_le_bytes());
                body.extend(m.intervals[0].to_le_bytes());
                body.push(rates.len() as u8);
                for i in &m.intervals {
                    body.extend(i.to_le_bytes());
                }
                modes.push(m);
            }
            // Colour matching.
            body.extend([6, 0x24, 13, 1, 1, 4]);
        }
        let head = 13 + list.len();
        let total = (head + body.len()) as u16;
        let ep = 0x81 + f as u8;
        c.extend([head as u8, 0x24, 1, list.len() as u8, total as u8, (total >> 8) as u8, ep, 0, 3, 0, 0, 0, 1]);
        c.extend(list.iter().map(|_| 0));
        c.extend(body);
        if o.bulk {
            let max: u16 = if o.super_speed { 1024 } else { 512 };
            c.extend([7, 5, ep, 2, max as u8, (max >> 8) as u8, 0]);
            if o.super_speed {
                c.extend([6, 0x30, 15, 0, 0, 0]);
            }
            continue;
        }
        for (i, size) in SIZES.iter().enumerate() {
            c.extend([9, 4, vs, i as u8 + 1, 1, 14, 2, protocol, 0]);
            if o.super_speed {
                // Bursts of 1024-byte packets.
                let (packets, max) = (size.div_ceil(1024), if *size < 1024 { *size } else { 1024 } as u16);
                c.extend([7, 5, ep, 5, max as u8, (max >> 8) as u8, 1]);
                c.extend([6, 0x30, packets as u8 - 1, 0, *size as u8, (*size >> 8) as u8]);
            } else {
                // Up to three packets in 125 us.
                let n = size.div_ceil(1024);
                let max = size.div_ceil(n) as u16 | (n as u16 - 1) << 11;
                c.extend([7, 5, ep, 5, max as u8, (max >> 8) as u8, 1]);
            }
        }
    }
    let n = c.len() as u16;
    c[2..4].copy_from_slice(&n.to_le_bytes());
    let usb: [u8; 2] = if o.super_speed { [0, 3] } else { [0, 2] };
    let ep0 = if o.super_speed { 9 } else { 64 };
    let device = vec![18, 1, usb[0], usb[1], 0xef, 2, 1, ep0, 0x36, 0x1b, 0x52, 0x32, 0, 1, 1, 2, 3, 1];
    Usb { device, config: c, modes }
}

// ---- As libusb's structures ----

#[repr(C)]
pub struct Endpoint {
    length: u8,
    kind: u8,
    address: u8,
    attributes: u8,
    max_packet: u16,
    interval: u8,
    refresh: u8,
    synch: u8,
    extra: *const u8,
    extra_length: c_int,
}

#[repr(C)]
struct Alternate {
    /// bLength to iInterface.
    raw: [u8; 9],
    endpoint: *const Endpoint,
    extra: *const u8,
    extra_length: c_int,
}

#[repr(C)]
struct Interface {
    alternates: *const Alternate,
    count: c_int,
}

#[repr(C)]
struct Config {
    length: u8,
    kind: u8,
    total: u16,
    /// bNumInterfaces to MaxPower.
    raw: [u8; 5],
    interface: *const Interface,
    extra: *const u8,
    extra_length: c_int,
}

fn leak<T>(v: Vec<T>) -> *const T {
    Box::leak(v.into_boxed_slice()).as_ptr()
}

/// The configuration descriptor `c` as a `libusb_config_descriptor`.
pub fn tree(c: &[u8]) -> *const c_void {
    static TREE: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let make = || {
        let mut all: Vec<Vec<([u8; 9], Vec<Endpoint>)>> = Vec::new();
        let mut at = 9;
        while at < c.len() {
            let d = &c[at..at + c[at] as usize];
            match d[1] {
                4 => {
                    if d[2] as usize == all.len() {
                        all.push(Vec::new());
                    }
                    all[d[2] as usize].push((d.try_into().unwrap(), Vec::new()));
                }
                5 => {
                    let next = at + d.len();
                    let extra = if c.get(next + 1) == Some(&0x30) { 6 } else { 0 };
                    let e = Endpoint {
                        length: 7,
                        kind: 5,
                        address: d[2],
                        attributes: d[3],
                        max_packet: u16::from_le_bytes([d[4], d[5]]),
                        interval: d[6],
                        refresh: 0,
                        synch: 0,
                        extra: leak(c[next..next + extra].to_vec()),
                        extra_length: extra as c_int,
                    };
                    all.last_mut().unwrap().last_mut().unwrap().1.push(e);
                }
                _ => {}
            }
            at += d.len();
        }
        let interfaces: Vec<Interface> = all
            .into_iter()
            .map(|i| {
                let count = i.len() as c_int;
                let a = i.into_iter().map(|(raw, e)| Alternate { raw, endpoint: leak(e), extra: std::ptr::null(), extra_length: 0 }).collect();
                Interface { alternates: leak(a), count }
            })
            .collect();
        let raw = c[4..9].try_into().unwrap();
        leak(vec![Config { length: 9, kind: 2, total: c.len() as u16, raw, interface: leak(interfaces), extra: std::ptr::null(), extra_length: 0 }]) as usize
    };
    *TREE.get_or_init(make) as *const c_void
}

/// An endpoint's companion descriptor (to be freed).
pub fn companion(e: &Endpoint) -> Option<*const c_void> {
    unsafe extern "C" {
        fn calloc(n: usize, size: usize) -> *mut c_void;
    }
    if e.extra_length < 6 {
        return None;
    }
    unsafe {
        let p = calloc(1, 8) as *mut u8;
        // (The structure is as the descriptor: 4 bytes and a word.)
        std::ptr::copy_nonoverlapping(e.extra, p, 6);
        Some(p as *const c_void)
    }
}
