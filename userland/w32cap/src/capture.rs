//! The camera as a DirectShow filter: its formats, its settings, and the
//! thread that takes its pictures to the next filters.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};

use camera::device::{self, Mode};

use crate::cam::{self, Driver};
use crate::com::*;
use crate::filter::*;
use crate::sys::*;
use crate::types::Mt;

const IID_STREAMCONFIG: Guid = wdm(0x40);
const IID_PROCAMP: Guid = wdm(0x60);
const IID_CAMERACONTROL: Guid = wdm(0x70);
const IID_PROPERTYSET: Guid = guid(0x31ef_ac30, 0x515c, 0x11d0, [0xa9, 0xaa, 0, 0xaa, 0, 0x61, 0xbe, 0x93]);
const PROPSET_PIN: Guid = guid(0x9b00_f101, 0x1567, 0x11d1, [0xb3, 0xf1, 0, 0xaa, 0, 0x37, 0x61, 0xc5]);
pub const CATEGORY_CAPTURE: Guid = category(0x81);
pub const CATEGORY_PREVIEW: Guid = category(0x82);

/// HRESULT_FROM_WIN32(ERROR_NO_SYSTEM_RESOURCES): what Windows says when
/// another program has the camera.
const BUSY: u32 = 0x8007_05aa;
/// ERROR_DEVICE_NOT_CONNECTED.
const GONE: u32 = 0x8007_048f;

const fn wdm(n: u32) -> Guid {
    guid(0xc6e1_3300 + n, 0x30ac, 0x11d0, [0xa1, 0x8c, 0, 0xa0, 0xc9, 0x11, 0x89, 0x56])
}

const fn category(n: u32) -> Guid {
    guid(0xfb6c_4200 + n, 0x0353, 0x11d1, [0x90, 0x5f, 0, 0, 0xc0, 0xcc, 0x16, 0xba])
}

pub struct Capture {
    camera: u32,
    modes: Vec<Mode>,
    stream: Lock<Option<Arc<Stream>>>,
}

struct Stream {
    quit: AtomicBool,
    tid: AtomicU32,
    done: Event,
}

/// What a camera is known by.
pub struct Device {
    pub camera: u32,
    pub name: String,
    /// As Windows' device paths: the same each time it is plugged in.
    pub path: String,
}

pub fn devices() -> Vec<Device> {
    let Ok(d) = Driver::open() else { return Vec::new() };
    let all = d.cameras();
    let of = |i: usize| {
        let c = &all[i];
        // Which of the cameras of one kind it is.
        let n = all[..i].iter().filter(|o| (o.vendor, o.product) == (c.vendor, c.product)).count();
        let path = alloc::format!("\\\\?\\usb#vid_{:04x}&pid_{:04x}&mi_00#rs2&{n}#{{65e8773d-8f56-11d0-a3b9-00a0c9223196}}\\global", c.vendor, c.product);
        Device { camera: c.camera, name: c.name.clone(), path }
    };
    (0..all.len()).map(of).collect()
}

/// A filter for a camera.
pub fn open(camera: u32) -> Option<Ref> {
    let modes = Driver::open().ok()?.modes(camera);
    if modes.is_empty() {
        return None;
    }
    Some(new(Kind::Capture(Capture { camera, modes, stream: Lock::new(None) }), crate::classes::KS_PROXY).take())
}

fn type_of(m: &Mode) -> Mt {
    Mt::video(m.format, m.width, m.height, m.intervals.first().copied().unwrap_or(333_333))
}

impl Capture {
    /// The types of its modes, the usual one first.
    pub fn types(&self) -> Vec<Mt> {
        let first = cam::usual(&self.modes);
        let rest = self.modes.iter().filter(|m| first.is_none_or(|f| !core::ptr::eq(*m, f)));
        first.into_iter().chain(rest).map(type_of).collect()
    }

