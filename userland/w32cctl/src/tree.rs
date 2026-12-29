//! The tree view (SysTreeView32, WC_TREEVIEW). Items live in a slab; an
//! HTREEITEM is 0x1000_0000 + 16 * (slot + 1), so it never meets the
//! TVI_* values. The rows shown are the items whose ancestors are all
//! expanded, in order; the view scrolls by rows (WS_VSCROLL's bar when
//! the style has it). Text and images may be callbacks
//! (TVN_GETDISPINFO); the parent may draw items itself (NM_CUSTOMDRAW).
//! Label editing and drag images are not done: TVM_EDITLABEL gives no
//! edit control.

use alloc::vec::Vec;

use crate::ctl::*;
use crate::win::*;

const TVM_INSERTITEMA: u32 = 0x1100;
const TVM_DELETEITEM: u32 = 0x1101;
const TVM_EXPAND: u32 = 0x1102;
const TVM_GETITEMRECT: u32 = 0x1104;
const TVM_GETCOUNT: u32 = 0x1105;
const TVM_GETINDENT: u32 = 0x1106;
const TVM_SETINDENT: u32 = 0x1107;
const TVM_GETIMAGELIST: u32 = 0x1108;
const TVM_SETIMAGELIST: u32 = 0x1109;
const TVM_GETNEXTITEM: u32 = 0x110a;
const TVM_SELECTITEM: u32 = 0x110b;
const TVM_GETITEMA: u32 = 0x110c;
const TVM_SETITEMA: u32 = 0x110d;
const TVM_EDITLABELA: u32 = 0x110e;
const TVM_GETEDITCONTROL: u32 = 0x110f;
const TVM_GETVISIBLECOUNT: u32 = 0x1110;
const TVM_HITTEST: u32 = 0x1111;
const TVM_CREATEDRAGIMAGE: u32 = 0x1112;
const TVM_SORTCHILDREN: u32 = 0x1113;
const TVM_ENSUREVISIBLE: u32 = 0x1114;
const TVM_SORTCHILDRENCB: u32 = 0x1115;
const TVM_ENDEDITLABELNOW: u32 = 0x1116;
const TVM_GETISEARCHSTRINGA: u32 = 0x1117;
const TVM_SETTOOLTIPS: u32 = 0x1118;
const TVM_GETTOOLTIPS: u32 = 0x1119;
const TVM_SETINSERTMARK: u32 = 0x111a;
const TVM_SETITEMHEIGHT: u32 = 0x111b;
const TVM_GETITEMHEIGHT: u32 = 0x111c;
const TVM_SETBKCOLOR: u32 = 0x111d;
const TVM_SETTEXTCOLOR: u32 = 0x111e;
const TVM_GETBKCOLOR: u32 = 0x111f;
const TVM_GETTEXTCOLOR: u32 = 0x1120;
const TVM_SETSCROLLTIME: u32 = 0x1121;
const TVM_GETSCROLLTIME: u32 = 0x1122;
const TVM_SETINSERTMARKCOLOR: u32 = 0x1125;
const TVM_GETINSERTMARKCOLOR: u32 = 0x1126;
const TVM_GETITEMSTATE: u32 = 0x1127;
const TVM_SETLINECOLOR: u32 = 0x1128;
const TVM_GETLINECOLOR: u32 = 0x1129;
const TVM_INSERTITEMW: u32 = 0x1132;
const TVM_GETISEARCHSTRINGW: u32 = 0x1140;
const TVM_GETITEMW: u32 = 0x113e;
const TVM_SETITEMW: u32 = 0x113f;
const TVM_EDITLABELW: u32 = 0x1141;
const CCM_SETUNICODEFORMAT: u32 = 0x2005;
const CCM_GETUNICODEFORMAT: u32 = 0x2006;

const TVI_ROOT: u32 = 0xffff_0000;
const TVI_FIRST: u32 = 0xffff_0001;
const TVI_LAST: u32 = 0xffff_0002;
const TVI_SORT: u32 = 0xffff_0003;

const TVIF_TEXT: u32 = 1;
const TVIF_IMAGE: u32 = 2;
const TVIF_PARAM: u32 = 4;
const TVIF_STATE: u32 = 8;
const TVIF_SELECTEDIMAGE: u32 = 0x20;
const TVIF_CHILDREN: u32 = 0x40;

const TVIS_SELECTED: u32 = 0x2;
const TVIS_DROPHILITED: u32 = 0x8;
const TVIS_BOLD: u32 = 0x10;
const TVIS_EXPANDED: u32 = 0x20;
const TVIS_EXPANDEDONCE: u32 = 0x40;

const TVS_HASBUTTONS: u32 = 0x1;
const TVS_NOSCROLL: u32 = 0x2000;
const TVS_HASLINES: u32 = 0x2;
const TVS_LINESATROOT: u32 = 0x4;
const TVS_SHOWSELALWAYS: u32 = 0x20;
const TVS_FULLROWSELECT: u32 = 0x1000;
const TVS_NOHSCROLL: u32 = 0x8000;
const WS_VSCROLL: u32 = 0x0020_0000;
const WS_HSCROLL: u32 = 0x0010_0000;

const TVE_COLLAPSE: u32 = 1;
const TVE_EXPAND: u32 = 2;
const TVE_TOGGLE: u32 = 3;
const TVE_COLLAPSERESET: u32 = 0x8000;

const TVC_UNKNOWN: u32 = 0;
const TVC_BYMOUSE: u32 = 1;
const TVC_BYKEYBOARD: u32 = 2;

// Notifications: A, then W.
const TVN_SELCHANGING: [i32; 2] = [-401, -450];
const TVN_SELCHANGED: [i32; 2] = [-402, -451];
const TVN_GETDISPINFO: [i32; 2] = [-403, -452];
const TVN_ITEMEXPANDING: [i32; 2] = [-405, -454];
const TVN_ITEMEXPANDED: [i32; 2] = [-406, -455];
const TVN_DELETEITEM: [i32; 2] = [-409, -458];
const TVN_KEYDOWN: i32 = -412;
const NM_CUSTOMDRAW: i32 = -12;

const I_CALLBACK: i32 = -1;

#[derive(Clone)]
struct Item {
    text: Option<Vec<u16>>, // None: LPSTR_TEXTCALLBACK
    image: i32,
    sel_image: i32,
    state: u32,
    children: i32, // cChildren: 0, 1, or I_CHILDRENCALLBACK (-2 here: ask)
    param: usize,
    parent: Option<usize>,
    kids: Vec<usize>,
    /// The text's width, measured once (-1: not yet).
    width: i32,
}

