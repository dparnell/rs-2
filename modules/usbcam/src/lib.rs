//! Webcams as a loadable module, `USBCAM.KMD` (docs/CAMERA.md): the USB
//! Video Class, for programs `\DEV\CAMERA$`.
//!
//! The kernel's xHCI driver enumerates the device and offers it to this
//! module's USB driver, which claims no endpoints: `attach` reads what
//! cameras its descriptors list (`camera::uvc`). One starts when a program
//! asks for its pictures ([`start`]): the format is negotiated, the
//! alternate setting with enough bandwidth started as the device's stream
//! (DDK 2.7), and a thread puts the packets together ([`run`]) and keeps the
//! last few pictures. It stops when nobody watches any more.
//!
//! The pictures are passed on as the camera sends them (Motion JPEG, YUY2,
//! ...); programs turn them into RGB (`camera::pixels`).
//!
//! References: USB Device Class Definition for Video Devices 1.1 and 1.5
//! and, for what real cameras expect, Linux's uvcvideo.

#![no_std]

extern crate alloc;

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use camera::device::{self, Control, Info, Mode, Picture};
use camera::uvc::{self, Assembler, Probe, Selector};
use rs2_ddk::chardev::{self, CharDevice, Ioctl};
use rs2_ddk::mutex::Mutex;
use rs2_ddk::sync::SpinLock;
use rs2_ddk::usb::{self, Device, Driver, Event, Setup, Stream};
use rs2_ddk::{log, thread, time, UsbClaim, UsbDeviceInfo};

rs2_ddk::module! {
    name: "USB Video (webcams)",
    init: init,
    exit: exit,
}

const GET_DESCRIPTOR: u8 = 6;
const DESC_CONFIG: u16 = 2;
const DESC_STRING: u16 = 3;
const TIMEOUT_MS: u64 = 1000;
/// Cameras take their time over these two (Linux waits 5 s).
const NEGOTIATE_MS: u64 = 5000;
/// Pictures kept for programs that are still reading them.
const KEPT: usize = 4;
/// The stream's packets are fetched in pieces of this size.
const PIECE: usize = 64 * 1024;
const PACKETS: usize = 128;

/// A USB device with cameras: one call for it at a time.
struct Shared {
    dev: Device,
    gone: AtomicBool,
    calls: Mutex<()>,
    /// Signalled when packets wait, or the device went.
    packets: rs2_ddk::Event,
    /// One of its cameras is on (a device has one stream).
    busy: AtomicBool,
}

struct Camera {
    id: u32,
    usb: Arc<Shared>,
    info: UsbDeviceInfo,
    name: String,
    uvc: uvc::Camera,
    /// Starting and stopping, one at a time.
    change: Mutex<()>,
    live: SpinLock<Option<Arc<Live>>>,
}

/// A camera that is on.
struct Live {
    /// The mode it runs in, with the one interval.
    mode: Mode,
    /// (viewer, when it last asked).
    viewers: SpinLock<Vec<(u32, u64)>>,
    pictures: SpinLock<VecDeque<(Picture, Arc<Vec<u8>>)>>,
    waiting: SpinLock<Vec<Arc<rs2_ddk::Event>>>,
    stop: AtomicBool,
    /// Its thread is done.
    ended: AtomicBool,
}

static CAMERAS: SpinLock<Vec<Arc<Camera>>> = SpinLock::new(Vec::new());
static NEXT_CAMERA: AtomicU32 = AtomicU32::new(1);
static NEXT_VIEWER: AtomicU32 = AtomicU32::new(1);
/// Counts cameras that came or went.
static CHANGES: AtomicU32 = AtomicU32::new(0);
/// The module is being unloaded.
static ENDING: AtomicBool = AtomicBool::new(false);

impl Shared {
    fn request(&self, kind: u8, request: u8, value: u16, index: u16, data: &mut [u8], ms: u64) -> Result<usize, usb::Error> {
        let s = Setup { request_type: kind, request, value, index, length: data.len() as u16 };
        self.dev.control(s, data, ms)
    }

