//! What the controls share: their state (a Box kept in the window's
//! first extra bytes, a pointer's size, from WM_NCCREATE to WM_NCDESTROY), notifications
//! to the parent (WM_NOTIFY with an NMHDR), text in A and W forms, fonts
//! and painting.

use alloc::boxed::Box;
use alloc::vec::Vec;

pub use crate::{W, at};
use crate::win::*;

pub const WM_NCCREATE: u32 = 0x81;
pub const WM_NCDESTROY: u32 = 0x82;
pub const WM_CREATE: u32 = 0x01;
pub const WM_DESTROY: u32 = 0x02;
pub const WM_SIZE: u32 = 0x05;
pub const WM_SETFOCUS: u32 = 0x07;
pub const WM_KILLFOCUS: u32 = 0x08;
pub const WM_ENABLE: u32 = 0x0a;
pub const WM_SETTEXT: u32 = 0x0c;
pub const WM_GETTEXT: u32 = 0x0d;
pub const WM_GETTEXTLENGTH: u32 = 0x0e;
pub const WM_PAINT: u32 = 0x0f;
pub const WM_ERASEBKGND: u32 = 0x14;
pub const WM_SHOWWINDOW: u32 = 0x18;
pub const WM_SETFONT: u32 = 0x30;
pub const WM_GETFONT: u32 = 0x31;
pub const WM_WINDOWPOSCHANGING: u32 = 0x46;
pub const WM_WINDOWPOSCHANGED: u32 = 0x47;
pub const WM_NOTIFY: u32 = 0x4e;
pub const WM_NOTIFYFORMAT: u32 = 0x55;
pub const WM_STYLECHANGED: u32 = 0x7d;
pub const WM_GETDLGCODE: u32 = 0x87;
pub const WM_KEYDOWN: u32 = 0x100;
pub const WM_CHAR: u32 = 0x102;
pub const WM_COMMAND: u32 = 0x111;
pub const WM_TIMER: u32 = 0x113;
pub const WM_HSCROLL: u32 = 0x114;
pub const WM_VSCROLL: u32 = 0x115;
pub const WM_MOUSEMOVE: u32 = 0x200;
pub const WM_LBUTTONDOWN: u32 = 0x201;
pub const WM_LBUTTONUP: u32 = 0x202;
pub const WM_LBUTTONDBLCLK: u32 = 0x203;
pub const WM_RBUTTONDOWN: u32 = 0x204;
pub const WM_RBUTTONUP: u32 = 0x205;
pub const WM_MOUSEWHEEL: u32 = 0x20a;
pub const WM_MOUSEHWHEEL: u32 = 0x20e;
pub const WM_CAPTURECHANGED: u32 = 0x215;
pub const WM_USER: u32 = 0x400;

pub const NM_CLICK: i32 = -2;
pub const NM_DBLCLK: i32 = -3;
pub const NM_RETURN: i32 = -4;
pub const NM_RCLICK: i32 = -5;
pub const NM_RDBLCLK: i32 = -6;
pub const NM_SETFOCUS: i32 = -7;
pub const NM_KILLFOCUS: i32 = -8;

pub const COLOR_WINDOW: i32 = 5;
pub const COLOR_WINDOWTEXT: i32 = 8;
pub const COLOR_HIGHLIGHT: i32 = 13;
pub const COLOR_HIGHLIGHTTEXT: i32 = 14;
pub const COLOR_BTNFACE: i32 = 15;
pub const COLOR_BTNSHADOW: i32 = 16;
pub const COLOR_GRAYTEXT: i32 = 17;
pub const COLOR_BTNTEXT: i32 = 18;
pub const COLOR_BTNHIGHLIGHT: i32 = 20;
pub const COLOR_3DDKSHADOW: i32 = 21;

pub const GWL_STYLE: i32 = -16;
pub const GWL_ID: i32 = -12;

pub const DT_LEFT: u32 = 0;
pub const DT_CENTER: u32 = 1;
pub const DT_RIGHT: u32 = 2;
pub const DT_VCENTER: u32 = 4;
pub const DT_SINGLELINE: u32 = 0x20;
pub const DT_NOPREFIX: u32 = 0x800;
pub const DT_CALCRECT: u32 = 0x400;
pub const DT_END_ELLIPSIS: u32 = 0x8000;

pub const BDR_RAISEDOUTER: u32 = 1;
pub const BDR_SUNKENOUTER: u32 = 2;
pub const BDR_RAISEDINNER: u32 = 4;
pub const BDR_SUNKENINNER: u32 = 8;
pub const EDGE_RAISED: u32 = 5;
pub const EDGE_SUNKEN: u32 = 10;
pub const EDGE_ETCHED: u32 = 6;
pub const BF_RECT: u32 = 0xf;
pub const BF_LEFT: u32 = 1;
pub const BF_TOP: u32 = 2;
pub const BF_RIGHT: u32 = 4;
pub const BF_BOTTOM: u32 = 8;
pub const BF_SOFT: u32 = 0x1000;
pub const BF_ADJUST: u32 = 0x2000;
pub const BF_MIDDLE: u32 = 0x800;

