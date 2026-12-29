//! The tab control (SysTabControl32, WC_TABCONTROL): a row (or rows,
//! TCS_MULTILINE) of tabs or buttons (TCS_BUTTONS) over a display area.
//! A single row too long for the control scrolls with two arrow buttons
//! at its right end, as Windows' does with its up-down control. Owner
//! drawn tabs (TCS_OWNERDRAWFIXED) get WM_DRAWITEM (ODT_TAB).

use alloc::vec::Vec;

use crate::ctl::*;
use crate::win::*;

const TCM_GETIMAGELIST: u32 = 0x1302;
const TCM_SETIMAGELIST: u32 = 0x1303;
const TCM_GETITEMCOUNT: u32 = 0x1304;
const TCM_GETITEMA: u32 = 0x1305;
const TCM_SETITEMA: u32 = 0x1306;
const TCM_INSERTITEMA: u32 = 0x1307;
const TCM_DELETEITEM: u32 = 0x1308;
const TCM_DELETEALLITEMS: u32 = 0x1309;
const TCM_GETITEMRECT: u32 = 0x130a;
const TCM_GETCURSEL: u32 = 0x130b;
const TCM_SETCURSEL: u32 = 0x130c;
const TCM_HITTEST: u32 = 0x130d;
const TCM_SETITEMEXTRA: u32 = 0x130e;
const TCM_ADJUSTRECT: u32 = 0x1328;
const TCM_SETITEMSIZE: u32 = 0x1329;
const TCM_REMOVEIMAGE: u32 = 0x132a;
const TCM_SETPADDING: u32 = 0x132b;
const TCM_GETROWCOUNT: u32 = 0x132c;
const TCM_GETTOOLTIPS: u32 = 0x132d;
const TCM_SETTOOLTIPS: u32 = 0x132e;
const TCM_GETCURFOCUS: u32 = 0x132f;
const TCM_SETCURFOCUS: u32 = 0x1330;
const TCM_SETMINTABWIDTH: u32 = 0x1331;
const TCM_DESELECTALL: u32 = 0x1332;
const TCM_HIGHLIGHTITEM: u32 = 0x1333;
const TCM_SETEXTENDEDSTYLE: u32 = 0x1334;
const TCM_GETEXTENDEDSTYLE: u32 = 0x1335;
const TCM_GETITEMW: u32 = 0x133c;
const TCM_SETITEMW: u32 = 0x133d;
const TCM_INSERTITEMW: u32 = 0x133e;
const CCM_SETUNICODEFORMAT: u32 = 0x2005;
const CCM_GETUNICODEFORMAT: u32 = 0x2006;

const TCIF_TEXT: u32 = 1;
const TCIF_IMAGE: u32 = 2;
const TCIF_PARAM: u32 = 8;
const TCIF_STATE: u32 = 0x10;

const TCS_BOTTOM: u32 = 0x2;
const TCS_FLATBUTTONS: u32 = 0x8;
const TCS_BUTTONS: u32 = 0x100;
const TCS_MULTILINE: u32 = 0x200;
const TCS_FIXEDWIDTH: u32 = 0x400;
const TCS_OWNERDRAWFIXED: u32 = 0x2000;
const TCS_FOCUSNEVER: u32 = 0x8000;

const TCN_SELCHANGE: i32 = -551;
const TCN_SELCHANGING: i32 = -552;

const WM_DRAWITEM: u32 = 0x2b;
const ODT_TAB: u32 = 101;

const ARROW_W: i32 = 16;

struct Tab {
    text: Vec<u16>,
    image: i32,
    extra: Vec<u8>,
    state: u32,
    rect: Rect,
}

struct TabCtl {
    tabs: Vec<Tab>,
    cur: i32,
    focus: i32,
    himl: u32,
    font: u32,
    extra: usize,
    size: (i32, i32),
    pad: (i32, i32),
    min_w: i32,
    rows: i32,
    /// The first tab shown (a scrolled single row).
    first: usize,
    /// The single row is longer than the control: arrows show.
    scroll: bool,
    ext: u32,
    unicode: bool,
}

fn st(h: u32) -> Option<&'static mut TabCtl> {
    state::<TabCtl>(h)
}

/// The height of a row of tabs.
fn row_height(h: u32, t: &TabCtl) -> i32 {
    if t.size.1 > 0 {
        return t.size.1;
    }
    let mut th = font_height(h, t.font) + 2 * t.pad.1 + 1;
    if t.himl != 0 {
        let (mut cx, mut cy) = (0, 0);
        unsafe { crate::imagelist::ImageList_GetIconSize(t.himl, &mut cx, &mut cy) };
        th = th.max(cy + 2 * t.pad.1 + 1);
    }
    th
}

