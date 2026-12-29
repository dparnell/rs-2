//! The date and time picker (SysDateTimePick32, DATETIMEPICK_CLASS): a
//! box showing a date or a time in a format (the locale's short or long
//! date or its time, DTS_*FORMAT, or DTM_SETFORMAT's), each part of it a
//! field: a click or Left/Right chooses one, Up/Down or typed digits
//! change it. A button drops down a month calendar to choose the date
//! from (DTN_DROPDOWN, then DTN_CLOSEUP); DTS_UPDOWN has an up-down
//! control instead; DTS_SHOWNONE puts a check box before it (unchecked:
//! no date, GDT_NONE). Every change is DTN_DATETIMECHANGE to the parent.

use alloc::vec::Vec;

use crate::ctl::*;
use crate::date::*;
use crate::win::*;

const DTM_GETSYSTEMTIME: u32 = 0x1001;
const DTM_SETSYSTEMTIME: u32 = 0x1002;
const DTM_GETRANGE: u32 = 0x1003;
const DTM_SETRANGE: u32 = 0x1004;
const DTM_SETFORMATA: u32 = 0x1005;
const DTM_SETMCCOLOR: u32 = 0x1006;
const DTM_GETMCCOLOR: u32 = 0x1007;
const DTM_GETMONTHCAL: u32 = 0x1008;
const DTM_SETMCFONT: u32 = 0x1009;
const DTM_GETMCFONT: u32 = 0x100a;
const DTM_SETFORMATW: u32 = 0x1032;
const CCM_SETUNICODEFORMAT: u32 = 0x2005;
const CCM_GETUNICODEFORMAT: u32 = 0x2006;

const DTS_UPDOWN: u32 = 0x1;
const DTS_SHOWNONE: u32 = 0x2;
const DTS_LONGDATEFORMAT: u32 = 0x4;
const DTS_TIMEFORMAT: u32 = 0x9;
const DTS_SHORTDATECENTURYFORMAT: u32 = 0xc;
const DTS_RIGHTALIGN: u32 = 0x20;

const DTN_DATETIMECHANGE: i32 = -759;
const DTN_DROPDOWN: i32 = -754;
const DTN_CLOSEUP: i32 = -753;

const MCN_SELECT: i32 = -746;
const NM_RELEASEDCAPTURE: i32 = -16;
const UDN_DELTAPOS: i32 = -722;

const MCM_SETCURSEL: u32 = 0x1002;
const MCM_GETCURSEL: u32 = 0x1001;
const MCM_GETMINREQRECT: u32 = 0x1009;
const MCM_SETCOLOR: u32 = 0x100a;
const MCM_SETRANGE: u32 = 0x1012;

const GDT_VALID: u32 = 0;
const GDT_NONE: u32 = 1;
const GDTR_MIN: u32 = 1;
const GDTR_MAX: u32 = 2;

const WM_SYSKEYDOWN: u32 = 0x104;
const WS_EX_CLIENTEDGE: u32 = 0x200;
const GWL_EXSTYLE: i32 = -20;

/// A field on screen: its piece of the format and where it is.
#[derive(Clone)]
struct Field {
    /// The format letter, or 0 for text.
    c: u8,
    n: usize,
    rect: Rect,
}

struct Dtp {
    t: Dt,
    /// DTS_SHOWNONE's check box.
    checked: bool,
    min: Option<Dt>,
    max: Option<Dt>,
    /// DTM_SETFORMAT's format.
    format: Option<Vec<u16>>,
    fields: Vec<Field>,
    /// The field chosen (an index into `fields`, of an editable one).
    sel: usize,
    /// Digits typed into the field chosen so far.
    typed: Vec<u16>,
    font: u32,
    cal: u32,
    mc_colours: [u32; 6],
    mc_font: u32,
    updown: u32,
}

fn st(h: u32) -> Option<&'static mut Dtp> {
    state::<Dtp>(h)
}

fn editable(c: u8) -> bool {
    c != 0
}

