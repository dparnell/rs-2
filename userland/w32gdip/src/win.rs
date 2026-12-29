//! The calls of the other DLLs, and a picture in memory GDI can draw on.

use alloc::vec::Vec;


unsafe extern "stdcall" {
    #[link_name = "W32USER.GetDC"]
    pub fn GetDC(h: u32) -> u32;
    #[link_name = "W32USER.ReleaseDC"]
    pub fn ReleaseDC(h: u32, hdc: u32) -> i32;
    #[link_name = "W32USER.CreateCompatibleDC"]
    pub fn CreateCompatibleDC(hdc: u32) -> u32;
    #[link_name = "W32USER.DeleteDC"]
    pub fn DeleteDC(hdc: u32) -> i32;
    #[link_name = "W32USER.SaveDC"]
    pub fn SaveDC(hdc: u32) -> i32;
    #[link_name = "W32USER.RestoreDC"]
    pub fn RestoreDC(hdc: u32, n: i32) -> i32;
    #[link_name = "W32USER.CreateDIBSection"]
    pub fn CreateDIBSection(hdc: u32, bmi: *const u8, usage: u32, bits: *mut usize, sec: u32, off: u32) -> u32;
    #[link_name = "W32USER.SelectObject"]
    pub fn SelectObject(hdc: u32, o: u32) -> u32;
    #[link_name = "W32USER.DeleteObject"]
    pub fn DeleteObject(o: u32) -> i32;
    #[link_name = "W32USER.GetObjectW"]
    pub fn GetObjectW(h: u32, n: i32, p: *mut u8) -> i32;
    #[link_name = "W32USER.GetObjectType"]
    pub fn GetObjectType(h: u32) -> u32;
    #[link_name = "W32USER.GetCurrentObject"]
    pub fn GetCurrentObject(h: u32, ty: u32) -> u32;
    #[link_name = "W32USER.GetDIBits"]
    pub fn GetDIBits(hdc: u32, hbm: u32, start: u32, n: u32, bits: *mut u8, bmi: *mut u8, usage: u32) -> i32;
    #[link_name = "W32USER.BitBlt"]
    pub fn BitBlt(h: u32, x: i32, y: i32, w: i32, hh: i32, src: u32, sx: i32, sy: i32, rop: u32) -> i32;
    #[link_name = "W32USER.GdiAlphaBlend"]
    pub fn GdiAlphaBlend(h: u32, x: i32, y: i32, w: i32, hh: i32, src: u32, sx: i32, sy: i32, sw: i32, sh: i32, bf: u32) -> i32;
    #[link_name = "W32USER.GdiFlush"]
    pub fn GdiFlush() -> i32;
    #[link_name = "W32USER.CreateSolidBrush"]
    pub fn CreateSolidBrush(c: u32) -> u32;
    #[link_name = "W32USER.FillRect"]
    pub fn FillRect(hdc: u32, r: *const [i32; 4], br: u32) -> i32;
    #[link_name = "W32USER.GetClipBox"]
    pub fn GetClipBox(h: u32, r: *mut [i32; 4]) -> i32;
    #[link_name = "W32USER.GetDeviceCaps"]
    pub fn GetDeviceCaps(h: u32, i: i32) -> i32;
    #[link_name = "W32USER.ExtSelectClipRgn"]
    pub fn ExtSelectClipRgn(h: u32, r: u32, mode: i32) -> i32;
    #[link_name = "W32USER.ModifyWorldTransform"]
    pub fn ModifyWorldTransform(h: u32, m: usize, mode: u32) -> i32;
    #[link_name = "W32USER.SetMapMode"]
    pub fn SetMapMode(h: u32, m: i32) -> i32;
    #[link_name = "W32USER.SetWindowOrgEx"]
    pub fn SetWindowOrgEx(h: u32, x: i32, y: i32, p: usize) -> i32;
    #[link_name = "W32USER.SetViewportOrgEx"]
    pub fn SetViewportOrgEx(h: u32, x: i32, y: i32, p: usize) -> i32;
    #[link_name = "W32USER.CreatePalette"]
    pub fn CreatePalette(p: *const u32) -> u32;
    #[link_name = "W32USER.LPtoDP"]
    pub fn LPtoDP(h: u32, p: *mut crate::PointI, n: i32) -> i32;
    #[link_name = "W32USER.CreateRectRgn"]
    pub fn CreateRectRgn(l: i32, t: i32, r: i32, b: i32) -> u32;
    #[link_name = "W32USER.ExtCreateRegion"]
    pub fn ExtCreateRegion(x: usize, size: u32, p: *const u32) -> u32;
    #[link_name = "W32USER.GetRegionData"]
    pub fn GetRegionData(h: u32, size: u32, p: *mut u32) -> u32;
    #[link_name = "W32USER.CreateFontIndirectW"]
    pub fn CreateFontIndirectW(p: *const LogFont) -> u32;
    #[link_name = "W32USER.GetGlyphOutlineW"]
    pub fn GetGlyphOutlineW(h: u32, c: u32, f: u32, gm: *mut [u32; 5], cb: u32, buf: *mut u8, mat: *const [i32; 4]) -> u32;
    #[link_name = "W32USER.GetOutlineTextMetricsW"]
    pub fn GetOutlineTextMetricsW(h: u32, cb: u32, p: *mut u32) -> u32;
    #[link_name = "W32USER.EnumFontFamiliesExW"]
    pub fn EnumFontFamiliesExW(h: u32, lf: *const LogFont, f: usize, lp: usize, fl: u32) -> i32;
    #[link_name = "W32USER.AddFontMemResourceEx"]
    pub fn AddFontMemResourceEx(p: *const u8, n: u32, r: usize, count: *mut u32) -> u32;
    #[link_name = "W32USER.CreateIconIndirect"]
    pub fn CreateIconIndirect(p: *const IconInfo) -> u32;
    #[link_name = "W32USER.GetIconInfo"]
    pub fn GetIconInfo(h: u32, ii: *mut IconInfo) -> i32;
    #[link_name = "W32USER.CreateBitmap"]
    pub fn CreateBitmap(w: i32, h: i32, planes: u32, bpp: u32, bits: *const u8) -> u32;
    #[link_name = "W32USER.LoadBitmapW"]
    pub fn LoadBitmapW(h: usize, name: usize) -> u32;
    #[link_name = "W32USER.CreateEnhMetaFileW"]
    pub fn CreateEnhMetaFileW(href: u32, file: *const u16, frame: *const [i32; 4], desc: *const u16) -> u32;
    #[link_name = "W32USER.CloseEnhMetaFile"]
    pub fn CloseEnhMetaFile(h: u32) -> u32;
    #[link_name = "W32USER.DeleteEnhMetaFile"]
    pub fn DeleteEnhMetaFile(h: u32) -> i32;
    #[link_name = "W32USER.CopyEnhMetaFileW"]
    pub fn CopyEnhMetaFileW(h: u32, file: *const u16) -> u32;
    #[link_name = "W32USER.PlayEnhMetaFile"]
    pub fn PlayEnhMetaFile(hdc: u32, h: u32, r: *const [i32; 4]) -> i32;
    #[link_name = "W32USER.GetEnhMetaFileHeader"]
    pub fn GetEnhMetaFileHeader(h: u32, cb: u32, p: *mut u32) -> u32;
    #[link_name = "W32USER.GetEnhMetaFileBits"]
    pub fn GetEnhMetaFileBits(h: u32, cb: u32, p: *mut u8) -> u32;
    #[link_name = "W32USER.SetEnhMetaFileBits"]
    pub fn SetEnhMetaFileBits(n: u32, p: *const u8) -> u32;
    #[link_name = "W32USER.SetWinMetaFileBits"]
    pub fn SetWinMetaFileBits(n: u32, p: *const u8, hdc: u32, mfp: *const i32) -> u32;
    #[link_name = "W32USER.GetWinMetaFileBits"]
    pub fn GetWinMetaFileBits(h: u32, n: u32, p: *mut u8, mode: i32, hdc: u32) -> u32;
    #[link_name = "W32USER.GetMetaFileBitsEx"]
    pub fn GetMetaFileBitsEx(h: u32, n: u32, p: *mut u8) -> u32;
    #[link_name = "W32USER.DeleteMetaFile"]
    pub fn DeleteMetaFile(h: u32) -> i32;
    #[link_name = "W32SHLW.SHCreateStreamOnFileW"]
    pub fn SHCreateStreamOnFileW(name: *const u16, mode: u32, o: *mut usize) -> u32;
    #[link_name = "W32KERN.CreateFileW"]
    pub fn CreateFileW(name: *const u16, access: u32, share: u32, sa: usize, how: u32, fl: u32, t: u32) -> u32;
    #[link_name = "W32KERN.ReadFile"]
    pub fn ReadFile(h: u32, p: *mut u8, n: u32, got: *mut u32, ov: usize) -> i32;
    #[link_name = "W32KERN.WriteFile"]
    pub fn WriteFile(h: u32, p: *const u8, n: u32, got: *mut u32, ov: usize) -> i32;
    #[link_name = "W32KERN.CloseHandle"]
    pub fn CloseHandle(h: u32) -> i32;
    #[link_name = "W32KERN.OutputDebugStringA"]
    pub fn OutputDebugStringA(s: *const u8);
}

