//! The list view (SysListView32, WC_LISTVIEW): items with sub-items in
//! four views (LVS_ICON, LVS_SMALLICON, LVS_LIST, LVS_REPORT), text and
//! images given or asked for (LVN_GETDISPINFO: VCL's TListView keeps
//! them itself), single or multiple selection, check boxes
//! (LVS_EX_CHECKBOXES), full-row selection and grid lines, columns kept
//! in a header control (SysHeader32) above the report view, sorting,
//! finding, owner data (LVS_OWNERDATA) and custom draw (items and
//! sub-items). The icon views are always arranged (in rows); label
//! editing, drag images, work areas and background images are not done.

use alloc::vec::Vec;

use crate::ctl::*;
use crate::header;
use crate::win::*;

const LVM_GETBKCOLOR: u32 = 0x1000;
const LVM_SETBKCOLOR: u32 = 0x1001;
const LVM_GETIMAGELIST: u32 = 0x1002;
const LVM_SETIMAGELIST: u32 = 0x1003;
const LVM_GETITEMCOUNT: u32 = 0x1004;
const LVM_GETITEMA: u32 = 0x1005;
const LVM_SETITEMA: u32 = 0x1006;
const LVM_INSERTITEMA: u32 = 0x1007;
const LVM_DELETEITEM: u32 = 0x1008;
const LVM_DELETEALLITEMS: u32 = 0x1009;
const LVM_GETCALLBACKMASK: u32 = 0x100a;
const LVM_SETCALLBACKMASK: u32 = 0x100b;
const LVM_GETNEXTITEM: u32 = 0x100c;
const LVM_FINDITEMA: u32 = 0x100d;
const LVM_GETITEMRECT: u32 = 0x100e;
const LVM_SETITEMPOSITION: u32 = 0x100f;
const LVM_GETITEMPOSITION: u32 = 0x1010;
const LVM_GETSTRINGWIDTHA: u32 = 0x1011;
const LVM_HITTEST: u32 = 0x1012;
const LVM_ENSUREVISIBLE: u32 = 0x1013;
const LVM_SCROLL: u32 = 0x1014;
const LVM_REDRAWITEMS: u32 = 0x1015;
const LVM_ARRANGE: u32 = 0x1016;
const LVM_EDITLABELA: u32 = 0x1017;
const LVM_GETEDITCONTROL: u32 = 0x1018;
const LVM_GETCOLUMNA: u32 = 0x1019;
const LVM_SETCOLUMNA: u32 = 0x101a;
const LVM_INSERTCOLUMNA: u32 = 0x101b;
const LVM_DELETECOLUMN: u32 = 0x101c;
const LVM_GETCOLUMNWIDTH: u32 = 0x101d;
const LVM_SETCOLUMNWIDTH: u32 = 0x101e;
const LVM_GETHEADER: u32 = 0x101f;
const LVM_CREATEDRAGIMAGE: u32 = 0x1021;
const LVM_GETVIEWRECT: u32 = 0x1022;
const LVM_GETTEXTCOLOR: u32 = 0x1023;
const LVM_SETTEXTCOLOR: u32 = 0x1024;
const LVM_GETTEXTBKCOLOR: u32 = 0x1025;
const LVM_SETTEXTBKCOLOR: u32 = 0x1026;
const LVM_GETTOPINDEX: u32 = 0x1027;
const LVM_GETCOUNTPERPAGE: u32 = 0x1028;
const LVM_GETORIGIN: u32 = 0x1029;
const LVM_UPDATE: u32 = 0x102a;
const LVM_SETITEMSTATE: u32 = 0x102b;
const LVM_GETITEMSTATE: u32 = 0x102c;
const LVM_GETITEMTEXTA: u32 = 0x102d;
const LVM_SETITEMTEXTA: u32 = 0x102e;
const LVM_SETITEMCOUNT: u32 = 0x102f;
const LVM_SORTITEMS: u32 = 0x1030;
const LVM_SETITEMPOSITION32: u32 = 0x1031;
const LVM_GETSELECTEDCOUNT: u32 = 0x1032;
const LVM_GETITEMSPACING: u32 = 0x1033;
const LVM_GETISEARCHSTRINGA: u32 = 0x1034;
const LVM_SETICONSPACING: u32 = 0x1035;
const LVM_SETEXTENDEDLISTVIEWSTYLE: u32 = 0x1036;
const LVM_GETEXTENDEDLISTVIEWSTYLE: u32 = 0x1037;
const LVM_GETSUBITEMRECT: u32 = 0x1038;
const LVM_SUBITEMHITTEST: u32 = 0x1039;
const LVM_SETCOLUMNORDERARRAY: u32 = 0x103a;
const LVM_GETCOLUMNORDERARRAY: u32 = 0x103b;
const LVM_SETHOTITEM: u32 = 0x103c;
const LVM_GETHOTITEM: u32 = 0x103d;
const LVM_SETHOTCURSOR: u32 = 0x103e;
const LVM_GETHOTCURSOR: u32 = 0x103f;
const LVM_APPROXIMATEVIEWRECT: u32 = 0x1040;
const LVM_SETWORKAREAS: u32 = 0x1041;
const LVM_GETSELECTIONMARK: u32 = 0x1042;
const LVM_SETSELECTIONMARK: u32 = 0x1043;
const LVM_SETBKIMAGEA: u32 = 0x1044;
const LVM_GETBKIMAGEA: u32 = 0x1045;
const LVM_GETWORKAREAS: u32 = 0x1046;
const LVM_SETHOVERTIME: u32 = 0x1047;
const LVM_GETHOVERTIME: u32 = 0x1048;
const LVM_GETNUMBEROFWORKAREAS: u32 = 0x1049;
const LVM_SETTOOLTIPS: u32 = 0x104a;
const LVM_GETITEMW: u32 = 0x104b;
const LVM_SETITEMW: u32 = 0x104c;
const LVM_INSERTITEMW: u32 = 0x104d;
const LVM_GETTOOLTIPS: u32 = 0x104e;
const LVM_SORTITEMSEX: u32 = 0x1051;
const LVM_FINDITEMW: u32 = 0x1053;
const LVM_GETSTRINGWIDTHW: u32 = 0x1057;
const LVM_GETCOLUMNW: u32 = 0x105f;
const LVM_SETCOLUMNW: u32 = 0x1060;
const LVM_INSERTCOLUMNW: u32 = 0x1061;
const LVM_GETITEMTEXTW: u32 = 0x1073;
const LVM_SETITEMTEXTW: u32 = 0x1074;
const LVM_GETISEARCHSTRINGW: u32 = 0x1075;
const LVM_EDITLABELW: u32 = 0x1076;
const LVM_SETBKIMAGEW: u32 = 0x108a;
const LVM_GETBKIMAGEW: u32 = 0x108b;
const CCM_SETUNICODEFORMAT: u32 = 0x2005;
const CCM_GETUNICODEFORMAT: u32 = 0x2006;

const LVIF_TEXT: u32 = 0x1;
const LVIF_IMAGE: u32 = 0x2;
const LVIF_PARAM: u32 = 0x4;
const LVIF_STATE: u32 = 0x8;
const LVIF_INDENT: u32 = 0x10;

const LVIS_FOCUSED: u32 = 0x1;
const LVIS_SELECTED: u32 = 0x2;
const LVIS_DROPHILITED: u32 = 0x8;
const LVIS_STATEIMAGEMASK: u32 = 0xf000;

const LVS_ICON: u32 = 0;
const LVS_REPORT: u32 = 1;
const LVS_SMALLICON: u32 = 2;
const LVS_LIST: u32 = 3;
const LVS_SINGLESEL: u32 = 0x4;
const LVS_SHOWSELALWAYS: u32 = 0x8;
const LVS_SORTASCENDING: u32 = 0x10;
const LVS_SORTDESCENDING: u32 = 0x20;
const LVS_OWNERDRAWFIXED: u32 = 0x400;
const LVS_OWNERDATA: u32 = 0x1000;
const LVS_NOCOLUMNHEADER: u32 = 0x4000;
const LVS_NOSORTHEADER: u32 = 0x8000;
const WS_VSCROLL: u32 = 0x0020_0000;
const WS_HSCROLL: u32 = 0x0010_0000;

const LVS_EX_GRIDLINES: u32 = 0x1;
const LVS_EX_SUBITEMIMAGES: u32 = 0x2;
const LVS_EX_CHECKBOXES: u32 = 0x4;
const LVS_EX_FULLROWSELECT: u32 = 0x20;

const LVCF_FMT: u32 = 0x1;
const LVCF_WIDTH: u32 = 0x2;
const LVCF_TEXT: u32 = 0x4;
const LVCF_SUBITEM: u32 = 0x8;
const LVCF_IMAGE: u32 = 0x10;
const LVCF_ORDER: u32 = 0x20;

const LVN_ITEMCHANGING: i32 = -100;
const LVN_ITEMCHANGED: i32 = -101;
const LVN_INSERTITEM: i32 = -102;
const LVN_DELETEITEM: i32 = -103;
const LVN_DELETEALLITEMS: i32 = -104;
const LVN_COLUMNCLICK: i32 = -108;
const LVN_ODCACHEHINT: i32 = -113;
const LVN_ITEMACTIVATE: i32 = -114;
const LVN_GETDISPINFO: [i32; 2] = [-150, -177];
const LVN_KEYDOWN: i32 = -155;
const NM_CUSTOMDRAW: i32 = -12;

const WM_DRAWITEM: u32 = 0x2b;
const ODT_LISTVIEW: u32 = 102;
const I_IMAGECALLBACK: i32 = -1;

#[derive(Clone, Default)]
struct Item {
    /// None: LPSTR_TEXTCALLBACK.
    text: Option<Vec<u16>>,
    image: i32,
    param: usize,
    state: u32,
    indent: i32,
    subs: Vec<Option<Vec<u16>>>,
    sub_images: Vec<i32>,
    /// An icon or small icon view's box, placed by LVM_SETITEMPOSITION
    /// (None: the grid's place).
    pos: Option<(i32, i32)>,
}

#[derive(Clone, Default)]
struct Column {
    fmt: u32,
    cx: i32,
    text: Vec<u16>,
    sub: i32,
    image: i32,
}

struct Lv {
    /// Wheel amount short of a line (ctl::wheel_lines).
    wheel: i32,
    items: Vec<Item>,
    cols: Vec<Column>,
    /// Column indexes in display order.
    order: Vec<usize>,
    header: u32,
    images: [u32; 3],
    bk: u32,
    fg: u32,
    text_bk: u32,
    /// The scroll position: pels (rows of pels in the report view).
    sx: i32,
    sy: i32,
    mark: i32,
    ext: u32,
    font: u32,
    unicode_notify: bool,
    unicode: bool,
    callback_mask: u32,
    hot: i32,
    spacing: (i32, i32),
    /// The caret item of a shift-click range.
    anchor: i32,
    /// relayout is running (WM_SIZE from showing a bar comes back).
    in_layout: bool,
    /// The scroll bars shown (vertical, horizontal).
    bars: (bool, bool),
    /// The small icon and list views' cell width (`small_cell`), and the
    /// font's height (font, height), measured once: every item's place
    /// needs them, and measuring every item's text for each took a paint
    /// of 100 items a second (`forget_sizes` when they may change).
    cell_w: core::cell::Cell<Option<i32>>,
    font_h: core::cell::Cell<Option<(u32, i32)>>,
}

