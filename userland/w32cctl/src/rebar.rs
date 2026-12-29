//! The rebar (ReBarWindow32, REBARCLASSNAME): rows of bands, each with
//! an optional gripper, image and title, and a child window (a toolbar,
//! a combo box...) that the rebar sizes and places.
//!
//! Bands go left to right; a band starts a new row with RBBS_BREAK or
//! when it does not fit. In a row the last band takes what is left over,
//! and when the row is too narrow bands give up width from the right,
//! down to their minimum (header plus cxMinChild). Rows are as tall as
//! their tallest band (RBS_VARHEIGHT), else all rows are as tall as the
//! tallest band. Dragging a band's gripper moves the boundary with the
//! band before it; a click on it without dragging maximizes the band (or
//! minimizes it when it is maximized already). Unless CCS_NORESIZE, the
//! rebar sizes itself to its rows (and, unless CCS_NOPARENTALIGN, spans
//! the top of its parent), telling the parent with RBN_HEIGHTCHANGE.
//! CCS_VERT is laid out as a horizontal rebar with x and y exchanged: a
//! band's length goes down, its header (with horizontal text) is at its
//! top, and the rows are columns. All the rectangles kept here are the
//! horizontal ones; `flip` gives the window's.

use alloc::vec::Vec;

use crate::ctl::*;
use crate::win::*;

const RB_INSERTBANDA: u32 = 0x401;
const RB_DELETEBAND: u32 = 0x402;
const RB_GETBARINFO: u32 = 0x403;
const RB_SETBARINFO: u32 = 0x404;
const RB_GETBANDINFO_OLD: u32 = 0x405;
const RB_SETBANDINFOA: u32 = 0x406;
const RB_SETPARENT: u32 = 0x407;
const RB_HITTEST: u32 = 0x408;
const RB_GETRECT: u32 = 0x409;
const RB_INSERTBANDW: u32 = 0x40a;
const RB_SETBANDINFOW: u32 = 0x40b;
const RB_GETBANDCOUNT: u32 = 0x40c;
const RB_GETROWCOUNT: u32 = 0x40d;
const RB_GETROWHEIGHT: u32 = 0x40e;
const RB_IDTOINDEX: u32 = 0x410;
const RB_GETTOOLTIPS: u32 = 0x411;
const RB_SETTOOLTIPS: u32 = 0x412;
const RB_SETBKCOLOR: u32 = 0x413;
const RB_GETBKCOLOR: u32 = 0x414;
const RB_SETTEXTCOLOR: u32 = 0x415;
const RB_GETTEXTCOLOR: u32 = 0x416;
const RB_SIZETORECT: u32 = 0x417;
const RB_BEGINDRAG: u32 = 0x418;
const RB_ENDDRAG: u32 = 0x419;
const RB_DRAGMOVE: u32 = 0x41a;
const RB_GETBARHEIGHT: u32 = 0x41b;
const RB_GETBANDINFOW: u32 = 0x41c;
const RB_GETBANDINFOA: u32 = 0x41d;
const RB_MINIMIZEBAND: u32 = 0x41e;
const RB_MAXIMIZEBAND: u32 = 0x41f;
const RB_GETBANDBORDERS: u32 = 0x422;
const RB_SHOWBAND: u32 = 0x423;
const RB_SETPALETTE: u32 = 0x425;
const RB_GETPALETTE: u32 = 0x426;
const RB_MOVEBAND: u32 = 0x427;
const RB_GETBANDMARGINS: u32 = 0x428;
const RB_SETEXTENDEDSTYLE: u32 = 0x429;
const RB_GETEXTENDEDSTYLE: u32 = 0x42a;
const RB_PUSHCHEVRON: u32 = 0x42b;
const CCM_SETUNICODEFORMAT: u32 = 0x2005;
const CCM_GETUNICODEFORMAT: u32 = 0x2006;
const CCM_SETVERSION: u32 = 0x2007;
const CCM_GETVERSION: u32 = 0x2008;

const RBIM_IMAGELIST: u32 = 1;

const RBBIM_STYLE: u32 = 0x1;
const RBBIM_COLORS: u32 = 0x2;
const RBBIM_TEXT: u32 = 0x4;
const RBBIM_IMAGE: u32 = 0x8;
const RBBIM_CHILD: u32 = 0x10;
const RBBIM_CHILDSIZE: u32 = 0x20;
const RBBIM_SIZE: u32 = 0x40;
const RBBIM_BACKGROUND: u32 = 0x80;
const RBBIM_ID: u32 = 0x100;
const RBBIM_IDEALSIZE: u32 = 0x200;
const RBBIM_LPARAM: u32 = 0x400;
const RBBIM_HEADERSIZE: u32 = 0x800;

const RBBS_BREAK: u32 = 0x1;
const RBBS_FIXEDSIZE: u32 = 0x2;
const RBBS_CHILDEDGE: u32 = 0x4;
const RBBS_HIDDEN: u32 = 0x8;
const RBBS_FIXEDBMP: u32 = 0x20;
const RBBS_VARIABLEHEIGHT: u32 = 0x40;
const RBBS_GRIPPERALWAYS: u32 = 0x80;
const RBBS_NOGRIPPER: u32 = 0x100;
const RBBS_HIDETITLE: u32 = 0x400;

const RBS_VARHEIGHT: u32 = 0x200;
const RBS_BANDBORDERS: u32 = 0x400;
const RBS_FIXEDORDER: u32 = 0x800;
const RBS_DBLCLKTOGGLE: u32 = 0x8000;
const CCS_NORESIZE: u32 = 0x4;
const CCS_NOPARENTALIGN: u32 = 0x8;
const CCS_VERT: u32 = 0x80;

const NM_CUSTOMDRAW: i32 = -12;
const CDDS_PREPAINT: u32 = 1;
const CDDS_POSTPAINT: u32 = 2;
const CDDS_ITEMPREPAINT: u32 = 0x10001;
const CDDS_ITEMPOSTPAINT: u32 = 0x10002;
const CDRF_SKIPDEFAULT: u32 = 4;
const CDRF_NOTIFYPOSTPAINT: u32 = 0x10;
const CDRF_NOTIFYITEMDRAW: u32 = 0x20;