struct Tree {
    /// Wheel amounts short of a line (ctl::wheel_lines).
    wheel: i32,
    hwheel: i32,
    /// Pixels scrolled to the left.
    left: i32,
    items: Vec<Option<Item>>,
    roots: Vec<usize>,
    sel: Option<usize>,
    drop: Option<usize>,
    top: usize,
    indent: i32,
    item_h: i32,
    himl: u32,
    state_iml: u32,
    font: u32,
    bk: u32,
    fg: u32,
    line: u32,
    unicode_notify: bool,
    unicode: bool,
    capture_button: Option<usize>,
}

fn handle(i: usize) -> u32 {
    0x1000_0000 + 16 * (i as u32 + 1)
}

impl Tree {
    fn slot(&self, h: u32) -> Option<usize> {
        if h < 0x1000_0010 || h % 16 != 0 {
            return None;
        }
        let i = ((h - 0x1000_0000) / 16 - 1) as usize;
        self.items.get(i).and_then(|x| x.as_ref()).map(|_| i)
    }

    fn item(&self, i: usize) -> &Item {
        self.items[i].as_ref().unwrap()
    }

    fn item_mut(&mut self, i: usize) -> &mut Item {
        self.items[i].as_mut().unwrap()
    }

    fn siblings(&self, i: usize) -> &Vec<usize> {
        match self.item(i).parent {
            Some(p) => &self.item(p).kids,
            None => &self.roots,
        }
    }

    fn level(&self, i: usize) -> i32 {
        let mut n = 0;
        let mut c = self.item(i).parent;
        while let Some(p) = c {
            n += 1;
            c = self.item(p).parent;
        }
        n
    }

    fn has_children(&self, i: usize) -> bool {
        let it = self.item(i);
        !it.kids.is_empty() || it.children == 1 || it.children == -2
    }

    fn expanded(&self, i: usize) -> bool {
        self.item(i).state & TVIS_EXPANDED != 0
    }

    /// The rows shown: every item whose ancestors are expanded.
    fn rows(&self) -> Vec<usize> {
        let mut out = Vec::new();
        fn walk(t: &Tree, list: &[usize], out: &mut Vec<usize>) {
            for &i in list {
                out.push(i);
                if t.expanded(i) {
                    walk(t, &t.item(i).kids, out);
                }
            }
        }
        walk(self, &self.roots, &mut out);
        out
    }

    fn count(&self) -> usize {
        self.items.iter().filter(|x| x.is_some()).count()
    }
}

fn st(h: u32) -> Option<&'static mut Tree> {
    state::<Tree>(h)
}

fn row_height(h: u32, t: &Tree) -> i32 {
    if t.item_h > 0 {
        return t.item_h;
    }
    let mut rh = font_height(h, t.font) + 2;
    if t.himl != 0 {
        let (mut cx, mut cy) = (0, 0);
        unsafe { crate::imagelist::ImageList_GetIconSize(t.himl, &mut cx, &mut cy) };
        rh = rh.max(cy + 1);
    }
    rh.max(16)
}

fn image_size(himl: u32) -> (i32, i32) {
    if himl == 0 {
        return (0, 0);
    }
    let (mut cx, mut cy) = (0, 0);
    unsafe { crate::imagelist::ImageList_GetIconSize(himl, &mut cx, &mut cy) };
    (cx, cy)
}

/// An item's text (asking the parent for a callback's).
fn text_of(h: u32, t: &Tree, i: usize) -> Vec<u16> {
    match &t.item(i).text {
        Some(s) => s.clone(),
        None => {
            let (img, _) = dispinfo(h, t, i, TVIF_TEXT);
            img.unwrap_or_default()
        }
    }
}

/// TVN_GETDISPINFO for `mask`: the text and (image, selected image).
fn dispinfo(h: u32, t: &Tree, i: usize, mask: u32) -> (Option<Vec<u16>>, (i32, i32)) {
    let wide = t.unicode_notify;
    let mut buf = alloc::vec![0u16; 260];
    let it = t.item(i);
    let item = Fields::new().d(mask).w(crate::handle(handle(i))).d(it.state).d(0).w(buf.as_mut_ptr() as usize).d(260);
    let item = item.d(it.image as u32).d(it.sel_image as u32).d(0).w(it.param);
    let (_, b) = notify_with(h, TVN_GETDISPINFO[wide as usize], &item);
    let o = b.as_ptr() as usize + NMHDR;
    let text = (mask & TVIF_TEXT != 0).then(|| text_arg(rdw(o, at(16, 24)), wide).unwrap_or_default());
    (text, (rd32(o, at(24, 36)) as i32, rd32(o, at(28, 40)) as i32))
}

/// Add the TVITEM of an item (zeros for none), for notifications.
fn tvitem(f: Fields, t: &Tree, i: Option<usize>) -> Fields {
    let f = f.align();
    let Some(i) = i else { return f.d(0).w(0).d(0).d(0).w(0).d(0).d(0).d(0).d(0).w(0) };
    let it = t.item(i);
    let f = f.d(TVIF_HANDLE | TVIF_PARAM | TVIF_STATE | TVIF_IMAGE | TVIF_SELECTEDIMAGE).w(crate::handle(handle(i)));
    f.d(it.state).d(0xffff).w(0).d(0).d(it.image as u32).d(it.sel_image as u32).d(it.children as u32).w(it.param)
}

const TVIF_HANDLE: u32 = 0x10;

/// NMTREEVIEW: action, itemOld, itemNew, ptDrag.
fn nm_treeview(h: u32, code: [i32; 2], action: u32, old: Option<usize>, new: Option<usize>) -> u32 {
    let Some(t) = st(h) else { return 0 };
    let b = tvitem(tvitem(Fields::new().d(action), t, old), t, new).d(0).d(0);
    (notify_with(h, code[t.unicode_notify as usize], &b).0) as u32
}

fn update_scroll(h: u32) {
    // SetScrollInfo may show or hide the bar: WM_SIZE comes back here.
    static BUSY: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    if BUSY.swap(h, core::sync::atomic::Ordering::Relaxed) == h {
        return;
    }
    update_scroll_(h);
    BUSY.store(0, core::sync::atomic::Ordering::Relaxed);
}

fn update_scroll_(h: u32) {
    // A bar shown or hidden changes the room for the other: once more.
    for _ in 0..2 {
        let changed = update_hscroll(h);
        if !(update_vscroll(h) | changed) {
            break;
        }
    }
}