/// Measure the cell width and the font again (items, their text, the
/// font, the image lists or the extended style changed).
fn forget_sizes(t: &Lv) {
    t.cell_w.set(None);
    t.font_h.set(None);
}

/// Messages after which `forget_sizes`.
fn changes_sizes(m: u32) -> bool {
    matches!(
        m,
        LVM_SETITEMA
            | LVM_SETITEMW
            | LVM_SETITEMTEXTA
            | LVM_SETITEMTEXTW
            | LVM_INSERTITEMA
            | LVM_INSERTITEMW
            | LVM_DELETEITEM
            | LVM_DELETEALLITEMS
            | LVM_SETITEMCOUNT
            | LVM_SORTITEMS
            | LVM_SORTITEMSEX
            | LVM_SETIMAGELIST
            | LVM_SETEXTENDEDLISTVIEWSTYLE
            | LVM_REDRAWITEMS
            | LVM_UPDATE
            | WM_SETFONT
            | 0x001a // WM_SETTINGCHANGE
    )
}

/// The font's height, measured once.
fn lv_font_height(h: u32, t: &Lv) -> i32 {
    if let Some((f, fh)) = t.font_h.get() {
        if f == t.font {
            return fh;
        }
    }
    let fh = font_height(h, t.font);
    t.font_h.set(Some((t.font, fh)));
    fh
}

fn st(h: u32) -> Option<&'static mut Lv> {
    state::<Lv>(h)
}

fn view(h: u32) -> u32 {
    style(h) & 3
}

fn owner_data(h: u32) -> bool {
    style(h) & LVS_OWNERDATA != 0
}

fn img_size(himl: u32) -> (i32, i32) {
    if himl == 0 {
        return (0, 0);
    }
    let (mut cx, mut cy) = (0, 0);
    unsafe { crate::imagelist::ImageList_GetIconSize(himl, &mut cx, &mut cy) };
    (cx, cy)
}

fn header_height(h: u32, t: &Lv) -> i32 {
    if view(h) != LVS_REPORT || style(h) & LVS_NOCOLUMNHEADER != 0 || t.header == 0 {
        0
    } else {
        header::height_for(h, t.font)
    }
}

fn row_height(h: u32, t: &Lv) -> i32 {
    let fh = lv_font_height(h, t);
    let (_, sy) = img_size(t.images[1]);
    let (_, sty) = img_size(t.images[2]);
    let check = if t.ext & LVS_EX_CHECKBOXES != 0 { 14 } else { 0 };
    (fh + 3).max(sy + 1).max(sty + 1).max(check + 2)
}

/// An icon view's cell.
/// LVM_SETICONSPACING's parts each replace the default only when given
/// (the Outlook Bar sets the width alone, the height 0).
fn icon_cell(h: u32, t: &Lv) -> (i32, i32) {
    let (ix, iy) = img_size(t.images[0]);
    let fh = lv_font_height(h, t);
    let (dx, dy) = ((ix + 43).max(75), iy.max(32) + 2 * fh + 12);
    (if t.spacing.0 > 0 { t.spacing.0 } else { dx }, if t.spacing.1 > 0 { t.spacing.1 } else { dy })
}

/// A small icon or list view's cell width: the widest item (measured
/// once, see `forget_sizes`).
fn small_cell(h: u32, t: &Lv) -> i32 {
    if let Some(w) = t.cell_w.get() {
        return w;
    }
    let w = measure_cell(h, t);
    t.cell_w.set(Some(w));
    w
}

fn measure_cell(h: u32, t: &Lv) -> i32 {
    let fd = FontDc::new(h, t.font);
    let (sx, _) = img_size(t.images[1]);
    let mut w = 0;
    for i in 0..count(h, t) {
        let s = text_of(h, t, i, 0);
        w = w.max(text_size(fd.hdc, &s).0);
    }
    w + sx + 12 + if t.ext & LVS_EX_CHECKBOXES != 0 { 16 } else { 0 }
}

fn count(h: u32, t: &Lv) -> usize {
    let _ = h;
    t.items.len()
}

/// The text of an item or sub-item (asking the parent for a callback's).
fn text_of(h: u32, t: &Lv, i: usize, sub: usize) -> Vec<u16> {
    let Some(it) = t.items.get(i) else { return Vec::new() };
    // Some(None): a callback (LPSTR_TEXTCALLBACK); None: a sub-item never
    // set, which Windows asks for too (FrontPage's reports).
    let given: Option<Option<Vec<u16>>> = if sub == 0 { Some(it.text.clone()) } else { it.subs.get(sub - 1).cloned() };
    match given {
        Some(Some(s)) => s,
        Some(None) | None => dispinfo(h, t, i, sub, LVIF_TEXT).0,
    }
}

fn image_of(h: u32, t: &Lv, i: usize, sub: usize) -> i32 {
    let Some(it) = t.items.get(i) else { return -1 };
    let img = if sub == 0 { it.image } else { it.sub_images.get(sub - 1).copied().unwrap_or(-1) };
    if img == I_IMAGECALLBACK || (owner_data(h) && sub == 0) {
        dispinfo(h, t, i, sub, LVIF_IMAGE).1
    } else {
        img
    }
}

/// LVN_GETDISPINFO: NMLVDISPINFO (an LVITEM after the NMHDR): the text
/// and the image.
fn dispinfo(h: u32, t: &Lv, i: usize, sub: usize, mask: u32) -> (Vec<u16>, i32) {
    let wide = t.unicode_notify;
    let mut buf = alloc::vec![0u16; 264];
    let it = t.items.get(i).cloned().unwrap_or_default();
    let v = Fields::new().d(mask).d(i as u32).d(sub as u32).d(it.state).d(0xffff).w(buf.as_mut_ptr() as usize).d(260);
    let v = v.d(if sub == 0 { it.image } else { I_IMAGECALLBACK } as u32).w(it.param).d(it.indent as u32);
    let (_, out) = notify_with(h, LVN_GETDISPINFO[wide as usize], &v);
    let o = out.as_ptr() as usize + NMHDR;
    let text = if mask & LVIF_TEXT != 0 { text_arg(rdw(o, at(20, 24)), wide).unwrap_or_default() } else { Vec::new() };
    (text, rd32(o, at(28, 36)) as i32)
}

/// The rectangle of item `i` (client coordinates): its bounds, and the
/// parts: (bounds, icon, label).
fn item_rects(h: u32, t: &Lv, i: usize) -> (Rect, Rect, Rect) {
    let c = client(h);
    match view(h) {
        LVS_REPORT => {
            let rh = row_height(h, t);
            let y = header_height(h, t) + i as i32 * rh - t.sy;
            let total: i32 = t.cols.iter().map(|c| c.cx).sum();
            let first = col_rect(h, t, 0, y, rh);
            let check = if t.ext & LVS_EX_CHECKBOXES != 0 { 16 } else { 0 };
            let indent = t.items.get(i).map_or(0, |it| it.indent) * img_size(t.images[1]).0.max(16);
            let (sx, _) = img_size(t.images[1]);
            let il = first.l + 2 + indent + check;
            let icon = Rect::new(il, y, il + sx, y + rh);
            let ll = icon.r + if sx > 0 { 2 } else { 0 };
            let label = Rect::new(ll, y, first.r.max(ll), y + rh);
            (Rect::new(-t.sx, y, total.max(c.r) - t.sx, y + rh), icon, label)
        }
        LVS_ICON => {
            let (cw, ch) = icon_cell(h, t);
            let per = (c.w() / cw).max(1);
            let (col, row) = (i as i32 % per, i as i32 / per);
            let (x, y) = match t.items.get(i).and_then(|it| it.pos) {
                Some((x, y)) => (x - t.sx, y - t.sy),
                None => (col * cw - t.sx, row * ch - t.sy),
            };
            let (ix, iy) = img_size(t.images[0]);
            let (ix, iy) = (ix.max(32), iy.max(32));
            let icon = Rect::new(x + (cw - ix) / 2, y + 2, x + (cw - ix) / 2 + ix, y + 2 + iy);
            // The label is as tall as its text, at most two lines (the
            // bounds are the icon and the label, as comctl32's: programs
            // that place items stack them by it).
            let _ = ch;
            let lh = label_height(h, t, i, cw - 4);
            let label = Rect::new(x + 2, icon.b + 2, x + cw - 2, icon.b + 2 + lh);
            (Rect::new(x, y, x + cw, label.b + 2), icon, label)
        }
        v => {
            let cw = small_cell(h, t);
            let rh = row_height(h, t);
            let placed = if v == LVS_SMALLICON { t.items.get(i).and_then(|it| it.pos) } else { None };
            let (x, y) = if let Some((x, y)) = placed {
                (x - t.sx, y - t.sy)
            } else if v == LVS_LIST {
                let per = (c.h() / rh).max(1);
                ((i as i32 / per) * cw - t.sx, (i as i32 % per) * rh - t.sy)
            } else {
                let per = (c.w() / cw).max(1);
                ((i as i32 % per) * cw - t.sx, (i as i32 / per) * rh - t.sy)
            };
            let check = if t.ext & LVS_EX_CHECKBOXES != 0 { 16 } else { 0 };
            let (sx, _) = img_size(t.images[1]);
            let icon = Rect::new(x + 2 + check, y, x + 2 + check + sx, y + rh);
            let label = Rect::new(icon.r + 2, y, x + cw, y + rh);
            (Rect::new(x, y, x + cw, y + rh), icon, label)
        }
    }
}

/// An icon view label's height: its text wrapped to `w`, two lines at most.
fn label_height(h: u32, t: &Lv, i: usize, w: i32) -> i32 {
    let fh = lv_font_height(h, t);
    let text = text_of(h, t, i, 0);
    if text.is_empty() {
        return fh;
    }
    let fd = FontDc::new(h, t.font);
    let mut r = Rect::new(0, 0, w.max(1), 0);
    unsafe { DrawTextW(fd.hdc, text.as_ptr(), text.len() as i32, &mut r, DT_CENTER | 0x10 /* DT_WORDBREAK */ | DT_CALCRECT | DT_NOPREFIX) };
    r.h().clamp(fh, 2 * fh)
}

/// From an item's box to the point LVM_GETITEMPOSITION/SETITEMPOSITION
/// use: in an icon view the icon's top left (as comctl32 does).
fn pos_offset(h: u32, t: &Lv) -> (i32, i32) {
    if view(h) != LVS_ICON {
        return (0, 0);
    }
    let (cw, _) = icon_cell(h, t);
    let ix = img_size(t.images[0]).0.max(32);
    ((cw - ix) / 2, 2)
}

/// A report column's cell at row top `y`.
fn col_rect(h: u32, t: &Lv, col: usize, y: i32, rh: i32) -> Rect {
    let _ = h;
    let mut x = -t.sx;
    for &c in &t.order {
        let w = t.cols[c].cx;
        if c == col {
            return Rect::new(x, y, x + w, y + rh);
        }
        x += w;
    }
    Rect::new(x, y, x, y + rh)
}