fn image_width(t: &TabCtl) -> i32 {
    if t.himl == 0 {
        return 0;
    }
    let (mut cx, mut cy) = (0, 0);
    unsafe { crate::imagelist::ImageList_GetIconSize(t.himl, &mut cx, &mut cy) };
    cx + 3
}

/// Place the tabs: each tab's rectangle, the rows.
fn layout(h: u32) {
    let s = style(h);
    let c = client(h);
    let Some(t) = st(h) else { return };
    let th = row_height(h, t);
    let buttons = s & TCS_BUTTONS != 0;
    let fd = FontDc::new(h, t.font);
    let iw = image_width(t);
    let widths: Vec<i32> = t
        .tabs
        .iter()
        .map(|tab| {
            let has_img = tab.image >= 0 && t.himl != 0;
            let w = if s & TCS_FIXEDWIDTH != 0 && t.size.0 > 0 {
                t.size.0
            } else {
                label_width(fd.hdc, &tab.text) + 2 * t.pad.0 + if has_img { iw } else { 0 }
            };
            w.max(t.min_w)
        })
        .collect();
    drop(fd);
    let gap = if buttons { 3 } else { 0 };
    let left = if buttons { 0 } else { 2 };
    let right = c.r - if buttons { 0 } else { 2 };
    // Rows of indexes.
    let mut rows: Vec<Vec<usize>> = alloc::vec![Vec::new()];
    if s & TCS_MULTILINE != 0 {
        let mut x = left;
        for (i, &w) in widths.iter().enumerate() {
            if x + w > right && !rows.last().unwrap().is_empty() {
                rows.push(Vec::new());
                x = left;
            }
            rows.last_mut().unwrap().push(i);
            x += w + gap;
        }
        // The row with the selected tab is the one next to the display
        // area (tabs: the last row; buttons keep their order).
        if !buttons && rows.len() > 1 {
            if let Some(k) = rows.iter().position(|r| r.contains(&(t.cur as usize))) {
                let n = rows.len();
                rows.rotate_left((k + 1) % n);
            }
        }
        t.scroll = false;
        t.first = 0;
    } else {
        let total: i32 = widths.iter().map(|w| w + gap).sum();
        t.scroll = total + left > right;
        if !t.scroll {
            t.first = 0;
        }
        t.first = t.first.min(t.tabs.len().saturating_sub(1));
        rows[0] = (0..t.tabs.len()).collect();
    }
    t.rows = rows.len() as i32;
    let bottom = s & TCS_BOTTOM != 0;
    for tab in t.tabs.iter_mut() {
        tab.rect = Rect::new(-1000, -1000, -1000, -1000);
    }
    let nrows = rows.len() as i32;
    for (ri, row) in rows.iter().enumerate() {
        let y = if bottom { c.b - (nrows - ri as i32) * th } else { 2 + ri as i32 * th } + if buttons && !bottom { -2 } else { 0 };
        let mut x = left;
        // A full row of a multiline control is stretched to the width.
        let used: i32 = row.iter().map(|&i| widths[i] + gap).sum();
        let stretch = s & TCS_MULTILINE != 0 && !buttons && rows.len() > 1 && s & TCS_FIXEDWIDTH == 0;
        let spare = if stretch && !row.is_empty() { (right - left - used).max(0) / row.len() as i32 } else { 0 };
        for &i in row {
            if s & TCS_MULTILINE == 0 && i < t.first {
                continue;
            }
            let w = widths[i] + spare;
            t.tabs[i].rect = Rect::new(x, y, x + w, y + th);
            x += w + gap;
        }
    }
}

/// The area under the tabs (window to display rectangle, or back).
fn adjust(h: u32, r: &mut Rect, larger: bool) {
    let s = style(h);
    let Some(t) = st(h) else { return };
    // No tabs, no row (a VCL TPageControl whose tabs are all hidden: the
    // InterBase 6.5 setup's wizard pages fill it).
    let area = if t.tabs.is_empty() { 0 } else { t.rows.max(1) * row_height(h, t) + 2 };
    let (top, bottom) = if s & TCS_BOTTOM != 0 { (0, area) } else { (area, 0) };
    let border = if s & TCS_BUTTONS != 0 { 0 } else { 4 };
    if larger {
        *r = Rect::new(r.l - border, r.t - border - top, r.r + border, r.b + border + bottom);
    } else {
        *r = Rect::new(r.l + border, r.t + border + top, r.r - border, r.b - border - bottom);
    }
}

