//! The header control (SysHeader32, WC_HEADER): a row of column titles
//! with text, an image or a bitmap, alignment and sort arrows; buttons
//! (HDS_BUTTONS) that click (HDN_ITEMCLICK); dividers dragged to change
//! a width (HDN_BEGINTRACK, HDN_TRACK, HDN_ENDTRACK, HDN_ITEMCHANGING/
//! CHANGED) or double-clicked (HDN_DIVIDERDBLCLICK); an order
//! (HDM_SETORDERARRAY); owner draw (WM_DRAWITEM, ODT_HEADER) and custom
//! draw. No drag and drop of items and no filter bar.

use alloc::vec::Vec;

use crate::ctl::*;
use crate::win::*;

pub const HDM_GETITEMCOUNT: u32 = 0x1200;
pub const HDM_INSERTITEMA: u32 = 0x1201;
pub const HDM_DELETEITEM: u32 = 0x1202;
pub const HDM_GETITEMA: u32 = 0x1203;
pub const HDM_SETITEMA: u32 = 0x1204;
pub const HDM_LAYOUT: u32 = 0x1205;
pub const HDM_HITTEST: u32 = 0x1206;
pub const HDM_GETITEMRECT: u32 = 0x1207;
pub const HDM_SETIMAGELIST: u32 = 0x1208;
pub const HDM_GETIMAGELIST: u32 = 0x1209;
pub const HDM_INSERTITEMW: u32 = 0x120a;
pub const HDM_GETITEMW: u32 = 0x120b;
pub const HDM_SETITEMW: u32 = 0x120c;
pub const HDM_ORDERTOINDEX: u32 = 0x120f;
pub const HDM_CREATEDRAGIMAGE: u32 = 0x1210;
pub const HDM_GETORDERARRAY: u32 = 0x1211;
pub const HDM_SETORDERARRAY: u32 = 0x1212;
pub const HDM_SETHOTDIVIDER: u32 = 0x1213;
pub const HDM_SETBITMAPMARGIN: u32 = 0x1214;
pub const HDM_GETBITMAPMARGIN: u32 = 0x1215;
const CCM_SETUNICODEFORMAT: u32 = 0x2005;
const CCM_GETUNICODEFORMAT: u32 = 0x2006;

pub const HDI_WIDTH: u32 = 0x1;
pub const HDI_TEXT: u32 = 0x2;
pub const HDI_FORMAT: u32 = 0x4;
pub const HDI_LPARAM: u32 = 0x8;
pub const HDI_BITMAP: u32 = 0x10;
pub const HDI_IMAGE: u32 = 0x20;
pub const HDI_ORDER: u32 = 0x80;

pub const HDF_RIGHT: u32 = 1;
pub const HDF_CENTER: u32 = 2;
const HDF_SORTDOWN: u32 = 0x200;
const HDF_SORTUP: u32 = 0x400;
const HDF_IMAGE: u32 = 0x800;
const HDF_BITMAP_ON_RIGHT: u32 = 0x1000;
const HDF_BITMAP: u32 = 0x2000;
const HDF_OWNERDRAW: u32 = 0x8000;

const HDS_BUTTONS: u32 = 0x2;
const HDS_HIDDEN: u32 = 0x8;
const HDS_FULLDRAG: u32 = 0x80;
const HDS_FLAT: u32 = 0x200;

// Notifications: A, W.
const HDN_ITEMCHANGING: [i32; 2] = [-300, -320];
const HDN_ITEMCHANGED: [i32; 2] = [-301, -321];
const HDN_ITEMCLICK: [i32; 2] = [-302, -322];
const HDN_DIVIDERDBLCLICK: [i32; 2] = [-305, -325];
const HDN_BEGINTRACK: [i32; 2] = [-306, -326];
const HDN_ENDTRACK: [i32; 2] = [-307, -327];
const HDN_TRACK: [i32; 2] = [-308, -328];
const NM_CUSTOMDRAW: i32 = -12;

const WM_DRAWITEM: u32 = 0x2b;
const WM_SETCURSOR: u32 = 0x20;
const ODT_HEADER: u32 = 100;
const DIVIDER: i32 = 4;

#[derive(Clone, Default)]
pub struct Item {
    pub width: i32,
    pub text: Vec<u16>,
    pub fmt: u32,
    pub param: usize,
    pub bitmap: u32,
    pub image: i32,
    pub order: i32,
}

struct Header {
    items: Vec<Item>,
    /// Item indexes in display order.
    order: Vec<usize>,
    himl: u32,
    font: u32,
    unicode_notify: bool,
    unicode: bool,
    /// Tracking a divider: (item, the x the drag started at, its width
    /// then).
    track: Option<(usize, i32, i32)>,
    pressed: Option<usize>,
    margin: i32,
}