/// ICONINFO.
#[repr(C)]
#[derive(Default)]
pub struct IconInfo {
    pub icon: i32,
    pub x: u32,
    pub y: u32,
    pub mask: usize,
    pub color: usize,
}

pub const SRCCOPY: u32 = 0x00cc_0020;

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct LogFont {
    pub height: i32,
    pub width: i32,
    pub escapement: i32,
    pub orientation: i32,
    pub weight: i32,
    pub italic: u8,
    pub underline: u8,
    pub strikeout: u8,
    pub charset: u8,
    pub other: [u8; 4],
    pub face: [u16; 32],
}

impl LogFont {
    pub fn new(face: &[u16], height: i32, style: u32) -> LogFont {
        let mut f = LogFont {
            height,
            width: 0,
            escapement: 0,
            orientation: 0,
            weight: if style & 1 != 0 { 700 } else { 400 },
            italic: (style & 2 != 0) as u8,
            underline: (style & 4 != 0) as u8,
            strikeout: (style & 8 != 0) as u8,
            charset: 1,
            other: [0; 4],
            face: [0; 32],
        };
        let n = face.len().min(31);
        f.face[..n].copy_from_slice(&face[..n]);
        f
    }
}

/// A memory DC with a 32-bit picture, rows from the top.
pub struct Canvas {
    pub hdc: u32,
    hbm: u32,
    old: u32,
    pub bits: *mut u32,
    pub w: i32,
    pub h: i32,
}

