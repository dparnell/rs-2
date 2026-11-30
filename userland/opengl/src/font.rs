//! PGL's calls done here rather than in OGL64, with PM's GPI (docs/GPU.md,
//! "PGL"):
//!
//! - pglUseFont and pglUsePMBitmapFont: display lists of a PM font's
//!   glyphs, one `glBitmap` each. GPI draws each glyph white on black in
//!   a memory PS's 24-bit bitmap; its lit pixels become the bitmap, the
//!   glyph's width wide and the font's height high, the baseline at the
//!   raster position and the advance its width. pglUseFont makes the font
//!   from the FATTRS and keeps it under its id, which pglUsePMBitmapFont
//!   takes (0 or an id not seen: the default font).
//! - pglGrabFrontBitmap: the current window's front buffer as a bitmap in
//!   a memory PS (which the program may put on the clipboard, as IBM's
//!   LIBTK does); pglReleaseFrontBitmap ends that PS (not the bitmap).

use crate::exports;

unsafe extern "C" {
    #[link_name = "PMGPI.610"]
    fn DevOpenDC(hab: u32, ty: i32, tok: *const u8, n: i32, dop: *const u32, comp: u32) -> u32;
    #[link_name = "PMGPI.604"]
    fn DevCloseDC(hdc: u32) -> u32;
    #[link_name = "PMGPI.369"]
    fn GpiCreatePS(hab: u32, hdc: u32, size: *const i32, opts: u32) -> u32;
    #[link_name = "PMGPI.379"]
    fn GpiDestroyPS(hps: u32) -> u32;
    #[link_name = "PMGPI.592"]
    fn GpiCreateLogColorTable(hps: u32, opts: u32, fmt: i32, start: i32, n: i32, t: *const i32) -> u32;
    #[link_name = "PMGPI.368"]
    fn GpiCreateLogFont(hps: u32, name: *const u8, lcid: i32, fat: *const u8) -> i32;
    #[link_name = "PMGPI.513"]
    fn GpiSetCharSet(hps: u32, lcid: i32) -> u32;
    #[link_name = "PMGPI.378"]
    fn GpiDeleteSetId(hps: u32, lcid: i32) -> u32;
    #[link_name = "PMGPI.453"]
    fn GpiQueryFontMetrics(hps: u32, n: i32, p: *mut u8) -> u32;
    #[link_name = "PMGPI.492"]
    fn GpiQueryWidthTable(hps: u32, first: i32, n: i32, out: *mut i32) -> u32;
    #[link_name = "PMGPI.598"]
    fn GpiCreateBitmap(hps: u32, hdr: *const u8, opts: u32, init: *const u8, bmi: *const u8) -> u32;
    #[link_name = "PMGPI.371"]
    fn GpiDeleteBitmap(h: u32) -> u32;
    #[link_name = "PMGPI.506"]
    fn GpiSetBitmap(hps: u32, h: u32) -> u32;
    #[link_name = "PMGPI.599"]
    fn GpiQueryBitmapBits(hps: u32, start: i32, n: i32, buf: *mut u8, bmi: *mut u8) -> i32;
    #[link_name = "PMGPI.517"]
    fn GpiSetColor(hps: u32, c: i32) -> u32;
    #[link_name = "PMGPI.404"]
    fn GpiMove(hps: u32, p: *const [i32; 2]) -> u32;
    #[link_name = "PMGPI.356"]
    fn GpiBox(hps: u32, ctl: i32, p: *const [i32; 2], h: i32, v: i32) -> i32;
    #[link_name = "PMGPI.359"]
    fn GpiCharStringAt(hps: u32, p: *const [i32; 2], n: i32, s: *const u8) -> i32;
    #[link_name = "PMWIN.840"]
    fn WinQueryWindowRect(h: u32, r: *mut [i32; 4]) -> u32;
}

