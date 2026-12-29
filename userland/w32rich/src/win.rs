//! What W32RICH uses of USER32, GDI32 (W32USER) and KERNEL32 (W32KERN).

unsafe extern "stdcall" {
    #[link_name = "W32USER.RegisterClassA"]
    pub fn RegisterClassA(wc: *const WndClass) -> u16;
    #[link_name = "W32USER.RegisterClassW"]
    pub fn RegisterClassW(wc: *const WndClass) -> u16;
    #[link_name = "W32USER.CallWindowProcW"]
    pub fn CallWindowProcW(p: usize, h: u32, m: u32, w: usize, l: usize) -> usize;
    #[link_name = "W32USER.GetDialogBaseUnits"]
    pub fn GetDialogBaseUnits() -> u32;
    #[link_name = "W32USER.GetClassInfoW"]
    pub fn GetClassInfoW(hinst: usize, name: *const u16, wc: *mut WndClass) -> i32;
    #[link_name = "W32USER.LoadCursorW"]
    pub fn LoadCursorW(hinst: usize, n: usize) -> u32;
    #[link_name = "W32USER.SetCursor"]
    pub fn SetCursor(c: u32) -> u32;
    #[link_name = "W32USER.DefWindowProcA"]
    pub fn DefWindowProcA(h: u32, m: u32, w: usize, l: usize) -> usize;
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
    #[cfg(target_arch = "x86_64")]
    #[link_name = "W32USER.GetWindowLongPtrW"]
    pub fn GetWindowLongPtrW(h: u32, i: i32) -> usize;
    #[cfg(target_arch = "x86_64")]
    #[link_name = "W32USER.SetWindowLongPtrW"]
    pub fn SetWindowLongPtrW(h: u32, i: i32, v: usize) -> usize;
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
    #[link_name = "W32USER.FillRect"]
    pub fn FillRect(hdc: u32, r: *const Rect, br: u32) -> i32;
    #[link_name = "W32USER.GetDC"]
    pub fn GetDC(h: u32) -> u32;
    #[link_name = "W32USER.ReleaseDC"]
    pub fn ReleaseDC(h: u32, hdc: u32) -> i32;
    #[link_name = "W32USER.CreateSolidBrush"]
    pub fn CreateSolidBrush(c: u32) -> u32;
    #[link_name = "W32USER.SelectObject"]
    pub fn SelectObject(hdc: u32, o: u32) -> u32;
    #[link_name = "W32USER.DeleteObject"]
    pub fn DeleteObject(o: u32) -> i32;
    #[link_name = "W32USER.CreateCompatibleDC"]
    pub fn CreateCompatibleDC(hdc: u32) -> u32;
    #[link_name = "W32USER.CreateCompatibleBitmap"]
    pub fn CreateCompatibleBitmap(hdc: u32, w: i32, h: i32) -> u32;
    #[link_name = "W32USER.DeleteDC"]
    pub fn DeleteDC(hdc: u32) -> i32;
    #[link_name = "W32USER.BitBlt"]
    pub fn BitBlt(hdc: u32, x: i32, y: i32, w: i32, h: i32, src: u32, sx: i32, sy: i32, rop: u32) -> i32;
    #[link_name = "W32USER.CreateFontIndirectW"]
    pub fn CreateFontIndirectW(lf: *const u8) -> u32;
    #[link_name = "W32USER.GetObjectW"]
    pub fn GetObjectW(h: u32, n: i32, p: *mut u8) -> i32;
    #[link_name = "W32USER.GetStockObject"]
    pub fn GetStockObject(i: i32) -> u32;
    #[link_name = "W32USER.GetCharWidth32W"]
    pub fn GetCharWidth32W(hdc: u32, first: u32, last: u32, p: *mut i32) -> i32;
    #[link_name = "W32USER.GetTextExtentPoint32W"]
    pub fn GetTextExtentPoint32W(hdc: u32, s: *const u16, n: i32, sz: *mut [i32; 2]) -> i32;
    #[link_name = "W32USER.GetTextMetricsW"]
    pub fn GetTextMetricsW(hdc: u32, tm: *mut [u8; 60]) -> i32;
    #[link_name = "W32USER.TextOutW"]
    pub fn TextOutW(hdc: u32, x: i32, y: i32, s: *const u16, n: i32) -> i32;
    #[link_name = "W32USER.SetBkMode"]
    pub fn SetBkMode(hdc: u32, m: i32) -> i32;
    #[link_name = "W32USER.SetTextColor"]
    pub fn SetTextColor(hdc: u32, c: u32) -> u32;
    #[link_name = "W32USER.GetDeviceCaps"]
    pub fn GetDeviceCaps(hdc: u32, i: i32) -> i32;
    #[link_name = "W32USER.SaveDC"]
    pub fn SaveDC(hdc: u32) -> i32;
    #[link_name = "W32USER.RestoreDC"]
    pub fn RestoreDC(hdc: u32, n: i32) -> i32;
    #[link_name = "W32USER.IntersectClipRect"]
    pub fn IntersectClipRect(hdc: u32, l: i32, t: i32, r: i32, b: i32) -> i32;
    #[link_name = "W32USER.SetFocus"]
    pub fn SetFocus(h: u32) -> u32;
    #[link_name = "W32USER.SetCapture"]
    pub fn SetCapture(h: u32) -> u32;
    #[link_name = "W32USER.ReleaseCapture"]
    pub fn ReleaseCapture() -> i32;
    #[link_name = "W32USER.GetCapture"]
    pub fn GetCapture() -> u32;
    #[link_name = "W32USER.GetKeyState"]
    pub fn GetKeyState(vk: i32) -> i16;
    #[link_name = "W32USER.CreateCaret"]
    pub fn CreateCaret(h: u32, bm: u32, cx: i32, cy: i32) -> i32;
    #[link_name = "W32USER.ShowCaret"]
    pub fn ShowCaret(h: u32) -> i32;
    #[link_name = "W32USER.DestroyCaret"]
    pub fn DestroyCaret() -> i32;
    #[link_name = "W32USER.SetCaretPos"]
    pub fn SetCaretPos(x: i32, y: i32) -> i32;
    #[link_name = "W32USER.SetScrollInfo"]
    pub fn SetScrollInfo(h: u32, bar: i32, si: *const [u32; 7], redraw: i32) -> i32;
    #[link_name = "W32USER.GetScrollInfo"]
    pub fn GetScrollInfo(h: u32, bar: i32, si: *mut [u32; 7]) -> i32;
    #[link_name = "W32USER.ShowScrollBar"]
    pub fn ShowScrollBar(h: u32, bar: i32, show: i32) -> i32;
    #[link_name = "W32USER.SetTimer"]
    pub fn SetTimer(h: u32, id: usize, ms: u32, f: usize) -> usize;
    #[link_name = "W32USER.KillTimer"]
    pub fn KillTimer(h: u32, id: usize) -> i32;
    #[link_name = "W32USER.IsWindowEnabled"]
    pub fn IsWindowEnabled(h: u32) -> i32;
    #[link_name = "W32USER.OpenClipboard"]
    pub fn OpenClipboard(h: u32) -> i32;
    #[link_name = "W32USER.CloseClipboard"]
    pub fn CloseClipboard() -> i32;
    #[link_name = "W32USER.EmptyClipboard"]
    pub fn EmptyClipboard() -> i32;
    #[link_name = "W32USER.SetClipboardData"]
    pub fn SetClipboardData(f: u32, g: usize) -> usize;
    #[link_name = "W32USER.GetClipboardData"]
    pub fn GetClipboardData(f: u32) -> usize;
    #[link_name = "W32USER.IsClipboardFormatAvailable"]
    pub fn IsClipboardFormatAvailable(f: u32) -> i32;
    #[link_name = "W32USER.GetCursorPos"]
    pub fn GetCursorPos(p: *mut [i32; 2]) -> i32;
    #[link_name = "W32USER.ClientToScreen"]
    pub fn ClientToScreen(h: u32, p: *mut [i32; 2]) -> i32;
    #[link_name = "W32KERN.LoadLibraryA"]
    pub fn LoadLibraryA(s: *const u8) -> usize;
    #[link_name = "W32KERN.GetProcAddress"]
    pub fn GetProcAddress(m: usize, s: *const u8) -> usize;
    #[link_name = "W32USER.ScreenToClient"]
    pub fn ScreenToClient(h: u32, p: *mut [i32; 2]) -> i32;
    #[link_name = "W32USER.MessageBeep"]
    pub fn MessageBeep(t: u32) -> i32;
    #[link_name = "W32KERN.GlobalAlloc"]
    pub fn GlobalAlloc(fl: u32, n: usize) -> usize;
    #[link_name = "W32KERN.GlobalLock"]
    pub fn GlobalLock(g: usize) -> usize;
    #[link_name = "W32KERN.GlobalUnlock"]
    pub fn GlobalUnlock(g: usize) -> i32;
    #[link_name = "W32KERN.OutputDebugStringA"]
    pub fn OutputDebugStringA(s: *const u8);
}