pub fn bmi32(w: i32, h: i32) -> [u32; 10] {
    [40, w as u32, (-h) as u32, 1 | 32 << 16, 0, 0, 0, 0, 0, 0]
}

/// A 32-bit DIB section, rows from the top, and its bits.
pub fn section(w: i32, h: i32) -> Option<(u32, *mut u32)> {
    let mut bits = 0usize;
    let b = unsafe { CreateDIBSection(0, bmi32(w, h).as_ptr() as _, 0, &mut bits, 0, 0) };
    if b == 0 || bits == 0 {
        return None;
    }
    Some((b, bits as *mut u32))
}

impl Canvas {
    pub fn new(w: i32, h: i32) -> Option<Canvas> {
        let (hbm, bits) = section(w.max(1), h.max(1))?;
        unsafe {
            let hdc = CreateCompatibleDC(0);
            if hdc == 0 {
                DeleteObject(hbm);
                return None;
            }
            let old = SelectObject(hdc, hbm);
            Some(Canvas { hdc, hbm, old, bits, w: w.max(1), h: h.max(1) })
        }
    }
    pub fn pixels(&mut self) -> &mut [u32] {
        unsafe {
            GdiFlush();
            core::slice::from_raw_parts_mut(self.bits, (self.w * self.h) as usize)
        }
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.hdc, self.old);
            DeleteDC(self.hdc);
            DeleteObject(self.hbm);
        }
    }
}

/// A GDI region's rectangles; None if it is none.
pub fn rgn_rects(h: u32) -> Option<Vec<[i32; 4]>> {
    unsafe {
        let n = GetRegionData(h, 0, core::ptr::null_mut());
        if n == 0 {
            return None;
        }
        let mut v = alloc::vec![0u32; n as usize / 4 + 1];
        GetRegionData(h, n, v.as_mut_ptr());
        Some(rgn_data(&v))
    }
}