fn st(h: u32) -> Option<&'static mut Header> {
    state::<Header>(h)
}

/// The rectangles of the items, by index.
fn rects(h: u32, t: &Header) -> Vec<Rect> {
    let c = client(h);
    let mut out = alloc::vec![Rect::default(); t.items.len()];
    let mut x = 0;
    for &i in &t.order {
        let w = t.items[i].width.max(0);
        out[i] = Rect::new(x, 0, x + w, c.b);
        x += w;
    }
    out
}

/// The item whose divider (its right edge) is at x, if any.
fn divider_at(h: u32, t: &Header, x: i32) -> Option<usize> {
    let r = rects(h, t);
    // The last one whose right edge is close (zero-width items stack).
    t.order.iter().rev().copied().find(|&i| (x - r[i].r).abs() <= DIVIDER)
}

fn item_at(h: u32, t: &Header, x: i32, y: i32) -> Option<usize> {
    let r = rects(h, t);
    (0..t.items.len()).find(|&i| r[i].contains(x, y))
}

/// The header's height for its font.
pub fn height_for(h: u32, font: u32) -> i32 {
    font_height(h, font) + 6
}

/// HDITEM (A or W): mask, cxy, pszText, hbm, cchTextMax, fmt, lParam,
/// iImage, iOrder.
fn read_item(p: usize, wide: bool, it: &mut Item) -> u32 {
    let mask = rd32(p, 0);
    if mask & HDI_WIDTH != 0 {
        it.width = rd32(p, 4) as i32;
    }
    if mask & HDI_TEXT != 0 {
        it.text = text_arg(rdw(p, 8), wide).unwrap_or_default();
    }
    if mask & HDI_BITMAP != 0 {
        it.bitmap = (rdw(p, at(12, 16))) as u32;
    }
    if mask & HDI_FORMAT != 0 {
        it.fmt = rd32(p, at(20, 28));
    }
    if mask & HDI_LPARAM != 0 {
        it.param = rdw(p, at(24, 32));
    }
    if mask & HDI_IMAGE != 0 {
        it.image = rd32(p, at(28, 40)) as i32;
    }
    if mask & HDI_ORDER != 0 {
        it.order = rd32(p, at(32, 44)) as i32;
    }
    mask
}

fn write_item(p: usize, wide: bool, it: &Item, order: i32) {
    let mask = rd32(p, 0);
    if mask & HDI_WIDTH != 0 {
        wr32(p, 4, it.width as u32);
    }
    if mask & HDI_TEXT != 0 {
        put_text(&it.text, rdw(p, 8), rd32(p, at(16, 24)) as i32, wide);
    }
    if mask & HDI_BITMAP != 0 {
        wrw(p, at(12, 16), it.bitmap as usize);
    }
    if mask & HDI_FORMAT != 0 {
        wr32(p, at(20, 28), it.fmt);
    }
    if mask & HDI_LPARAM != 0 {
        wrw(p, at(24, 32), it.param);
    }
    if mask & HDI_IMAGE != 0 {
        wr32(p, at(28, 40), it.image as u32);
    }
    if mask & HDI_ORDER != 0 {
        wr32(p, at(32, 44), order as u32);
    }
}

/// NMHEADER: iItem, iButton, pitem (an HDITEM with the width, or none).
fn notify_item(h: u32, code: [i32; 2], i: usize, width: Option<i32>) -> u32 {
    let Some(t) = st(h) else { return 0 };
    let item = Fields::new().d(HDI_WIDTH).d(width.unwrap_or(0) as u32).w(0).w(0).d(0).d(0).w(0).d(0).d(0).d(0).w(0);
    let b = Fields::new().d(i as u32).d(0).w(if width.is_some() { item.ptr() } else { 0 });
    (notify_with(h, code[t.unicode_notify as usize], &b).0) as u32
}

