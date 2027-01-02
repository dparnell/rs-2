//! AVICAP32.DLL: the capture window of Video for Windows, and its
//! messages.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering::*};

use crate::capture;
use crate::dialogs;
use crate::live::{Form, Live, WM_FAILED, WM_NEW};
use crate::paint;
use crate::pix;
use crate::sys::*;
use crate::{PTR, at};

const CLASS: &str = "ClsCapWin";
const VERSION: &str = "Version: 1.0.0.0";

// The numbers a status or error callback gets.
const IDS_CAP_BEGIN: u32 = 300;
const IDS_CAP_END: u32 = 301;
const IDS_CAP_ERRORDIBSAVE: u32 = 406;
const IDS_CAP_DRIVER_ERROR: u32 = 418;
const IDS_CAP_FILE_OPEN_ERROR: u32 = 429;
const IDS_CAP_NO_FRAME_CAP_ERROR: u32 = 434;
const IDS_CAP_STAT_LIVE_MODE: u32 = 500;

/// CAPTUREPARMS, in DWORDs.
const PARMS: usize = 24;
const P_YIELD: usize = 3;
const P_KEY: usize = 10;
const P_LEFT: usize = 11;
const P_RIGHT: usize = 12;
const P_LIMITED: usize = 13;
const P_LIMIT: usize = 14;

/// The callbacks.
const ERROR: usize = 0;
const STATUS: usize = 1;
const YIELD: usize = 2;
const FRAME: usize = 3;
const STREAM: usize = 4;
const WAVE: usize = 5;
const CONTROL: usize = 6;

/// A capture window.
struct Window {
    h: u32,
    st: Lock<St>,
    shown: Lock<Shown>,
    /// The sequence is to end.
    stop: AtomicBool,
}

struct St {
    live: Option<Arc<Live>>,
    index: u32,
    name: alloc::string::String,
    preview: bool,
    rate: u32,
    last_shown: u32,
    scale: bool,
    scroll: [i32; 2],
    user: usize,
    /// A function, and whether its text is UTF-16.
    calls: [(usize, bool); 7],
    parms: [u32; PARMS],
    capturing: bool,
    frames: u32,
    dropped: u32,
    elapsed: u32,
    file: Vec<u16>,
}

/// The picture on the window.
#[derive(Default)]
struct Shown {
    number: u32,
    form: Form,
    data: Vec<u8>,
    /// It in RGB, if it is in another format.
    rgb: Vec<u8>,
    work: pix::Work,
}

impl Shown {
    /// The picture as one that Windows draws.
    fn drawable(&mut self) -> Option<(Form, &[u8])> {
        let f = self.form;
        if self.data.is_empty() {
            return None;
        }
        if pix::is_rgb(f.0) {
            return Some((f, &self.data));
        }
        let to = (pix::RGB24, f.1, f.2);
        if self.rgb.is_empty() && !pix::convert(&mut self.work, f, &self.data, to, &mut self.rgb) {
            self.rgb.clear();
            return None;
        }
        Some((to, &self.rgb))
    }
}

fn parms() -> [u32; PARMS] {
    let mut p = [0; PARMS];
    // 15 pictures a second; 10 % may be missing; Esc ends it, and the
    // mouse's buttons.
    p[0] = 66_667;
    p[2] = 10;
    p[4] = 34_952;
    p[7] = 10;
    p[P_KEY] = 0x1b;
    p[P_LEFT] = 1;
    p[P_RIGHT] = 1;
    p
}

impl Window {
    fn live(&self) -> Option<Arc<Live>> {
        self.st.with(|s| s.live.clone())
    }

    fn tell(&self, which: usize, id: u32, text: &str) {
        let (f, wide) = self.st.with(|s| s.calls[which]);
        if f != 0 {
            let t = to_text(text, wide);
            let f: extern "stdcall" fn(usize, u32, *const u8) -> usize = unsafe { core::mem::transmute(f) };
            f(self.h as i32 as usize, id, t.as_ptr());
        }
    }

    fn error(&self, id: u32, text: &str) {
        crate::log!("error {id}: {text}");
        self.tell(ERROR, id, text);
    }