/// RGNDATA's rectangles.
pub fn rgn_data(v: &[u32]) -> Vec<[i32; 4]> {
    if v.len() < 8 {
        return Vec::new();
    }
    v[8..].chunks_exact(4).take(v[2] as usize).map(|r| [r[0] as i32, r[1] as i32, r[2] as i32, r[3] as i32]).collect()
}

/// A GDI region of rectangles.
pub fn make_rgn(r: &[gdip::raster::Box]) -> u32 {
    if r.is_empty() {
        return unsafe { CreateRectRgn(0, 0, 0, 0) };
    }
    let mut v = alloc::vec![32u32, 1, r.len() as u32, r.len() as u32 * 16, 0, 0, 0, 0];
    let mut b = r[0];
    for r in r {
        b = gdip::raster::Box::new(b.x0.min(r.x0), b.y0.min(r.y0), b.x1.max(r.x1), b.y1.max(r.y1));
        v.extend([r.x0 as u32, r.y0 as u32, r.x1 as u32, r.y1 as u32]);
    }
    v[4..8].copy_from_slice(&[b.x0 as u32, b.y0 as u32, b.x1 as u32, b.y1 as u32]);
    unsafe { ExtCreateRegion(0, v.len() as u32 * 4, v.as_ptr()) }
}

pub fn read_file(name: &[u16]) -> Option<Vec<u8>> {
    let mut z = name.to_vec();
    z.push(0);
    unsafe {
        let h = CreateFileW(z.as_ptr(), 0x8000_0000, 1, 0, 3, 0x80, 0);
        if h == u32::MAX {
            return None;
        }
        let mut v = Vec::new();
        loop {
            let at = v.len();
            v.resize(at + (at / 2).clamp(1 << 16, 1 << 22), 0);
            let mut got = 0u32;
            let ok = ReadFile(h, v.as_mut_ptr().add(at), (v.len() - at) as u32, &mut got, 0);
            v.truncate(at + got as usize);
            if ok == 0 || got == 0 {
                break;
            }
        }
        CloseHandle(h);
        Some(v)
    }
}

pub fn write_file(name: &[u16], b: &[u8]) -> bool {
    let mut z = name.to_vec();
    z.push(0);
    unsafe {
        let h = CreateFileW(z.as_ptr(), 0x4000_0000, 0, 0, 2, 0x80, 0);
        if h == u32::MAX {
            return false;
        }
        let mut n = 0u32;
        let ok = WriteFile(h, b.as_ptr(), b.len() as u32, &mut n, 0);
        CloseHandle(h);
        ok != 0 && n as usize == b.len()
    }
}

/// Method `slot` of a COM object (IStream's) with three arguments.
pub fn stream(o: usize, slot: usize, a: [usize; 3]) -> u32 {
    unsafe {
        let f = *(*(o as *const *const usize)).add(slot);
        let f: extern "stdcall" fn(usize, usize, usize, usize) -> u32 = core::mem::transmute(f);
        f(o, a[0], a[1], a[2])
    }
}

/// What a stream has from its start: GDI+ reads pictures from where the
/// stream is, so programs have rewound it.
pub fn read_stream(o: usize) -> Vec<u8> {
    let mut v: Vec<u8> = Vec::new();
    loop {
        let at = v.len();
        let want = (at / 2).clamp(1 << 14, 1 << 20);
        v.resize(at + want, 0);
        let mut got = 0u32;
        let r = stream(o, 3, [unsafe { v.as_mut_ptr().add(at) } as usize, want, &mut got as *mut u32 as usize]);
        v.truncate(at + (got as usize).min(want));
        if r & 0x8000_0000 != 0 || got == 0 {
            return v;
        }
    }
}

pub fn write_stream(o: usize, b: &[u8]) -> bool {
    let mut n = 0u32;
    let r = stream(o, 4, [b.as_ptr() as usize, b.len(), &mut n as *mut u32 as usize]);
    r & 0x8000_0000 == 0
}

/// SET W32GDIP=1: what was asked for that is not here.
pub fn trace(a: core::fmt::Arguments) {
    let mut p: *const u8 = core::ptr::null();
    if unsafe { os2::DosScanEnv(c"W32GDIP".as_ptr() as _, &mut p) } == 0 {
        let s = alloc::format!("gdi+: {a}\0");
        unsafe { OutputDebugStringA(s.as_ptr()) };
    }
}
