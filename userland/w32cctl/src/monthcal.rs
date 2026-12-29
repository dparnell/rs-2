//! The month calendar (SysMonthCal32, MONTHCAL_CLASS): a month's days
//! under a title with the month and year and arrows to the months before
//! and after, the days of the week above them, week numbers beside them
//! (MCS_WEEKNUMBERS) and "Today:" below (unless MCS_NOTODAY).
//!
//! A click or the keys choose a day (MCN_SELCHANGE; MCN_SELECT when the
//! choice is made: the click let go of, Enter); MCS_MULTISELECT keeps a
//! range of up to MCM_SETMAXSELCOUNT days (Shift with a click or the
//! keys). One month is shown, whatever the size. The date/time picker
//! drops one down: it holds the capture then, and a click outside it is
//! NM_RELEASEDCAPTURE to the picker.

use alloc::vec::Vec;

use crate::ctl::*;
use crate::date::*;
use crate::win::*;

const MCM_GETCURSEL: u32 = 0x1001;
const MCM_SETCURSEL: u32 = 0x1002;
const MCM_GETMAXSELCOUNT: u32 = 0x1003;
const MCM_SETMAXSELCOUNT: u32 = 0x1004;
const MCM_GETSELRANGE: u32 = 0x1005;
const MCM_SETSELRANGE: u32 = 0x1006;
const MCM_GETMONTHRANGE: u32 = 0x1007;
const MCM_SETDAYSTATE: u32 = 0x1008;
const MCM_GETMINREQRECT: u32 = 0x1009;
const MCM_SETCOLOR: u32 = 0x100a;
const MCM_GETCOLOR: u32 = 0x100b;
const MCM_SETTODAY: u32 = 0x100c;
const MCM_GETTODAY: u32 = 0x100d;
const MCM_HITTEST: u32 = 0x100e;
const MCM_SETFIRSTDAYOFWEEK: u32 = 0x100f;
const MCM_GETFIRSTDAYOFWEEK: u32 = 0x1010;
const MCM_GETRANGE: u32 = 0x1011;
const MCM_SETRANGE: u32 = 0x1012;
const MCM_GETMONTHDELTA: u32 = 0x1013;
const MCM_SETMONTHDELTA: u32 = 0x1014;
const MCM_GETMAXTODAYWIDTH: u32 = 0x1015;
const CCM_SETUNICODEFORMAT: u32 = 0x2005;
const CCM_GETUNICODEFORMAT: u32 = 0x2006;

const MCS_DAYSTATE: u32 = 0x1;
const MCS_MULTISELECT: u32 = 0x2;
const MCS_WEEKNUMBERS: u32 = 0x4;
const MCS_NOTODAYCIRCLE: u32 = 0x8;
const MCS_NOTODAY: u32 = 0x10;

const MCN_SELCHANGE: i32 = -749;
const MCN_SELECT: i32 = -746;
const MCN_GETDAYSTATE: i32 = -747;
const NM_RELEASEDCAPTURE: i32 = -16;

const GDTR_MIN: u32 = 1;
const GDTR_MAX: u32 = 2;

const MCHT_TITLE: u32 = 0x0001_0000;
const MCHT_CALENDAR: u32 = 0x0002_0000;
const MCHT_TODAYLINK: u32 = 0x0003_0000;
const MCHT_NEXT: u32 = 0x0100_0000;
const MCHT_PREV: u32 = 0x0200_0000;
const MCHT_NOWHERE: u32 = 0;
const MCHT_TITLEMONTH: u32 = MCHT_TITLE | 1;
const MCHT_TITLEYEAR: u32 = MCHT_TITLE | 2;
const MCHT_TITLEBTNNEXT: u32 = MCHT_TITLE | MCHT_NEXT | 3;
const MCHT_TITLEBTNPREV: u32 = MCHT_TITLE | MCHT_PREV | 3;
const MCHT_CALENDARDATE: u32 = MCHT_CALENDAR | 1;
const MCHT_CALENDARDAY: u32 = MCHT_CALENDAR | 2;
const MCHT_CALENDARWEEKNUM: u32 = MCHT_CALENDAR | 3;