    /// The mode of a type, with the interval it asks for.
    fn mode_of(&self, m: &Mt) -> Option<Mode> {
        let p = m.pic()?;
        let m = self.modes.iter().find(|m| (m.format, m.width, m.height) == p.whole())?;
        let near = m.intervals.iter().copied().min_by_key(|i| i.abs_diff(p.interval));
        let interval = if p.interval == 0 { m.intervals.first().copied() } else { near };
        Some(Mode { intervals: interval.into_iter().collect(), ..m.clone() })
    }

    pub fn stop(&self) {
        let Some(s) = self.stream.with(|s| s.take()) else { return };
        s.quit.store(true, Release);
        // (A function of the program's can stop the graph on this thread;
        // or wait for the one that stops it: then not for ever.)
        if s.tid.load(Acquire) != unsafe { GetCurrentThreadId() } && !s.done.wait(5000) {
            crate::log!("the camera's thread does not end");
        }
    }
}

/// The filter leaves the stopped state: the camera starts.
pub fn start(f: &'static Obj) -> u32 {
    let Kind::Capture(c) = &f.kind else { return E_UNEXPECTED };
    let Some(m) = f.pins().iter().find_map(|p| p.st.with(|l| l.mt.clone())) else { return S_OK };
    let Some(mode) = c.mode_of(&m) else { return INVALIDMEDIATYPE };
    let (d, viewer) = match begin(c.camera, &mode) {
        Ok(v) => v,
        Err(e) => {
            crate::log!("the camera does not start: {e}");
            return if e == device::ERROR_BUSY { BUSY } else { GONE };
        }
    };
    let s = Arc::new(Stream { quit: AtomicBool::new(false), tid: AtomicU32::new(0), done: Event::new() });
    c.stream.with(|t| *t = Some(s.clone()));
    let (me, t, camera) = (f.me(), s.clone(), c.camera);
    let ok = spawn(move || {
        t.tid.store(unsafe { GetCurrentThreadId() }, Release);
        unsafe { CoInitializeEx(0, 0) };
        flow(f, &t, d, viewer, camera, &mode);
        // The program may wait for the end with the last reference.
        t.done.post();
        drop(me);
        unsafe { CoUninitialize() };
    });
    if ok {
        S_OK
    } else {
        c.stream.with(|t| *t = None);
        E_OUTOFMEMORY
    }
}

/// Start the camera in just this mode.
fn begin(camera: u32, m: &Mode) -> Result<(Driver, u32), u32> {
    let d = Driver::open()?;
    let (viewer, got) = d.start(camera, m)?;
    if (got.format, got.width, got.height) != (m.format, m.width, m.height) {
        // Another program watches it, in another.
        d.stop(viewer);
        return Err(device::ERROR_BUSY);
    }
    Ok((d, viewer))
}

fn flow(f: &Obj, s: &Stream, mut d: Driver, mut viewer: u32, camera: u32, mode: &Mode) {
    let interval = mode.intervals.first().copied().unwrap_or(333_333) as i64;
    let mut data = Vec::new();
    let mut last = 0;
    let mut open = [true; 2];
    while !s.quit.load(Acquire) {
        let p = match d.wait(viewer, last, 300) {
            Ok(p) => p,
            Err(device::ERROR_TIMEOUT) => continue,
            Err(_) => {
                // Forgotten, after the program took its time with a
                // picture; or the camera is gone.
                match begin(camera, mode) {
                    Ok(v) => (d, viewer) = v,
                    Err(e) => {
                        crate::log!("the camera is gone: {e}");
                        f.notify(EC_DEVICE_LOST, 0, 0);
                        f.pins().iter().for_each(|p| p.end());
                        return;
                    }
                }
                last = 0;
                continue;
            }
        };
        last = p.number;
        if f.state() != RUNNING || d.read(viewer, &p, &mut data).is_err() {
            continue;
        }
        let t = f.stream_time().max(0);
        for (pin, open) in f.pins().iter().zip(&mut open) {
            if !*open || s.quit.load(Acquire) {
                continue;
            }
            match pin.send(&data, (t, t + interval)) {
                S_OK => {}
                // No more is wanted: the stream ends here.
                S_FALSE => {
                    *open = false;
                    pin.end();
                }
                // The graph stops, a filter after another.
                _ => *open = false,
            }
        }
        if open == [false; 2] {
            break;
        }
    }
    d.stop(viewer);
}