/// The widest shown row: indent, image and text (the text widths kept
/// in the items, so this measures only new or changed text). Text the
/// program gives on request (LPSTR_TEXTCALLBACK, as Delphi's TTreeNodes
/// do) is measured when painted, as Windows does: asked for here it may
/// not be there yet (Delphi sets a node's text after inserting it), and
/// asking for every row at every insert would be a notification each.
fn content_width(h: u32, t: &mut Tree) -> i32 {
    let s = style(h);
    let root_indent = if s & TVS_LINESATROOT != 0 && s & (TVS_HASLINES | TVS_HASBUTTONS) != 0 { 1 } else { 0 };
    let (iw, _) = image_size(t.himl);
    let img = if t.himl != 0 { iw + 3 } else { 0 };
    let mut fd = None;
    let mut widest = 0;
    for i in t.rows() {
        if t.item(i).width < 0 && t.item(i).text.is_some() {
            let hdc = fd.get_or_insert_with(|| FontDc::new(h, t.font)).hdc;
            let w = label_width_plain(hdc, &text_of(h, t, i)) + 4;
            t.item_mut(i).width = w;
        }
        widest = widest.max((t.level(i) + root_indent) * t.indent + 2 + img + t.item(i).width.max(0));
    }
    widest
}

/// The horizontal bar, as Windows': there while a row is wider than the
/// window unless TVS_NOHSCROLL. True when it came or went.
fn update_hscroll(h: u32) -> bool {
    let Some(t) = st(h) else { return false };
    if style(h) & TVS_NOHSCROLL != 0 {
        t.left = 0;
        return false;
    }
    let width = content_width(h, t);
    let cw = client(h).w().max(1);
    t.left = t.left.clamp(0, (width - cw).max(0));
    let need = width > cw;
    let changed = need != (style(h) & WS_HSCROLL != 0);
    if changed {
        unsafe { ShowScrollBar(h, 0, need as i32) };
    }
    if style(h) & WS_HSCROLL != 0 {
        let si = [28u32, 0x17, 0, (width - 1).max(0) as u32, cw as u32, t.left as u32, 0];
        unsafe { SetScrollInfo(h, 0, si.as_ptr(), 1) };
    }
    changed
}

fn update_vscroll(h: u32) -> bool {
    let Some(t) = st(h) else { return false };
    let n = t.rows().len();
    let per = (client(h).h() / row_height(h, t)).max(1) as usize;
    if t.top + per > n {
        t.top = n.saturating_sub(per);
    }
    // As Windows' tree view, the vertical bar comes and goes with the
    // rows unless TVS_NOSCROLL (the program's own WS_VSCROLL aside).
    let mut changed = false;
    if style(h) & TVS_NOSCROLL == 0 {
        let need = n > per;
        if need != (style(h) & WS_VSCROLL != 0) {
            unsafe { ShowScrollBar(h, 1, need as i32) };
            changed = true;
        }
    }
    if style(h) & WS_VSCROLL != 0 {
        // SCROLLINFO: cbSize, fMask (SIF_ALL), nMin, nMax, nPage, nPos.
        let si = [28u32, 0x17, 0, n.saturating_sub(1) as u32, per as u32, t.top as u32, 0];
        unsafe { SetScrollInfo(h, 1, si.as_ptr(), 1) };
    }
    changed
}

unsafe extern "stdcall" {
    #[link_name = "W32USER.SetScrollInfo"]
    fn SetScrollInfo(h: u32, bar: i32, si: *const u32, redraw: i32) -> i32;
    #[link_name = "W32USER.ShowScrollBar"]
    fn ShowScrollBar(h: u32, bar: i32, show: i32) -> i32;
}

/// Select an item (None: none), with notifications when `action` is
/// not TVC_UNKNOWN or `notify` is set.
fn select(h: u32, i: Option<usize>, action: u32) -> bool {
    let Some(t) = st(h) else { return false };
    if t.sel == i {
        return true;
    }
    let old = t.sel;
    if nm_treeview(h, TVN_SELCHANGING, action, old, i) != 0 {
        return false;
    }
    let Some(t) = st(h) else { return false };
    if let Some(o) = old.filter(|&o| t.items.get(o).is_some_and(|x| x.is_some())) {
        t.item_mut(o).state &= !TVIS_SELECTED;
    }
    t.sel = i;
    if let Some(n) = i {
        t.item_mut(n).state |= TVIS_SELECTED;
        ensure_visible(h, n, false);
    }
    invalidate(h);
    nm_treeview(h, TVN_SELCHANGED, action, old, i);
    true
}

/// Expand or collapse (TVE_*): TVN_ITEMEXPANDING (which may say no),
/// then TVN_ITEMEXPANDED.
fn expand(h: u32, i: usize, how: usize) -> bool {
    let Some(t) = st(h) else { return false };
    let is = t.expanded(i);
    let open = match (how & 3) as u32 {
        TVE_COLLAPSE => false,
        TVE_EXPAND => true,
        TVE_TOGGLE => !is,
        _ => return false,
    };
    if open == is && how & TVE_COLLAPSERESET as usize == 0 {
        return true;
    }
    if open && !t.has_children(i) {
        return false;
    }
    let action = if open { TVE_EXPAND } else { TVE_COLLAPSE };
    if nm_treeview(h, TVN_ITEMEXPANDING, action, None, Some(i)) != 0 {
        return false;
    }
    let Some(t) = st(h) else { return false };
    if t.items.get(i).is_none_or(|x| x.is_none()) {
        return false;
    }
    if open {
        t.item_mut(i).state |= TVIS_EXPANDED | TVIS_EXPANDEDONCE;
    } else {
        t.item_mut(i).state &= !TVIS_EXPANDED;
        // A selection inside goes to the item collapsed.
        if let Some(s) = t.sel {
            let mut c = t.item(s).parent;
            while let Some(p) = c {
                if p == i {
                    t.item_mut(s).state &= !TVIS_SELECTED;
                    t.sel = Some(i);
                    t.item_mut(i).state |= TVIS_SELECTED;
                    break;
                }
                c = t.item(p).parent;
            }
        }
        if how & TVE_COLLAPSERESET as usize != 0 {
            let kids = t.item(i).kids.clone();
            for k in kids {
                delete(h, k);
            }
            if let Some(t) = st(h) {
                t.item_mut(i).state &= !TVIS_EXPANDEDONCE;
            }
        }
    }
    update_scroll(h);
    invalidate(h);
    nm_treeview(h, TVN_ITEMEXPANDED, action, None, Some(i));
    true
}

fn ensure_visible(h: u32, i: usize, expand_parents: bool) {
    if expand_parents {
        let mut chain = Vec::new();
        if let Some(t) = st(h) {
            let mut c = t.item(i).parent;
            while let Some(p) = c {
                chain.push(p);
                c = t.item(p).parent;
            }
        }
        for p in chain.into_iter().rev() {
            if st(h).is_some_and(|t| !t.expanded(p)) {
                expand(h, p, TVE_EXPAND as usize);
            }
        }
    }
    let Some(t) = st(h) else { return };
    let rows = t.rows();
    let Some(r) = rows.iter().position(|&x| x == i) else { return };
    let per = (client(h).h() / row_height(h, t)).max(1) as usize;
    if r < t.top {
        t.top = r;
    } else if r >= t.top + per {
        t.top = r + 1 - per;
    }
    update_scroll(h);
}

