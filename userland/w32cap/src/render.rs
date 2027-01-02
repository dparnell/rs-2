//! The video renderer's window, and IVideoWindow and IBasicVideo, which the
//! filter graph has too (for its renderer).
//!
//! The window lives on a thread of its own, as in Windows, so the picture
//! goes on whatever the program does.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicUsize, Ordering::*};

use crate::com::*;
use crate::filter::{self, Filter, IID_SINK, Kind, NOT_CONNECTED};
use crate::paint;
use crate::pix;
use crate::sample::am;
use crate::sys::*;
use crate::types::Pic;

const IID_VIDEOWINDOW: Guid = am(0xb4);
const IID_BASICVIDEO: Guid = am(0xb5);
const IID_BASICVIDEO2: Guid = guid(0x329b_b360, 0xf6ea, 0x11d1, [0x90, 0x38, 0, 0xa0, 0xc9, 0x69, 0x72, 0x98]);

const EC_USERABORT: usize = 2;
const CLASS: &str = "VideoRenderer";
const WS_OVERLAPPEDWINDOW: u32 = 0x00cf_0000;
const WS_CLIP: u32 = 0x0600_0000;
/// A new picture; the end.
const WM_NEW: u32 = 0x8000 + 0x1c0;
const WM_END: u32 = 0x8000 + 0x1c1;
/// Make the window again, with the style and the extended style given.
const WM_REMAKE: u32 = 0x8000 + 0x1c2;

const WS_POPUP: u32 = 0x8000_0000;
const WS_CHILD: u32 = 0x4000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
/// WS_CAPTION, WS_THICKFRAME, WS_SYSMENU, and the scroll bars.
const WS_FRAME: u32 = 0x00fc_0000;

pub struct Win {
    hwnd: AtomicU32,
    ready: Event,
    pic: Lock<Picture>,
    /// A WM_NEW is on its way.
    posted: AtomicBool,
    pub graph: AtomicUsize,
    drain: AtomicU32,
    owner: AtomicU32,
    auto_show: AtomicBool,
    hide_cursor: AtomicBool,
    border: AtomicI32,
    full: AtomicBool,
}

#[derive(Default)]
struct Picture {
    form: Option<Pic>,
    data: Vec<u8>,
    /// Left, top, width, height; none: all.
    src: Option<[i32; 4]>,
    dst: Option<[i32; 4]>,
}

impl Picture {
    fn size(&self) -> [i32; 2] {
        self.form.map_or([0, 0], |f| [f.w as i32, f.h as i32])
    }

    fn src(&self) -> [i32; 4] {
        let [w, h] = self.size();
        self.src.unwrap_or([0, 0, w, h])
    }
}

impl Win {
    pub fn new() -> Option<Arc<Win>> {
        let w = Arc::new(Win {
            hwnd: AtomicU32::new(0),
            ready: Event::new(),
            pic: Lock::default(),
            posted: AtomicBool::new(false),
            graph: AtomicUsize::new(0),
            drain: AtomicU32::new(0),
            owner: AtomicU32::new(0),
            auto_show: AtomicBool::new(true),
            hide_cursor: AtomicBool::new(false),
            border: AtomicI32::new(0),
            full: AtomicBool::new(false),
        });
        let t = w.clone();
        if !spawn(move || live(t)) || !w.ready.wait(20_000) || w.hwnd() == 0 {
            return None;
        }
        Some(w)
    }

    fn hwnd(&self) -> u32 {
        self.hwnd.load(Acquire)
    }

    pub fn end(&self) {
        unsafe { PostMessageW(self.hwnd(), WM_END, 0, 0) };
    }