fn read_item(p: usize, wide: bool, extra: usize, tab: &mut Tab) {
    let mask = rd32(p, 0);
    if mask & TCIF_STATE != 0 {
        let (st, m) = (rd32(p, 4), rd32(p, 8));
        tab.state = (tab.state & !m) | (st & m);
    }
    if mask & TCIF_TEXT != 0 {
        tab.text = text_arg(rdw(p, at(12, 16)), wide).unwrap_or_default();
    }
    if mask & TCIF_IMAGE != 0 {
        tab.image = rd32(p, at(20, 28)) as i32;
    }
    if mask & TCIF_PARAM != 0 {
        tab.extra = (0..extra).map(|k| unsafe { *((p + at(24, 32) + k) as *const u8) }).collect();
    }
}

fn write_item(p: usize, wide: bool, tab: &Tab) {
    let mask = rd32(p, 0);
    if mask & TCIF_STATE != 0 {
        wr32(p, 4, tab.state & rd32(p, 8));
    }
    if mask & TCIF_TEXT != 0 {
        put_text(&tab.text, rdw(p, at(12, 16)), rd32(p, at(16, 24)) as i32, wide);
    }
    if mask & TCIF_IMAGE != 0 {
        wr32(p, at(20, 28), tab.image as u32);
    }
    if mask & TCIF_PARAM != 0 {
        for (k, &b) in tab.extra.iter().enumerate() {
            unsafe { *((p + at(24, 32) + k) as *mut u8) = b };
        }
    }
}

/// The tab at a point (-1: none).
fn hit(h: u32, x: i32, y: i32) -> i32 {
    let Some(t) = st(h) else { return -1 };
    if t.scroll && x >= client(h).r - 2 * ARROW_W {
        return -1;
    }
    t.tabs.iter().position(|tab| tab.rect.contains(x, y)).map_or(-1, |i| i as i32)
}

/// Select a tab as the user does: TCN_SELCHANGING (the parent may say
/// no), then TCN_SELCHANGE.
fn select_by_user(h: u32, i: i32) {
    let Some(t) = st(h) else { return };
    if i < 0 || i as usize >= t.tabs.len() || i == t.cur {
        return;
    }
    if notify(h, TCN_SELCHANGING) != 0 {
        return;
    }
    let Some(t) = st(h) else { return };
    t.cur = i;
    t.focus = i;
    layout(h);
    invalidate(h);
    notify(h, TCN_SELCHANGE);
}