fn draw_item(hdc: u32, h: u32, t: &Header, i: usize, r: &Rect, s: u32) {
    let it = &t.items[i];
    let pressed = t.pressed == Some(i);
    let mut br = *r;
    if s & HDS_FLAT != 0 {
        unsafe { DrawEdge(hdc, &mut br, BDR_RAISEDINNER, BF_RIGHT | BF_BOTTOM) };
    } else if pressed {
        unsafe { DrawEdge(hdc, &mut br, BDR_SUNKENOUTER, BF_RECT) };
    } else {
        unsafe { DrawEdge(hdc, &mut br, EDGE_RAISED, BF_RECT | BF_SOFT) };
    }
    if it.fmt & HDF_OWNERDRAW != 0 {
        let parent = unsafe { GetParent(h) };
        let id = unsafe { GetWindowLongW(h, GWL_ID) };
        let dis = crate::ctl::draw_item(ODT_HEADER, id, i as u32, pressed as u32, h, hdc, r, it.param);
        unsafe { SendMessageW(parent, WM_DRAWITEM, id as usize, dis.ptr()) };
        return;
    }
    let off = pressed as i32;
    let mut inner = Rect::new(r.l + 6 + off, r.t + 1 + off, r.r - 6 + off, r.b - 1 + off);
    // An image (HDF_IMAGE), or a bitmap, on the left or the right.
    let on_right = it.fmt & HDF_BITMAP_ON_RIGHT != 0;
    if it.fmt & HDF_IMAGE != 0 && t.himl != 0 && it.image >= 0 {
        let (mut cx, mut cy) = (0, 0);
        unsafe { crate::imagelist::ImageList_GetIconSize(t.himl, &mut cx, &mut cy) };
        let x = if on_right { inner.r - cx } else { inner.l };
        crate::imagelist::ImageList_Draw(t.himl, it.image, hdc, x, inner.t + (inner.h() - cy) / 2, 1);
        if on_right {
            inner.r -= cx + t.margin;
        } else {
            inner.l += cx + t.margin;
        }
    } else if it.fmt & HDF_BITMAP != 0 && it.bitmap != 0 {
        let mut bm = [0u8; at(24, 32)];
        unsafe { GetObjectW(it.bitmap, bm.len() as i32, bm.as_mut_ptr()) };
        let bw = i32::from_le_bytes(bm[4..8].try_into().unwrap());
        let bh = i32::from_le_bytes(bm[8..12].try_into().unwrap());
        if let Some((w, hh, px)) = bitmap_pels(it.bitmap) {
            let x = if on_right { inner.r - bw } else { inner.l };
            draw_pels(hdc, x, inner.t + (inner.h() - bh) / 2, w, hh, w, hh, &px, 0x00cc_0020);
        }
        if on_right {
            inner.r -= bw + t.margin;
        } else {
            inner.l += bw + t.margin;
        }
    }
    // A sort arrow at the right.
    if it.fmt & (HDF_SORTUP | HDF_SORTDOWN) != 0 && inner.w() > 16 {
        let x = inner.r - 8;
        let y = inner.t + inner.h() / 2;
        let c = sys(COLOR_BTNSHADOW);
        for k in 0..4 {
            let (y0, half) = if it.fmt & HDF_SORTUP != 0 { (y - 2 + k, k) } else { (y + 1 - k, k) };
            fill_rgb(hdc, &Rect::new(x - half, y0, x + half + 1, y0 + 1), c);
        }
        inner.r -= 14;
    }
    let just = match it.fmt & 3 {
        HDF_RIGHT => DT_RIGHT,
        HDF_CENTER => DT_CENTER,
        _ => DT_LEFT,
    };
    draw_text(hdc, &it.text, &inner, just | DT_VCENTER | DT_SINGLELINE | DT_END_ELLIPSIS, sys(COLOR_BTNTEXT));
}

fn on_paint(h: u32) {
    let s = style(h);
    let c = client(h);
    let Some(t) = st(h) else { return };
    paint(h, t.font, |hdc| {
        // NM_CUSTOMDRAW's prepaint: CDRF_SKIPDEFAULT draws nothing here.
        let b = nm_custom_draw(1, hdc, &c, 0, 0, 0);
        let pre = notify_with(h, NM_CUSTOMDRAW, &b).0;
        fill(hdc, &c, COLOR_BTNFACE);
        if pre & 4 != 0 {
            return;
        }
        let r = rects(h, t);
        for &i in &t.order {
            if r[i].w() > 0 {
                draw_item(hdc, h, t, i, &r[i], s);
            }
        }
        // The space after the last item.
        let end = t.order.last().map_or(0, |&i| r[i].r);
        if end < c.r {
            let mut rest = Rect::new(end, c.t, c.r + 2, c.b);
            if s & HDS_FLAT == 0 {
                unsafe { DrawEdge(hdc, &mut rest, EDGE_RAISED, BF_RECT | BF_SOFT) };
            }
        }
    });
}

