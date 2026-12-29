//! The trackbar (msctls_trackbar32, TRACKBAR_CLASS): a thumb that slides
//! along a channel over a range, with tick marks below or above it (or
//! both, or none), across or down (TBS_VERT), and a selection range
//! shown in the channel (TBS_ENABLESELRANGE).
//!
//! What it does goes to the parent as WM_HSCROLL (WM_VSCROLL for a
//! vertical one) with TB_LINEUP...TB_ENDTRACK, as a scroll bar's: the
//! arrow keys step by the line size, Page Up/Down and a click beside the
//! thumb by the page size (repeating while held), Home and End go to the
//! ends, and dragging the thumb sends TB_THUMBTRACK, then
//! TB_THUMBPOSITION. The background is the parent's WM_CTLCOLORSTATIC
//! brush, as Windows'.

use alloc::vec::Vec;

use crate::ctl::*;
use crate::win::*;

const TBM_GETPOS: u32 = 0x400;
const TBM_GETRANGEMIN: u32 = 0x401;
const TBM_GETRANGEMAX: u32 = 0x402;
const TBM_GETTIC: u32 = 0x403;
const TBM_SETTIC: u32 = 0x404;
const TBM_SETPOS: u32 = 0x405;
const TBM_SETRANGE: u32 = 0x406;
const TBM_SETRANGEMIN: u32 = 0x407;
const TBM_SETRANGEMAX: u32 = 0x408;
const TBM_CLEARTICS: u32 = 0x409;
const TBM_SETSEL: u32 = 0x40a;
const TBM_SETSELSTART: u32 = 0x40b;
const TBM_SETSELEND: u32 = 0x40c;
const TBM_GETPTICS: u32 = 0x40e;
const TBM_GETTICPOS: u32 = 0x40f;
const TBM_GETNUMTICS: u32 = 0x410;
const TBM_GETSELSTART: u32 = 0x411;
const TBM_GETSELEND: u32 = 0x412;
const TBM_CLEARSEL: u32 = 0x413;
const TBM_SETTICFREQ: u32 = 0x414;
const TBM_SETPAGESIZE: u32 = 0x415;
const TBM_GETPAGESIZE: u32 = 0x416;
const TBM_SETLINESIZE: u32 = 0x417;
const TBM_GETLINESIZE: u32 = 0x418;
const TBM_GETTHUMBRECT: u32 = 0x419;
const TBM_GETCHANNELRECT: u32 = 0x41a;
const TBM_SETTHUMBLENGTH: u32 = 0x41b;
const TBM_GETTHUMBLENGTH: u32 = 0x41c;
const TBM_SETTOOLTIPS: u32 = 0x41d;
const TBM_GETTOOLTIPS: u32 = 0x41e;
const TBM_SETTIPSIDE: u32 = 0x41f;
const TBM_SETBUDDY: u32 = 0x420;
const TBM_GETBUDDY: u32 = 0x421;
const CCM_SETUNICODEFORMAT: u32 = 0x2005;
const CCM_GETUNICODEFORMAT: u32 = 0x2006;

const TBS_AUTOTICKS: u32 = 0x1;
const TBS_VERT: u32 = 0x2;
const TBS_TOP: u32 = 0x4;
const TBS_BOTH: u32 = 0x8;
const TBS_NOTICKS: u32 = 0x10;
const TBS_ENABLESELRANGE: u32 = 0x20;
const TBS_FIXEDLENGTH: u32 = 0x40;
const TBS_NOTHUMB: u32 = 0x80;

const TB_LINEUP: u32 = 0;
const TB_LINEDOWN: u32 = 1;
const TB_PAGEUP: u32 = 2;
const TB_PAGEDOWN: u32 = 3;
const TB_THUMBPOSITION: u32 = 4;
const TB_THUMBTRACK: u32 = 5;
const TB_TOP: u32 = 6;
const TB_BOTTOM: u32 = 7;
const TB_ENDTRACK: u32 = 8;

