//! The extended combo box (ComboBoxEx32, WC_COMBOBOXEX): a combo box
//! whose items have images and indents. It is a window holding an
//! owner-drawn combo box (CBS_OWNERDRAWFIXED | CBS_HASSTRINGS, the type
//! the ComboBoxEx's style gives): that one keeps each item's text (for
//! typing and its edit field), this one the images, indents and lParams,
//! and draws the items when the combo box asks (WM_DRAWITEM, the
//! selection field too). CB_* messages go to the combo box; what the
//! combo box tells its parent goes on to this one's.

use alloc::vec::Vec;

use crate::ctl::*;
use crate::win::*;

const CBEM_INSERTITEMA: u32 = 0x401;
const CBEM_SETIMAGELIST: u32 = 0x402;
const CBEM_GETIMAGELIST: u32 = 0x403;
const CBEM_GETITEMA: u32 = 0x404;
const CBEM_SETITEMA: u32 = 0x405;
const CBEM_GETCOMBOCONTROL: u32 = 0x406;
const CBEM_GETEDITCONTROL: u32 = 0x407;
const CBEM_SETEXSTYLE: u32 = 0x408;
const CBEM_GETEXSTYLE: u32 = 0x409;
const CBEM_HASEDITCHANGED: u32 = 0x40a;
const CBEM_INSERTITEMW: u32 = 0x40b;
const CBEM_SETITEMW: u32 = 0x40c;
const CBEM_GETITEMW: u32 = 0x40d;
const CBEM_SETEXTENDEDSTYLE: u32 = 0x40e;
const CCM_SETUNICODEFORMAT: u32 = 0x2005;
const CCM_GETUNICODEFORMAT: u32 = 0x2006;

const CB_DELETESTRING: u32 = 0x144;
const CB_GETCURSEL: u32 = 0x147;
const CB_INSERTSTRING: u32 = 0x14a;
const CB_RESETCONTENT: u32 = 0x14b;
const CB_SETCURSEL: u32 = 0x14e;
const CB_SETITEMHEIGHT: u32 = 0x153;

const CBEIF_TEXT: u32 = 0x1;
const CBEIF_IMAGE: u32 = 0x2;
const CBEIF_SELECTEDIMAGE: u32 = 0x4;
const CBEIF_OVERLAY: u32 = 0x8;
const CBEIF_INDENT: u32 = 0x10;
const CBEIF_LPARAM: u32 = 0x20;
const CBEIF_DI_SETITEM: u32 = 0x1000_0000;

const CBEN_GETDISPINFOA: i32 = -800;
const CBEN_GETDISPINFOW: i32 = -807;
const CBEN_INSERTITEM: i32 = -801;
const CBEN_DELETEITEM: i32 = -802;

const CBEN_BEGINEDIT: i32 = -804;
const CBEN_ENDEDITA: i32 = -805;
const CBEN_ENDEDITW: i32 = -806;
const CBENF_KILLFOCUS: u32 = 1;
const CBENF_RETURN: u32 = 2;
const CBENF_ESCAPE: u32 = 3;
const CBENF_DROPDOWN: u32 = 4;
/// CBEMAXSTRLEN: the characters in NMCBEENDEDIT.
const END_TEXT: usize = 260;
const CBN_EDITCHANGE: usize = 5;
const CBN_DROPDOWN: usize = 7;
const CB_GETDROPPEDSTATE: u32 = 0x157;
const WM_CHAR: u32 = 0x102;
const VK_RETURN: usize = 0x0d;
const VK_ESCAPE: usize = 0x1b;

const LPSTR_TEXTCALLBACK: usize = usize::MAX;
const I_IMAGECALLBACK: i32 = -1;
const WM_DRAWITEM: u32 = 0x2b;
const WM_MEASUREITEM: u32 = 0x2c;
const WS_CHILD: u32 = 0x4000_0000;
const WS_VISIBLE: u32 = 0x1000_0000;
const WS_VSCROLL: u32 = 0x0020_0000;
const WS_TABSTOP: u32 = 0x0001_0000;
const SWP_NOSIZE: u32 = 1;
const INDENT_PELS: i32 = 10;