// ---- IAMStreamConfig ----

fn camera_of(p: usize) -> (&'static Com<Pin>, &'static Capture) {
    let pin = this::<Pin>(p);
    match &pin.filter().v.kind {
        Kind::Capture(c) => (pin, c),
        _ => unreachable!(),
    }
}

unsafe extern "C" fn set_format(p: usize, mt: usize) -> u32 {
    let (pin, c) = camera_of(p);
    let f = pin.filter();
    if f.state() != STOPPED {
        return NOT_STOPPED;
    }
    let wish = match Mt::read(mt) {
        None => None,
        Some(m) => match c.mode_of(&m) {
            // (Made anew: programs change a width and not the sizes.)
            Some(m) => Some(type_of(&m)),
            None => return INVALIDMEDIATYPE,
        },
    };
    let all = |w: &Option<Mt>| f.pins().iter().for_each(|q| q.st.with(|l| l.wish = w.clone()));
    // Connected pins are connected again with it.
    let ends: Vec<_> = f.pins().iter().filter_map(|q| q.st.with(|l| l.peer.clone().zip(l.mt.clone())).map(|(peer, mt)| (*q, peer, mt))).collect();
    if let Some(w) = wish.as_ref().filter(|w| ends.iter().any(|e| e.2 != **w)) {
        let join = |w: &dyn Fn(&Mt) -> Mt| {
            for (q, peer, _) in &ends {
                call(peer.get(), 5, &[]);
                call(q.face(0), 5, &[]);
            }
            ends.iter().all(|(q, peer, old)| w(old).pass(|m| call(q.face(0), 3, &[peer.get(), m])) == S_OK)
        };
        let before = pin.st.with(|l| l.wish.clone());
        all(&wish);
        if !join(&|_| w.clone()) {
            all(&None);
            join(&|old| old.clone());
            all(&before);
            return INVALIDMEDIATYPE;
        }
    }
    all(&wish);
    S_OK
}

unsafe extern "C" fn get_format(p: usize, o: *mut usize) -> u32 {
    let (pin, c) = camera_of(p);
    let m = pin.st.with(|l| l.mt.clone().or_else(|| l.wish.clone())).or_else(|| c.types().into_iter().next());
    put(o, m.map_or(0, |m| m.give()));
    S_OK
}

unsafe extern "C" fn count_caps(p: usize, n: *mut i32, size: *mut i32) -> u32 {
    put(n, camera_of(p).1.modes.len() as i32);
    put(size, 128);
    S_OK
}

unsafe extern "C" fn stream_caps(p: usize, i: i32, mt: *mut usize, caps: usize) -> u32 {
    if i < 0 {
        return E_INVALIDARG;
    }
    let Some(m) = camera_of(p).1.modes.get(i as usize) else { return S_FALSE };
    let t = type_of(m);
    if caps != 0 {
        // VIDEO_STREAM_CONFIG_CAPS: one size, no cropping or stretching.
        let mut b = [0u32; 32];
        b[..4].copy_from_slice(&device::words(&crate::types::FORMAT_VIDEOINFO));
        let size = [m.width, m.height];
        for at in [5, 7, 9, 15, 17] {
            b[at..at + 2].copy_from_slice(&size);
        }
        // (No steps between the sizes: there is only one.)
        for at in [11, 12, 13, 14] {
            b[at] = 1;
        }
        let of = |i: u32| (crate::pix::size(m.format, m.width, m.height) as u64 * 80_000_000 / i.max(1) as u64).min(i32::MAX as u64) as u32;
        let (min, max) = (m.intervals.iter().min().copied().unwrap_or(333_333), m.intervals.iter().max().copied().unwrap_or(333_333));
        b[26] = min;
        b[28] = max;
        b[30] = of(max);
        b[31] = of(min);
        put_bytes(caps, &device::bytes(&b));
    }
    put(mt, t.give());
    S_OK
}