    /// The type was agreed on: the window takes the picture's size until
    /// the program gives it one.
    pub fn picture(&self, p: &Pic) {
        self.pic.with(|s| {
            s.form = Some(*p);
            s.data.clear();
        });
        if self.owner.load(Relaxed) == 0 {
            let h = self.hwnd();
            unsafe {
                let (style, ex) = (GetWindowLongPtrW(h, GWL_STYLE) as u32, GetWindowLongPtrW(h, GWL_EXSTYLE) as u32);
                let mut r = [0, 0, p.w as i32, p.h as i32];
                AdjustWindowRectEx(&mut r, style, 0, ex);
                // SWP_NOMOVE | NOZORDER | NOACTIVATE.
                SetWindowPos(h, 0, 0, 0, r[2] - r[0], r[3] - r[1], 0x16);
            }
        }
    }

    pub fn show(&self, p: &Pic, d: &[u8]) {
        self.pic.with(|s| {
            s.form = Some(*p);
            s.data.clear();
            s.data.extend_from_slice(d);
        });
        if !self.posted.swap(true, AcqRel) {
            unsafe { PostMessageW(self.hwnd(), WM_NEW, 0, 0) };
        }
    }

    /// The graph leaves the stopped state, or stops.
    pub fn active(&self, on: bool) {
        let h = self.hwnd();
        if on && self.auto_show.load(Relaxed) && unsafe { IsWindowVisible(h) } == 0 {
            unsafe { ShowWindow(h, 5) };
        }
    }

    fn paint(&self, hdc: u32) {
        let all = paint::client(self.hwnd());
        self.pic.with(|s| {
            let dst = s.dst.unwrap_or([0, 0, all[0], all[1]]);
            match s.form {
                Some(f) if !s.data.is_empty() => {
                    paint::draw(hdc, f.whole(), &s.data, s.src(), dst);
                    paint::black_around(hdc, all, dst);
                }
                _ => paint::black_around(hdc, all, [0; 4]),
            }
        });
    }
}