/// One of this DLL's GL (or PGL) entry points, as the function it is.
macro_rules! gl {
    ($name:ident, ($($t:ty),*) $(-> $r:ty)?, $($a:expr),*) => {{
        let f: extern "C" fn() = exports::$name;
        let f: extern "C" fn($($t),*) $(-> $r)? = unsafe { core::mem::transmute(f) };
        f($($a),*)
    }};
}

const GL_COMPILE: u32 = 0x1300;
/// The unpacking state glBitmap reads (put back afterwards).
const UNPACK: [u32; 6] = [0x0CF5, 0x0CF1, 0x0CF2, 0x0CF3, 0x0CF4, 0x0CF0];
const UNPACK_WANT: [i32; 6] = [1, 0, 0, 0, 0, 0];
const FATTRS_SIZE: usize = 56;

/// The fonts pglUseFont made: (id, FATTRS).
static mut FONTS: [(i32, [u8; FATTRS_SIZE]); 16] = [(0, [0; FATTRS_SIZE]); 16];

/// A memory DC and PS (RGB colours), or None.
fn memory_ps(hab: u32) -> Option<(u32, u32)> {
    let dc = unsafe { DevOpenDC(hab, 8, c"*".as_ptr().cast(), 0, core::ptr::null(), 0) };
    if dc == 0 {
        return None;
    }
    let size = [0i32, 0];
    let ps = unsafe { GpiCreatePS(hab, dc, size.as_ptr(), 0x0008 | 0x1000 | 0x4000) };
    if ps == 0 {
        unsafe { DevCloseDC(dc) };
        return None;
    }
    unsafe { GpiCreateLogColorTable(ps, 0, 3, 0, 0, core::ptr::null()) };
    Some((dc, ps))
}

fn bitmap_header(w: i32, h: i32) -> [u8; 16] {
    let mut b = [0u8; 16];
    b[0..4].copy_from_slice(&16u32.to_le_bytes());
    b[4..8].copy_from_slice(&(w as u32).to_le_bytes());
    b[8..12].copy_from_slice(&(h as u32).to_le_bytes());
    b[12..14].copy_from_slice(&1u16.to_le_bytes());
    b[14..16].copy_from_slice(&24u16.to_le_bytes());
    b
}

fn alloc(size: usize) -> *mut u8 {
    let mut p: *mut u8 = core::ptr::null_mut();
    if unsafe { os2::DosAllocMem(&mut p, size.max(1) as u32, 0x13) } != 0 {
        return core::ptr::null_mut();
    }
    p
}

