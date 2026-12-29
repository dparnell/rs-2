//! What W32CCTL uses of USER32, GDI32 (W32USER) and KERNEL32 (W32KERN),
//! and small helpers over them.

use alloc::vec::Vec;

unsafe extern "stdcall" {
    #[link_name = "W32USER.SetBkMode"]
    pub fn SetBkMode(hdc: u32, m: i32) -> i32;
    #[link_name = "W32USER.SetTextColor"]
    pub fn SetTextColor(hdc: u32, c: u32) -> u32;
    #[link_name = "W32USER.SetBkColor"]
    pub fn SetBkColor(hdc: u32, c: u32) -> u32;
    #[link_name = "W32USER.DrawTextW"]
    pub fn DrawTextW(hdc: u32, s: *const u16, n: i32, r: *mut Rect, fmt: u32) -> i32;
    #[link_name = "W32USER.DrawEdge"]
    pub fn DrawEdge(hdc: u32, r: *mut Rect, edge: u32, flags: u32) -> i32;
    #[link_name = "W32USER.GetTextExtentPoint32W"]
    pub fn GetTextExtentPoint32W(hdc: u32, s: *const u16, n: i32, sz: *mut [i32; 2]) -> i32;
    #[link_name = "W32USER.GetTextMetricsW"]
    pub fn GetTextMetricsW(hdc: u32, tm: *mut [u8; 60]) -> i32;
    #[link_name = "W32USER.GetStockObject"]
    pub fn GetStockObject(i: i32) -> u32;
    #[link_name = "W32USER.SetFocus"]
    pub fn SetFocus(h: u32) -> u32;
    #[link_name = "W32USER.GetFocus"]
    pub fn GetFocus() -> u32;
    #[link_name = "W32USER.SetCapture"]
    pub fn SetCapture(h: u32) -> u32;
    #[link_name = "W32USER.ReleaseCapture"]
    pub fn ReleaseCapture() -> i32;
    #[link_name = "W32USER.GetCapture"]
    pub fn GetCapture() -> u32;
    #[link_name = "W32USER.GetWindowRect"]
    pub fn GetWindowRect(h: u32, r: *mut Rect) -> i32;
    #[link_name = "W32USER.SetWindowPos"]
    pub fn SetWindowPos(h: u32, after: u32, x: i32, y: i32, cx: i32, cy: i32, fl: u32) -> i32;
    #[link_name = "W32USER.MapWindowPoints"]
    pub fn MapWindowPoints(from: u32, to: u32, p: *mut Rect, n: u32) -> i32;
    #[link_name = "W32USER.IsWindowEnabled"]
    pub fn IsWindowEnabled(h: u32) -> i32;
    #[link_name = "W32USER.CreateWindowExW"]
    pub fn CreateWindowExW(ex: u32, class: *const u16, name: *const u16, style: u32, x: i32, y: i32, w: i32, h: i32, parent: u32, menu: u32, hinst: usize, param: usize) -> u32;
    #[link_name = "W32USER.DestroyWindow"]
    pub fn DestroyWindow(h: u32) -> i32;
    #[link_name = "W32USER.UpdateWindow"]
    pub fn UpdateWindow(h: u32) -> i32;
    #[link_name = "W32USER.CreatePen"]
    pub fn CreatePen(style: i32, w: i32, c: u32) -> u32;
    #[link_name = "W32USER.CreateSolidBrush"]
    pub fn CreateSolidBrush(c: u32) -> u32;
    #[link_name = "W32USER.MoveToEx"]
    pub fn MoveToEx(hdc: u32, x: i32, y: i32, old: *mut [i32; 2]) -> i32;
    #[link_name = "W32USER.LineTo"]
    pub fn LineTo(hdc: u32, x: i32, y: i32) -> i32;
    #[link_name = "W32USER.PatBlt"]
    pub fn PatBlt(hdc: u32, x: i32, y: i32, w: i32, h: i32, rop: u32) -> i32;
    #[link_name = "W32USER.GetKeyState"]
    pub fn GetKeyState(vk: i32) -> i16;
    #[link_name = "W32USER.GetSystemMetrics"]
    pub fn GetSystemMetrics(i: i32) -> i32;
    #[link_name = "W32USER.SetTimer"]
    pub fn SetTimer(h: u32, id: usize, ms: u32, f: usize) -> usize;
    #[link_name = "W32USER.KillTimer"]
    pub fn KillTimer(h: u32, id: usize) -> i32;
    #[link_name = "W32USER.IsWindowVisible"]
    pub fn IsWindowVisible(h: u32) -> i32;
    #[link_name = "W32USER.DrawFocusRect"]
    pub fn DrawFocusRect(hdc: u32, r: *const Rect) -> i32;
    #[link_name = "W32USER.IntersectClipRect"]
    pub fn IntersectClipRect(hdc: u32, l: i32, t: i32, r: i32, b: i32) -> i32;
    #[link_name = "W32USER.SaveDC"]
    pub fn SaveDC(hdc: u32) -> i32;
    #[link_name = "W32USER.RestoreDC"]
    pub fn RestoreDC(hdc: u32, n: i32) -> i32;
    #[link_name = "W32USER.DrawFrameControl"]
    pub fn DrawFrameControl(hdc: u32, r: *mut Rect, ty: u32, state: u32) -> i32;
    #[link_name = "W32USER.DrawIconEx"]
    pub fn DrawIconEx(hdc: u32, x: i32, y: i32, icon: u32, w: i32, h: i32, step: u32, br: u32, fl: u32) -> i32;
    #[link_name = "W32USER.GetCursorPos"]
    pub fn GetCursorPos(p: *mut [i32; 2]) -> i32;
    #[link_name = "W32USER.ScreenToClient"]
    pub fn ScreenToClient(h: u32, p: *mut [i32; 2]) -> i32;
    #[link_name = "W32USER.ClientToScreen"]
    pub fn ClientToScreen(h: u32, p: *mut [i32; 2]) -> i32;
    #[link_name = "W32USER.EnableWindow"]
    pub fn EnableWindow(h: u32, on: i32) -> i32;
    #[link_name = "W32USER.ShowWindow"]
    pub fn ShowWindow(h: u32, cmd: i32) -> i32;
    #[link_name = "W32USER.Rectangle"]
    pub fn Rectangle(hdc: u32, l: i32, t: i32, r: i32, b: i32) -> i32;
    #[link_name = "W32USER.TrackMouseEvent"]
    pub fn TrackMouseEvent(p: usize) -> i32;
    #[link_name = "W32USER.RegisterClassW"]
    pub fn RegisterClassW(wc: *const WndClassW) -> u16;
    #[link_name = "W32USER.GetClassInfoW"]
    pub fn GetClassInfoW(hinst: usize, name: *const u16, wc: *mut WndClassW) -> i32;
    #[link_name = "W32USER.DefWindowProcW"]
    pub fn DefWindowProcW(h: u32, m: u32, w: usize, l: usize) -> usize;
    #[link_name = "W32USER.SendMessageW"]
    pub fn SendMessageW(h: u32, m: u32, w: usize, l: usize) -> usize;
    #[link_name = "W32USER.GetParent"]
    pub fn GetParent(h: u32) -> u32;
    #[link_name = "W32USER.GetWindowLongW"]
    pub fn GetWindowLongW(h: u32, i: i32) -> u32;
    #[link_name = "W32USER.SetWindowLongW"]
    pub fn SetWindowLongW(h: u32, i: i32, v: u32) -> u32;
    #[link_name = "W32USER.GetClientRect"]
    pub fn GetClientRect(h: u32, r: *mut Rect) -> i32;
    #[link_name = "W32USER.InvalidateRect"]
    pub fn InvalidateRect(h: u32, r: *const Rect, erase: i32) -> i32;
    #[link_name = "W32USER.BeginPaint"]
    pub fn BeginPaint(h: u32, ps: *mut PaintStruct) -> u32;
    #[link_name = "W32USER.EndPaint"]
    pub fn EndPaint(h: u32, ps: *const PaintStruct) -> i32;
    #[link_name = "W32USER.GetSysColor"]
    pub fn GetSysColor(i: i32) -> u32;
    #[link_name = "W32USER.GetSysColorBrush"]
    pub fn GetSysColorBrush(i: i32) -> u32;
    #[link_name = "W32USER.FillRect"]
    pub fn FillRect(hdc: u32, r: *const Rect, br: u32) -> i32;
    #[link_name = "W32USER.GetDC"]
    pub fn GetDC(h: u32) -> u32;
    #[link_name = "W32USER.ReleaseDC"]
    pub fn ReleaseDC(h: u32, hdc: u32) -> i32;
    #[link_name = "W32USER.GetObjectW"]
    pub fn GetObjectW(h: u32, n: i32, p: *mut u8) -> i32;
    #[link_name = "W32USER.GetDIBits"]
    pub fn GetDIBits(hdc: u32, hbm: u32, start: u32, n: u32, bits: *mut u8, bmi: *mut u8, usage: u32) -> i32;
    #[link_name = "W32USER.StretchDIBits"]
    pub fn StretchDIBits(hdc: u32, x: i32, y: i32, w: i32, h: i32, sx: i32, sy: i32, sw: i32, sh: i32, bits: *const u8, bmi: *const u8, usage: u32, rop: u32) -> i32;
    #[link_name = "W32USER.CreateBitmap"]
    pub fn CreateBitmap(w: i32, h: i32, planes: u32, bpp: u32, bits: *const u8) -> u32;
    #[link_name = "W32USER.CreateCompatibleDC"]
    pub fn CreateCompatibleDC(hdc: u32) -> u32;
    #[link_name = "W32USER.CreateCompatibleBitmap"]
    pub fn CreateCompatibleBitmap(hdc: u32, w: i32, h: i32) -> u32;
    #[link_name = "W32USER.SetDIBits"]
    pub fn SetDIBits(hdc: u32, hbm: u32, start: u32, n: u32, bits: *const u8, bmi: *const u8, usage: u32) -> i32;
    #[link_name = "W32USER.SelectObject"]
    pub fn SelectObject(hdc: u32, o: u32) -> u32;
    #[link_name = "W32USER.DeleteObject"]
    pub fn DeleteObject(o: u32) -> i32;
    #[link_name = "W32USER.DeleteDC"]
    pub fn DeleteDC(hdc: u32) -> i32;
    #[link_name = "W32USER.GetIconInfo"]
    pub fn GetIconInfo(h: u32, ii: *mut IconInfo) -> i32;
    #[link_name = "W32USER.CreateIconIndirect"]
    pub fn CreateIconIndirect(ii: *const IconInfo) -> u32;
    #[link_name = "W32USER.LoadImageW"]
    pub fn LoadImageW(hinst: usize, name: *const u16, ty: u32, cx: i32, cy: i32, fl: u32) -> u32;
    #[link_name = "W32USER.SetPropW"]
    pub fn SetPropW(h: u32, n: *const u16, v: usize) -> i32;
    #[link_name = "W32USER.GetPropW"]
    pub fn GetPropW(h: u32, n: *const u16) -> usize;
    #[link_name = "W32USER.RemovePropW"]
    pub fn RemovePropW(h: u32, n: *const u16) -> usize;
    #[link_name = "W32USER.BitBlt"]
    pub fn BitBlt(hdc: u32, x: i32, y: i32, w: i32, h: i32, src: u32, sx: i32, sy: i32, rop: u32) -> i32;
    #[link_name = "W32USER.SetParent"]
    pub fn SetParent(h: u32, p: u32) -> u32;
    #[link_name = "W32USER.LoadCursorW"]
    pub fn LoadCursorW(hinst: usize, n: usize) -> u32;
    #[link_name = "W32USER.SetCursor"]
    pub fn SetCursor(c: u32) -> u32;
    #[cfg(target_arch = "x86")]
    #[link_name = "W32USER.WindowFromPoint"]
    fn window_from_point(x: i32, y: i32) -> u32;
    // (A POINT is one argument in Win64.)
    #[cfg(target_arch = "x86_64")]
    #[link_name = "W32USER.WindowFromPoint"]
    fn window_from_point(p: u64) -> u32;
    #[cfg(target_arch = "x86_64")]
    #[link_name = "W32USER.GetWindowLongPtrW"]
    pub fn GetWindowLongPtrW(h: u32, i: i32) -> usize;
    #[cfg(target_arch = "x86_64")]
    #[link_name = "W32USER.SetWindowLongPtrW"]
    pub fn SetWindowLongPtrW(h: u32, i: i32, v: usize) -> usize;
    #[link_name = "W32USER.LoadStringW"]
    pub fn LoadStringW(hinst: usize, id: u32, buf: *mut u16, n: i32) -> i32;
    #[link_name = "W32USER.MapVirtualKeyW"]
    pub fn MapVirtualKeyW(code: u32, ty: u32) -> u32;
    #[link_name = "W32USER.GetKeyNameTextW"]
    pub fn GetKeyNameTextW(lp: u32, buf: *mut u16, n: i32) -> i32;
    #[link_name = "W32USER.CreateCaret"]
    pub fn CreateCaret(h: u32, bm: u32, cx: i32, cy: i32) -> i32;
    #[link_name = "W32USER.ShowCaret"]
    pub fn ShowCaret(h: u32) -> i32;
    #[link_name = "W32USER.DestroyCaret"]
    pub fn DestroyCaret() -> i32;
    #[link_name = "W32USER.SetCaretPos"]
    pub fn SetCaretPos(x: i32, y: i32) -> i32;
    #[link_name = "W32KERN.GetLocalTime"]
    pub fn GetLocalTime(st: *mut u16);
    #[link_name = "W32USER.ShowScrollBar"]
    pub fn ShowScrollBar(h: u32, bar: i32, show: i32) -> i32;
    #[link_name = "W32USER.GetWindow"]
    pub fn GetWindow(h: u32, cmd: u32) -> u32;
    #[link_name = "W32USER.SetWindowTextW"]
    pub fn SetWindowTextW(h: u32, s: *const u16) -> i32;
    #[link_name = "W32USER.GetWindowTextW"]
    pub fn GetWindowTextW(h: u32, s: *mut u16, n: i32) -> i32;
    #[link_name = "W32USER.CallWindowProcW"]
    pub fn CallWindowProcW(p: usize, h: u32, m: u32, w: usize, l: usize) -> usize;
    #[link_name = "W32USER.IsWindow"]
    pub fn IsWindow(h: u32) -> i32;
    #[link_name = "W32KERN.GetTickCount"]
    pub fn GetTickCount() -> u32;
    #[link_name = "W32KERN.GetLocaleInfoW"]
    pub fn GetLocaleInfoW(lcid: u32, ty: u32, buf: *mut u16, n: i32) -> i32;
    #[link_name = "W32USER.LoadImageA"]
    pub fn LoadImageA(hinst: usize, name: *const u8, ty: u32, cx: i32, cy: i32, fl: u32) -> u32;
}

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
pub struct Rect {
    pub l: i32,
    pub t: i32,
    pub r: i32,
    pub b: i32,
}