#[cfg(target_arch = "x86")]
pub unsafe fn GetWindowLongPtrW(h: u32, i: i32) -> usize {
    unsafe { GetWindowLongW(h, i) as usize }
}

#[cfg(target_arch = "x86")]
pub unsafe fn SetWindowLongPtrW(h: u32, i: i32, v: usize) -> usize {
    unsafe { SetWindowLongW(h, i, v as u32) as usize }
}

/// A PAINTSTRUCT (64 bytes, in Win64 72).
pub type PaintStruct = [usize; crate::at(16, 9)];

#[repr(C)]
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub struct Rect {
    pub l: i32,
    pub t: i32,
    pub r: i32,
    pub b: i32,
}

impl Rect {
    pub fn new(l: i32, t: i32, r: i32, b: i32) -> Rect {
        Rect { l, t, r, b }
    }
}

#[repr(C)]
pub struct WndClass {
    pub style: u32,
    pub proc_: usize,
    pub cls_extra: i32,
    pub wnd_extra: i32,
    pub hinst: usize,
    pub icon: usize,
    pub cursor: usize,
    pub background: usize,
    pub menu: usize,
    pub name: usize,
}

pub fn rd32(p: usize, o: usize) -> u32 {
    unsafe { ((p + o) as *const u32).read_unaligned() }
}