    /// A string descriptor in US English, as far as it is ASCII.
    fn string(&self, index: u8) -> Option<String> {
        if index == 0 {
            return None;
        }
        let mut b = [0u8; 255];
        let n = self.request(0x80, GET_DESCRIPTOR, DESC_STRING << 8 | index as u16, 0x0409, &mut b, TIMEOUT_MS).ok()?;
        let n = n.min(b[0] as usize);
        let units = b.get(2..n)?.as_chunks::<2>().0.iter().map(|c| u16::from_le_bytes(*c));
        let s: String = char::decode_utf16(units).map(|c| c.ok().filter(|c| (' '..='~').contains(c)).unwrap_or('?')).collect();
        let s = s.trim();
        (!s.is_empty()).then(|| String::from(s))
    }

    /// The whole configuration descriptor: a camera with many sizes has
    /// one longer than what the xHCI driver reads.
    fn config(&self, index: u8, known: &[u8]) -> Vec<u8> {
        let total = known.get(2..4).map_or(0, |l| u16::from_le_bytes([l[0], l[1]])) as usize;
        if total > known.len() {
            let mut b = alloc::vec![0u8; total.min(usb::CONTROL_MAX)];
            match self.request(0x80, GET_DESCRIPTOR, DESC_CONFIG << 8 | index as u16, 0, &mut b, TIMEOUT_MS) {
                Ok(n) if n > known.len() => {
                    b.truncate(n);
                    return b;
                }
                r => log!("usbcam: the {total}-byte configuration descriptor: {r:?}"),
            }
        }
        known.to_vec()
    }
}

struct Uvc;

impl Driver for Uvc {
    fn probe(&self, _: &UsbDeviceInfo, config: &[u8]) -> Option<UsbClaim> {
        uvc::is_camera(config).then(UsbClaim::default)
    }

    fn attach(&self, dev: Device, info: &UsbDeviceInfo, config: &[u8]) -> bool {
        let Some(packets) = rs2_ddk::Event::new() else { return false };
        let usb = Arc::new(Shared { dev, gone: AtomicBool::new(false), calls: Mutex::new(()), packets, busy: AtomicBool::new(false) });
        let found = uvc::cameras(&usb.config(info.config_index, config));
        if found.is_empty() {
            log!("usbcam: {:04x}:{:04x}: no format this driver knows", info.vendor, info.product);
            return false;
        }
        let mut d = [0u8; 18];
        let _ = usb.request(0x80, GET_DESCRIPTOR, 1 << 8, 0, &mut d, TIMEOUT_MS);
        let product = usb.string(d[15]).unwrap_or_else(|| String::from("USB camera"));
        for (n, c) in found.iter().enumerate() {
            // A device with several has a name for each.
            let name = match (found.len(), usb.string(c.name)) {
                (1, _) => product.clone(),
                (_, Some(own)) => own,
                _ => alloc::format!("{product} {}", n + 1),
            };
            let id = NEXT_CAMERA.fetch_add(1, Ordering::Relaxed);
            log!(
                "usbcam: {name} ({:04x}:{:04x}), class version {:x}.{:02x}, {} sizes, {}",
                info.vendor,
                info.product,
                c.version >> 8,
                c.version & 0xff,
                c.frames.len(),
                if c.settings[0].isochronous() { "isochronous" } else { "bulk" }
            );
            let cam = Camera { id, usb: usb.clone(), info: *info, name, uvc: c.clone(), change: Mutex::new(()), live: SpinLock::new(None) };
            CAMERAS.lock().push(Arc::new(cam));
        }
        CHANGES.fetch_add(1, Ordering::Relaxed);
        true
    }

