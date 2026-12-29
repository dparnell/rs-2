//! The up-down control (msctls_updown32, UPDOWN_CLASS): two arrow
//! buttons that step a position within a range, often beside a "buddy"
//! window (usually an edit control) that shows the position as text.
//!
//! A press asks the parent first (UDN_DELTAPOS, which may refuse or
//! change the step), moves the position, writes it into the buddy
//! (UDS_SETBUDDYINT) and sends WM_VSCROLL (WM_HSCROLL with UDS_HORZ)
//! with SB_THUMBPOSITION; holding the button repeats, faster as the
//! acceleration table says; letting go sends SB_ENDSCROLL. With
//! UDS_ARROWKEYS the buddy is subclassed so that its Up and Down keys
//! step too.

use alloc::vec::Vec;

use crate::ctl::*;
use crate::win::*;

const UDM_SETRANGE: u32 = 0x465;
const UDM_GETRANGE: u32 = 0x466;
const UDM_SETPOS: u32 = 0x467;
const UDM_GETPOS: u32 = 0x468;
const UDM_SETBUDDY: u32 = 0x469;
const UDM_GETBUDDY: u32 = 0x46a;
const UDM_SETACCEL: u32 = 0x46b;
const UDM_GETACCEL: u32 = 0x46c;
const UDM_SETBASE: u32 = 0x46d;
const UDM_GETBASE: u32 = 0x46e;
const UDM_SETRANGE32: u32 = 0x46f;
const UDM_GETRANGE32: u32 = 0x470;
const UDM_SETPOS32: u32 = 0x471;
const UDM_GETPOS32: u32 = 0x472;
const CCM_SETUNICODEFORMAT: u32 = 0x2005;
const CCM_GETUNICODEFORMAT: u32 = 0x2006;

const UDS_WRAP: u32 = 0x1;
const UDS_SETBUDDYINT: u32 = 0x2;
const UDS_ALIGNRIGHT: u32 = 0x4;
const UDS_ALIGNLEFT: u32 = 0x8;
const UDS_AUTOBUDDY: u32 = 0x10;
const UDS_ARROWKEYS: u32 = 0x20;
const UDS_HORZ: u32 = 0x40;
const UDS_NOTHOUSANDS: u32 = 0x80;

const UDN_DELTAPOS: i32 = -722;

const SB_THUMBPOSITION: u32 = 4;
const SB_ENDSCROLL: u32 = 8;

const VK_LEFT: u32 = 0x25;
const VK_UP: u32 = 0x26;
const VK_RIGHT: u32 = 0x27;
const VK_DOWN: u32 = 0x28;
const WM_KEYUP: u32 = 0x101;
const GWL_WNDPROC: i32 = -4;
const GW_HWNDPREV: u32 = 3;

const TIMER_ID: u32 = 0x5544;
/// The wait before a held button starts repeating, and the repeat rate.
const FIRST_DELAY: u32 = 500;
const REPEAT: u32 = 100;

struct UpDown {
    min: i32,
    max: i32,
    pos: i32,
    buddy: u32,
    base: u32,
    /// (seconds held, step) pairs, by seconds.
    accel: Vec<(u32, u32)>,
    /// The arrow held: 0 none, 1 up (right), 2 down (left).
    held: u32,
    /// When it was pressed (ms).
    since: u32,
    /// A key is stepping (UDS_ARROWKEYS).
    key: bool,
}

fn st(h: u32) -> Option<&'static mut UpDown> {
    state::<UpDown>(h)
}

fn horz(h: u32) -> bool {
    style(h) & UDS_HORZ != 0
}

/// The arrows' rectangles: the incrementing one (up, or right) first.
fn halves(h: u32) -> (Rect, Rect) {
    let c = client(h);
    if horz(h) {
        let m = c.w() / 2;
        (Rect::new(m, 0, c.r, c.b), Rect::new(0, 0, m, c.b))
    } else {
        let m = c.h() / 2;
        (Rect::new(0, 0, c.r, m), Rect::new(0, m, c.r, c.b))
    }
}

fn in_range(t: &UpDown, v: i32) -> bool {
    if t.max >= t.min { (t.min..=t.max).contains(&v) } else { (t.max..=t.min).contains(&v) }
}

fn clamp(t: &UpDown, v: i32) -> i32 {
    if t.max >= t.min { v.clamp(t.min, t.max) } else { v.clamp(t.max, t.min) }
}