unsafe extern "stdcall" {
    #[link_name = "W32USER.LoadCursorW"]
    fn LoadCursorW(hinst: usize, name: usize) -> u32;
    #[link_name = "W32USER.SetCursor"]
    fn SetCursor(c: u32) -> u32;
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2CctlHeaderProc(h: u32, m: u32, w: usize, l: usize) -> usize {
    match m {
        WM_NCCREATE => {
            set_state(h, Header { items: Vec::new(), order: Vec::new(), himl: 0, font: 0, unicode_notify: false, unicode: false, track: None, pressed: None, margin: 3 });
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        WM_NCDESTROY => {
            drop_state::<Header>(h);
            return unsafe { DefWindowProcW(h, m, w, l) };
        }
        WM_CREATE => {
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
        WM_SETFONT => {
            t.font = w as u32;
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
        WM_SETCURSOR => {
            let mut p = [0i32; 2];
            unsafe {
                GetCursorPos(&mut p);
                ScreenToClient(h, &mut p);
            }
            if t.track.is_some() || divider_at(h, t, p[0]).is_some() {
                // IDC_SIZEWE
                unsafe { SetCursor(LoadCursorW(0, 32644)) };
                return 1;
            }
            unsafe { DefWindowProcW(h, m, w, l) }
        }
        WM_LBUTTONDOWN => {
            let (x, y) = (lo(l), hi(l));
            if let Some(i) = divider_at(h, t, x) {
                if notify_item(h, HDN_BEGINTRACK, i, Some(st(h).map_or(0, |t| t.items[i].width))) != 0 {
                    return 0;
                }
                if let Some(t) = st(h) {
                    t.track = Some((i, x, t.items[i].width));
                }
                unsafe { SetCapture(h) };
                return 0;
            }
            if style(h) & HDS_BUTTONS != 0 {
                if let Some(i) = item_at(h, t, x, y) {
                    t.pressed = Some(i);
                    unsafe { SetCapture(h) };
                    invalidate(h);
                }
            }
            0
        }
        WM_LBUTTONDBLCLK => {
            let x = lo(l);
            if let Some(i) = divider_at(h, t, x) {
                notify_item(h, HDN_DIVIDERDBLCLICK, i, None);
                return 0;
            }
            Rs2CctlHeaderProc(h, WM_LBUTTONDOWN, w, l)
        }
        WM_MOUSEMOVE => {
            if let Some((i, x0, w0)) = t.track {
                let nw = (w0 + lo(l) - x0).max(0);
                if notify_item(h, HDN_TRACK, i, Some(nw)) != 0 {
                    return 0;
                }
                if style(h) & HDS_FULLDRAG != 0 || true {
                    if notify_item(h, HDN_ITEMCHANGING, i, Some(nw)) == 0 {
                        if let Some(t) = st(h) {
                            t.items[i].width = nw;
                        }
                        invalidate(h);
                        notify_item(h, HDN_ITEMCHANGED, i, Some(nw));
                    }
                }
            }
            0
        }
        WM_LBUTTONUP => {
            if let Some((i, _, _)) = t.track.take() {
                unsafe { ReleaseCapture() };
                let wd = t.items[i].width;
                notify_item(h, HDN_ENDTRACK, i, Some(wd));
                return 0;
            }
            if let Some(i) = t.pressed.take() {
                unsafe { ReleaseCapture() };
                invalidate(h);
                if item_at(h, t, lo(l), hi(l)) == Some(i) {
                    notify_item(h, HDN_ITEMCLICK, i, None);
                }
            }
            0
        }
        WM_CAPTURECHANGED => {
            if l != crate::handle(h) {
                t.track = None;
                if t.pressed.take().is_some() {
                    invalidate(h);
                }
            }
            0
        }
        WM_RBUTTONUP => {
            notify(h, NM_RCLICK);
            0
        }
        HDM_GETITEMCOUNT => crate::handle(t.items.len() as u32),
        HDM_INSERTITEMA | HDM_INSERTITEMW => {
            if l == 0 {
                return crate::handle(u32::MAX);
            }
            let mut it = Item { image: -1, order: -1, ..Item::default() };
            let mask = read_item(l, m == HDM_INSERTITEMW, &mut it);
            let i = (w as usize).min(t.items.len());
            for o in t.order.iter_mut() {
                if *o >= i {
                    *o += 1;
                }
            }
            t.items.insert(i, it.clone());
            let pos = if mask & HDI_ORDER != 0 && it.order >= 0 { (it.order as usize).min(t.order.len()) } else { t.order.len().min(i) };
            t.order.insert(pos, i);
            invalidate(h);
            crate::handle(i as u32)
        }
        HDM_DELETEITEM => {
            let i = w as usize;
            if i >= t.items.len() {
                return 0;
            }
            t.items.remove(i);
            t.order.retain(|&o| o != i);
            for o in t.order.iter_mut() {
                if *o > i {
                    *o -= 1;
                }
            }
            invalidate(h);
            1
        }
        HDM_GETITEMA | HDM_GETITEMW => {
            let i = w as usize;
            let Some(it) = t.items.get(i) else { return 0 };
            let order = t.order.iter().position(|&o| o == i).map_or(-1, |p| p as i32);
            write_item(l, m == HDM_GETITEMW, it, order);
            1
        }
        HDM_SETITEMA | HDM_SETITEMW => {
            let i = w as usize;
            if i >= t.items.len() || l == 0 {
                return 0;
            }
            let mut it = t.items[i].clone();
            let mask = rd32(l, 0);
            if mask & HDI_WIDTH != 0 {
                let nw = rd32(l, 4) as i32;
                if notify_item(h, HDN_ITEMCHANGING, i, Some(nw)) != 0 {
                    return 0;
                }
            }
            let Some(t) = st(h) else { return 0 };
            read_item(l, m == HDM_SETITEMW, &mut it);
            if mask & HDI_ORDER != 0 && it.order >= 0 {
                t.order.retain(|&o| o != i);
                let pos = (it.order as usize).min(t.order.len());
                t.order.insert(pos, i);
            }
            t.items[i] = it;
            invalidate(h);
            if mask & HDI_WIDTH != 0 {
                let wd = t.items[i].width;
                notify_item(h, HDN_ITEMCHANGED, i, Some(wd));
            }
            1
        }
        HDM_LAYOUT => {
            // HDLAYOUT: prc, pwpos. The header goes at the top of the
            // rectangle, which loses its height.
            if l == 0 {
                return 0;
            }
            let (prc, pwp) = (rdw(l, 0), rdw(l, W));
            let Some(r) = Rect::read(prc) else { return 0 };
            let hh = if style(h) & HDS_HIDDEN != 0 { 0 } else { height_for(h, t.font) };
            if pwp != 0 {
                wrw(pwp, 0, crate::handle(h));
                wrw(pwp, W, 0);
                for (k, v) in [r.l, r.t, r.w(), hh, 0x14].iter().enumerate() {
                    wr32(pwp, 2 * W + 4 * k, *v as u32);
                }
            }
            Rect::new(r.l, r.t + hh, r.r, r.b).write(prc);
            1
        }
        HDM_HITTEST => {
            // HDHITTESTINFO: pt, flags, iItem.
            if l == 0 {
                return crate::handle(u32::MAX);
            }
            let (x, y) = (rd32(l, 0) as i32, rd32(l, 4) as i32);
            let (flags, i) = if let Some(i) = divider_at(h, t, x) {
                (4u32, Some(i)) // HHT_ONDIVIDER
            } else if let Some(i) = item_at(h, t, x, y) {
                (2, Some(i)) // HHT_ONHEADER
            } else {
                (1, None) // HHT_NOWHERE
            };
            wr32(l, 8, flags);
            let v = i.map_or(u32::MAX, |i| i as u32);
            wr32(l, 12, v);
            crate::handle(v)
        }
        HDM_GETITEMRECT => {
            let r = rects(h, t);
            match r.get(w as usize) {
                Some(rr) => {
                    rr.write(l);
                    1
                }
                None => 0,
            }
        }
        HDM_SETIMAGELIST => {
            invalidate(h);
            crate::handle(core::mem::replace(&mut t.himl, l as u32))
        }
        HDM_GETIMAGELIST => crate::handle(t.himl),
        HDM_ORDERTOINDEX => t.order.get(w as usize).map_or(w, |&i| crate::handle(i as u32)),
        HDM_GETORDERARRAY => {
            if l == 0 || w as usize != t.order.len() {
                return 0;
            }
            for (k, &i) in t.order.iter().enumerate() {
                wr32(l, crate::handle(4 * k as u32), i as u32);
            }
            1
        }
        HDM_SETORDERARRAY => {
            if l == 0 || w as usize != t.items.len() {
                return 0;
            }
            t.order = (0..w).map(|k| rd32(l, 4 * k) as usize).filter(|&i| i < t.items.len()).collect();
            invalidate(h);
            1
        }
        HDM_SETHOTDIVIDER | HDM_CREATEDRAGIMAGE => 0,
        HDM_SETBITMAPMARGIN => crate::handle(core::mem::replace(&mut t.margin, w as i32) as u32),
        HDM_GETBITMAPMARGIN => crate::handle(t.margin as u32),
        CCM_SETUNICODEFORMAT => crate::handle(core::mem::replace(&mut t.unicode, w != 0) as u32),
        CCM_GETUNICODEFORMAT => crate::handle(t.unicode as u32),
        _ => unsafe { DefWindowProcW(h, m, w, l) },
    }
}