    fn event(&self, dev: Device, ev: Event<'_>) {
        let gone = match ev {
            Event::Stream => false,
            Event::Gone => true,
            _ => return,
        };
        let mut all = CAMERAS.lock();
        let Some(usb) = all.iter().find(|c| c.usb.dev == dev).map(|c| c.usb.clone()) else { return };
        if gone {
            usb.gone.store(true, Ordering::Release);
            all.retain(|c| c.usb.dev != dev);
            CHANGES.fetch_add(1, Ordering::Relaxed);
        }
        drop(all);
        usb.packets.signal();
    }
}

/// Agree on a format with the camera: what it then sends.
fn negotiate(c: &Camera, frame: &uvc::Frame, interval: u32) -> Result<Probe, usb::Error> {
    let index = c.uvc.streaming as u16;
    let mut p = Probe::new(c.uvc.version, frame, interval);
    let (probe, commit) = ((uvc::VS_PROBE as u16) << 8, (uvc::VS_COMMIT as u16) << 8);
    c.usb.request(0x21, uvc::SET_CUR, probe, index, &mut p.0, NEGOTIATE_MS)?;
    let mut answer = p.clone();
    // (A camera that answers in part keeps to the rest as asked.)
    c.usb.request(0xa1, uvc::GET_CUR, probe, index, &mut answer.0, NEGOTIATE_MS)?;
    if !answer.same_mode(frame) {
        log!("usbcam: {}: does not take {}x{}", c.name, frame.mode.width, frame.mode.height);
        return Err(usb::Error::Failed);
    }
    let mut last = answer.clone();
    c.usb.request(0x21, uvc::SET_CUR, commit, index, &mut last.0, NEGOTIATE_MS)?;
    Ok(answer)
}

fn status(e: usb::Error) -> u32 {
    match e {
        usb::Error::Gone => device::ERROR_GONE,
        usb::Error::Bandwidth => device::ERROR_BUSY,
        _ => device::ERROR_FAILED,
    }
}

/// A new viewer for camera `c`: starts it in the mode asked for, or joins
/// those who watch it already.
fn start(c: &Arc<Camera>, format: u32, width: u32, height: u32, interval: u32) -> Result<(u32, Mode), u32> {
    let _one = c.change.lock();
    let viewer = NEXT_VIEWER.fetch_add(1, Ordering::Relaxed);
    let running = c.live.lock().clone();
    if let Some(l) = running {
        if !l.stop.load(Ordering::Acquire) {
            let mut v = l.viewers.lock();
            // (The last one may have left just now: its thread looks for
            // viewers under this lock.)
            if !v.is_empty() {
                v.push((viewer, time::uptime_ms()));
                return Ok((viewer, l.mode.clone()));
            }
        }
        // It is stopping.
        while !l.ended.load(Ordering::Acquire) {
            time::sleep_ms(2);
        }
        *c.live.lock() = None;
    }
    let (frame, interval) = c.uvc.find(format, width, height, interval).ok_or(device::ERROR_PARAMETER)?;
    if ENDING.load(Ordering::Acquire) || c.usb.gone.load(Ordering::Acquire) {
        return Err(device::ERROR_GONE);
    }
    if c.usb.busy.swap(true, Ordering::AcqRel) {
        return Err(device::ERROR_BUSY);
    }
    let begin = || -> Result<(Probe, usize), usb::Error> {
        let _call = c.usb.calls.lock();
        let p = negotiate(c, frame, interval)?;
        let s = c.uvc.setting(p.payload()).ok_or(usb::Error::Failed)?;
        // A payload in one transfer, if it can be.
        let transfer = (p.payload() as usize).clamp(4096, 65536).next_multiple_of(4096);
        let stream = Stream {
            interface: c.uvc.streaming,
            alternate: s.alternate,
            endpoint: s.endpoint,
            attributes: s.attributes,
            interval: s.interval,
            burst: s.burst,
            companion: s.companion,
            max_packet: s.max_packet,
            bytes_per_interval: s.bytes_per_interval,
            transfer: transfer as u32,
            ..Default::default()
        };
        c.usb.dev.stream_start(&stream)?;
        log!(
            "usbcam: {}: {} {}x{}, payloads of {}, setting {} of {} bytes",
            c.name,
            String::from_utf8_lossy(&format.to_le_bytes()),
            width,
            height,
            p.payload(),
            s.alternate,
            s.bytes()
        );
        Ok((p, transfer))
    };
    let (probe, transfer) = begin().map_err(|e| {
        log!("usbcam: {}: does not start: {e:?}", c.name);
        c.usb.busy.store(false, Ordering::Release);
        status(e)
    })?;
    let interval = if probe.interval() != 0 { probe.interval() } else { interval };
    let mode = Mode { intervals: alloc::vec![interval], ..frame.mode.clone() };
    let live = Arc::new(Live {
        mode: mode.clone(),
        viewers: SpinLock::new(alloc::vec![(viewer, time::uptime_ms())]),
        pictures: SpinLock::new(VecDeque::new()),
        waiting: SpinLock::new(Vec::new()),
        stop: AtomicBool::new(false),
        ended: AtomicBool::new(false),
    });
    let asm = Assembler::new(&mode, &probe, transfer);
    *c.live.lock() = Some(live.clone());
    let (cam, l) = (c.clone(), live.clone());
    if !thread::spawn("camera", move || run(&cam, &l, asm)) {
        end(c, &live);
        return Err(device::ERROR_FAILED);
    }
    Ok((viewer, mode))
}