/// The glyphs first..first+count of the font `fattrs` (None: the
/// default font) as display lists from `base`.
fn make_lists(hab: u32, fattrs: Option<&[u8; FATTRS_SIZE]>, lcid: i32, first: u32, count: u32, base: u32) -> u32 {
    let Some((dc, ps)) = memory_ps(hab) else { return 0 };
    let id = if fattrs.is_some() { lcid.clamp(1, 254) } else { 0 };
    if let Some(f) = fattrs {
        if unsafe { GpiCreateLogFont(ps, core::ptr::null(), id, f.as_ptr()) } == 0 {
            unsafe {
                GpiDestroyPS(ps);
                DevCloseDC(dc);
            }
            return 0;
        }
        unsafe { GpiSetCharSet(ps, id) };
    }
    let mut fm = [0u8; 208];
    unsafe { GpiQueryFontMetrics(ps, fm.len() as i32, fm.as_mut_ptr()) };
    let l = |o: usize| i32::from_le_bytes([fm[o], fm[o + 1], fm[o + 2], fm[o + 3]]);
    let (descent, maxw, height) = (l(80).max(0), l(104).clamp(1, 256), l(112).clamp(1, 256));
    let hdr = bitmap_header(maxw, height);
    let hbm = unsafe { GpiCreateBitmap(ps, hdr.as_ptr(), 0, core::ptr::null(), core::ptr::null()) };
    let row = (maxw as usize * 3).next_multiple_of(4);
    let pixels = alloc(row * height as usize + (maxw as usize).div_ceil(8) * height as usize);
    let ok = hbm != 0 && !pixels.is_null();
    if ok {
        unsafe { GpiSetBitmap(ps, hbm) };
        let bits = unsafe { pixels.add(row * height as usize) };
        let mut saved = [0i32; 6];
        for (i, &p) in UNPACK.iter().enumerate() {
            gl!(glGetIntegerv, (u32, *mut i32), p, &mut saved[i]);
            gl!(glPixelStorei, (u32, i32), p, UNPACK_WANT[i]);
        }
        for i in 0..count {
            let c = ((first + i) & 0xff) as u8;
            let mut w = 0i32;
            unsafe { GpiQueryWidthTable(ps, c as i32, 1, &mut w) };
            let w = w.clamp(0, maxw);
            unsafe {
                GpiSetColor(ps, 0);
                GpiMove(ps, &[0, 0]);
                GpiBox(ps, 2, &[maxw - 1, height - 1], 0, 0);
                GpiSetColor(ps, 0xffffff);
                GpiCharStringAt(ps, &[0, descent], 1, &c);
            }
            let mut bmi = [0u8; 16 + 8];
            bmi[..16].copy_from_slice(&hdr);
            let got = unsafe { GpiQueryBitmapBits(ps, 0, height, pixels, bmi.as_mut_ptr()) };
            let stride = (w as usize).div_ceil(8);
            for y in 0..height as usize {
                for bx in 0..stride {
                    let mut byte = 0u8;
                    for k in 0..8 {
                        let x = bx * 8 + k;
                        if x < w as usize && got > 0 {
                            let p = unsafe { pixels.add(y * row + x * 3) };
                            if unsafe { *p as u32 + *p.add(1) as u32 + *p.add(2) as u32 } > 3 * 127 {
                                byte |= 0x80 >> k;
                            }
                        }
                    }
                    unsafe { *bits.add(y * stride + bx) = byte };
                }
            }
            gl!(glNewList, (u32, u32), base + i, GL_COMPILE);
            gl!(glBitmap, (i32, i32, f32, f32, f32, f32, *const u8), w, height, 0.0, descent as f32, w as f32, 0.0, bits);
            gl!(glEndList, (),);
        }
        for (i, &p) in UNPACK.iter().enumerate() {
            gl!(glPixelStorei, (u32, i32), p, saved[i]);
        }
        unsafe { GpiSetBitmap(ps, 0) };
    }
    unsafe {
        if hbm != 0 {
            GpiDeleteBitmap(hbm);
        }
        if !pixels.is_null() {
            os2::DosFreeMem(pixels);
        }
        if id != 0 {
            GpiSetCharSet(ps, 0);
            GpiDeleteSetId(ps, id);
        }
        GpiDestroyPS(ps);
        DevCloseDC(dc);
    }
    ok as u32
}

/// pglUseFont(hab, hps, pFattrs, logicalId, first, count, listBase).
pub extern "C" fn use_font(hab: u32, _hps: u32, fattrs: *const u8, lcid: i32, first: u32, count: u32, base: u32) -> u32 {
    if fattrs.is_null() {
        return 0;
    }
    let mut f = [0u8; FATTRS_SIZE];
    unsafe { core::ptr::copy_nonoverlapping(fattrs, f.as_mut_ptr(), FATTRS_SIZE) };
    // Kept under its id for pglUsePMBitmapFont.
    unsafe {
        let fonts = &mut *(&raw mut FONTS);
        let slot = fonts.iter().position(|e| e.0 == lcid).or_else(|| fonts.iter().position(|e| e.0 == 0));
        if let (Some(s), true) = (slot, lcid != 0) {
            fonts[s] = (lcid, f);
        }
    }
    make_lists(hab, Some(&f), lcid, first, count, base)
}

/// pglUsePMBitmapFont(hab, id, first, count, listBase).
pub extern "C" fn use_pm_bitmap_font(hab: u32, id: i32, first: u32, count: u32, base: u32) -> u32 {
    let f = unsafe { (*(&raw const FONTS)).iter().find(|e| id != 0 && e.0 == id).map(|e| e.1) };
    make_lists(hab, f.as_ref(), id, first, count, base)
}