/// A pointer, handle or WPARAM in a structure.
pub fn rdp(p: usize, o: usize) -> usize {
    unsafe { ((p + o) as *const usize).read_unaligned() }
}

pub fn wrp(p: usize, o: usize, v: usize) {
    unsafe { ((p + o) as *mut usize).write_unaligned(v) }
}

pub fn wr32(p: usize, o: usize, v: u32) {
    unsafe { ((p + o) as *mut u32).write_unaligned(v) }
}

pub fn rd16(p: usize, o: usize) -> u16 {
    unsafe { ((p + o) as *const u16).read_unaligned() }
}

pub fn wr16(p: usize, o: usize, v: u16) {
    unsafe { ((p + o) as *mut u16).write_unaligned(v) }
}

pub fn rd8(p: usize, o: usize) -> u8 {
    unsafe { *((p + o) as *const u8) }
}

pub fn wr8(p: usize, o: usize, v: u8) {
    unsafe { *((p + o) as *mut u8) = v }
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

/// A character in code page 1252, if it has one.
pub fn wide_to_ansi_opt(c: u16) -> Option<u8> {
    if c < 0x80 || (0xa0..0x100).contains(&c) {
        return Some(c as u8);
    }
    (0x80..0xa0u8).find(|&b| ansi_to_wide(b) == c)
}

pub fn wide_to_ansi(c: u16) -> u8 {
    wide_to_ansi_opt(c).unwrap_or(b'?')
}

/// A NUL-terminated string at p: UTF-16 if `wide`, else code page 1252.
pub fn read_str(p: usize, wide: bool) -> alloc::vec::Vec<u16> {
    let mut v = alloc::vec::Vec::new();
    if p == 0 {
        return v;
    }
    let mut i = 0;
    loop {
        let c = if wide { rd16(p, 2 * i) } else { ansi_to_wide(rd8(p, i)) };
        if c == 0 {
            break;
        }
        v.push(c);
        i += 1;
    }
    v
}

/// A debug line to the kernel log.
#[allow(dead_code)]
pub fn trace(s: &str) {
    let mut b: alloc::vec::Vec<u8> = alloc::vec::Vec::from(b"w32rich: " as &[u8]);
    b.extend_from_slice(s.as_bytes());
    b.push(0);
    unsafe { OutputDebugStringA(b.as_ptr()) };
}
