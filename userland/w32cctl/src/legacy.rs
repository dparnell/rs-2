//! COMCTL32's flat helpers from before its window classes had messages
//! for everything (Outlook 2000 imports them by ordinal): status text
//! drawn anywhere, status bars and up-down controls made in one call,
//! bitmaps with their button colours mapped to the system's, and
//! WM_NOTIFY sent with its header filled in.

use alloc::vec::Vec;

use crate::win::*;

const WM_NOTIFY: u32 = 0x004e;
const GWL_ID: i32 = -12;
const SBT_NOBORDERS: u32 = 0x100;
const SBT_POPOUT: u32 = 0x200;
const BDR_RAISEDINNER: u32 = 0x4;
const BDR_SUNKENOUTER: u32 = 0x2;
const BF_RECT: u32 = 0xf;
const DT_SINGLELINE_VCENTER: u32 = 0x20 | 0x4;
const DT_CENTER: u32 = 0x1;
const DT_RIGHT: u32 = 0x2;
const DT_NOPREFIX: u32 = 0x800;
const UDM_SETRANGE: u32 = 0x0465;
const UDM_SETPOS: u32 = 0x0467;
const UDM_SETBUDDY: u32 = 0x0469;
const IMAGE_BITMAP: u32 = 0;
const COLOR_BTNFACE: i32 = 15;
const COLOR_BTNSHADOW: i32 = 16;
const COLOR_BTNTEXT: i32 = 18;
const COLOR_BTNHIGHLIGHT: i32 = 20;

/// A C string widened (code page 1252's ASCII and Latin-1 parts).
unsafe fn widen(s: *const u8) -> Vec<u16> {
    let mut v = Vec::new();
    if s.is_null() {
        return v;
    }
    let mut i = 0;
    loop {
        let c = unsafe { *s.add(i) };
        if c == 0 {
            break;
        }
        v.push(c as u16);
        i += 1;
    }
    v
}

unsafe fn wlen(s: *const u16) -> usize {
    let mut n = 0;
    if !s.is_null() {
        while unsafe { *s.add(n) } != 0 {
            n += 1;
        }
    }
    n
}

/// DrawStatusText: a status bar part's border and text. Tabs split the
/// text into left, centred and right-aligned pieces.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DrawStatusTextW(hdc: u32, r: *const Rect, text: *const u16, flags: u32) {
    if r.is_null() {
        return;
    }
    let mut rc = unsafe { *r };
    if flags & SBT_NOBORDERS == 0 {
        let edge = if flags & SBT_POPOUT != 0 { BDR_RAISEDINNER } else { BDR_SUNKENOUTER };
        unsafe { DrawEdge(hdc, &mut rc, edge, BF_RECT) };
    }
    if text.is_null() {
        return;
    }
    let t = unsafe { core::slice::from_raw_parts(text, wlen(text)) };
    let old = unsafe { SetBkMode(hdc, 1) };
    rc.l += 3;
    rc.r -= 3;
    for (i, piece) in t.split(|&c| c == 9).take(3).enumerate() {
        let align = match i {
            0 => 0,
            1 => DT_CENTER,
            _ => DT_RIGHT,
        };
        let mut pr = rc;
        unsafe { DrawTextW(hdc, piece.as_ptr(), piece.len() as i32, &mut pr, DT_SINGLELINE_VCENTER | DT_NOPREFIX | align) };
    }
    unsafe { SetBkMode(hdc, old) };
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DrawStatusTextA(hdc: u32, r: *const Rect, text: *const u8, flags: u32) {
    let mut w = unsafe { widen(text) };
    w.push(0);
    unsafe { DrawStatusTextW(hdc, r, if text.is_null() { core::ptr::null() } else { w.as_ptr() }, flags) }
}

