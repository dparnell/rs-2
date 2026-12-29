//! The pager (SysPager, WC_PAGESCROLLER): it holds one child window
//! (PGM_SETCHILD), asks its parent how big the child wants to be
//! (PGN_CALCSIZE), and when that is more than it has, scrolls the child
//! with an arrow button at each end (PGN_SCROLL lets the parent change
//! the step). Windows puts the buttons in the pager's non-client area;
//! here they are in its client area and the child is clipped to the part
//! between them with a window region.

use alloc::vec::Vec;

use crate::ctl::*;
use crate::win::*;

const PGM_SETCHILD: u32 = 0x1401;
const PGM_RECALCSIZE: u32 = 0x1402;
const PGM_FORWARDMOUSE: u32 = 0x1403;
const PGM_SETBKCOLOR: u32 = 0x1404;
const PGM_GETBKCOLOR: u32 = 0x1405;
const PGM_SETBORDER: u32 = 0x1406;
const PGM_GETBORDER: u32 = 0x1407;
const PGM_SETPOS: u32 = 0x1408;
const PGM_GETPOS: u32 = 0x1409;
const PGM_SETBUTTONSIZE: u32 = 0x140a;
const PGM_GETBUTTONSIZE: u32 = 0x140b;
const PGM_GETBUTTONSTATE: u32 = 0x140c;
const PGM_GETDROPTARGET: u32 = 0x140d;

const PGS_HORZ: u32 = 0x1;
const PGN_SCROLL: i32 = -901;
const PGN_CALCSIZE: i32 = -902;

const PGF_INVISIBLE: u32 = 0;
const PGF_NORMAL: u32 = 1;
const PGF_GRAYED: u32 = 2;
const PGF_DEPRESSED: u32 = 4;

const TIMER_ID: u32 = 0x5047;

struct Pager {
    child: u32,
    pos: i32,
    border: i32,
    button: i32,
    bk: u32,
    /// The child's size along the scrolling direction.
    extent: i32,
    /// The button held down: 0 none, 1 top/left, 2 bottom/right.
    held: u32,
}

fn st(h: u32) -> Option<&'static mut Pager> {
    state::<Pager>(h)
}

fn horz(h: u32) -> bool {
    style(h) & PGS_HORZ != 0
}

/// The client's length and breadth along the scrolling direction.
fn dims(h: u32) -> (i32, i32) {
    let c = client(h);
    if horz(h) { (c.w(), c.h()) } else { (c.h(), c.w()) }
}

fn scrolls(h: u32, t: &Pager) -> bool {
    t.extent > dims(h).0 - 2 * t.border
}

fn max_pos(h: u32, t: &Pager) -> i32 {
    (t.extent - (dims(h).0 - 2 * t.border - 2 * t.button)).max(0)
}

/// PGN_CALCSIZE: the child's size (the parent says).
fn calc(h: u32) {
    let horizontal = horz(h);
    let c = client(h);
    let (fl, w, hh) = if horizontal { (1u32, c.w(), c.h()) } else { (2, c.w(), c.h()) };
    let mut b = Vec::new();
    for v in [fl, w as u32, hh as u32] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    let (_, out) = notify_with(h, PGN_CALCSIZE, &b);
    let rd = |k: usize| rd32(out.as_ptr() as usize, NMHDR + 4 * k) as i32;
    if let Some(t) = st(h) {
        t.extent = if horizontal { rd(1) } else { rd(2) };
    }
}

/// Put the child where the position says, clipped between the buttons.
fn place(h: u32) {
    let Some(t) = st(h) else { return };
    if t.child == 0 {
        return;
    }
    let (len, breadth) = dims(h);
    let b = t.border;
    let scroll = scrolls(h, t);
    let lead = if scroll { t.button } else { 0 };
    t.pos = t.pos.clamp(0, if scroll { max_pos(h, t) } else { 0 });
    let start = b + lead - t.pos;
    let size = t.extent.max(len - 2 * b);
    let (x, y, w, hh) = if horz(h) { (start, b, size, breadth - 2 * b) } else { (b, start, breadth - 2 * b, size) };
    unsafe { SetWindowPos(t.child, 0, x, y, w, hh, 0x14) };
    // The part of the child between the buttons (child coordinates).
    let vis = len - 2 * b - 2 * lead;
    let r = if horz(h) { [t.pos, 0, t.pos + vis, hh] } else { [0, t.pos, w, t.pos + vis] };
    let rgn = if scroll { unsafe { CreateRectRgn(r[0], r[1], r[2], r[3]) } } else { 0 };
    unsafe { SetWindowRgn(t.child, rgn, 1) };
    invalidate(h);
}

unsafe extern "stdcall" {
    #[link_name = "W32USER.CreateRectRgn"]
    fn CreateRectRgn(l: i32, t: i32, r: i32, b: i32) -> u32;
    #[link_name = "W32USER.SetWindowRgn"]
    fn SetWindowRgn(h: u32, rgn: u32, redraw: i32) -> i32;
}

fn button_rects(h: u32, t: &Pager) -> (Rect, Rect) {
    let c = client(h);
    let b = t.border;
    if horz(h) {
        (Rect::new(b, b, b + t.button, c.b - b), Rect::new(c.r - b - t.button, b, c.r - b, c.b - b))
    } else {
        (Rect::new(b, b, c.r - b, b + t.button), Rect::new(b, c.b - b - t.button, c.r - b, c.b - b))
    }
}