fn format_now(h: u32, t: &Dtp) -> Vec<u16> {
    if let Some(f) = &t.format {
        return f.clone();
    }
    let s = style(h);
    if s & DTS_TIMEFORMAT == DTS_TIMEFORMAT {
        format_of(0x1003)
    } else if s & DTS_SHORTDATECENTURYFORMAT == DTS_SHORTDATECENTURYFORMAT {
        // The short date with the whole year.
        let f = format_of(0x1f);
        let mut v = Vec::new();
        for p in parse(&f) {
            match p {
                Piece::Field(b'y', _) => v.extend("yyyy".bytes().map(u16::from)),
                Piece::Field(c, n) => v.extend(core::iter::repeat_n(c as u16, n)),
                Piece::Text(t) => {
                    v.push(b'\'' as u16);
                    v.extend(t);
                    v.push(b'\'' as u16);
                }
            }
        }
        v
    } else if s & DTS_LONGDATEFORMAT != 0 {
        format_of(0x20)
    } else {
        format_of(0x1f)
    }
}

/// The check box (DTS_SHOWNONE), the button and the text's rectangle.
fn parts(h: u32) -> (Option<Rect>, Option<Rect>, Rect) {
    let c = client(h);
    let s = style(h);
    let edge = if unsafe { GetWindowLongW(h, GWL_EXSTYLE) } & WS_EX_CLIENTEDGE == 0 { 2 } else { 0 };
    let inner = Rect::new(c.l + edge, c.t + edge, c.r - edge, c.b - edge);
    let check = (s & DTS_SHOWNONE != 0).then(|| Rect::new(inner.l + 2, inner.t + (inner.h() - 13) / 2, inner.l + 15, inner.t + (inner.h() - 13) / 2 + 13));
    let bw = unsafe { GetSystemMetrics(2) }; // SM_CXVSCROLL
    let button = (s & DTS_UPDOWN == 0).then(|| Rect::new(inner.r - bw, inner.t, inner.r, inner.b));
    let tl = check.map_or(inner.l + 2, |r| r.r + 3);
    let tr = if s & DTS_UPDOWN != 0 { inner.r - bw - 1 } else { inner.r - bw - 1 };
    (check, button, Rect::new(tl, inner.t, tr.max(tl), inner.b))
}

/// Lay the fields out along the text's rectangle.
fn layout(h: u32) {
    let Some(t) = st(h) else { return };
    let f = format_now(h, t);
    let (_, _, tr) = parts(h);
    let d = FontDc::new(h, t.font);
    let mut x = tr.l;
    let mut v = Vec::new();
    for p in parse(&f) {
        let (c, n, s) = match p {
            Piece::Text(s) => (0u8, 0usize, s),
            Piece::Field(c, n) => (c, n, field_text(&t.t, c, n)),
        };
        let w = text_size(d.hdc, &s).0;
        v.push(Field { c, n, rect: Rect::new(x, tr.t, x + w, tr.b) });
        x += w;
    }
    if style(h) & DTS_RIGHTALIGN != 0 {
        let shift = (tr.r - x).max(0);
        for fl in v.iter_mut() {
            fl.rect.l += shift;
            fl.rect.r += shift;
        }
    }
    t.fields = v;
    if t.sel >= t.fields.len() || !editable(t.fields[t.sel].c) {
        t.sel = t.fields.iter().position(|f| editable(f.c)).unwrap_or(0);
    }
}

fn notify_change(h: u32) {
    let Some(t) = st(h) else { return };
    let none = style(h) & DTS_SHOWNONE != 0 && !t.checked;
    let mut e = Vec::new();
    e.extend_from_slice(&(if none { GDT_NONE } else { GDT_VALID }).to_le_bytes());
    // No date: an empty SYSTEMTIME (VCL's TDateTimePicker looks for it).
    e.extend_from_slice(&if none { [0u8; 16] } else { t.t.bytes() });
    notify_with(h, DTN_DATETIMECHANGE, &e);
}

fn clamp_range(t: &Dtp, d: Dt) -> Dt {
    let mut d = d;
    if let Some(m) = t.min {
        if d < m {
            d = m;
        }
    }
    if let Some(m) = t.max {
        if d > m {
            d = m;
        }
    }
    d
}

