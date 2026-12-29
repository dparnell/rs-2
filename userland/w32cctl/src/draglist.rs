//! COMCTL32's drag lists and client-rectangle helper, from before list
//! views (Outlook Express's MSOE imports them by ordinal): MakeDragList
//! turns a list box into one whose items the parent can drag, told by the
//! registered "commctrl_DragListMsg" message; LBItemFromPt finds the item
//! under a point, scrolling the list when it is above or below it;
//! DrawInsert draws the arrow that shows where a dragged item will go; and
//! GetEffectiveClientRect is a window's client area less its visible
//! controls.

use alloc::boxed::Box;
use core::sync::atomic::AtomicI32;
use core::sync::atomic::Ordering::Relaxed;

use crate::subclass::{DefSubclassProc, RemoveWindowSubclass, SetWindowSubclass};
use crate::win::*;

unsafe extern "stdcall" {
    #[link_name = "W32USER.GetDlgItem"]
    fn GetDlgItem(h: u32, id: i32) -> u32;
    #[link_name = "W32USER.RegisterWindowMessageW"]
    fn RegisterWindowMessageW(name: *const u16) -> u32;
}

const WM_NCDESTROY: u32 = 0x82;
const WM_SETCURSOR: u32 = 0x20;
const WM_MOUSEMOVE: u32 = 0x200;
const WM_LBUTTONDOWN: u32 = 0x201;
const WM_LBUTTONUP: u32 = 0x202;
const WM_RBUTTONDOWN: u32 = 0x204;
const WM_CAPTURECHANGED: u32 = 0x215;
const WM_TIMER: u32 = 0x113;
const LB_GETTOPINDEX: u32 = 0x18e;
const LB_SETTOPINDEX: u32 = 0x197;
const LB_GETITEMRECT: u32 = 0x198;
const LB_GETCOUNT: u32 = 0x18b;
const GWL_ID: i32 = -12;
const GWL_STYLE: i32 = -16;
const WS_VISIBLE: u32 = 0x1000_0000;

// DRAGLISTINFO's notifications (WM_USER + 133 on).
const DL_BEGINDRAG: u32 = 0x485;
const DL_DRAGGING: u32 = 0x486;
const DL_DROPPED: u32 = 0x487;
const DL_CANCELDRAG: u32 = 0x488;
const DL_STOPCURSOR: u32 = 1;
const DL_COPYCURSOR: u32 = 2;
const IDC_ARROW: u32 = 32512;
const IDC_NO: u32 = 32648;

/// The id the subclass is set with, and its scrolling timer's.
const DRAG_ID: usize = 0x4472_6167;
const TIMER_ID: u32 = 666;
/// How often a list dragged past scrolls, in milliseconds.
const SCROLL_MS: u32 = 200;

/// A drag list's state, the subclass's reference data.
struct Drag {
    dragging: bool,
    /// The last cursor DL_DRAGGING asked for.
    cursor: u32,
}

/// DRAGLISTINFO.
#[repr(C)]
struct Info {
    notification: u32,
    hwnd: usize,
    pt: [i32; 2],
}

/// The registered message drag lists send their parents.
fn drag_message() -> u32 {
    static MSG: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    let m = MSG.load(core::sync::atomic::Ordering::Relaxed);
    if m != 0 {
        return m;
    }
    let name: alloc::vec::Vec<u16> = "commctrl_DragListMsg\0".encode_utf16().collect();
    let m = unsafe { RegisterWindowMessageW(name.as_ptr()) };
    MSG.store(m, core::sync::atomic::Ordering::Relaxed);
    m
}

/// Tell the list's parent `what`, with the cursor where it is now.
fn notify(w: u32, what: u32) -> u32 {
    let mut info = Info { notification: what, hwnd: crate::handle(w), pt: [0; 2] };
    unsafe {
        GetCursorPos(&mut info.pt);
        (SendMessageW(GetParent(w), drag_message(), GetWindowLongW(w, GWL_ID) as usize, &mut info as *mut Info as usize)) as u32
    }
}

fn end(w: u32, d: &mut Drag, what: u32) {
    d.dragging = false;
    unsafe {
        KillTimer(w, TIMER_ID as usize);
        ReleaseCapture();
    }
    notify(w, what);
}