/// The thread of a camera that is on.
fn run(c: &Camera, l: &Live, mut asm: Assembler) {
    let isoch = c.uvc.settings[0].isochronous();
    let (mut buf, mut lens) = (alloc::vec![0u8; PIECE], [0u32; PACKETS]);
    let mut number = 0;
    while !(l.stop.load(Ordering::Acquire) || thread::stopping() || c.usb.gone.load(Ordering::Acquire)) {
        let Ok(n) = c.usb.dev.stream_recv(&mut buf, &mut lens) else { break };
        let mut at = 0;
        for &len in &lens[..n] {
            let size = (len & !usb::PACKET_ERROR) as usize;
            let (p, lost) = (&buf[at..at + size], len & usb::PACKET_ERROR != 0);
            at += size;
            if let Some(data) = if isoch { asm.packet(p, lost) } else { asm.bulk(p, lost) } {
                number += 1;
                let p = Picture { number, size: data.len() as u32, time: time::uptime_ms() as u32, damaged: asm.damaged };
                let old = {
                    let mut all = l.pictures.lock();
                    all.push_back((p, Arc::new(data)));
                    if all.len() > KEPT { all.pop_front() } else { None }
                };
                drop(old);
                wake(l);
            }
        }
        if n == 0 {
            // Whoever has not asked for a while has ended.
            let now = time::uptime_ms();
            let mut v = l.viewers.lock();
            v.retain(|v| now.saturating_sub(v.1) < device::LEASE_MS);
            if v.is_empty() {
                l.stop.store(true, Ordering::Release);
            }
            drop(v);
            if !l.stop.load(Ordering::Acquire) {
                c.usb.packets.wait(200);
            }
        }
    }
    log!("usbcam: {}: off after {number} pictures, {} damaged", c.name, asm.damaged);
    end(c, l);
}

/// Turn a camera off.
fn end(c: &Camera, l: &Live) {
    {
        let _call = c.usb.calls.lock();
        c.usb.dev.stream_stop();
    }
    c.usb.busy.store(false, Ordering::Release);
    l.stop.store(true, Ordering::Release);
    l.ended.store(true, Ordering::Release);
    wake(l);
}

fn wake(l: &Live) {
    for e in core::mem::take(&mut *l.waiting.lock()) {
        e.signal();
    }
}