// ---- IKsPropertySet: which pin it is ----

unsafe extern "C" fn pin_property(p: usize, set: usize, id: u32, _i: usize, _n: u32, o: *mut Guid, size: u32, got: *mut u32) -> u32 {
    if guid_at(set) != PROPSET_PIN {
        return 0x8007_0492; // E_PROP_SET_UNSUPPORTED
    }
    if id != 0 {
        return E_PROP_ID_UNSUPPORTED;
    }
    put(got, 16);
    if !o.is_null() {
        if size < 16 {
            return E_UNEXPECTED;
        }
        put(o, if this::<Pin>(p).name == "Capture" { CATEGORY_CAPTURE } else { CATEGORY_PREVIEW });
    }
    S_OK
}

unsafe extern "C" fn supported(_p: usize, set: usize, id: u32, o: *mut u32) -> u32 {
    if guid_at(set) != PROPSET_PIN {
        return 0x8007_0492;
    }
    if id != 0 {
        return E_PROP_ID_UNSUPPORTED;
    }
    // KSPROPERTY_SUPPORT_GET.
    put(o, 1);
    S_OK
}

// ---- The camera's settings ----

/// The camera's control for a property of IAMVideoProcAmp or
/// IAMCameraControl, and the one that makes it automatic.
fn control(lens: bool, property: i32) -> Option<(u32, u32)> {
    use device::*;
    Some(match (lens, property) {
        (false, 0) => (CONTROL_BRIGHTNESS, 0),
        (false, 1) => (CONTROL_CONTRAST, 0),
        (false, 2) => (CONTROL_HUE, 0),
        (false, 3) => (CONTROL_SATURATION, 0),
        (false, 4) => (CONTROL_SHARPNESS, 0),
        (false, 5) => (CONTROL_GAMMA, 0),
        (false, 7) => (CONTROL_WHITE_BALANCE, CONTROL_AUTO_WHITE_BALANCE),
        (false, 8) => (CONTROL_BACKLIGHT, 0),
        (false, 9) => (CONTROL_GAIN, 0),
        (true, 3) => (CONTROL_ZOOM, 0),
        (true, 4) => (CONTROL_EXPOSURE, CONTROL_EXPOSURE_MODE),
        (true, 6) => (CONTROL_FOCUS, CONTROL_AUTO_FOCUS),
        _ => return None,
    })
}

/// Windows' exposure is the seconds' logarithm to the base 2, the camera's
/// in units of 100 microseconds.
fn exposure(e: i32) -> i32 {
    if e < 0 { 10_000 >> (-e).min(31) } else { 10_000i32.saturating_mul(1 << e.min(15)) }
}

fn log_exposure(v: i32) -> i32 {
    (-13..=6).min_by_key(|&e| exposure(e).abs_diff(v)).unwrap_or(0)
}

fn device_of(p: usize) -> Result<(Driver, u32), u32> {
    match &this::<Filter>(p).v.kind {
        Kind::Capture(c) => Driver::open().map(|d| (d, c.camera)).map_err(|_| GONE),
        _ => Err(E_UNEXPECTED),
    }
}

/// VideoProcAmp_Flags_Auto, _Manual.
const AUTO: i32 = 1;
const MANUAL: i32 = 2;

unsafe extern "C" fn get_range<const LENS: bool>(p: usize, property: i32, o: *mut i32, max: *mut i32, step: *mut i32, default: *mut i32, flags: *mut i32) -> u32 {
    let Some((c, auto)) = control(LENS, property) else { return E_PROP_ID_UNSUPPORTED };
    let (d, camera) = match device_of(p) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let Ok(v) = d.control(camera, c) else { return E_PROP_ID_UNSUPPORTED };
    let (lo, hi, st, df) = if c == device::CONTROL_EXPOSURE { (log_exposure(v.min), log_exposure(v.max), 1, log_exposure(v.default)) } else { (v.min, v.max, v.step.max(1), v.default) };
    put(o, lo);
    put(max, hi);
    put(step, st);
    put(default, df);
    put(flags, if auto != 0 && d.control(camera, auto).is_ok() { AUTO | MANUAL } else { MANUAL });
    S_OK
}

