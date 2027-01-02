//! A webcam for tests in QEMU, which has none of its own: a library with
//! libusb's interface (the part QEMU's `usb-host` device uses) behind
//! which there is one USB device, a camera of the USB Video Class.
//! `cargo xtask run --usb-camera[=OPTIONS]` builds it and has QEMU load it
//! instead of libusb (docs/CAMERA.md). Nothing of the host is touched.
//!
//! The camera shows colour bars with a white line moving over them and
//! its picture's number (0-15) in four black or white blocks at the
//! bottom (`picture`), which CAMERA.EXE's self-test checks.
//!
//! Options (`RS2_FAKECAM`, separated by commas): `bulk` (instead of
//! isochronous), `super` (USB 3), `uvc15` (class version 1.5), `two` (a
//! second, infrared camera in the same device), `notables` (Motion JPEG
//! without Huffman tables), `loss` (every 2000th packet is missing),
//! `refuse` (takes only the two smallest alternate settings' bandwidth).

#![allow(non_camel_case_types, clippy::missing_safety_doc, clippy::not_unsafe_ptr_arg_deref)]

mod descriptors;
mod picture;

use std::collections::VecDeque;
use std::ffi::{c_int, c_short, c_uchar, c_uint, c_void};
use std::sync::{Arc, LazyLock, Mutex};
use std::time::{Duration, Instant};

pub struct Options {
    pub bulk: bool,
    pub super_speed: bool,
    pub uvc15: bool,
    pub two: bool,
    pub notables: bool,
    pub loss: bool,
    pub refuse: bool,
}

pub static OPTIONS: LazyLock<Options> = LazyLock::new(|| {
    let s = std::env::var("RS2_FAKECAM").unwrap_or_default();
    let on = |w: &str| s.split(',').any(|o| o == w);
    for o in s.split(',').filter(|o| !o.is_empty()) {
        if !["bulk", "super", "uvc15", "two", "notables", "loss", "refuse", "isoch"].contains(&o) {
            eprintln!("fakecam: unknown option {o}");
        }
    }
    Options { bulk: on("bulk"), super_speed: on("super"), uvc15: on("uvc15"), two: on("two"), notables: on("notables"), loss: on("loss"), refuse: on("refuse") }
});

static USB: LazyLock<descriptors::Usb> = LazyLock::new(descriptors::build);

// ---- libusb's types ----

#[repr(C)]
#[derive(Clone, Copy)]
struct IsoPacket {
    length: c_uint,
    actual_length: c_uint,
    status: c_int,
}

type Callback = extern "C" fn(*mut Transfer);

#[repr(C)]
pub struct Transfer {
    dev_handle: *mut c_void,
    flags: u8,
    endpoint: c_uchar,
    kind: c_uchar,
    timeout: c_uint,
    status: c_int,
    length: c_int,
    actual_length: c_int,
    callback: Option<Callback>,
    user_data: *mut c_void,
    buffer: *mut c_uchar,
    num_iso_packets: c_int,
    iso: [IsoPacket; 0],
}

#[repr(C)]
struct PollFd {
    fd: c_int,
    events: c_short,
}

#[repr(C)]
pub struct Timeval {
    sec: isize,
    usec: i32,
}

const COMPLETED: c_int = 0;
const TIMED_OUT: c_int = 2;
const CANCELLED: c_int = 3;
const STALL: c_int = 4;
const ISOCHRONOUS: u8 = 1;
const ERROR_NOT_FOUND: c_int = -5;

unsafe extern "C" {
    fn calloc(n: usize, size: usize) -> *mut c_void;
    fn free(p: *mut c_void);
    fn pipe(fds: *mut c_int) -> c_int;
    fn fcntl(fd: c_int, cmd: c_int, arg: c_int) -> c_int;
    fn read(fd: c_int, b: *mut c_void, n: usize) -> isize;
    fn write(fd: c_int, b: *const c_void, n: usize) -> isize;
}

// ---- The camera ----

/// One video function of the device and what it does.
#[derive(Default)]
struct Function {
    probe: Vec<u8>,
    alternate: u8,
    stream: Option<Stream>,
}

