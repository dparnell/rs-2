//! The toolbar (ToolbarWindow32, TOOLBARCLASSNAME): buttons with images
//! from image lists (normal, hot, disabled; or bitmaps added with
//! TB_ADDBITMAP, kept in an image list of its own) and text, separators,
//! check and check-group buttons, drop-down buttons (TBN_DROPDOWN),
//! rows that wrap (TBSTYLE_WRAPABLE, TBSTATE_WRAP), flat buttons with
//! hot tracking (TBSTYLE_FLAT), the text beside the image (TBSTYLE_LIST)
//! and NM_CUSTOMDRAW. A click is WM_COMMAND (the button's command,
//! BN_CLICKED) to the parent or the window TB_SETPARENT named. With
//! TBSTYLE_TOOLTIPS it makes a tooltip control with a tool for each
//! button; a tip's text is TBN_GETINFOTIP's, else the parent's answer to
//! TTN_GETDISPINFO, else the button's text. No customization dialog.

use alloc::vec::Vec;

use crate::ctl::*;
use crate::win::*;

const TB_ENABLEBUTTON: u32 = 0x401;
const TB_CHECKBUTTON: u32 = 0x402;
const TB_PRESSBUTTON: u32 = 0x403;
const TB_HIDEBUTTON: u32 = 0x404;
const TB_INDETERMINATE: u32 = 0x405;
const TB_MARKBUTTON: u32 = 0x406;
const TB_ISBUTTONENABLED: u32 = 0x409;
const TB_ISBUTTONCHECKED: u32 = 0x40a;
const TB_ISBUTTONPRESSED: u32 = 0x40b;
const TB_ISBUTTONHIDDEN: u32 = 0x40c;
const TB_ISBUTTONINDETERMINATE: u32 = 0x40d;
const TB_ISBUTTONHIGHLIGHTED: u32 = 0x40e;
const TB_SETSTATE: u32 = 0x411;
const TB_GETSTATE: u32 = 0x412;
pub const TB_ADDBITMAP: u32 = 0x413;
const TB_ADDBUTTONSA: u32 = 0x414;
const TB_INSERTBUTTONA: u32 = 0x415;
const TB_DELETEBUTTON: u32 = 0x416;
const TB_GETBUTTON: u32 = 0x417;
const TB_BUTTONCOUNT: u32 = 0x418;
const TB_COMMANDTOINDEX: u32 = 0x419;
const TB_SAVERESTOREA: u32 = 0x41a;
const TB_CUSTOMIZE: u32 = 0x41b;
const TB_ADDSTRINGA: u32 = 0x41c;
const TB_GETITEMRECT: u32 = 0x41d;
pub const TB_BUTTONSTRUCTSIZE: u32 = 0x41e;
pub const TB_SETBUTTONSIZE: u32 = 0x41f;
pub const TB_SETBITMAPSIZE: u32 = 0x420;
const TB_AUTOSIZE: u32 = 0x421;
const TB_GETTOOLTIPS: u32 = 0x423;
const TB_SETTOOLTIPS: u32 = 0x424;
const TB_SETPARENT: u32 = 0x425;
const TB_SETROWS: u32 = 0x427;
const TB_GETROWS: u32 = 0x428;
const TB_GETBITMAPFLAGS: u32 = 0x429;
const TB_SETCMDID: u32 = 0x42a;
const TB_CHANGEBITMAP: u32 = 0x42b;
const TB_GETBITMAP: u32 = 0x42c;
const TB_GETBUTTONTEXTA: u32 = 0x42d;
const TB_REPLACEBITMAP: u32 = 0x42e;
const TB_SETINDENT: u32 = 0x42f;
const TB_SETIMAGELIST: u32 = 0x430;
const TB_GETIMAGELIST: u32 = 0x431;
const TB_LOADIMAGES: u32 = 0x432;
const TB_GETRECT: u32 = 0x433;
const TB_SETHOTIMAGELIST: u32 = 0x434;
const TB_GETHOTIMAGELIST: u32 = 0x435;
const TB_SETDISABLEDIMAGELIST: u32 = 0x436;
const TB_GETDISABLEDIMAGELIST: u32 = 0x437;
const TB_SETSTYLE: u32 = 0x438;
const TB_GETSTYLE: u32 = 0x439;
const TB_GETBUTTONSIZE: u32 = 0x43a;
const TB_SETBUTTONWIDTH: u32 = 0x43b;
const TB_SETMAXTEXTROWS: u32 = 0x43c;
const TB_GETTEXTROWS: u32 = 0x43d;
const TB_GETBUTTONINFOW: u32 = 0x43f;
const TB_SETBUTTONINFOW: u32 = 0x440;
const TB_GETBUTTONINFOA: u32 = 0x441;
const TB_SETBUTTONINFOA: u32 = 0x442;
const TB_INSERTBUTTONW: u32 = 0x443;
pub const TB_ADDBUTTONSW: u32 = 0x444;
const TB_HITTEST: u32 = 0x445;
const TB_SETDRAWTEXTFLAGS: u32 = 0x446;
const TB_GETHOTITEM: u32 = 0x447;
const TB_SETHOTITEM: u32 = 0x448;
const TB_SETANCHORHIGHLIGHT: u32 = 0x449;
const TB_GETANCHORHIGHLIGHT: u32 = 0x44a;
const TB_GETBUTTONTEXTW: u32 = 0x44b;
const TB_SAVERESTOREW: u32 = 0x44c;
const TB_ADDSTRINGW: u32 = 0x44d;
const TB_MAPACCELERATORA: u32 = 0x44e;
const TB_GETINSERTMARK: u32 = 0x44f;
const TB_SETINSERTMARK: u32 = 0x450;
const TB_INSERTMARKHITTEST: u32 = 0x451;
const TB_MOVEBUTTON: u32 = 0x452;
const TB_GETMAXSIZE: u32 = 0x453;
const TB_SETEXTENDEDSTYLE: u32 = 0x454;
const TB_GETEXTENDEDSTYLE: u32 = 0x455;
const TB_GETPADDING: u32 = 0x456;
const TB_SETPADDING: u32 = 0x457;
const TB_SETINSERTMARKCOLOR: u32 = 0x458;
const TB_GETINSERTMARKCOLOR: u32 = 0x459;
const TB_MAPACCELERATORW: u32 = 0x45a;
const TB_GETSTRINGW: u32 = 0x45b;
const TB_GETSTRINGA: u32 = 0x45c;
const CCM_SETUNICODEFORMAT: u32 = 0x2005;
const CCM_GETUNICODEFORMAT: u32 = 0x2006;

const TBSTATE_CHECKED: u8 = 0x1;
const TBSTATE_PRESSED: u8 = 0x2;
const TBSTATE_ENABLED: u8 = 0x4;
const TBSTATE_HIDDEN: u8 = 0x8;
const TBSTATE_INDETERMINATE: u8 = 0x10;
const TBSTATE_WRAP: u8 = 0x20;
const TBSTATE_MARKED: u8 = 0x80;

const BTNS_SEP: u8 = 0x1;
const BTNS_CHECK: u8 = 0x2;
const BTNS_GROUP: u8 = 0x4;
const BTNS_DROPDOWN: u8 = 0x8;
const BTNS_AUTOSIZE: u8 = 0x10;
const BTNS_SHOWTEXT: u8 = 0x40;
const BTNS_WHOLEDROPDOWN: u8 = 0x80;