    /// Call one of the functions with something; what it says, if there is
    /// one.
    fn ask(&self, which: usize, arg: Option<usize>) -> Option<usize> {
        let (f, _) = self.st.with(|s| s.calls[which]);
        if f == 0 {
            return None;
        }
        let h = self.h as i32 as usize;
        unsafe {
            Some(match arg {
                Some(a) => core::mem::transmute::<usize, extern "stdcall" fn(usize, usize) -> usize>(f)(h, a),
                None => core::mem::transmute::<usize, extern "stdcall" fn(usize) -> usize>(f)(h),
            })
        }
    }

    /// Give a picture to a function of the program's, which may change it.
    fn give(&self, which: usize, data: &mut [u8], time: u32) {
        // VIDEOHDR: done, prepared, a whole picture.
        let mut hdr = [0u64; 9];
        let p = hdr.as_mut_ptr() as usize;
        wrp(p, 0, data.as_mut_ptr() as usize);
        wr(p, PTR, data.len() as u32);
        wr(p, PTR + 4, data.len() as u32);
        wr(p, PTR + 8, time);
        wr(p, at(20, 32), 1 | 2 | 8);
        self.ask(which, Some(p));
    }

    /// Show the newest picture, if there is one after that shown.
    fn show_newest(&self) -> bool {
        let Some(l) = self.live() else { return false };
        let (mut data, mut form) = (self.shown.with(|s| core::mem::take(&mut s.data)), Form::default());
        let after = self.shown.with(|s| s.number);
        let Some((number, time)) = l.newest(after, &mut form, &mut data) else {
            self.shown.with(|s| s.data = data);
            return false;
        };
        self.give(FRAME, &mut data, time);
        self.shown.with(|s| {
            s.number = number;
            s.form = form;
            s.data = data;
            s.rgb.clear();
        });
        unsafe {
            if IsWindowVisible(self.h) != 0 {
                let hdc = GetDC(self.h) as u32;
                self.paint(hdc);
                ReleaseDC(self.h, hdc);
            }
        }
        true
    }

    fn paint(&self, hdc: u32) {
        let all = paint::client(self.h);
        let (scale, [x, y]) = self.st.with(|s| (s.scale, s.scroll));
        self.shown.with(|s| {
            let Some((f, d)) = s.drawable() else {
                paint::black_around(hdc, all, [0; 4]);
                return;
            };
            let (w, h) = (f.1 as i32, f.2 as i32);
            if scale {
                paint::draw(hdc, f, d, [0, 0, w, h], [0, 0, all[0], all[1]]);
            } else {
                let dst = [-x, -y, w, h];
                paint::draw(hdc, f, d, [0, 0, w, h], dst);
                paint::black_around(hdc, all, dst);
            }
        });
    }

    fn connect(&self, i: u32) -> bool {
        self.tell(ERROR, 0, "");
        self.disconnect();
        let Some(d) = capture::devices().into_iter().nth(i as usize) else {
            self.error(IDS_CAP_DRIVER_ERROR, "There is no camera of this number.");
            return false;
        };
        let Some(l) = Live::new(d.camera, self.h) else {
            self.error(IDS_CAP_DRIVER_ERROR, "The camera does not answer.");
            return false;
        };
        crate::log!("connected to {}", d.name);
        self.st.with(|s| {
            s.live = Some(l);
            s.index = i;
            s.name = d.name;
        });
        true
    }

    fn disconnect(&self) -> bool {
        self.stop.store(true, Release);
        let l = self.st.with(|s| {
            s.preview = false;
            s.live.take()
        });
        let Some(l) = l else { return false };
        l.end();
        self.shown.with(|s| *s = Shown::default());
        unsafe { InvalidateRect(self.h, 0, 1) };
        true
    }

    fn preview(&self, on: bool) -> bool {
        let Some(l) = self.live() else { return false };
        self.st.with(|s| s.preview = on);
        l.set_hold(on);
        if on {
            self.tell(STATUS, IDS_CAP_STAT_LIVE_MODE, "Live window");
        }
        true
    }