/// Scroll a step (PGN_SCROLL: the parent may change iScroll).
fn scroll(h: u32, dir: u32) {
    let Some(t) = st(h) else { return };
    let c = client(h);
    let step = 20;
    // NMPGSCROLL: fwKeys (WORD, padded), rcParent, iDir, iXpos, iYpos,
    // iScroll.
    let pgf = if horz(h) { if dir == 1 { 4 } else { 8 } } else if dir == 1 { 1 } else { 2 }; // PGF_SCROLLLEFT/RIGHT/UP/DOWN
    let (xp, yp) = if horz(h) { (t.pos, 0) } else { (0, t.pos) };
    let mut b = Vec::new();
    for v in [0u32, c.l as u32, c.t as u32, c.r as u32, c.b as u32, pgf, xp as u32, yp as u32, step] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    let (_, out) = notify_with(h, PGN_SCROLL, &b);
    let n = (rd32(out.as_ptr() as usize, NMHDR + 32) as i32).max(1);
    let Some(t) = st(h) else { return };
    t.pos += if dir == 1 { -n } else { n };
    place(h);
}

fn on_paint(h: u32) {
    let c = client(h);
    let Some(t) = st(h) else { return };
    paint(h, 0, |hdc| {
        if t.bk == u32::MAX {
            fill(hdc, &c, COLOR_BTNFACE);
        } else {
            fill_rgb(hdc, &c, t.bk);
        }
        if scrolls(h, t) {
            let (a, b) = button_rects(h, t);
            let (ka, kb) = if horz(h) { (2u32, 3u32) } else { (0, 1) }; // DFCS_SCROLLLEFT/RIGHT, UP/DOWN
            let max = max_pos(h, t);
            for (r, k, held, enabled) in [(a, ka, t.held == 1, t.pos > 0), (b, kb, t.held == 2, t.pos < max)] {
                let mut rr = r;
                let st = k | 0x4000 /* DFCS_FLAT */ | if held { 0x200 } else { 0 } | if enabled { 0 } else { 0x100 };
                unsafe { DrawFrameControl(hdc, &mut rr, 3, st) };
            }
        }
    });
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2CctlPagerProc(h: u32, m: u32, w: usize, l: usize) -> usize {
    match m {
        WM_NCCREATE => {
            set_state(h, Pager { child: 0, pos: 0, border: 0, button: 12, bk: u32::MAX, extent: 0, held: 0 });
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        WM_NCDESTROY => {
            drop_state::<Pager>(h);
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        _ => {}
    }
    let Some(t) = st(h) else { return unsafe { DefWindowProcW(h, m, w, l) } };
    match m {
        WM_PAINT | WM_PRINTCLIENT => {
            paint_message(m, w);
            on_paint(h);
            0
        }
        WM_ERASEBKGND => 1,
        WM_SIZE => {
            calc(h);
            place(h);
            0
        }
        WM_LBUTTONDOWN => {
            if !scrolls(h, t) {
                return 0;
            }
            let (a, b) = button_rects(h, t);
            let (x, y) = (lo(l), hi(l));
            t.held = if a.contains(x, y) { 1 } else if b.contains(x, y) { 2 } else { 0 };
            if t.held != 0 {
                let d = t.held;
                unsafe {
                    SetCapture(h);
                    SetTimer(h, crate::handle(TIMER_ID), 100, 0);
                }
                scroll(h, d);
            }
            0
        }
        WM_TIMER if w == crate::handle(TIMER_ID) => {
            if t.held != 0 {
                let d = t.held;
                scroll(h, d);
            }
            0
        }
        WM_LBUTTONUP | WM_CAPTURECHANGED => {
            if t.held != 0 {
                t.held = 0;
                unsafe { KillTimer(h, crate::handle(TIMER_ID)) };
                if m == WM_LBUTTONUP {
                    unsafe { ReleaseCapture() };
                }
                invalidate(h);
            }
            0
        }
        WM_NOTIFY | WM_COMMAND => {
            // What the child tells its parent goes on to the pager's.
            let parent = unsafe { GetParent(h) };
            unsafe { SendMessageW(parent, m, w, l) }
        }
        PGM_SETCHILD => {
            t.child = l as u32;
            t.pos = 0;
            calc(h);
            place(h);
            0
        }
        PGM_RECALCSIZE => {
            calc(h);
            place(h);
            0
        }
        PGM_FORWARDMOUSE => 0,
        PGM_SETBKCOLOR => {
            invalidate(h);
            crate::handle(core::mem::replace(&mut t.bk, l as u32))
        }
        PGM_GETBKCOLOR => crate::handle(t.bk),
        PGM_SETBORDER => {
            let old = core::mem::replace(&mut t.border, (l as i32).max(0));
            place(h);
            crate::handle(old as u32)
        }
        PGM_GETBORDER => crate::handle(t.border as u32),
        PGM_SETPOS => {
            t.pos = l as i32;
            place(h);
            0
        }
        PGM_GETPOS => crate::handle(t.pos as u32),
        PGM_SETBUTTONSIZE => {
            let old = core::mem::replace(&mut t.button, (l as i32).max(6));
            place(h);
            crate::handle(old as u32)
        }
        PGM_GETBUTTONSIZE => crate::handle(t.button as u32),
        PGM_GETBUTTONSTATE => {
            if !scrolls(h, t) {
                return crate::handle(PGF_INVISIBLE);
            }
            let (enabled, held) = match l {
                1 => (t.pos > 0, t.held == 1),
                _ => (t.pos < max_pos(h, t), t.held == 2),
            };
            if held { crate::handle(PGF_DEPRESSED) } else if enabled { crate::handle(PGF_NORMAL) } else { crate::handle(PGF_GRAYED) }
        }
        PGM_GETDROPTARGET => 0,
        _ => unsafe { DefWindowProcW(h, m, w, l) },
    }
}