/// Move the position by `delta` (wrapping round with UDS_WRAP, else
/// stopping at the end); true if it moved.
fn offset(h: u32, t: &mut UpDown, delta: i32) -> bool {
    let (lo, hi) = if t.max >= t.min { (t.min, t.max) } else { (t.max, t.min) };
    let mut v = t.pos.saturating_add(delta);
    if v > hi {
        v = if style(h) & UDS_WRAP != 0 { lo } else { hi };
    } else if v < lo {
        v = if style(h) & UDS_WRAP != 0 { hi } else { lo };
    }
    let moved = v != t.pos;
    t.pos = v;
    moved
}

fn thousands() -> u16 {
    let mut b = [0u16; 4];
    let n = unsafe { GetLocaleInfoW(0x400, 0x0f, b.as_mut_ptr(), 4) }; // LOCALE_STHOUSAND
    if n > 1 { b[0] } else { b',' as u16 }
}

/// The position as the buddy shows it.
fn format(h: u32, t: &UpDown) -> Vec<u16> {
    let mut out = Vec::new();
    if t.base == 16 {
        out.extend("0x".bytes().map(u16::from));
        let v = t.pos as u32;
        let digits = if v > 0xffff { 8 } else { 4 };
        for i in (0..digits).rev() {
            out.push(b"0123456789ABCDEF"[(v >> (i * 4) & 0xf) as usize] as u16);
        }
        return out;
    }
    let neg = t.pos < 0;
    let mut v = (t.pos as i64).unsigned_abs();
    let mut digits = Vec::new();
    loop {
        digits.push(b'0' as u16 + (v % 10) as u16);
        v /= 10;
        if v == 0 {
            break;
        }
    }
    let sep = (style(h) & UDS_NOTHOUSANDS == 0).then(thousands);
    if neg {
        out.push(b'-' as u16);
    }
    for (i, &d) in digits.iter().enumerate().rev() {
        out.push(d);
        if i > 0 && i % 3 == 0 {
            if let Some(s) = sep {
                out.push(s);
            }
        }
    }
    out
}

/// Show the position in the buddy (UDS_SETBUDDYINT).
fn set_buddy_int(h: u32) {
    let Some(t) = st(h) else { return };
    if t.buddy == 0 || style(h) & UDS_SETBUDDYINT == 0 {
        return;
    }
    let mut s = format(h, t);
    s.push(0);
    unsafe { SetWindowTextW(t.buddy, s.as_ptr()) };
}

/// Read the position back from the buddy's text (UDS_SETBUDDYINT): true
/// if it holds a number in range (the position becomes it).
fn get_buddy_int(h: u32) -> bool {
    let Some(t) = st(h) else { return false };
    if t.buddy == 0 || style(h) & UDS_SETBUDDYINT == 0 {
        return false;
    }
    let mut b = [0u16; 64];
    let n = unsafe { GetWindowTextW(t.buddy, b.as_mut_ptr(), 64) }.max(0) as usize;
    let sep = thousands();
    let s: Vec<u8> = b[..n].iter().filter(|&&c| c != sep && c != b' ' as u16).map(|&c| if c < 0x80 { c as u8 } else { b'?' }).collect();
    let v = if t.base == 16 {
        let d = s.strip_prefix(b"0x").or_else(|| s.strip_prefix(b"0X")).unwrap_or(&s);
        parse(d, 16)
    } else {
        match s.strip_prefix(b"-") {
            Some(d) => parse(d, 10).map(|v| -v),
            None => parse(&s, 10),
        }
    };
    match v {
        Some(v) if v >= i32::MIN as i64 && v <= i32::MAX as i64 && in_range(t, v as i32) => {
            t.pos = v as i32;
            true
        }
        _ => false,
    }
}

fn parse(d: &[u8], base: u32) -> Option<i64> {
    if d.is_empty() || d.len() > 12 {
        return None;
    }
    let mut v: i64 = 0;
    for &c in d {
        v = v * base as i64 + (c as char).to_digit(base)? as i64;
    }
    Some(v)
}