/// Set the date and time (from the user): kept in range, shown,
/// DTN_DATETIMECHANGE.
fn set_value(h: u32, d: Dt) {
    let Some(t) = st(h) else { return };
    let d = clamp_range(t, d);
    if !d.valid() {
        return;
    }
    let changed = d != t.t || (style(h) & DTS_SHOWNONE != 0 && !t.checked);
    t.t = d;
    if style(h) & DTS_SHOWNONE != 0 {
        t.checked = true;
    }
    layout(h);
    invalidate(h);
    if changed {
        notify_change(h);
    }
}

/// Step the chosen field by `n` (wrapping within it, as Windows).
fn step(h: u32, n: i32) {
    let Some(t) = st(h) else { return };
    let Some(f) = t.fields.get(t.sel).cloned() else { return };
    let cur = t.t;
    let wrap = |v: i32, lo: i32, hi: i32| lo + (v - lo).rem_euclid(hi - lo + 1);
    let d = match f.c {
        b'd' if f.n >= 3 => cur.add_days(n as i64),
        b'd' => Dt { d: wrap(cur.d + n, 1, days_in(cur.y, cur.mo)), ..cur },
        b'M' => {
            let mo = wrap(cur.mo + n, 1, 12);
            Dt { mo, d: cur.d.min(days_in(cur.y, mo)), ..cur }
        }
        b'y' => {
            let y = (cur.y + n).clamp(1601, 9999);
            Dt { y, d: cur.d.min(days_in(y, cur.mo)), ..cur }
        }
        b'h' | b'H' => Dt { h: wrap(cur.h + n, 0, 23), ..cur },
        b'm' => Dt { mi: wrap(cur.mi + n, 0, 59), ..cur },
        b's' => Dt { s: wrap(cur.s + n, 0, 59), ..cur },
        b't' => Dt { h: (cur.h + 12) % 24, ..cur },
        _ => return,
    };
    t.typed.clear();
    set_value(h, d);
}

/// A digit typed into the chosen field: the digits so far make its
/// value (the field moves on when it is full).
fn type_digit(h: u32, ch: u16) {
    let Some(t) = st(h) else { return };
    let Some(f) = t.fields.get(t.sel).cloned() else { return };
    if !matches!(f.c, b'd' | b'M' | b'y' | b'h' | b'H' | b'm' | b's') || (f.c == b'd' && f.n >= 3) {
        return;
    }
    t.typed.push(ch);
    let max_digits = if f.c == b'y' { if f.n >= 3 { 4 } else { 2 } } else { 2 };
    let v: i32 = t.typed.iter().fold(0, |a, &c| a * 10 + (c - b'0' as u16) as i32);
    let cur = t.t;
    let d = match f.c {
        b'd' => Dt { d: v.clamp(1, days_in(cur.y, cur.mo)), ..cur },
        b'M' => {
            let mo = v.clamp(1, 12);
            Dt { mo, d: cur.d.min(days_in(cur.y, mo)), ..cur }
        }
        b'y' => {
            let y = if max_digits == 2 { 2000 + v.min(99) - if v >= 50 { 100 } else { 0 } } else { v.max(1601) };
            Dt { y, d: cur.d.min(days_in(y, cur.mo)), ..cur }
        }
        b'h' => {
            let v = v.clamp(1, 12) % 12;
            Dt { h: v + if cur.h >= 12 { 12 } else { 0 }, ..cur }
        }
        b'H' => Dt { h: v.min(23), ..cur },
        b'm' => Dt { mi: v.min(59), ..cur },
        _ => Dt { s: v.min(59), ..cur },
    };
    let full = t.typed.len() >= max_digits;
    let keep = t.typed.clone();
    set_value(h, d);
    let Some(t) = st(h) else { return };
    t.typed = keep;
    if full {
        t.typed.clear();
        next_field(h, 1);
    }
}

fn next_field(h: u32, dir: i32) {
    let Some(t) = st(h) else { return };
    let n = t.fields.len() as i32;
    let mut i = t.sel as i32;
    for _ in 0..n {
        i += dir;
        if i < 0 || i >= n {
            return;
        }
        if editable(t.fields[i as usize].c) {
            t.sel = i as usize;
            t.typed.clear();
            invalidate(h);
            return;
        }
    }
}