/// ICONINFO.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct IconInfo {
    pub icon: i32,
    pub x: i32,
    pub y: i32,
    pub mask: usize,
    pub color: usize,
}

/// PAINTSTRUCT, which begins with the HDC.
pub type PaintStruct = [usize; crate::at(16, 9)];

#[repr(C)]
pub struct WndClassW {
    pub style: u32,
    pub proc_: usize,
    pub cls_extra: i32,
    pub wnd_extra: i32,
    pub hinst: usize,
    pub icon: usize,
    pub cursor: usize,
    pub background: usize,
    pub menu: *const u16,
    pub name: *const u16,
}

/// The window at a point of the screen.
pub fn WindowFromPoint(x: i32, y: i32) -> u32 {
    #[cfg(target_arch = "x86")]
    unsafe {
        window_from_point(x, y)
    }
    #[cfg(target_arch = "x86_64")]
    unsafe {
        window_from_point(x as u32 as u64 | (y as u32 as u64) << 32)
    }
}

#[cfg(target_arch = "x86")]
pub unsafe fn GetWindowLongPtrW(h: u32, i: i32) -> usize {
    unsafe { GetWindowLongW(h, i) as usize }
}

#[cfg(target_arch = "x86")]
pub unsafe fn SetWindowLongPtrW(h: u32, i: i32, v: usize) -> usize {
    unsafe { SetWindowLongW(h, i, v as u32) as usize }
}