const NM_RELEASEDCAPTURE: i32 = -16;
const WM_KEYUP: u32 = 0x101;
const WM_CTLCOLORSTATIC: u32 = 0x138;
const TIMER_ID: u32 = 0x5442;

/// Where the pointer pressed: nothing, the thumb (grabbed this far from
/// its centre), or the channel before (-1) or after (1) the thumb.
#[derive(Clone, Copy, PartialEq)]
enum Press {
    None,
    Thumb(i32),
    Page(i32),
}

struct Trackbar {
    min: i32,
    max: i32,
    pos: i32,
    line: i32,
    page: i32,
    freq: i32,
    /// TBM_SETTIC's ticks (between the ends).
    tics: Vec<i32>,
    /// What TBM_GETPTICS hands out.
    ptics: Vec<u32>,
    sel: (i32, i32),
    thumb_len: i32,
    tooltips: u32,
    buddies: (u32, u32),
    press: Press,
    /// A key is stepping (TB_ENDTRACK when it goes up).
    key: bool,
}

fn st(h: u32) -> Option<&'static mut Trackbar> {
    state::<Trackbar>(h)
}

/// The layout, in "along" (the direction the thumb moves) and "across"
/// coordinates.
struct Geo {
    vert: bool,
    /// The thumb's length across and width along.
    thumb_len: i32,
    thumb_w: i32,
    /// Where the thumb starts across.
    thumb_at: i32,
    /// The channel's ends along (the thumb's centre's range).
    lo: i32,
    hi: i32,
    /// The channel across.
    chan: (i32, i32),
    ticks_before: bool,
    ticks_after: bool,
}

fn geo(h: u32, t: &Trackbar) -> Geo {
    let s = style(h);
    let c = client(h);
    let vert = s & TBS_VERT != 0;
    let (along, across) = if vert { (c.h(), c.w()) } else { (c.w(), c.h()) };
    let ticks = s & TBS_NOTICKS == 0;
    let ticks_before = ticks && (s & (TBS_TOP | TBS_BOTH) != 0);
    let ticks_after = ticks && (s & TBS_TOP == 0 || s & TBS_BOTH != 0);
    let room = across - if ticks_before { 6 } else { 0 } - if ticks_after { 6 } else { 0 } - 4;
    let thumb_len = if s & TBS_FIXEDLENGTH != 0 { t.thumb_len } else { (if s & TBS_ENABLESELRANGE != 0 { 23 } else { 21 }).min(room.max(8)) };
    let thumb_w = thumb_len / 2 + 1;
    let thumb_at = (if ticks_before { 8 } else { 4 } + if ticks_before && ticks_after { 0 } else { 4 }).min((across - thumb_len).max(0));
    let inset = thumb_w / 2 + 3;
    let mid = thumb_at + thumb_len / 2;
    let thick = if s & TBS_ENABLESELRANGE != 0 { (thumb_len - 12).max(4) } else { 4 };
    Geo { vert, thumb_len, thumb_w, thumb_at, lo: inset, hi: (along - inset).max(inset), chan: (mid - thick / 2, mid - thick / 2 + thick), ticks_before, ticks_after }
}

impl Geo {
    /// A rectangle from along and across extents.
    fn rect(&self, a0: i32, a1: i32, c0: i32, c1: i32) -> Rect {
        if self.vert { Rect::new(c0, a0, c1, a1) } else { Rect::new(a0, c0, a1, c1) }
    }

    fn point(&self, a: i32, c: i32) -> (i32, i32) {
        if self.vert { (c, a) } else { (a, c) }
    }
}

/// A position's place along the channel.
fn px(g: &Geo, t: &Trackbar, v: i32) -> i32 {
    let range = (t.max - t.min) as i64;
    if range <= 0 {
        return g.lo;
    }
    g.lo + ((v - t.min).clamp(0, t.max - t.min) as i64 * (g.hi - g.lo) as i64 / range) as i32
}