/// The list box's subclass while it is a drag list.
unsafe extern "stdcall" fn drag_proc(w: usize, m: u32, wp: usize, lp: usize, _id: usize, data: usize) -> usize {
    let w = w as u32;
    let d = unsafe { &mut *(data as *mut Drag) };
    match m {
        WM_LBUTTONDOWN if !d.dragging => {
            unsafe { SetFocus(w) };
            if notify(w, DL_BEGINDRAG) != 0 {
                d.dragging = true;
                d.cursor = 0;
                unsafe {
                    SetCapture(w);
                    SetTimer(w, TIMER_ID as usize, SCROLL_MS, 0);
                }
                return 0;
            }
        }
        WM_MOUSEMOVE | WM_TIMER if d.dragging && (m == WM_MOUSEMOVE || wp == TIMER_ID as usize) => {
            d.cursor = notify(w, DL_DRAGGING);
            let c = match d.cursor {
                DL_STOPCURSOR => IDC_NO,
                DL_COPYCURSOR | 0 => IDC_ARROW,
                _ => IDC_ARROW,
            };
            unsafe { SetCursor(LoadCursorW(0, c as usize)) };
            return 0;
        }
        WM_LBUTTONUP if d.dragging => {
            end(w, d, DL_DROPPED);
            return 0;
        }
        WM_RBUTTONDOWN if d.dragging => {
            end(w, d, DL_CANCELDRAG);
            return 0;
        }
        WM_CAPTURECHANGED if d.dragging => {
            // Capture taken elsewhere (another window, a menu): cancelled.
            d.dragging = false;
            unsafe { KillTimer(w, TIMER_ID as usize) };
            notify(w, DL_CANCELDRAG);
            return 0;
        }
        WM_SETCURSOR if d.dragging => return 1,
        WM_NCDESTROY => {
            RemoveWindowSubclass(w, (drag_proc as *const () as u32) as usize, DRAG_ID);
            drop(unsafe { Box::from_raw(data as *mut Drag) });
        }
        _ => {}
    }
    DefSubclassProc(w, m, wp, lp)
}

/// MakeDragList (ordinal 13): the list box's parent is told of drags.
#[unsafe(no_mangle)]
pub extern "stdcall" fn MakeDragList(lb: u32) -> i32 {
    drag_message();
    let d = Box::into_raw(Box::new(Drag { dragging: false, cursor: 0 }));
    if SetWindowSubclass(lb, (drag_proc as *const () as u32) as usize, DRAG_ID, (d as u32) as usize) == 0 {
        drop(unsafe { Box::from_raw(d) });
        return 0;
    }
    1
}

/// LBItemFromPt (ordinal 14): the list box's item at the screen point, or
/// -1; with `scroll`, a point above or below the list scrolls it a line
/// (no more often than every 200 ms).
#[cfg_attr(target_arch = "x86", unsafe(no_mangle))]
pub extern "stdcall" fn LBItemFromPt(lb: u32, x: i32, y: i32, scroll: i32) -> i32 {
    static LAST: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    let mut p = [x, y];
    let mut rc = Rect::default();
    unsafe {
        ScreenToClient(lb, &mut p);
        GetClientRect(lb, &mut rc);
    }
    let top = unsafe { SendMessageW(lb, LB_GETTOPINDEX, 0, 0) } as i32;
    let inside = p[0] >= rc.l && p[0] < rc.r && p[1] >= rc.t && p[1] < rc.b;
    if !inside {
        if scroll != 0 && p[0] >= rc.l && p[0] < rc.r {
            let now = unsafe { GetTickCount() };
            if now.wrapping_sub(LAST.load(core::sync::atomic::Ordering::Relaxed)) >= SCROLL_MS {
                LAST.store(now, core::sync::atomic::Ordering::Relaxed);
                let to = if p[1] < rc.t { top - 1 } else { top + 1 };
                if to >= 0 {
                    unsafe { SendMessageW(lb, LB_SETTOPINDEX, (to as u32) as usize, 0) };
                }
            }
        }
        return -1;
    }
    let count = unsafe { SendMessageW(lb, LB_GETCOUNT, 0, 0) } as i32;
    for i in top.max(0)..count {
        let mut r = Rect::default();
        if unsafe { SendMessageW(lb, LB_GETITEMRECT, (i as u32) as usize, &mut r as *mut Rect as usize) } as i32 == -1 {
            break;
        }
        if r.t > rc.b {
            break;
        }
        if p[1] >= r.t && p[1] < r.b {
            return i;
        }
    }
    -1
}