pub const TRANSPARENT: i32 = 1;

/// A control's state.
pub fn state<T>(h: u32) -> Option<&'static mut T> {
    let p = unsafe { GetWindowLongPtrW(h, 0) } as *mut T;
    (!p.is_null()).then(|| unsafe { &mut *p })
}

pub fn set_state<T>(h: u32, t: T) {
    let p = Box::into_raw(Box::new(t));
    unsafe { SetWindowLongPtrW(h, 0, p as usize) };
}

pub fn drop_state<T>(h: u32) {
    let p = unsafe { SetWindowLongPtrW(h, 0, 0) } as *mut T;
    if !p.is_null() {
        drop(unsafe { Box::from_raw(p) });
    }
}

pub fn style(h: u32) -> u32 {
    unsafe { GetWindowLongW(h, GWL_STYLE) }
}

pub fn client(h: u32) -> Rect {
    let mut r = Rect::default();
    unsafe { GetClientRect(h, &mut r) };
    r
}

pub fn invalidate(h: u32) {
    unsafe { InvalidateRect(h, core::ptr::null(), 1) };
}

pub fn invalidate_rect(h: u32, r: &Rect) {
    unsafe { InvalidateRect(h, r, 1) };
}

/// The size of an NMHDR: the window, its ID, the code.
pub const NMHDR: usize = crate::at(12, 24);

/// NMCUSTOMDRAW's size, header and all.
pub const CUSTOM_DRAW: usize = crate::at(48, 80);

/// A structure put together field by field, each on its own boundary
/// (what follows an NMHDR too: that is a whole number of pointers long).
pub struct Fields(Vec<u8>);

impl Fields {
    pub fn new() -> Fields {
        Fields(Vec::new())
    }

    /// A 32-bit field.
    pub fn d(mut self, v: u32) -> Fields {
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    /// A pointer-sized field.
    pub fn w(mut self, v: usize) -> Fields {
        self.0.resize(self.0.len().next_multiple_of(W), 0);
        self.0.extend_from_slice(&v.to_le_bytes());
        self
    }

    /// The next field is a structure with pointers in it.
    pub fn align(mut self) -> Fields {
        self.0.resize(self.0.len().next_multiple_of(W), 0);
        self
    }

    /// The structure's address.
    pub fn ptr(&self) -> usize {
        self.0.as_ptr() as usize
    }
}

impl core::ops::Deref for Fields {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        &self.0
    }
}

/// NMCUSTOMDRAW after its header.
pub fn nm_custom_draw(stage: u32, hdc: u32, r: &Rect, item: usize, state: u32, param: usize) -> Fields {
    let f = Fields::new().d(stage).w(crate::handle(hdc)).d(r.l as u32).d(r.t as u32).d(r.r as u32).d(r.b as u32);
    f.w(item).d(state).w(param)
}

/// A DRAWITEMSTRUCT (ODA_DRAWENTIRE).
pub fn draw_item(ty: u32, id: u32, item: u32, state: u32, h: u32, hdc: u32, r: &Rect, data: usize) -> Fields {
    let f = Fields::new().d(ty).d(id).d(item).d(1).d(state).w(crate::handle(h)).w(crate::handle(hdc));
    f.d(r.l as u32).d(r.t as u32).d(r.r as u32).d(r.b as u32).w(data)
}

/// Send WM_NOTIFY to the parent: an NMHDR and `extra` (the rest of the
/// notification's structure). Returns the answer and the structure as
/// the parent left it.
pub fn notify_with(h: u32, code: i32, extra: &[u8]) -> (usize, Vec<u8>) {
    let parent = unsafe { GetParent(h) };
    let id = unsafe { GetWindowLongW(h, GWL_ID) };
    let mut b = alloc::vec![0u8; NMHDR + extra.len()];
    b[..W].copy_from_slice(&crate::handle(h).to_le_bytes());
    b[W..2 * W].copy_from_slice(&(id as usize).to_le_bytes());
    b[2 * W..2 * W + 4].copy_from_slice(&code.to_le_bytes());
    b[NMHDR..].copy_from_slice(extra);
    if parent == 0 {
        return (0, b);
    }
    let r = unsafe { SendMessageW(parent, WM_NOTIFY, id as usize, b.as_mut_ptr() as usize) };
    (r, b)
}

pub fn notify(h: u32, code: i32) -> usize {
    notify_with(h, code, &[]).0
}