// ---- The drop-down calendar ----

fn drop_down(h: u32) {
    let Some(t) = st(h) else { return };
    if t.cal != 0 {
        return;
    }
    let class = wz("SysMonthCal32");
    let cal = unsafe { CreateWindowExW(0, class.as_ptr(), core::ptr::null(), 0x8080_0000, 0, 0, 0, 0, h, 0, 0, 0) }; // WS_POPUP | WS_BORDER
    if cal == 0 {
        return;
    }
    let Some(t) = st(h) else { return };
    t.cal = cal;
    let sel = t.t.bytes();
    unsafe { SendMessageW(cal, MCM_SETCURSEL, 0, sel.as_ptr() as usize) };
    // The range, the colours and the font.
    let mut r = [0u8; 32];
    let mut fl = 0;
    if let Some(m) = t.min {
        r[..16].copy_from_slice(&m.bytes());
        fl |= GDTR_MIN;
    }
    if let Some(m) = t.max {
        r[16..].copy_from_slice(&m.bytes());
        fl |= GDTR_MAX;
    }
    unsafe { SendMessageW(cal, MCM_SETRANGE, fl as usize, r.as_ptr() as usize) };
    for (i, &c) in t.mc_colours.iter().enumerate() {
        if c != u32::MAX {
            unsafe { SendMessageW(cal, MCM_SETCOLOR, (i as u32) as usize, c as usize) };
        }
    }
    let f = if t.mc_font != 0 { t.mc_font } else { t.font };
    if f != 0 {
        unsafe { SendMessageW(cal, WM_SETFONT, f as usize, 0) };
    }
    notify(h, DTN_DROPDOWN);
    // Below the picker (above it if the screen ends), as big as it needs.
    let mut need = Rect::default();
    unsafe { SendMessageW(cal, MCM_GETMINREQRECT, 0, &mut need as *mut Rect as usize) };
    let (w, hh) = (need.w() + 2, need.h() + 2);
    let mut me = Rect::default();
    unsafe { GetWindowRect(h, &mut me) };
    let (sw, sh) = unsafe { (GetSystemMetrics(0), GetSystemMetrics(1)) };
    let x = if style(h) & DTS_RIGHTALIGN != 0 { me.r - w } else { me.l }.clamp(0, (sw - w).max(0));
    let y = if me.b + hh > sh { me.t - hh } else { me.b };
    unsafe {
        SetWindowPos(cal, 0xffff_ffff, x, y, w, hh, 0x50); // HWND_TOPMOST, SWP_NOACTIVATE | SWP_SHOWWINDOW
        SetCapture(cal);
    }
    invalidate(h);
}

/// Close the calendar; `take`: its day becomes the date.
fn close_up(h: u32, take: bool) {
    let Some(t) = st(h) else { return };
    let cal = core::mem::replace(&mut t.cal, 0);
    if cal == 0 {
        return;
    }
    let mut d = [0u8; 16];
    if take {
        unsafe { SendMessageW(cal, MCM_GETCURSEL, 0, d.as_mut_ptr() as usize) };
    }
    if unsafe { GetCapture() } == cal {
        unsafe { ReleaseCapture() };
    }
    unsafe { DestroyWindow(cal) };
    notify(h, DTN_CLOSEUP);
    if take {
        let day = Dt::from_bytes(&d);
        if let Some(t) = st(h) {
            let v = Dt { y: day.y, mo: day.mo, d: day.d, ..t.t };
            set_value(h, v);
        }
    }
    invalidate(h);
}