const RBHT_NOWHERE: u32 = 1;
const RBHT_CAPTION: u32 = 2;
const RBHT_CLIENT: u32 = 3;
const RBHT_GRABBER: u32 = 4;

const RBN_HEIGHTCHANGE: i32 = -831;
const RBN_LAYOUTCHANGED: i32 = -833;
const RBN_BEGINDRAG: i32 = -835;
const RBN_ENDDRAG: i32 = -836;
const RBN_DELETINGBAND: i32 = -837;
const RBN_DELETEDBAND: i32 = -838;
const RBN_CHILDSIZE: i32 = -839;
const NM_RELEASEDCAPTURE: i32 = -16;

const CLR_DEFAULT: u32 = 0xff00_0000;
const WM_SETCURSOR: u32 = 0x20;
const WM_DRAWITEM: u32 = 0x2b;
const WM_MEASUREITEM: u32 = 0x2c;

/// The gripper's part of a band's header: space, the 3-pel grip, space.
const GRIP_PRE: i32 = 2;
const GRIP_W: i32 = 3;
const GRIP_POST: i32 = 4;
/// The space before a header with no gripper, and above and below the
/// gripper.
const MARGIN: i32 = 2;
/// A band border (RBS_BANDBORDERS): an etched line.
const BORDER: i32 = 2;

#[derive(Clone, Default)]
struct Band {
    style: u32,
    fore: u32,
    back: u32,
    text: Vec<u16>,
    image: i32,
    child: u32,
    /// The child's parent before the band took it.
    prev_parent: u32,
    cx_min_child: i32,
    cy_min_child: i32,
    /// The band's length as asked for (with its header).
    cx: i32,
    bmp: u32,
    id: u32,
    cy_child: i32,
    cy_max_child: i32,
    cy_integral: i32,
    cx_ideal: i32,
    lparam: usize,
    /// RBBIM_HEADERSIZE: the header's width (else measured).
    cx_header: Option<i32>,
    // Laid out:
    rect: Rect,
    header: i32,
    row: usize,
    grip: bool,
}

struct Rebar {
    bands: Vec<Band>,
    iml: u32,
    bk: u32,
    text: u32,
    font: u32,
    /// The rows' top and bottom.
    rows: Vec<(i32, i32)>,
    height: i32,
    notify: Option<u32>,
    tooltips: u32,
    in_layout: bool,
    /// Dragging band `.0`'s gripper: the x it was grabbed at, and whether
    /// it has moved.
    drag: Option<(usize, i32, bool)>,
    ex_style: u32,
    version: u32,
    /// The bar height the parent last heard of (RBN_HEIGHTCHANGE).
    told: Option<i32>,
}

fn st(h: u32) -> Option<&'static mut Rebar> {
    state::<Rebar>(h)
}

fn vertical(h: u32) -> bool {
    style(h) & CCS_VERT != 0
}

/// A rectangle between the layout's coordinates and the window's.
fn flip(v: bool, r: Rect) -> Rect {
    if v { Rect::new(r.t, r.l, r.b, r.r) } else { r }
}

fn flip_pt(v: bool, x: i32, y: i32) -> (i32, i32) {
    if v { (y, x) } else { (x, y) }
}

fn visible(b: &Band) -> bool {
    b.style & RBBS_HIDDEN == 0
}

fn target(h: u32, t: &Rebar) -> u32 {
    t.notify.unwrap_or_else(|| unsafe { GetParent(h) })
}

fn notify_to(h: u32, code: i32, extra: &[u8]) -> (usize, Vec<u8>) {
    let to = st(h).map_or(0, |t| target(h, t));
    let id = unsafe { GetWindowLongW(h, GWL_ID) };
    let mut b = alloc::vec![0u8; NMHDR + extra.len()];
    let p = b.as_mut_ptr() as usize;
    wrw(p, 0, crate::handle(h));
    wrw(p, W, id as usize);
    wr32(p, 2 * W, code as u32);
    b[NMHDR..].copy_from_slice(extra);
    if to == 0 {
        return (0, b);
    }
    let r = unsafe { SendMessageW(to, WM_NOTIFY, id as usize, p) };
    (r, b)
}

/// NMREBAR: dwMask (RBNM_ID | RBNM_STYLE | RBNM_LPARAM), uBand, fStyle,
/// wID, lParam.
fn nm_rebar(h: u32, code: i32, i: usize) -> u32 {
    let Some(t) = st(h) else { return 0 };
    let Some(b) = t.bands.get(i) else { return 0 };
    let e = Fields::new().d(7).d(i as u32).d(b.style).d(b.id).w(b.lparam);
    (notify_to(h, code, &e).0) as u32
}

fn image_size(t: &Rebar) -> (i32, i32) {
    if t.iml == 0 {
        return (0, 0);
    }
    let (mut cx, mut cy) = (0, 0);
    unsafe { crate::imagelist::ImageList_GetIconSize(t.iml, &mut cx, &mut cy) };
    (cx, cy)
}

fn shows_text(b: &Band) -> bool {
    !b.text.is_empty() && b.style & RBBS_HIDETITLE == 0
}

/// The band's header width (gripper, image, title), and whether it has a
/// gripper.
fn header(h: u32, t: &Rebar, i: usize, nvisible: usize) -> (i32, bool) {
    let b = &t.bands[i];
    let grip = b.style & RBBS_GRIPPERALWAYS != 0 || (b.style & (RBBS_NOGRIPPER | RBBS_FIXEDSIZE) == 0 && nvisible > 1);
    if let Some(w) = b.cx_header {
        return (w, grip);
    }
    let mut w = if grip { GRIP_PRE + GRIP_W + GRIP_POST } else { MARGIN };
    if vertical(h) {
        // The image and the title side by side.
        let img = if b.image >= 0 { image_size(t).1 } else { 0 };
        let txt = if shows_text(b) { font_height(h, t.font) } else { 0 };
        let m = img.max(txt);
        return (if m > 0 { w + m + 4 } else { w }, grip);
    }
    if b.image >= 0 && t.iml != 0 {
        w += image_size(t).0 + 3;
    }
    if shows_text(b) {
        let d = FontDc::new(h, t.font);
        w += label_width(d.hdc, &b.text) + 4;
    }
    (w, grip)
}