/// MCSC_BACKGROUND, TEXT, TITLEBK, TITLETEXT, MONTHBK, TRAILINGTEXT.
const COLOURS: usize = 6;

const VK_RETURN: u32 = 0x0d;
const VK_SHIFT: i32 = 0x10;
const TIMER_ID: u32 = 0x4d43;

struct Cal {
    /// The selection (its start; the end too with MCS_MULTISELECT).
    sel: Dt,
    sel_end: Dt,
    /// The first day of the month shown.
    month: Dt,
    today: Dt,
    today_set: bool,
    min: Option<Dt>,
    max: Option<Dt>,
    max_sel: i32,
    /// 0 Monday ... 6 Sunday; and whether a program set it.
    first: i32,
    first_set: bool,
    colours: [u32; COLOURS],
    delta: i32,
    font: u32,
    /// Bold days of the month shown (MCS_DAYSTATE), bit n for day n+1.
    bold: u32,
    /// A press on a day is held (dragging the selection); on an arrow
    /// (repeating: -1 or 1).
    pressing_day: bool,
    pressing_arrow: i32,
    /// The capture was there before the press (a dropped-down calendar
    /// keeps it).
    kept_capture: bool,
    anchor: Dt,
}

fn st(h: u32) -> Option<&'static mut Cal> {
    state::<Cal>(h)
}

fn default_colours() -> [u32; COLOURS] {
    [sys(COLOR_WINDOW), sys(COLOR_WINDOWTEXT), sys(2), sys(9), sys(COLOR_WINDOW), sys(COLOR_GRAYTEXT)]
}

/// The layout: cell size, the title's height, where the grid starts.
struct Geo {
    cw: i32,
    ch: i32,
    title: i32,
    left: i32,
    head: i32,
    grid: i32,
    today: i32,
    width: i32,
    height: i32,
    weeks: bool,
}

fn geo(h: u32, t: &Cal) -> Geo {
    let s = style(h);
    let d = FontDc::new(h, t.font);
    let fh = text_size(d.hdc, &[b'0' as u16]).1.max(8);
    let mut cw = text_size(d.hdc, &[b'0' as u16, b'0' as u16]).0;
    for k in 0..7 {
        cw = cw.max(text_size(d.hdc, &day_name(k, true)).0);
    }
    // As tight as Windows' (VCL's TMonthCalendar is 191 x 154 for the
    // 8-point font).
    let cw = cw + 4;
    let ch = fh + 1;
    let title = fh + 8;
    let weeks = s & MCS_WEEKNUMBERS != 0;
    let left = 3 + if weeks { cw } else { 0 };
    let head = title + 2;
    let grid = head + ch + 2;
    let today = grid + 6 * ch + 2;
    let width = left + 7 * cw + 3;
    let height = today + if s & MCS_NOTODAY == 0 { ch + 3 } else { 2 };
    Geo { cw, ch, title, left, head, grid, today, width, height, weeks }
}

/// The first day in the grid (a week starting on `first`).
fn grid_start(t: &Cal) -> Dt {
    let wd = t.month.weekday(); // 0 Sunday
    let first_sunday_based = (t.first + 1) % 7;
    let back = (wd - first_sunday_based).rem_euclid(7);
    // A whole week before when the month starts on the first day.
    let back = if back == 0 { 7 } else { back };
    t.month.add_days(-(back as i64))
}

fn in_sel(t: &Cal, d: &Dt) -> bool {
    let (a, b) = if t.sel.day() <= t.sel_end.day() { (t.sel.day(), t.sel_end.day()) } else { (t.sel_end.day(), t.sel.day()) };
    *d >= a && *d <= b
}

fn clamp_range(t: &Cal, d: Dt) -> Dt {
    let mut d = d;
    if let Some(m) = t.min {
        if d.day() < m.day() {
            d = Dt { y: m.y, mo: m.mo, d: m.d, ..d };
        }
    }
    if let Some(m) = t.max {
        if d.day() > m.day() {
            d = Dt { y: m.y, mo: m.mo, d: m.d, ..d };
        }
    }
    d
}

fn show_month_of(t: &mut Cal, d: &Dt) {
    t.month = Dt::date(d.y, d.mo, 1);
}