    fn grab(&self, stop: bool) -> bool {
        self.tell(ERROR, 0, "");
        let Some(l) = self.live() else {
            self.error(IDS_CAP_DRIVER_ERROR, "No camera is connected.");
            return false;
        };
        if stop && self.st.with(|s| s.preview) {
            self.preview(false);
        }
        if !l.wait(l.number(), 5000) || !self.show_newest() {
            self.error(IDS_CAP_NO_FRAME_CAP_ERROR, "The camera gives no picture.");
            return false;
        }
        true
    }

    /// The picture shown as a packed DIB; without one, a new one first.
    fn dib(&self) -> Option<Vec<u8>> {
        if self.shown.with(|s| s.data.is_empty()) && !self.grab(false) {
            return None;
        }
        self.shown.with(|s| {
            let (f, d) = s.drawable()?;
            let mut v = camera::device::bytes(&pix::header(f.0, f.1, f.2));
            if f.0 == pix::RGB565 {
                v.extend(camera::device::bytes(&[0xf800, 0x07e0, 0x001f]));
            }
            v.extend_from_slice(d);
            Some(v)
        })
    }

    fn copy(&self) -> bool {
        let Some(d) = self.dib() else { return false };
        unsafe {
            let g = GlobalAlloc(0x2002, d.len());
            if g == 0 {
                return false;
            }
            put_bytes(GlobalLock(g), &d);
            GlobalUnlock(g);
            if OpenClipboard(self.h) == 0 {
                GlobalFree(g);
                return false;
            }
            EmptyClipboard();
            let ok = SetClipboardData(8, g) != 0;
            CloseClipboard();
            ok
        }
    }

    fn save(&self, name: usize, wide: bool) -> bool {
        let Some(d) = (name != 0).then(|| self.dib()).flatten() else { return false };
        // BITMAPFILEHEADER; the pixels come after the header and the masks.
        let bits = 14 + 40 + if d[16] == 3 { 12 } else { 0 };
        let mut f = b"BM".to_vec();
        for v in [14 + d.len() as u32, 0, bits] {
            f.extend_from_slice(&v.to_le_bytes());
        }
        f.extend_from_slice(&d);
        let name = text_at(name, wide);
        let ok = unsafe {
            let h = CreateFileW(name.as_ptr(), 0x4000_0000, 0, 0, 2, 0x80, 0);
            let mut n = 0;
            h as i32 != -1 && {
                let ok = WriteFile(h as u32, f.as_ptr(), f.len() as u32, &mut n, 0) != 0;
                CloseHandle(h as u32);
                ok && n as usize == f.len()
            }
        };
        if !ok {
            self.error(IDS_CAP_ERRORDIBSAVE, "The picture cannot be written to this file.");
        }
        ok
    }

    // ---- A sequence of pictures for the program's function ----

    fn sequence(self: &Arc<Self>) -> bool {
        let Some(l) = self.live() else {
            self.error(IDS_CAP_DRIVER_ERROR, "No camera is connected.");
            return false;
        };
        let (busy, own) = self.st.with(|s| (core::mem::replace(&mut s.capturing, true), s.parms[P_YIELD] != 0));
        if busy {
            return false;
        }
        self.stop.store(false, Release);
        self.st.with(|s| (s.frames, s.dropped, s.elapsed) = (0, 0, 0));
        l.set_hold(true);
        if own {
            let w = self.clone();
            if !spawn(move || w.stream(&l, true)) {
                self.st.with(|s| s.capturing = false);
                return false;
            }
        } else {
            self.stream(&l, false);
        }
        true
    }