/// The whole content's size.
fn content_size(h: u32, t: &Lv) -> (i32, i32) {
    let n = count(h, t) as i32;
    let c = client(h);
    match view(h) {
        LVS_REPORT => (t.cols.iter().map(|c| c.cx).sum(), header_height(h, t) + n * row_height(h, t)),
        LVS_ICON => {
            let (cw, ch) = icon_cell(h, t);
            let per = (c.w() / cw).max(1);
            let (mut w, mut hh) = (per * cw, ((n + per - 1) / per) * ch);
            for it in &t.items {
                if let Some((x, y)) = it.pos {
                    w = w.max(x + cw);
                    hh = hh.max(y + ch);
                }
            }
            (w, hh)
        }
        LVS_LIST => {
            let rh = row_height(h, t);
            let per = (c.h() / rh).max(1);
            (((n + per - 1) / per) * small_cell(h, t), c.h())
        }
        _ => {
            let cw = small_cell(h, t);
            let per = (c.w() / cw).max(1);
            (per * cw, ((n + per - 1) / per) * row_height(h, t))
        }
    }
}

unsafe extern "stdcall" {
    #[link_name = "W32USER.SetScrollInfo"]
    fn SetScrollInfo(h: u32, bar: i32, si: *const u32, redraw: i32) -> i32;
    #[link_name = "W32USER.ShowScrollBar"]
    fn ShowScrollBar(h: u32, bar: i32, show: i32) -> i32;
}

/// The scroll bars and the header's place, after any change. Showing or
/// hiding a bar resizes the client (WM_SIZE comes back here): that is not
/// re-entered, and the bars are settled in a few rounds instead.
fn relayout(h: u32) {
    let Some(t) = st(h) else { return };
    if t.in_layout {
        return;
    }
    t.in_layout = true;
    for _ in 0..3 {
        if !relayout_once(h) {
            break;
        }
    }
    if let Some(t) = st(h) {
        t.in_layout = false;
    }
    invalidate(h);
}

/// One round of `relayout`: whether a bar was shown or hidden.
fn relayout_once(h: u32) -> bool {
    let Some(t) = st(h) else { return false };
    let c = client(h);
    let (cw, ch) = content_size(h, t);
    let hh = header_height(h, t);
    let page_h = (c.h() - hh).max(1);
    let report = view(h) == LVS_REPORT;
    t.sy = t.sy.clamp(0, (ch - hh - page_h).max(0));
    t.sx = t.sx.clamp(0, (cw - c.w()).max(0));
    if report {
        let rh = row_height(h, t);
        t.sy -= t.sy % rh;
    }
    let s = style(h);
    let need_v = ch - hh > page_h && view(h) != LVS_LIST;
    let need_h = cw > c.w();
    let mut changed = false;
    if s & 0x2000 == 0 {
        // Not LVS_NOSCROLL.
        let (had_v, had_h) = (s & WS_VSCROLL != 0, s & WS_HSCROLL != 0);
        if had_v != need_v || t.bars.0 != need_v {
            unsafe { ShowScrollBar(h, 1, need_v as i32) };
            changed |= t.bars.0 != need_v;
            t.bars.0 = need_v;
        }
        if had_h != need_h || t.bars.1 != need_h {
            unsafe { ShowScrollBar(h, 0, need_h as i32) };
            changed |= t.bars.1 != need_h;
            t.bars.1 = need_h;
        }
        let Some(t) = st(h) else { return false };
        if need_v || style(h) & WS_VSCROLL != 0 {
            let si = [28u32, 0x17, 0, (ch - hh).max(0) as u32, page_h as u32, t.sy as u32, 0];
            unsafe { SetScrollInfo(h, 1, si.as_ptr(), 1) };
        }
        if need_h || style(h) & WS_HSCROLL != 0 {
            let si = [28u32, 0x17, 0, cw.max(0) as u32, c.w() as u32, t.sx as u32, 0];
            unsafe { SetScrollInfo(h, 0, si.as_ptr(), 1) };
        }
    }
    if t.header != 0 {
        let show = hh > 0;
        let c = client(h);
        unsafe {
            SetWindowPos(t.header, 0, -t.sx, 0, (cw + t.sx).max(c.w() + t.sx), hh, 0x14 | if show { 0x40 } else { 0x80 });
        }
    }
    changed
}

fn notify_lv(h: u32, code: i32, i: i32, sub: i32, new: u32, old: u32, changed: u32, param: usize) -> u32 {
    // NMLISTVIEW: iItem, iSubItem, uNewState, uOldState, uChanged,
    // ptAction, lParam.
    let mut p = [0i32; 2];
    unsafe {
        GetCursorPos(&mut p);
        ScreenToClient(h, &mut p);
    }
    let b = Fields::new().d(i as u32).d(sub as u32).d(new).d(old).d(changed).d(p[0] as u32).d(p[1] as u32).w(param);
    (notify_with(h, code, &b).0) as u32
}

/// Change an item's state (in `mask`): LVN_ITEMCHANGING may refuse.
fn set_item_state(h: u32, i: usize, state: u32, mask: u32) -> bool {
    let Some(t) = st(h) else { return false };
    let Some(it) = t.items.get(i) else { return false };
    let old = it.state;
    let new = (old & !mask) | (state & mask);
    if new == old {
        return true;
    }
    let param = it.param;
    if notify_lv(h, LVN_ITEMCHANGING, i as i32, 0, new, old, LVIF_STATE, param) != 0 {
        return false;
    }
    let Some(t) = st(h) else { return false };
    // One focused item; one selected with LVS_SINGLESEL.
    if new & LVIS_FOCUSED != 0 && old & LVIS_FOCUSED == 0 {
        for k in 0..t.items.len() {
            if k != i && t.items[k].state & LVIS_FOCUSED != 0 {
                set_item_state(h, k, 0, LVIS_FOCUSED);
            }
        }
    }
    let Some(t) = st(h) else { return false };
    if new & LVIS_SELECTED != 0 && old & LVIS_SELECTED == 0 && style(h) & LVS_SINGLESEL != 0 {
        for k in 0..t.items.len() {
            if k != i && t.items[k].state & LVIS_SELECTED != 0 {
                set_item_state(h, k, 0, LVIS_SELECTED);
            }
        }
    }
    let Some(t) = st(h) else { return false };
    if let Some(it) = t.items.get_mut(i) {
        it.state = new;
    }
    let r = item_rects(h, t, i).0;
    invalidate_rect(h, &r);
    notify_lv(h, LVN_ITEMCHANGED, i as i32, 0, new, old, LVIF_STATE, param);
    true
}

fn focused(t: &Lv) -> Option<usize> {
    t.items.iter().position(|it| it.state & LVIS_FOCUSED != 0)
}

/// Select only item `i` and focus it (a plain click or arrow key).
fn select_only(h: u32, i: usize) {
    let Some(t) = st(h) else { return };
    for k in 0..t.items.len() {
        if k != i && t.items[k].state & LVIS_SELECTED != 0 {
            set_item_state(h, k, 0, LVIS_SELECTED);
        }
    }
    set_item_state(h, i, LVIS_SELECTED | LVIS_FOCUSED, LVIS_SELECTED | LVIS_FOCUSED);
    if let Some(t) = st(h) {
        t.mark = i as i32;
        t.anchor = i as i32;
    }
    ensure_visible(h, i);
}

fn ensure_visible(h: u32, i: usize) {
    let Some(t) = st(h) else { return };
    let c = client(h);
    let hh = header_height(h, t);
    let (b, _, _) = item_rects(h, t, i);
    if b.t < hh {
        t.sy -= hh - b.t;
    } else if b.b > c.b {
        t.sy += b.b - c.b;
    }
    if view(h) != LVS_REPORT {
        if b.l < 0 {
            t.sx += b.l;
        } else if b.r > c.r {
            t.sx += (b.r - c.r).min(b.l);
        }
    }
    relayout(h);
}

const LVHT_NOWHERE: u32 = 0x1;
const LVHT_ONITEMICON: u32 = 0x2;
const LVHT_ONITEMLABEL: u32 = 0x4;
const LVHT_ONITEMSTATEICON: u32 = 0x8;

/// The item at a point: (item, flags, sub-item).
fn hit(h: u32, x: i32, y: i32) -> (Option<usize>, u32, i32) {
    let Some(t) = st(h) else { return (None, LVHT_NOWHERE, -1) };
    if y < header_height(h, t) {
        return (None, LVHT_NOWHERE, -1);
    }
    let candidates: Vec<usize> = if view(h) == LVS_REPORT {
        let rh = row_height(h, t);
        let r = (y - header_height(h, t) + t.sy) / rh;
        if r >= 0 && (r as usize) < count(h, t) { alloc::vec![r as usize] } else { Vec::new() }
    } else {
        (0..count(h, t)).collect()
    };
    for i in candidates {
        let (b, icon, label) = item_rects(h, t, i);
        if !b.contains(x, y) {
            continue;
        }
        let mut sub = 0;
        if view(h) == LVS_REPORT {
            for (k, c) in t.cols.iter().enumerate() {
                let _ = c;
                if col_rect(h, t, k, b.t, b.h()).contains(x, y) {
                    sub = k as i32;
                }
            }
        }
        let check = t.ext & LVS_EX_CHECKBOXES != 0;
        let flags = if check && x < icon.l && x >= icon.l - 16 {
            LVHT_ONITEMSTATEICON
        } else if icon.contains(x, y) {
            LVHT_ONITEMICON
        } else if label.contains(x, y) || (view(h) == LVS_REPORT && (t.ext & LVS_EX_FULLROWSELECT != 0 || sub > 0)) {
            LVHT_ONITEMLABEL
        } else if view(h) == LVS_REPORT && sub == 0 {
            LVHT_ONITEMLABEL
        } else {
            continue;
        };
        return (Some(i), flags, sub);
    }
    (None, LVHT_NOWHERE, -1)
}

fn read_item(p: usize, wide: bool, it: &mut Item, sub: usize) {
    let mask = rd32(p, 0);
    if mask & LVIF_TEXT != 0 {
        let s = rdw(p, at(20, 24));
        let v = if s == usize::MAX { None } else { Some(text_arg(s, wide).unwrap_or_default()) };
        if sub == 0 {
            it.text = v;
        } else {
            if it.subs.len() < sub {
                it.subs.resize(sub, Some(Vec::new()));
            }
            it.subs[sub - 1] = v;
        }
    }
    if mask & LVIF_IMAGE != 0 {
        let img = rd32(p, at(28, 36)) as i32;
        if sub == 0 {
            it.image = img;
        } else {
            if it.sub_images.len() < sub {
                it.sub_images.resize(sub, -1);
            }
            it.sub_images[sub - 1] = img;
        }
    }
    if sub == 0 {
        if mask & LVIF_PARAM != 0 {
            it.param = rdw(p, at(32, 40));
        }
        if mask & LVIF_INDENT != 0 {
            it.indent = rd32(p, at(36, 48)) as i32;
        }
    }
}