/// The position nearest a place along the channel.
fn value_at(g: &Geo, t: &Trackbar, a: i32) -> i32 {
    let span = (g.hi - g.lo) as i64;
    if span <= 0 {
        return t.min;
    }
    let range = (t.max - t.min) as i64;
    let v = ((a - g.lo).clamp(0, g.hi - g.lo) as i64 * range + span / 2) / span;
    t.min + v as i32
}

fn thumb_rect(g: &Geo, t: &Trackbar) -> Rect {
    let a = px(g, t, t.pos);
    g.rect(a - g.thumb_w / 2, a - g.thumb_w / 2 + g.thumb_w, g.thumb_at, g.thumb_at + g.thumb_len)
}

fn channel_rect(g: &Geo) -> Rect {
    g.rect(g.lo - 2, g.hi + 2, g.chan.0, g.chan.1)
}

/// The ticks between the ends: every `freq` (TBS_AUTOTICKS) or those set.
fn tics(h: u32, t: &Trackbar) -> Vec<i32> {
    if style(h) & TBS_AUTOTICKS != 0 && t.freq > 0 {
        let mut v = Vec::new();
        let mut x = t.min + t.freq;
        while x < t.max && v.len() < 4096 {
            v.push(x);
            x += t.freq;
        }
        v
    } else {
        t.tics.iter().copied().filter(|&x| x > t.min && x < t.max).collect()
    }
}

fn set_pos(h: u32, v: i32) {
    let Some(t) = st(h) else { return };
    let v = v.clamp(t.min, t.max.max(t.min));
    if v != t.pos {
        t.pos = v;
        invalidate(h);
    }
}

fn notify_scroll(h: u32, code: u32) {
    let Some(t) = st(h) else { return };
    let parent = unsafe { GetParent(h) };
    if parent == 0 {
        return;
    }
    let m = if style(h) & TBS_VERT != 0 { WM_VSCROLL } else { WM_HSCROLL };
    let hi = if matches!(code, TB_THUMBTRACK | TB_THUMBPOSITION) { (t.pos as u32) << 16 } else { 0 };
    unsafe { SendMessageW(parent, m, (code | hi) as usize, h as usize) };
}

/// A step the parent hears of.
fn step(h: u32, code: u32) {
    let Some(t) = st(h) else { return };
    let v = match code {
        TB_LINEUP => t.pos - t.line,
        TB_LINEDOWN => t.pos + t.line,
        TB_PAGEUP => t.pos - t.page,
        TB_PAGEDOWN => t.pos + t.page,
        TB_TOP => t.min,
        TB_BOTTOM => t.max,
        _ => t.pos,
    };
    let old = t.pos;
    set_pos(h, v);
    if st(h).is_some_and(|t| t.pos != old) {
        notify_scroll(h, code);
    }
}

/// Page toward the pointer (a press on the channel), unless the thumb
/// has reached it.
fn page_toward(h: u32, dir: i32) {
    let Some(t) = st(h) else { return };
    let g = geo(h, t);
    let mut p = [0i32; 2];
    unsafe {
        GetCursorPos(&mut p);
        ScreenToClient(h, &mut p);
    }
    let a = if g.vert { p[1] } else { p[0] };
    let th = px(&g, t, t.pos);
    if (dir < 0 && a < th - g.thumb_w / 2) || (dir > 0 && a >= th + g.thumb_w / 2) {
        step(h, if dir < 0 { TB_PAGEUP } else { TB_PAGEDOWN });
    }
}