/// A string argument: UTF-16 from a W message, else bytes (ANSI, taken
/// as Latin-1). None for a null pointer or LPSTR_TEXTCALLBACK (-1).
pub fn text_arg(p: usize, wide: bool) -> Option<Vec<u16>> {
    if p == 0 || p == usize::MAX {
        return None;
    }
    let mut v = Vec::new();
    if wide {
        let mut q = p as *const u16;
        loop {
            let c = unsafe { q.read_unaligned() };
            if c == 0 || v.len() > 65535 {
                break;
            }
            v.push(c);
            q = unsafe { q.add(1) };
        }
    } else {
        let mut q = p as *const u8;
        loop {
            let c = unsafe { q.read() };
            if c == 0 || v.len() > 65535 {
                break;
            }
            v.push(ansi_to_wide(c));
            q = unsafe { q.add(1) };
        }
    }
    Some(v)
}

/// Code page 1252's upper half as Unicode (0x80-0x9F differ from
/// Latin-1).
pub fn ansi_to_wide(c: u8) -> u16 {
    const HI: [u16; 32] = [
        0x20ac, 0x81, 0x201a, 0x192, 0x201e, 0x2026, 0x2020, 0x2021, 0x2c6, 0x2030, 0x160, 0x2039, 0x152, 0x8d, 0x17d, 0x8f, 0x90, 0x2018, 0x2019, 0x201c, 0x201d, 0x2022, 0x2013, 0x2014, 0x2dc, 0x2122,
        0x161, 0x203a, 0x153, 0x9d, 0x17e, 0x178,
    ];
    if (0x80..0xa0).contains(&c) { HI[(c - 0x80) as usize] } else { c as u16 }
}

pub fn wide_to_ansi(c: u16) -> u8 {
    if c < 0x80 || (0xa0..0x100).contains(&c) {
        return c as u8;
    }
    (0x80..0xa0u8).find(|&b| ansi_to_wide(b) == c).unwrap_or(b'?')
}

/// Copy text into a caller's buffer (`cch` characters with the NUL);
/// returns the characters copied.
pub fn put_text(s: &[u16], buf: usize, cch: i32, wide: bool) -> u32 {
    if buf == 0 || cch <= 0 {
        return 0;
    }
    let n = s.len().min(cch as usize - 1);
    unsafe {
        if wide {
            let d = buf as *mut u16;
            for (i, &c) in s[..n].iter().enumerate() {
                d.add(i).write_unaligned(c);
            }
            d.add(n).write_unaligned(0);
        } else {
            let d = buf as *mut u8;
            for (i, &c) in s[..n].iter().enumerate() {
                *d.add(i) = wide_to_ansi(c);
            }
            *d.add(n) = 0;
        }
    }
    n as u32
}

/// The size of text in the DC's font.
pub fn text_size(hdc: u32, s: &[u16]) -> (i32, i32) {
    let mut sz = [0i32; 2];
    if s.is_empty() {
        let a = [b'X' as u16];
        unsafe { GetTextExtentPoint32W(hdc, a.as_ptr(), 1, &mut sz) };
        return (0, sz[1]);
    }
    unsafe { GetTextExtentPoint32W(hdc, s.as_ptr(), s.len() as i32, &mut sz) };
    (sz[0], sz[1])
}

/// The width of text without its '&' marks (and with "&&" as one).
pub fn label_width(hdc: u32, s: &[u16]) -> i32 {
    let mut v = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s[i] == b'&' as u16 && i + 1 < s.len() {
            i += 1;
        }
        v.push(s[i]);
        i += 1;
    }
    text_size(hdc, &v).0
}

/// A DC of the window with the control's font selected (and the old font
/// to put back).
pub struct FontDc {
    pub hdc: u32,
    old: u32,
    h: u32,
}

impl FontDc {
    pub fn new(h: u32, font: u32) -> FontDc {
        let hdc = unsafe { GetDC(h) };
        let f = if font != 0 { font } else { unsafe { GetStockObject(17) } }; // DEFAULT_GUI_FONT
        let old = unsafe { SelectObject(hdc, f) };
        FontDc { hdc, old, h }
    }
}

impl Drop for FontDc {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.hdc, self.old);
            ReleaseDC(self.h, self.hdc);
        }
    }
}

/// The font a control draws with: its own, else DEFAULT_GUI_FONT.
pub fn font_or_default(f: u32) -> u32 {
    if f != 0 { f } else { unsafe { GetStockObject(17) } }
}

