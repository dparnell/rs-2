//! The toolbar's buttons: windows of their own that draw an icon, smoothed,
//! on the toolbar's colour, lighter or darker under the mouse and while
//! pressed. A click is a WM_COMMAND with the window's id to its owner.
//!
//! The pictures come from `icons` and go to the screen with GpiDrawBits.

use std::cell::Cell;
use std::ptr::null_mut;

use os2::*;

use crate::pm::{self, Low};

pub use crate::icons::Icon;
use crate::icons::render;

/// The button's colour under the mouse and pressed, and the icon's.
const HOVER: u32 = 0xe6e9ee;
const PRESSED: u32 = 0xd2d7df;
const INK: u32 = 0x3a4250;
const GREYED: u32 = 0xa8adb5;
/// A bookmark's star.
const GOLD: u32 = 0xe09b00;
/// A camera that is on.
const RED: u32 = 0xd81e1e;

thread_local! {
    /// The button under the mouse, and the one held down.
    static HOT: Cell<HWND> = const { Cell::new(0) };
    static HELD: Cell<HWND> = const { Cell::new(0) };
    /// What each button shows (by window).
    static ICONS: std::cell::RefCell<Vec<(HWND, Icon)>> = const { std::cell::RefCell::new(Vec::new()) };
}

pub const CLASS: &std::ffi::CStr = c"Web64.Button";

pub fn register(hab: HAB) {
    unsafe { WinRegisterClass(hab, Low::new(CLASS.to_bytes()).ptr(), Some(button_proc), CS_SIZEREDRAW, 0) };
}

/// A button; `name` is its window text, said by screen readers and shown as
/// its tip.
pub fn create(parent: HWND, name: &str, id: u16, icon: Icon) -> HWND {
    let h = pm::child(parent, Low::new(CLASS.to_bytes()).ptr(), name, WS_VISIBLE, id as ULONG);
    ICONS.with(|i| i.borrow_mut().push((h, icon)));
    h
}

/// Show another picture.
pub fn set_icon(h: HWND, icon: Icon) {
    let changed = ICONS.with(|i| {
        let mut i = i.borrow_mut();
        match i.iter_mut().find(|(w, _)| *w == h) {
            Some(e) if e.1 != icon => {
                e.1 = icon;
                true
            }
            _ => false,
        }
    });
    if changed {
        pm::invalidate(h);
    }
}

fn icon(h: HWND) -> Icon {
    ICONS.with(|i| i.borrow().iter().find(|(w, _)| *w == h).map_or(Icon::Menu, |e| e.1))
}

/// The mouse has left the buttons (it moved over another window).
pub fn leave() {
    let old = HOT.replace(0);
    if old != 0 {
        pm::invalidate(old);
    }
}

fn inside(h: HWND) -> bool {
    let p = pm::pointer_in(h);
    let (w, hh) = pm::size(h);
    p.x >= 0 && p.y >= 0 && p.x < w && p.y < hh
}

unsafe extern "C" fn button_proc(h: HWND, m: ULONG, a: MPARAM, b: MPARAM) -> MRESULT {
    let def = || unsafe { WinDefWindowProc(h, m, a, b) };
    let enabled = || unsafe { WinIsWindowEnabled(h) } != 0;
    match m {
        WM_MOUSEMOVE => {
            let old = HOT.replace(if enabled() { h } else { 0 });
            if old != h {
                if old != 0 {
                    pm::invalidate(old);
                }
                pm::invalidate(h);
            }
            if HELD.get() == h {
                pm::invalidate(h);
            }
            unsafe { WinSetPointer(HWND_DESKTOP, WinQuerySysPointer(HWND_DESKTOP, SPTR_ARROW as LONG, 0)) };
            1 as MRESULT
        }
        WM_BUTTON1DOWN | WM_BUTTON1DBLCLK => {
            if enabled() {
                HELD.set(h);
                unsafe { WinSetCapture(HWND_DESKTOP, h) };
                pm::invalidate(h);
            }
            1 as MRESULT
        }
        WM_BUTTON1UP => {
            if HELD.replace(0) == h {
                unsafe { WinSetCapture(HWND_DESKTOP, 0) };
                pm::invalidate(h);
                if inside(h) && enabled() {
                    let owner = unsafe { WinQueryWindow(h, QW_OWNER) };
                    let id = unsafe { WinQueryWindowUShort(h, QWS_ID) };
                    unsafe { WinPostMsg(owner, WM_COMMAND, id as usize as MPARAM, mpfrom2short(CMDSRC_PUSHBUTTON as u16, 1)) };
                }
            }
            1 as MRESULT
        }
        WM_ENABLE => {
            if !enabled() && HOT.get() == h {
                HOT.set(0);
            }
            pm::invalidate(h);
            MPVOID
        }
        WM_ERASEBACKGROUND => MPVOID,
        WM_PAINT => unsafe {
            let hps = WinBeginPaint(h, 0, null_mut());
            let (w, hh) = pm::size(h);
            let held = HELD.get() == h && inside(h);
            let back = if !enabled() {
                None
            } else if held {
                Some(PRESSED)
            } else if HOT.get() == h {
                Some(HOVER)
            } else {
                None
            };
            let ink = match icon(h) {
                _ if !enabled() => GREYED,
                Icon::StarFull => GOLD,
                Icon::Camera => RED,
                _ => INK,
            };
            let px = render(w, hh, icon(h), back, ink);
            blit(hps, w, hh, &px);
            WinEndPaint(hps);
            MPVOID
        },
        _ => def(),
    }
}

fn blit(hps: HPS, w: i32, h: i32, px: &[u8]) {
    let bih = BITMAPINFOHEADER2 { cbFix: size_of::<BITMAPINFOHEADER2>() as ULONG, cx: w as ULONG, cy: h as ULONG, cPlanes: 1, cBitCount: 24, ..Default::default() };
    let head = Low::new(unsafe { std::slice::from_raw_parts((&raw const bih).cast::<u8>(), size_of::<BITMAPINFOHEADER2>()) });
    let bits = Low::new(px);
    let p = [POINTL { x: 0, y: 0 }, POINTL { x: w - 1, y: h - 1 }, POINTL { x: 0, y: 0 }, POINTL { x: w, y: h }];
    let points = Low::new(unsafe { std::slice::from_raw_parts(p.as_ptr().cast::<u8>(), size_of_val(&p)) });
    unsafe { GpiDrawBits(hps, bits.ptr(), head.ptr(), 4, points.ptr(), ROP_SRCCOPY, BBO_IGNORE) };
}