/// The least height (a vertical bar's width) a band's header needs.
fn header_cross(h: u32, t: &Rebar, b: &Band, text_h: i32) -> i32 {
    let (iw, ih) = if b.image >= 0 { image_size(t) } else { (0, 0) };
    if !vertical(h) {
        return ih.max(if shows_text(b) { text_h } else { 0 });
    }
    let tw = if shows_text(b) { label_width(FontDc::new(h, t.font).hdc, &b.text) + 2 * MARGIN } else { 0 };
    iw + tw
}

/// The height of a band's child (and so of the band, with margins).
fn band_height(h: u32, t: &Rebar, b: &Band, text_h: i32) -> i32 {
    let mut c = b.cy_min_child;
    if b.style & RBBS_VARIABLEHEIGHT != 0 && b.cy_child > 0 {
        c = b.cy_child.max(b.cy_min_child);
        if b.cy_max_child > 0 {
            c = c.min(b.cy_max_child);
        }
    }
    let edge = if b.style & RBBS_CHILDEDGE != 0 { 2 } else { 0 };
    // As Windows': only RBBS_CHILDEDGE puts space above and below the
    // child (VCL's TCoolBar sizes itself to its children alone).
    (c + 2 * edge).max(header_cross(h, t, b, text_h))
}

fn child_height(b: &Band) -> i32 {
    if b.style & RBBS_VARIABLEHEIGHT != 0 && b.cy_child > 0 {
        let c = b.cy_child.max(b.cy_min_child);
        if b.cy_max_child > 0 { c.min(b.cy_max_child) } else { c }
    } else {
        b.cy_min_child
    }
}

/// Lay the bands out in rows; place their children. Returns the height.
fn layout(h: u32) -> i32 {
    let Some(t) = st(h) else { return 0 };
    if t.in_layout {
        return t.height;
    }
    t.in_layout = true;
    let s = style(h);
    let v = s & CCS_VERT != 0;
    let width = flip(v, client(h)).w().max(0);
    let borders = s & RBS_BANDBORDERS != 0;
    let text_h = font_height(h, t.font);
    let nvisible = t.bands.iter().filter(|b| visible(b)).count();
    // Headers and minimum widths.
    for i in 0..t.bands.len() {
        let (hd, grip) = header(h, t, i, nvisible);
        let b = &mut t.bands[i];
        b.header = hd;
        b.grip = grip;
    }
    // Rows: (indices of the bands in the row).
    let mut rows: Vec<Vec<usize>> = Vec::new();
    let mut x = 0;
    for i in 0..t.bands.len() {
        let b = &t.bands[i];
        if !visible(b) {
            continue;
        }
        let min = b.header + b.cx_min_child;
        let want = b.cx.max(min);
        let sep = if borders && x > 0 { BORDER } else { 0 };
        let new_row = rows.is_empty() || (b.style & RBBS_BREAK != 0) || (x > 0 && x + sep + min > width);
        if new_row {
            rows.push(Vec::new());
            x = 0;
        }
        let sep = if borders && x > 0 { BORDER } else { 0 };
        x += sep + want;
        rows.last_mut().unwrap().push(i);
    }
    // Row heights.
    let mut heights: Vec<i32> = rows.iter().map(|r| r.iter().map(|&i| band_height(h, t, &t.bands[i], text_h)).max().unwrap_or(0)).collect();
    if s & RBS_VARHEIGHT == 0 {
        let m = heights.iter().copied().max().unwrap_or(0);
        heights.iter_mut().for_each(|x| *x = m);
    }
    // Widths within each row.
    t.rows.clear();
    let mut y = 0;
    for (k, row) in rows.iter().enumerate() {
        if k > 0 && borders {
            y += BORDER;
        }
        let rh = heights[k];
        let seps = if borders { BORDER * (row.len() as i32 - 1).max(0) } else { 0 };
        let mut w: Vec<i32> = row.iter().map(|&i| t.bands[i].cx.max(t.bands[i].header + t.bands[i].cx_min_child)).collect();
        let total: i32 = w.iter().sum::<i32>() + seps;
        if total < width {
            if let Some(last) = w.last_mut() {
                *last += width - total;
            }
        } else if total > width {
            let mut over = total - width;
            for (j, &i) in row.iter().enumerate().rev() {
                let min = t.bands[i].header + t.bands[i].cx_min_child;
                let give = (w[j] - min).max(0).min(over);
                w[j] -= give;
                over -= give;
                if over == 0 {
                    break;
                }
            }
        }
        let mut x = 0;
        for (j, &i) in row.iter().enumerate() {
            if j > 0 && borders {
                x += BORDER;
            }
            let b = &mut t.bands[i];
            b.rect = Rect::new(x, y, x + w[j], y + rh);
            b.row = k;
            x += w[j];
        }
        t.rows.push((y, y + rh));
        y += rh;
    }
    t.height = y;
    // The children.
    for i in 0..t.bands.len() {
        let b = t.bands[i].clone();
        if b.child == 0 {
            continue;
        }
        if !visible(&b) {
            unsafe { ShowWindow(b.child, 0) };
            continue;
        }
        let edge = if b.style & RBBS_CHILDEDGE != 0 { 2 } else { 0 };
        let ch = child_height(&b);
        let l = b.rect.l + b.header + edge;
        let r = (b.rect.r - edge).max(l);
        let top = b.rect.t + (b.rect.h() - ch) / 2;
        let mut rc = Rect::new(l, top, r, top + ch);
        // RBN_CHILDSIZE: uBand, wID, rcChild, rcBand; the parent may
        // change rcChild.
        rc = flip(v, rc);
        let br = flip(v, b.rect);
        let mut e = Vec::new();
        for x in [i as u32, b.id] {
            e.extend_from_slice(&x.to_le_bytes());
        }
        for x in [rc.l, rc.t, rc.r, rc.b, br.l, br.t, br.r, br.b] {
            e.extend_from_slice(&x.to_le_bytes());
        }
        let (_, out) = notify_to(h, RBN_CHILDSIZE, &e);
        let rd = |k: usize| rd32(out.as_ptr() as usize, NMHDR + 8 + 4 * k) as i32;
        rc = Rect::new(rd(0), rd(1), rd(2), rd(3));
        unsafe { SetWindowPos(b.child, 0, rc.l, rc.t, rc.w().max(0), rc.h().max(0), 0x54) }; // SWP_NOZORDER | SWP_NOACTIVATE | SWP_SHOWWINDOW
    }
    let Some(t) = st(h) else { return 0 };
    t.in_layout = false;
    invalidate(h);
    t.height
}