fn draw_tab(hdc: u32, h: u32, t: &TabCtl, i: usize, s: u32) {
    let tab = &t.tabs[i];
    let sel = i as i32 == t.cur;
    let mut r = tab.rect;
    let buttons = s & TCS_BUTTONS != 0;
    let bottom = s & TCS_BOTTOM != 0;
    if buttons {
        if sel || tab.state & 1 != 0 {
            fill(hdc, &r, COLOR_BTNHIGHLIGHT);
            unsafe { DrawEdge(hdc, &mut r, EDGE_SUNKEN, BF_RECT) };
        } else if s & TCS_FLATBUTTONS == 0 {
            unsafe { DrawEdge(hdc, &mut r, EDGE_RAISED, BF_RECT) };
        }
    } else {
        if sel {
            r = Rect::new(r.l - 2, if bottom { r.t } else { r.t - 2 }, r.r + 2, if bottom { r.b + 2 } else { r.b + 1 });
        } else if bottom {
            r.b -= 2;
        } else {
            r.t += 2;
        }
        fill(hdc, &r, COLOR_BTNFACE);
        let hl = unsafe { CreatePen(0, 1, sys(COLOR_BTNHIGHLIGHT)) };
        let sh = unsafe { CreatePen(0, 1, sys(COLOR_BTNSHADOW)) };
        let dk = unsafe { CreatePen(0, 1, sys(COLOR_3DDKSHADOW)) };
        unsafe {
            let old = SelectObject(hdc, hl);
            if bottom {
                MoveToEx(hdc, r.l, r.t, core::ptr::null_mut());
                LineTo(hdc, r.l, r.b - 2);
                SelectObject(hdc, dk);
                MoveToEx(hdc, r.l + 1, r.b - 1, core::ptr::null_mut());
                LineTo(hdc, r.r - 2, r.b - 1);
                LineTo(hdc, r.r - 1, r.b - 2);
                LineTo(hdc, r.r - 1, r.t - 1);
                SelectObject(hdc, sh);
                MoveToEx(hdc, r.l + 1, r.b - 2, core::ptr::null_mut());
                LineTo(hdc, r.r - 2, r.b - 2);
                LineTo(hdc, r.r - 2, r.t - 1);
            } else {
                MoveToEx(hdc, r.l, r.b - 1, core::ptr::null_mut());
                LineTo(hdc, r.l, r.t + 2);
                LineTo(hdc, r.l + 2, r.t);
                LineTo(hdc, r.r - 2, r.t);
                SelectObject(hdc, dk);
                MoveToEx(hdc, r.r - 2, r.t + 1, core::ptr::null_mut());
                LineTo(hdc, r.r - 1, r.t + 2);
                LineTo(hdc, r.r - 1, r.b);
                SelectObject(hdc, sh);
                MoveToEx(hdc, r.r - 2, r.t + 2, core::ptr::null_mut());
                LineTo(hdc, r.r - 2, r.b);
            }
            SelectObject(hdc, old);
            DeleteObject(hl);
            DeleteObject(sh);
            DeleteObject(dk);
        }
    }
    if s & TCS_OWNERDRAWFIXED != 0 {
        let id = unsafe { GetWindowLongW(h, GWL_ID) };
        let mut data = [0u8; W];
        for (d, x) in data.iter_mut().zip(&tab.extra) {
            *d = *x;
        }
        let dis = draw_item(ODT_TAB, id, i as u32, sel as u32, h, hdc, &tab.rect, usize::from_le_bytes(data));
        let parent = unsafe { GetParent(h) };
        unsafe { SendMessageW(parent, WM_DRAWITEM, id as usize, dis.ptr()) };
        return;
    }
    // The image and the text, centred.
    let inner = Rect::new(r.l + t.pad.0, r.t + 1, r.r - t.pad.0, r.b - if sel && !buttons { 1 } else { 0 });
    let iw = if tab.image >= 0 && t.himl != 0 { image_width(t) } else { 0 };
    let tw = label_width(hdc, &tab.text);
    let mut x = inner.l + ((inner.w() - iw - tw) / 2).max(0);
    if iw > 0 {
        let (mut cx, mut cy) = (0, 0);
        unsafe { crate::imagelist::ImageList_GetIconSize(t.himl, &mut cx, &mut cy) };
        crate::imagelist::ImageList_Draw(t.himl, tab.image, hdc, x, inner.t + (inner.h() - cy) / 2, 1);
        x += iw;
    }
    let enabled = unsafe { IsWindowEnabled(h) } != 0;
    let tr = Rect::new(x, inner.t, inner.r.max(x + tw), inner.b);
    draw_text(hdc, &tab.text, &tr, DT_LEFT | DT_VCENTER | DT_SINGLELINE, sys(if enabled { COLOR_BTNTEXT } else { COLOR_GRAYTEXT }));
    if sel && unsafe { GetFocus() } == h {
        let fr = Rect::new(x - 2, inner.t + 1, x + tw + 2, inner.b - 1);
        unsafe { DrawFocusRect(hdc, &fr) };
    }
}