/// A NUL-terminated UTF-16 copy of an ASCII string.
pub fn wz(s: &str) -> Vec<u16> {
    s.bytes().map(u16::from).chain(core::iter::once(0)).collect()
}

/// The pels of a bitmap, top-down, as 0x00RRGGBB, and its size.
pub fn bitmap_pels(hbm: u32) -> Option<(i32, i32, Vec<u32>)> {
    let mut bm = [0u8; crate::at(24, 32)];
    if unsafe { GetObjectW(hbm, bm.len() as i32, bm.as_mut_ptr()) } == 0 {
        return None;
    }
    let w = i32::from_le_bytes(bm[4..8].try_into().unwrap());
    let h = i32::from_le_bytes(bm[8..12].try_into().unwrap());
    if w <= 0 || h <= 0 {
        return None;
    }
    let mut bmi = bmi32(w, h);
    let mut px = alloc::vec![0u32; (w * h) as usize];
    let dc = unsafe { GetDC(0) };
    let n = unsafe { GetDIBits(dc, hbm, 0, h as u32, px.as_mut_ptr() as *mut u8, bmi.as_mut_ptr(), 0) };
    unsafe { ReleaseDC(0, dc) };
    if n == 0 {
        return None;
    }
    for p in px.iter_mut() {
        *p &= 0x00ff_ffff;
    }
    Some((w, h, px))
}