fn on_paint(h: u32) {
    let Some(t) = st(h) else { return };
    let c = client(h);
    let enabled = unsafe { IsWindowEnabled(h) } != 0;
    let focused = unsafe { GetFocus() } == h;
    let (check, button, _) = parts(h);
    let none = style(h) & DTS_SHOWNONE != 0 && !t.checked;
    let dropped = t.cal != 0;
    paint(h, t.font, |hdc| {
        fill(hdc, &c, if enabled { COLOR_WINDOW } else { COLOR_BTNFACE });
        if unsafe { GetWindowLongW(h, GWL_EXSTYLE) } & WS_EX_CLIENTEDGE == 0 {
            let mut e = c;
            unsafe { DrawEdge(hdc, &mut e, EDGE_SUNKEN, BF_RECT) };
        }
        if let Some(r) = check {
            let mut rr = r;
            unsafe { DrawFrameControl(hdc, &mut rr, 4, if t.checked { 0x400 } else { 0 }) }; // DFC_BUTTON, DFCS_CHECKED
        }
        for (i, f) in t.fields.iter().enumerate() {
            let s = if f.c == 0 {
                // The text pieces again, in order.
                let fmt = format_now(h, t);
                let mut k = 0;
                let mut found = Vec::new();
                for p in parse(&fmt) {
                    if k == i {
                        if let Piece::Text(s) = p {
                            found = s;
                        }
                        break;
                    }
                    k += 1;
                }
                found
            } else {
                field_text(&t.t, f.c, f.n)
            };
            let chosen = focused && !none && i == t.sel && f.c != 0 && !dropped;
            if chosen {
                fill(hdc, &f.rect, COLOR_HIGHLIGHT);
            }
            let fg = if !enabled || none {
                sys(COLOR_GRAYTEXT)
            } else if chosen {
                sys(COLOR_HIGHLIGHTTEXT)
            } else {
                sys(COLOR_WINDOWTEXT)
            };
            draw_text(hdc, &s, &f.rect, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX, fg);
        }
        if let Some(r) = button {
            let mut rr = r;
            unsafe { DrawFrameControl(hdc, &mut rr, 3, 0x5 | if dropped { 0x200 } else { 0 } | if enabled { 0 } else { 0x100 }) }; // DFC_SCROLL, DFCS_SCROLLCOMBOBOX
        }
    });
}