fn insert(h: u32, p: usize, wide: bool) -> u32 {
    let Some(t) = st(h) else { return u32::MAX };
    let mut it = Item { image: 0, ..Item::default() };
    read_item(p, wide, &mut it, 0);
    if rd32(p, 0) & LVIF_STATE != 0 {
        let (s, m) = (rd32(p, 12), rd32(p, 16));
        it.state = s & m & !(LVIS_FOCUSED | LVIS_SELECTED) | (s & m & LVIS_STATEIMAGEMASK);
    }
    if t.ext & LVS_EX_CHECKBOXES != 0 && it.state & LVIS_STATEIMAGEMASK == 0 {
        it.state |= 1 << 12;
    }
    let s = style(h);
    let mut i = (rd32(p, 4) as usize).min(t.items.len());
    if s & (LVS_SORTASCENDING | LVS_SORTDESCENDING) != 0 && it.text.is_some() {
        let key = it.text.clone().unwrap_or_default();
        let up = |c: u16| if (b'a' as u16..=b'z' as u16).contains(&c) { c - 32 } else { c };
        let cmp = |a: &Vec<u16>| a.iter().map(|&c| up(c)).cmp(key.iter().map(|&c| up(c)));
        i = t
            .items
            .iter()
            .position(|x| {
                let o = cmp(x.text.as_ref().unwrap_or(&Vec::new()));
                if s & LVS_SORTASCENDING != 0 { o == core::cmp::Ordering::Greater } else { o == core::cmp::Ordering::Less }
            })
            .unwrap_or(t.items.len());
    }
    let param = it.param;
    t.items.insert(i, it);
    forget_sizes(t);
    if t.mark >= i as i32 {
        t.mark += 1;
    }
    notify_lv(h, LVN_INSERTITEM, i as i32, 0, 0, 0, 0, param);
    relayout(h);
    i as u32
}

fn delete(h: u32, i: usize) -> bool {
    let Some(t) = st(h) else { return false };
    if i >= t.items.len() {
        return false;
    }
    let param = t.items[i].param;
    notify_lv(h, LVN_DELETEITEM, i as i32, 0, 0, 0, 0, param);
    let Some(t) = st(h) else { return false };
    if i < t.items.len() {
        t.items.remove(i);
        forget_sizes(t);
    }
    if t.mark > i as i32 {
        t.mark -= 1;
    } else if t.mark == i as i32 {
        t.mark = -1;
    }
    relayout(h);
    true
}

fn get_item(h: u32, p: usize, wide: bool) -> u32 {
    let Some(t) = st(h) else { return 0 };
    let (mask, i, sub) = (rd32(p, 0), rd32(p, 4) as usize, rd32(p, 8) as usize);
    if i >= count(h, t) {
        return 0;
    }
    if mask & LVIF_TEXT != 0 {
        let s = text_of(h, t, i, sub);
        put_text(&s, rdw(p, at(20, 24)), rd32(p, at(24, 32)) as i32, wide);
    }
    if mask & LVIF_IMAGE != 0 {
        wr32(p, at(28, 36), image_of(h, t, i, sub) as u32);
    }
    let it = &t.items[i];
    if mask & LVIF_STATE != 0 {
        wr32(p, 12, it.state & rd32(p, 16));
    }
    if mask & LVIF_PARAM != 0 {
        wrw(p, at(32, 40), it.param);
    }
    if mask & LVIF_INDENT != 0 {
        wr32(p, at(36, 48), it.indent as u32);
    }
    1
}

fn set_item(h: u32, p: usize, wide: bool) -> u32 {
    let Some(t) = st(h) else { return 0 };
    let (mask, i, sub) = (rd32(p, 0), rd32(p, 4) as usize, rd32(p, 8) as usize);
    if i >= t.items.len() {
        return 0;
    }
    let state = (mask & LVIF_STATE != 0 && sub == 0).then(|| (rd32(p, 12), rd32(p, 16)));
    // Owner data: the program keeps the text, images and parameters; only
    // states are the control's (VCL sets each item's text as it answers
    // LVN_GETDISPINFO: storing it and repainting would never end).
    if owner_data(h) {
        if let Some((s, m)) = state {
            set_item_state(h, i, s, m);
        }
        return 1;
    }
    let mut it = t.items[i].clone();
    read_item(p, wide, &mut it, sub);
    let (old_state, param) = (t.items[i].state, it.param);
    it.state = old_state;
    t.items[i] = it;
    if let Some((s, m)) = state {
        set_item_state(h, i, s, m);
    } else if mask & (LVIF_TEXT | LVIF_IMAGE | LVIF_PARAM) != 0 {
        notify_lv(h, LVN_ITEMCHANGED, i as i32, sub as i32, old_state, old_state, mask & (LVIF_TEXT | LVIF_IMAGE | LVIF_PARAM), param);
    }
    let Some(t) = st(h) else { return 1 };
    let r = item_rects(h, t, i).0;
    invalidate_rect(h, &r);
    1
}

// ---- Columns ----

/// LVCOLUMN: mask, fmt, cx, pszText, cchTextMax, iSubItem, iImage,
/// iOrder.
fn read_column(p: usize, wide: bool, c: &mut Column) -> u32 {
    let mask = rd32(p, 0);
    if mask & LVCF_FMT != 0 {
        c.fmt = rd32(p, 4);
    }
    if mask & LVCF_WIDTH != 0 {
        c.cx = rd32(p, 8) as i32;
    }
    if mask & LVCF_TEXT != 0 {
        c.text = text_arg(rdw(p, at(12, 16)), wide).unwrap_or_default();
    }
    if mask & LVCF_SUBITEM != 0 {
        c.sub = rd32(p, at(20, 28)) as i32;
    }
    if mask & LVCF_IMAGE != 0 {
        c.image = rd32(p, at(24, 32)) as i32;
    }
    mask
}

/// The header's item for a column (HDM_SETITEMW).
fn header_item(t: &Lv, k: usize, insert: bool) {
    if t.header == 0 {
        return;
    }
    let c = &t.cols[k];
    let mut text = c.text.clone();
    text.push(0);
    let mut fmt = c.fmt & 3 | 0x4000; // HDF_STRING
    if c.fmt & 0x800 != 0 && c.image >= 0 {
        fmt |= 0x800;
    }
    let order = t.order.iter().position(|&o| o == k).unwrap_or(k) as u32;
    let mask = header::HDI_WIDTH | header::HDI_TEXT | header::HDI_FORMAT | 0x20 | header::HDI_ORDER;
    // (With HDITEM's last fields, type and pvFilter.)
    let item = Fields::new().d(mask).d(c.cx as u32).w(text.as_ptr() as usize).w(0).d(text.len() as u32).d(fmt).w(0).d(c.image as u32).d(order).d(0).w(0);
    let m = if insert { header::HDM_INSERTITEMW } else { header::HDM_SETITEMW };
    unsafe { SendMessageW(t.header, m, (k as u32) as usize, item.ptr()) };
}

fn column_auto_width(h: u32, t: &Lv, k: usize, use_header: bool) -> i32 {
    let fd = FontDc::new(h, t.font);
    let mut w = 0;
    for i in 0..count(h, t) {
        w = w.max(text_size(fd.hdc, &text_of(h, t, i, k)).0);
    }
    w += 12;
    if k == 0 {
        w += img_size(t.images[1]).0 + if t.ext & LVS_EX_CHECKBOXES != 0 { 16 } else { 0 };
    }
    if use_header {
        w = w.max(text_size(fd.hdc, &t.cols[k].text).0 + 16);
    }
    w
}

fn set_column_width(h: u32, k: usize, cx: i32) -> u32 {
    let Some(t) = st(h) else { return 0 };
    if view(h) == LVS_LIST {
        return 1;
    }
    if k >= t.cols.len() {
        return 0;
    }
    let w = match cx {
        -1 => column_auto_width(h, t, k, false),
        -2 => {
            if t.order.last() == Some(&k) {
                // The last column fills the rest of the control.
                let others: i32 = t.cols.iter().enumerate().filter(|(j, _)| *j != k).map(|(_, c)| c.cx).sum();
                (client(h).w() - others).max(column_auto_width(h, t, k, true))
            } else {
                column_auto_width(h, t, k, true)
            }
        }
        _ => cx.max(0),
    };
    t.cols[k].cx = w;
    header_item(t, k, false);
    relayout(h);
    1
}

// ---- Painting ----

/// NM_CUSTOMDRAW: NMLVCUSTOMDRAW (NMCUSTOMDRAW, clrText, clrTextBk,
/// iSubItem): the answer and the colours.
fn custom_draw(h: u32, stage: u32, hdc: u32, r: &Rect, item: u32, state: u32, param: usize, colors: (u32, u32), sub: i32) -> (u32, u32, u32) {
    let b = nm_custom_draw(stage, hdc, r, item as usize, state, param).d(colors.0).d(colors.1).d(sub as u32);
    let (res, out) = notify_with(h, NM_CUSTOMDRAW, &b);
    let o = out.as_ptr() as usize;
    (res as u32, rd32(o, CUSTOM_DRAW), rd32(o, CUSTOM_DRAW + 4))
}

fn draw_check(hdc: u32, x: i32, r: &Rect, checked: bool) {
    let mut cr = Rect::new(x, r.t + (r.h() - 13) / 2, x + 13, r.t + (r.h() - 13) / 2 + 13);
    // DFC_BUTTON, DFCS_BUTTONCHECK (| DFCS_CHECKED)
    unsafe { DrawFrameControl(hdc, &mut cr, 4, if checked { 0x400 } else { 0 }) };
}