/// Lay out, then (unless CCS_NORESIZE) fit the window to the rows;
/// RBN_HEIGHTCHANGE when the bar's height changed.
fn relayout(h: u32) {
    if st(h).is_none_or(|t| t.in_layout) {
        return;
    }
    let mut height = layout(h);
    let s = style(h);
    if s & CCS_NORESIZE == 0 {
        let parent = unsafe { GetParent(h) };
        if s & CCS_NOPARENTALIGN == 0 && parent != 0 {
            let pc = client(parent);
            if s & CCS_VERT != 0 {
                let x = if s & 3 == 3 { pc.r - height } else { 0 }; // CCS_RIGHT
                unsafe { SetWindowPos(h, 0, x, 0, height, pc.b, 0x14) };
                height = layout(h);
                return tell_height(h, height);
            }
            let y = if s & 3 == 3 { pc.b - height } else { 0 }; // CCS_BOTTOM
            unsafe { SetWindowPos(h, 0, 0, y, pc.r, height, 0x14) };
        } else {
            let mut wr = Rect::default();
            unsafe { GetWindowRect(h, &mut wr) };
            let (cx, cy) = if s & CCS_VERT != 0 { (height, wr.h()) } else { (wr.w(), height) };
            unsafe { SetWindowPos(h, 0, 0, 0, cx, cy, 0x16) }; // SWP_NOMOVE
        }
        // A new width may make other rows.
        height = layout(h);
    }
    tell_height(h, height);
}

fn tell_height(h: u32, height: i32) {
    let Some(t) = st(h) else { return };
    if t.told != Some(height) {
        let first = t.told.is_none();
        t.told = Some(height);
        if !first || height != 0 {
            notify_to(h, RBN_HEIGHTCHANGE, &[]);
        }
    }
}

// ---- REBARBANDINFO ----

/// Read the fields `fMask` names from a REBARBANDINFO into `b`.
fn read_band(p: usize, b: &mut Band, wide: bool) -> Option<u32> {
    let size = rd32(p, 0);
    let mask = rd32(p, 4);
    let has = |off: usize| size as usize >= off + 4;
    if mask & RBBIM_STYLE != 0 {
        b.style = rd32(p, 8);
    }
    if mask & RBBIM_COLORS != 0 {
        b.fore = rd32(p, 12);
        b.back = rd32(p, 16);
    }
    if mask & RBBIM_TEXT != 0 {
        b.text = text_arg(rdw(p, at(20, 24)), wide).unwrap_or_default();
    }
    if mask & RBBIM_IMAGE != 0 {
        b.image = rd32(p, at(28, 36)) as i32;
    }
    if mask & RBBIM_CHILD != 0 {
        b.child = rd32(p, at(32, 40));
    }
    if mask & RBBIM_CHILDSIZE != 0 {
        b.cx_min_child = rd32(p, at(36, 48)) as i32;
        b.cy_min_child = rd32(p, at(40, 52)) as i32;
        if has(at(64, 84)) {
            b.cy_child = rd32(p, at(56, 76)) as i32;
            b.cy_max_child = rd32(p, at(60, 80)) as i32;
            b.cy_integral = rd32(p, at(64, 84)) as i32;
        }
    }
    if mask & RBBIM_SIZE != 0 {
        b.cx = rd32(p, at(44, 56)) as i32;
    }
    if mask & RBBIM_BACKGROUND != 0 {
        b.bmp = rd32(p, at(48, 64));
    }
    if mask & RBBIM_ID != 0 {
        b.id = rd32(p, at(52, 72));
    }
    if mask & RBBIM_IDEALSIZE != 0 && has(at(68, 88)) {
        b.cx_ideal = rd32(p, at(68, 88)) as i32;
    }
    if mask & RBBIM_LPARAM != 0 && has(at(72, 96)) {
        b.lparam = rdw(p, at(72, 96));
    }
    if mask & RBBIM_HEADERSIZE != 0 && has(at(76, 104)) {
        b.cx_header = Some(rd32(p, at(76, 104)) as i32);
    }
    Some(mask)
}