    fn stream(&self, l: &Live, own: bool) {
        let p = self.st.with(|s| s.parms);
        self.tell(STATUS, IDS_CAP_BEGIN, "");
        // (CONTROLCALLBACK_PREROLL, _CAPTURING: FALSE ends it.)
        let mut go = self.ask(CONTROL, Some(1)) != Some(0);
        let (mut last, mut form, mut data) = (l.number(), Form::default(), Vec::new());
        let began = unsafe { GetTickCount() };
        let pressed = |k: u32| unsafe { GetAsyncKeyState(k as i32) } < 0;
        while go && !self.stop.load(Acquire) {
            let gone = unsafe { GetTickCount() }.wrapping_sub(began);
            self.st.with(|s| s.elapsed = gone);
            if p[P_LIMITED] != 0 && gone >= p[P_LIMIT].saturating_mul(1000) {
                break;
            }
            if (p[P_KEY] != 0 && pressed(p[P_KEY] & 0xff)) || (!own && ((p[P_LEFT] != 0 && pressed(1)) || (p[P_RIGHT] != 0 && pressed(2)))) {
                break;
            }
            if !own {
                // What others send this window gets through.
                let mut m = Msg::default();
                unsafe { PeekMessageW(&mut m, 0, 0, 0, 0) };
                if self.ask(YIELD, None) == Some(0) {
                    break;
                }
            }
            if !l.wait(last, 200) {
                continue;
            }
            let Some((n, _)) = l.newest(last, &mut form, &mut data) else { continue };
            self.st.with(|s| {
                s.frames += 1;
                s.dropped += n.wrapping_sub(last).saturating_sub(1);
            });
            last = n;
            self.give(STREAM, &mut data, gone);
            go = self.ask(CONTROL, Some(2)) != Some(0);
        }
        let keep = self.st.with(|s| {
            s.capturing = false;
            s.preview
        });
        l.set_hold(keep);
        self.tell(STATUS, IDS_CAP_END, "");
    }

    // ---- What it tells ----

    fn status(&self, p: usize, n: usize) -> bool {
        const SIZE: usize = at(76, 80);
        if p == 0 {
            return false;
        }
        let form = self.live().map_or(Form::default(), |l| l.form());
        let mut b = [0u64; SIZE.div_ceil(8)];
        let o = b.as_mut_ptr() as usize;
        self.st.with(|s| {
            let v = [form.1, form.2, s.preview as u32, 0, s.scale as u32, s.scroll[0] as u32, s.scroll[1] as u32, 0, 0, 0, s.frames, s.dropped, 0, s.elapsed];
            for (i, v) in v.into_iter().enumerate() {
                wr(o, i * 4, v);
            }
            wr(o, at(60, 64), s.capturing as u32);
            wr(o, at(68, 72), s.parms[7]);
        });
        put_bytes(p, &bytes(o, SIZE)[..n.min(SIZE)]);
        true
    }

    fn caps(&self, p: usize, n: usize) -> bool {
        const SIZE: usize = at(44, 64);
        if p == 0 || self.live().is_none() {
            return false;
        }
        let mut b = [0u64; SIZE.div_ceil(8)];
        let o = b.as_mut_ptr() as usize;
        // The source's and the format's dialogs; it is ready.
        for (i, v) in [self.st.with(|s| s.index), 0, 1, 1, 0, 1, 0].into_iter().enumerate() {
            wr(o, i * 4, v);
        }
        put_bytes(p, &bytes(o, SIZE)[..n.min(SIZE)]);
        true
    }

    /// BITMAPINFOHEADER, and RGB565's masks: how long it is.
    fn get_format(&self, p: usize, n: usize) -> usize {
        let Some(l) = self.live() else { return 0 };
        let f = l.form();
        let mut b = camera::device::bytes(&pix::header(f.0, f.1, f.2));
        if f.0 == pix::RGB565 {
            b.extend(camera::device::bytes(&[0xf800, 0x07e0, 0x001f]));
        }
        if p != 0 && n != 0 {
            put_bytes(p, &b[..b.len().min(n)]);
        }
        b.len()
    }

    fn set_format(&self, p: usize, n: usize) -> bool {
        self.tell(ERROR, 0, "");
        if p == 0 || n < 40 || self.live().is_none() {
            return false;
        }
        let form = pix::of_header(rd(p, 16), rd(p, 12) >> 16).map(|f| (f, rd(p, 4), rd(p, 8)));
        if form.is_some_and(|f| self.use_form(f)) {
            return true;
        }
        self.error(IDS_CAP_DRIVER_ERROR, "The camera has no such format.");
        false
    }