/// Delete an item and its children (TVN_DELETEITEM for each, children
/// first).
fn delete(h: u32, i: usize) {
    let kids = match st(h) {
        Some(t) if t.items.get(i).is_some_and(|x| x.is_some()) => t.item(i).kids.clone(),
        _ => return,
    };
    for k in kids {
        delete(h, k);
    }
    nm_treeview(h, TVN_DELETEITEM, 0, Some(i), None);
    let Some(t) = st(h) else { return };
    if t.items.get(i).is_none_or(|x| x.is_none()) {
        return;
    }
    let parent = t.item(i).parent;
    match parent {
        Some(p) => t.item_mut(p).kids.retain(|&x| x != i),
        None => t.roots.retain(|&x| x != i),
    }
    if t.sel == Some(i) {
        t.sel = None;
    }
    if t.drop == Some(i) {
        t.drop = None;
    }
    t.items[i] = None;
}

fn read_item(p: usize, wide: bool, it: &mut Item) {
    let mask = rd32(p, 0);
    if mask & TVIF_STATE != 0 {
        let (s, m) = (rd32(p, at(8, 16)), rd32(p, at(12, 20)));
        it.state = (it.state & !m) | (s & m);
    }
    if mask & TVIF_TEXT != 0 {
        it.text = if rdw(p, at(16, 24)) == usize::MAX { None } else { Some(text_arg(rdw(p, at(16, 24)), wide).unwrap_or_default()) };
        it.width = -1;
    }
    if mask & TVIF_IMAGE != 0 {
        it.image = rd32(p, at(24, 36)) as i32;
    }
    if mask & TVIF_SELECTEDIMAGE != 0 {
        it.sel_image = rd32(p, at(28, 40)) as i32;
    }
    if mask & TVIF_CHILDREN != 0 {
        it.children = match rd32(p, at(32, 44)) as i32 {
            -1 => -2,
            0 => 0,
            _ => 1,
        };
    }
    if mask & TVIF_PARAM != 0 {
        it.param = rdw(p, at(36, 48));
    }
}

fn insert(h: u32, p: usize, wide: bool) -> u32 {
    let Some(t) = st(h) else { return 0 };
    let (parent_h, after) = (rd32(p, 0), rd32(p, at(4, 8)));
    let parent = if parent_h == 0 || parent_h == TVI_ROOT { None } else { t.slot(parent_h) };
    if parent_h != 0 && parent_h != TVI_ROOT && parent.is_none() {
        return 0;
    }
    let mut it = Item { text: Some(Vec::new()), image: 0, sel_image: 0, state: 0, children: 0, param: 0, parent, kids: Vec::new(), width: -1 };
    read_item(p + 2 * W, wide, &mut it);
    it.state &= !(TVIS_SELECTED);
    let slot = match t.items.iter().position(|x| x.is_none()) {
        Some(s) => {
            t.items[s] = Some(it);
            s
        }
        None => {
            t.items.push(Some(it));
            t.items.len() - 1
        }
    };
    let text = t.item(slot).text.clone().unwrap_or_default();
    let list_pos = {
        let list = match parent {
            Some(pp) => &t.item(pp).kids,
            None => &t.roots,
        };
        match after {
            TVI_FIRST => 0,
            TVI_LAST | 0 => list.len(),
            TVI_SORT => list
                .iter()
                .position(|&k| {
                    let kt = t.item(k).text.clone().unwrap_or_default();
                    cmp_text(&kt, &text) == core::cmp::Ordering::Greater
                })
                .unwrap_or(list.len()),
            a => t.slot(a).and_then(|ai| list.iter().position(|&k| k == ai)).map_or(list.len(), |k| k + 1),
        }
    };
    match parent {
        Some(pp) => t.item_mut(pp).kids.insert(list_pos, slot),
        None => t.roots.insert(list_pos, slot),
    }
    update_scroll(h);
    invalidate(h);
    handle(slot)
}

fn cmp_text(a: &[u16], b: &[u16]) -> core::cmp::Ordering {
    let up = |c: u16| if (b'a' as u16..=b'z' as u16).contains(&c) { c - 32 } else { c };
    a.iter().map(|&c| up(c)).cmp(b.iter().map(|&c| up(c)))
}

const TVHT_NOWHERE: u32 = 1;
const TVHT_ONITEMICON: u32 = 2;
const TVHT_ONITEMLABEL: u32 = 4;
const TVHT_ONITEMINDENT: u32 = 8;
const TVHT_ONITEMBUTTON: u32 = 0x10;
const TVHT_ONITEMRIGHT: u32 = 0x20;
const TVHT_ABOVE: u32 = 0x100;
const TVHT_BELOW: u32 = 0x200;

/// The geometry of a shown item: (row rect, x of its button's centre,
/// x of its image, x of its text, text width).
fn geometry(h: u32, t: &Tree, i: usize, row: usize, hdc: u32) -> (Rect, i32, i32, i32, i32) {
    let s = style(h);
    let c = client(h);
    let rh = row_height(h, t);
    let y = (row as i32 - t.top as i32) * rh;
    let root_indent = if s & TVS_LINESATROOT != 0 && s & (TVS_HASLINES | TVS_HASBUTTONS) != 0 { 1 } else { 0 };
    let x0 = (t.level(i) + root_indent) * t.indent - t.left;
    let bx = x0 - t.indent / 2;
    let (iw, _) = image_size(t.himl);
    let img_x = x0 + 2;
    let text_x = img_x + if t.himl != 0 { iw + 3 } else { 0 };
    let tw = label_width_plain(hdc, &text_of(h, t, i)) + 4;
    (Rect::new(c.l, y, c.r, y + rh), bx, img_x, text_x, tw)
}

fn label_width_plain(hdc: u32, s: &[u16]) -> i32 {
    text_size(hdc, s).0
}

fn hit(h: u32, x: i32, y: i32) -> (Option<usize>, u32) {
    let Some(t) = st(h) else { return (None, TVHT_NOWHERE) };
    let c = client(h);
    if y < 0 {
        return (None, TVHT_ABOVE);
    }
    if y >= c.b {
        return (None, TVHT_BELOW);
    }
    let rows = t.rows();
    let rh = row_height(h, t);
    let r = t.top + (y / rh) as usize;
    let Some(&i) = rows.get(r) else { return (None, TVHT_NOWHERE) };
    let fd = FontDc::new(h, t.font);
    let (_, bx, img_x, text_x, tw) = geometry(h, t, i, r, fd.hdc);
    let flags = if style(h) & TVS_HASBUTTONS != 0 && t.has_children(i) && (x - bx).abs() <= 5 {
        TVHT_ONITEMBUTTON
    } else if x < img_x {
        TVHT_ONITEMINDENT
    } else if x < text_x {
        TVHT_ONITEMICON
    } else if x < text_x + tw {
        TVHT_ONITEMLABEL
    } else {
        TVHT_ONITEMRIGHT
    };
    (Some(i), flags)
}