fn write_band(p: usize, b: &Band, wide: bool) {
    let size = rd32(p, 0);
    let mask = rd32(p, 4);
    let has = |off: usize| size as usize >= off + 4;
    if mask & RBBIM_STYLE != 0 {
        wr32(p, 8, b.style);
    }
    if mask & RBBIM_COLORS != 0 {
        wr32(p, 12, b.fore);
        wr32(p, 16, b.back);
    }
    if mask & RBBIM_TEXT != 0 {
        put_text(&b.text, rdw(p, at(20, 24)), rd32(p, at(24, 32)) as i32, wide);
    }
    if mask & RBBIM_IMAGE != 0 {
        wr32(p, at(28, 36), b.image as u32);
    }
    if mask & RBBIM_CHILD != 0 {
        wrw(p, at(32, 40), crate::handle(b.child));
    }
    if mask & RBBIM_CHILDSIZE != 0 {
        wr32(p, at(36, 48), b.cx_min_child as u32);
        wr32(p, at(40, 52), b.cy_min_child as u32);
        if has(at(64, 84)) {
            wr32(p, at(56, 76), b.cy_child as u32);
            wr32(p, at(60, 80), b.cy_max_child as u32);
            wr32(p, at(64, 84), b.cy_integral as u32);
        }
    }
    if mask & RBBIM_SIZE != 0 {
        wr32(p, at(44, 56), b.cx as u32);
    }
    if mask & RBBIM_BACKGROUND != 0 {
        wrw(p, at(48, 64), crate::handle(b.bmp));
    }
    if mask & RBBIM_ID != 0 {
        wr32(p, at(52, 72), b.id);
    }
    if mask & RBBIM_IDEALSIZE != 0 && has(at(68, 88)) {
        wr32(p, at(68, 88), b.cx_ideal as u32);
    }
    if mask & RBBIM_LPARAM != 0 && has(at(72, 96)) {
        wrw(p, at(72, 96), b.lparam);
    }
    if mask & RBBIM_HEADERSIZE != 0 && has(at(76, 104)) {
        wr32(p, at(76, 104), b.cx_header.unwrap_or(b.header) as u32);
    }
}

/// Take a band's child: it becomes the rebar's child (its old parent is
/// kept to give it back).
fn adopt(h: u32, b: &mut Band, old_child: u32) {
    if old_child != 0 && old_child != b.child {
        release_child(b.prev_parent, old_child);
        b.prev_parent = 0;
    }
    if b.child != 0 && b.child != old_child {
        let p = unsafe { GetParent(b.child) };
        if p != h {
            unsafe { SetParent(b.child, h) };
            b.prev_parent = p;
        } else {
            b.prev_parent = 0;
        }
        // The newest child is on top, as after Windows' SetParent (Access
        // takes the children in z-order for the bands).
        unsafe { SetWindowPos(b.child, 0, 0, 0, 0, 0, 0x13) }; // HWND_TOP, SWP_NOSIZE | SWP_NOMOVE | SWP_NOACTIVATE
    }
}

fn release_child(prev: u32, child: u32) {
    if child != 0 && prev != 0 && unsafe { IsWindow(child) } != 0 {
        unsafe {
            ShowWindow(child, 0);
            SetParent(child, prev);
        }
    }
}

fn insert(h: u32, at: usize, p: usize, wide: bool) -> u32 {
    if p == 0 {
        return 0;
    }
    let mut b = Band { fore: CLR_DEFAULT, back: CLR_DEFAULT, image: -1, ..Default::default() };
    read_band(p, &mut b, wide);
    adopt(h, &mut b, 0);
    let Some(t) = st(h) else { return 0 };
    let i = if at as i32 == -1 || at as usize > t.bands.len() { t.bands.len() } else { at as usize };
    t.bands.insert(i, b);
    relayout(h);
    1
}

fn delete(h: u32, i: usize) -> u32 {
    if st(h).is_none_or(|t| i >= t.bands.len()) {
        return 0;
    }
    nm_rebar(h, RBN_DELETINGBAND, i);
    let Some(t) = st(h) else { return 0 };
    let b = t.bands.remove(i);
    release_child(b.prev_parent, b.child);
    nm_rebar_gone(h, i, &b);
    relayout(h);
    1
}

fn nm_rebar_gone(h: u32, i: usize, b: &Band) {
    let e = Fields::new().d(7).d(i as u32).d(b.style).d(b.id).w(b.lparam);
    notify_to(h, RBN_DELETEDBAND, &e);
}

// ---- Painting ----

/// NM_CUSTOMDRAW for the bar or one of its bands: the parent's answer.
fn custom_draw(h: u32, stage: u32, hdc: u32, r: &Rect, b: Option<&Band>) -> u32 {
    let e = nm_custom_draw(stage, hdc, r, b.map_or(0, |b| b.id as usize), 0, b.map_or(0, |b| b.lparam));
    notify_to(h, NM_CUSTOMDRAW, &e).0 as u32
}