const TBSTYLE_TOOLTIPS: u32 = 0x100;
const TBSTYLE_WRAPABLE: u32 = 0x200;
const TBSTYLE_FLAT: u32 = 0x800;
const TBSTYLE_LIST: u32 = 0x1000;
const TBSTYLE_TRANSPARENT: u32 = 0x8000;
const CCS_TOP: u32 = 0x1;
const CCS_NORESIZE: u32 = 0x4;
const CCS_NOPARENTALIGN: u32 = 0x8;
const CCS_NODIVIDER: u32 = 0x40;

const TBSTYLE_EX_DRAWDDARROWS: u32 = 0x1;
const TBSTYLE_EX_MIXEDBUTTONS: u32 = 0x8;

const TBIF_IMAGE: u32 = 0x1;
const TBIF_TEXT: u32 = 0x2;
const TBIF_STATE: u32 = 0x4;
const TBIF_STYLE: u32 = 0x8;
const TBIF_LPARAM: u32 = 0x10;
const TBIF_COMMAND: u32 = 0x20;
const TBIF_SIZE: u32 = 0x40;
const TBIF_BYINDEX: u32 = 0x8000_0000;

const TBN_DROPDOWN: i32 = -710;
const TBN_HOTITEMCHANGE: i32 = -713;
const NM_CUSTOMDRAW: i32 = -12;
const WM_MOUSELEAVE: u32 = 0x2a3;

const DD_ARROW: i32 = 13;
const I_IMAGENONE: i32 = -2;

#[derive(Clone)]
struct Btn {
    image: i32,
    cmd: i32,
    state: u8,
    style: u8,
    data: usize,
    /// Its own text, or an index in `strings`.
    text: Option<Vec<u16>>,
    string: i32,
    cx: i32,
    rect: Rect,
}

struct Bar {
    buttons: Vec<Btn>,
    strings: Vec<Vec<u16>>,
    struct_size: u32,
    bmp: (i32, i32),
    btn: (i32, i32),
    /// TB_SETBUTTONSIZE was used, with this size.
    btn_set: bool,
    set_btn: (i32, i32),
    width_range: (i32, i32),
    images: [u32; 3],
    /// TB_ADDBITMAP's image list (made here).
    own_iml: u32,
    indent: i32,
    rows: i32,
    ext: u32,
    max_text_rows: i32,
    padding: (i32, i32),
    hot: i32,
    pressed: i32,
    /// The press is on a drop-down arrow.
    pressed_arrow: bool,
    notify_to: u32,
    font: u32,
    unicode: bool,
    unicode_notify: bool,
    dt_flags: u32,
    tracking: bool,
    /// The tooltip control (and whether it is the toolbar's own), and
    /// the commands it has tools for.
    tips: u32,
    own_tips: bool,
    tip_ids: Vec<u32>,
}

fn st(h: u32) -> Option<&'static mut Bar> {
    state::<Bar>(h)
}

fn iml(t: &Bar) -> u32 {
    if t.images[0] != 0 { t.images[0] } else { t.own_iml }
}

fn btn_text(t: &Bar, b: &Btn) -> Vec<u16> {
    match &b.text {
        Some(s) => s.clone(),
        None if b.string >= 0 => t.strings.get(b.string as usize).cloned().unwrap_or_default(),
        None => Vec::new(),
    }
}

/// Whether the toolbar shows text for a button.
fn shows_text(h: u32, t: &Bar, b: &Btn) -> bool {
    if t.max_text_rows == 0 || btn_text(t, b).is_empty() {
        return false;
    }
    if t.ext & TBSTYLE_EX_MIXEDBUTTONS != 0 && style(h) & TBSTYLE_LIST != 0 {
        return b.style & BTNS_SHOWTEXT != 0;
    }
    true
}

/// The text area's height (the tallest text) and each button's size.
fn layout(h: u32) {
    let s = style(h);
    let c = client(h);
    let Some(t) = st(h) else { return };
    let list = s & TBSTYLE_LIST != 0;
    let fd = FontDc::new(h, t.font);
    let text_h = font_height(h, t.font);
    let any_text = t.buttons.iter().any(|b| shows_text(h, t, b));
    // The standard button: the bitmap and its borders, with text below
    // (or beside, TBSTYLE_LIST).
    // A size set with TB_SETBUTTONSIZE is never less than that (the
    // bitmap and its borders, and text below it): Windows grows it, and
    // VCL's TToolBar sets 1 x 1 and reads the size back.
    // Without text below: the bitmap and the padding (7 x 6), at least
    // 22 high (16 x 15 and 16 x 16 bitmaps make 23 x 22 buttons, 24 x 24
    // ones 31 x 30, as Windows').
    let natural = (t.bmp.0 + t.padding.0, if any_text && !list { t.bmp.1 + 7 + text_h + 2 } else { (t.bmp.1 + t.padding.1).max(22) });
    let (bw0, bh0) = if t.btn_set { (t.set_btn.0.max(natural.0), t.set_btn.1.max(natural.1)) } else { natural };
    let bh = if any_text && list { bh0.max(text_h + 7) } else { bh0 };
    let wrapable = s & TBSTYLE_WRAPABLE != 0;
    let mut x = t.indent;
    let mut y = 0;
    let mut rows = 1;
    let ddarrows = t.ext & TBSTYLE_EX_DRAWDDARROWS != 0;
    let n = t.buttons.len();
    for i in 0..n {
        let b = t.buttons[i].clone();
        if b.state & TBSTATE_HIDDEN != 0 {
            t.buttons[i].rect = Rect::default();
            continue;
        }
        let w = if b.style & BTNS_SEP != 0 {
            if b.image > 0 { b.image } else if s & TBSTYLE_FLAT != 0 { 6 } else { 8 }
        } else if b.cx > 0 {
            b.cx
        } else {
            let tw = if shows_text(h, t, &b) { label_width(fd.hdc, &btn_text(t, &b)) } else { 0 };
            let has_img = b.image != I_IMAGENONE && (iml(t) != 0);
            let mut w = if list {
                let iw = if has_img { t.bmp.0 + 3 } else { 0 };
                if b.style & BTNS_AUTOSIZE != 0 || any_text { (iw + tw + 9).max(if has_img { bw0 } else { 0 }) } else { bw0 }
            } else if b.style & BTNS_AUTOSIZE != 0 {
                (tw + 6).max(t.bmp.0 + 7)
            } else {
                bw0.max(tw + 6)
            };
            if b.style & BTNS_DROPDOWN != 0 && ddarrows && b.style & BTNS_WHOLEDROPDOWN == 0 {
                w += DD_ARROW;
            } else if b.style & BTNS_WHOLEDROPDOWN != 0 {
                w += DD_ARROW - 4;
            }
            if t.width_range.1 > 0 {
                w = w.clamp(t.width_range.0, t.width_range.1);
            } else if t.width_range.0 > 0 {
                w = w.max(t.width_range.0);
            }
            w
        };
        if wrapable && x > t.indent && x + w > c.r && b.style & BTNS_SEP == 0 {
            x = t.indent;
            y += bh;
            rows += 1;
        }
        let bh_here = if b.style & BTNS_SEP != 0 { bh } else { bh };
        t.buttons[i].rect = Rect::new(x, y, x + w, y + bh_here);
        x += w;
        if b.state & TBSTATE_WRAP != 0 {
            x = t.indent;
            y += bh + if b.style & BTNS_SEP != 0 { 6 } else { 0 };
            rows += 1;
        }
    }
    t.btn = (bw0, bh);
    t.rows = rows;
    sync_tips(h);
}

fn total_size(t: &Bar) -> (i32, i32) {
    let w = t.buttons.iter().map(|b| b.rect.r).max().unwrap_or(0);
    let hh = t.buttons.iter().map(|b| b.rect.b).max().unwrap_or(t.btn.1);
    (w, hh.max(t.btn.1))
}

