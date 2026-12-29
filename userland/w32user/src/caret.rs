//! The caret (CreateCaret, SetCaretPos, ShowCaret...) on PM's text
//! cursor of the window's client.

use crate::pm::*;
use crate::wnd::{self as user, wnd};
use crate::Global;

pub struct Caret {
    pub hwnd: u16,
    pub cy: i32,
    pub x: i32,
    pub y: i32,
    /// Hidden this many times (ShowCaret undoes one).
    hidden: i32,
    /// Made with a bitmap that is all black: inverting nothing, it never
    /// shows (PuTTY's, which draws its own).
    blank: bool,
}

pub static CARET: Global<Option<Caret>> = Global::new(None);
pub static BLINK: Global<u32> = Global::new(530);

fn pm_y(h: u16, y: i32, cy: i32) -> i32 {
    let c = wnd(h).map_or(0, |w| w.client);
    user::client_height(c) - y - cy
}

/// `bm`: 0 a solid caret, 1 a gray one, else a bitmap, whose size it has.
/// (PM's cursor is a box: of the bitmap's bits only whether there are any
/// counts.)
pub fn create(h: u16, bm: u32, cx: i32, cy: i32) {
    destroy();
    let gray = bm == 1;
    let (mut cx, mut cy, mut blank) = (cx, cy, false);
    if bm > 1
        && let Some((_, w, bh, _)) = crate::bitmap::bitmap_of(bm as u16)
    {
        let mut bits = alloc::vec![0u8; crate::bitmap::get_ddb_bits(bm as u16, core::ptr::null_mut(), 0) as usize];
        crate::bitmap::get_ddb_bits(bm as u16, bits.as_mut_ptr(), bits.len());
        (cx, cy, blank) = (w, bh, bits.iter().all(|&b| b == 0));
    }
    let Some(c) = wnd(h).map(|w| w.client) else { return };
    let cx = if cx <= 0 { 1 } else { cx };
    let cy = if cy <= 0 { 16 } else { cy };
    // CURSOR_FLASH; CURSOR_HALFTONE for a gray caret.
    let fs = 0x0004 | if gray { 0x0001 } else { 0 };
    unsafe { WinCreateCursor(c, 0, pm_y(h, 0, cy), cx, cy, fs, core::ptr::null()) };
    *CARET.get() = Some(Caret { hwnd: h, cy, x: 0, y: 0, hidden: 1, blank });
}

pub fn destroy() {
    if let Some(c) = CARET.get().take() {
        if let Some(pm) = wnd(c.hwnd).map(|w| w.client) {
            unsafe { WinDestroyCursor(pm) };
        }
    }
}

pub fn set_pos(x: i32, y: i32) {
    let Some(c) = CARET.get().as_mut() else { return };
    c.x = x;
    c.y = y;
    let (h, cy) = (c.hwnd, c.cy);
    let Some(pm) = wnd(h).map(|w| w.client) else { return };
    // CURSOR_SETPOS
    unsafe { WinCreateCursor(pm, x, pm_y(h, y, cy), 0, 0, 0x8000, core::ptr::null()) };
}

pub fn show(h: u16, on: bool) {
    let Some(c) = CARET.get().as_mut() else { return };
    if h != 0 && c.hwnd != h {
        return;
    }
    let was = c.hidden <= 0;
    c.hidden += if on { -1 } else { 1 };
    c.hidden = c.hidden.max(0);
    let now = c.hidden <= 0;
    if was != now && !c.blank {
        if let Some(pm) = wnd(c.hwnd).map(|w| w.client) {
            unsafe { WinShowCursor(pm, now as u32) };
        }
    }
}

/// BeginPaint: PM hides the cursor while its window paints.
pub fn hide_for_paint(_h: u16) {}

/// A window is going: its caret too.
pub fn window_gone(h: u16) {
    if CARET.get().as_ref().is_some_and(|c| c.hwnd == h) {
        destroy();
    }
}