fn on_paint(h: u32) {
    let Some(t) = st(h) else { return };
    let c = client(h);
    let s = style(h);
    let v = s & CCS_VERT != 0;
    let (iw, ih) = image_size(t);
    paint(h, t.font, |hdc| {
        let bk = if t.bk == CLR_DEFAULT { sys(COLOR_BTNFACE) } else { t.bk };
        fill_rgb(hdc, &c, bk);
        let cd = custom_draw(h, CDDS_PREPAINT, hdc, &c, None);
        if cd & CDRF_SKIPDEFAULT != 0 {
            return;
        }
        for (i, b) in t.bands.iter().enumerate() {
            if !visible(b) {
                continue;
            }
            let r = b.rect;
            let wr = flip(v, r);
            if b.back != CLR_DEFAULT && b.back != bk {
                fill_rgb(hdc, &wr, b.back);
            }
            if b.bmp != 0 {
                tile(hdc, b.bmp, &wr, if b.style & RBBS_FIXEDBMP != 0 { (wr.l, wr.t) } else { (0, 0) });
            }
            // (The rectangle is the header's: Access draws a button there.)
            let hd = flip(v, Rect::new(r.l, r.t, r.l + b.header, r.b));
            let icd = if cd & CDRF_NOTIFYITEMDRAW != 0 { custom_draw(h, CDDS_ITEMPREPAINT, hdc, &hd, Some(b)) } else { 0 };
            if icd & CDRF_SKIPDEFAULT == 0 {
                let mut x = r.l;
                if b.grip {
                    let mut g = flip(v, Rect::new(r.l + GRIP_PRE, r.t + MARGIN, r.l + GRIP_PRE + GRIP_W, r.b - MARGIN));
                    unsafe { DrawEdge(hdc, &mut g, BDR_RAISEDINNER, BF_RECT) };
                    x += GRIP_PRE + GRIP_W + GRIP_POST;
                } else {
                    x += MARGIN;
                }
                // What is left of the header, in the window's coordinates.
                let mut hr = flip(v, Rect::new(x, r.t, r.l + b.header, r.b));
                if v {
                    hr.l += MARGIN;
                }
                if b.image >= 0 && t.iml != 0 {
                    crate::imagelist::ImageList_Draw(t.iml, b.image, hdc, hr.l, hr.t + (hr.h() - ih) / 2, 1);
                    hr.l += iw + 3;
                }
                if shows_text(b) {
                    let fg = if b.fore != CLR_DEFAULT { b.fore } else if t.text != CLR_DEFAULT { t.text } else { sys(COLOR_BTNTEXT) };
                    draw_text(hdc, &b.text, &hr, DT_LEFT | DT_VCENTER | DT_SINGLELINE, fg);
                }
            }
            if icd & CDRF_NOTIFYPOSTPAINT != 0 {
                custom_draw(h, CDDS_ITEMPOSTPAINT, hdc, &hd, Some(b));
            }
            if b.style & RBBS_CHILDEDGE != 0 && b.child != 0 {
                let mut e = flip(v, Rect::new(r.l + b.header, r.t + MARGIN, r.r, r.b - MARGIN));
                unsafe { DrawEdge(hdc, &mut e, EDGE_SUNKEN, BF_RECT) };
            }
            if s & RBS_BANDBORDERS != 0 {
                // An etched line after the band (not the row's last), and
                // under the row (not the last row).
                let (after, under) = if v { (BF_TOP, BF_LEFT) } else { (BF_LEFT, BF_TOP) };
                let last_in_row = t.bands.iter().skip(i + 1).find(|n| visible(n)).is_none_or(|n| n.row != b.row);
                if !last_in_row {
                    let mut e = flip(v, Rect::new(r.r, r.t, r.r + BORDER, r.b));
                    unsafe { DrawEdge(hdc, &mut e, EDGE_ETCHED, after) };
                }
                if b.row + 1 < t.rows.len() {
                    let mut e = flip(v, Rect::new(r.l, r.b, r.r + if last_in_row { 0 } else { BORDER }, r.b + BORDER));
                    unsafe { DrawEdge(hdc, &mut e, EDGE_ETCHED, under) };
                }
            }
        }
        if cd & CDRF_NOTIFYPOSTPAINT != 0 {
            custom_draw(h, CDDS_POSTPAINT, hdc, &c, None);
        }
    });
}

/// Tile a bitmap over `r`, its pattern starting at `org`.
fn tile(hdc: u32, bmp: u32, r: &Rect, org: (i32, i32)) {
    let mut bm = [0u8; at(24, 32)];
    if unsafe { GetObjectW(bmp, bm.len() as i32, bm.as_mut_ptr()) } == 0 {
        return;
    }
    let bw = i32::from_le_bytes(bm[4..8].try_into().unwrap());
    let bh = i32::from_le_bytes(bm[8..12].try_into().unwrap());
    if bw <= 0 || bh <= 0 {
        return;
    }
    let mdc = unsafe { CreateCompatibleDC(hdc) };
    let old = unsafe { SelectObject(mdc, bmp) };
    let sx0 = r.l - (r.l - org.0).rem_euclid(bw);
    let sy0 = r.t - (r.t - org.1).rem_euclid(bh);
    let mut y = sy0;
    while y < r.b {
        let mut x = sx0;
        while x < r.r {
            let l = x.max(r.l);
            let t = y.max(r.t);
            let rr = (x + bw).min(r.r);
            let b = (y + bh).min(r.b);
            if rr > l && b > t {
                unsafe { BitBlt(hdc, l, t, rr - l, b - t, mdc, l - x, t - y, 0x00cc_0020) }; // SRCCOPY
            }
            x += bw;
        }
        y += bh;
    }
    unsafe {
        SelectObject(mdc, old);
        DeleteDC(mdc);
    }
}

// ---- Mouse ----

/// The band and part at a point.
fn hit(t: &Rebar, x: i32, y: i32) -> (i32, u32) {
    for (i, b) in t.bands.iter().enumerate() {
        if !visible(b) || !b.rect.contains(x, y) {
            continue;
        }
        let part = if b.grip && x < b.rect.l + GRIP_PRE + GRIP_W + GRIP_POST {
            RBHT_GRABBER
        } else if x < b.rect.l + b.header {
            RBHT_CAPTION
        } else {
            RBHT_CLIENT
        };
        return (i as i32, part);
    }
    (-1, RBHT_NOWHERE)
}

/// The band visible before `i` in its row.
fn prev_in_row(t: &Rebar, i: usize) -> Option<usize> {
    let row = t.bands[i].row;
    (0..i).rev().find(|&k| visible(&t.bands[k]) && t.bands[k].row == row)
}

fn min_width(b: &Band) -> i32 {
    b.header + b.cx_min_child
}

/// Move the boundary before band `i` to `x` (client coordinates).
fn drag_to(h: u32, i: usize, x: i32) {
    let Some(t) = st(h) else { return };
    let Some(p) = prev_in_row(t, i) else { return };
    let sep = if style(h) & RBS_BANDBORDERS != 0 { BORDER } else { 0 };
    let (pl, br) = (t.bands[p].rect.l, t.bands[i].rect.r);
    let lo = pl + min_width(&t.bands[p]);
    let hi = br - min_width(&t.bands[i]) - sep;
    if hi < lo {
        return;
    }
    let x = x.clamp(lo, hi);
    let pw = x - pl;
    let iw = br - x - sep;
    if pw == t.bands[p].rect.w() {
        return;
    }
    // The bands between keep their widths; these two take theirs.
    t.bands[p].cx = pw;
    t.bands[i].cx = iw;
    layout(h);
}

/// Maximize band `i` in its row (the others in the row to their
/// minimum), or minimize it.
fn maximize(h: u32, i: usize, max: bool) {
    let Some(t) = st(h) else { return };
    if i >= t.bands.len() {
        return;
    }
    let row = t.bands[i].row;
    if max {
        for k in 0..t.bands.len() {
            if k != i && t.bands[k].row == row && visible(&t.bands[k]) {
                t.bands[k].cx = min_width(&t.bands[k]);
            }
        }
        let width = flip(vertical(h), client(h)).w();
        t.bands[i].cx = width;
    } else {
        t.bands[i].cx = min_width(&t.bands[i]);
    }
    relayout(h);
    notify_to(h, RBN_LAYOUTCHANGED, &[]);
}