fn autosize(h: u32) {
    layout(h);
    let s = style(h);
    if s & CCS_NORESIZE != 0 {
        return;
    }
    let Some(t) = st(h) else { return };
    let (_, hh) = total_size(t);
    let divider = if s & CCS_NODIVIDER == 0 { 2 } else { 0 };
    let parent = unsafe { GetParent(h) };
    if s & CCS_NOPARENTALIGN == 0 && parent != 0 {
        let pc = client(parent);
        let y = if s & 3 == 3 || s & CCS_TOP != 0 || s & 3 == 0 { 0 } else { pc.b - hh - divider };
        unsafe { SetWindowPos(h, 0, 0, y, pc.r, hh + divider + 2, 0x14) };
    } else {
        let mut wr = Rect::default();
        unsafe { GetWindowRect(h, &mut wr) };
        unsafe { SetWindowPos(h, 0, 0, 0, wr.w(), hh + divider + 2, 0x16) }; // SWP_NOMOVE
    }
}

fn index_of(t: &Bar, cmd: usize) -> Option<usize> {
    t.buttons.iter().position(|b| b.cmd == cmd as i32)
}

fn hit(t: &Bar, x: i32, y: i32) -> Option<usize> {
    t.buttons.iter().position(|b| b.state & TBSTATE_HIDDEN == 0 && b.rect.contains(x, y))
}

fn read_button(p: usize, wide: bool) -> Btn {
    let istr = rdw(p, at(16, 24));
    let (text, string) = if istr >= 0x10000 && istr != usize::MAX { (text_arg(istr, wide), -1) } else { (None, istr as i32) };
    Btn {
        image: rd32(p, 0) as i32,
        cmd: rd32(p, 4) as i32,
        state: unsafe { *((p + 8) as *const u8) },
        style: unsafe { *((p + 9) as *const u8) },
        data: rdw(p, at(12, 16)),
        text,
        string,
        cx: 0,
        rect: Rect::default(),
    }
}

fn insert(h: u32, at: usize, p: usize, wide: bool) {
    let Some(t) = st(h) else { return };
    let b = read_button(p, wide);
    let at = at.min(t.buttons.len());
    t.buttons.insert(at, b);
}

/// The parent that gets WM_COMMAND and notifications.
fn target(h: u32, t: &Bar) -> u32 {
    if t.notify_to != 0 { t.notify_to } else { unsafe { GetParent(h) } }
}

/// NMTOOLBAR: iItem, the TBBUTTON, cchText, pszText, rcButton.
fn nm_toolbar(h: u32, code: i32, i: usize) -> u32 {
    let Some(t) = st(h) else { return 0 };
    let b = &t.buttons[i];
    let v = Fields::new().d(b.cmd as u32).align();
    let v = v.d(b.image as u32).d(b.cmd as u32).d(b.state as u32 | (b.style as u32) << 8).w(b.data).w(b.string as isize as usize);
    let v = v.d(0).w(0).d(b.rect.l as u32).d(b.rect.t as u32).d(b.rect.r as u32).d(b.rect.b as u32);
    (notify_to(h, target(h, t), code, &v)) as u32
}

// ---- COMCTL32's standard images (HINST_COMMCTRL) ----

pub const HINST_COMMCTRL: usize = usize::MAX;

/// Add a standard set (IDB_STD_*, IDB_VIEW_*, IDB_HIST_*) to the
/// toolbar's image list (the program's, else its own), its bitmaps
/// becoming that size, as Windows does: the index of its first image,
/// and the list's count after.
fn add_standard(h: u32, id: usize) -> (u32, u32) {
    let Some((bm, mask, s, _n)) = crate::stdimages::load(id) else { return (u32::MAX, 0) };
    let Some(t) = st(h) else { return (u32::MAX, 0) };
    t.bmp = (s, s);
    let list = if t.images[0] != 0 {
        t.images[0]
    } else {
        if t.own_iml != 0 && crate::imagelist::ImageList_GetImageCount(t.own_iml) == 0 {
            crate::imagelist::ImageList_SetIconSize(t.own_iml, s, s);
        }
        if t.own_iml == 0 {
            t.own_iml = crate::imagelist::ImageList_Create(s, s, 0x19, 16, 16) as u32;
        }
        t.own_iml
    };
    let before = crate::imagelist::ImageList_GetImageCount(list) as u32;
    crate::imagelist::ImageList_Add(list, bm, mask);
    unsafe {
        DeleteObject(bm);
        DeleteObject(mask);
    }
    let after = crate::imagelist::ImageList_GetImageCount(list) as u32;
    layout(h);
    invalidate(h);
    (before, after)
}

// ---- Tooltips (TBSTYLE_TOOLTIPS) ----

const TTM_ADDTOOLW: u32 = 0x432;
const TTM_DELTOOLW: u32 = 0x433;
const TTM_RELAYEVENT: u32 = 0x407;
const TTN_GETDISPINFOA: i32 = -520;
const TTN_GETDISPINFOW: i32 = -530;
const TBN_GETINFOTIPA: i32 = -718;
const TBN_GETINFOTIPW: i32 = -719;
const NM_TOOLTIPSCREATED: i32 = -19;

/// A TOOLINFOW for a button's tool (its text asked for when it shows).
fn tool_info(h: u32, id: u32, r: &Rect) -> Fields {
    let f = Fields::new().d(crate::tooltip::TOOLINFO as u32).d(0).w(crate::handle(h)).w(id as usize);
    f.d(r.l as u32).d(r.t as u32).d(r.r as u32).d(r.b as u32).w(0).w(usize::MAX).w(0)
}

/// The tooltip's tools: one for each button (not separators), where it
/// is now.
fn sync_tips(h: u32) {
    let Some(t) = st(h) else { return };
    if t.tips == 0 {
        return;
    }
    let tips = t.tips;
    let now: Vec<(u32, Rect)> = t.buttons.iter().filter(|b| b.style & BTNS_SEP == 0 && b.state & TBSTATE_HIDDEN == 0).map(|b| (b.cmd as u32, b.rect)).collect();
    let gone: Vec<u32> = t.tip_ids.iter().copied().filter(|id| !now.iter().any(|n| n.0 == *id)).collect();
    t.tip_ids = now.iter().map(|n| n.0).collect();
    for (id, r) in now {
        let ti = tool_info(h, id, &r);
        unsafe { SendMessageW(tips, TTM_ADDTOOLW, 0, ti.ptr()) };
    }
    for id in gone {
        let ti = tool_info(h, id, &Rect::default());
        unsafe { SendMessageW(tips, TTM_DELTOOLW, 0, ti.ptr()) };
    }
}

/// TTN_GETDISPINFO from the tooltip (NMTTDISPINFO: lpszText, szText[80],
/// hinst, uFlags, lParam): TBN_GETINFOTIP first, then the parent, then
/// the button's own text.
fn tip_text(h: u32, l: usize) -> u32 {
    let Some(t) = st(h) else { return 0 };
    let code = rd32(l, 2 * W) as i32;
    let wide = code == TTN_GETDISPINFOW;
    let cmd = rd32(l, W) as i32;
    let to = target(h, t);
    let sz = l + NMHDR + W;
    let Some(i) = index_of(t, crate::handle(cmd as u32)) else { return 0 };
    let (data, own) = (t.buttons[i].data, btn_text(t, &t.buttons[i]));
    let empty = |p: usize| if wide { (unsafe { (p as *const u16).read_unaligned() }) == 0 } else { (unsafe { *(p as *const u8) }) == 0 };
    // NMTBGETINFOTIP: pszText, cchTextMax, iItem, lParam.
    if wide {
        unsafe { (sz as *mut u16).write_unaligned(0) };
    } else {
        unsafe { *(sz as *mut u8) = 0 };
    }
    let e = Fields::new().w(sz).d(80).d(cmd as u32).w(data);
    notify_to(h, to, if wide { TBN_GETINFOTIPW } else { TBN_GETINFOTIPA }, &e);
    if !empty(sz) {
        wrw(l, NMHDR, sz);
        return 0;
    }
    let r = if to != 0 { unsafe { SendMessageW(to, WM_NOTIFY, rdw(l, W), l) } } else { 0 };
    let p = rdw(l, NMHDR);
    if p == 0 || (p == sz && empty(sz)) {
        put_text(&own, sz, 80, wide);
        wrw(l, NMHDR, sz);
    }
    r as u32
}