/// NM_CUSTOMDRAW: NMCUSTOMDRAW (stage, hdc, rect, item, state, lParam)
/// and NMTVCUSTOMDRAW's colours and level. Returns the answer and the
/// colours the parent set.
fn custom_draw(h: u32, stage: u32, hdc: u32, r: &Rect, item: u32, state: u32, param: usize, colors: (u32, u32), level: i32) -> (u32, u32, u32) {
    let b = nm_custom_draw(stage, hdc, r, item as usize, state, param).d(colors.0).d(colors.1).d(level as u32);
    let (res, out) = notify_with(h, NM_CUSTOMDRAW, &b);
    let o = out.as_ptr() as usize;
    (res as u32, rd32(o, CUSTOM_DRAW), rd32(o, CUSTOM_DRAW + 4))
}

fn on_paint(h: u32) {
    let s = style(h);
    let c = client(h);
    let Some(t) = st(h) else { return };
    let focused = unsafe { GetFocus() } == h;
    let enabled = unsafe { IsWindowEnabled(h) } != 0;
    // Callback text measured on the way: (item, width).
    let mut measured = Vec::new();
    paint(h, t.font, |hdc| {
        let bk = if t.bk == u32::MAX { sys(COLOR_WINDOW) } else { t.bk };
        fill_rgb(hdc, &c, bk);
        let pre = custom_draw(h, 1, hdc, &c, 0, 0, 0, (0, 0), 0).0;
        if pre & 4 != 0 {
            return; // CDRF_SKIPDEFAULT
        }
        let rows = t.rows();
        let rh = row_height(h, t);
        let per = (c.h() / rh + 1) as usize;
        let line_pen = unsafe { CreatePen(2, 1, if t.line == u32::MAX { sys(COLOR_BTNSHADOW) } else { t.line }) }; // PS_DOT
        for (r, &i) in rows.iter().enumerate().skip(t.top).take(per) {
            let (row, bx, img_x, text_x, tw) = geometry(h, t, i, r, hdc);
            let it = t.item(i).clone();
            if it.text.is_none() && it.width != tw {
                measured.push((i, tw));
            }
            let cy = row.t + rh / 2;
            // Lines.
            if s & TVS_HASLINES != 0 {
                let old = unsafe { SelectObject(hdc, line_pen) };
                let lvl = t.level(i);
                let has_line_at_root = s & TVS_LINESATROOT != 0;
                if lvl > 0 || has_line_at_root {
                    unsafe {
                        MoveToEx(hdc, bx, cy, core::ptr::null_mut());
                        LineTo(hdc, img_x - 1, cy);
                    }
                    // Up to the previous sibling or parent, down to the next.
                    let sib = t.siblings(i);
                    let pos = sib.iter().position(|&x| x == i).unwrap_or(0);
                    let top = if pos == 0 && lvl == 0 { cy } else { row.t };
                    let bottom = if pos + 1 < sib.len() { row.b } else { cy };
                    unsafe {
                        MoveToEx(hdc, bx, top, core::ptr::null_mut());
                        LineTo(hdc, bx, bottom);
                    }
                }
                // The ancestors' lines passing through this row.
                let mut c2 = it.parent;
                let mut depth = t.level(i) - 1;
                while let Some(p) = c2 {
                    let psib = t.siblings(p);
                    let ppos = psib.iter().position(|&x| x == p).unwrap_or(0);
                    if ppos + 1 < psib.len() && (depth > 0 || has_line_at_root) {
                        let root_indent = if has_line_at_root { 1 } else { 0 };
                        let x = (depth + root_indent) * t.indent - t.indent / 2 - t.left;
                        unsafe {
                            MoveToEx(hdc, x, row.t, core::ptr::null_mut());
                            LineTo(hdc, x, row.b);
                        }
                    }
                    depth -= 1;
                    c2 = t.item(p).parent;
                }
                unsafe { SelectObject(hdc, old) };
            }
            // The button.
            if s & TVS_HASBUTTONS != 0 && t.has_children(i) && (t.level(i) > 0 || s & TVS_LINESATROOT != 0) {
                let br = Rect::new(bx - 4, cy - 4, bx + 5, cy + 5);
                fill(hdc, &br, COLOR_WINDOW);
                let pen = unsafe { CreatePen(0, 1, sys(COLOR_BTNSHADOW)) };
                let old = unsafe { SelectObject(hdc, pen) };
                unsafe {
                    MoveToEx(hdc, br.l, br.t, core::ptr::null_mut());
                    LineTo(hdc, br.r - 1, br.t);
                    LineTo(hdc, br.r - 1, br.b - 1);
                    LineTo(hdc, br.l, br.b - 1);
                    LineTo(hdc, br.l, br.t);
                    SelectObject(hdc, GetStockObject(7)); // BLACK_PEN
                    MoveToEx(hdc, bx - 2, cy, core::ptr::null_mut());
                    LineTo(hdc, bx + 3, cy);
                    if !t.expanded(i) {
                        MoveToEx(hdc, bx, cy - 2, core::ptr::null_mut());
                        LineTo(hdc, bx, cy + 3);
                    }
                    SelectObject(hdc, old);
                    DeleteObject(pen);
                }
            }
            let selected = it.state & TVIS_SELECTED != 0 || it.state & TVIS_DROPHILITED != 0;
            let show_sel = selected && (focused || s & TVS_SHOWSELALWAYS != 0 || it.state & TVIS_DROPHILITED != 0);
            let (mut fg, mut bgc) = if show_sel && (focused || it.state & TVIS_DROPHILITED != 0) {
                (sys(COLOR_HIGHLIGHTTEXT), sys(COLOR_HIGHLIGHT))
            } else if show_sel {
                (sys(COLOR_BTNTEXT), sys(COLOR_BTNFACE))
            } else {
                (if !enabled { sys(COLOR_GRAYTEXT) } else if t.fg == u32::MAX { sys(COLOR_WINDOWTEXT) } else { t.fg }, bk)
            };
            let mut skip = false;
            let mut post = false;
            if pre & 0x20 != 0 {
                // CDRF_NOTIFYITEMDRAW: CDDS_ITEMPREPAINT.
                let st_flags = (selected as u32) | if focused && t.sel == Some(i) { 0x10 } else { 0 };
                let (res, f2, b2) = custom_draw(h, 0x10001, hdc, &row, handle(i), st_flags, it.param, (fg, bgc), t.level(i));
                fg = f2;
                bgc = b2;
                skip = res & 4 != 0;
                post = res & 0x10 != 0;
            }
            if !skip {
                // The image.
                if t.himl != 0 {
                    let img = if selected { it.sel_image } else { it.image };
                    let img = if img == I_CALLBACK { let (_, (a, b)) = dispinfo(h, t, i, TVIF_IMAGE | TVIF_SELECTEDIMAGE); if selected { b } else { a } } else { img };
                    let (_, ih) = image_size(t.himl);
                    crate::imagelist::ImageList_Draw(t.himl, img, hdc, img_x, row.t + (rh - ih) / 2, 1 | (it.state & 0xf00));
                }
                let text = text_of(h, t, i);
                let tr = if s & TVS_FULLROWSELECT != 0 { Rect::new(text_x, row.t, row.r, row.b) } else { Rect::new(text_x, row.t, text_x + tw, row.b) };
                if show_sel || bgc != bk {
                    fill_rgb(hdc, &tr, bgc);
                }
                let bold = it.state & TVIS_BOLD != 0;
                let _ = bold;
                draw_text(hdc, &text, &Rect::new(tr.l + 2, tr.t, tr.r, tr.b), DT_LEFT | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX, fg);
                if focused && t.sel == Some(i) {
                    unsafe { DrawFocusRect(hdc, &tr) };
                }
            }
            if post {
                custom_draw(h, 0x10002, hdc, &row, handle(i), 0, it.param, (fg, bgc), t.level(i));
            }
        }
        unsafe { DeleteObject(line_pen) };
        if pre & 0x10 != 0 {
            custom_draw(h, 2, hdc, &c, 0, 0, 0, (0, 0), 0);
        }
    });
    // New widths may want the horizontal bar (or no longer).
    if !measured.is_empty() {
        let Some(t) = st(h) else { return };
        for (i, w) in measured {
            if let Some(Some(it)) = t.items.get_mut(i) {
                it.width = w;
            }
        }
        update_scroll(h);
    }
}