struct Stream {
    pictures: Arc<Vec<Vec<u8>>>,
    interval: Duration,
    /// The largest payload, as committed.
    payload: usize,
    next: Instant,
    count: u64,
    /// The position in the picture being sent, if one is.
    at: Option<usize>,
    /// Bytes still to come of a bulk payload.
    rest: VecDeque<u8>,
    toggle: u8,
    /// When the next isochronous packet is due.
    clock: Instant,
    packets: u64,
}

struct State {
    fds: [c_int; 2],
    functions: [Function; 2],
    controls: std::collections::HashMap<(u8, u8), i32>,
    queued: VecDeque<usize>,
    done: VecDeque<usize>,
}

static STATE: LazyLock<Mutex<State>> = LazyLock::new(|| {
    let mut fds = [0; 2];
    unsafe {
        pipe(fds.as_mut_ptr());
        for f in fds {
            // O_NONBLOCK
            fcntl(f, 4, if cfg!(target_os = "macos") { 4 } else { 0o4000 });
        }
    }
    std::thread::spawn(clock);
    Mutex::new(State { fds, functions: Default::default(), controls: Default::default(), queued: VecDeque::new(), done: VecDeque::new() })
});

fn say(s: &str) {
    eprintln!("fakecam: {s}");
}

impl Stream {
    /// The next payload: its header and data, at most `max` bytes. None
    /// until the next picture is due.
    fn payload(&mut self, max: usize, now: Instant) -> Option<Vec<u8>> {
        let at = match self.at {
            Some(a) => a,
            None => {
                if now < self.next {
                    return None;
                }
                self.next += self.interval;
                if self.next + self.interval * 3 < now {
                    self.next = now;
                }
                0
            }
        };
        let p = &self.pictures[self.count as usize % self.pictures.len()];
        let n = (p.len() - at).min(max - 12);
        let last = at + n == p.len();
        // With the time stamps real cameras send.
        let mut b = vec![12, 0x8c | self.toggle | (last as u8) << 1, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
        b.extend(&p[at..at + n]);
        self.at = (!last).then_some(at + n);
        if last {
            self.toggle ^= 1;
            self.count += 1;
        }
        Some(b)
    }
}

/// The device's own time: what it sends is put into waiting transfers.
fn clock() {
    loop {
        std::thread::sleep(Duration::from_micros(500));
        let mut s = STATE.lock().unwrap();
        let s = &mut *s;
        let now = Instant::now();
        let mut finished = false;
        let mut left = VecDeque::new();
        while let Some(t) = s.queued.pop_front() {
            let tr = unsafe { &mut *(t as *mut Transfer) };
            let f = &mut s.functions[(tr.endpoint & 0xf) as usize - 1];
            let done = match &mut f.stream {
                Some(st) if tr.kind == ISOCHRONOUS => isochronous(st, tr, now),
                Some(st) => bulk(st, tr, now),
                None => false,
            };
            if done {
                finished = true;
                s.done.push_back(t);
            } else {
                left.push_back(t);
            }
        }
        s.queued = left;
        if finished {
            unsafe { write(s.fds[1], [1u8].as_ptr().cast(), 1) };
        }
    }
}

fn isochronous(s: &mut Stream, t: &mut Transfer, now: Instant) -> bool {
    let n = t.num_iso_packets as u32;
    // 125 us each (the endpoints' bInterval is 1). A camera does not wait
    // for its host, but this one does not get far ahead either.
    let took = Duration::from_micros(125) * n;
    if s.clock + Duration::from_millis(20) < now {
        s.clock = now - Duration::from_millis(20);
    }
    if s.clock + took > now {
        return false;
    }
    s.clock += took;
    let iso = unsafe { std::slice::from_raw_parts_mut(t.iso.as_mut_ptr(), n as usize) };
    let mut at = 0;
    for p in iso {
        p.status = COMPLETED;
        p.actual_length = 0;
        if let Some(b) = s.payload(s.payload.min(p.length as usize), now) {
            s.packets += 1;
            if !(OPTIONS.loss && s.packets.is_multiple_of(2000)) {
                unsafe { std::ptr::copy_nonoverlapping(b.as_ptr(), t.buffer.add(at), b.len()) };
                p.actual_length = b.len() as u32;
            }
        }
        at += p.length as usize;
    }
    t.status = COMPLETED;
    true
}

fn bulk(s: &mut Stream, t: &mut Transfer, now: Instant) -> bool {
    if s.rest.is_empty() {
        match s.payload(s.payload, now) {
            Some(b) => s.rest = b.into(),
            None => return false,
        }
    }
    let n = s.rest.len().min(t.length as usize);
    for (i, b) in s.rest.drain(..n).enumerate() {
        unsafe { *t.buffer.add(i) = b };
    }
    t.actual_length = n as i32;
    t.status = COMPLETED;
    true
}

// ---- Control requests ----

const SET_CUR: u8 = 0x01;
const GET_CUR: u8 = 0x81;
const GET_MIN: u8 = 0x82;
const GET_MAX: u8 = 0x83;
const GET_RES: u8 = 0x84;
const GET_LEN: u8 = 0x85;
const GET_INFO: u8 = 0x86;
const GET_DEF: u8 = 0x87;

/// (unit, selector, bytes, min, max, step, default) of the controls.
const CONTROLS: [(u8, u8, usize, i32, i32, i32, i32); 7] = [
    (2, 0x02, 2, -64, 64, 1, 0),           // brightness
    (2, 0x03, 2, 0, 95, 1, 32),            // contrast
    (2, 0x07, 2, 0, 100, 1, 64),           // saturation
    (2, 0x05, 1, 0, 2, 1, 1),              // power line frequency
    (2, 0x0b, 1, 0, 1, 1, 1),              // automatic white balance
    (1, 0x02, 1, 0, 8, 1, 8),              // exposure mode
    (1, 0x04, 4, 1, 10000, 1, 156),        // exposure time
];

impl State {
    /// A control request: what it answers, None for a stall.
    fn control(&mut self, setup: &[u8], data: &[u8]) -> Option<Vec<u8>> {
        let (kind, request) = (setup[0], setup[1]);
        let w = |i: usize| u16::from_le_bytes([setup[i], setup[i + 1]]);
        let (value, index, len) = (w(2), w(4), w(6) as usize);
        let (hi, lo) = ((value >> 8) as u8, value as u8);
        let mut out = match (kind, request) {
            (0x80, 6) => match hi {
                1 => USB.device.clone(),
                2 if lo == 0 => USB.config.clone(),
                3 => descriptors::string(lo)?,
                15 if OPTIONS.super_speed => descriptors::BOS.to_vec(),
                _ => return None,
            },
            (0x80..=0x82, 0) => vec![0, 0],
            (0x00..=0x02, 1 | 3) => vec![],
            (0x21 | 0xa1, _) => return self.class(request, hi, (index >> 8) as u8, index as u8, data, len),
            _ => return None,
        };
        out.truncate(len);
        Some(out)
    }