fn end_drag(h: u32, release: bool) {
    let Some(t) = st(h) else { return };
    let Some((i, _, moved)) = t.drag.take() else { return };
    if release {
        unsafe { ReleaseCapture() };
    }
    nm_rebar(h, RBN_ENDDRAG, i);
    if moved {
        notify_to(h, RBN_LAYOUTCHANGED, &[]);
    }
    notify_to(h, NM_RELEASEDCAPTURE, &[]);
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2CctlRebarProc(h: u32, m: u32, w: usize, l: usize) -> usize {
    match m {
        WM_NCCREATE => {
            set_state(
                h,
                Rebar { bands: Vec::new(), iml: 0, bk: CLR_DEFAULT, text: CLR_DEFAULT, font: 0, rows: Vec::new(), height: 0, notify: None, tooltips: 0, in_layout: false, drag: None, ex_style: 0, version: 5, told: None },
            );
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        WM_NCDESTROY => {
            if let Some(t) = st(h) {
                for b in core::mem::take(&mut t.bands) {
                    release_child(b.prev_parent, b.child);
                }
            }
            drop_state::<Rebar>(h);
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        _ => {}
    }
    let Some(t) = st(h) else { return unsafe { DefWindowProcW(h, m, w, l) } };
    match m {
        WM_CREATE => {
            relayout(h);
            0
        }
        WM_PAINT | WM_PRINTCLIENT => {
            paint_message(m, w);
            on_paint(h);
            0
        }
        WM_ERASEBKGND => 1,
        WM_SIZE => {
            if !t.in_layout {
                relayout(h);
            }
            0
        }
        WM_SETFONT => {
            t.font = w as u32;
            relayout(h);
            0
        }
        WM_GETFONT => crate::handle(t.font),
        WM_SETCURSOR => {
            let mut p = [0i32; 2];
            unsafe {
                GetCursorPos(&mut p);
                ScreenToClient(h, &mut p);
            }
            let (hx, hy) = flip_pt(vertical(h), p[0], p[1]);
            let (i, part) = hit(t, hx, hy);
            if part == RBHT_GRABBER && i >= 0 && prev_in_row(t, i as usize).is_some() && style(h) & RBS_FIXEDORDER == 0 {
                unsafe { SetCursor(LoadCursorW(0, if vertical(h) { 32645 } else { 32644 })) }; // IDC_SIZENS, IDC_SIZEWE
                return 1;
            }
            unsafe { DefWindowProcW(h, m, w, l) }
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let (x, y) = flip_pt(vertical(h), lo(l), hi(l));
            let (i, part) = hit(t, x, y);
            if i < 0 || !(part == RBHT_GRABBER || part == RBHT_CAPTION) {
                return 0;
            }
            let i = i as usize;
            if t.bands[i].style & RBBS_FIXEDSIZE != 0 {
                return 0;
            }
            if m == WM_LBUTTONDBLCLK && style(h) & RBS_DBLCLKTOGGLE != 0 {
                let maxed = t.bands[i].rect.w() > min_width(&t.bands[i]);
                maximize(h, i, !maxed);
                return 0;
            }
            if nm_rebar(h, RBN_BEGINDRAG, i) != 0 {
                return 0;
            }
            let Some(t) = st(h) else { return 0 };
            t.drag = Some((i, x - t.bands[i].rect.l, false));
            unsafe { SetCapture(h) };
            0
        }
        WM_MOUSEMOVE => {
            if let Some((i, grab, _)) = t.drag {
                if unsafe { GetCapture() } != h {
                    end_drag(h, false);
                    return 0;
                }
                let x = flip_pt(vertical(h), lo(l), hi(l)).0 - grab;
                if x != t.bands[i].rect.l {
                    t.drag = Some((i, grab, true));
                    if prev_in_row(t, i).is_some() {
                        let sep = if style(h) & RBS_BANDBORDERS != 0 { BORDER } else { 0 };
                        drag_to(h, i, x - sep);
                    }
                }
            }
            0
        }
        WM_LBUTTONUP => {
            if let Some((i, _, moved)) = t.drag {
                // A click on the gripper without a drag toggles the band
                // between its largest and smallest (without
                // RBS_DBLCLKTOGGLE).
                let toggle = !moved && style(h) & RBS_DBLCLKTOGGLE == 0;
                end_drag(h, true);
                if toggle {
                    if let Some(t) = st(h) {
                        let maxed = t.bands[i].rect.w() > min_width(&t.bands[i]);
                        maximize(h, i, !maxed);
                    }
                }
            }
            0
        }
        WM_CAPTURECHANGED => {
            if t.drag.is_some() && l != crate::handle(h) {
                end_drag(h, false);
            }
            0
        }
        // What the children tell their parent goes on to the rebar's.
        WM_NOTIFY | WM_COMMAND | WM_DRAWITEM | WM_MEASUREITEM => {
            let to = target(h, t);
            if to == 0 { 0 } else { unsafe { SendMessageW(to, m, w, l) } }
        }
        RB_INSERTBANDA => crate::handle(insert(h, w, l, false)),
        RB_INSERTBANDW => crate::handle(insert(h, w, l, true)),
        RB_DELETEBAND => crate::handle(delete(h, w as usize)),
        RB_GETBANDINFOW | RB_GETBANDINFOA | RB_GETBANDINFO_OLD => {
            let Some(b) = t.bands.get(w as usize) else { return 0 };
            if l == 0 {
                return 0;
            }
            write_band(l, b, m == RB_GETBANDINFOW);
            1
        }
        RB_SETBANDINFOA | RB_SETBANDINFOW => {
            let i = w as usize;
            if l == 0 || i >= t.bands.len() {
                return 0;
            }
            let old_child = t.bands[i].child;
            let mut b = t.bands[i].clone();
            read_band(l, &mut b, m == RB_SETBANDINFOW);
            adopt(h, &mut b, old_child);
            let Some(t) = st(h) else { return 0 };
            t.bands[i] = b;
            relayout(h);
            1
        }
        RB_GETBARINFO => {
            if l != 0 && rd32(l, 4) & RBIM_IMAGELIST != 0 {
                wrw(l, 8, crate::handle(t.iml));
            }
            1
        }
        RB_SETBARINFO => {
            if l != 0 && rd32(l, 4) & RBIM_IMAGELIST != 0 {
                t.iml = rd32(l, 8);
                relayout(h);
            }
            1
        }
        RB_SETPARENT => {
            let old = target(h, t);
            t.notify = Some(w as u32);
            crate::handle(old)
        }
        RB_HITTEST => {
            if l == 0 {
                return crate::handle(u32::MAX);
            }
            let (x, y) = flip_pt(vertical(h), rd32(l, 0) as i32, rd32(l, 4) as i32);
            let (i, part) = hit(t, x, y);
            wr32(l, 8, part);
            wr32(l, 12, i as u32);
            crate::handle(i as u32)
        }
        RB_GETRECT => {
            let Some(b) = t.bands.get(w as usize) else { return 0 };
            flip(vertical(h), b.rect).write(l);
            1
        }
        RB_GETBANDCOUNT => crate::handle(t.bands.len() as u32),
        RB_GETROWCOUNT => crate::handle(t.rows.len() as u32),
        RB_GETROWHEIGHT => t.bands.get(w as usize).and_then(|b| t.rows.get(b.row)).map_or(0, |r| crate::handle((r.1 - r.0) as u32)),
        RB_IDTOINDEX => t.bands.iter().position(|b| b.id == w as u32).map_or(crate::handle(u32::MAX), |i| crate::handle(i as u32)),
        RB_GETTOOLTIPS => crate::handle(t.tooltips),
        RB_SETTOOLTIPS => {
            t.tooltips = w as u32;
            0
        }
        RB_SETBKCOLOR => {
            invalidate(h);
            crate::handle(core::mem::replace(&mut t.bk, l as u32))
        }
        RB_GETBKCOLOR => crate::handle(t.bk),
        RB_SETTEXTCOLOR => {
            invalidate(h);
            crate::handle(core::mem::replace(&mut t.text, l as u32))
        }
        RB_GETTEXTCOLOR => crate::handle(t.text),
        RB_SIZETORECT => {
            let Some(r) = Rect::read(l) else { return 0 };
            unsafe { SetWindowPos(h, 0, 0, 0, r.w(), r.h(), 0x16) };
            relayout(h);
            1
        }
        RB_BEGINDRAG => {
            let i = w as usize;
            if i < t.bands.len() {
                let mut p = [0i32; 2];
                unsafe {
                    GetCursorPos(&mut p);
                    ScreenToClient(h, &mut p);
                }
                let x = if l as u32 == u32::MAX { flip_pt(vertical(h), p[0], p[1]).0 } else { flip_pt(vertical(h), lo(l), hi(l)).0 };
                t.drag = Some((i, x - t.bands[i].rect.l, false));
            }
            0
        }
        RB_DRAGMOVE => {
            if let Some((i, grab, _)) = t.drag {
                let mut p = [0i32; 2];
                unsafe {
                    GetCursorPos(&mut p);
                    ScreenToClient(h, &mut p);
                }
                let x = if l as u32 == u32::MAX { flip_pt(vertical(h), p[0], p[1]).0 } else { flip_pt(vertical(h), lo(l), hi(l)).0 };
                t.drag = Some((i, grab, true));
                drag_to(h, i, x - grab);
            }
            0
        }
        RB_ENDDRAG => {
            end_drag(h, false);
            0
        }
        RB_GETBARHEIGHT => crate::handle(t.height as u32),
        RB_MINIMIZEBAND => {
            maximize(h, w as usize, false);
            0
        }
        RB_MAXIMIZEBAND => {
            maximize(h, w as usize, true);
            0
        }
        RB_GETBANDBORDERS => {
            let Some(b) = t.bands.get(w as usize) else { return 0 };
            let edge = if b.style & RBBS_CHILDEDGE != 0 { 2 } else { 0 };
            let s = style(h);
            let bb = if s & RBS_BANDBORDERS != 0 { BORDER } else { 0 };
            flip(s & CCS_VERT != 0, Rect::new(b.header + edge, edge, bb + edge, bb + edge)).write(l);
            1
        }
        RB_SHOWBAND => {
            let Some(b) = t.bands.get_mut(w as usize) else { return 0 };
            if l != 0 {
                b.style &= !RBBS_HIDDEN;
            } else {
                b.style |= RBBS_HIDDEN;
            }
            relayout(h);
            1
        }
        RB_MOVEBAND => {
            let (from, to) = (w as usize, l as usize);
            if from >= t.bands.len() || to >= t.bands.len() {
                return 0;
            }
            let b = t.bands.remove(from);
            t.bands.insert(to, b);
            relayout(h);
            1
        }
        RB_GETBANDMARGINS => {
            if l != 0 {
                for k in 0..4 {
                    wr32(l, k * 4, 0);
                }
            }
            0
        }
        RB_SETEXTENDEDSTYLE => {
            // wParam: the bits to change (0: all).
            let mask = if w == 0 { u32::MAX } else { w as u32 };
            let old = t.ex_style;
            t.ex_style = (t.ex_style & !mask) | ((l & crate::handle(mask))) as u32;
            crate::handle(old)
        }
        RB_GETEXTENDEDSTYLE => crate::handle(t.ex_style),
        RB_SETPALETTE | RB_GETPALETTE | RB_PUSHCHEVRON => 0,
        CCM_SETUNICODEFORMAT => 1,
        CCM_GETUNICODEFORMAT => 1,
        CCM_SETVERSION => crate::handle(core::mem::replace(&mut t.version, w as u32)),
        CCM_GETVERSION => crate::handle(t.version),
        _ => unsafe { DefWindowProcW(h, m, w, l) },
    }
}