#[derive(Clone, Default)]
struct ExItem {
    /// None: asked for (LPSTR_TEXTCALLBACK).
    text: Option<Vec<u16>>,
    image: i32,
    selected: i32,
    overlay: i32,
    indent: i32,
    lparam: usize,
}

struct ComboEx {
    combo: u32,
    items: Vec<ExItem>,
    images: u32,
    font: u32,
    ex: u32,
    unicode_notify: bool,
    /// The height it was given, with the list: the combo box's. Its own
    /// is the field's (fit).
    total: i32,
    /// CBEN_BEGINEDIT was told, and no CBEN_ENDEDIT since.
    editing: bool,
    /// The text was edited since (CBEM_HASEDITCHANGED).
    changed: bool,
}

fn st(h: u32) -> Option<&'static mut ComboEx> {
    state::<ComboEx>(h)
}

fn img_size(il: u32) -> (i32, i32) {
    if il == 0 {
        return (0, 0);
    }
    let (mut cx, mut cy) = (0, 0);
    unsafe { crate::imagelist::ImageList_GetIconSize(il, &mut cx, &mut cy) };
    (cx, cy)
}

/// The items' height: the font's or the images', and a little.
fn item_height(h: u32, t: &ComboEx) -> i32 {
    font_height(h, t.font).max(img_size(t.images).1) + 2
}

/// The COMBOBOXEXITEM of an item, for notifications.
fn item_fields(mask: u32, i: i32, it: &ExItem, buf: usize) -> Fields {
    let f = Fields::new().d(mask).w(i as isize as usize).w(buf).d(260);
    f.d(it.image as u32).d(it.selected as u32).d(it.overlay as u32).d(it.indent as u32).w(it.lparam)
}

/// NMCOMBOBOXEX: the header, then a COMBOBOXEXITEM.
fn notify_item(h: u32, code: i32, i: i32, it: &ExItem, text_buf: usize) -> (usize, Vec<u8>) {
    let mask = CBEIF_TEXT | CBEIF_IMAGE | CBEIF_SELECTEDIMAGE | CBEIF_OVERLAY | CBEIF_INDENT | CBEIF_LPARAM;
    let e = item_fields(mask, i, it, text_buf);
    notify_with(h, code, &e)
}

/// An item's text and images (callbacks asked for: CBEN_GETDISPINFO).
fn resolved(h: u32, i: usize) -> Option<(Vec<u16>, i32, i32, i32)> {
    let t = st(h)?;
    let it = t.items.get(i)?.clone();
    let wide = t.unicode_notify;
    if it.text.is_some() && it.image != I_IMAGECALLBACK && it.selected != I_IMAGECALLBACK {
        return Some((it.text.clone().unwrap_or_default(), it.image, it.selected, it.indent));
    }
    let mut buf = alloc::vec![0u16; 264];
    let mut mask = 0;
    if it.text.is_none() {
        mask |= CBEIF_TEXT;
    }
    if it.image == I_IMAGECALLBACK {
        mask |= CBEIF_IMAGE;
    }
    if it.selected == I_IMAGECALLBACK {
        mask |= CBEIF_SELECTEDIMAGE;
    }
    let e = item_fields(mask, i as i32, &it, buf.as_mut_ptr() as usize);
    let (_, out) = notify_with(h, if wide { CBEN_GETDISPINFOW } else { CBEN_GETDISPINFOA }, &e);
    let o = out.as_ptr() as usize + NMHDR;
    let text = if it.text.is_none() { text_arg(rdw(o, at(8, 16)), wide).unwrap_or_default() } else { it.text.clone().unwrap_or_default() };
    let (img, sel) = (if it.image == I_IMAGECALLBACK { rd32(o, at(16, 28)) as i32 } else { it.image }, if it.selected == I_IMAGECALLBACK { rd32(o, at(20, 32)) as i32 } else { it.selected });
    if rd32(o, 0) & CBEIF_DI_SETITEM != 0 {
        if let Some(t) = st(h) {
            if let Some(x) = t.items.get_mut(i) {
                x.text = Some(text.clone());
                x.image = img;
                x.selected = sel;
            }
        }
    }
    Some((text, img, sel, it.indent))
}