/// The memory DC and PS pglGrabFrontBitmap gave out.
static mut GRABBED: (u32, u32) = (0, 0);

const GL_FRONT: u32 = 0x0404;
const GL_READ_BUFFER: u32 = 0x0C02;
const GL_PACK_ALIGNMENT: u32 = 0x0D05;
const GL_RGBA: u32 = 0x1908;
const GL_UNSIGNED_BYTE: u32 = 0x1401;

/// pglGrabFrontBitmap(hab, phps, phbm).
pub extern "C" fn grab_front_bitmap(hab: u32, phps: *mut u32, phbm: *mut u32) -> u32 {
    let win = gl!(pglGetCurrentWindow, (u32) -> u32, hab);
    let mut r = [0i32; 4];
    if win == 0 || phps.is_null() || phbm.is_null() || unsafe { WinQueryWindowRect(win, &mut r) } == 0 {
        return 0;
    }
    let (w, h) = (r[2] - r[0], r[3] - r[1]);
    if w <= 0 || h <= 0 {
        return 0;
    }
    release_front_bitmap(hab);
    let Some((dc, ps)) = memory_ps(hab) else { return 0 };
    let rgba = alloc(w as usize * h as usize * 4);
    let row = (w as usize * 3).next_multiple_of(4);
    let bgr = alloc(row * h as usize);
    let mut hbm = 0;
    if !rgba.is_null() && !bgr.is_null() {
        let (mut rb, mut pa) = (0i32, 0i32);
        gl!(glGetIntegerv, (u32, *mut i32), GL_READ_BUFFER, &mut rb);
        gl!(glGetIntegerv, (u32, *mut i32), GL_PACK_ALIGNMENT, &mut pa);
        gl!(glReadBuffer, (u32), GL_FRONT);
        gl!(glPixelStorei, (u32, i32), GL_PACK_ALIGNMENT, 4);
        gl!(glReadPixels, (i32, i32, i32, i32, u32, u32, *mut u8), 0, 0, w, h, GL_RGBA, GL_UNSIGNED_BYTE, rgba);
        gl!(glPixelStorei, (u32, i32), GL_PACK_ALIGNMENT, pa);
        gl!(glReadBuffer, (u32), rb as u32);
        // GL's rows go up, as a PM bitmap's do.
        for y in 0..h as usize {
            for x in 0..w as usize {
                unsafe {
                    let s = rgba.add((y * w as usize + x) * 4);
                    let d = bgr.add(y * row + x * 3);
                    *d = *s.add(2);
                    *d.add(1) = *s.add(1);
                    *d.add(2) = *s;
                }
            }
        }
        let hdr = bitmap_header(w, h);
        let mut bmi = [0u8; 24];
        bmi[..16].copy_from_slice(&hdr);
        hbm = unsafe { GpiCreateBitmap(ps, hdr.as_ptr(), 4, bgr, bmi.as_ptr()) };
    }
    unsafe {
        if !rgba.is_null() {
            os2::DosFreeMem(rgba);
        }
        if !bgr.is_null() {
            os2::DosFreeMem(bgr);
        }
    }
    if hbm == 0 {
        unsafe {
            GpiDestroyPS(ps);
            DevCloseDC(dc);
        }
        return 0;
    }
    unsafe {
        GpiSetBitmap(ps, hbm);
        *phps = ps;
        *phbm = hbm;
        GRABBED = (dc, ps);
    }
    1
}

/// pglReleaseFrontBitmap(hab): the PS ends; the bitmap is the program's.
pub extern "C" fn release_front_bitmap(_hab: u32) -> u32 {
    let (dc, ps) = unsafe { core::mem::replace(&mut *(&raw mut GRABBED), (0, 0)) };
    if ps == 0 {
        return 0;
    }
    unsafe {
        GpiSetBitmap(ps, 0);
        GpiDestroyPS(ps);
        DevCloseDC(dc);
    }
    1
}