fn place_buddies(h: u32) {
    let Some(t) = st(h) else { return };
    let vert = style(h) & TBS_VERT != 0;
    let parent = unsafe { GetParent(h) };
    let mut me = Rect::default();
    unsafe {
        GetWindowRect(h, &mut me);
        MapWindowPoints(0, parent, &mut me, 2);
    }
    for (b, before) in [(t.buddies.0, true), (t.buddies.1, false)] {
        if b == 0 {
            continue;
        }
        let mut br = Rect::default();
        unsafe { GetWindowRect(b, &mut br) };
        let (w, hh) = (br.w(), br.h());
        let (x, y) = if vert {
            (me.l + (me.w() - w) / 2, if before { me.t - hh } else { me.b })
        } else {
            (if before { me.l - w } else { me.r }, me.t + (me.h() - hh) / 2)
        };
        unsafe { SetWindowPos(b, 0, x, y, 0, 0, 0x15) }; // SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE
    }
}

// ---- Painting ----

fn line(hdc: u32, color: i32, from: (i32, i32), to: (i32, i32)) {
    let pen = unsafe { CreatePen(0, 1, sys(color)) };
    let old = unsafe { SelectObject(hdc, pen) };
    unsafe {
        MoveToEx(hdc, from.0, from.1, core::ptr::null_mut());
        LineTo(hdc, to.0, to.1);
        SelectObject(hdc, old);
        DeleteObject(pen);
    }
}

/// The thumb: a raised box, pointed toward the ticks when they are on
/// one side only.
fn draw_thumb(hdc: u32, g: &Geo, r: &Rect, pressed: bool, enabled: bool) {
    let point = g.ticks_before != g.ticks_after;
    if !point {
        let mut rr = *r;
        fill(hdc, r, COLOR_BTNFACE);
        unsafe { DrawEdge(hdc, &mut rr, if pressed { EDGE_SUNKEN } else { EDGE_RAISED }, BF_RECT | BF_SOFT) };
        return;
    }
    // In along/across terms: the box runs [a0, a1) along, [c0, c1)
    // across, the point at the far end across (or the near end for
    // ticks before, mirrored).
    let (a0, a1, c0, c1) = if g.vert { (r.t, r.b, r.l, r.r) } else { (r.l, r.r, r.t, r.b) };
    let tip = (a1 - a0) / 2;
    let flip = g.ticks_before;
    let cc = |c: i32| if flip { c0 + c1 - 1 - c } else { c };
    let pt = |a: i32, c: i32| g.point(a, cc(c));
    let face = if pressed && enabled { COLOR_BTNHIGHLIGHT } else { COLOR_BTNFACE };
    // The body, then the point's rows narrowing to the tip.
    let body_end = c1 - tip;
    let body = if flip { g.rect(a0, a1, c0 + tip, c1) } else { g.rect(a0, a1, c0, body_end) };
    fill(hdc, &body, face);
    for i in 0..tip {
        let c = body_end + i;
        line(hdc, face, pt(a0 + i, c), pt(a1 - i, c));
    }
    let (light, dark, darker) = (COLOR_BTNHIGHLIGHT, COLOR_BTNSHADOW, COLOR_3DDKSHADOW);
    // The edges: light on the start sides, dark on the far ones.
    line(hdc, light, pt(a0, c0), pt(a1 - 1, c0));
    line(hdc, light, pt(a0, c0), pt(a0, body_end));
    line(hdc, light, pt(a0, body_end), pt(a0 + tip, c1 - 1));
    line(hdc, darker, pt(a1 - 1, c0), pt(a1 - 1, body_end));
    line(hdc, darker, pt(a1 - 1, body_end), pt(a1 - 1 - tip, c1 - 1));
    line(hdc, dark, pt(a1 - 2, c0 + 1), pt(a1 - 2, body_end));
    line(hdc, dark, pt(a1 - 2, body_end), pt(a1 - 2 - tip + 1, c1 - 2));
}