/// Read a COMBOBOXEXITEM's fields into an item.
fn read_item(p: usize, wide: bool, it: &mut ExItem) {
    let mask = rd32(p, 0);
    if mask & CBEIF_TEXT != 0 {
        let s = rdw(p, at(8, 16));
        it.text = if s == LPSTR_TEXTCALLBACK { None } else { Some(text_arg(s, wide).unwrap_or_default()) };
    }
    if mask & CBEIF_IMAGE != 0 {
        it.image = rd32(p, at(16, 28)) as i32;
    }
    if mask & CBEIF_SELECTEDIMAGE != 0 {
        it.selected = rd32(p, at(20, 32)) as i32;
    }
    if mask & CBEIF_OVERLAY != 0 {
        it.overlay = rd32(p, at(24, 36)) as i32;
    }
    if mask & CBEIF_INDENT != 0 {
        it.indent = rd32(p, at(28, 40)) as i32;
    }
    if mask & CBEIF_LPARAM != 0 {
        it.lparam = rdw(p, at(32, 48));
    }
}

fn combo_text(it: &ExItem) -> Vec<u16> {
    let mut v = it.text.clone().unwrap_or_default();
    v.push(0);
    v
}

fn insert(h: u32, p: usize, wide: bool) -> u32 {
    let Some(t) = st(h) else { return u32::MAX };
    let mut it = ExItem { selected: 0, ..Default::default() };
    read_item(p, wide, &mut it);
    if rd32(p, 0) & CBEIF_SELECTEDIMAGE == 0 {
        it.selected = it.image;
    }
    let i = rd32(p, at(4, 8)) as i32;
    let i = if i < 0 || i as usize > t.items.len() { t.items.len() } else { i as usize };
    t.items.insert(i, it.clone());
    let s = combo_text(&it);
    let combo = t.combo;
    unsafe { SendMessageW(combo, CB_INSERTSTRING, (i as u32) as usize, s.as_ptr() as usize) };
    notify_item(h, CBEN_INSERTITEM, i as i32, &it, 0);
    i as u32
}

fn set_item(h: u32, p: usize, wide: bool) -> u32 {
    let Some(t) = st(h) else { return 0 };
    let i = rd32(p, at(4, 8)) as i32;
    let i = if i < 0 { (unsafe { SendMessageW(t.combo, CB_GETCURSEL, 0, 0) }) as i32 } else { i };
    if i < 0 || i as usize >= t.items.len() {
        return 0;
    }
    let mut it = t.items[i as usize].clone();
    read_item(p, wide, &mut it);
    let text_changed = rd32(p, 0) & CBEIF_TEXT != 0;
    t.items[i as usize] = it.clone();
    if text_changed {
        // The combo box's copy: replaced (the selection kept).
        let combo = t.combo;
        let sel = unsafe { SendMessageW(combo, CB_GETCURSEL, 0, 0) };
        let s = combo_text(&it);
        unsafe {
            SendMessageW(combo, CB_DELETESTRING, (i as u32) as usize, 0);
            SendMessageW(combo, CB_INSERTSTRING, (i as u32) as usize, s.as_ptr() as usize);
            SendMessageW(combo, CB_SETCURSEL, sel, 0);
        }
    }
    unsafe { InvalidateRect(st(h).map_or(0, |t| t.combo), core::ptr::null(), 1) };
    1
}