fn sel_notify(h: u32, code: i32) {
    let Some(t) = st(h) else { return };
    let (a, b) = if t.sel.day() <= t.sel_end.day() { (t.sel, t.sel_end) } else { (t.sel_end, t.sel) };
    let mut e = Vec::new();
    e.extend_from_slice(&a.bytes());
    e.extend_from_slice(&b.bytes());
    notify_with(h, code, &e);
}

/// MCS_DAYSTATE: ask the parent which days are bold (NMDAYSTATE:
/// stStart, cDayState, prgDayState): three months from the one before
/// the month shown (whose last days are in the grid), the array ours.
fn ask_day_state(h: u32) {
    if style(h) & MCS_DAYSTATE == 0 {
        return;
    }
    let Some(t) = st(h) else { return };
    let start = t.month.add_months(-1);
    let parent = unsafe { GetParent(h) };
    let id = unsafe { GetWindowLongW(h, GWL_ID) };
    const DS: usize = NMHDR;
    const PRG: usize = at(32, 48);
    // NMHDR, stStart, cDayState, prgDayState, then the array.
    let mut b = alloc::vec![0u8; DS + 24 + W + 12];
    let p = b.as_mut_ptr() as usize;
    wrw(p, 0, crate::handle(h));
    wrw(p, W, id as usize);
    wr32(p, 2 * W, MCN_GETDAYSTATE as u32);
    b[DS..DS + 16].copy_from_slice(&start.bytes());
    wr32(p, DS + 16, 3);
    wrw(p, PRG, p + PRG + W);
    if parent != 0 {
        unsafe { SendMessageW(parent, WM_NOTIFY, id as usize, p) };
    }
    let p = rdw(p, PRG);
    if let Some(t) = st(h) {
        t.bold = if p != 0 { rd32(p, 4) } else { 0 };
    }
}

/// Choose day `d` (Shift extends a multiple selection): MCN_SELCHANGE.
fn choose(h: u32, d: Dt, extend: bool) {
    let Some(t) = st(h) else { return };
    let d = clamp_range(t, Dt { h: t.sel.h, mi: t.sel.mi, s: t.sel.s, ..d });
    let multi = style(h) & MCS_MULTISELECT != 0;
    if multi && extend {
        // Up to max_sel days from the anchor.
        let span = (d.ordinal() - t.anchor.ordinal()).abs() + 1;
        let d = if span > t.max_sel as i64 {
            let n = (t.max_sel - 1) as i64;
            if d.ordinal() > t.anchor.ordinal() { t.anchor.add_days(n) } else { t.anchor.add_days(-n) }
        } else {
            d
        };
        t.sel = t.anchor;
        t.sel_end = d;
    } else {
        t.sel = d;
        t.sel_end = d;
        t.anchor = d;
    }
    let target = t.sel_end;
    if target.y != t.month.y || target.mo != t.month.mo {
        show_month_of(t, &target);
        ask_day_state(h);
    }
    invalidate(h);
    sel_notify(h, MCN_SELCHANGE);
}

fn scroll(h: u32, n: i32) {
    let Some(t) = st(h) else { return };
    let m = t.month.add_months(n);
    if let Some(mx) = t.max {
        if m > Dt::date(mx.y, mx.mo, 1) {
            return;
        }
    }
    if let Some(mn) = t.min {
        if m < Dt::date(mn.y, mn.mo, 1) {
            return;
        }
    }
    t.month = m;
    ask_day_state(h);
    invalidate(h);
}