    fn class(&mut self, request: u8, selector: u8, unit: u8, interface: u8, data: &[u8], len: usize) -> Option<Vec<u8>> {
        // Interfaces 0 and 1 are the first camera, 2 and 3 the second.
        if interface % 2 == 1 && unit == 0 {
            return self.streaming(request, selector, interface as usize / 2, data, len);
        }
        let c = CONTROLS.iter().find(|c| c.0 == unit && c.1 == selector && interface == 0)?;
        let v = match request {
            SET_CUR => {
                let mut b = [0; 4];
                b[..c.2].copy_from_slice(data.get(..c.2)?);
                let v = if c.2 == 2 { i16::from_le_bytes([b[0], b[1]]) as i32 } else { i32::from_le_bytes(b) };
                if v < c.3 || v > c.4 {
                    return None;
                }
                say(&format!("control {unit}/{selector} = {v}"));
                self.controls.insert((unit, selector), v);
                return Some(vec![]);
            }
            GET_CUR => *self.controls.get(&(unit, selector)).unwrap_or(&c.6),
            GET_MIN => c.3,
            GET_MAX => c.4,
            GET_RES => c.5,
            GET_DEF => c.6,
            GET_INFO => return Some(vec![3]),
            GET_LEN => return Some(vec![c.2 as u8, 0]),
            _ => return None,
        };
        let mut b = v.to_le_bytes().to_vec();
        b.truncate(c.2.min(len));
        Some(b)
    }