/// The camera `viewer` watches; it has asked now.
fn watched(viewer: u32) -> Result<(Arc<Camera>, Arc<Live>), u32> {
    let all = CAMERAS.lock().clone();
    for c in all {
        let Some(l) = c.live.lock().clone() else { continue };
        let found = l.viewers.lock().iter_mut().find(|v| v.0 == viewer).map(|v| v.1 = time::uptime_ms()).is_some();
        if found {
            return Ok((c, l));
        }
    }
    Err(device::ERROR_GONE)
}

/// The newest picture after number `after`.
fn wait(l: &Live, after: u32, ms: u32) -> Result<Picture, u32> {
    let end = time::uptime_ms() + ms.min(device::WAIT_MAX_MS) as u64;
    let event = Arc::new(rs2_ddk::Event::new().ok_or(device::ERROR_FAILED)?);
    loop {
        // (Listed first: a picture that comes now is not missed.)
        l.waiting.lock().push(event.clone());
        let newest = l.pictures.lock().back().map(|p| p.0);
        let r = match newest {
            Some(p) if p.number != after => Ok(p),
            _ if l.stop.load(Ordering::Acquire) => Err(device::ERROR_GONE),
            _ => {
                let now = time::uptime_ms();
                if now < end && !thread::interrupted() {
                    event.wait(end - now);
                    l.waiting.lock().retain(|e| !Arc::ptr_eq(e, &event));
                    continue;
                }
                Err(device::ERROR_TIMEOUT)
            }
        };
        l.waiting.lock().retain(|e| !Arc::ptr_eq(e, &event));
        return r;
    }
}

fn get(c: &Camera, s: Selector, request: u8) -> Result<i32, usb::Error> {
    let mut b = [0u8; 4];
    c.usb.request(0xa1, request, (s.selector as u16) << 8, (s.unit as u16) << 8 | c.uvc.control as u16, &mut b[..s.len], TIMEOUT_MS)?;
    Ok(s.value(&b))
}

fn get_control(c: &Camera, which: u32) -> Result<Control, u32> {
    let s = c.uvc.control(which).ok_or(device::ERROR_NOT_SUPPORTED)?;
    let _call = c.usb.calls.lock();
    let value = get(c, s, uvc::GET_CUR).map_err(status)?;
    // What a control does not say (switches have no limits) is made up.
    let or = |r: u8, v: i32| get(c, s, r).unwrap_or(v);
    let switch = matches!(which, device::CONTROL_AUTO_WHITE_BALANCE | device::CONTROL_AUTO_FOCUS);
    let max = match which {
        device::CONTROL_EXPOSURE_MODE => 8,
        device::CONTROL_POWER_LINE => 2,
        _ => 1,
    };
    let (min, max) = if switch { (0, 1) } else { (or(uvc::GET_MIN, 0), or(uvc::GET_MAX, max)) };
    Ok(Control { min, max, step: if switch { 1 } else { or(uvc::GET_RES, 1).max(1) }, default: or(uvc::GET_DEF, value), value })
}

fn set_control(c: &Camera, which: u32, value: u32) -> Result<(), u32> {
    let s = c.uvc.control(which).ok_or(device::ERROR_NOT_SUPPORTED)?;
    let _call = c.usb.calls.lock();
    let mut b = value.to_le_bytes();
    c.usb
        .request(0x21, uvc::SET_CUR, (s.selector as u16) << 8, (s.unit as u16) << 8 | c.uvc.control as u16, &mut b[..s.len], TIMEOUT_MS)
        .map(|_| ())
        .map_err(status)
}

struct CameraDevice;

/// Give `b` back to the program: its buffer has to hold all of it.
fn answer(io: &mut Ioctl, b: &[u8]) -> Result<(), u32> {
    io.data.get_mut(..b.len()).ok_or(device::ERROR_PARAMETER)?.copy_from_slice(b);
    io.data_out = b.len();
    Ok(())
}