fn on_paint(h: u32) {
    let Some(t) = st(h) else { return };
    let s = style(h);
    let c = client(h);
    let g = geo(h, t);
    let parent = unsafe { GetParent(h) };
    let enabled = unsafe { IsWindowEnabled(h) } != 0;
    let focused = unsafe { GetFocus() } == h;
    let ticks = tics(h, t);
    paint(h, 0, |hdc| {
        let br = if parent != 0 { unsafe { SendMessageW(parent, WM_CTLCOLORSTATIC, hdc as usize, h as usize) } } else { 0 };
        if br != 0 {
            unsafe { FillRect(hdc, &c, br as u32) };
        } else {
            fill(hdc, &c, COLOR_BTNFACE);
        }
        // The channel, and the selection in it.
        let mut ch = channel_rect(&g);
        let sel = s & TBS_ENABLESELRANGE != 0;
        unsafe { DrawEdge(hdc, &mut ch, EDGE_SUNKEN, BF_RECT | BF_ADJUST) };
        fill(hdc, &ch, if sel { COLOR_WINDOW } else { COLOR_BTNFACE });
        if sel && t.sel.1 > t.sel.0 {
            let (a, b) = (px(&g, t, t.sel.0), px(&g, t, t.sel.1));
            let r = if g.vert { Rect::new(ch.l, a, ch.r, b) } else { Rect::new(a, ch.t, b, ch.b) };
            fill(hdc, &r, COLOR_HIGHLIGHT);
        }
        // Ticks: the ends always, longer; the rest between.
        let mut marks: Vec<(i32, bool)> = alloc::vec![(px(&g, t, t.min), true), (px(&g, t, t.max), true)];
        marks.extend(ticks.iter().map(|&v| (px(&g, t, v), false)));
        let fg = if enabled { COLOR_BTNTEXT } else { COLOR_GRAYTEXT };
        for (a, end) in marks {
            let n = if end { 4 } else { 3 };
            if g.ticks_after {
                let c0 = g.thumb_at + g.thumb_len + 2;
                line(hdc, fg, g.point(a, c0), g.point(a, c0 + n));
            }
            if g.ticks_before {
                let c0 = g.thumb_at - 2;
                line(hdc, fg, g.point(a, c0), g.point(a, c0 - n));
            }
        }
        // The selection's ends as marks by the ticks.
        if sel && t.sel.1 > t.sel.0 && g.ticks_after {
            for v in [t.sel.0, t.sel.1] {
                let a = px(&g, t, v);
                let c0 = g.thumb_at + g.thumb_len + 2;
                line(hdc, fg, g.point(a - 2, c0 + 5), g.point(a + 3, c0 + 5));
            }
        }
        if s & TBS_NOTHUMB == 0 {
            let r = thumb_rect(&g, t);
            draw_thumb(hdc, &g, &r, matches!(t.press, Press::Thumb(_)), enabled);
        }
        if focused {
            unsafe { DrawFocusRect(hdc, &c) };
        }
    });
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2CctlTrackbarProc(h: u32, m: u32, w: usize, l: usize) -> usize {
    match m {
        WM_NCCREATE => {
            set_state(
                h,
                Trackbar {
                    min: 0,
                    max: 100,
                    pos: 0,
                    line: 1,
                    page: 20,
                    freq: 1,
                    tics: Vec::new(),
                    ptics: Vec::new(),
                    sel: (0, 0),
                    thumb_len: 20,
                    tooltips: 0,
                    buddies: (0, 0),
                    press: Press::None,
                    key: false,
                },
            );
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        WM_NCDESTROY => {
            drop_state::<Trackbar>(h);
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        _ => {}
    }
    let Some(t) = st(h) else { return unsafe { DefWindowProcW(h, m, w, l) } };
    let redraw = |h: u32, w: u32| {
        if w != 0 {
            invalidate(h);
        }
    };
    match m {
        WM_PAINT | WM_PRINTCLIENT => {
            paint_message(m, w);
            on_paint(h);
            0
        }
        WM_ERASEBKGND => 1,
        WM_SIZE => {
            place_buddies(h);
            invalidate(h);
            0
        }
        WM_SETFOCUS | WM_KILLFOCUS | WM_ENABLE => {
            invalidate(h);
            0
        }
        WM_GETDLGCODE => 0x1, // DLGC_WANTARROWS
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            unsafe { SetFocus(h) };
            let Some(t) = st(h) else { return 0 };
            let g = geo(h, t);
            let (x, y) = (lo(l), hi(l));
            let a = if g.vert { y } else { x };
            let th = thumb_rect(&g, t);
            let centre = px(&g, t, t.pos);
            t.press = if style(h) & TBS_NOTHUMB == 0 && th.contains(x, y) {
                Press::Thumb(a - centre)
            } else {
                Press::Page(if a < centre { -1 } else { 1 })
            };
            unsafe { SetCapture(h) };
            if let Press::Page(d) = t.press {
                page_toward(h, d);
                unsafe { SetTimer(h, crate::handle(TIMER_ID), 400, 0) };
            }
            invalidate(h);
            0
        }
        WM_TIMER if w == crate::handle(TIMER_ID) => {
            match t.press {
                Press::Page(d) => {
                    unsafe { SetTimer(h, crate::handle(TIMER_ID), 100, 0) };
                    page_toward(h, d);
                }
                _ => unsafe {
                    KillTimer(h, crate::handle(TIMER_ID));
                },
            }
            0
        }
        WM_MOUSEMOVE => {
            if let Press::Thumb(off) = t.press {
                let g = geo(h, t);
                let a = if g.vert { hi(l) } else { lo(l) } - off;
                let v = value_at(&g, t, a);
                if v != t.pos {
                    set_pos(h, v);
                    notify_scroll(h, TB_THUMBTRACK);
                }
            }
            0
        }
        WM_LBUTTONUP | WM_CAPTURECHANGED => {
            let press = core::mem::replace(&mut t.press, Press::None);
            if press == Press::None {
                return 0;
            }
            unsafe { KillTimer(h, crate::handle(TIMER_ID)) };
            if m == WM_LBUTTONUP {
                unsafe { ReleaseCapture() };
            }
            if matches!(press, Press::Thumb(_)) {
                notify_scroll(h, TB_THUMBPOSITION);
            }
            notify_scroll(h, TB_ENDTRACK);
            notify(h, NM_RELEASEDCAPTURE);
            invalidate(h);
            0
        }
        WM_KEYDOWN => {
            let code = match w {
                0x25 | 0x26 => TB_LINEUP,   // Left, Up
                0x27 | 0x28 => TB_LINEDOWN, // Right, Down
                0x21 => TB_PAGEUP,
                0x22 => TB_PAGEDOWN,
                0x24 => TB_TOP,
                0x23 => TB_BOTTOM,
                _ => return unsafe { DefWindowProcW(h, m, w, l) },
            };
            t.key = true;
            step(h, code);
            0
        }
        WM_KEYUP if t.key => {
            t.key = false;
            notify_scroll(h, TB_ENDTRACK);
            0
        }
        TBM_GETPOS => crate::handle(t.pos as u32),
        TBM_GETRANGEMIN => crate::handle(t.min as u32),
        TBM_GETRANGEMAX => crate::handle(t.max as u32),
        TBM_SETPOS => {
            set_pos(h, l as i32);
            0
        }
        TBM_SETRANGE => {
            t.min = l as u16 as i16 as i32;
            t.max = (l >> 16) as u16 as i16 as i32;
            let p = t.pos;
            set_pos(h, p);
            redraw(h, w as u32);
            0
        }
        TBM_SETRANGEMIN => {
            t.min = l as i32;
            let p = t.pos;
            set_pos(h, p);
            redraw(h, w as u32);
            0
        }
        TBM_SETRANGEMAX => {
            t.max = l as i32;
            let p = t.pos;
            set_pos(h, p);
            redraw(h, w as u32);
            0
        }
        TBM_GETTIC => tics(h, t).get(w as usize).map_or(crate::handle(u32::MAX), |&v| crate::handle(v as u32)),
        TBM_SETTIC => {
            let v = l as i32;
            if v < t.min || v > t.max {
                return 0;
            }
            if !t.tics.contains(&v) {
                t.tics.push(v);
                t.tics.sort();
            }
            invalidate(h);
            1
        }
        TBM_CLEARTICS => {
            t.tics.clear();
            redraw(h, w as u32);
            0
        }
        TBM_GETPTICS => {
            let v: Vec<u32> = tics(h, t).iter().map(|&x| x as u32).collect();
            let Some(t) = st(h) else { return 0 };
            t.ptics = v;
            if t.ptics.is_empty() { 0 } else { t.ptics.as_ptr() as usize }
        }
        TBM_GETTICPOS => {
            let Some(&v) = tics(h, t).get(w as usize) else { return crate::handle(u32::MAX) };
            let g = geo(h, t);
            crate::handle(px(&g, t, v) as u32)
        }
        TBM_GETNUMTICS => {
            if style(h) & TBS_NOTICKS != 0 {
                return 0;
            }
            crate::handle(tics(h, t).len() as u32 + 2)
        }
        TBM_SETSEL => {
            t.sel = (l as u16 as i16 as i32, (l >> 16) as u16 as i16 as i32);
            redraw(h, w as u32);
            0
        }
        TBM_SETSELSTART => {
            t.sel.0 = l as i32;
            redraw(h, w as u32);
            0
        }
        TBM_SETSELEND => {
            t.sel.1 = l as i32;
            redraw(h, w as u32);
            0
        }
        TBM_GETSELSTART => crate::handle(t.sel.0 as u32),
        TBM_GETSELEND => crate::handle(t.sel.1 as u32),
        TBM_CLEARSEL => {
            t.sel = (0, 0);
            redraw(h, w as u32);
            0
        }
        TBM_SETTICFREQ => {
            t.freq = (w as i32).max(1);
            invalidate(h);
            0
        }
        TBM_SETPAGESIZE => {
            // -1: the default (a fifth of the range).
            let v = if l as i32 == -1 { 20 } else { l as i32 };
            crate::handle(core::mem::replace(&mut t.page, v) as u32)
        }
        TBM_GETPAGESIZE => crate::handle(t.page as u32),
        TBM_SETLINESIZE => crate::handle(core::mem::replace(&mut t.line, l as i32) as u32),
        TBM_GETLINESIZE => crate::handle(t.line as u32),
        TBM_GETTHUMBRECT => {
            let g = geo(h, t);
            thumb_rect(&g, t).write(l);
            0
        }
        TBM_GETCHANNELRECT => {
            // As Windows: across the control even when it is vertical.
            let g = geo(h, t);
            let r = channel_rect(&g);
            let r = if g.vert { Rect::new(r.t, r.l, r.b, r.r) } else { r };
            r.write(l);
            0
        }
        TBM_SETTHUMBLENGTH => {
            t.thumb_len = (w as i32).max(4);
            invalidate(h);
            0
        }
        TBM_GETTHUMBLENGTH => crate::handle(geo(h, t).thumb_len as u32),
        TBM_SETTOOLTIPS => {
            t.tooltips = w as u32;
            0
        }
        TBM_GETTOOLTIPS => crate::handle(t.tooltips),
        TBM_SETTIPSIDE => 0,
        TBM_SETBUDDY => {
            let old = if w != 0 { core::mem::replace(&mut t.buddies.0, l as u32) } else { core::mem::replace(&mut t.buddies.1, l as u32) };
            place_buddies(h);
            crate::handle(old)
        }
        TBM_GETBUDDY => {
            if w != 0 {
                crate::handle(t.buddies.0)
            } else {
                crate::handle(t.buddies.1)
            }
        }
        CCM_SETUNICODEFORMAT | CCM_GETUNICODEFORMAT => 1,
        _ => unsafe { DefWindowProcW(h, m, w, l) },
    }
}