/// The DC WM_PAINT (or WM_PRINTCLIENT) was given in wParam, if any.
pub static PAINT_DC: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// Paint: `f` gets the DC (font selected). WM_PAINT with a DC in wParam
/// (as VCL's PaintHandler sends it, having called BeginPaint itself)
/// draws there; otherwise BeginPaint/EndPaint.
pub fn paint(h: u32, font: u32, f: impl FnOnce(u32)) {
    let given = PAINT_DC.swap(0, core::sync::atomic::Ordering::Relaxed);
    if given != 0 {
        let old = unsafe { SelectObject(given, font_or_default(font)) };
        f(given);
        unsafe { SelectObject(given, old) };
        return;
    }
    let mut ps: PaintStruct = Default::default();
    let hdc = unsafe { BeginPaint(h, &mut ps) };
    if hdc != 0 {
        let old = unsafe { SelectObject(hdc, font_or_default(font)) };
        f(hdc);
        unsafe { SelectObject(hdc, old) };
    }
    unsafe { EndPaint(h, &ps) };
}

pub const WM_PRINTCLIENT: u32 = 0x318;

/// Note WM_PAINT's or WM_PRINTCLIENT's DC for `paint`; true if the
/// message is one of them.
pub fn paint_message(m: u32, w: usize) -> bool {
    match m {
        WM_PAINT => {
            PAINT_DC.store(w as u32, core::sync::atomic::Ordering::Relaxed);
            true
        }
        WM_PRINTCLIENT => {
            PAINT_DC.store(w as u32, core::sync::atomic::Ordering::Relaxed);
            true
        }
        _ => false,
    }
}

pub fn fill(hdc: u32, r: &Rect, color: i32) {
    unsafe { FillRect(hdc, r, GetSysColorBrush(color)) };
}

pub fn fill_rgb(hdc: u32, r: &Rect, c: u32) {
    let b = unsafe { CreateSolidBrush(c) };
    unsafe {
        FillRect(hdc, r, b);
        DeleteObject(b);
    }
}

/// Draw text in a rectangle with a system colour (transparent).
pub fn draw_text(hdc: u32, s: &[u16], r: &Rect, fmt: u32, color: u32) {
    let mut rr = *r;
    unsafe {
        SetBkMode(hdc, TRANSPARENT);
        SetTextColor(hdc, color);
        DrawTextW(hdc, s.as_ptr(), s.len() as i32, &mut rr, fmt);
    }
}

pub fn sys(i: i32) -> u32 {
    unsafe { GetSysColor(i) }
}

pub fn lo(l: usize) -> i32 {
    l as u16 as i16 as i32
}

/// Lines a wheel message's amount (`hi(wParam)`, 120 a notch) scrolls,
/// `per_notch` a notch: positive up (or right). What is left of a turn
/// of less than a notch (fine-grained wheels) stays in `acc` for the
/// next message, as Windows' controls keep it.
pub fn wheel_lines(acc: &mut i32, amount: i32, per_notch: i32) -> i32 {
    // A turn the other way drops what was left.
    if (*acc > 0 && amount < 0) || (*acc < 0 && amount > 0) {
        *acc = 0;
    }
    *acc += amount;
    let lines = *acc * per_notch / 120;
    *acc -= lines * 120 / per_notch;
    lines
}

pub fn hi(l: usize) -> i32 {
    (l >> 16) as u16 as i16 as i32
}

impl Rect {
    pub fn new(l: i32, t: i32, r: i32, b: i32) -> Rect {
        Rect { l, t, r, b }
    }

    pub fn contains(&self, x: i32, y: i32) -> bool {
        x >= self.l && x < self.r && y >= self.t && y < self.b
    }

    pub fn w(&self) -> i32 {
        self.r - self.l
    }

    pub fn h(&self) -> i32 {
        self.b - self.t
    }

    pub fn inflate(&self, dx: i32, dy: i32) -> Rect {
        Rect::new(self.l - dx, self.t - dy, self.r + dx, self.b + dy)
    }

    pub fn write(&self, p: usize) {
        if p != 0 {
            unsafe { (p as *mut Rect).write_unaligned(*self) };
        }
    }

    pub fn read(p: usize) -> Option<Rect> {
        (p != 0).then(|| unsafe { (p as *const Rect).read_unaligned() })
    }
}

/// A pointer-sized field of a program's structure.
pub fn rdw(p: usize, o: usize) -> usize {
    unsafe { ((p + o) as *const usize).read_unaligned() }
}

pub fn wrw(p: usize, o: usize, v: usize) {
    unsafe { ((p + o) as *mut usize).write_unaligned(v) }
}

pub fn rd32(p: usize, o: usize) -> u32 {
    unsafe { ((p + o) as *const u32).read_unaligned() }
}

pub fn wr32(p: usize, o: usize, v: u32) {
    unsafe { ((p + o) as *mut u32).write_unaligned(v) }
}

/// A font's text height (tmHeight) on a window's DC.
pub fn font_height(h: u32, font: u32) -> i32 {
    let d = FontDc::new(h, font);
    let mut tm = [0u8; 60];
    unsafe { GetTextMetricsW(d.hdc, &mut tm) };
    i32::from_le_bytes(tm[0..4].try_into().unwrap())
}