/// What is at a point, and the day there if any.
fn hit(h: u32, t: &Cal, x: i32, y: i32) -> (u32, Option<Dt>) {
    let g = geo(h, t);
    let c = client(h);
    if x < 0 || y < 0 || x >= c.r.max(g.width) || y >= c.b.max(g.height) {
        return (MCHT_NOWHERE, None);
    }
    if y < g.title {
        let b = g.title;
        if x < b + 4 {
            return (MCHT_TITLEBTNPREV, None);
        }
        if x >= g.width - b - 4 {
            return (MCHT_TITLEBTNNEXT, None);
        }
        return (if x < g.width / 2 { MCHT_TITLEMONTH } else { MCHT_TITLEYEAR }, None);
    }
    if y >= g.head && y < g.grid {
        return (MCHT_CALENDARDAY, None);
    }
    if y >= g.grid && y < g.grid + 6 * g.ch {
        if g.weeks && x < g.left {
            return (MCHT_CALENDARWEEKNUM, None);
        }
        let col = (x - g.left) / g.cw;
        if !(0..7).contains(&col) || x < g.left {
            return (MCHT_CALENDAR, None);
        }
        let row = (y - g.grid) / g.ch;
        let d = grid_start(t).add_days((row * 7 + col) as i64);
        let k = if (d.y, d.mo) < (t.month.y, t.month.mo) {
            MCHT_CALENDARDATE | MCHT_PREV
        } else if (d.y, d.mo) > (t.month.y, t.month.mo) {
            MCHT_CALENDARDATE | MCHT_NEXT
        } else {
            MCHT_CALENDARDATE
        };
        return (k, Some(d));
    }
    if y >= g.today && style(h) & MCS_NOTODAY == 0 {
        return (MCHT_TODAYLINK, None);
    }
    (MCHT_CALENDAR, None)
}

fn on_paint(h: u32) {
    let Some(t) = st(h) else { return };
    let g = geo(h, t);
    let c = client(h);
    let s = style(h);
    let col = t.colours;
    let start = grid_start(t);
    let today = if t.today_set { t.today } else { today() };
    paint(h, t.font, |hdc| {
        fill_rgb(hdc, &c, col[0]);
        fill_rgb(hdc, &Rect::new(0, 0, g.width, g.height), col[4]);
        // The title: arrows at the ends, "Month Year" between.
        let tr = Rect::new(0, 0, g.width, g.title);
        fill_rgb(hdc, &tr, col[2]);
        let b = g.title - 4;
        for (r, k, pressed) in [(Rect::new(2, 2, 2 + b, 2 + b), 2u32, t.pressing_arrow == -1), (Rect::new(g.width - 2 - b, 2, g.width - 2, 2 + b), 3, t.pressing_arrow == 1)] {
            let mut rr = r;
            unsafe { DrawFrameControl(hdc, &mut rr, 3, k | if pressed { 0x200 } else { 0 }) };
        }
        let mut title = month_name(t.month.mo, false);
        title.push(b' ' as u16);
        title.extend(num(t.month.y, 4));
        draw_text(hdc, &title, &tr, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX, col[3]);
        // The days of the week, and a line under them.
        for k in 0..7 {
            let wd = (t.first + 1 + k) % 7; // 0 Sunday
            let r = Rect::new(g.left + k * g.cw, g.head, g.left + (k + 1) * g.cw, g.head + g.ch);
            draw_text(hdc, &day_name(wd, true), &r, DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX, col[2]);
        }
        fill_rgb(hdc, &Rect::new(g.left, g.grid - 2, g.left + 7 * g.cw, g.grid - 1), col[5]);
        // The days.
        for row in 0..6 {
            let first_of_row = start.add_days((row * 7) as i64);
            if g.weeks {
                let r = Rect::new(4, g.grid + row * g.ch, g.left - 2, g.grid + (row + 1) * g.ch);
                draw_text(hdc, &num(week_number(&first_of_row.add_days(3)), 1), &r, DT_RIGHT | DT_VCENTER | DT_SINGLELINE, col[2]);
            }
            for k in 0..7 {
                let d = first_of_row.add_days(k as i64);
                let r = Rect::new(g.left + k * g.cw, g.grid + row * g.ch, g.left + (k + 1) * g.cw, g.grid + (row + 1) * g.ch);
                let this_month = d.mo == t.month.mo && d.y == t.month.y;
                let out_of_range = t.min.is_some_and(|m| d < m.day()) || t.max.is_some_and(|m| d > m.day());
                let selected = in_sel(t, &d) && this_month;
                let fg = if selected {
                    sys(COLOR_HIGHLIGHTTEXT)
                } else if !this_month || out_of_range {
                    col[5]
                } else {
                    col[1]
                };
                if selected {
                    fill_rgb(hdc, &r, col[2]);
                }
                if this_month && s & MCS_NOTODAYCIRCLE == 0 && d == today.day() {
                    // A red ring round today.
                    let pen = unsafe { CreatePen(0, 1, 0x0000_00ff) };
                    let old = unsafe { SelectObject(hdc, pen) };
                    let ob = unsafe { SelectObject(hdc, GetStockObject(5)) }; // NULL_BRUSH
                    unsafe {
                        Rectangle(hdc, r.l, r.t, r.r, r.b);
                        SelectObject(hdc, ob);
                        SelectObject(hdc, old);
                        DeleteObject(pen);
                    }
                }
                let bold = this_month && t.bold & (1 << (d.d - 1)) != 0;
                let text = num(d.d, 1);
                draw_text(hdc, &text, &r, DT_CENTER | DT_VCENTER | DT_SINGLELINE, fg);
                if bold {
                    // Bold by drawing it again a pel to the right.
                    let r2 = Rect::new(r.l + 1, r.t, r.r + 1, r.b);
                    draw_text(hdc, &text, &r2, DT_CENTER | DT_VCENTER | DT_SINGLELINE, fg);
                }
            }
        }
        if s & MCS_NOTODAY == 0 {
            let mut v: Vec<u16> = "Today: ".bytes().map(u16::from).collect();
            v.extend(format(&today, &format_of(0x1f)));
            let r = Rect::new(g.left, g.today, g.width, g.today + g.ch);
            if s & MCS_NOTODAYCIRCLE == 0 {
                let ring = Rect::new(g.left - g.cw.min(g.left - 2).max(0), g.today + 2, g.left - 4, g.today + g.ch - 2);
                if ring.w() > 4 {
                    let pen = unsafe { CreatePen(0, 1, 0x0000_00ff) };
                    let old = unsafe { SelectObject(hdc, pen) };
                    let ob = unsafe { SelectObject(hdc, GetStockObject(5)) };
                    unsafe {
                        Rectangle(hdc, ring.l, ring.t, ring.r, ring.b);
                        SelectObject(hdc, ob);
                        SelectObject(hdc, old);
                        DeleteObject(pen);
                    }
                }
            }
            draw_text(hdc, &v, &r, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX, col[1]);
        }
    });
}