/// One step up (`up`) or down: UDN_DELTAPOS, the move, the buddy, then
/// WM_VSCROLL/WM_HSCROLL (sent whether or not it moved, as Windows
/// does).
fn step(h: u32, up: bool, n: u32) {
    get_buddy_int(h);
    let Some(t) = st(h) else { return };
    let mut delta = n as i32;
    if !up {
        delta = -delta;
    }
    if t.max < t.min {
        delta = -delta;
    }
    let mut b = Vec::new();
    b.extend_from_slice(&t.pos.to_le_bytes());
    b.extend_from_slice(&delta.to_le_bytes());
    let (r, out) = notify_with(h, UDN_DELTAPOS, &b);
    let Some(t) = st(h) else { return };
    if r == 0 {
        let d = rd32(out.as_ptr() as usize, NMHDR + 4) as i32;
        if offset(h, t, d) {
            set_buddy_int(h);
        }
    }
    scroll_notify(h, SB_THUMBPOSITION);
}

fn scroll_notify(h: u32, code: u32) {
    let Some(t) = st(h) else { return };
    let parent = unsafe { GetParent(h) };
    if parent != 0 {
        let m = if horz(h) { WM_HSCROLL } else { WM_VSCROLL };
        unsafe { SendMessageW(parent, m, (code | (t.pos as u32) << 16) as usize, h as usize) };
    }
}

/// The step for a button held `ms` milliseconds.
fn accel_step(t: &UpDown, ms: u32) -> u32 {
    let secs = ms / 1000;
    t.accel.iter().take_while(|a| a.0 <= secs).last().map_or(1, |a| a.1.max(1))
}

/// Attach a buddy (0: none): with UDS_ALIGNLEFT or UDS_ALIGNRIGHT the
/// buddy gives up the control's width on that side and the control takes
/// its place, as tall as the buddy.
fn set_buddy(h: u32, b: usize) -> u32 {
    let Some(t) = st(h) else { return 0 };
    let old = t.buddy;
    if b != old as usize {
        unsubclass(old);
    }
    t.buddy = if b != 0 && unsafe { IsWindow(b as u32) } != 0 { b as u32 } else { 0 };
    let b = t.buddy;
    if b == 0 {
        return old;
    }
    let s = style(h);
    if s & UDS_ARROWKEYS != 0 {
        subclass(b, h);
    }
    if s & (UDS_ALIGNLEFT | UDS_ALIGNRIGHT) != 0 {
        let bp = unsafe { GetParent(b) };
        let mut br = Rect::default();
        unsafe {
            GetWindowRect(b, &mut br);
            MapWindowPoints(0, bp, &mut br, 2);
        }
        let mut me = Rect::default();
        unsafe { GetWindowRect(h, &mut me) };
        let w = if me.w() > 0 { me.w() } else { unsafe { GetSystemMetrics(2) } }; // SM_CXVSCROLL
        let x = if s & UDS_ALIGNLEFT != 0 {
            let x = br.l;
            br.l += w;
            x
        } else {
            br.r -= w;
            br.r
        };
        unsafe {
            SetWindowPos(b, 0, br.l, br.t, br.w().max(0), br.h(), 0x14); // SWP_NOZORDER | SWP_NOACTIVATE
            SetWindowPos(h, 0, x, br.t, w, br.h(), 0x14);
        }
    }
    set_buddy_int(h);
    old
}

// ---- The buddy's subclass (UDS_ARROWKEYS) ----

// The buddy keeps its old procedure and its up-down control in two
// window properties.
const OLD_PROC: &str = "Rs2UpDownOld";
const CONTROL: &str = "Rs2UpDownCtl";

unsafe extern "C" {
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2CctlUpDownBuddyProc")]
    fn __w32t_Rs2CctlUpDownBuddyProc();
}

fn prop(b: u32, n: &str) -> u32 {
    let z = wz(n);
    unsafe { (GetPropW(b, z.as_ptr())) as u32 }
}

fn subclass(b: u32, h: u32) {
    if prop(b, OLD_PROC) != 0 {
        unsafe { SetPropW(b, wz(CONTROL).as_ptr(), h as usize) };
        return;
    }
    let old = unsafe { SetWindowLongPtrW(b, GWL_WNDPROC, (__w32t_Rs2CctlUpDownBuddyProc as unsafe extern "C" fn()) as usize) };
    unsafe {
        SetPropW(b, wz(OLD_PROC).as_ptr(), old);
        SetPropW(b, wz(CONTROL).as_ptr(), h as usize);
    }
}