fn get_item(h: u32, p: usize, wide: bool) -> u32 {
    let Some(t) = st(h) else { return 0 };
    let i = rd32(p, at(4, 8)) as i32;
    let i = if i < 0 { (unsafe { SendMessageW(t.combo, CB_GETCURSEL, 0, 0) }) as i32 } else { i };
    if i < 0 || i as usize >= t.items.len() {
        return 0;
    }
    let mask = rd32(p, 0);
    let Some((text, img, sel, indent)) = resolved(h, i as usize) else { return 0 };
    let Some(t) = st(h) else { return 0 };
    let it = &t.items[i as usize];
    if mask & CBEIF_TEXT != 0 {
        put_text(&text, rdw(p, at(8, 16)), rd32(p, at(12, 24)) as i32, wide);
    }
    if mask & CBEIF_IMAGE != 0 {
        wr32(p, at(16, 28), img as u32);
    }
    if mask & CBEIF_SELECTEDIMAGE != 0 {
        wr32(p, at(20, 32), sel as u32);
    }
    if mask & CBEIF_OVERLAY != 0 {
        wr32(p, at(24, 36), it.overlay as u32);
    }
    if mask & CBEIF_INDENT != 0 {
        wr32(p, at(28, 40), indent as u32);
    }
    if mask & CBEIF_LPARAM != 0 {
        wrw(p, at(32, 48), it.lparam);
    }
    1
}

fn delete(h: u32, i: usize) -> u32 {
    let Some(t) = st(h) else { return u32::MAX };
    if i as usize >= t.items.len() {
        return u32::MAX;
    }
    let it = t.items.remove(i as usize);
    let combo = t.combo;
    let r = unsafe { SendMessageW(combo, CB_DELETESTRING, i, 0) };
    notify_item(h, CBEN_DELETEITEM, i as i32, &it, 0);
    r as u32
}

/// WM_DRAWITEM from the combo box: DRAWITEMSTRUCT {CtlType, CtlID,
/// itemID, itemAction, itemState, hwndItem, hDC, rcItem, itemData}.
fn draw(h: u32, p: usize) {
    let id = rd32(p, 8) as i32;
    let state = rd32(p, 16);
    let hdc = rd32(p, at(24, 32));
    let r = Rect::read(p + at(28, 40)).unwrap_or_default();
    let field = state & 0x1000 != 0; // ODS_COMBOBOXEDIT
    let selected = state & 0x1 != 0;
    let Some(t) = st(h) else { return };
    let (images, font) = (t.images, t.font);
    let old = unsafe { SelectObject(hdc, font_or_default(font)) };
    fill(hdc, &r, if selected { COLOR_HIGHLIGHT } else { COLOR_WINDOW });
    if id >= 0 {
        if let Some((text, img, sel, indent)) = resolved(h, id as usize) {
            let (iw, ih) = img_size(images);
            let mut x = r.l + 2 + if field { 0 } else { indent * INDENT_PELS };
            let image = if selected && !field { sel } else { img };
            if images != 0 && image >= 0 {
                crate::imagelist::ImageList_Draw(images, image, hdc, x, r.t + (r.h() - ih) / 2, 1); // ILD_TRANSPARENT
            }
            if images != 0 {
                x += iw + 4;
            }
            let tr = Rect::new(x, r.t, r.r, r.b);
            draw_text(hdc, &text, &tr, DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX, sys(if selected { COLOR_HIGHLIGHTTEXT } else { COLOR_WINDOWTEXT }));
        }
    }
    if state & 0x10 != 0 && selected {
        unsafe { DrawFocusRect(hdc, &r) };
    }
    unsafe { SelectObject(hdc, old) };
}

fn set_heights(h: u32) {
    let Some(t) = st(h) else { return };
    let ih = item_height(h, t);
    let combo = t.combo;
    unsafe {
        SendMessageW(combo, CB_SETITEMHEIGHT, 0, (ih as u32) as usize);
        SendMessageW(combo, CB_SETITEMHEIGHT, u32::MAX as usize, (ih as u32) as usize);
    }
}

/// The combo box `cx` wide in the window, and the window's height that
/// takes: the field alone, whatever height was asked for, but for a combo
/// box with its list always in view (7-Zip puts one made 620 high into a
/// rebar as high as the window is then).
fn fit(h: u32, cx: i32) -> Option<i32> {
    let t = st(h)?;
    if t.combo == 0 {
        return None;
    }
    let mut r = Rect::default();
    unsafe {
        SetWindowPos(t.combo, 0, 0, 0, cx, t.total, 0x16); // SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE
        GetWindowRect(t.combo, &mut r);
    }
    (style(h) & 3 != 1).then_some(r.h()) // CBS_SIMPLE
}