/// WM_NOTIFY to a window (the toolbar's target).
fn notify_to(h: u32, to: u32, code: i32, extra: &[u8]) -> usize {
    let id = unsafe { GetWindowLongW(h, GWL_ID) };
    let mut b = alloc::vec![0u8; NMHDR + extra.len()];
    let p = b.as_mut_ptr() as usize;
    wrw(p, 0, crate::handle(h));
    wrw(p, W, id as usize);
    wr32(p, 2 * W, code as u32);
    b[NMHDR..].copy_from_slice(extra);
    if to == 0 {
        return 0;
    }
    unsafe { SendMessageW(to, WM_NOTIFY, id as usize, p) }
}

fn set_hot(h: u32, i: i32) {
    let Some(t) = st(h) else { return };
    if t.hot == i {
        return;
    }
    let old = t.hot;
    // NMTBHOTITEM: idOld, idNew, dwFlags (HICF_MOUSE).
    let cmd = |k: i32| if k >= 0 { t.buttons.get(k as usize).map_or(0, |b| b.cmd as u32) } else { 0 };
    let mut v = Vec::new();
    for x in [cmd(old), cmd(i), 1 | if old < 0 { 0x20 } else { 0 } | if i < 0 { 0x10 } else { 0 }] {
        v.extend_from_slice(&x.to_le_bytes());
    }
    if notify_to(h, target(h, t), TBN_HOTITEMCHANGE, &v) != 0 {
        return;
    }
    let Some(t) = st(h) else { return };
    for k in [old, i] {
        if k >= 0 {
            if let Some(b) = t.buttons.get(k as usize) {
                invalidate_rect(h, &b.rect);
            }
        }
    }
    t.hot = i;
}

fn click(h: u32, i: usize) {
    let Some(t) = st(h) else { return };
    let b = t.buttons[i].clone();
    if b.style & BTNS_CHECK != 0 {
        if b.style & BTNS_GROUP != 0 {
            if b.state & TBSTATE_CHECKED == 0 {
                // Uncheck the group's others: the run of group buttons.
                let mut a = i;
                while a > 0 && t.buttons[a - 1].style & (BTNS_GROUP | BTNS_CHECK) == BTNS_GROUP | BTNS_CHECK {
                    a -= 1;
                }
                let mut e = i;
                while e + 1 < t.buttons.len() && t.buttons[e + 1].style & (BTNS_GROUP | BTNS_CHECK) == BTNS_GROUP | BTNS_CHECK {
                    e += 1;
                }
                for k in a..=e {
                    t.buttons[k].state &= !TBSTATE_CHECKED;
                }
                t.buttons[i].state |= TBSTATE_CHECKED;
            }
        } else {
            t.buttons[i].state ^= TBSTATE_CHECKED;
        }
    }
    invalidate(h);
    let to = target(h, t);
    unsafe { SendMessageW(to, WM_COMMAND, (b.cmd as u32 & 0xffff) as usize, h as usize) };
}

/// NMTBCUSTOMDRAW: NMCUSTOMDRAW and the toolbar's colours (dither
/// brush, lines brush and pen, text, mark, highlighted text, face,
/// highlight, hot-track colours, text rectangle, string background
/// modes). Returns the answer.
fn custom_draw(h: u32, t: &Bar, stage: u32, hdc: u32, r: &Rect, item: u32, state: u32, param: usize) -> usize {
    let mut v = nm_custom_draw(stage, hdc, r, item as usize, state, param).w(0).w(0).w(0);
    for x in [sys(COLOR_BTNTEXT), 0, sys(COLOR_HIGHLIGHTTEXT), sys(COLOR_BTNFACE), sys(COLOR_BTNHIGHLIGHT), sys(COLOR_HIGHLIGHT), 0, 0, 0, 0, 1, 1, 0] {
        v = v.d(x as u32);
    }
    notify_to(h, target(h, t), NM_CUSTOMDRAW, &v)
}

fn draw_button(hdc: u32, h: u32, t: &Bar, i: usize, s: u32) {
    let b = &t.buttons[i];
    let r = b.rect;
    let flat = s & TBSTYLE_FLAT != 0;
    if b.style & BTNS_SEP != 0 {
        if flat && b.image <= 0 {
            let mut lr = Rect::new(r.l + r.w() / 2 - 1, r.t + 2, r.l + r.w() / 2 + 1, r.b - 2);
            unsafe { DrawEdge(hdc, &mut lr, EDGE_ETCHED, BF_LEFT) };
        }
        return;
    }
    let enabled = b.state & TBSTATE_ENABLED != 0 && unsafe { IsWindowEnabled(h) } != 0;
    let checked = b.state & TBSTATE_CHECKED != 0;
    let down = b.state & TBSTATE_PRESSED != 0 || (t.pressed == i as i32 && !t.pressed_arrow);
    let hot = t.hot == i as i32 && enabled;
    let ddarrow = b.style & BTNS_DROPDOWN != 0 && t.ext & TBSTYLE_EX_DRAWDDARROWS != 0 && b.style & BTNS_WHOLEDROPDOWN == 0;
    let body = if ddarrow { Rect::new(r.l, r.t, r.r - DD_ARROW, r.b) } else { r };
    // The face.
    if checked && !down && !hot {
        fill_rgb(hdc, &body.inflate(-1, -1), blend(sys(COLOR_BTNFACE), sys(COLOR_BTNHIGHLIGHT)));
    }
    let mut br = body;
    if down || checked {
        unsafe { DrawEdge(hdc, &mut br, if flat { BDR_SUNKENOUTER } else { EDGE_SUNKEN }, BF_RECT) };
    } else if !flat {
        unsafe { DrawEdge(hdc, &mut br, EDGE_RAISED, BF_RECT | BF_SOFT) };
    } else if hot {
        unsafe { DrawEdge(hdc, &mut br, BDR_RAISEDINNER, BF_RECT) };
    }
    if ddarrow {
        let mut ar = Rect::new(r.r - DD_ARROW, r.t, r.r, r.b);
        let arrow_down = t.pressed == i as i32 && t.pressed_arrow;
        if arrow_down {
            unsafe { DrawEdge(hdc, &mut ar, if flat { BDR_SUNKENOUTER } else { EDGE_SUNKEN }, BF_RECT) };
        } else if !flat || hot {
            unsafe { DrawEdge(hdc, &mut ar, if flat { BDR_RAISEDINNER } else { EDGE_RAISED }, BF_RECT) };
        }
        triangle(hdc, r.r - DD_ARROW / 2 - 1, r.t + r.h() / 2 - 1, enabled);
    } else if b.style & BTNS_WHOLEDROPDOWN != 0 {
        triangle(hdc, r.r - 7, r.t + r.h() / 2 - 1, enabled);
    }
    let off = if down || (checked && !flat) { 1 } else { 0 };
    let list = s & TBSTYLE_LIST != 0;
    let text = if shows_text(h, t, b) { btn_text(t, b) } else { Vec::new() };
    let il = if !enabled && t.images[2] != 0 { t.images[2] } else if hot && t.images[1] != 0 { t.images[1] } else { iml(t) };
    let has_img = b.image != I_IMAGENONE && il != 0;
    let (iw, ih) = (t.bmp.0, t.bmp.1);
    let img_x;
    let img_y;
    if list {
        img_x = body.l + 4 + off;
        img_y = body.t + (body.h() - ih) / 2 + off;
    } else {
        img_x = body.l + (body.w() - iw) / 2 + off;
        img_y = body.t + 3 + off;
    }
    if has_img {
        if enabled || t.images[2] != 0 {
            crate::imagelist::ImageList_Draw(il, b.image, hdc, img_x, img_y, 1);
        } else {
            // Grayed: the image blended into the face.
            crate::imagelist::ImageList_DrawEx(il, b.image, hdc, img_x, img_y, 0, 0, 0xffff_ffff, sys(COLOR_BTNFACE), 1 | 4);
        }
    }
    if !text.is_empty() {
        let color = sys(if enabled { COLOR_BTNTEXT } else { COLOR_GRAYTEXT });
        let tr = if list {
            let x = if has_img { img_x + iw + 3 } else { body.l + 4 + off };
            Rect::new(x, body.t + off, body.r - 2, body.b + off)
        } else {
            Rect::new(body.l + 2 + off, img_y + if has_img { ih + 1 } else { 0 }, body.r - 2 + off, body.b - 2 + off)
        };
        let fmt = if list { DT_LEFT } else { DT_CENTER } | DT_SINGLELINE | DT_VCENTER | DT_END_ELLIPSIS;
        if !enabled {
            draw_text(hdc, &text, &Rect::new(tr.l + 1, tr.t + 1, tr.r + 1, tr.b + 1), fmt, sys(COLOR_BTNHIGHLIGHT));
            draw_text(hdc, &text, &tr, fmt, sys(COLOR_BTNSHADOW));
        } else {
            draw_text(hdc, &text, &tr, fmt, color);
        }
    }
}