fn get_item(h: u32, p: usize, wide: bool) -> u32 {
    let Some(t) = st(h) else { return 0 };
    let Some(i) = t.slot(rd32(p, at(4, 8))) else { return 0 };
    let mask = rd32(p, 0);
    let it = t.item(i).clone();
    if mask & TVIF_STATE != 0 {
        wr32(p, at(8, 16), it.state & rd32(p, at(12, 20)));
    }
    if mask & TVIF_TEXT != 0 {
        let text = text_of(h, t, i);
        put_text(&text, rdw(p, at(16, 24)), rd32(p, at(20, 32)) as i32, wide);
    }
    if mask & TVIF_IMAGE != 0 {
        wr32(p, at(24, 36), it.image as u32);
    }
    if mask & TVIF_SELECTEDIMAGE != 0 {
        wr32(p, at(28, 40), it.sel_image as u32);
    }
    if mask & TVIF_CHILDREN != 0 {
        wr32(p, at(32, 44), if it.children == -2 { u32::MAX } else if !it.kids.is_empty() { 1 } else { it.children as u32 });
    }
    if mask & TVIF_PARAM != 0 {
        wrw(p, at(36, 48), it.param);
    }
    1
}

fn next_item(t: &Tree, h: u32, code: usize, from: Option<usize>) -> Option<usize> {
    let rows = || t.rows();
    match code {
        0 => t.roots.first().copied(),
        1 | 2 => {
            let i = from?;
            let sib = t.siblings(i);
            let pos = sib.iter().position(|&x| x == i)?;
            if code == 1 { sib.get(pos + 1).copied() } else { pos.checked_sub(1).map(|k| sib[k]) }
        }
        3 => t.item(from?).parent,
        4 => match from {
            Some(i) => t.item(i).kids.first().copied(),
            None => t.roots.first().copied(),
        },
        5 => rows().get(t.top).copied(),
        6 | 7 => {
            let r = rows();
            let pos = r.iter().position(|&x| Some(x) == from)?;
            if code == 6 { r.get(pos + 1).copied() } else { pos.checked_sub(1).map(|k| r[k]) }
        }
        8 => t.drop,
        9 => t.sel,
        0xa => {
            let _ = h;
            rows().last().copied()
        }
        _ => None,
    }
}

fn sort_children(h: u32, parent: Option<usize>, cmp: Option<(usize, usize)>, recurse: bool) {
    let Some(t) = st(h) else { return };
    let mut list = match parent {
        Some(p) => t.item(p).kids.clone(),
        None => t.roots.clone(),
    };
    match cmp {
        None => list.sort_by(|&a, &b| cmp_text(&text_of(h, t, a), &text_of(h, t, b))),
        Some((f, lp)) => {
            let fun: extern "stdcall" fn(usize, usize, usize) -> i32 = unsafe { core::mem::transmute(f) };
            list.sort_by(|&a, &b| fun(t.item(a).param, t.item(b).param, lp).cmp(&0));
        }
    }
    match parent {
        Some(p) => t.item_mut(p).kids = list.clone(),
        None => t.roots = list.clone(),
    }
    if recurse {
        for k in list {
            sort_children(h, Some(k), cmp, true);
        }
    }
    invalidate(h);
}

fn scroll_x(h: u32, left: i64) {
    let Some(t) = st(h) else { return };
    t.left = left.clamp(0, i32::MAX as i64) as i32;
    update_scroll(h); // clamps to the widest row
    invalidate(h);
}

fn scroll_to(h: u32, top: i64) {
    let Some(t) = st(h) else { return };
    let n = t.rows().len() as i64;
    let per = (client(h).h() / row_height(h, t)).max(1) as i64;
    t.top = top.clamp(0, (n - per).max(0)) as usize;
    update_scroll(h);
    invalidate(h);
}