/// The bits of a monochrome bitmap (or any, its pels' background white
/// read as 1), top-down, one bool a pel.
pub fn bitmap_bits(hbm: u32) -> Option<(i32, i32, Vec<bool>)> {
    let (w, h, px) = bitmap_pels(hbm)?;
    Some((w, h, px.iter().map(|&p| p != 0).collect()))
}

/// A BITMAPINFO (header only) for 32 bits a pel, top-down.
pub fn bmi32(w: i32, h: i32) -> [u8; 40] {
    let mut b = [0u8; 40];
    b[0..4].copy_from_slice(&40u32.to_le_bytes());
    b[4..8].copy_from_slice(&w.to_le_bytes());
    b[8..12].copy_from_slice(&(-h).to_le_bytes());
    b[12..14].copy_from_slice(&1u16.to_le_bytes());
    b[14..16].copy_from_slice(&32u16.to_le_bytes());
    b
}

/// Draw pels (top-down 0x00RRGGBB, `w` x `h`) at (x, y), `dw` x `dh`,
/// with a raster operation.
pub fn draw_pels(hdc: u32, x: i32, y: i32, dw: i32, dh: i32, w: i32, h: i32, px: &[u32], rop: u32) {
    let bmi = bmi32(w, h);
    unsafe { StretchDIBits(hdc, x, y, dw, dh, 0, 0, w, h, px.as_ptr() as *const u8, bmi.as_ptr(), 0, rop) };
}