/// The window's borders: (both sides, top and bottom).
fn borders(h: u32) -> (i32, i32) {
    let mut r = Rect::default();
    unsafe { GetWindowRect(h, &mut r) };
    let c = client(h);
    (r.w() - c.w(), r.h() - c.h())
}

/// As high as the field is now.
fn refit(h: u32) {
    let c = client(h);
    if let Some(cy) = fit(h, c.w()) {
        let (bx, by) = borders(h);
        unsafe { SetWindowPos(h, 0, 0, 0, c.w() + bx, cy + by, 0x16) };
    }
}

fn begin_edit(h: u32) {
    let Some(t) = st(h) else { return };
    if !t.editing {
        (t.editing, t.changed) = (true, false);
        crate::ctl::notify(h, CBEN_BEGINEDIT);
    }
}

/// CBEN_ENDEDIT: NMCBEENDEDIT is fChanged, iNewSelection (the item with
/// the field's text, else -1), szText, iWhy. After Enter that item is
/// selected, unless the program answers TRUE.
fn end_edit(h: u32, why: u32) {
    let Some(t) = st(h) else { return };
    if !t.editing && why != CBENF_RETURN && why != CBENF_ESCAPE {
        return;
    }
    t.editing = false;
    let mut text = [0u16; END_TEXT];
    let n = unsafe { GetWindowTextW(t.combo, text.as_mut_ptr(), END_TEXT as i32) }.max(0) as usize;
    let found = (0..t.items.len()).find(|&i| {
        resolved(h, i).is_some_and(|(s, ..)| s.iter().take_while(|&&c| c != 0).eq(text[..n].iter()))
    });
    let Some(t) = st(h) else { return };
    let wide = t.unicode_notify;
    let mut b = alloc::vec![0u8; 8 + if wide { 2 * END_TEXT } else { END_TEXT }];
    b[..4].copy_from_slice(&(t.changed as u32).to_le_bytes());
    b[4..8].copy_from_slice(&found.map_or(-1, |i| i as i32).to_le_bytes());
    crate::ctl::put_text(&text[..n], b[8..].as_mut_ptr() as usize, END_TEXT as i32, wide);
    b.extend_from_slice(&why.to_le_bytes());
    let refused = notify_with(h, if wide { CBEN_ENDEDITW } else { CBEN_ENDEDITA }, &b).0 != 0;
    if let (CBENF_RETURN, false, Some(i), Some(t)) = (why, refused, found, st(h)) {
        unsafe { SendMessageW(t.combo, CB_SETCURSEL, i, 0) };
    }
}