/// Where DrawInsert last drew its arrow: its parent (0: none) and
/// rectangle there. (One drag at a time, as there is one mouse.)
static ARROW: [AtomicI32; 5] = [const { AtomicI32::new(0) }; 5];

fn last_arrow() -> Option<(u32, Rect)> {
    let v: [i32; 5] = core::array::from_fn(|i| ARROW[i].load(Relaxed));
    (v[0] != 0).then(|| (v[0] as u32, Rect { l: v[1], t: v[2], r: v[3], b: v[4] }))
}

fn set_arrow(a: Option<(u32, Rect)>) {
    let (p, r) = a.unwrap_or_default();
    for (i, v) in [p as i32, r.l, r.t, r.r, r.b].into_iter().enumerate() {
        ARROW[i].store(v, Relaxed);
    }
}

/// DrawInsert (ordinal 15): an arrow left of the list box at item `item`
/// (none for -1), the last one drawn erased.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DrawInsert(parent: u32, lb: u32, item: i32) {
    const W: i32 = 8;
    let mut r = Rect::default();
    let at = if item >= 0 && unsafe { SendMessageW(lb, LB_GETITEMRECT, (item as u32) as usize, &mut r as *mut Rect as usize) } as i32 != -1 {
        let mut l = Rect::default();
        unsafe {
            GetWindowRect(lb, &mut l);
            MapWindowPoints(0, parent, &mut l, 2);
        }
        // The arrow's tip at the item's top edge, just left of the list.
        let y = l.t + r.t;
        Some(Rect { l: l.l - W - 2, t: y - W / 2, r: l.l - 1, b: y + W / 2 + 1 })
    } else {
        None
    };
    let last = last_arrow();
    set_arrow(at.map(|r| (parent, r)));
    if let Some((p, old)) = last {
        if Some(old.t) == at.map(|a| a.t) && p == parent {
            return;
        }
        unsafe {
            InvalidateRect(p, &old, 1);
            UpdateWindow(p);
        }
    }
    let Some(a) = at else { return };
    unsafe {
        let dc = GetDC(parent);
        let pen = CreatePen(0, 1, GetSysColor(18));
        let old = SelectObject(dc, pen);
        let mid = (a.t + a.b) / 2;
        // A right-pointing triangle filled with lines.
        for k in 0..W / 2 + 1 {
            MoveToEx(dc, a.l + k, mid - (W / 2 - k), core::ptr::null_mut());
            LineTo(dc, a.l + k, mid + (W / 2 - k) + 1);
        }
        MoveToEx(dc, a.l + W / 2, mid, core::ptr::null_mut());
        LineTo(dc, a.r, mid);
        SelectObject(dc, old);
        DeleteObject(pen);
        ReleaseDC(parent, dc);
    }
}

/// GetEffectiveClientRect (ordinal 4): the client area less every
/// visible control `info` names: pairs of integers, the first pair the
/// window's own (skipped), then a flag and a control id each, ending at a
/// zero flag.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetEffectiveClientRect(w: u32, out: *mut Rect, info: *const i32) {
    if out.is_null() {
        return;
    }
    unsafe { GetClientRect(w, out) };
    if info.is_null() {
        return;
    }
    let mut p = info;
    loop {
        p = unsafe { p.add(2) };
        if unsafe { *p } == 0 {
            return;
        }
        let ctl = unsafe { GetDlgItem(w, *p.add(1)) };
        if ctl != 0 && unsafe { GetWindowLongW(ctl, GWL_STYLE) } & WS_VISIBLE != 0 {
            let mut c = Rect::default();
            unsafe {
                GetWindowRect(ctl, &mut c);
                MapWindowPoints(0, w, &mut c, 2);
                subtract(&mut *out, &c);
            }
        }
    }
}

/// SubtractRect: `r` less `c` when `c` covers a whole side of it.
fn subtract(r: &mut Rect, c: &Rect) {
    let covers_x = c.l <= r.l && c.r >= r.r;
    let covers_y = c.t <= r.t && c.b >= r.b;
    if covers_x && c.t <= r.t && c.b > r.t {
        r.t = c.b.min(r.b);
    } else if covers_x && c.b >= r.b && c.t < r.b {
        r.b = c.t.max(r.t);
    } else if covers_y && c.l <= r.l && c.r > r.l {
        r.l = c.r.min(r.r);
    } else if covers_y && c.r >= r.r && c.l < r.r {
        r.r = c.l.max(r.l);
    }
}