/// A new bitmap with the pels (the screen's format).
pub fn make_bitmap(w: i32, h: i32, px: &[u32]) -> u32 {
    let dc = unsafe { GetDC(0) };
    let b = unsafe { CreateCompatibleBitmap(dc, w.max(1), h.max(1)) };
    let bmi = bmi32(w, h);
    unsafe {
        SetDIBits(dc, b, 0, h as u32, px.as_ptr() as *const u8, bmi.as_ptr(), 0);
        ReleaseDC(0, dc);
    }
    b
}

/// A new monochrome bitmap from bits (true: 1).
pub fn make_mono(w: i32, h: i32, bits: &[bool]) -> u32 {
    let stride = ((w as usize + 15) / 16) * 2;
    let mut b = alloc::vec![0u8; stride * h as usize];
    for y in 0..h as usize {
        for x in 0..w as usize {
            if bits[y * w as usize + x] {
                b[y * stride + x / 8] |= 0x80 >> (x % 8);
            }
        }
    }
    unsafe { CreateBitmap(w.max(1), h.max(1), 1, 1, b.as_ptr()) }
}

pub fn rgb_of(c: u32) -> u32 {
    // COLORREF 0x00BBGGRR -> 0x00RRGGBB
    (c & 0xff) << 16 | (c & 0xff00) | (c >> 16) & 0xff
}