    fn use_form(&self, f: Form) -> bool {
        let Some(l) = self.live().filter(|l| l.can(f)) else { return false };
        if self.st.with(|s| s.capturing) {
            return false;
        }
        crate::log!("format {f:?}");
        l.set_form(f);
        self.shown.with(|s| s.data.clear());
        unsafe { InvalidateRect(self.h, 0, 1) };
        true
    }

    fn set_call(&self, which: usize, f: usize, wide: bool) -> bool {
        // (Not while it may be called.)
        self.st.with(|s| {
            if s.capturing {
                return false;
            }
            s.calls[which] = (f, wide);
            true
        })
    }
}

/// A message of the capture window's: WM_CAP_START + `n`.
fn message(w: &Arc<Window>, n: u32, wide: bool, wp: usize, lp: usize) -> usize {
    let connected = || w.live().is_some();
    let ok = match n {
        1 => return 0,
        2 => w.set_call(ERROR, lp, wide),
        3 => w.set_call(STATUS, lp, wide),
        4 => w.set_call(YIELD, lp, wide),
        5 => w.set_call(FRAME, lp, wide),
        6 => w.set_call(STREAM, lp, wide),
        7 => w.set_call(WAVE, lp, wide),
        85 => w.set_call(CONTROL, lp, wide),
        8 => return w.st.with(|s| s.user),
        9 => {
            w.st.with(|s| s.user = lp);
            true
        }
        10 => w.connect(wp as u32),
        11 => w.disconnect(),
        12 => connected() && give_text(lp, wp, &w.st.with(|s| s.name.clone()), wide),
        13 => connected() && give_text(lp, wp, VERSION, wide),
        14 => w.caps(lp, wp),
        20 if lp != 0 => {
            let t = text_at(lp, wide);
            w.st.with(|s| s.file = t);
            true
        }
        21 => give_text(lp, wp, &lossy(&w.st.with(|s| s.file.clone())), wide),
        25 => w.save(lp, wide),
        30 => w.copy(),
        // No sound is recorded.
        36 => return 0,
        41 => match w.live() {
            Some(l) => dialogs::format(w.h, &l).is_some_and(|f| w.use_form(f)),
            None => false,
        },
        42 => w.live().is_some_and(|l| dialogs::source(w.h, l.camera)),
        44 => return w.get_format(lp, wp),
        45 => w.set_format(lp, wp),
        50 => w.preview(wp != 0),
        // An overlay that goes is no trouble.
        51 => wp == 0,
        52 => {
            w.st.with(|s| s.rate = wp as u32);
            true
        }
        53 => {
            w.st.with(|s| s.scale = wp != 0);
            unsafe { InvalidateRect(w.h, 0, 1) };
            true
        }
        54 => w.status(lp, wp),
        55 if lp != 0 => {
            w.st.with(|s| s.scroll = [rd(lp, 0) as i32, rd(lp, 4) as i32]);
            unsafe { InvalidateRect(w.h, 0, 1) };
            true
        }
        60 => w.grab(true),
        61 => w.grab(false),
        62 => {
            w.error(IDS_CAP_FILE_OPEN_ERROR, "Recording to an AVI file is not supported.");
            false
        }
        63 => w.sequence(),
        64 if lp != 0 => {
            let n = (wp / 4).min(PARMS);
            let v = bytes(lp, n * 4).to_vec();
            w.st.with(|s| {
                if !s.capturing {
                    s.parms[..n].copy_from_slice(&camera::device::words(&v));
                }
                !s.capturing
            })
        }
        65 if lp != 0 => {
            let b = camera::device::bytes(&w.st.with(|s| s.parms));
            put_bytes(lp, &b[..b.len().min(wp)]);
            true
        }
        68 | 69 => {
            w.stop.store(true, Release);
            w.st.with(|s| s.capturing)
        }
        n => {
            crate::log!("WM_CAP_START + {n}: not here");
            false
        }
    };
    ok as usize
}