fn unsubclass(b: u32) {
    if b == 0 || unsafe { IsWindow(b) } == 0 {
        return;
    }
    let old = prop(b, OLD_PROC);
    if old == 0 {
        return;
    }
    unsafe {
        SetWindowLongPtrW(b, GWL_WNDPROC, old as usize);
        RemovePropW(b, wz(OLD_PROC).as_ptr());
        RemovePropW(b, wz(CONTROL).as_ptr());
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2CctlUpDownBuddyProc(b: u32, m: u32, w: usize, l: usize) -> usize {
    let old = prop(b, OLD_PROC);
    let h = prop(b, CONTROL);
    if old == 0 {
        return unsafe { DefWindowProcW(b, m, w, l) };
    }
    match m {
        WM_KEYDOWN | WM_KEYUP if matches!(w as u32, VK_UP | VK_DOWN) && h != 0 => {
            return Rs2CctlUpDownProc(h, m, w, l);
        }
        WM_NCDESTROY => {
            unsafe {
                SetWindowLongPtrW(b, GWL_WNDPROC, crate::handle(old));
                RemovePropW(b, wz(OLD_PROC).as_ptr());
                RemovePropW(b, wz(CONTROL).as_ptr());
            }
            if let Some(t) = st(h) {
                if t.buddy == b {
                    t.buddy = 0;
                }
            }
        }
        _ => {}
    }
    unsafe { CallWindowProcW(crate::handle(old), b, m, w, l) }
}

fn on_paint(h: u32) {
    let enabled = unsafe { IsWindowEnabled(h) } != 0;
    let held = st(h).map_or(0, |t| t.held);
    let (a, b) = halves(h);
    let (ka, kb) = if horz(h) { (3u32, 2u32) } else { (0, 1) }; // DFCS_SCROLLRIGHT/LEFT, UP/DOWN
    paint(h, 0, |hdc| {
        for (r, k, down) in [(a, ka, held == 1), (b, kb, held == 2)] {
            let mut rr = r;
            let s = k | if down { 0x200 } else { 0 } | if enabled { 0 } else { 0x100 }; // DFCS_PUSHED, DFCS_INACTIVE
            unsafe { DrawFrameControl(hdc, &mut rr, 3, s) }; // DFC_SCROLL
        }
    });
}

fn release(h: u32) {
    let Some(t) = st(h) else { return };
    if t.held == 0 {
        return;
    }
    t.held = 0;
    unsafe { KillTimer(h, TIMER_ID as usize) };
    invalidate(h);
    scroll_notify(h, SB_ENDSCROLL);
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2CctlUpDownProc(h: u32, m: u32, w: usize, l: usize) -> usize {
    match m {
        WM_NCCREATE => {
            set_state(h, UpDown { min: 100, max: 0, pos: 0, buddy: 0, base: 10, accel: alloc::vec![(0, 1), (2, 5), (5, 20)], held: 0, since: 0, key: false });
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        WM_NCDESTROY => {
            if let Some(t) = st(h) {
                unsubclass(t.buddy);
            }
            drop_state::<UpDown>(h);
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        _ => {}
    }
    let Some(t) = st(h) else { return unsafe { DefWindowProcW(h, m, w, l) } };
    match m {
        WM_CREATE => {
            if style(h) & UDS_AUTOBUDDY != 0 {
                let prev = unsafe { GetWindow(h, GW_HWNDPREV) };
                set_buddy(h, crate::handle(prev));
            }
            0
        }
        WM_PAINT | WM_PRINTCLIENT => {
            paint_message(m, w);
            on_paint(h);
            0
        }
        WM_ERASEBKGND => 1,
        WM_ENABLE => {
            if w == 0 {
                release(h);
            }
            invalidate(h);
            0
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            if unsafe { IsWindowEnabled(h) } == 0 {
                return 0;
            }
            let (a, b) = halves(h);
            let (x, y) = (lo(l), hi(l));
            let which = if a.contains(x, y) { 1 } else if b.contains(x, y) { 2 } else { 0 };
            if which == 0 {
                return 0;
            }
            t.held = which;
            t.since = unsafe { GetTickCount() };
            let n = accel_step(t, 0);
            unsafe {
                SetCapture(h);
                SetTimer(h, crate::handle(TIMER_ID), FIRST_DELAY, 0);
            }
            invalidate(h);
            step(h, which == 1, n);
            0
        }
        WM_MOUSEMOVE => {
            // The held arrow shows pressed only while the pointer is on it.
            if t.held != 0 && unsafe { GetCapture() } == h {
                invalidate(h);
            }
            0
        }
        WM_TIMER if w == crate::handle(TIMER_ID) => {
            if t.held == 0 {
                unsafe { KillTimer(h, crate::handle(TIMER_ID)) };
                return 0;
            }
            unsafe { SetTimer(h, crate::handle(TIMER_ID), REPEAT, 0) };
            // Repeat only while the pointer is over the arrow held.
            let mut p = [0i32; 2];
            unsafe {
                GetCursorPos(&mut p);
                ScreenToClient(h, &mut p);
            }
            let (a, b) = halves(h);
            let r = if t.held == 1 { a } else { b };
            if r.contains(p[0], p[1]) {
                let n = accel_step(t, unsafe { GetTickCount() }.wrapping_sub(t.since));
                let up = t.held == 1;
                step(h, up, n);
            }
            0
        }
        WM_LBUTTONUP => {
            if t.held != 0 {
                unsafe { ReleaseCapture() };
                release(h);
            }
            0
        }
        WM_CAPTURECHANGED => {
            release(h);
            0
        }
        WM_KEYDOWN if style(h) & UDS_ARROWKEYS != 0 && matches!(w as u32, VK_UP | VK_DOWN | VK_LEFT | VK_RIGHT) => {
            if !t.key {
                t.key = true;
                t.since = unsafe { GetTickCount() };
            }
            let n = accel_step(t, unsafe { GetTickCount() }.wrapping_sub(t.since));
            step(h, matches!(w as u32, VK_UP | VK_RIGHT), n);
            0
        }
        WM_KEYUP if t.key => {
            t.key = false;
            scroll_notify(h, SB_ENDSCROLL);
            0
        }
        WM_GETDLGCODE => 0x1, // DLGC_WANTARROWS
        UDM_SETRANGE => {
            t.max = l as u16 as i16 as i32;
            t.min = (l >> 16) as u16 as i16 as i32;
            0
        }
        UDM_GETRANGE => crate::handle((t.max as u32 & 0xffff) | (t.min as u32) << 16),
        UDM_SETRANGE32 => {
            t.min = w as i32;
            t.max = l as i32;
            0
        }
        UDM_GETRANGE32 => {
            if w != 0 {
                wr32(w, 0, t.min as u32);
            }
            if l != 0 {
                wr32(l, 0, t.max as u32);
            }
            0
        }
        UDM_SETPOS | UDM_SETPOS32 => {
            let v = if m == UDM_SETPOS { l as u16 as i16 as i32 } else { l as i32 };
            let old = t.pos;
            t.pos = clamp(t, v);
            set_buddy_int(h);
            if m == UDM_SETPOS { crate::handle(old as u32 & 0xffff) } else { crate::handle(old as u32) }
        }
        UDM_GETPOS => {
            let ok = get_buddy_int(h) || style(h) & UDS_SETBUDDYINT == 0 || st(h).is_some_and(|t| t.buddy == 0);
            let pos = st(h).map_or(0, |t| t.pos);
            crate::handle((pos as u32 & 0xffff) | if ok { 0 } else { 1 << 16 })
        }
        UDM_GETPOS32 => {
            let ok = get_buddy_int(h) || style(h) & UDS_SETBUDDYINT == 0 || st(h).is_some_and(|t| t.buddy == 0);
            if l != 0 {
                wr32(l, 0, !ok as u32);
            }
            st(h).map_or(0, |t| crate::handle(t.pos as u32))
        }
        UDM_SETBUDDY => crate::handle(set_buddy(h, w)),
        UDM_GETBUDDY => crate::handle(t.buddy),
        UDM_SETBASE => {
            if w != 10 && w != 16 {
                return 0;
            }
            let old = core::mem::replace(&mut t.base, w as u32);
            set_buddy_int(h);
            crate::handle(old)
        }
        UDM_GETBASE => crate::handle(t.base),
        UDM_SETACCEL => {
            if w == 0 || l == 0 {
                return 0;
            }
            let mut v: Vec<(u32, u32)> = (0..w.min(64)).map(|i| (rd32(l, i * 8), rd32(l, i * 8 + 4))).collect();
            v.sort_by_key(|a| a.0);
            t.accel = v;
            1
        }
        UDM_GETACCEL => {
            if l != 0 {
                for (i, a) in t.accel.iter().enumerate().take(w as usize) {
                    wr32(l, i * 8, a.0);
                    wr32(l, i * 8 + 4, a.1);
                }
            }
            crate::handle(t.accel.len() as u32)
        }
        CCM_SETUNICODEFORMAT => 1,
        CCM_GETUNICODEFORMAT => 1,
        _ => unsafe { DefWindowProcW(h, m, w, l) },
    }
}