impl CharDevice for CameraDevice {
    fn ioctl(&self, io: &mut Ioctl) -> Result<(), u32> {
        if io.category != device::CATEGORY {
            return Err(device::ERROR_PARAMETER);
        }
        let w = device::words(io.params);
        let need = |n: usize| if w.len() >= n { Ok(()) } else { Err(device::ERROR_PARAMETER) };
        let camera = |id: u32| CAMERAS.lock().iter().find(|c| c.id == id).cloned().ok_or(device::ERROR_GONE);
        match io.function {
            device::COUNT => {
                let n = CAMERAS.lock().len() as u32;
                answer(io, &device::bytes(&[n, CHANGES.load(Ordering::Relaxed)]))
            }
            device::INFO => {
                need(1)?;
                let c = CAMERAS.lock().get(w[0] as usize).cloned().ok_or(device::ERROR_NO_MORE)?;
                let live = c.live.lock().clone();
                let info = Info {
                    camera: c.id,
                    vendor: c.info.vendor,
                    product: c.info.product,
                    viewers: live.map_or(0, |l| l.viewers.lock().len() as u32),
                    modes: c.uvc.frames.len() as u32,
                    name: c.name.clone(),
                };
                answer(io, &info.to_bytes())
            }
            device::MODE => {
                need(2)?;
                let c = camera(w[0])?;
                let f = c.uvc.frames.get(w[1] as usize).ok_or(device::ERROR_NO_MORE)?;
                answer(io, &f.mode.to_bytes())
            }
            device::START => {
                need(5)?;
                if io.data.len() < 4 + Mode::SIZE {
                    return Err(device::ERROR_PARAMETER);
                }
                let (viewer, mode) = start(&camera(w[0])?, w[1], w[2], w[3], w[4])?;
                let mut b = device::bytes(&[viewer]);
                b.extend(mode.to_bytes());
                answer(io, &b)
            }
            device::STOP => {
                need(1)?;
                let (c, l) = watched(w[0])?;
                let last = {
                    let mut v = l.viewers.lock();
                    v.retain(|v| v.0 != w[0]);
                    v.is_empty()
                };
                if last {
                    l.stop.store(true, Ordering::Release);
                    c.usb.packets.signal();
                    // (So that the next START finds the device free, also
                    // for another camera of it.)
                    while !l.ended.load(Ordering::Acquire) && !thread::interrupted() {
                        time::sleep_ms(2);
                    }
                }
                Ok(())
            }
            device::WAIT => {
                need(3)?;
                let (_, l) = watched(w[0])?;
                let p = wait(&l, w[1], w[2])?;
                answer(io, &p.to_bytes())
            }
            device::READ => {
                need(3)?;
                let (_, l) = watched(w[0])?;
                let data = l.pictures.lock().iter().find(|p| p.0.number == w[1]).map(|p| p.1.clone()).ok_or(device::ERROR_TOO_LATE)?;
                let from = data.get(w[2] as usize..).ok_or(device::ERROR_PARAMETER)?;
                let n = from.len().min(io.data.len());
                answer(io, &from[..n])
            }
            device::GET_CONTROL => {
                need(2)?;
                let v = get_control(&*camera(w[0])?, w[1])?;
                answer(io, &v.to_bytes())
            }
            device::SET_CONTROL => {
                need(3)?;
                set_control(&*camera(w[0])?, w[1], w[2])
            }
            _ => Err(device::ERROR_PARAMETER),
        }
    }

    fn cancel(&self) {
        stop_all();
    }
}

fn stop_all() {
    ENDING.store(true, Ordering::Release);
    let all = CAMERAS.lock().clone();
    for c in all {
        if let Some(l) = c.live.lock().clone() {
            l.stop.store(true, Ordering::Release);
            c.usb.packets.signal();
            wake(&l);
        }
    }
}

fn init(_args: &str) -> bool {
    // (The device first: a program that sees a camera can open it.)
    chardev::register(device::NAME, CameraDevice) && usb::register(Uvc)
}

/// Unloading: the cameras' threads end and stop their streams; what is left
/// of those the kernel takes down with the devices.
fn exit() {
    stop_all();
    CAMERAS.lock().clear();
}