fn on_paint(h: u32) {
    let s = style(h);
    let c = client(h);
    let Some(t) = st(h) else { return };
    paint(h, t.font, |hdc| {
        fill(hdc, &c, COLOR_BTNFACE);
        if s & TCS_BUTTONS == 0 {
            // The display area's frame: the display rectangle and its
            // border.
            let mut d = c;
            adjust(h, &mut d, false);
            let mut body = Rect::new(c.l, d.t - 4, c.r, d.b + 4);
            unsafe { DrawEdge(hdc, &mut body, EDGE_RAISED, BF_RECT | BF_SOFT) };
        }
        let save = unsafe { SaveDC(hdc) };
        if t.scroll {
            unsafe { IntersectClipRect(hdc, c.l, c.t, c.r - 2 * ARROW_W, c.b) };
        }
        // The selected tab last: it overlaps its neighbours.
        for i in 0..t.tabs.len() {
            if i as i32 != t.cur && t.tabs[i].rect.l > -1000 {
                draw_tab(hdc, h, t, i, s);
            }
        }
        if t.cur >= 0 && (t.cur as usize) < t.tabs.len() && t.tabs[t.cur as usize].rect.l > -1000 {
            draw_tab(hdc, h, t, t.cur as usize, s);
        }
        unsafe { RestoreDC(hdc, save) };
        if t.scroll {
            let th = row_height(h, t);
            let y = if s & TCS_BOTTOM != 0 { c.b - th } else { 0 };
            for (k, kind) in [(2, 2u32), (1, 3u32)] {
                // DFCS_SCROLLLEFT (2), DFCS_SCROLLRIGHT (3)
                let mut ar = Rect::new(c.r - k * ARROW_W, y, c.r - (k - 1) * ARROW_W, y + th.min(ARROW_W + 2));
                unsafe { DrawFrameControl(hdc, &mut ar, 3, kind) };
            }
        }
    });
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2CctlTabProc(h: u32, m: u32, w: usize, l: usize) -> usize {
    match m {
        WM_NCCREATE => {
            set_state(h, TabCtl {
                tabs: Vec::new(),
                cur: -1,
                focus: -1,
                himl: 0,
                font: 0,
                extra: 4,
                size: (0, 0),
                pad: (6, 3),
                min_w: 0,
                rows: 1,
                first: 0,
                scroll: false,
                ext: 0,
                unicode: false,
            });
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        WM_NCDESTROY => {
            drop_state::<TabCtl>(h);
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
        WM_SIZE | WM_STYLECHANGED => {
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
        WM_SETFOCUS | WM_KILLFOCUS => {
            invalidate(h);
            notify(h, if m == WM_SETFOCUS { NM_SETFOCUS } else { NM_KILLFOCUS });
            0
        }
        WM_GETDLGCODE => 1, // DLGC_WANTARROWS
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let (x, y) = (lo(l), hi(l));
            let c = client(h);
            if t.scroll && x >= c.r - 2 * ARROW_W {
                if x < c.r - ARROW_W {
                    t.first = t.first.saturating_sub(1);
                } else if t.first + 1 < t.tabs.len() {
                    t.first += 1;
                }
                layout(h);
                invalidate(h);
                return 0;
            }
            let i = hit(h, x, y);
            if style(h) & TCS_FOCUSNEVER == 0 {
                unsafe { SetFocus(h) };
            }
            if i >= 0 {
                select_by_user(h, i);
            }
            notify(h, NM_CLICK);
            0
        }
        WM_RBUTTONUP => {
            notify(h, NM_RCLICK);
            unsafe { DefWindowProcW(h, m, w, l) }
        }
        WM_KEYDOWN => {
            let n = t.tabs.len() as i32;
            let i = match w {
                0x25 | 0x26 => t.cur - 1,
                0x27 | 0x28 => t.cur + 1,
                0x24 => 0,
                0x23 => n - 1,
                _ => return unsafe { DefWindowProcW(h, m, w, l) },
            };
            if (0..n).contains(&i) {
                select_by_user(h, i);
                if let Some(t) = st(h) {
                    if t.scroll && (i as usize) < t.first {
                        t.first = i as usize;
                        layout(h);
                    }
                }
            }
            0
        }
        TCM_GETIMAGELIST => crate::handle(t.himl),
        TCM_SETIMAGELIST => {
            let old = core::mem::replace(&mut t.himl, l as u32);
            layout(h);
            invalidate(h);
            crate::handle(old)
        }
        TCM_GETITEMCOUNT => crate::handle(t.tabs.len() as u32),
        TCM_INSERTITEMA | TCM_INSERTITEMW => {
            if l == 0 {
                return crate::handle(u32::MAX);
            }
            let mut tab = Tab { text: Vec::new(), image: -1, extra: alloc::vec![0; t.extra], state: 0, rect: Rect::default() };
            read_item(l, m == TCM_INSERTITEMW, t.extra, &mut tab);
            let i = (w as usize).min(t.tabs.len());
            t.tabs.insert(i, tab);
            if t.cur < 0 {
                t.cur = 0;
            } else if i as i32 <= t.cur {
                t.cur += 1;
            }
            layout(h);
            invalidate(h);
            crate::handle(i as u32)
        }
        TCM_SETITEMA | TCM_SETITEMW => {
            let extra = t.extra;
            let Some(tab) = t.tabs.get_mut(w as usize) else { return 0 };
            read_item(l, m == TCM_SETITEMW, extra, tab);
            layout(h);
            invalidate(h);
            1
        }
        TCM_GETITEMA | TCM_GETITEMW => {
            let Some(tab) = t.tabs.get(w as usize) else { return 0 };
            write_item(l, m == TCM_GETITEMW, tab);
            1
        }
        TCM_DELETEITEM => {
            if w as usize >= t.tabs.len() {
                return 0;
            }
            t.tabs.remove(w as usize);
            if t.cur == w as i32 {
                t.cur = if t.tabs.is_empty() { -1 } else { (w as i32).min(t.tabs.len() as i32 - 1) };
            } else if t.cur > w as i32 {
                t.cur -= 1;
            }
            t.focus = t.cur;
            layout(h);
            invalidate(h);
            1
        }
        TCM_DELETEALLITEMS => {
            t.tabs.clear();
            t.cur = -1;
            t.focus = -1;
            t.first = 0;
            layout(h);
            invalidate(h);
            1
        }
        TCM_GETITEMRECT => {
            let Some(tab) = t.tabs.get(w as usize) else { return 0 };
            tab.rect.write(l);
            1
        }
        TCM_GETCURSEL => crate::handle(t.cur as u32),
        TCM_SETCURSEL => {
            let old = t.cur;
            if (w as usize) < t.tabs.len() {
                t.cur = w as i32;
                t.focus = w as i32;
                if t.scroll && (w as usize) < t.first {
                    t.first = w as usize;
                }
                layout(h);
                invalidate(h);
            } else {
                return crate::handle(u32::MAX);
            }
            crate::handle(old as u32)
        }
        TCM_GETCURFOCUS => crate::handle(t.focus as u32),
        TCM_SETCURFOCUS => {
            select_by_user(h, w as i32);
            0
        }
        TCM_HITTEST => {
            if l == 0 {
                return crate::handle(u32::MAX);
            }
            let (x, y) = (rd32(l, 0) as i32, rd32(l, 4) as i32);
            let i = hit(h, x, y);
            wr32(l, 8, if i < 0 { 1 } else { 6 });
            crate::handle(i as u32)
        }
        TCM_SETITEMEXTRA => {
            if !t.tabs.is_empty() {
                return 0;
            }
            t.extra = w as usize;
            1
        }
        TCM_ADJUSTRECT => {
            if let Some(mut r) = Rect::read(l) {
                adjust(h, &mut r, w != 0);
                r.write(l);
            }
            0
        }
        TCM_SETITEMSIZE => {
            let old = core::mem::replace(&mut t.size, (lo(l), hi(l)));
            layout(h);
            invalidate(h);
            crate::handle((old.0 as u32 & 0xffff) | (old.1 as u32) << 16)
        }
        TCM_REMOVEIMAGE => {
            for tab in t.tabs.iter_mut() {
                if tab.image == w as i32 {
                    tab.image = -1;
                } else if tab.image > w as i32 {
                    tab.image -= 1;
                }
            }
            invalidate(h);
            0
        }
        TCM_SETPADDING => {
            t.pad = (lo(l), hi(l));
            layout(h);
            invalidate(h);
            0
        }
        TCM_GETROWCOUNT => crate::handle(t.rows as u32),
        TCM_GETTOOLTIPS | TCM_SETTOOLTIPS => 0,
        TCM_SETMINTABWIDTH => {
            let old = t.min_w;
            t.min_w = if (w as i32) < 0 { 0 } else { w as i32 };
            layout(h);
            crate::handle(old as u32)
        }
        TCM_DESELECTALL => {
            for (i, tab) in t.tabs.iter_mut().enumerate() {
                if w == 0 || i as i32 != t.cur {
                    tab.state &= !1;
                }
            }
            invalidate(h);
            0
        }
        TCM_HIGHLIGHTITEM => {
            let Some(tab) = t.tabs.get_mut(w as usize) else { return 0 };
            if l & 0xffff != 0 {
                tab.state |= 2;
            } else {
                tab.state &= !2;
            }
            invalidate(h);
            1
        }
        TCM_SETEXTENDEDSTYLE => {
            let old = t.ext;
            t.ext = if w == 0 { l as u32 } else { (t.ext & (!w) as u32) | ((l & w)) as u32 };
            crate::handle(old)
        }
        TCM_GETEXTENDEDSTYLE => crate::handle(t.ext),
        CCM_SETUNICODEFORMAT => crate::handle(core::mem::replace(&mut t.unicode, w != 0) as u32),
        CCM_GETUNICODEFORMAT => crate::handle(t.unicode as u32),
        _ => unsafe { DefWindowProcW(h, m, w, l) },
    }
}