fn draw_item(hdc: u32, h: u32, t: &Lv, i: usize, pre: u32, focused_wnd: bool, bk: u32) {
    let s = style(h);
    let it = t.items[i].clone();
    let (b, icon, label) = item_rects(h, t, i);
    let selected = it.state & (LVIS_SELECTED | LVIS_DROPHILITED) != 0;
    let show = selected && (focused_wnd || s & LVS_SHOWSELALWAYS != 0 || it.state & LVIS_DROPHILITED != 0);
    let normal = (if t.fg == UNSET { sys(COLOR_WINDOWTEXT) } else { t.fg }, if t.text_bk == CLR_DEFAULT { bk } else { t.text_bk });
    let (mut fg, mut tbk) = if show && (focused_wnd || it.state & LVIS_DROPHILITED != 0) {
        (sys(COLOR_HIGHLIGHTTEXT), sys(COLOR_HIGHLIGHT))
    } else if show {
        (sys(COLOR_BTNTEXT), sys(COLOR_BTNFACE))
    } else {
        normal
    };
    let chosen = (fg, tbk);
    let mut sub_notify = false;
    let mut post = false;
    if pre & 0x20 != 0 {
        let cds = (selected as u32) | if focused_wnd && it.state & LVIS_FOCUSED != 0 { 0x10 } else { 0 };
        let (res, f2, b2) = custom_draw(h, 0x10001, hdc, &b, i as u32, cds, it.param, (fg, tbk), 0);
        if res & 4 != 0 {
            return;
        }
        fg = f2;
        tbk = b2;
        sub_notify = res & 0x20 != 0;
        post = res & 0x10 != 0;
    }
    if s & LVS_OWNERDRAWFIXED != 0 && view(h) == LVS_REPORT {
        let parent = unsafe { GetParent(h) };
        let id = unsafe { GetWindowLongW(h, GWL_ID) };
        let state = selected as u32 | if it.state & LVIS_FOCUSED != 0 && focused_wnd { 0x10 } else { 0 };
        let dis = crate::ctl::draw_item(ODT_LISTVIEW, id, i as u32, state, h, hdc, &b, it.param);
        unsafe { SendMessageW(parent, WM_DRAWITEM, id as usize, dis.ptr()) };
        return;
    }
    let check = t.ext & LVS_EX_CHECKBOXES != 0;
    let full = view(h) == LVS_REPORT && t.ext & LVS_EX_FULLROWSELECT != 0;
    match view(h) {
        LVS_REPORT => {
            let rh = b.h();
            for &k in &t.order {
                let cell = col_rect(h, t, k, b.t, rh);
                if cell.r < 0 || cell.w() <= 0 {
                    continue;
                }
                let highlight = show && (k == 0 || full);
                // A selected row's other columns look as ever (without
                // LVS_EX_FULLROWSELECT), but for the program's own colours.
                let mut own = (fg, tbk);
                if show && !highlight {
                    own = (if fg == chosen.0 { normal.0 } else { fg }, if tbk == chosen.1 { normal.1 } else { tbk });
                }
                let (mut cf, mut cb) = own;
                if sub_notify {
                    let (res, f2, b2) = custom_draw(h, 0x30001, hdc, &cell, i as u32, 0, it.param, own, k as i32);
                    if res & 4 != 0 {
                        continue;
                    }
                    cf = f2;
                    cb = b2;
                }
                let save = unsafe { SaveDC(hdc) };
                unsafe { IntersectClipRect(hdc, cell.l, cell.t, cell.r, cell.b) };
                let mut tl = cell.l + 6;
                if k == 0 {
                    if check {
                        draw_check(hdc, cell.l + 2, &cell, it.state & LVIS_STATEIMAGEMASK == 2 << 12);
                    }
                    let img = image_of(h, t, i, 0);
                    if t.images[1] != 0 && img >= 0 {
                        let (_, iy) = img_size(t.images[1]);
                        crate::imagelist::ImageList_Draw(t.images[1], img, hdc, icon.l, icon.t + (rh - iy) / 2, 1 | (it.state & 0xf00) | if show && focused_wnd { 4 } else { 0 });
                    }
                    tl = label.l + 2;
                } else if t.ext & LVS_EX_SUBITEMIMAGES != 0 && t.images[1] != 0 {
                    let img = image_of(h, t, i, k);
                    if img >= 0 {
                        let (ix, iy) = img_size(t.images[1]);
                        crate::imagelist::ImageList_Draw(t.images[1], img, hdc, cell.l + 2, cell.t + (rh - iy) / 2, 1);
                        tl = cell.l + 4 + ix;
                    }
                }
                let text = text_of(h, t, i, k);
                let just = match t.cols[k].fmt & 3 {
                    1 => DT_RIGHT,
                    2 => DT_CENTER,
                    _ => DT_LEFT,
                };
                let tr = Rect::new(tl, cell.t, cell.r - 6, cell.b);
                if highlight {
                    let hr = if full { if k == 0 { Rect::new(label.l, cell.t, cell.r, cell.b) } else { cell } } else {
                        let fd_w = text_size(hdc, &text).0;
                        Rect::new(label.l, cell.t, (label.l + fd_w + 6).min(cell.r), cell.b)
                    };
                    if cb != CLR_NONE { fill_rgb(hdc, &hr, cb); }
                } else if cb != bk {
                    if cb != CLR_NONE { fill_rgb(hdc, &cell, cb); }
                }
                draw_text(hdc, &text, &tr, just | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS, cf);
                unsafe { RestoreDC(hdc, save) };
            }
            if t.ext & LVS_EX_GRIDLINES != 0 {
                let c = sys(COLOR_BTNFACE);
                fill_rgb(hdc, &Rect::new(b.l, b.b - 1, b.r, b.b), c);
                for &k in &t.order {
                    let cell = col_rect(h, t, k, b.t, rh);
                    fill_rgb(hdc, &Rect::new(cell.r - 1, b.t, cell.r, b.b), c);
                }
            }
            if focused_wnd && it.state & LVIS_FOCUSED != 0 {
                let fr = if full { Rect::new(label.l, b.t, b.r, b.b) } else { col_rect(h, t, 0, b.t, rh) };
                unsafe { DrawFocusRect(hdc, &Rect::new(fr.l.max(label.l), fr.t, fr.r, fr.b)) };
            }
        }
        LVS_ICON => {
            let img = image_of(h, t, i, 0);
            if t.images[0] != 0 && img >= 0 {
                crate::imagelist::ImageList_Draw(t.images[0], img, hdc, icon.l, icon.t, 1 | (it.state & 0xf00) | if show && focused_wnd { 4 } else { 0 });
            }
            if check {
                draw_check(hdc, icon.l - 16, &icon, it.state & LVIS_STATEIMAGEMASK == 2 << 12);
            }
            let text = text_of(h, t, i, 0);
            let mut calc = label;
            unsafe { DrawTextW(hdc, text.as_ptr(), text.len() as i32, &mut calc, DT_CENTER | 0x10 /* DT_WORDBREAK */ | DT_CALCRECT | DT_NOPREFIX) };
            let lw = calc.w().min(label.w());
            let tr = Rect::new(label.l + (label.w() - lw) / 2 - 2, label.t, label.l + (label.w() + lw) / 2 + 2, label.t + calc.h().min(label.h()));
            if show {
                if tbk != CLR_NONE { fill_rgb(hdc, &tr, tbk); }
            }
            draw_text(hdc, &text, &tr, DT_CENTER | 0x10 | DT_NOPREFIX | DT_END_ELLIPSIS, fg);
            if focused_wnd && it.state & LVIS_FOCUSED != 0 {
                unsafe { DrawFocusRect(hdc, &tr) };
            }
        }
        _ => {
            if check {
                draw_check(hdc, b.l + 2, &b, it.state & LVIS_STATEIMAGEMASK == 2 << 12);
            }
            let img = image_of(h, t, i, 0);
            if t.images[1] != 0 && img >= 0 {
                let (_, iy) = img_size(t.images[1]);
                crate::imagelist::ImageList_Draw(t.images[1], img, hdc, icon.l, icon.t + (icon.h() - iy) / 2, 1 | (it.state & 0xf00) | if show && focused_wnd { 4 } else { 0 });
            }
            let text = text_of(h, t, i, 0);
            let tw = text_size(hdc, &text).0;
            let tr = Rect::new(label.l, label.t, (label.l + tw + 4).min(label.r), label.b);
            if show {
                if tbk != CLR_NONE { fill_rgb(hdc, &tr, tbk); }
            }
            draw_text(hdc, &text, &Rect::new(tr.l + 2, tr.t, tr.r, tr.b), DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX | DT_END_ELLIPSIS, fg);
            if focused_wnd && it.state & LVIS_FOCUSED != 0 {
                unsafe { DrawFocusRect(hdc, &tr) };
            }
        }
    }
    if post {
        custom_draw(h, 0x10002, hdc, &b, i as u32, 0, it.param, (fg, tbk), 0);
    }
}

/// A colour not set (the system colour); CLR_NONE is transparent, and
/// CLR_DEFAULT a text background as the list's.
const UNSET: u32 = 0xffff_fffe;
const CLR_NONE: u32 = 0xffff_ffff;
const CLR_DEFAULT: u32 = 0xff00_0000;

fn on_paint(h: u32) {
    let c = client(h);
    let Some(t) = st(h) else { return };
    let focused_wnd = unsafe { GetFocus() } == h;
    paint(h, t.font, |hdc| {
        // CLR_NONE: no background (the program's WM_ERASEBKGND gave one;
        // the Outlook Bar is grey so).
        let bk = if t.bk == UNSET { sys(COLOR_WINDOW) } else { t.bk };
        if bk != CLR_NONE {
            fill_rgb(hdc, &c, bk);
        }
        let (pre, _, _) = custom_draw(h, 1, hdc, &c, 0, 0, 0, (0, 0), 0);
        if pre & 4 != 0 {
            return;
        }
        let hh = header_height(h, t);
        let n = count(h, t);
        let range = if view(h) == LVS_REPORT {
            let rh = row_height(h, t);
            let first = (t.sy / rh) as usize;
            let last = (first + ((c.h() - hh) / rh + 2) as usize).min(n);
            if owner_data(h) && first < last {
                // LVN_ODCACHEHINT: iFrom, iTo.
                let mut b = Vec::new();
                b.extend_from_slice(&(first as u32).to_le_bytes());
                b.extend_from_slice(&((last - 1) as u32).to_le_bytes());
                notify_with(h, LVN_ODCACHEHINT, &b);
            }
            first..last
        } else {
            0..n
        };
        let save = unsafe { SaveDC(hdc) };
        unsafe { IntersectClipRect(hdc, c.l, hh, c.r, c.b) };
        for i in range {
            if i >= count(h, t) {
                break;
            }
            let (b, _, _) = item_rects(h, t, i);
            if b.b < hh || b.t > c.b || b.r < 0 || b.l > c.r {
                continue;
            }
            draw_item(hdc, h, t, i, pre, focused_wnd, bk);
        }
        unsafe { RestoreDC(hdc, save) };
        if pre & 0x10 != 0 {
            custom_draw(h, 2, hdc, &c, 0, 0, 0, (0, 0), 0);
        }
    });
}

// ---- Input ----

/// NMITEMACTIVATE (NM_CLICK, NM_DBLCLK, NM_RCLICK, LVN_ITEMACTIVATE):
/// iItem, iSubItem, states, ptAction, lParam, uKeyFlags.
fn notify_activate(h: u32, code: i32, i: i32, sub: i32, x: i32, y: i32) -> u32 {
    let Some(t) = st(h) else { return 0 };
    let param = if i >= 0 { t.items.get(i as usize).map_or(0, |it| it.param) } else { 0 };
    let keys = (unsafe { GetKeyState(0x10) } < 0) as u32 * 4 | (unsafe { GetKeyState(0x11) } < 0) as u32 * 1;
    let b = Fields::new().d(i as u32).d(sub as u32).d(0).d(0).d(0).d(x as u32).d(y as u32).w(param).d(keys);
    (notify_with(h, code, &b).0) as u32
}