unsafe extern "C" fn set_property<const LENS: bool>(p: usize, property: i32, value: i32, flags: i32) -> u32 {
    let Some((c, auto)) = control(LENS, property) else { return E_PROP_ID_UNSUPPORTED };
    let (d, camera) = match device_of(p) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if auto != 0 {
        // Automatic exposure: aperture priority, or all of it.
        let on: &[i32] = match (auto, flags & AUTO != 0) {
            (device::CONTROL_EXPOSURE_MODE, true) => &[8, 2],
            (_, true) => &[1],
            (device::CONTROL_EXPOSURE_MODE, false) => &[1, 4],
            (_, false) => &[0],
        };
        let set = on.iter().any(|&v| d.set_control(camera, auto, v).is_ok());
        if flags & AUTO != 0 {
            return if set { S_OK } else { E_INVALIDARG };
        }
    }
    let value = if c == device::CONTROL_EXPOSURE { exposure(value) } else { value };
    match d.set_control(camera, c, value) {
        Ok(()) => S_OK,
        Err(device::ERROR_PARAMETER) => E_INVALIDARG,
        Err(device::ERROR_NOT_SUPPORTED) => E_PROP_ID_UNSUPPORTED,
        Err(_) => E_FAIL,
    }
}

unsafe extern "C" fn get_property<const LENS: bool>(p: usize, property: i32, o: *mut i32, flags: *mut i32) -> u32 {
    let Some((c, auto)) = control(LENS, property) else { return E_PROP_ID_UNSUPPORTED };
    let (d, camera) = match device_of(p) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let Ok(v) = d.control(camera, c) else { return E_PROP_ID_UNSUPPORTED };
    let manual = match d.control(camera, auto) {
        Ok(a) if auto == device::CONTROL_EXPOSURE_MODE => matches!(a.value, 1 | 4),
        Ok(a) if auto != 0 => a.value == 0,
        _ => true,
    };
    put(o, if c == device::CONTROL_EXPOSURE { log_exposure(v.value) } else { v.value });
    put(flags, if manual { MANUAL } else { AUTO });
    S_OK
}

com_thunks! {
    __cap_sc_set => set_format, 8;
    __cap_sc_get => get_format, 8;
    __cap_sc_count => count_caps, 12;
    __cap_sc_caps => stream_caps, 16;
    __cap_ks_get => pin_property, 32;
    __cap_ks_has => supported, 16;
    __cap_pa_range => get_range::<false>, 28;
    __cap_pa_set => set_property::<false>, 16;
    __cap_pa_get => get_property::<false>, 16;
    __cap_cc_range => get_range::<true>, 28;
    __cap_cc_set => set_property::<true>, 16;
    __cap_cc_get => get_property::<true>, 16;
    __cap_ks_set => none, 28;
}

pub const STREAM_CONFIG: Def =
    Def { iids: &[IID_STREAMCONFIG], vtbl: &[__cap_query, __cap_addref, __cap_release, __cap_sc_set, __cap_sc_get, __cap_sc_count, __cap_sc_caps] };
pub const PIN_PROPERTIES: Def = Def { iids: &[IID_PROPERTYSET], vtbl: &[__cap_query, __cap_addref, __cap_release, __cap_ks_set, __cap_ks_get, __cap_ks_has] };
pub const PROC_AMP: Def = Def { iids: &[IID_PROCAMP], vtbl: &[__cap_query, __cap_addref, __cap_release, __cap_pa_range, __cap_pa_set, __cap_pa_get] };
pub const CAMERA_CONTROL: Def = Def { iids: &[IID_CAMERACONTROL], vtbl: &[__cap_query, __cap_addref, __cap_release, __cap_cc_range, __cap_cc_set, __cap_cc_get] };