fn on_key(h: u32, vk: usize) {
    // TVN_KEYDOWN: NMTVKEYDOWN (wVKey, flags).
    let mut b = [0u8; 8];
    b[0..2].copy_from_slice(&(vk as u16).to_le_bytes());
    notify_with(h, TVN_KEYDOWN, &b);
    let Some(t) = st(h) else { return };
    let rows = t.rows();
    let pos = t.sel.and_then(|s| rows.iter().position(|&x| x == s));
    let per = (client(h).h() / row_height(h, t)).max(1) as usize;
    let target = match vk {
        0x26 => pos.map(|p| p.saturating_sub(1)).or(Some(0)),
        0x28 => pos.map(|p| (p + 1).min(rows.len().saturating_sub(1))).or(Some(0)),
        0x21 => pos.map(|p| p.saturating_sub(per)),
        0x22 => pos.map(|p| (p + per).min(rows.len().saturating_sub(1))),
        0x24 => Some(0),
        0x23 => rows.len().checked_sub(1),
        0x25 => {
            // Left: collapse, else to the parent.
            if let Some(s) = t.sel {
                if t.expanded(s) {
                    expand(h, s, TVE_COLLAPSE as usize);
                    return;
                }
                if let Some(p) = t.item(s).parent {
                    select(h, Some(p), TVC_BYKEYBOARD);
                }
            }
            return;
        }
        0x27 => {
            if let Some(s) = t.sel {
                if !t.expanded(s) && t.has_children(s) {
                    expand(h, s, TVE_EXPAND as usize);
                } else if let Some(&k) = t.item(s).kids.first() {
                    select(h, Some(k), TVC_BYKEYBOARD);
                }
            }
            return;
        }
        0x6b | 0x6d => {
            if let Some(s) = t.sel {
                expand(h, s, if vk == 0x6b { TVE_EXPAND as usize } else { TVE_COLLAPSE as usize });
            }
            return;
        }
        0x0d => {
            notify(h, NM_RETURN);
            return;
        }
        _ => return,
    };
    if let Some(r) = target {
        if let Some(&i) = rows.get(r) {
            select(h, Some(i), TVC_BYKEYBOARD);
        }
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2CctlTreeProc(h: u32, m: u32, w: usize, l: usize) -> usize {
    match m {
        WM_NCCREATE => {
            set_state(h, Tree {
                wheel: 0,
                hwheel: 0,
                left: 0,
                items: Vec::new(),
                roots: Vec::new(),
                sel: None,
                drop: None,
                top: 0,
                indent: 19,
                item_h: 0,
                himl: 0,
                state_iml: 0,
                font: 0,
                bk: u32::MAX,
                fg: u32::MAX,
                line: u32::MAX,
                unicode_notify: false,
                unicode: false,
                capture_button: None,
            });
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        WM_NCDESTROY => {
            drop_state::<Tree>(h);
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        WM_CREATE => {
            // WM_NOTIFYFORMAT (NF_QUERY): NFR_UNICODE (2) or NFR_ANSI.
            let parent = unsafe { GetParent(h) };
            let f = unsafe { SendMessageW(parent, WM_NOTIFYFORMAT, crate::handle(h), 3) };
            if let Some(t) = st(h) {
                t.unicode_notify = f == 2;
            }
            return 0;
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
        WM_SIZE => {
            update_scroll(h);
            invalidate(h);
            0
        }
        WM_SETFONT => {
            t.font = w as u32;
            for it in t.items.iter_mut().flatten() {
                it.width = -1;
            }
            update_scroll(h);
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
        WM_GETDLGCODE => 1 | 4, // DLGC_WANTARROWS | DLGC_WANTCHARS
        WM_NOTIFYFORMAT => {
            if l == 3 {
                let parent = unsafe { GetParent(h) };
                t.unicode_notify = unsafe { SendMessageW(parent, WM_NOTIFYFORMAT, crate::handle(h), 3) } == 2;
            }
            if t.unicode_notify { 2 } else { 1 }
        }
        WM_LBUTTONDOWN | WM_LBUTTONDBLCLK | WM_RBUTTONDOWN => {
            let (x, y) = (lo(l), hi(l));
            unsafe { SetFocus(h) };
            let (i, flags) = hit(h, x, y);
            if let Some(i) = i {
                if m == WM_RBUTTONDOWN {
                    return 0;
                }
                if flags == TVHT_ONITEMBUTTON {
                    expand(h, i, crate::handle(TVE_TOGGLE));
                } else if flags & (TVHT_ONITEMICON | TVHT_ONITEMLABEL) != 0 || style(h) & TVS_FULLROWSELECT != 0 || flags & TVHT_ONITEMRIGHT != 0 {
                    select(h, Some(i), TVC_BYMOUSE);
                    if m == WM_LBUTTONDBLCLK && notify(h, NM_DBLCLK) == 0 {
                        expand(h, i, crate::handle(TVE_TOGGLE));
                        return 0;
                    }
                }
            }
            notify(h, if m == WM_LBUTTONDBLCLK { NM_DBLCLK } else { NM_CLICK });
            0
        }
        WM_RBUTTONUP => {
            if notify(h, NM_RCLICK) == 0 {
                // WM_CONTEXTMENU, as Windows' tree view sends.
                let mut p = [0i32; 2];
                unsafe { GetCursorPos(&mut p) };
                let parent = unsafe { GetParent(h) };
                unsafe { SendMessageW(parent, 0x7b, crate::handle(h), crate::handle((p[0] as u32 & 0xffff) | (p[1] as u32) << 16)) };
            }
            0
        }
        WM_KEYDOWN => {
            on_key(h, w);
            0
        }
        WM_VSCROLL => {
            let per = (client(h).h() / row_height(h, t)).max(1) as i64;
            let top = t.top as i64;
            let to = match w & 0xffff {
                0 => top - 1,
                1 => top + 1,
                2 => top - per,
                3 => top + per,
                4 | 5 => (w >> 16) as i64,
                6 => 0,
                7 => i64::MAX / 2,
                _ => top,
            };
            scroll_to(h, to);
            0
        }
        // Three rows a notch (and what is short of a row kept for the
        // next message).
        WM_MOUSEWHEEL => {
            let n = wheel_lines(&mut t.wheel, hi(w), 3);
            scroll_to(h, t.top as i64 - n as i64);
            0
        }
        WM_HSCROLL => {
            let (left, page, line) = (t.left as i64, client(h).w().max(1) as i64, t.indent.max(1) as i64);
            let to = match w & 0xffff {
                0 => left - line,
                1 => left + line,
                2 => left - page,
                3 => left + page,
                4 | 5 => (w >> 16) as i64,
                6 => 0,
                7 => i64::MAX / 2,
                _ => left,
            };
            scroll_x(h, to);
            0
        }
        // Sideways: three of WM_HSCROLL's lines a notch (positive: right).
        WM_MOUSEHWHEEL => {
            let n = wheel_lines(&mut t.hwheel, hi(w), 3);
            scroll_x(h, t.left as i64 + n as i64 * t.indent.max(1) as i64);
            0
        }
        TVM_INSERTITEMA | TVM_INSERTITEMW => {
            if l == 0 {
                return 0;
            }
            crate::handle(insert(h, l, m == TVM_INSERTITEMW))
        }
        TVM_DELETEITEM => {
            if l == 0 || l == crate::handle(TVI_ROOT) {
                let roots = t.roots.clone();
                for r in roots {
                    delete(h, r);
                }
                if let Some(t) = st(h) {
                    t.top = 0;
                }
            } else {
                let Some(i) = t.slot(l as u32) else { return 0 };
                delete(h, i);
            }
            update_scroll(h);
            invalidate(h);
            1
        }
        TVM_EXPAND => {
            let Some(i) = t.slot(l as u32) else { return 0 };
            crate::handle(expand(h, i, w) as u32)
        }
        TVM_GETITEMRECT => {
            let Some(i) = t.slot(rd32(l, 0)) else { return 0 };
            let rows = t.rows();
            let Some(r) = rows.iter().position(|&x| x == i) else { return 0 };
            let fd = FontDc::new(h, t.font);
            let (row, _, _, text_x, tw) = geometry(h, t, i, r, fd.hdc);
            let out = if w != 0 { Rect::new(text_x, row.t, text_x + tw, row.b) } else { row };
            out.write(l);
            1
        }
        TVM_GETCOUNT => crate::handle(t.count() as u32),
        TVM_GETINDENT => crate::handle(t.indent as u32),
        TVM_SETINDENT => {
            t.indent = (w as i32).max(4);
            update_scroll(h);
            invalidate(h);
            0
        }
        TVM_GETIMAGELIST => {
            if w == 2 {
                crate::handle(t.state_iml)
            } else {
                crate::handle(t.himl)
            }
        }
        TVM_SETIMAGELIST => {
            let old = if w == 2 { core::mem::replace(&mut t.state_iml, l as u32) } else { core::mem::replace(&mut t.himl, l as u32) };
            update_scroll(h);
            invalidate(h);
            crate::handle(old)
        }
        TVM_GETNEXTITEM => {
            let from = if l == 0 || l == crate::handle(TVI_ROOT) { None } else { t.slot(l as u32) };
            next_item(t, h, w & 0xff, from).map_or(0, |i| crate::handle(handle(i)))
        }
        TVM_SELECTITEM => {
            let target = if l == 0 { None } else { t.slot(l as u32) };
            if l != 0 && target.is_none() {
                return 0;
            }
            match w & 0xff {
                9 => {
                    // TVGN_CARET
                    if let Some(i) = target {
                        ensure_visible(h, i, true);
                    }
                    crate::handle(select(h, target, TVC_UNKNOWN) as u32)
                }
                8 => {
                    // TVGN_DROPHILITE
                    if let Some(o) = t.drop {
                        if t.items.get(o).is_some_and(|x| x.is_some()) {
                            t.item_mut(o).state &= !TVIS_DROPHILITED;
                        }
                    }
                    t.drop = target;
                    if let Some(i) = target {
                        t.item_mut(i).state |= TVIS_DROPHILITED;
                    }
                    invalidate(h);
                    1
                }
                5 => {
                    // TVGN_FIRSTVISIBLE
                    if let Some(i) = target {
                        if let Some(r) = t.rows().iter().position(|&x| x == i) {
                            scroll_to(h, r as i64);
                        }
                    }
                    1
                }
                _ => 0,
            }
        }
        TVM_GETITEMA | TVM_GETITEMW => {
            if l == 0 {
                return 0;
            }
            crate::handle(get_item(h, l, m == TVM_GETITEMW))
        }
        TVM_SETITEMA | TVM_SETITEMW => {
            if l == 0 {
                return 0;
            }
            let Some(i) = t.slot(rd32(l, at(4, 8))) else { return 0 };
            let mut it = t.item(i).clone();
            // TVIS_SELECTED is set or cleared as asked, without moving the
            // caret (t.sel) or notifying: VCL's multi-select tree views
            // (Delphi's Object TreeView) mark their extra nodes this way.
            read_item(l, m == TVM_SETITEMW, &mut it);
            *t.item_mut(i) = it;
            update_scroll(h);
            invalidate(h);
            1
        }
        TVM_EDITLABELA | TVM_EDITLABELW | TVM_GETEDITCONTROL | TVM_CREATEDRAGIMAGE | TVM_GETTOOLTIPS | TVM_SETTOOLTIPS => 0,
        TVM_ENDEDITLABELNOW => 0,
        TVM_GETISEARCHSTRINGA | TVM_GETISEARCHSTRINGW => 0,
        TVM_GETVISIBLECOUNT => crate::handle((client(h).h() / row_height(h, t)).max(0) as u32),
        TVM_HITTEST => {
            if l == 0 {
                return 0;
            }
            let (x, y) = (rd32(l, 0) as i32, rd32(l, 4) as i32);
            let (i, flags) = hit(h, x, y);
            wr32(l, 8, flags);
            let hi = i.map_or(0, handle);
            wrw(l, at(12, 16), crate::handle(hi));
            crate::handle(hi)
        }
        TVM_SORTCHILDREN => {
            let p = if l == 0 || l == crate::handle(TVI_ROOT) { None } else { t.slot(l as u32) };
            sort_children(h, p, None, w != 0);
            1
        }
        TVM_SORTCHILDRENCB => {
            if l == 0 {
                return 0;
            }
            let ph = rd32(l, 0);
            let p = if ph == 0 || ph == TVI_ROOT { None } else { t.slot(ph) };
            sort_children(h, p, Some((crate::handle((rdw(l, at(4, 8))) as u32), crate::handle((rdw(l, at(8, 16))) as u32))), w != 0);
            1
        }
        TVM_ENSUREVISIBLE => {
            let Some(i) = t.slot(l as u32) else { return 0 };
            ensure_visible(h, i, true);
            invalidate(h);
            1
        }
        TVM_SETINSERTMARK => 1,
        TVM_SETITEMHEIGHT => {
            let old = row_height(h, t);
            t.item_h = if w as i32 == -1 { 0 } else { w as i32 };
            update_scroll(h);
            invalidate(h);
            crate::handle(old as u32)
        }
        TVM_GETITEMHEIGHT => crate::handle(row_height(h, t) as u32),
        TVM_SETBKCOLOR => {
            invalidate(h);
            crate::handle(core::mem::replace(&mut t.bk, l as u32))
        }
        TVM_SETTEXTCOLOR => {
            invalidate(h);
            crate::handle(core::mem::replace(&mut t.fg, l as u32))
        }
        TVM_GETBKCOLOR => crate::handle(t.bk),
        TVM_GETTEXTCOLOR => crate::handle(t.fg),
        TVM_SETSCROLLTIME | TVM_GETSCROLLTIME => 0,
        TVM_SETINSERTMARKCOLOR | TVM_GETINSERTMARKCOLOR => 0,
        TVM_GETITEMSTATE => t.slot(w as u32).map_or(0, |i| crate::handle(t.item(i).state & l as u32)),
        TVM_SETLINECOLOR => {
            invalidate(h);
            crate::handle(core::mem::replace(&mut t.line, l as u32))
        }
        TVM_GETLINECOLOR => crate::handle(t.line),
        CCM_SETUNICODEFORMAT => crate::handle(core::mem::replace(&mut t.unicode, w != 0) as u32),
        CCM_GETUNICODEFORMAT => crate::handle(t.unicode as u32),
        // WM_SETREDRAW, the control's own: it does not show a hidden one.
        0x000b => 0,
        _ => unsafe { DefWindowProcW(h, m, w, l) },
    }
}