fn blend(a: u32, b: u32) -> u32 {
    let m = |s: u32| ((((a >> s) & 0xff) + ((b >> s) & 0xff)) / 2) << s;
    m(0) | m(8) | m(16)
}

fn triangle(hdc: u32, x: i32, y: i32, enabled: bool) {
    let c = sys(if enabled { COLOR_BTNTEXT } else { COLOR_GRAYTEXT });
    for k in 0..3 {
        fill_rgb(hdc, &Rect::new(x - 2 + k, y + k, x + 3 - k, y + k + 1), c);
    }
}

fn on_paint(h: u32) {
    let s = style(h);
    let c = client(h);
    let Some(t) = st(h) else { return };
    paint(h, t.font, |hdc| {
        let pre = custom_draw(h, t, 1, hdc, &c, 0, 0, 0);
        if pre & 4 != 0 {
            return;
        }
        if s & TBSTYLE_TRANSPARENT == 0 || unsafe { GetParent(h) } == 0 {
            fill(hdc, &c, COLOR_BTNFACE);
        } else {
            fill(hdc, &c, COLOR_BTNFACE);
        }
        if s & CCS_NODIVIDER == 0 {
            let mut d = Rect::new(c.l, c.t, c.r, c.t + 2);
            unsafe { DrawEdge(hdc, &mut d, EDGE_ETCHED, BF_TOP) };
        }
        for i in 0..t.buttons.len() {
            if t.buttons[i].state & TBSTATE_HIDDEN != 0 {
                continue;
            }
            if pre & 0x20 != 0 {
                let b = &t.buttons[i];
                let state = (b.state & TBSTATE_CHECKED != 0) as u32 * 8 | (t.hot == i as i32) as u32 * 0x40 | (b.state & TBSTATE_ENABLED == 0) as u32 * 4;
                let res = custom_draw(h, t, 0x10001, hdc, &b.rect, b.cmd as u32, state, b.data);
                if res & 4 != 0 {
                    continue;
                }
            }
            draw_button(hdc, h, t, i, s);
        }
        if pre & 0x10 != 0 {
            custom_draw(h, t, 2, hdc, &c, 0, 0, 0);
        }
    });
}

fn button_info(h: u32, t: &mut Bar, w: usize, p: usize, set: bool, wide: bool) -> u32 {
    if p == 0 {
        return u32::MAX;
    }
    let mask = rd32(p, 4);
    let i = if mask & TBIF_BYINDEX != 0 { Some(w as usize).filter(|&k| k < t.buttons.len()) } else { index_of(t, w) };
    let Some(i) = i else { return u32::MAX };
    if set {
        let b = &mut t.buttons[i];
        if mask & TBIF_COMMAND != 0 {
            b.cmd = rd32(p, 8) as i32;
        }
        if mask & TBIF_IMAGE != 0 {
            b.image = rd32(p, 12) as i32;
        }
        if mask & TBIF_STATE != 0 {
            b.state = unsafe { *((p + 16) as *const u8) };
        }
        if mask & TBIF_STYLE != 0 {
            b.style = unsafe { *((p + 17) as *const u8) };
        }
        if mask & TBIF_SIZE != 0 {
            b.cx = unsafe { ((p + 18) as *const u16).read_unaligned() } as i32;
        }
        if mask & TBIF_LPARAM != 0 {
            b.data = rdw(p, at(20, 24));
        }
        if mask & TBIF_TEXT != 0 {
            b.text = text_arg(rdw(p, at(24, 32)), wide);
        }
        layout(h);
        invalidate(h);
    } else {
        let b = t.buttons[i].clone();
        if mask & TBIF_COMMAND != 0 {
            wr32(p, 8, b.cmd as u32);
        }
        if mask & TBIF_IMAGE != 0 {
            wr32(p, 12, b.image as u32);
        }
        if mask & TBIF_STATE != 0 {
            unsafe { *((p + 16) as *mut u8) = b.state };
        }
        if mask & TBIF_STYLE != 0 {
            unsafe { *((p + 17) as *mut u8) = b.style };
        }
        if mask & TBIF_SIZE != 0 {
            unsafe { ((p + 18) as *mut u16).write_unaligned(b.rect.w() as u16) };
        }
        if mask & TBIF_LPARAM != 0 {
            wrw(p, at(20, 24), b.data);
        }
        if mask & TBIF_TEXT != 0 {
            put_text(&btn_text(t, &b), rdw(p, at(24, 32)), rd32(p, at(28, 40)) as i32, wide);
        }
    }
    i as u32
}

fn set_state_bit(h: u32, t: &mut Bar, cmd: usize, bit: u8, on: bool) -> u32 {
    let Some(i) = index_of(t, cmd) else { return 0 };
    let b = &mut t.buttons[i];
    let old = b.state;
    if on {
        b.state |= bit;
    } else {
        b.state &= !bit;
    }
    if bit == TBSTATE_HIDDEN && old != b.state {
        layout(h);
        invalidate(h);
    } else {
        invalidate_rect(h, &b.rect);
    }
    1
}