fn read_pair(p: usize) -> (Option<Dt>, Option<Dt>) {
    if p == 0 { (None, None) } else { (Dt::read(p), Dt::read(p + 16)) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2CctlMonthCalProc(h: u32, m: u32, w: usize, l: usize) -> usize {
    match m {
        WM_NCCREATE => {
            let now = today();
            set_state(
                h,
                Cal {
                    sel: now,
                    sel_end: now,
                    month: Dt::date(now.y, now.mo, 1),
                    today: now,
                    today_set: false,
                    min: None,
                    max: None,
                    max_sel: 7,
                    first: first_day(),
                    first_set: false,
                    colours: default_colours(),
                    delta: 1,
                    font: 0,
                    bold: 0,
                    pressing_day: false,
                    pressing_arrow: 0,
                    kept_capture: false,
                    anchor: now,
                },
            );
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        WM_NCDESTROY => {
            drop_state::<Cal>(h);
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        _ => {}
    }
    let Some(t) = st(h) else { return unsafe { DefWindowProcW(h, m, w, l) } };
    match m {
        WM_CREATE => {
            ask_day_state(h);
            0
        }
        WM_PAINT | WM_PRINTCLIENT => {
            paint_message(m, w);
            on_paint(h);
            0
        }
        WM_ERASEBKGND => 1,
        WM_SETFONT => {
            t.font = w as u32;
            if l != 0 {
                invalidate(h);
            }
            0
        }
        WM_GETFONT => crate::handle(t.font),
        WM_GETDLGCODE => 0x1, // DLGC_WANTARROWS
        // Dropped down (a pop-up): a click leaves the picker active and
        // focused.
        0x21 if style(h) & 0x8000_0000 != 0 => 3, // WM_MOUSEACTIVATE: MA_NOACTIVATE
        WM_SETFOCUS | WM_KILLFOCUS | WM_SIZE => {
            invalidate(h);
            0
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let (x, y) = (lo(l), hi(l));
            let c = client(h);
            let had = unsafe { GetCapture() } == h;
            if had && !c.contains(x, y) {
                // Dropped down: a click outside closes it.
                unsafe { ReleaseCapture() };
                notify(h, NM_RELEASEDCAPTURE);
                return 0;
            }
            if !had && unsafe { GetParent(h) } != 0 && style(h) & 0x8000_0000 == 0 {
                unsafe { SetFocus(h) };
            }
            let (part, day) = hit(h, t, x, y);
            t.kept_capture = had;
            match part {
                MCHT_TITLEBTNPREV | MCHT_TITLEBTNNEXT => {
                    let d = if part == MCHT_TITLEBTNPREV { -1 } else { 1 };
                    t.pressing_arrow = d;
                    let n = t.delta * d;
                    scroll(h, n);
                    unsafe {
                        SetCapture(h);
                        SetTimer(h, crate::handle(TIMER_ID), 500, 0);
                    }
                }
                MCHT_TODAYLINK => {
                    let d = if t.today_set { t.today } else { today() };
                    choose(h, d, false);
                    sel_notify(h, MCN_SELECT);
                }
                _ => {
                    if let Some(d) = day {
                        let extend = unsafe { GetKeyState(VK_SHIFT) } < 0;
                        t.pressing_day = true;
                        unsafe { SetCapture(h) };
                        choose(h, d, extend);
                    }
                }
            }
            0
        }
        WM_MOUSEMOVE => {
            if t.pressing_day && style(h) & MCS_MULTISELECT != 0 {
                if let (_, Some(d)) = hit(h, t, lo(l), hi(l)) {
                    if d != t.sel_end.day() {
                        choose(h, d, true);
                    }
                }
            }
            0
        }
        WM_TIMER if w == crate::handle(TIMER_ID) => {
            if t.pressing_arrow != 0 {
                unsafe { SetTimer(h, crate::handle(TIMER_ID), 150, 0) };
                let n = t.delta * t.pressing_arrow;
                scroll(h, n);
            } else {
                unsafe { KillTimer(h, crate::handle(TIMER_ID)) };
            }
            0
        }
        WM_LBUTTONUP => {
            let day = core::mem::replace(&mut t.pressing_day, false);
            let arrow = core::mem::replace(&mut t.pressing_arrow, 0);
            if arrow != 0 {
                unsafe { KillTimer(h, crate::handle(TIMER_ID)) };
                invalidate(h);
            }
            if (day || arrow != 0) && !t.kept_capture {
                unsafe { ReleaseCapture() };
            }
            if day {
                sel_notify(h, MCN_SELECT);
            }
            0
        }
        WM_KEYDOWN => {
            let extend = unsafe { GetKeyState(VK_SHIFT) } < 0;
            let cur = t.sel_end;
            let next = match w as u32 {
                0x25 => cur.add_days(-1),
                0x27 => cur.add_days(1),
                0x26 => cur.add_days(-7),
                0x28 => cur.add_days(7),
                0x21 => cur.add_months(-1),
                0x22 => cur.add_months(1),
                0x24 => Dt { d: 1, ..cur },
                0x23 => Dt { d: days_in(cur.y, cur.mo), ..cur },
                VK_RETURN => {
                    sel_notify(h, MCN_SELECT);
                    return 0;
                }
                _ => return unsafe { DefWindowProcW(h, m, w, l) },
            };
            choose(h, next, extend);
            0
        }
        MCM_GETCURSEL => {
            t.sel.write(l);
            1
        }
        MCM_SETCURSEL => {
            let Some(d) = Dt::read(l) else { return 0 };
            if t.min.is_some_and(|m| d.day() < m.day()) || t.max.is_some_and(|m| d.day() > m.day()) {
                return 0;
            }
            t.sel = d;
            t.sel_end = d;
            t.anchor = d;
            show_month_of(t, &d);
            ask_day_state(h);
            invalidate(h);
            1
        }
        MCM_GETMAXSELCOUNT => crate::handle(t.max_sel as u32),
        MCM_SETMAXSELCOUNT => {
            if (w as i32) < 1 {
                return 0;
            }
            t.max_sel = w as i32;
            1
        }
        MCM_GETSELRANGE => {
            let (a, b) = if t.sel.day() <= t.sel_end.day() { (t.sel, t.sel_end) } else { (t.sel_end, t.sel) };
            if l != 0 {
                a.write(l);
                b.write(l + 16);
            }
            1
        }
        MCM_SETSELRANGE => {
            let (Some(a), Some(b)) = read_pair(l) else { return 0 };
            if (b.ordinal() - a.ordinal()).abs() >= t.max_sel as i64 {
                return 0;
            }
            t.sel = a;
            t.sel_end = b;
            t.anchor = a;
            show_month_of(t, &b);
            invalidate(h);
            1
        }
        MCM_GETMONTHRANGE => {
            // GMR_VISIBLE (0): the month shown; GMR_DAYSTATE (1): with the
            // days of the months before and after in the grid.
            let first = if w == 1 { grid_start(t) } else { t.month };
            let last = if w == 1 { grid_start(t).add_days(41) } else { Dt::date(t.month.y, t.month.mo, days_in(t.month.y, t.month.mo)) };
            if l != 0 {
                first.write(l);
                last.write(l + 16);
            }
            if w == 1 { 3 } else { 1 }
        }
        MCM_SETDAYSTATE => {
            if w >= 1 && l != 0 {
                // The months before and after come first when there are
                // three.
                t.bold = rd32(l, if w >= 3 { 4 } else { 0 });
                invalidate(h);
            }
            1
        }
        MCM_GETMINREQRECT => {
            let g = geo(h, t);
            Rect::new(0, 0, g.width, g.height).write(l);
            1
        }
        MCM_SETCOLOR => {
            let Some(c) = t.colours.get_mut(w as usize) else { return crate::handle(u32::MAX) };
            invalidate(h);
            crate::handle(core::mem::replace(c, l as u32))
        }
        MCM_GETCOLOR => crate::handle(t.colours.get(w as usize).copied().unwrap_or(u32::MAX)),
        MCM_SETTODAY => {
            match Dt::read(l) {
                Some(d) => {
                    t.today = d;
                    t.today_set = true;
                }
                None => t.today_set = false,
            }
            invalidate(h);
            0
        }
        MCM_GETTODAY => {
            let d = if t.today_set { t.today } else { today() };
            d.write(l);
            1
        }
        MCM_HITTEST => {
            // MCHITTESTINFO: cbSize, pt, uHit, st.
            if l == 0 {
                return crate::handle(u32::MAX);
            }
            let (part, day) = hit(h, t, rd32(l, 4) as i32, rd32(l, 8) as i32);
            wr32(l, 12, part);
            if let Some(d) = day {
                d.write(l + 16);
            }
            crate::handle(part)
        }
        MCM_SETFIRSTDAYOFWEEK => {
            let old = t.first as u32 | (t.first_set as u32) << 16;
            if (l as i32) >= 0 && (l as i32) < 7 {
                t.first = l as i32;
                t.first_set = true;
            } else {
                t.first = first_day();
                t.first_set = false;
            }
            invalidate(h);
            crate::handle(old)
        }
        MCM_GETFIRSTDAYOFWEEK => crate::handle(t.first as u32 | (t.first_set as u32) << 16),
        MCM_GETRANGE => {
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
        MCM_SETRANGE => {
            let (a, b) = read_pair(l);
            t.min = if w & crate::handle(GDTR_MIN) != 0 { a } else { None };
            t.max = if w & crate::handle(GDTR_MAX) != 0 { b } else { None };
            let s = clamp_range(t, t.sel);
            t.sel = s;
            t.sel_end = s;
            invalidate(h);
            1
        }
        MCM_GETMONTHDELTA => crate::handle(t.delta as u32),
        MCM_SETMONTHDELTA => {
            let old = t.delta;
            t.delta = if w == 0 { 1 } else { w as i32 };
            crate::handle(old as u32)
        }
        MCM_GETMAXTODAYWIDTH => {
            let d = FontDc::new(h, t.font);
            let mut v: Vec<u16> = "Today: ".bytes().map(u16::from).collect();
            v.extend(format(&today(), &format_of(0x1f)));
            crate::handle(text_size(d.hdc, &v).0 as u32)
        }
        CCM_SETUNICODEFORMAT | CCM_GETUNICODEFORMAT => 1,
        _ => unsafe { DefWindowProcW(h, m, w, l) },
    }
}