/// CreateStatusWindow: a status bar on `parent`.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateStatusWindowW(style: u32, text: *const u16, parent: u32, id: u32) -> usize {
    let class = wz("msctls_statusbar32");
    unsafe { crate::handle(CreateWindowExW(0, class.as_ptr(), text, style, 0, 0, 0, 0, parent, id, 0, 0)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateStatusWindowA(style: u32, text: *const u8, parent: u32, id: u32) -> usize {
    let mut w = unsafe { widen(text) };
    w.push(0);
    unsafe { CreateStatusWindowW(style, w.as_ptr(), parent, id) }
}

/// CreateToolbarEx: a tool bar on `parent` with its bitmaps (a module's
/// resource, a standard set, or without a module a bitmap's handle) and
/// buttons. Sizes of 0 or less are the usual ones.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateToolbarEx(
    parent: u32,
    style: u32,
    id: u32,
    bitmaps: i32,
    hinst: usize,
    bitmap: usize,
    buttons: usize,
    n: i32,
    cx: i32,
    cy: i32,
    cx_bitmap: i32,
    cy_bitmap: i32,
    size: u32,
) -> usize {
    use crate::toolbar::{TB_ADDBITMAP, TB_ADDBUTTONSW, TB_BUTTONSTRUCTSIZE, TB_SETBITMAPSIZE, TB_SETBUTTONSIZE};
    const WS_CHILD: u32 = 0x4000_0000;
    let class = wz("ToolbarWindow32");
    let h = unsafe { CreateWindowExW(0, class.as_ptr(), core::ptr::null(), style | WS_CHILD, 0, 0, 100, 30, parent, id, 0, 0) };
    if h == 0 {
        return 0;
    }
    let or = |v: i32, usual: i32| if v > 0 { v } else { usual };
    let pair = |x: i32, y: i32| crate::handle((x as u32 & 0xffff) | (y as u32) << 16);
    let (bx, by) = (or(cx_bitmap, 16), or(cy_bitmap, 16));
    unsafe {
        SendMessageW(h, TB_BUTTONSTRUCTSIZE, size as usize, 0);
        SendMessageW(h, TB_SETBITMAPSIZE, 0, pair(bx, by));
        SendMessageW(h, TB_SETBUTTONSIZE, 0, pair(or(cx, if cx < 0 { bx } else { 24 }), or(cy, if cy < 0 { by } else { 22 })));
        if bitmaps > 0 || hinst == crate::toolbar::HINST_COMMCTRL {
            let b = [hinst, bitmap];
            SendMessageW(h, TB_ADDBITMAP, bitmaps.max(0) as usize, b.as_ptr() as usize);
        }
        if n > 0 && buttons != 0 {
            SendMessageW(h, TB_ADDBUTTONSW, n as usize, buttons);
        }
    }
    crate::handle(h)
}

/// CreateUpDownControl: an up-down control with its buddy, range and
/// position.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateUpDownControl(
    style: u32,
    x: i32,
    y: i32,
    cx: i32,
    cy: i32,
    parent: u32,
    id: u32,
    hinst: usize,
    buddy: u32,
    upper: i32,
    lower: i32,
    pos: i32,
) -> usize {
    let class = wz("msctls_updown32");
    let h = unsafe { CreateWindowExW(0, class.as_ptr(), core::ptr::null(), style, x, y, cx, cy, parent, id, hinst, 0) };
    if h != 0 {
        unsafe {
            if buddy != 0 {
                SendMessageW(h, UDM_SETBUDDY, crate::handle(buddy), 0);
            }
            SendMessageW(h, UDM_SETRANGE, 0, crate::handle((upper as u32 & 0xffff) | ((lower as u32) << 16)));
            SendMessageW(h, UDM_SETPOS, 0, crate::handle(pos as u32 & 0xffff));
        }
    }
    crate::handle(h)
}

/// CreateMappedBitmap: bitmap resource `id` with colours replaced: the
/// map's (COLORMAP pairs, COLORREFs), else black, grey, silver and white
/// as the system's button text, shadow, face and highlight colours.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateMappedBitmap(hinst: usize, id: usize, _flags: u32, map: *const [u32; 2], n: i32) -> usize {
    let hbm = unsafe { LoadImageW(hinst, id as *const u16, IMAGE_BITMAP, 0, 0, 0) };
    if hbm == 0 {
        return 0;
    }
    let Some((w, h, mut px)) = bitmap_pels(hbm) else { return hbm as usize };
    unsafe { DeleteObject(hbm) };
    // COLORREF (0x00BBGGRR) to the pels' 0x00RRGGBB.
    let swap = |c: u32| ((c & 0xff) << 16) | (c & 0xff00) | ((c >> 16) & 0xff);
    let pairs: Vec<(u32, u32)> = if map.is_null() || n <= 0 {
        unsafe {
            [
                (0x000000, GetSysColor(COLOR_BTNTEXT)),
                (0x808080, GetSysColor(COLOR_BTNSHADOW)),
                (0xc0c0c0, GetSysColor(COLOR_BTNFACE)),
                (0xffffff, GetSysColor(COLOR_BTNHIGHLIGHT)),
            ]
            .iter()
            .map(|&(f, t)| (f, swap(t)))
            .collect()
        }
    } else {
        (0..n as usize).map(|i| unsafe { *map.add(i) }).map(|[f, t]| (swap(f), swap(t))).collect()
    };
    for p in px.iter_mut() {
        if let Some(&(_, to)) = pairs.iter().find(|&&(f, _)| f == *p) {
            *p = to;
        }
    }
    make_bitmap(w, h, &px) as usize
}

#[repr(C)]
#[derive(Default)]
pub struct Nmhdr {
    from: usize,
    id: usize,
    code: u32,
}

/// SendNotifyEx: WM_NOTIFY to `to` (else `from`'s parent) with the
/// header's window, id and code filled in.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SendNotifyEx(to: u32, from: u32, code: u32, hdr: *mut Nmhdr, _unicode: i32) -> usize {
    let mut local = Nmhdr::default();
    let hdr = if hdr.is_null() { &mut local as *mut Nmhdr } else { hdr };
    let id = unsafe { GetWindowLongW(from, GWL_ID) } as u32;
    unsafe { *hdr = Nmhdr { from: crate::handle(from), id: id as usize, code } };
    let to = if to != 0 { to } else { unsafe { GetParent(from) } };
    if to == 0 {
        return 0;
    }
    unsafe { SendMessageW(to, WM_NOTIFY, id as usize, hdr as usize) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SendNotify(to: u32, from: u32, code: u32, hdr: *mut Nmhdr) -> usize {
    unsafe { SendNotifyEx(to, from, code, hdr, 1) }
}