fn click(h: u32, x: i32, y: i32, dbl: bool) {
    unsafe { SetFocus(h) };
    let (i, flags, sub) = hit(h, x, y);
    let ctrl = unsafe { GetKeyState(0x11) } < 0;
    let shift = unsafe { GetKeyState(0x10) } < 0;
    let single = style(h) & LVS_SINGLESEL != 0;
    match i {
        Some(i) => {
            if flags == LVHT_ONITEMSTATEICON {
                if let Some(t) = st(h) {
                    let s = t.items[i].state;
                    let new = if s & LVIS_STATEIMAGEMASK == 2 << 12 { 1 << 12 } else { 2 << 12 };
                    set_item_state(h, i, new, LVIS_STATEIMAGEMASK);
                }
            } else if ctrl && !single {
                let on = st(h).is_some_and(|t| t.items[i].state & LVIS_SELECTED != 0);
                set_item_state(h, i, if on { 0 } else { LVIS_SELECTED } | LVIS_FOCUSED, LVIS_SELECTED | LVIS_FOCUSED);
                if let Some(t) = st(h) {
                    t.anchor = i as i32;
                    t.mark = i as i32;
                }
            } else if shift && !single {
                let a = st(h).map_or(i as i32, |t| if t.anchor >= 0 { t.anchor } else { i as i32 }) as usize;
                let (lo_, hi_) = (a.min(i), a.max(i));
                let n = st(h).map_or(0, |t| t.items.len());
                for k in 0..n {
                    let want = k >= lo_ && k <= hi_;
                    set_item_state(h, k, if want { LVIS_SELECTED } else { 0 }, LVIS_SELECTED);
                }
                set_item_state(h, i, LVIS_FOCUSED, LVIS_FOCUSED);
            } else {
                select_only(h, i);
            }
        }
        None => {
            if !ctrl && !shift {
                let n = st(h).map_or(0, |t| t.items.len());
                for k in 0..n {
                    set_item_state(h, k, 0, LVIS_SELECTED);
                }
            }
        }
    }
    let ii = i.map_or(-1, |v| v as i32);
    if dbl {
        if notify_activate(h, NM_DBLCLK, ii, sub, x, y) == 0 && ii >= 0 {
            notify_activate(h, LVN_ITEMACTIVATE, ii, sub, x, y);
        }
    } else {
        notify_activate(h, NM_CLICK, ii, sub, x, y);
    }
}

fn on_key(h: u32, vk: usize) {
    // LVN_KEYDOWN: wVKey, flags.
    let mut b = [0u8; 8];
    b[0..2].copy_from_slice(&(vk as u16).to_le_bytes());
    notify_with(h, LVN_KEYDOWN, &b);
    let Some(t) = st(h) else { return };
    let n = count(h, t) as i32;
    if n == 0 {
        return;
    }
    let cur = focused(t).map_or(-1, |v| v as i32);
    let c = client(h);
    let (per_row, per_page) = match view(h) {
        LVS_REPORT => (1, ((c.h() - header_height(h, t)) / row_height(h, t)).max(1)),
        LVS_ICON => {
            let (cw, ch) = icon_cell(h, t);
            let pr = (c.w() / cw).max(1);
            (pr, pr * (c.h() / ch).max(1))
        }
        LVS_LIST => {
            let per = (c.h() / row_height(h, t)).max(1);
            (1, per)
        }
        _ => {
            let pr = (c.w() / small_cell(h, t)).max(1);
            (pr, pr * (c.h() / row_height(h, t)).max(1))
        }
    };
    let list = view(h) == LVS_LIST;
    let target = match vk {
        0x26 => cur - per_row,
        0x28 => cur + per_row,
        0x25 => if list { cur - per_page } else { cur - 1 },
        0x27 => if list { cur + per_page } else { cur + 1 },
        0x21 => cur - per_page,
        0x22 => cur + per_page,
        0x24 => 0,
        0x23 => n - 1,
        0x20 => {
            if t.ext & LVS_EX_CHECKBOXES != 0 && cur >= 0 {
                let s = t.items[cur as usize].state;
                let new = if s & LVIS_STATEIMAGEMASK == 2 << 12 { 1 << 12 } else { 2 << 12 };
                set_item_state(h, cur as usize, new, LVIS_STATEIMAGEMASK);
            }
            return;
        }
        0x0d => {
            if notify(h, NM_RETURN) == 0 && cur >= 0 {
                notify_activate(h, LVN_ITEMACTIVATE, cur, 0, 0, 0);
            }
            return;
        }
        _ => return,
    };
    let target = target.clamp(0, n - 1) as usize;
    if unsafe { GetKeyState(0x10) } < 0 && style(h) & LVS_SINGLESEL == 0 {
        let a = if t.anchor >= 0 { t.anchor as usize } else { target };
        for k in 0..n as usize {
            let want = k >= a.min(target) && k <= a.max(target);
            set_item_state(h, k, if want { LVIS_SELECTED } else { 0 }, LVIS_SELECTED);
        }
        set_item_state(h, target, LVIS_FOCUSED, LVIS_FOCUSED);
        ensure_visible(h, target);
    } else if unsafe { GetKeyState(0x11) } < 0 {
        set_item_state(h, target, LVIS_FOCUSED, LVIS_FOCUSED);
        ensure_visible(h, target);
    } else {
        select_only(h, target);
    }
}

fn scroll_by(h: u32, dx: i32, dy: i32) {
    let Some(t) = st(h) else { return };
    t.sx += dx;
    t.sy += dy;
    relayout(h);
}

fn next_item(h: u32, t: &Lv, start: i32, flags: usize) -> i32 {
    let n = count(h, t) as i32;
    let want = flags & 0xff;
    let matches = |i: i32| -> bool {
        let s = t.items[i as usize].state;
        (want & 1 == 0 || s & LVIS_FOCUSED != 0) && (want & 2 == 0 || s & LVIS_SELECTED != 0) && (want & 4 == 0 || s & 4 != 0) && (want & 8 == 0 || s & 8 != 0)
    };
    let dir = flags & 0xf00;
    if dir != 0 && start >= 0 {
        let c = client(h);
        let step = match (view(h), dir) {
            (LVS_REPORT, 0x100) => -1,
            (LVS_REPORT, 0x200) => 1,
            (LVS_ICON, 0x100) | (LVS_ICON, 0x200) => {
                let pr = (c.w() / icon_cell(h, t).0).max(1);
                if dir == 0x100 { -pr } else { pr }
            }
            (_, 0x400) => -1,
            (_, 0x800) => 1,
            (_, 0x100) => -1,
            _ => 1,
        };
        let mut i = start + step;
        while i >= 0 && i < n {
            if matches(i) {
                return i;
            }
            i += step;
        }
        return -1;
    }
    let mut i = start + 1;
    while i < n {
        if matches(i) {
            return i;
        }
        i += 1;
    }
    -1
}

fn find(h: u32, t: &Lv, start: i32, p: usize, wide: bool) -> i32 {
    // LVFINDINFO: flags, psz, lParam, pt, vkDirection.
    let flags = rd32(p, 0);
    let n = count(h, t) as i32;
    let key = if flags & 0x2 != 0 || flags & 0x8 != 0 { text_arg(rdw(p, at(4, 8)), wide).unwrap_or_default() } else { Vec::new() };
    let param = rdw(p, at(8, 16));
    let up = |c: u16| if (b'a' as u16..=b'z' as u16).contains(&c) { c - 32 } else { c };
    let check = |i: i32| -> bool {
        if flags & 1 != 0 {
            return t.items[i as usize].param == param;
        }
        let s = text_of(h, t, i as usize, 0);
        if flags & 0x8 != 0 {
            s.len() >= key.len() && s.iter().zip(&key).all(|(a, b)| up(*a) == up(*b))
        } else {
            s.len() == key.len() && s.iter().zip(&key).all(|(a, b)| up(*a) == up(*b))
        }
    };
    for i in (start + 1)..n {
        if check(i) {
            return i;
        }
    }
    if flags & 0x20 != 0 {
        for i in 0..=start.min(n - 1) {
            if check(i) {
                return i;
            }
        }
    }
    -1
}

fn sort(h: u32, f: usize, lp: usize, by_index: bool) {
    let Some(t) = st(h) else { return };
    let fun: extern "stdcall" fn(usize, usize, usize) -> i32 = unsafe { core::mem::transmute(f) };
    let mut idx: Vec<usize> = (0..t.items.len()).collect();
    let items = t.items.clone();
    // A stable insertion-style merge sort with the program's comparison.
    idx.sort_by(|&a, &b| {
        let (x, y) = if by_index { (a, b) } else { (items[a].param, items[b].param) };
        fun(x, y, lp).cmp(&0)
    });
    let Some(t) = st(h) else { return };
    t.items = idx.into_iter().map(|i| items[i].clone()).collect();
    forget_sizes(t);
    invalidate(h);
}