/// The edit control's subclass: `h` (the reference data) hears of the
/// edit's beginning and end. Enter and Esc go no further, but to close a
/// dropped list.
extern "stdcall" fn edit_proc(w: usize, m: u32, wp: usize, lp: usize, _id: usize, h: usize) -> usize {
    let (w, h) = (w as u32, h as u32);
    let next = || crate::subclass::DefSubclassProc(w, m, wp, lp);
    match m {
        WM_SETFOCUS => {
            let r = next();
            begin_edit(h);
            r
        }
        WM_KILLFOCUS => {
            let r = next();
            end_edit(h, CBENF_KILLFOCUS);
            r
        }
        WM_KEYDOWN if wp == VK_RETURN || wp == VK_ESCAPE => {
            if st(h).is_some_and(|t| unsafe { SendMessageW(t.combo, CB_GETDROPPEDSTATE, 0, 0) } != 0) {
                next();
            }
            end_edit(h, if wp == VK_RETURN { CBENF_RETURN } else { CBENF_ESCAPE });
            0
        }
        WM_CHAR if wp == VK_RETURN || wp == VK_ESCAPE => 0,
        _ => next(),
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2CctlComboExProc(h: u32, m: u32, w: usize, l: usize) -> usize {
    match m {
        WM_NCCREATE => {
            set_state(h, ComboEx { combo: 0, items: Vec::new(), images: 0, font: 0, ex: 0, unicode_notify: false, total: 0, editing: false, changed: false });
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        WM_NCDESTROY => {
            drop_state::<ComboEx>(h);
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        WM_CREATE => {
            // No scroll bars of its own (VCL's TComboBoxEx comes with
            // WS_VSCROLL for its list), as Windows' takes them off.
            unsafe {
                SetWindowLongW(h, GWL_STYLE, style(h) & !(WS_VSCROLL | 0x0010_0000));
                ShowScrollBar(h, 3, 0);
            }
            // CREATESTRUCT's cy: the height with the list.
            let total = rd32(l, at(16, 32)) as i32;
            let c = client(h);
            let kind = style(h) & 3;
            let kind = if kind == 0 { 2 } else { kind }; // CBS_DROPDOWN
            let cs = WS_CHILD | WS_VISIBLE | WS_VSCROLL | WS_TABSTOP | kind | 0x10 | 0x200 | (style(h) & 0x40); // CBS_OWNERDRAWFIXED | CBS_HASSTRINGS | CBS_AUTOHSCROLL
            let class = wz("ComboBox");
            let id = unsafe { GetWindowLongW(h, GWL_ID) };
            let combo = unsafe { CreateWindowExW(0, class.as_ptr(), core::ptr::null(), cs, 0, 0, c.w(), total.max(c.h()), h, id, 0, 0) };
            let parent = unsafe { GetParent(h) };
            let f = unsafe { SendMessageW(parent, WM_NOTIFYFORMAT, crate::handle(h), 3) };
            if let Some(t) = st(h) {
                t.combo = combo;
                t.unicode_notify = f == 2;
                t.total = total.max(c.h());
            }
            let edit = if kind == 3 { 0 } else { unsafe { GetWindow(combo, 5) } }; // GW_CHILD
            if edit != 0 {
                crate::subclass::SetWindowSubclass(edit, edit_proc as *const () as usize, 1, crate::handle(h));
            }
            set_heights(h);
            refit(h);
            return 0;
        }
        _ => {}
    }
    let Some(t) = st(h) else { return unsafe { DefWindowProcW(h, m, w, l) } };
    match m {
        // WINDOWPOS: cy (at 20, or 28) is the field's height; a greater one
        // asked for is the list's.
        WM_WINDOWPOSCHANGING => {
            let o = at(20, 28);
            if t.combo != 0 && rd32(l, o + 4) & SWP_NOSIZE == 0 {
                let (bx, by) = borders(h);
                let cy = rd32(l, o) as i32 - by;
                let mut r = Rect::default();
                unsafe { GetWindowRect(t.combo, &mut r) };
                if cy > r.h() || style(h) & 3 == 1 {
                    t.total = cy;
                }
                if let Some(cy) = fit(h, rd32(l, o - 4) as i32 - bx) {
                    wr32(l, o, (cy + by) as u32);
                }
            }
            0
        }
        WM_SIZE => {
            fit(h, client(h).w());
            0
        }
        WM_ERASEBKGND => 1,
        WM_PAINT => {
            paint_message(m, w);
            paint(h, 0, |_| {});
            0
        }
        WM_SETFONT => {
            t.font = w as u32;
            let combo = t.combo;
            unsafe { SendMessageW(combo, WM_SETFONT, w, l) };
            set_heights(h);
            refit(h);
            0
        }
        WM_GETFONT => crate::handle(t.font),
        WM_SETFOCUS => {
            unsafe { SetFocus(t.combo) };
            0
        }
        WM_ENABLE => {
            unsafe { EnableWindow(t.combo, w as i32) };
            0
        }
        WM_MEASUREITEM => {
            if l != 0 {
                wr32(l, 16, item_height(h, t) as u32);
            }
            1
        }
        WM_DRAWITEM => {
            if l != 0 {
                draw(h, l);
            }
            1
        }
        // The combo box's notifications are this one's to its parent.
        WM_COMMAND if l == crate::handle(t.combo) => {
            match w >> 16 & 0xffff {
                CBN_EDITCHANGE => {
                    let edit = unsafe { GetWindow(t.combo, 5) };
                    if edit != 0 && unsafe { GetFocus() } == edit {
                        begin_edit(h);
                    }
                    if let Some(t) = st(h) {
                        t.changed = true;
                    }
                }
                CBN_DROPDOWN => end_edit(h, CBENF_DROPDOWN),
                _ => {}
            }
            let parent = unsafe { GetParent(h) };
            let id = unsafe { GetWindowLongW(h, GWL_ID) } & 0xffff;
            unsafe { SendMessageW(parent, WM_COMMAND, (w & 0xffff_0000) | crate::handle(id), crate::handle(h)) }
        }
        WM_NOTIFY | WM_COMMAND => {
            let parent = unsafe { GetParent(h) };
            unsafe { SendMessageW(parent, m, w, l) }
        }
        WM_NOTIFYFORMAT => {
            if l == 3 {
                let parent = unsafe { GetParent(h) };
                t.unicode_notify = unsafe { SendMessageW(parent, WM_NOTIFYFORMAT, crate::handle(h), 3) } == 2;
            }
            if t.unicode_notify { 2 } else { 1 }
        }
        WM_SETTEXT | WM_GETTEXT | WM_GETTEXTLENGTH => unsafe { SendMessageW(t.combo, m, w, l) },
        CBEM_INSERTITEMA | CBEM_INSERTITEMW => {
            if l == 0 {
                return crate::handle(u32::MAX);
            }
            crate::handle(insert(h, l, m == CBEM_INSERTITEMW))
        }
        CBEM_SETITEMA | CBEM_SETITEMW => {
            if l == 0 {
                return 0;
            }
            crate::handle(set_item(h, l, m == CBEM_SETITEMW))
        }
        CBEM_GETITEMA | CBEM_GETITEMW => {
            if l == 0 {
                return 0;
            }
            crate::handle(get_item(h, l, m == CBEM_GETITEMW))
        }
        CB_DELETESTRING => crate::handle(delete(h, w)),
        CB_RESETCONTENT => {
            let n = t.items.len();
            for i in (0..n).rev() {
                delete(h, crate::handle(i as u32));
            }
            let Some(t) = st(h) else { return 0 };
            unsafe { SendMessageW(t.combo, CB_RESETCONTENT, 0, 0) }
        }
        CBEM_SETIMAGELIST => {
            let old = core::mem::replace(&mut t.images, l as u32);
            set_heights(h);
            if let Some(t) = st(h) {
                unsafe { InvalidateRect(t.combo, core::ptr::null(), 1) };
            }
            crate::handle(old)
        }
        CBEM_GETIMAGELIST => crate::handle(t.images),
        CBEM_GETCOMBOCONTROL => crate::handle(t.combo),
        CBEM_GETEDITCONTROL => {
            if style(h) & 3 == 3 {
                return 0;
            }
            unsafe { crate::handle(GetWindow(t.combo, 5)) } // GW_CHILD: the edit control
        }
        CBEM_SETEXSTYLE | CBEM_SETEXTENDEDSTYLE => {
            let mask = if m == CBEM_SETEXTENDEDSTYLE && w != 0 { w } else { crate::handle(u32::MAX) };
            let old = t.ex;
            t.ex = (t.ex & (!mask) as u32) | ((l & mask)) as u32;
            crate::handle(old)
        }
        CBEM_GETEXSTYLE => crate::handle(t.ex),
        CBEM_HASEDITCHANGED => t.changed as usize,
        CCM_SETUNICODEFORMAT | CCM_GETUNICODEFORMAT => 1,
        // CB_GETITEMDATA, CB_SETITEMDATA: an item's lParam (-1 is the
        // selected one, as CBEM_GETITEM's).
        0x150 | 0x151 => {
            let i = if w as i32 == -1 { unsafe { SendMessageW(t.combo, CB_GETCURSEL, 0, 0) } } else { w };
            let Some(it) = st(h).and_then(|t| t.items.get_mut(i as usize)) else { return crate::handle(u32::MAX) }; // CB_ERR
            if m == 0x150 {
                it.lparam
            } else {
                it.lparam = l;
                0
            }
        }
        // The rest of the combo box's messages are the combo box's.
        0x140..=0x165 => {
            let combo = t.combo;
            unsafe { SendMessageW(combo, m, w, l) }
        }
        _ => unsafe { DefWindowProcW(h, m, w, l) },
    }
}