fn make_updown(h: u32) {
    let Some(t) = st(h) else { return };
    if style(h) & DTS_UPDOWN == 0 || t.updown != 0 {
        return;
    }
    let c = client(h);
    let bw = unsafe { GetSystemMetrics(2) };
    let class = wz("msctls_updown32");
    t.updown = unsafe { CreateWindowExW(0, class.as_ptr(), core::ptr::null(), 0x5000_0000, c.r - bw, 0, bw, c.b, h, 1, 0, 0) }; // WS_CHILD | WS_VISIBLE
    // Up counts up (an up-down's own range runs from 100 down to 0).
    unsafe { SendMessageW(t.updown, 0x46f, 0, 100) }; // UDM_SETRANGE32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2CctlDateTimeProc(h: u32, m: u32, w: usize, l: usize) -> usize {
    match m {
        WM_NCCREATE => {
            set_state(
                h,
                Dtp {
                    t: today(),
                    checked: true,
                    min: None,
                    max: None,
                    format: None,
                    fields: Vec::new(),
                    sel: 0,
                    typed: Vec::new(),
                    font: 0,
                    cal: 0,
                    mc_colours: [u32::MAX; 6],
                    mc_font: 0,
                    updown: 0,
                },
            );
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        WM_NCDESTROY => {
            if let Some(t) = st(h) {
                if t.cal != 0 {
                    unsafe { DestroyWindow(t.cal) };
                }
            }
            drop_state::<Dtp>(h);
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        _ => {}
    }
    let Some(t) = st(h) else { return unsafe { DefWindowProcW(h, m, w, l) } };
    match m {
        WM_CREATE => {
            make_updown(h);
            layout(h);
            0
        }
        WM_PAINT | WM_PRINTCLIENT => {
            paint_message(m, w);
            on_paint(h);
            0
        }
        WM_ERASEBKGND => 1,
        WM_SIZE => {
            if t.updown != 0 {
                let c = client(h);
                let bw = unsafe { GetSystemMetrics(2) };
                unsafe { SetWindowPos(t.updown, 0, c.r - bw, 0, bw, c.b, 0x14) };
            }
            layout(h);
            invalidate(h);
            0
        }
        WM_STYLECHANGED => {
            make_updown(h);
            layout(h);
            invalidate(h);
            0
        }
        WM_SETFONT => {
            t.font = w as u32;
            layout(h);
            if l != 0 {
                invalidate(h);
            }
            0
        }
        WM_GETFONT => crate::handle(t.font),
        // The text shown (empty with no date).
        WM_GETTEXT | WM_GETTEXTLENGTH => {
            let none = style(h) & DTS_SHOWNONE != 0 && !t.checked;
            let s = if none { Vec::new() } else { format(&t.t, &format_now(h, t)) };
            if m == WM_GETTEXTLENGTH { crate::handle(s.len() as u32) } else { crate::handle(put_text(&s, l, w as i32, true)) }
        }
        WM_SETFOCUS | WM_KILLFOCUS => {
            if m == WM_KILLFOCUS {
                t.typed.clear();
                if t.cal != 0 {
                    close_up(h, false);
                }
            }
            notify(h, if m == WM_SETFOCUS { NM_SETFOCUS } else { NM_KILLFOCUS });
            invalidate(h);
            0
        }
        WM_ENABLE => {
            if t.updown != 0 {
                unsafe { EnableWindow(t.updown, w as i32) };
            }
            invalidate(h);
            0
        }
        WM_GETDLGCODE => 0x81, // DLGC_WANTARROWS | DLGC_WANTCHARS
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            unsafe { SetFocus(h) };
            let Some(t) = st(h) else { return 0 };
            let (x, y) = (lo(l), hi(l));
            let (check, button, _) = parts(h);
            if check.is_some_and(|r| r.contains(x, y)) {
                t.checked = !t.checked;
                invalidate(h);
                notify_change(h);
                return 0;
            }
            if button.is_some_and(|r| r.contains(x, y)) {
                if t.cal != 0 {
                    close_up(h, false);
                } else {
                    drop_down(h);
                }
                return 0;
            }
            if let Some(i) = t.fields.iter().position(|f| f.c != 0 && x >= f.rect.l && x < f.rect.r) {
                t.sel = i;
                t.typed.clear();
                invalidate(h);
            }
            0
        }
        WM_KEYDOWN | WM_SYSKEYDOWN => {
            // Alt+Down or F4 drops the calendar down (or closes it).
            let alt_down = m == WM_SYSKEYDOWN && w == 0x28;
            if (alt_down || w == 0x73) && style(h) & DTS_UPDOWN == 0 {
                if t.cal != 0 {
                    close_up(h, false);
                } else {
                    drop_down(h);
                }
                return 0;
            }
            if m == WM_SYSKEYDOWN {
                return unsafe { DefWindowProcW(h, m, w, l) };
            }
            if t.cal != 0 {
                match w {
                    0x1b => close_up(h, false),
                    0x0d => close_up(h, true),
                    _ => unsafe {
                        SendMessageW(t.cal, WM_KEYDOWN, w, l);
                    },
                }
                return 0;
            }
            if style(h) & DTS_SHOWNONE != 0 && w == 0x20 {
                t.checked = !t.checked;
                invalidate(h);
                notify_change(h);
                return 0;
            }
            match w {
                0x25 => next_field(h, -1),
                0x27 => next_field(h, 1),
                0x26 => step(h, 1),
                0x28 => step(h, -1),
                0x21 => step(h, 1),
                0x22 => step(h, -1),
                0x24 | 0x23 => {
                    // Home/End: the field's first or last value.
                    let Some(f) = t.fields.get(t.sel).cloned() else { return 0 };
                    let cur = t.t;
                    let first = w == 0x24;
                    let d = match f.c {
                        b'd' => Dt { d: if first { 1 } else { days_in(cur.y, cur.mo) }, ..cur },
                        b'M' => {
                            let mo = if first { 1 } else { 12 };
                            Dt { mo, d: cur.d.min(days_in(cur.y, mo)), ..cur }
                        }
                        b'h' | b'H' => Dt { h: if first { 0 } else { 23 }, ..cur },
                        b'm' => Dt { mi: if first { 0 } else { 59 }, ..cur },
                        b's' => Dt { s: if first { 0 } else { 59 }, ..cur },
                        _ => cur,
                    };
                    set_value(h, d);
                }
                _ => return unsafe { DefWindowProcW(h, m, w, l) },
            }
            0
        }
        WM_CHAR => {
            if (b'0' as u32..=b'9' as u32).contains(&(w as u32)) && t.cal == 0 {
                type_digit(h, w as u16);
            } else if (w == crate::handle(b'/' as u32) || w == crate::handle(b':' as u32) || w == crate::handle(b'.' as u32) || w == crate::handle(b'-' as u32)) && t.cal == 0 {
                next_field(h, 1);
            } else if t.fields.get(t.sel).is_some_and(|f| f.c == b't') && (w | 0x20 == crate::handle(b'a' as u32) || w | 0x20 == crate::handle(b'p' as u32)) {
                let pm = w | 0x20 == crate::handle(b'p' as u32);
                let cur = t.t;
                if (cur.h >= 12) != pm {
                    set_value(h, Dt { h: (cur.h + 12) % 24, ..cur });
                }
            }
            0
        }
        WM_NOTIFY if l != 0 => {
            let from = rd32(l, 0);
            let code = rd32(l, 2 * W) as i32;
            if from == t.cal && t.cal != 0 {
                match code {
                    MCN_SELECT => close_up(h, true),
                    NM_RELEASEDCAPTURE => close_up(h, false),
                    _ => {}
                }
                return 0;
            }
            if from == t.updown && t.updown != 0 && code == UDN_DELTAPOS {
                // The up-down steps the chosen field; its own position
                // stays.
                let delta = rd32(l, NMHDR + 4) as i32;
                step(h, if delta > 0 { 1 } else { -1 });
                return 1;
            }
            0
        }
        WM_VSCROLL => 0,
        DTM_GETSYSTEMTIME => {
            if style(h) & DTS_SHOWNONE != 0 && !t.checked {
                return crate::handle(GDT_NONE);
            }
            t.t.write(l);
            crate::handle(GDT_VALID)
        }
        DTM_SETSYSTEMTIME => {
            if w == crate::handle(GDT_NONE) {
                if style(h) & DTS_SHOWNONE == 0 {
                    return 0;
                }
                t.checked = false;
                invalidate(h);
                return 1;
            }
            let Some(d) = Dt::read(l) else { return 0 };
            t.t = d;
            t.checked = true;
            layout(h);
            invalidate(h);
            1
        }
        DTM_GETRANGE => {
            let mut r = 0;
            if let Some(m) = t.min {
                m.write(l);
                r |= GDTR_MIN;
            }
            if let Some(m) = t.max {
                if l != 0 {
                    m.write(l + 16);
                }
                r |= GDTR_MAX;
            }
            crate::handle(r)
        }
        DTM_SETRANGE => {
            t.min = if w & crate::handle(GDTR_MIN) != 0 && l != 0 { Dt::read(l) } else { None };
            t.max = if w & crate::handle(GDTR_MAX) != 0 && l != 0 { Dt::read(l + 16) } else { None };
            let d = clamp_range(t, t.t);
            t.t = d;
            layout(h);
            invalidate(h);
            1
        }
        DTM_SETFORMATA | DTM_SETFORMATW => {
            t.format = text_arg(l, m == DTM_SETFORMATW).filter(|f| !f.is_empty());
            layout(h);
            invalidate(h);
            1
        }
        DTM_SETMCCOLOR => {
            let Some(c) = t.mc_colours.get_mut(w as usize) else { return crate::handle(u32::MAX) };
            let old = core::mem::replace(c, l as u32);
            if t.cal != 0 {
                unsafe { SendMessageW(t.cal, MCM_SETCOLOR, w, l) };
            }
            crate::handle(old)
        }
        DTM_GETMCCOLOR => crate::handle(t.mc_colours.get(w as usize).copied().unwrap_or(u32::MAX)),
        DTM_GETMONTHCAL => crate::handle(t.cal),
        DTM_SETMCFONT => {
            t.mc_font = w as u32;
            0
        }
        DTM_GETMCFONT => crate::handle(t.mc_font),
        CCM_SETUNICODEFORMAT | CCM_GETUNICODEFORMAT => 1,
        _ => unsafe { DefWindowProcW(h, m, w, l) },
    }
}