fn header_notify(h: u32, l: usize) -> Option<u32> {
    let Some(t) = st(h) else { return None };
    if t.header == 0 || rd32(l, 0) != t.header {
        return None;
    }
    let code = rd32(l, at(8, 16)) as i32;
    let item = rd32(l, at(12, 24)) as usize;
    match code {
        // HDN_ITEMCHANGED (A, W), HDN_TRACK: the column's new width.
        -301 | -321 | -308 | -328 => {
            let pi = rdw(l, at(20, 32));
            if pi != 0 && rd32(pi, 0) & 1 != 0 && item < t.cols.len() {
                t.cols[item].cx = rd32(pi, 4) as i32;
                relayout(h);
            }
            Some(0)
        }
        // HDN_ITEMCLICK: LVN_COLUMNCLICK.
        -302 | -322 => {
            if style(h) & LVS_NOSORTHEADER == 0 {
                notify_lv(h, LVN_COLUMNCLICK, -1, item as i32, 0, 0, 0, 0);
            }
            Some(0)
        }
        // HDN_DIVIDERDBLCLICK: fit the column.
        -305 | -325 => {
            set_column_width(h, item, -1);
            Some(0)
        }
        _ => None,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2CctlListViewProc(h: u32, m: u32, w: usize, l: usize) -> usize {
    // Before (a notification on the way may paint) and after the change.
    let sizes = changes_sizes(m);
    if sizes {
        st(h).map(|t| forget_sizes(t));
    }
    let r = list_view_proc(h, m, w, l);
    if sizes {
        st(h).map(|t| forget_sizes(t));
    }
    // (Colours are not sign-extended.)
    if matches!(m, LVM_GETBKCOLOR | LVM_GETTEXTCOLOR | LVM_GETTEXTBKCOLOR) { r as usize } else { crate::handle(r) }
}

fn list_view_proc(h: u32, m: u32, w: usize, l: usize) -> u32 {
    match m {
        WM_NCCREATE => {
            set_state(h, Lv {
                wheel: 0,
                items: Vec::new(),
                cols: Vec::new(),
                order: Vec::new(),
                header: 0,
                images: [0; 3],
                bk: UNSET,
                fg: UNSET,
                text_bk: CLR_DEFAULT,
                sx: 0,
                sy: 0,
                mark: -1,
                ext: 0,
                font: 0,
                unicode_notify: false,
                unicode: false,
                callback_mask: 0,
                hot: -1,
                spacing: (0, 0),
                anchor: -1,
                in_layout: false,
                bars: (false, false),
                cell_w: core::cell::Cell::new(None),
                font_h: core::cell::Cell::new(None),
            });
            return unsafe { DefWindowProcW(h, m, w, l) as u32 };
        }
        WM_NCDESTROY => {
            drop_state::<Lv>(h);
            return unsafe { DefWindowProcW(h, m, w, l) as u32 };
        }
        WM_CREATE => {
            let parent = unsafe { GetParent(h) };
            let f = unsafe { SendMessageW(parent, WM_NOTIFYFORMAT, h as usize, 3) };
            let cls = wz("SysHeader32");
            // WS_CHILD | WS_VISIBLE | HDS_FULLDRAG, and HDS_BUTTONS unless
            // LVS_NOSORTHEADER.
            let hs = 0x5000_0080 | if style(h) & LVS_NOSORTHEADER != 0 { 0 } else { 2 };
            let hdr = unsafe { CreateWindowExW(0, cls.as_ptr(), [0u16].as_ptr(), hs, 0, 0, 0, 0, h, 0, crate::classes::HMOD.load(core::sync::atomic::Ordering::Relaxed) as usize, 0) };
            if let Some(t) = st(h) {
                t.unicode_notify = f == 2;
                t.header = hdr;
            }
            relayout(h);
            return 0;
        }
        _ => {}
    }
    let Some(t) = st(h) else { return unsafe { DefWindowProcW(h, m, w, l) as u32 } };
    match m {
        WM_PAINT | WM_PRINTCLIENT => {
            paint_message(m, w);
            on_paint(h);
            0
        }
        WM_ERASEBKGND => 1,
        WM_SIZE | WM_STYLECHANGED => {
            relayout(h);
            0
        }
        WM_SETFONT => {
            t.font = w as u32;
            if t.header != 0 {
                unsafe { SendMessageW(t.header, WM_SETFONT, w, 0) };
            }
            relayout(h);
            0
        }
        WM_GETFONT => t.font,
        WM_SETFOCUS | WM_KILLFOCUS => {
            invalidate(h);
            notify(h, if m == WM_SETFOCUS { NM_SETFOCUS } else { NM_KILLFOCUS });
            0
        }
        WM_GETDLGCODE => 1 | 4,
        WM_NOTIFYFORMAT => {
            if l == 3 {
                let parent = unsafe { GetParent(h) };
                t.unicode_notify = unsafe { SendMessageW(parent, WM_NOTIFYFORMAT, h as usize, 3) } == 2;
            }
            if t.unicode_notify { 2 } else { 1 }
        }
        WM_NOTIFY => header_notify(h, l).unwrap_or_else(|| unsafe { DefWindowProcW(h, m, w, l) as u32 }),
        WM_LBUTTONDOWN => {
            click(h, lo(l), hi(l), false);
            0
        }
        WM_LBUTTONDBLCLK => {
            click(h, lo(l), hi(l), true);
            0
        }
        WM_RBUTTONDOWN => {
            unsafe { SetFocus(h) };
            let (i, _, _) = hit(h, lo(l), hi(l));
            if let Some(i) = i {
                if st(h).is_some_and(|t| t.items[i].state & LVIS_SELECTED == 0) {
                    select_only(h, i);
                }
            }
            0
        }
        WM_RBUTTONUP => {
            let (i, _, sub) = hit(h, lo(l), hi(l));
            if notify_activate(h, NM_RCLICK, i.map_or(-1, |v| v as i32), sub, lo(l), hi(l)) == 0 {
                let mut p = [lo(l), hi(l)];
                unsafe { ClientToScreen(h, &mut p) };
                let parent = unsafe { GetParent(h) };
                unsafe { SendMessageW(parent, 0x7b, h as usize, ((p[0] as u32 & 0xffff) | (p[1] as u32) << 16) as usize) };
            }
            0
        }
        WM_KEYDOWN => {
            on_key(h, w);
            0
        }
        WM_VSCROLL | WM_HSCROLL => {
            let c = client(h);
            let vert = m == WM_VSCROLL;
            let unit = if vert { if view(h) == LVS_ICON { icon_cell(h, t).1 / 2 } else { row_height(h, t) } } else if view(h) == LVS_LIST { small_cell(h, t) } else { 16 };
            let page = if vert { c.h() - header_height(h, t) } else { c.w() };
            let cur = if vert { t.sy } else { t.sx };
            let to = match w & 0xffff {
                0 => cur - unit,
                1 => cur + unit,
                2 => cur - page,
                3 => cur + page,
                4 | 5 => (w >> 16) as i32,
                6 => 0,
                7 => i32::MAX / 2,
                _ => cur,
            };
            if vert {
                t.sy = to;
            } else {
                t.sx = to;
            }
            relayout(h);
            0
        }
        // The wheel scrolls lines of WM_VSCROLL (three a notch: rows of
        // the report and details views, half icon cells of the icon
        // views); the list view, whose columns run across, scrolls a
        // column a notch sideways, as Windows' does. WM_MOUSEHWHEEL
        // scrolls across.
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            let across = m == WM_MOUSEHWHEEL || view(h) == LVS_LIST;
            let per = if across && view(h) == LVS_LIST { 1 } else { 3 };
            // Up the wheel is back (SB_LINEUP/LEFT, 0), right is on.
            let amount = if m == WM_MOUSEHWHEEL { -hi(w) } else { hi(w) };
            let n = wheel_lines(&mut t.wheel, amount, per);
            let sm = if across { WM_HSCROLL } else { WM_VSCROLL };
            for _ in 0..n.abs() {
                unsafe { SendMessageW(h, sm, if n > 0 { 0 } else { 1 }, 0) };
            }
            0
        }
        LVM_GETBKCOLOR => if t.bk == UNSET { sys(COLOR_WINDOW) } else { t.bk },
        LVM_SETBKCOLOR => {
            t.bk = l as u32;
            invalidate(h);
            1
        }
        LVM_GETTEXTCOLOR => if t.fg == UNSET { sys(COLOR_WINDOWTEXT) } else { t.fg },
        LVM_SETTEXTCOLOR => {
            t.fg = l as u32;
            invalidate(h);
            1
        }
        LVM_GETTEXTBKCOLOR => t.text_bk,
        LVM_SETTEXTBKCOLOR => {
            t.text_bk = l as u32;
            invalidate(h);
            1
        }
        LVM_GETIMAGELIST => t.images.get(w as usize).copied().unwrap_or(0),
        LVM_SETIMAGELIST => {
            let k = (w as usize).min(2);
            let old = core::mem::replace(&mut t.images[k], l as u32);
            relayout(h);
            old
        }
        LVM_GETITEMCOUNT => count(h, t) as u32,
        LVM_SETITEMCOUNT => {
            if owner_data(h) {
                t.items.resize_with(w as usize, || Item { image: 0, text: None, ..Item::default() });
                relayout(h);
            }
            1
        }
        LVM_INSERTITEMA | LVM_INSERTITEMW => {
            if l == 0 || owner_data(h) {
                return u32::MAX;
            }
            insert(h, l, m == LVM_INSERTITEMW)
        }
        LVM_DELETEITEM => delete(h, w as usize) as u32,
        LVM_DELETEALLITEMS => {
            // LVN_DELETEALLITEMS: TRUE means no LVN_DELETEITEM each.
            let quiet = notify_lv(h, LVN_DELETEALLITEMS, -1, 0, 0, 0, 0, 0) != 0;
            let Some(t) = st(h) else { return 0 };
            if !quiet && !owner_data(h) {
                while st(h).is_some_and(|t| !t.items.is_empty()) {
                    let last = st(h).map_or(0, |t| t.items.len() - 1);
                    delete(h, last);
                }
            } else {
                t.items.clear();
            }
            if let Some(t) = st(h) {
                t.mark = -1;
                t.anchor = -1;
                t.sx = 0;
                t.sy = 0;
            }
            relayout(h);
            1
        }
        LVM_GETITEMA | LVM_GETITEMW => {
            if l == 0 {
                return 0;
            }
            get_item(h, l, m == LVM_GETITEMW)
        }
        LVM_SETITEMA | LVM_SETITEMW => {
            if l == 0 {
                return 0;
            }
            set_item(h, l, m == LVM_SETITEMW)
        }
        LVM_GETITEMTEXTA | LVM_GETITEMTEXTW => {
            if l == 0 || w as usize >= count(h, t) {
                return 0;
            }
            let s = text_of(h, t, w as usize, rd32(l, 8) as usize);
            put_text(&s, rdw(l, at(20, 24)), rd32(l, at(24, 32)) as i32, m == LVM_GETITEMTEXTW)
        }
        LVM_SETITEMTEXTA | LVM_SETITEMTEXTW => {
            if l == 0 || w as usize >= t.items.len() {
                return 0;
            }
            if owner_data(h) {
                return 1;
            }
            let sub = rd32(l, 8) as usize;
            let mut it = t.items[w as usize].clone();
            let p = Fields::new().d(LVIF_TEXT).d(w as u32).d(sub as u32).d(0).d(0).w(rdw(l, at(20, 24))).d(0).d(0).w(0).d(0);
            read_item(p.ptr(), m == LVM_SETITEMTEXTW, &mut it, sub);
            t.items[w as usize] = it;
            let r = item_rects(h, t, w as usize).0;
            invalidate_rect(h, &r);
            1
        }
        LVM_SETITEMSTATE => {
            if l == 0 {
                return 0;
            }
            let (s, mask) = (rd32(l, 12), rd32(l, 16));
            if w as i32 == -1 {
                for k in 0..t.items.len() {
                    set_item_state(h, k, s, mask);
                }
            } else {
                set_item_state(h, w as usize, s, mask);
            }
            if mask & LVIS_SELECTED != 0 && s & LVIS_SELECTED != 0 {
                if let Some(t) = st(h) {
                    if (w as i32) >= 0 {
                        t.mark = w as i32;
                    }
                }
            }
            1
        }
        LVM_GETITEMSTATE => t.items.get(w as usize).map_or(0, |it| it.state & l as u32),
        LVM_GETCALLBACKMASK => t.callback_mask,
        LVM_SETCALLBACKMASK => {
            t.callback_mask = w as u32;
            1
        }
        LVM_GETNEXTITEM => next_item(h, t, w as i32, l) as u32,
        LVM_FINDITEMA | LVM_FINDITEMW => {
            if l == 0 {
                return u32::MAX;
            }
            find(h, t, w as i32, l, m == LVM_FINDITEMW) as u32
        }
        LVM_GETITEMRECT => {
            if w as usize >= count(h, t) || l == 0 {
                return 0;
            }
            let (b, icon, label) = item_rects(h, t, w as usize);
            let r = match rd32(l, 0) {
                1 => icon,
                2 => label,
                3 => Rect::new(icon.l.min(label.l), b.t, if view(h) == LVS_REPORT && t.ext & LVS_EX_FULLROWSELECT == 0 { label.r } else { b.r }, b.b),
                _ => b,
            };
            r.write(l);
            1
        }
        LVM_GETSUBITEMRECT => {
            if w as usize >= count(h, t) || l == 0 {
                return 0;
            }
            let (sub, code) = (rd32(l, 4) as usize, rd32(l, 0));
            let (b, icon, label) = item_rects(h, t, w as usize);
            let r = if sub == 0 {
                match code {
                    1 => icon,
                    2 => label,
                    _ => b,
                }
            } else if sub < t.cols.len() {
                col_rect(h, t, sub, b.t, b.h())
            } else {
                return 0;
            };
            r.write(l);
            1
        }
        LVM_GETITEMPOSITION => {
            if w as usize >= count(h, t) || l == 0 {
                return 0;
            }
            let (b, _, _) = item_rects(h, t, w as usize);
            let (dx, dy) = pos_offset(h, t);
            wr32(l, 0, (b.l + t.sx + dx) as u32);
            wr32(l, 4, (b.t + t.sy + dy) as u32);
            1
        }
        LVM_SETITEMPOSITION | LVM_SETITEMPOSITION32 => {
            let v = view(h);
            if (v != LVS_ICON && v != LVS_SMALLICON) || w as usize >= t.items.len() {
                return 0;
            }
            // SETITEMPOSITION packs the point in lParam; ...32 points at a POINT.
            let (x, y) = if m == LVM_SETITEMPOSITION {
                (lo(l), hi(l))
            } else if l != 0 {
                (rd32(l, 0) as i32, rd32(l, 4) as i32)
            } else {
                return 0;
            };
            let (dx, dy) = pos_offset(h, t);
            t.items[w as usize].pos = Some((x - dx, y - dy));
            invalidate(h);
            1
        }
        LVM_GETSTRINGWIDTHA | LVM_GETSTRINGWIDTHW => {
            let s = text_arg(l, m == LVM_GETSTRINGWIDTHW).unwrap_or_default();
            let fd = FontDc::new(h, t.font);
            text_size(fd.hdc, &s).0 as u32
        }
        LVM_HITTEST | LVM_SUBITEMHITTEST => {
            // LVHITTESTINFO: pt, flags, iItem, iSubItem.
            if l == 0 {
                return u32::MAX;
            }
            let (i, flags, sub) = hit(h, rd32(l, 0) as i32, rd32(l, 4) as i32);
            let v = i.map_or(u32::MAX, |x| x as u32);
            wr32(l, 8, flags);
            wr32(l, 12, v);
            if m == LVM_SUBITEMHITTEST {
                wr32(l, 16, sub.max(0) as u32);
            }
            v
        }
        LVM_ENSUREVISIBLE => {
            if (w as usize) < count(h, t) {
                ensure_visible(h, w as usize);
            }
            1
        }
        LVM_SCROLL => {
            let dy = if view(h) == LVS_REPORT { l as i32 } else { l as i32 };
            scroll_by(h, w as i32, dy);
            1
        }
        LVM_REDRAWITEMS | LVM_UPDATE => {
            invalidate(h);
            1
        }
        LVM_ARRANGE => {
            relayout(h);
            1
        }
        LVM_EDITLABELA | LVM_EDITLABELW | LVM_GETEDITCONTROL | LVM_CREATEDRAGIMAGE => 0,
        LVM_GETCOLUMNA | LVM_GETCOLUMNW => {
            let Some(c) = t.cols.get(w as usize) else { return 0 };
            if l == 0 {
                return 0;
            }
            let mask = rd32(l, 0);
            if mask & LVCF_FMT != 0 {
                wr32(l, 4, c.fmt);
            }
            if mask & LVCF_WIDTH != 0 {
                wr32(l, 8, c.cx as u32);
            }
            if mask & LVCF_TEXT != 0 {
                put_text(&c.text, rdw(l, at(12, 16)), rd32(l, at(16, 24)) as i32, m == LVM_GETCOLUMNW);
            }
            if mask & LVCF_SUBITEM != 0 {
                wr32(l, at(20, 28), c.sub as u32);
            }
            if mask & LVCF_IMAGE != 0 {
                wr32(l, at(24, 32), c.image as u32);
            }
            if mask & LVCF_ORDER != 0 {
                wr32(l, at(28, 36), t.order.iter().position(|&o| o == w as usize).unwrap_or(0) as u32);
            }
            1
        }
        LVM_SETCOLUMNA | LVM_SETCOLUMNW => {
            let k = w as usize;
            if k >= t.cols.len() || l == 0 {
                return 0;
            }
            let mut c = t.cols[k].clone();
            let mask = read_column(l, m == LVM_SETCOLUMNW, &mut c);
            if mask & LVCF_ORDER != 0 {
                let o = (rd32(l, at(28, 36)) as usize).min(t.order.len() - 1);
                t.order.retain(|&x| x != k);
                t.order.insert(o, k);
            }
            t.cols[k] = c;
            header_item(t, k, false);
            relayout(h);
            1
        }
        LVM_INSERTCOLUMNA | LVM_INSERTCOLUMNW => {
            if l == 0 {
                return u32::MAX;
            }
            let mut c = Column { image: -1, ..Column::default() };
            let mask = read_column(l, m == LVM_INSERTCOLUMNW, &mut c);
            let k = (w as usize).min(t.cols.len());
            if k == 0 {
                // The first column is always left-aligned.
                c.fmt &= !3;
            }
            t.cols.insert(k, c);
            for o in t.order.iter_mut() {
                if *o >= k {
                    *o += 1;
                }
            }
            let pos = if mask & LVCF_ORDER != 0 { (rd32(l, at(28, 36)) as usize).min(t.order.len()) } else { t.order.len().min(k) };
            t.order.insert(pos, k);
            // Sub-items shift along.
            if k > 0 {
                for it in t.items.iter_mut() {
                    if it.subs.len() >= k {
                        it.subs.insert(k - 1, Some(Vec::new()));
                    }
                }
            }
            header_item(t, k, true);
            relayout(h);
            k as u32
        }
        LVM_DELETECOLUMN => {
            let k = w as usize;
            if k >= t.cols.len() {
                return 0;
            }
            t.cols.remove(k);
            t.order.retain(|&o| o != k);
            for o in t.order.iter_mut() {
                if *o > k {
                    *o -= 1;
                }
            }
            if k > 0 {
                for it in t.items.iter_mut() {
                    if it.subs.len() >= k {
                        it.subs.remove(k - 1);
                    }
                }
            }
            if t.header != 0 {
                unsafe { SendMessageW(t.header, header::HDM_DELETEITEM, (k as u32) as usize, 0) };
            }
            relayout(h);
            1
        }
        LVM_GETCOLUMNWIDTH => {
            if view(h) == LVS_LIST {
                return small_cell(h, t) as u32;
            }
            t.cols.get(w as usize).map_or(0, |c| c.cx as u32)
        }
        LVM_SETCOLUMNWIDTH => set_column_width(h, w as usize, lo(l)),
        LVM_GETHEADER => t.header,
        LVM_GETVIEWRECT => {
            let (cw, ch) = content_size(h, t);
            Rect::new(-t.sx, -t.sy, cw - t.sx, ch - t.sy).write(l);
            1
        }
        LVM_GETTOPINDEX => match view(h) {
            LVS_REPORT => (t.sy / row_height(h, t)) as u32,
            LVS_LIST => {
                let per = ((client(h).h()) / row_height(h, t)).max(1);
                ((t.sx / small_cell(h, t).max(1)) * per) as u32
            }
            _ => 0,
        },
        LVM_GETCOUNTPERPAGE => {
            let c = client(h);
            match view(h) {
                LVS_REPORT => ((c.h() - header_height(h, t)) / row_height(h, t)).max(0) as u32,
                LVS_LIST => ((c.h() / row_height(h, t)) * (c.w() / small_cell(h, t).max(1))).max(0) as u32,
                _ => count(h, t) as u32,
            }
        }
        LVM_GETORIGIN => {
            if view(h) == LVS_REPORT || view(h) == LVS_LIST {
                return 0;
            }
            wr32(l, 0, t.sx as u32);
            wr32(l, 4, t.sy as u32);
            1
        }
        LVM_SORTITEMS => {
            sort(h, l, w, false);
            1
        }
        LVM_SORTITEMSEX => {
            sort(h, l, w, true);
            1
        }
        LVM_GETSELECTEDCOUNT => t.items.iter().filter(|it| it.state & LVIS_SELECTED != 0).count() as u32,
        LVM_GETITEMSPACING => {
            let (cw, ch) = if w != 0 { (small_cell(h, t), row_height(h, t)) } else { icon_cell(h, t) };
            (cw as u32 & 0xffff) | (ch as u32) << 16
        }
        LVM_SETICONSPACING => {
            let old = icon_cell(h, t);
            t.spacing = if l as u32 == u32::MAX { (0, 0) } else { (lo(l), hi(l)) };
            relayout(h);
            (old.0 as u32 & 0xffff) | (old.1 as u32) << 16
        }
        LVM_SETEXTENDEDLISTVIEWSTYLE => {
            let old = t.ext;
            t.ext = if w == 0 { l as u32 } else { (t.ext & (!w) as u32) | ((l & w)) as u32 };
            if t.ext & LVS_EX_CHECKBOXES != 0 && old & LVS_EX_CHECKBOXES == 0 {
                for it in t.items.iter_mut() {
                    if it.state & LVIS_STATEIMAGEMASK == 0 {
                        it.state |= 1 << 12;
                    }
                }
            }
            relayout(h);
            old
        }
        LVM_GETEXTENDEDLISTVIEWSTYLE => t.ext,
        LVM_SETCOLUMNORDERARRAY => {
            if l == 0 || w as usize != t.cols.len() {
                return 0;
            }
            t.order = (0..w).map(|k| rd32(l, 4 * k) as usize).filter(|&k| k < t.cols.len()).collect();
            if t.header != 0 {
                unsafe { SendMessageW(t.header, header::HDM_SETORDERARRAY, w, l) };
            }
            relayout(h);
            1
        }
        LVM_GETCOLUMNORDERARRAY => {
            if l == 0 {
                return 0;
            }
            for (k, &o) in t.order.iter().take(w as usize).enumerate() {
                wr32(l, (4 * k as u32) as usize, o as u32);
            }
            1
        }
        LVM_SETHOTITEM => core::mem::replace(&mut t.hot, w as i32) as u32,
        LVM_GETHOTITEM => t.hot as u32,
        LVM_SETHOTCURSOR | LVM_GETHOTCURSOR => 0,
        LVM_APPROXIMATEVIEWRECT => {
            let (cw, ch) = content_size(h, t);
            (cw as u32 & 0xffff) | (ch as u32) << 16
        }
        LVM_GETSELECTIONMARK => t.mark as u32,
        LVM_SETSELECTIONMARK => core::mem::replace(&mut t.mark, l as i32) as u32,
        LVM_SETWORKAREAS | LVM_GETWORKAREAS | LVM_GETNUMBEROFWORKAREAS => 0,
        LVM_SETBKIMAGEA | LVM_GETBKIMAGEA | LVM_SETBKIMAGEW | LVM_GETBKIMAGEW => 0,
        LVM_SETHOVERTIME | LVM_GETHOVERTIME | LVM_SETTOOLTIPS | LVM_GETTOOLTIPS => 0,
        LVM_GETISEARCHSTRINGA | LVM_GETISEARCHSTRINGW => 0,
        CCM_SETUNICODEFORMAT => core::mem::replace(&mut t.unicode, w != 0) as u32,
        CCM_GETUNICODEFORMAT => t.unicode as u32,
        // WM_SETREDRAW, the control's own: it does not show a hidden one.
        0x000b => 0,
        _ => unsafe { DefWindowProcW(h, m, w, l) as u32 },
    }
}