fn live(w: Arc<Win>) {
    static DONE: AtomicBool = AtomicBool::new(false);
    if !DONE.swap(true, AcqRel) {
        register(CLASS, __w32t_Rs2CapVideoProc as *const () as usize);
    }
    let h = create(&w, &wz("ActiveMovie Window"), WS_OVERLAPPEDWINDOW | WS_CLIP, 0, [0x8000_0000u32 as i32, 0, 320, 240], 0);
    w.ready.post();
    let mut m = Msg::default();
    while h != 0 && unsafe { GetMessageW(&mut m, 0, 0, 0) } > 0 {
        unsafe {
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
    }
    w.hwnd.store(0, Release);
}

/// A window for `w`, on this thread.
fn create(w: &Win, title: &[u16], style: u32, ex: u32, r: [i32; 4], parent: u32) -> u32 {
    let h = unsafe { CreateWindowExW(ex, wz(CLASS).as_ptr(), title.as_ptr(), style, r[0], r[1], r[2], r[3], parent, 0, crate::hmod(), 0) } as u32;
    if h != 0 {
        keep(h, w as *const Win as usize);
        w.hwnd.store(h, Release);
    }
    h
}

/// W32USER makes a window with a PM frame or as a child without one, and
/// it stays that; a program makes this one, which begins with a frame, a
/// child of its own. So there is a new window then.
fn remake(w: &Win, style: u32, ex: u32) {
    let old = w.hwnd();
    let mut t = [0u16; 256];
    unsafe { GetWindowTextW(old, t.as_mut_ptr(), 255) };
    let owner = w.owner.load(Relaxed);
    let (r, seen) = (place(w), unsafe { IsWindowVisible(old) } != 0);
    let parent = if style & WS_CHILD != 0 { owner } else { 0 };
    if create(w, &t, style & !WS_VISIBLE, ex, r, parent) == 0 {
        return;
    }
    // (Without `w` its end is not this thread's.)
    keep(old, 0);
    unsafe {
        if seen {
            ShowWindow(w.hwnd(), 8);
        }
        DestroyWindow(old);
    }
}

unsafe extern "C" {
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2CapVideoProc")]
    fn __w32t_Rs2CapVideoProc();
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Rs2CapVideoProc(h: u32, m: u32, wp: usize, lp: usize) -> usize {
    let w = kept(h) as *const Win;
    if w.is_null() {
        return unsafe { DefWindowProcW(h, m, wp, lp) };
    }
    let w = unsafe { &*w };
    // The keyboard's and the mouse's messages can go to the program.
    let drain = w.drain.load(Relaxed);
    if drain != 0 && (matches!(m, 0x100..=0x108) || matches!(m, 0x200..=0x20e)) {
        unsafe { PostMessageW(drain, m, wp, lp) };
        return 0;
    }
    match m {
        WM_NEW => {
            w.posted.store(false, Release);
            unsafe {
                if IsWindowVisible(h) != 0 {
                    let hdc = GetDC(h) as u32;
                    w.paint(hdc);
                    ReleaseDC(h, hdc);
                }
            }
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
        // WM_SETCURSOR, in the picture.
        0x20 if w.hide_cursor.load(Relaxed) && lp as u16 == 1 => {
            unsafe { SetCursor(0) };
            1
        }
        // The user closes it: the program is told.
        WM_CLOSE => {
            unsafe { ShowWindow(h, 0) };
            if let Some(s) = query_of(w.graph.load(Acquire), &IID_SINK) {
                call(s.get(), 3, &[EC_USERABORT, 0, 0]);
            }
            0
        }
        WM_REMAKE => {
            remake(w, wp as u32, lp as u32);
            0
        }
        WM_END => {
            unsafe { DestroyWindow(h) };
            0
        }
        WM_DESTROY => {
            keep(h, 0);
            unsafe { PostQuitMessage(0) };
            0
        }
        _ => unsafe { DefWindowProcW(h, m, wp, lp) },
    }
}

unsafe extern "stdcall" {
    #[link_name = "W32USER.SetCursor"]
    fn SetCursor(c: u32) -> usize;
}

// ---- IVideoWindow ----

/// The window an interface is about: the renderer's own, or that of the
/// graph's renderer.
fn win(p: usize) -> Option<Arc<Win>> {
    if head(p).what == crate::graph::WHAT {
        return crate::graph::renderer(p).and_then(|f| win(f.get()));
    }
    match &this::<Filter>(p).v.kind {
        Kind::Renderer(w) => Some(w.clone()),
        _ => None,
    }
}

const OATRUE: i32 = -1;

/// The window's rectangle: in its owner, or on the screen.
fn place(w: &Win) -> [i32; 4] {
    let h = w.hwnd();
    let mut r = [0; 4];
    unsafe { GetWindowRect(h, &mut r) };
    let mut at = [r[0], r[1]];
    let parent = unsafe { GetWindowLongPtrW(h, GWL_STYLE) } as u32 & WS_CHILD != 0;
    if parent {
        unsafe { ScreenToClient(GetParent(h) as u32, &mut at) };
    }
    [at[0], at[1], r[2] - r[0], r[3] - r[1]]
}

fn move_to(w: &Win, r: [i32; 4]) {
    // SWP_NOZORDER | NOACTIVATE.
    unsafe { SetWindowPos(w.hwnd(), 0, r[0], r[1], r[2], r[3], 0x14) };
}

/// Set the style or the extended style; whether it is seen stays as it is.
fn style(w: &Win, which: i32, v: u32) {
    let h = w.hwnd();
    let old = unsafe { GetWindowLongPtrW(h, GWL_STYLE) } as u32;
    let v = if which == GWL_STYLE { v & !WS_VISIBLE | old & WS_VISIBLE } else { v };
    unsafe {
        if which == GWL_STYLE && (v ^ old) & (WS_FRAME | WS_CHILD) != 0 {
            // (A plain window of its own always has a caption.)
            let v = if v & (WS_CHILD | WS_FRAME) == 0 { v | WS_POPUP } else { v };
            SendMessageW(h, WM_REMAKE, v as usize, GetWindowLongPtrW(h, GWL_EXSTYLE));
            return;
        }
        SetWindowLongPtrW(h, which, v as usize);
        // SWP_NOSIZE | NOMOVE | NOZORDER | NOACTIVATE | FRAMECHANGED.
        SetWindowPos(h, 0, 0, 0, 0, 0, 0x37);
    }
}

// The numbers of the properties, in the order of their put_ methods.
const STYLE: u32 = 0;
const STYLE_EX: u32 = 1;
const AUTO_SHOW: u32 = 2;
const WINDOW_STATE: u32 = 3;
const PALETTE: u32 = 4;
const VISIBLE: u32 = 5;
const LEFT: u32 = 6;
const WIDTH: u32 = 7;
const TOP: u32 = 8;
const HEIGHT: u32 = 9;
const OWNER: u32 = 10;
const DRAIN: u32 = 11;
const BORDER: u32 = 12;
const FULL: u32 = 13;

unsafe extern "C" fn vw_put<const WHAT: u32>(p: usize, v: usize) -> u32 {
    let Some(w) = win(p) else { return E_NOINTERFACE };
    let (h, n) = (w.hwnd(), v as i32);
    match WHAT {
        STYLE => style(&w, GWL_STYLE, v as u32 | WS_CLIP),
        STYLE_EX => style(&w, GWL_EXSTYLE, v as u32),
        AUTO_SHOW => w.auto_show.store(n != 0, Relaxed),
        WINDOW_STATE => _ = unsafe { ShowWindow(h, n) },
        PALETTE => {}
        VISIBLE => _ = unsafe { ShowWindow(h, if n != 0 { 8 } else { 0 }) },
        LEFT | TOP | WIDTH | HEIGHT => {
            let mut r = place(&w);
            r[match WHAT {
                LEFT => 0,
                TOP => 1,
                WIDTH => 2,
                _ => 3,
            }] = n;
            move_to(&w, r);
        }
        OWNER => {
            let was = w.owner.swap(v as u32, Relaxed);
            let s = unsafe { GetWindowLongPtrW(h, GWL_STYLE) } as u32;
            if was != 0 && v != 0 {
                unsafe { SetParent(h, v as u32) };
            } else if was as usize != v {
                style(&w, GWL_STYLE, if v != 0 { (s | WS_CHILD) & !WS_POPUP } else { s & !WS_CHILD });
            }
        }
        DRAIN => w.drain.store(v as u32, Relaxed),
        BORDER => w.border.store(n, Relaxed),
        FULL => {
            // As a window over the whole screen it is left to the program.
            if n != 0 {
                return E_NOTIMPL;
            }
            w.full.store(false, Relaxed);
        }
        _ => return E_NOTIMPL,
    }
    S_OK
}

unsafe extern "C" fn vw_get<const WHAT: u32>(p: usize, o: usize) -> u32 {
    let Some(w) = win(p) else { return E_NOINTERFACE };
    if o == 0 {
        return E_POINTER;
    }
    let yes = |b: bool| if b { OATRUE } else { 0 };
    let h = w.hwnd();
    let v = match WHAT {
        STYLE => unsafe { GetWindowLongPtrW(h, GWL_STYLE) as i32 },
        STYLE_EX => unsafe { GetWindowLongPtrW(h, GWL_EXSTYLE) as i32 },
        AUTO_SHOW => yes(w.auto_show.load(Relaxed)),
        WINDOW_STATE => if unsafe { IsWindowVisible(h) } != 0 { 5 } else { 0 },
        VISIBLE => yes(unsafe { IsWindowVisible(h) } != 0),
        LEFT => place(&w)[0],
        TOP => place(&w)[1],
        WIDTH => place(&w)[2],
        HEIGHT => place(&w)[3],
        OWNER | DRAIN => {
            // (OAHWND: as wide as a pointer.)
            wrp(o, 0, if WHAT == OWNER { &w.owner } else { &w.drain }.load(Relaxed) as usize);
            return S_OK;
        }
        BORDER => w.border.load(Relaxed),
        _ => 0,
    };
    wr(o, 0, v as u32);
    S_OK
}

unsafe extern "C" fn vw_set_caption(p: usize, s: *const u16) -> u32 {
    let Some(w) = win(p) else { return E_NOINTERFACE };
    let mut t = wide_at(s);
    t.push(0);
    unsafe { SetWindowTextW(w.hwnd(), t.as_ptr()) };
    S_OK
}

unsafe extern "C" fn vw_caption(p: usize, o: *mut usize) -> u32 {
    let Some(w) = win(p) else { return E_NOINTERFACE };
    let mut t = [0u16; 256];
    let n = unsafe { GetWindowTextW(w.hwnd(), t.as_mut_ptr(), 256) };
    put(o, unsafe { SysAllocStringLen(t.as_ptr(), n.max(0) as u32) });
    S_OK
}

unsafe extern "C" fn vw_foreground(p: usize, _focus: i32) -> u32 {
    let Some(w) = win(p) else { return E_NOINTERFACE };
    unsafe { SetForegroundWindow(w.hwnd()) };
    S_OK
}

/// A message the owner got that the picture should know of.
unsafe extern "C" fn vw_message(p: usize, _h: usize, m: u32, wp: usize, lp: usize) -> u32 {
    let Some(w) = win(p) else { return E_NOINTERFACE };
    // WM_DISPLAYCHANGE, palettes: only the picture again.
    if matches!(m, 0x7e | 0x30f..=0x311) {
        unsafe { InvalidateRect(w.hwnd(), 0, 0) };
    }
    _ = (wp, lp);
    S_OK
}

unsafe extern "C" fn vw_set_place(p: usize, x: i32, y: i32, cx: i32, cy: i32) -> u32 {
    let Some(w) = win(p) else { return E_NOINTERFACE };
    move_to(&w, [x, y, cx, cy]);
    S_OK
}

unsafe extern "C" fn vw_place(p: usize, x: *mut i32, y: *mut i32, cx: *mut i32, cy: *mut i32) -> u32 {
    let Some(w) = win(p) else { return E_NOINTERFACE };
    give4(place(&w), [x, y, cx, cy])
}

fn give4(r: [i32; 4], o: [*mut i32; 4]) -> u32 {
    for (v, o) in r.into_iter().zip(o) {
        put(o, v);
    }
    S_OK
}

/// GetMinIdealImageSize, GetMaxIdealImageSize, GetVideoSize: any size
/// does, the picture's own is the best.
unsafe extern "C" fn video_size(p: usize, cx: *mut i32, cy: *mut i32) -> u32 {
    let Some(w) = win(p) else { return E_NOINTERFACE };
    let [x, y] = w.pic.with(|s| s.size());
    if x == 0 {
        return NOT_CONNECTED;
    }
    put(cx, x);
    put(cy, y);
    S_OK
}

unsafe extern "C" fn vw_hide_cursor(p: usize, v: i32) -> u32 {
    let Some(w) = win(p) else { return E_NOINTERFACE };
    w.hide_cursor.store(v != 0, Relaxed);
    S_OK
}

unsafe extern "C" fn vw_cursor_hidden(p: usize, o: *mut i32) -> u32 {
    let Some(w) = win(p) else { return E_NOINTERFACE };
    put(o, if w.hide_cursor.load(Relaxed) { OATRUE } else { 0 });
    S_OK
}

// ---- IBasicVideo ----

fn with_picture<R>(p: usize, f: impl FnOnce(&mut Picture, [i32; 2]) -> Result<R, u32>) -> Result<R, u32> {
    let w = win(p).ok_or(E_NOINTERFACE)?;
    let all = paint::client(w.hwnd());
    let r = w.pic.with(|s| if s.form.is_none() { Err(NOT_CONNECTED) } else { f(s, all) })?;
    Ok(r)
}

fn result(r: Result<(), u32>) -> u32 {
    r.err().unwrap_or(S_OK)
}

fn again(p: usize) {
    if let Some(w) = win(p) {
        unsafe { InvalidateRect(w.hwnd(), 0, 0) };
    }
}

unsafe extern "C" fn bv_time(p: usize, o: *mut f64) -> u32 {
    result(with_picture(p, |s, _| {
        put(o, s.form.map_or(0.0, |f| f.interval as f64 / 1e7));
        Ok(())
    }))
}

/// 0: the bit rate, 1: the errors, 2: the width, 3: the height.
unsafe extern "C" fn bv_number<const WHAT: u32>(p: usize, o: *mut i32) -> u32 {
    result(with_picture(p, |s, _| {
        let Some(f) = s.form else { return Ok(()) };
        let rate = pix::size(f.format, f.w, f.h) as u64 * 80_000_000 / f.interval.max(1) as u64;
        put(o, [rate.min(i32::MAX as u64) as i32, 0, f.w as i32, f.h as i32][WHAT as usize]);
        Ok(())
    }))
}

/// A side (0 left, 1 top, 2 width, 3 height) of the source (4 less) or of
/// the destination.
unsafe extern "C" fn bv_put<const SIDE: usize>(p: usize, v: i32) -> u32 {
    let r = with_picture(p, |s, all| {
        let mut r = if SIDE < 4 { s.src() } else { s.dst.unwrap_or([0, 0, all[0], all[1]]) };
        r[SIDE % 4] = v;
        set_rect(s, SIDE >= 4, r)
    });
    again(p);
    result(r)
}

unsafe extern "C" fn bv_get<const SIDE: usize>(p: usize, o: *mut i32) -> u32 {
    result(with_picture(p, |s, all| {
        let r = if SIDE < 4 { s.src() } else { s.dst.unwrap_or([0, 0, all[0], all[1]]) };
        put(o, r[SIDE % 4]);
        Ok(())
    }))
}

fn set_rect(s: &mut Picture, dst: bool, r: [i32; 4]) -> Result<(), u32> {
    let [w, h] = s.size();
    let inside = r[0] >= 0 && r[1] >= 0 && r[0].checked_add(r[2]).is_some_and(|x| x <= w) && r[1].checked_add(r[3]).is_some_and(|y| y <= h);
    if r[2] <= 0 || r[3] <= 0 || (!dst && !inside) {
        return Err(E_INVALIDARG);
    }
    *(if dst { &mut s.dst } else { &mut s.src }) = Some(r);
    Ok(())
}

unsafe extern "C" fn bv_set_rect<const DST: bool>(p: usize, x: i32, y: i32, cx: i32, cy: i32) -> u32 {
    let r = with_picture(p, |s, _| set_rect(s, DST, [x, y, cx, cy]));
    again(p);
    result(r)
}

unsafe extern "C" fn bv_rect<const DST: bool>(p: usize, x: *mut i32, y: *mut i32, cx: *mut i32, cy: *mut i32) -> u32 {
    result(with_picture(p, |s, all| {
        give4(if DST { s.dst.unwrap_or([0, 0, all[0], all[1]]) } else { s.src() }, [x, y, cx, cy]);
        Ok(())
    }))
}

unsafe extern "C" fn bv_default<const DST: bool>(p: usize) -> u32 {
    let r = with_picture(p, |s, _| {
        *(if DST { &mut s.dst } else { &mut s.src }) = None;
        Ok(())
    });
    again(p);
    result(r)
}

unsafe extern "C" fn bv_is_default<const DST: bool>(p: usize) -> u32 {
    match with_picture(p, |s, _| Ok(if DST { s.dst } else { s.src }.is_none())) {
        Ok(true) => S_OK,
        Ok(false) => S_FALSE,
        Err(e) => e,
    }
}

/// The picture shown now, as a packed DIB.
unsafe extern "C" fn bv_image(p: usize, n: *mut i32, o: usize) -> u32 {
    if n.is_null() {
        return E_POINTER;
    }
    result(with_picture(p, |s, _| {
        let Some(f) = s.form else { return Ok(()) };
        let size = 40 + pix::size(f.format, f.w, f.h);
        if o != 0 {
            if (unsafe { n.read_unaligned() }.max(0) as usize) < size {
                return Err(E_OUTOFMEMORY);
            }
            if s.data.len() < size - 40 {
                return Err(E_UNEXPECTED);
            }
            put_bytes(o, &camera::device::bytes(&pix::header(f.format, f.w, f.h)));
            put_bytes(o + 40, &s.data[..size - 40]);
        }
        put(n, size as i32);
        Ok(())
    }))
}

com_thunks! {
    __cap_vw_set_caption => vw_set_caption, 8;
    __cap_vw_caption => vw_caption, 8;
    __cap_vw_p0 => vw_put::<STYLE>, 8;
    __cap_vw_g0 => vw_get::<STYLE>, 8;
    __cap_vw_p1 => vw_put::<STYLE_EX>, 8;
    __cap_vw_g1 => vw_get::<STYLE_EX>, 8;
    __cap_vw_p2 => vw_put::<AUTO_SHOW>, 8;
    __cap_vw_g2 => vw_get::<AUTO_SHOW>, 8;
    __cap_vw_p3 => vw_put::<WINDOW_STATE>, 8;
    __cap_vw_g3 => vw_get::<WINDOW_STATE>, 8;
    __cap_vw_p4 => vw_put::<PALETTE>, 8;
    __cap_vw_g4 => vw_get::<PALETTE>, 8;
    __cap_vw_p5 => vw_put::<VISIBLE>, 8;
    __cap_vw_g5 => vw_get::<VISIBLE>, 8;
    __cap_vw_p6 => vw_put::<LEFT>, 8;
    __cap_vw_g6 => vw_get::<LEFT>, 8;
    __cap_vw_p7 => vw_put::<WIDTH>, 8;
    __cap_vw_g7 => vw_get::<WIDTH>, 8;
    __cap_vw_p8 => vw_put::<TOP>, 8;
    __cap_vw_g8 => vw_get::<TOP>, 8;
    __cap_vw_p9 => vw_put::<HEIGHT>, 8;
    __cap_vw_g9 => vw_get::<HEIGHT>, 8;
    __cap_vw_p10 => vw_put::<OWNER>, 8;
    __cap_vw_g10 => vw_get::<OWNER>, 8;
    __cap_vw_p11 => vw_put::<DRAIN>, 8;
    __cap_vw_g11 => vw_get::<DRAIN>, 8;
    __cap_vw_p12 => vw_put::<BORDER>, 8;
    __cap_vw_g12 => vw_get::<BORDER>, 8;
    __cap_vw_p13 => vw_put::<FULL>, 8;
    __cap_vw_g13 => vw_get::<FULL>, 8;
    __cap_vw_front => vw_foreground, 8;
    __cap_vw_message => vw_message, 20;
    __cap_vw_set_place => vw_set_place, 20;
    __cap_vw_place => vw_place, 20;
    __cap_vw_size => video_size, 12;
    __cap_vw_hide => vw_hide_cursor, 8;
    __cap_vw_hidden => vw_cursor_hidden, 8;
    __cap_bv_time => bv_time, 8;
    __cap_bv_n0 => bv_number::<0>, 8;
    __cap_bv_n1 => bv_number::<1>, 8;
    __cap_bv_n2 => bv_number::<2>, 8;
    __cap_bv_n3 => bv_number::<3>, 8;
    __cap_bv_p0 => bv_put::<0>, 8;
    __cap_bv_g0 => bv_get::<0>, 8;
    __cap_bv_p1 => bv_put::<1>, 8;
    __cap_bv_g1 => bv_get::<1>, 8;
    __cap_bv_p2 => bv_put::<2>, 8;
    __cap_bv_g2 => bv_get::<2>, 8;
    __cap_bv_p3 => bv_put::<3>, 8;
    __cap_bv_g3 => bv_get::<3>, 8;
    __cap_bv_p4 => bv_put::<4>, 8;
    __cap_bv_g4 => bv_get::<4>, 8;
    __cap_bv_p5 => bv_put::<5>, 8;
    __cap_bv_g5 => bv_get::<5>, 8;
    __cap_bv_p6 => bv_put::<6>, 8;
    __cap_bv_g6 => bv_get::<6>, 8;
    __cap_bv_p7 => bv_put::<7>, 8;
    __cap_bv_g7 => bv_get::<7>, 8;
    __cap_bv_set_src => bv_set_rect::<false>, 20;
    __cap_bv_src => bv_rect::<false>, 20;
    __cap_bv_def_src => bv_default::<false>, 4;
    __cap_bv_set_dst => bv_set_rect::<true>, 20;
    __cap_bv_dst => bv_rect::<true>, 20;
    __cap_bv_def_dst => bv_default::<true>, 4;
    __cap_bv_image => bv_image, 12;
    __cap_bv_is_src => bv_is_default::<false>, 4;
    __cap_bv_is_dst => bv_is_default::<true>, 4;
}

pub const VIDEO_WINDOW: Def = Def {
    iids: &[IID_VIDEOWINDOW],
    vtbl: &[
        __cap_query,
        __cap_addref,
        __cap_release,
        __cap_types,
        __cap_none3,
        __cap_none5,
        __cap_none8,
        __cap_vw_set_caption,
        __cap_vw_caption,
        __cap_vw_p0,
        __cap_vw_g0,
        __cap_vw_p1,
        __cap_vw_g1,
        __cap_vw_p2,
        __cap_vw_g2,
        __cap_vw_p3,
        __cap_vw_g3,
        __cap_vw_p4,
        __cap_vw_g4,
        __cap_vw_p5,
        __cap_vw_g5,
        __cap_vw_p6,
        __cap_vw_g6,
        __cap_vw_p7,
        __cap_vw_g7,
        __cap_vw_p8,
        __cap_vw_g8,
        __cap_vw_p9,
        __cap_vw_g9,
        __cap_vw_p10,
        __cap_vw_g10,
        __cap_vw_p11,
        __cap_vw_g11,
        // (These two get first.)
        __cap_vw_g12,
        __cap_vw_p12,
        __cap_vw_g13,
        __cap_vw_p13,
        __cap_vw_front,
        __cap_vw_message,
        __cap_vw_set_place,
        __cap_vw_place,
        __cap_vw_size,
        __cap_vw_size,
        __cap_vw_place,
        __cap_vw_hide,
        __cap_vw_hidden,
    ],
};

pub const BASIC_VIDEO: Def = Def {
    iids: &[IID_BASICVIDEO, IID_BASICVIDEO2],
    vtbl: &[
        __cap_query,
        __cap_addref,
        __cap_release,
        __cap_types,
        __cap_none3,
        __cap_none5,
        __cap_none8,
        __cap_bv_time,
        __cap_bv_n0,
        __cap_bv_n1,
        __cap_bv_n2,
        __cap_bv_n3,
        // Left, width, top, height.
        __cap_bv_p0,
        __cap_bv_g0,
        __cap_bv_p2,
        __cap_bv_g2,
        __cap_bv_p1,
        __cap_bv_g1,
        __cap_bv_p3,
        __cap_bv_g3,
        __cap_bv_p4,
        __cap_bv_g4,
        __cap_bv_p6,
        __cap_bv_g6,
        __cap_bv_p5,
        __cap_bv_g5,
        __cap_bv_p7,
        __cap_bv_g7,
        __cap_bv_set_src,
        __cap_bv_src,
        __cap_bv_def_src,
        __cap_bv_set_dst,
        __cap_bv_dst,
        __cap_bv_def_dst,
        __cap_vw_size,
        __cap_none4,
        __cap_bv_image,
        __cap_bv_is_src,
        __cap_bv_is_dst,
        // IBasicVideo2::GetPreferredAspectRatio.
        __cap_vw_size,
    ],
};

/// A renderer's IVideoWindow is what makes it one.
pub fn is_renderer(f: &Ref) -> bool {
    filter::own(f.get()).is_some_and(|f| matches!(f.v.kind, Kind::Renderer(_)))
}