    /// Probe and commit.
    fn streaming(&mut self, request: u8, selector: u8, n: usize, data: &[u8], len: usize) -> Option<Vec<u8>> {
        let size = if OPTIONS.uvc15 { 48 } else { 34 };
        let f = &mut self.functions[n];
        match (request, selector) {
            (SET_CUR, 1 | 2) => {
                if data.len() < 26 {
                    return None;
                }
                let mut p = data.to_vec();
                p.resize(size, 0);
                let (format, frame) = (p[2] as usize, p[3] as usize);
                let Some(m) = USB.modes.iter().find(|m| m.function == n && m.format == format && m.frame == frame) else {
                    say(&format!("no format {format}, frame {frame}"));
                    return None;
                };
                // The nearest interval it has.
                let asked = u32::from_le_bytes(p[4..8].try_into().unwrap());
                let interval = *m.intervals.iter().min_by_key(|i| i.abs_diff(asked)).unwrap();
                p[4..8].copy_from_slice(&interval.to_le_bytes());
                let payload = if OPTIONS.bulk {
                    32768
                } else {
                    // What it takes for the picture's largest size, and a
                    // quarter more.
                    let bytes = m.largest() as u64 * 1250 * 5 / 4 / interval as u64 + 12;
                    *descriptors::SIZES.iter().find(|s| **s as u64 >= bytes).unwrap_or(descriptors::SIZES.last().unwrap()) as u32
                };
                p[18..22].copy_from_slice(&(m.largest() as u32).to_le_bytes());
                p[22..26].copy_from_slice(&payload.to_le_bytes());
                f.probe = p;
                if selector == 2 {
                    say(&format!("camera {n}: {} {}x{}, {:.1} a second, payloads of {payload}", m.name(), m.width, m.height, 1e7 / interval as f64));
                    f.stream = Some(Stream {
                        pictures: picture::all(m),
                        interval: Duration::from_nanos(interval as u64 * 100),
                        payload: payload as usize,
                        next: Instant::now() + Duration::from_millis(100),
                        count: 0,
                        at: None,
                        rest: VecDeque::new(),
                        toggle: 0,
                        clock: Instant::now(),
                        packets: 0,
                    });
                }
                Some(vec![])
            }
            (GET_CUR | GET_MIN | GET_MAX | GET_DEF, 1 | 2) => {
                let mut p = f.probe.clone();
                p.resize(size, 0);
                p.truncate(len);
                Some(p)
            }
            (GET_LEN, 1 | 2) => Some(vec![size as u8, 0]),
            (GET_INFO, 1 | 2) => Some(vec![3]),
            _ => None,
        }
    }
}

// ---- libusb's functions ----

#[unsafe(no_mangle)]
pub extern "C" fn libusb_init(ctx: *mut *mut c_void) -> c_int {
    let n = USB.modes.len();
    say(&format!("one camera with {n} modes, {}", if OPTIONS.bulk { "bulk" } else { "isochronous" }));
    if !ctx.is_null() {
        unsafe { *ctx = 1 as *mut c_void };
    }
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_set_option(_ctx: *mut c_void, _o: c_int) -> c_int {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_get_pollfds(_ctx: *mut c_void) -> *const *const c_void {
    let fd = STATE.lock().unwrap().fds[0];
    unsafe {
        let list = calloc(2, size_of::<usize>()) as *mut *const c_void;
        *list = Box::leak(Box::new(PollFd { fd, events: 1 })) as *const PollFd as *const c_void;
        list as *const *const c_void
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_set_pollfd_notifiers(_ctx: *mut c_void, _a: *const c_void, _r: *const c_void, _u: *mut c_void) {}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_handle_events_timeout(_ctx: *mut c_void, tv: *const Timeval) -> c_int {
    let wait = unsafe { tv.as_ref() }.map_or(Duration::ZERO, |t| Duration::new(t.sec as u64, t.usec as u32 * 1000));
    let end = Instant::now() + wait;
    loop {
        let (fd, mut done) = {
            let mut s = STATE.lock().unwrap();
            (s.fds[0], std::mem::take(&mut s.done))
        };
        let mut b = [0u8; 256];
        while unsafe { read(fd, b.as_mut_ptr().cast(), b.len()) } == b.len() as isize {}
        let any = !done.is_empty();
        while let Some(t) = done.pop_front() {
            let t = t as *mut Transfer;
            unsafe {
                let flags = (*t).flags;
                if let Some(f) = (*t).callback {
                    f(t);
                }
                if flags & 4 != 0 {
                    libusb_free_transfer(t);
                }
            }
        }
        if any || Instant::now() >= end {
            return 0;
        }
        std::thread::sleep(Duration::from_micros(200));
    }
}

const DEVICE: *mut c_void = 2 as *mut c_void;
const HANDLE: *mut c_void = 3 as *mut c_void;

#[unsafe(no_mangle)]
pub extern "C" fn libusb_get_device_list(_ctx: *mut c_void, list: *mut *mut *mut c_void) -> isize {
    unsafe {
        let l = calloc(2, size_of::<usize>()) as *mut *mut c_void;
        *l = DEVICE;
        *list = l;
    }
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_free_device_list(list: *mut *mut c_void, _unref: c_int) {
    unsafe { free(list as *mut c_void) };
}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_ref_device(d: *mut c_void) -> *mut c_void {
    d
}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_unref_device(_d: *mut c_void) {}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_get_device(_h: *mut c_void) -> *mut c_void {
    DEVICE
}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_open(_d: *mut c_void, h: *mut *mut c_void) -> c_int {
    unsafe { *h = HANDLE };
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_wrap_sys_device(_ctx: *mut c_void, _fd: isize, _h: *mut *mut c_void) -> c_int {
    -12
}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_close(_h: *mut c_void) {
    let mut s = STATE.lock().unwrap();
    s.functions = Default::default();
    s.controls.clear();
}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_get_bus_number(_d: *mut c_void) -> u8 {
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_get_device_address(_d: *mut c_void) -> u8 {
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_get_port_numbers(_d: *mut c_void, ports: *mut u8, _n: c_int) -> c_int {
    unsafe { *ports = 1 };
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_get_device_speed(_d: *mut c_void) -> c_int {
    if OPTIONS.super_speed { 4 } else { 3 }
}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_get_device_descriptor(_d: *mut c_void, out: *mut u8) -> c_int {
    unsafe { std::ptr::copy_nonoverlapping(USB.device.as_ptr(), out, 18) };
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_get_active_config_descriptor(_d: *mut c_void, out: *mut *const c_void) -> c_int {
    unsafe { *out = descriptors::tree(&USB.config) };
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_get_config_descriptor(d: *mut c_void, n: u8, out: *mut *const c_void) -> c_int {
    if n == 0 { libusb_get_active_config_descriptor(d, out) } else { ERROR_NOT_FOUND }
}

/// (It is kept: there is only the one.)
#[unsafe(no_mangle)]
pub extern "C" fn libusb_free_config_descriptor(_c: *mut c_void) {}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_get_ss_endpoint_companion_descriptor(_ctx: *mut c_void, e: *const descriptors::Endpoint, out: *mut *const c_void) -> c_int {
    match descriptors::companion(unsafe { &*e }) {
        Some(c) => {
            unsafe { *out = c };
            0
        }
        None => ERROR_NOT_FOUND,
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_free_ss_endpoint_companion_descriptor(c: *mut c_void) {
    unsafe { free(c) };
}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_get_string_descriptor_ascii(_h: *mut c_void, n: u8, out: *mut u8, len: c_int) -> c_int {
    let Some(s) = descriptors::text(n) else { return -1 };
    let k = s.len().min(len as usize - 1);
    unsafe {
        std::ptr::copy_nonoverlapping(s.as_ptr(), out, k);
        *out.add(k) = 0;
    }
    k as c_int
}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_kernel_driver_active(_h: *mut c_void, _i: c_int) -> c_int {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_detach_kernel_driver(_h: *mut c_void, _i: c_int) -> c_int {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_attach_kernel_driver(_h: *mut c_void, _i: c_int) -> c_int {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_claim_interface(_h: *mut c_void, _i: c_int) -> c_int {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_release_interface(_h: *mut c_void, _i: c_int) -> c_int {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_set_configuration(_h: *mut c_void, _c: c_int) -> c_int {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_reset_device(h: *mut c_void) -> c_int {
    libusb_close(h);
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_clear_halt(_h: *mut c_void, endpoint: c_uchar) -> c_int {
    // How a host stops a bulk camera.
    if OPTIONS.bulk && endpoint & 0xf != 0 {
        say(&format!("endpoint {endpoint:#x} cleared: off"));
        STATE.lock().unwrap().functions[(endpoint & 0xf) as usize - 1].stream = None;
    }
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_alloc_streams(_h: *mut c_void, _n: u32, _e: *mut u8, _c: c_int) -> c_int {
    -12
}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_free_streams(_h: *mut c_void, _e: *mut u8, _c: c_int) -> c_int {
    -12
}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_transfer_set_stream_id(_t: *mut Transfer, _n: u32) {}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_set_interface_alt_setting(_h: *mut c_void, interface: c_int, alternate: c_int) -> c_int {
    say(&format!("interface {interface}: setting {alternate}"));
    let mut s = STATE.lock().unwrap();
    if interface % 2 == 1 {
        let f = &mut s.functions[interface as usize / 2];
        f.alternate = alternate as u8;
        if alternate == 0 {
            f.stream = None;
        } else if let Some(st) = &mut f.stream {
            let size = descriptors::SIZES[(alternate as usize - 1).min(descriptors::SIZES.len() - 1)];
            if size < st.payload {
                say(&format!("setting {alternate} has {size} bytes, less than the payloads' {}", st.payload));
            }
            st.clock = Instant::now();
        }
    }
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn libusb_alloc_transfer(packets: c_int) -> *mut Transfer {
    unsafe { calloc(1, size_of::<Transfer>() + packets as usize * size_of::<IsoPacket>()) as *mut Transfer }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn libusb_free_transfer(t: *mut Transfer) {
    unsafe {
        if !t.is_null() {
            if (*t).flags & 2 != 0 {
                free((*t).buffer as *mut c_void);
            }
            free(t as *mut c_void);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn libusb_submit_transfer(t: *mut Transfer) -> c_int {
    let tr = unsafe { &mut *t };
    let mut s = STATE.lock().unwrap();
    tr.actual_length = 0;
    tr.status = TIMED_OUT;
    if tr.endpoint & 0xf != 0 {
        s.queued.push_back(t as usize);
        return 0;
    }
    // Control requests are answered at once.
    let b = unsafe { std::slice::from_raw_parts_mut(tr.buffer, tr.length as usize) };
    let (setup, data) = b.split_at_mut(8);
    match s.control(setup, data) {
        Some(out) => {
            tr.status = COMPLETED;
            if setup[0] & 0x80 != 0 {
                let n = out.len().min(data.len());
                data[..n].copy_from_slice(&out[..n]);
                tr.actual_length = n as i32;
            } else {
                tr.actual_length = data.len() as i32;
            }
        }
        None => tr.status = STALL,
    }
    s.done.push_back(t as usize);
    unsafe { write(s.fds[1], [1u8].as_ptr().cast(), 1) };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn libusb_cancel_transfer(t: *mut Transfer) -> c_int {
    let mut s = STATE.lock().unwrap();
    let Some(i) = s.queued.iter().position(|q| *q == t as usize) else { return ERROR_NOT_FOUND };
    s.queued.remove(i);
    unsafe { (*t).status = CANCELLED };
    s.done.push_back(t as usize);
    unsafe { write(s.fds[1], [1u8].as_ptr().cast(), 1) };
    0
}