unsafe extern "C" {
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2CapWinProc")]
    fn __w32t_Rs2CapWinProc();
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Rs2CapWinProc(h: u32, m: u32, wp: usize, lp: usize) -> usize {
    let p = kept(h) as *const Window;
    if p.is_null() {
        return unsafe { DefWindowProcW(h, m, wp, lp) };
    }
    // (A function of the program's can destroy the window.)
    let w = unsafe {
        Arc::increment_strong_count(p);
        Arc::from_raw(p)
    };
    match m {
        WM_NEW => {
            let Some(l) = w.live() else { return 0 };
            l.taken();
            let now = unsafe { GetTickCount() };
            let due = w.st.with(|s| {
                // (A few ms early is in time.)
                let due = s.preview && now.wrapping_sub(s.last_shown) + 8 >= s.rate;
                if due {
                    s.last_shown = now;
                }
                due
            });
            if due {
                w.show_newest();
            }
            0
        }
        WM_FAILED => {
            w.error(IDS_CAP_DRIVER_ERROR, "The camera gives no pictures: another program uses it, or it is not there any more.");
            0
        }
        WM_PAINT => {
            let mut ps = PaintStruct::default();
            let hdc = unsafe { BeginPaint(h, &mut ps) } as u32;
            w.paint(hdc);
            unsafe { EndPaint(h, &ps) };
            0
        }
        WM_ERASEBKGND => 1,
        WM_DESTROY => {
            w.disconnect();
            unsafe { DefWindowProcW(h, m, wp, lp) }
        }
        WM_NCDESTROY => {
            keep(h, 0);
            unsafe { Arc::decrement_strong_count(p) };
            unsafe { DefWindowProcW(h, m, wp, lp) }
        }
        0x401..=0x4ff => {
            let n = m - 0x400;
            match n {
                102 | 103 | 112 | 113 | 120 | 121 | 123 | 125 | 166 | 167 | 180 | 181 => message(&w, n - 100, true, wp, lp),
                _ => message(&w, n, false, wp, lp),
            }
        }
        _ => unsafe { DefWindowProcW(h, m, wp, lp) },
    }
}

fn create(title: Vec<u16>, style: u32, r: [i32; 4], parent: u32, id: u32) -> usize {
    static DONE: AtomicBool = AtomicBool::new(false);
    if !DONE.swap(true, AcqRel) {
        register(CLASS, __w32t_Rs2CapWinProc as *const () as usize);
    }
    let h = unsafe { CreateWindowExW(0, wz(CLASS).as_ptr(), title.as_ptr(), style, r[0], r[1], r[2], r[3], parent, id, crate::hmod(), 0) };
    if h != 0 {
        let st = St {
            live: None,
            index: 0,
            name: Default::default(),
            preview: false,
            rate: 0,
            last_shown: 0,
            scale: false,
            scroll: [0; 2],
            user: 0,
            calls: [(0, false); 7],
            parms: parms(),
            capturing: false,
            frames: 0,
            dropped: 0,
            elapsed: 0,
            file: wz("C:\\CAPTURE.AVI"),
        };
        let w = Window { h: h as u32, st: Lock::new(st), shown: Lock::default(), stop: AtomicBool::new(false) };
        keep(h as u32, Arc::into_raw(Arc::new(w)) as usize);
        unsafe { InvalidateRect(h as u32, 0, 1) };
    }
    h
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn capCreateCaptureWindowA(title: usize, style: u32, x: i32, y: i32, cx: i32, cy: i32, parent: u32, id: u32) -> usize {
    create(text_at(title, false), style, [x, y, cx, cy], parent, id)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn capCreateCaptureWindowW(title: usize, style: u32, x: i32, y: i32, cx: i32, cy: i32, parent: u32, id: u32) -> usize {
    create(text_at(title, true), style, [x, y, cx, cy], parent, id)
}

fn describe(i: u32, name: usize, n: i32, version: usize, v: i32, wide: bool) -> i32 {
    let Some(d) = capture::devices().into_iter().nth(i as usize) else { return 0 };
    give_text(name, n.max(0) as usize, &d.name, wide);
    give_text(version, v.max(0) as usize, VERSION, wide);
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn capGetDriverDescriptionA(i: u32, name: usize, n: i32, version: usize, v: i32) -> i32 {
    describe(i, name, n, version, v, false)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn capGetDriverDescriptionW(i: u32, name: usize, n: i32, version: usize, v: i32) -> i32 {
    describe(i, name, n, version, v, true)
}