fn add_strings(t: &mut Bar, hinst: usize, p: usize, wide: bool) -> u32 {
    let first = t.strings.len() as u32;
    if hinst != 0 || p < 0x10000 {
        // A string resource: not loaded here.
        return u32::MAX;
    }
    let mut q = p;
    loop {
        let Some(s) = text_arg(q, wide) else { break };
        if s.is_empty() {
            break;
        }
        q += ((s.len() as u32 + 1) * if wide { 2 } else { 1 }) as usize;
        t.strings.push(s);
    }
    first
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2CctlToolbarProc(h: u32, m: u32, w: usize, l: usize) -> usize {
    match m {
        WM_NCCREATE => {
            set_state(h, Bar {
                buttons: Vec::new(),
                strings: Vec::new(),
                struct_size: at(20, 32) as u32,
                bmp: (16, 15),
                btn: (23, 22),
                btn_set: false,
                set_btn: (0, 0),
                width_range: (0, 0),
                images: [0; 3],
                own_iml: 0,
                indent: 0,
                rows: 1,
                ext: 0,
                max_text_rows: 1,
                padding: (7, 6),
                hot: -1,
                pressed: -1,
                pressed_arrow: false,
                notify_to: 0,
                font: 0,
                unicode: false,
                unicode_notify: false,
                dt_flags: 0,
                tracking: false,
                tips: 0,
                own_tips: false,
                tip_ids: Vec::new(),
            });
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        WM_NCDESTROY => {
            if let Some(t) = st(h) {
                if t.own_iml != 0 {
                    crate::imagelist::ImageList_Destroy(t.own_iml);
                }
                if t.own_tips && t.tips != 0 {
                    unsafe { DestroyWindow(t.tips) };
                }
            }
            drop_state::<Bar>(h);
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        WM_CREATE => {
            let parent = unsafe { GetParent(h) };
            let f = unsafe { SendMessageW(parent, WM_NOTIFYFORMAT, crate::handle(h), 3) };
            if let Some(t) = st(h) {
                t.unicode_notify = f == 2;
            }
            if style(h) & TBSTYLE_TOOLTIPS != 0 {
                let class = wz("tooltips_class32");
                let tips = unsafe { CreateWindowExW(0, class.as_ptr(), core::ptr::null(), 0x8000_0001, 0, 0, 0, 0, h, 0, 0, 0) }; // WS_POPUP | TTS_ALWAYSTIP
                if let Some(t) = st(h) {
                    t.tips = tips;
                    t.own_tips = tips != 0;
                }
                if tips != 0 {
                    let to = st(h).map_or(0, |t| target(h, t));
                    notify_to(h, to, NM_TOOLTIPSCREATED, &crate::handle(tips).to_le_bytes());
                }
            }
            return 0;
        }
        _ => {}
    }
    let Some(t) = st(h) else { return unsafe { DefWindowProcW(h, m, w, l) } };
    if t.tips != 0 && (WM_MOUSEMOVE..=0x209).contains(&m) {
        // MSG: hwnd, message, wParam, lParam, time, pt.
        let mut p = [0i32; 2];
        unsafe { GetCursorPos(&mut p) };
        let msg = Fields::new().w(crate::handle(h)).d(m).w(w).w(l).d(0).d(p[0] as u32).d(p[1] as u32).d(0);
        unsafe { SendMessageW(t.tips, TTM_RELAYEVENT, 0, msg.ptr()) };
    }
    let Some(t) = st(h) else { return 0 };
    match m {
        WM_PAINT | WM_PRINTCLIENT => {
            paint_message(m, w);
            on_paint(h);
            0
        }
        WM_ERASEBKGND => 1,
        // From the tooltip: its text, and the rest on to the parent.
        WM_NOTIFY if l != 0 && rd32(l, 0) == t.tips && t.tips != 0 => {
            let code = rd32(l, 2 * W) as i32;
            if code == TTN_GETDISPINFOA || code == TTN_GETDISPINFOW {
                return crate::handle(tip_text(h, l));
            }
            let to = target(h, t);
            if to == 0 { 0 } else { unsafe { SendMessageW(to, WM_NOTIFY, w, l) } }
        }
        WM_SIZE => {
            if style(h) & TBSTYLE_WRAPABLE != 0 {
                layout(h);
            }
            invalidate(h);
            0
        }
        WM_STYLECHANGED => {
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
        WM_NOTIFYFORMAT => {
            if l == 3 {
                let parent = unsafe { GetParent(h) };
                t.unicode_notify = unsafe { SendMessageW(parent, WM_NOTIFYFORMAT, crate::handle(h), 3) } == 2;
            }
            if t.unicode_notify { 2 } else { 1 }
        }
        WM_MOUSEMOVE => {
            let (x, y) = (lo(l), hi(l));
            let i = hit(t, x, y);
            if t.pressed >= 0 {
                // A pressed button shows up only while the mouse is on it.
                let on = i == Some(t.pressed as usize);
                let r = t.buttons[t.pressed as usize].rect;
                let was = t.hot == t.pressed;
                if on != was {
                    t.hot = if on { t.pressed } else { -1 };
                    invalidate_rect(h, &r);
                }
                return 0;
            }
            if style(h) & TBSTYLE_FLAT != 0 {
                let target_i = i.filter(|&k| t.buttons[k].style & BTNS_SEP == 0 && t.buttons[k].state & TBSTATE_ENABLED != 0).map_or(-1, |k| k as i32);
                set_hot(h, target_i);
                if let Some(t) = st(h) {
                    if !t.tracking && target_i >= 0 {
                        // TRACKMOUSEEVENT: cbSize, dwFlags (TME_LEAVE), hwnd, hover time.
                        let tme = Fields::new().d(at(16, 24) as u32).d(2).w(crate::handle(h)).d(0).d(0);
                        unsafe { TrackMouseEvent(tme.ptr()) };
                        t.tracking = true;
                    }
                }
            }
            0
        }
        WM_MOUSELEAVE => {
            t.tracking = false;
            if t.pressed < 0 {
                set_hot(h, -1);
            }
            0
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK => {
            let (x, y) = (lo(l), hi(l));
            let Some(i) = hit(t, x, y) else {
                notify_click(h, NM_CLICK, -1, x, y);
                return 0;
            };
            let b = t.buttons[i].clone();
            if b.style & BTNS_SEP != 0 || b.state & TBSTATE_ENABLED == 0 {
                return 0;
            }
            let on_arrow = b.style & BTNS_DROPDOWN != 0 && t.ext & TBSTYLE_EX_DRAWDDARROWS != 0 && b.style & BTNS_WHOLEDROPDOWN == 0 && x >= b.rect.r - DD_ARROW;
            if b.style & BTNS_WHOLEDROPDOWN != 0 || on_arrow || (b.style & BTNS_DROPDOWN != 0 && t.ext & TBSTYLE_EX_DRAWDDARROWS == 0) {
                t.pressed = i as i32;
                t.pressed_arrow = on_arrow;
                invalidate_rect(h, &b.rect);
                unsafe { UpdateWindow(h) };
                nm_toolbar(h, TBN_DROPDOWN, i);
                if let Some(t) = st(h) {
                    t.pressed = -1;
                    t.pressed_arrow = false;
                    t.hot = -1;
                }
                invalidate(h);
                return 0;
            }
            t.pressed = i as i32;
            t.pressed_arrow = false;
            t.hot = i as i32;
            unsafe { SetCapture(h) };
            invalidate_rect(h, &b.rect);
            0
        }
        WM_LBUTTONUP => {
            let (x, y) = (lo(l), hi(l));
            let p = t.pressed;
            if p < 0 {
                notify_click(h, NM_CLICK, hit(t, x, y).map_or(-1, |k| k as i32), x, y);
                return 0;
            }
            t.pressed = -1;
            unsafe { ReleaseCapture() };
            let inside = hit(t, x, y) == Some(p as usize);
            if !inside {
                t.hot = -1;
            }
            invalidate(h);
            notify_click(h, NM_CLICK, if inside { p } else { -1 }, x, y);
            if inside {
                click(h, p as usize);
            }
            0
        }
        WM_CAPTURECHANGED => {
            if t.pressed >= 0 && l != crate::handle(h) {
                t.pressed = -1;
                invalidate(h);
            }
            0
        }
        WM_RBUTTONUP => {
            let (x, y) = (lo(l), hi(l));
            let i = hit(t, x, y).map_or(-1, |k| k as i32);
            if notify_click(h, NM_RCLICK, i, x, y) == 0 {
                return unsafe { DefWindowProcW(h, m, w, l) };
            }
            0
        }
        TB_BUTTONSTRUCTSIZE => {
            t.struct_size = w as u32;
            0
        }
        TB_SETBITMAPSIZE => {
            if lo(l) > 0 && hi(l) > 0 {
                t.bmp = (lo(l), hi(l));
            }
            layout(h);
            1
        }
        TB_SETBUTTONSIZE => {
            if lo(l) > 0 && hi(l) > 0 {
                t.set_btn = (lo(l), hi(l));
                t.btn_set = true;
            }
            layout(h);
            invalidate(h);
            1
        }
        TB_GETBUTTONSIZE => {
            layout(h);
            let Some(t) = st(h) else { return 0 };
            crate::handle((t.btn.0 as u32 & 0xffff) | (t.btn.1 as u32) << 16)
        }
        TB_SETBUTTONWIDTH => {
            t.width_range = (lo(l), hi(l));
            layout(h);
            1
        }
        TB_SETIMAGELIST | TB_SETHOTIMAGELIST | TB_SETDISABLEDIMAGELIST => {
            let k = match m {
                TB_SETIMAGELIST => 0,
                TB_SETHOTIMAGELIST => 1,
                _ => 2,
            };
            let old = core::mem::replace(&mut t.images[k], l as u32);
            if k == 0 && l != 0 {
                let (mut cx, mut cy) = (0, 0);
                unsafe { crate::imagelist::ImageList_GetIconSize(l as u32, &mut cx, &mut cy) };
                if cx > 0 {
                    t.bmp = (cx, cy);
                }
            }
            layout(h);
            invalidate(h);
            crate::handle(old)
        }
        TB_GETIMAGELIST => crate::handle(t.images[0]),
        TB_GETHOTIMAGELIST => crate::handle(t.images[1]),
        TB_GETDISABLEDIMAGELIST => crate::handle(t.images[2]),
        TB_ADDBITMAP => {
            if l == 0 {
                return crate::handle(u32::MAX);
            }
            let (hinst, id) = (rdw(l, 0), rdw(l, W));
            if hinst == HINST_COMMCTRL {
                return crate::handle(add_standard(h, id).0);
            }
            if t.own_iml == 0 {
                t.own_iml = crate::imagelist::ImageList_Create(t.bmp.0, t.bmp.1, 0x19, 4, 4) as u32;
            }
            let before = crate::imagelist::ImageList_GetImageCount(t.own_iml) as u32;
            if hinst == 0 {
                crate::imagelist::ImageList_AddMasked(t.own_iml, id as u32, 0x00c0_c0c0);
            } else {
                // A bitmap resource of a module (w images, blank if it
                // has none).
                let bm = unsafe { LoadImageW(hinst, id as *const u16, 0, 0, 0, 0) };
                if bm != 0 {
                    crate::imagelist::ImageList_AddMasked(t.own_iml, bm, 0x00c0_c0c0);
                    unsafe { DeleteObject(bm) };
                } else {
                    crate::imagelist::ImageList_SetImageCount(t.own_iml, before + w.max(1) as u32);
                }
            }
            layout(h);
            invalidate(h);
            crate::handle(before)
        }
        // TB_LOADIMAGES: a standard set; the image list's count.
        TB_LOADIMAGES => {
            if l != HINST_COMMCTRL {
                return 0;
            }
            crate::handle(add_standard(h, w).1)
        }
        TB_REPLACEBITMAP => 0,
        TB_ADDSTRINGA | TB_ADDSTRINGW => crate::handle(add_strings(t, w, l, m == TB_ADDSTRINGW)),
        TB_GETSTRINGA | TB_GETSTRINGW => {
            let k = hi(w) as usize;
            let Some(s) = t.strings.get(k) else { return crate::handle(u32::MAX) };
            if l == 0 {
                return crate::handle(s.len() as u32);
            }
            crate::handle(put_text(s, l, lo(w), m == TB_GETSTRINGW))
        }
        TB_INSERTBUTTONA | TB_INSERTBUTTONW => {
            if l == 0 {
                return 0;
            }
            let at = if (w as i32) < 0 { usize::MAX } else { w as usize };
            insert(h, at, l, m == TB_INSERTBUTTONW);
            layout(h);
            invalidate(h);
            1
        }
        TB_ADDBUTTONSA | TB_ADDBUTTONSW => {
            let size = t.struct_size.max(16);
            for k in 0..w {
                insert(h, usize::MAX, l + k * crate::handle(size), m == TB_ADDBUTTONSW);
            }
            layout(h);
            invalidate(h);
            1
        }
        TB_DELETEBUTTON => {
            if (w as usize) >= t.buttons.len() {
                return 0;
            }
            t.buttons.remove(w as usize);
            t.hot = -1;
            t.pressed = -1;
            layout(h);
            invalidate(h);
            1
        }
        TB_MOVEBUTTON => {
            let (a, b) = (w as usize, l as usize);
            if a >= t.buttons.len() || b >= t.buttons.len() {
                return 0;
            }
            let x = t.buttons.remove(a);
            t.buttons.insert(b, x);
            layout(h);
            invalidate(h);
            1
        }
        TB_GETBUTTON => {
            let Some(b) = t.buttons.get(w as usize) else { return 0 };
            if l != 0 {
                wr32(l, 0, b.image as u32);
                wr32(l, 4, b.cmd as u32);
                unsafe {
                    *((l + 8) as *mut u8) = b.state;
                    *((l + 9) as *mut u8) = b.style;
                }
                wrw(l, at(12, 16), b.data);
                if t.struct_size >= 20 {
                    wrw(l, at(16, 24), crate::handle(b.string as u32));
                }
            }
            1
        }
        TB_BUTTONCOUNT => crate::handle(t.buttons.len() as u32),
        TB_COMMANDTOINDEX => index_of(t, w).map_or(crate::handle(u32::MAX), |i| crate::handle(i as u32)),
        TB_GETITEMRECT => {
            let Some(b) = t.buttons.get(w as usize) else { return 0 };
            if b.state & TBSTATE_HIDDEN != 0 {
                return 0;
            }
            b.rect.write(l);
            1
        }
        TB_GETRECT => {
            let Some(i) = index_of(t, w) else { return 0 };
            t.buttons[i].rect.write(l);
            1
        }
        TB_HITTEST => {
            if l == 0 {
                return crate::handle(u32::MAX);
            }
            let (x, y) = (rd32(l, 0) as i32, rd32(l, 4) as i32);
            match hit(t, x, y) {
                Some(i) if t.buttons[i].style & BTNS_SEP != 0 => crate::handle((-(i as i32) - 1) as u32),
                Some(i) => crate::handle(i as u32),
                None => crate::handle((-(t.buttons.len() as i32) - 1) as u32),
            }
        }
        TB_AUTOSIZE => {
            autosize(h);
            invalidate(h);
            0
        }
        TB_GETMAXSIZE => {
            layout(h);
            let Some(t) = st(h) else { return 0 };
            let (mw, mh) = total_size(t);
            if l != 0 {
                wr32(l, 0, mw as u32);
                wr32(l, 4, mh as u32);
            }
            1
        }
        TB_SETROWS => {
            layout(h);
            let Some(t) = st(h) else { return 0 };
            let (mw, mh) = total_size(t);
            Rect::new(0, 0, mw, mh).write(l);
            0
        }
        TB_GETROWS => crate::handle(t.rows as u32),
        TB_SETINDENT => {
            t.indent = w as i32;
            layout(h);
            invalidate(h);
            1
        }
        TB_SETMAXTEXTROWS => {
            t.max_text_rows = w as i32;
            layout(h);
            invalidate(h);
            1
        }
        TB_GETTEXTROWS => crate::handle(t.max_text_rows as u32),
        TB_ENABLEBUTTON => crate::handle(set_state_bit(h, t, w, TBSTATE_ENABLED, lo(l) != 0)),
        TB_CHECKBUTTON => crate::handle(set_state_bit(h, t, w, TBSTATE_CHECKED, lo(l) != 0)),
        TB_PRESSBUTTON => crate::handle(set_state_bit(h, t, w, TBSTATE_PRESSED, lo(l) != 0)),
        TB_HIDEBUTTON => crate::handle(set_state_bit(h, t, w, TBSTATE_HIDDEN, lo(l) != 0)),
        TB_INDETERMINATE => crate::handle(set_state_bit(h, t, w, TBSTATE_INDETERMINATE, lo(l) != 0)),
        TB_MARKBUTTON => crate::handle(set_state_bit(h, t, w, TBSTATE_MARKED, lo(l) != 0)),
        TB_ISBUTTONENABLED => index_of(t, w).map_or(0, |i| crate::handle((t.buttons[i].state & TBSTATE_ENABLED != 0) as u32)),
        TB_ISBUTTONCHECKED => index_of(t, w).map_or(0, |i| crate::handle((t.buttons[i].state & TBSTATE_CHECKED != 0) as u32)),
        TB_ISBUTTONPRESSED => index_of(t, w).map_or(0, |i| crate::handle((t.buttons[i].state & TBSTATE_PRESSED != 0) as u32)),
        TB_ISBUTTONHIDDEN => index_of(t, w).map_or(0, |i| crate::handle((t.buttons[i].state & TBSTATE_HIDDEN != 0) as u32)),
        TB_ISBUTTONINDETERMINATE => index_of(t, w).map_or(0, |i| crate::handle((t.buttons[i].state & TBSTATE_INDETERMINATE != 0) as u32)),
        TB_ISBUTTONHIGHLIGHTED => index_of(t, w).map_or(0, |i| crate::handle((t.buttons[i].state & TBSTATE_MARKED != 0) as u32)),
        TB_SETSTATE => {
            let Some(i) = index_of(t, w) else { return 0 };
            let old = t.buttons[i].state;
            t.buttons[i].state = l as u8;
            if (old ^ l as u8) & (TBSTATE_HIDDEN | TBSTATE_WRAP) != 0 {
                layout(h);
            }
            invalidate(h);
            1
        }
        TB_GETSTATE => index_of(t, w).map_or(crate::handle(u32::MAX), |i| crate::handle(t.buttons[i].state as u32)),
        TB_SETCMDID => {
            let Some(b) = t.buttons.get_mut(w as usize) else { return 0 };
            b.cmd = l as i32;
            1
        }
        TB_CHANGEBITMAP => {
            let Some(i) = index_of(t, w) else { return 0 };
            t.buttons[i].image = l as i32;
            invalidate(h);
            1
        }
        TB_GETBITMAP => index_of(t, w).map_or(crate::handle(u32::MAX), |i| crate::handle(t.buttons[i].image as u32)),
        TB_GETBITMAPFLAGS => 0,
        TB_GETBUTTONTEXTA | TB_GETBUTTONTEXTW => {
            let Some(i) = index_of(t, w) else { return crate::handle(u32::MAX) };
            let s = btn_text(t, &t.buttons[i]);
            if l == 0 {
                return crate::handle(s.len() as u32);
            }
            crate::handle(put_text(&s, l, i32::MAX, m == TB_GETBUTTONTEXTW))
        }
        TB_GETBUTTONINFOA | TB_GETBUTTONINFOW => crate::handle(button_info(h, t, w, l, false, m == TB_GETBUTTONINFOW)),
        TB_SETBUTTONINFOA | TB_SETBUTTONINFOW => crate::handle((button_info(h, t, w, l, true, m == TB_SETBUTTONINFOW) != u32::MAX) as u32),
        TB_SETPARENT => crate::handle(core::mem::replace(&mut t.notify_to, w as u32)),
        TB_GETTOOLTIPS => crate::handle(t.tips),
        TB_SETTOOLTIPS => {
            if t.own_tips && t.tips != 0 && t.tips != w as u32 {
                unsafe { DestroyWindow(t.tips) };
            }
            t.tips = w as u32;
            t.own_tips = false;
            t.tip_ids.clear();
            sync_tips(h);
            0
        }
        TB_SETSTYLE => {
            unsafe { SetWindowLongW(h, GWL_STYLE, l as u32) };
            layout(h);
            invalidate(h);
            0
        }
        TB_GETSTYLE => crate::handle(style(h)),
        TB_SETEXTENDEDSTYLE => {
            let old = t.ext;
            t.ext = l as u32;
            layout(h);
            invalidate(h);
            crate::handle(old)
        }
        TB_GETEXTENDEDSTYLE => crate::handle(t.ext),
        TB_SETPADDING => {
            let old = t.padding;
            t.padding = (lo(l), hi(l));
            crate::handle((old.0 as u32 & 0xffff) | (old.1 as u32) << 16)
        }
        TB_GETPADDING => crate::handle((t.padding.0 as u32 & 0xffff) | (t.padding.1 as u32) << 16),
        TB_SETDRAWTEXTFLAGS => {
            let old = t.dt_flags;
            t.dt_flags = (t.dt_flags & (!w) as u32) | ((l & w)) as u32;
            crate::handle(old)
        }
        TB_GETHOTITEM => crate::handle(t.hot as u32),
        TB_SETHOTITEM => {
            let old = t.hot;
            set_hot(h, w as i32);
            crate::handle(old as u32)
        }
        TB_SETANCHORHIGHLIGHT | TB_GETANCHORHIGHLIGHT => 0,
        TB_SAVERESTOREA | TB_SAVERESTOREW | TB_CUSTOMIZE => 0,
        TB_MAPACCELERATORA | TB_MAPACCELERATORW => 0,
        TB_GETINSERTMARK | TB_SETINSERTMARK | TB_INSERTMARKHITTEST | TB_SETINSERTMARKCOLOR | TB_GETINSERTMARKCOLOR => 0,
        CCM_SETUNICODEFORMAT => crate::handle(core::mem::replace(&mut t.unicode, w != 0) as u32),
        CCM_GETUNICODEFORMAT => crate::handle(t.unicode as u32),
        // WM_SETREDRAW, the control's own: it does not show a hidden one.
        0x000b => 0,
        _ => unsafe { DefWindowProcW(h, m, w, l) },
    }
}

/// NM_CLICK/NM_RCLICK with NMMOUSE (dwItemSpec, dwItemData, pt,
/// dwHitInfo).
fn notify_click(h: u32, code: i32, i: i32, x: i32, y: i32) -> u32 {
    let Some(t) = st(h) else { return 0 };
    let (cmd, data) = if i >= 0 { t.buttons.get(i as usize).map_or((u32::MAX, 0), |b| (b.cmd as u32, b.data)) } else { (u32::MAX, 0) };
    let v = Fields::new().w(crate::handle(cmd)).w(data).d(x as u32).d(y as u32).w(0);
    (notify_to(h, target(h, t), code, &v)) as u32
}

