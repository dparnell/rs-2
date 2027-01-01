//! GDI32's entry points, on gdi.rs, bitmap.rs, region.rs and draw.rs
//! (WIN16's GDI): 32-bit coordinates and structures, A and W text.
//!
//! DIB sections (CreateDIBSection) are bitmaps whose bits the program
//! writes directly: a PM bitmap and the program's buffer, kept in step
//! around each call that uses one (the buffer goes into the PM bitmap
//! before a call reads the bitmap, and comes back after a call drew into
//! it). PM's bitmaps are bottom-up with 1, 4, 8 or 24 bits per pel:
//! top-down DIBs and 16 and 32 bits per pel (BI_RGB and BI_BITFIELDS)
//! are converted on the way.

use alloc::vec::Vec;

use crate::bitmap::{self, display_bits, new_bitmap};
use crate::gdi::{self, dc, obj, Font, Obj, Pat, DcKind, OBJ_BASE, OPAQUE, TRANSPARENT};
use crate::pm::*;
use crate::region;
use crate::{read_rect, wide_str, write_point, write_rect, Global};

const CBM_INIT: u32 = 4;

/// Text arguments: `n` characters (-1: NUL-terminated) of an A or W
/// string, in the process code page.
pub fn text_arg(p: usize, n: i32, wide: bool) -> Vec<u8> {
    if p == 0 {
        return Vec::new();
    }
    if wide {
        let w = if n < 0 { unsafe { crate::wstr(p as *const u16) } } else { unsafe { core::slice::from_raw_parts(p as *const u16, n as usize) } };
        crate::narrow(w)
    } else if n < 0 {
        unsafe { crate::cstr(p as *const u8) }.to_vec()
    } else {
        unsafe { core::slice::from_raw_parts(p as *const u8, n as usize) }.to_vec()
    }
}

/// A W function's text for a DC: the bytes, and the characters the code
/// page lacks (the bytes have their nearest).
fn wide_arg(h: u32, p: usize, n: i32) -> (Vec<u8>, Vec<gdi::Beyond>) {
    if p == 0 || n <= 0 {
        return (Vec::new(), Vec::new());
    }
    let w = unsafe { core::slice::from_raw_parts(p as *const u16, n as usize) };
    let mut ex = Vec::new();
    let t = w.iter().enumerate().map(|(i, &c)| {
        let (b, near) = gdi::wide_char(h16(h), c);
        if near {
            ex.push((i, c));
        }
        b
    });
    (t.collect(), ex)
}

fn h16(h: u32) -> u16 {
    if h > 0xffff { 0 } else { h as u16 }
}

// ---- DIB sections ----

pub struct Section {
    h: u16,
    /// The program's bits.
    bits: usize,
    /// The view of the program's file mapping they are in, or 0: memory of
    /// their own.
    view: usize,
    /// The BITMAPINFO it was made with (header and colours).
    bmi: Vec<u8>,
    w: i32,
    /// Negative: top-down.
    height: i32,
    bpp: u16,
    size: usize,
}

static SECTIONS: Global<Vec<Section>> = Global::new(Vec::new());

pub fn section(h: u16) -> Option<&'static Section> {
    SECTIONS.get().iter().find(|s| s.h == h)
}

/// The DIB section a memory DC has selected.
fn dc_section(hdc: u16) -> Option<u16> {
    let d = dc(hdc)?;
    (d.kind == DcKind::Memory && d.bitmap != 0).then_some(d.bitmap).filter(|&b| section(b).is_some())
}

/// The program's bits into the PM bitmap.
pub fn upload(h: u16) {
    let Some(s) = section(h) else { return };
    let (hdr, bits) = normalize_dib(0, s.bmi.as_ptr(), s.bits as *const u8, 0, s.height.abs());
    bitmap::with_ps(h, |hps, _| unsafe { GpiSetBitmapBits(hps, 0, s.height.abs(), bits.as_ptr(), hdr.as_ptr()) });
}

/// The PM bitmap's bits into the program's buffer.
fn download(h: u16) {
    let Some(s) = section(h) else { return };
    if s.bpp != 32 {
        read_dib(h, s.bmi.as_ptr(), s.bits as *mut u8, 0, s.height.abs());
        return;
    }
    // PM keeps no alpha: a pel whose colour is as it was keeps its own.
    // (Selecting a bitmap and deselecting it must not change it: Delphi
    // does so before it multiplies the colours by the alpha.)
    let bits = unsafe { core::slice::from_raw_parts_mut(s.bits as *mut u32, s.size / 4) };
    let was = bits.to_vec();
    read_dib(h, s.bmi.as_ptr(), s.bits as *mut u8, 0, s.height.abs());
    let m = masks(s.bmi.as_ptr(), 32, dib_fields(s.bmi.as_ptr()).3);
    let all = m[0] | m[1] | m[2];
    for (b, w) in bits.iter_mut().zip(was) {
        if (*b ^ w) & all == 0 {
            *b = w;
        }
    }
}

/// Run a call that draws on a DC (and reads from `src`), keeping DIB
/// sections in step.
pub fn drawing<R>(hdc: u16, src: u16, f: impl FnOnce() -> R) -> R {
    let ds = dc_section(hdc);
    if let Some(b) = ds {
        upload(b);
    }
    if src != hdc {
        if let Some(b) = dc_section(src) {
            upload(b);
        }
    }
    let r = f();
    // A ROP2 other than R2_COPYPEN applies to this call's lines only (the
    // PS's line mix goes back to overpaint for what draws on it next).
    if let Some(d) = dc(hdc).filter(|d| d.s.rop2 != 13) {
        gdi::reset_line_mix(d);
    }
    if let Some(b) = ds {
        download(b);
    }
    r
}

fn l32(p: *const u8, o: usize) -> u32 {
    unsafe { (p.add(o) as *const u32).read_unaligned() }
}

fn w16(p: *const u8, o: usize) -> u16 {
    unsafe { (p.add(o) as *const u16).read_unaligned() }
}

/// A DIB's (width, height (negative: top-down), bits per pel,
/// compression).
fn dib_fields(bmi: *const u8) -> (i32, i32, u16, u32) {
    if l32(bmi, 0) == 12 {
        (w16(bmi, 4) as i32, w16(bmi, 6) as i32, w16(bmi, 10), 0)
    } else {
        (l32(bmi, 4) as i32, l32(bmi, 8) as i32, w16(bmi, 14), l32(bmi, 16))
    }
}

/// The colour masks of a 16 or 32 bit DIB (BI_BITFIELDS: after a 40
/// byte header, or in a V4/V5 header; BI_RGB: 5-5-5 or 8-8-8).
fn masks(bmi: *const u8, bpp: u16, comp: u32) -> [u32; 3] {
    if comp == 3 {
        let o = if l32(bmi, 0) >= 52 { 40 } else { l32(bmi, 0) as usize };
        return [l32(bmi, o), l32(bmi, o + 4), l32(bmi, o + 8)];
    }
    if bpp == 16 { [0x7c00, 0x03e0, 0x001f] } else { [0xff_0000, 0xff00, 0xff] }
}

/// A channel of a pel by its mask, scaled to 8 bits.
fn channel(v: u32, m: u32) -> u8 {
    if m == 0 {
        return 0;
    }
    let shift = m.trailing_zeros();
    let bits = (m >> shift).count_ones();
    let c = (v & m) >> shift;
    if bits >= 8 { (c >> (bits - 8)) as u8 } else { ((c << (8 - bits)) | (c >> (2 * bits).saturating_sub(8).min(31))) as u8 }
}

/// A DIB as PM takes it: a 40-byte header (with colours for 8 bits or
/// fewer, DIB_PAL_COLORS indexes looked up in the DC's palette), rows
/// bottom-up, 1, 4, 8 or 24 bits per pel. `scans` rows of the bits.
pub fn normalize_dib(hdc: u16, bmi: *const u8, bits: *const u8, usage: u16, scans: i32) -> (Vec<u8>, Vec<u8>) {
    let (w, h, bpp, comp) = dib_fields(bmi);
    let scans = scans.max(0) as usize;
    let mut hdr = bitmap::dib_info(hdc, bmi, usage);
    let cb = l32(bmi, 0) as usize;
    // RLE: as it is.
    if comp == 1 || comp == 2 {
        let n = if cb >= 24 { l32(bmi, 20) as usize } else { 0 };
        let b = if bits.is_null() || n == 0 { Vec::new() } else { unsafe { core::slice::from_raw_parts(bits, n) }.to_vec() };
        return (hdr, b);
    }
    let w = w.max(0) as usize;
    let stride = (w * bpp as usize).div_ceil(32) * 4;
    let src = |y: usize| -> &[u8] {
        if bits.is_null() {
            return &[];
        }
        // Row y counted from the bottom.
        let row = if h < 0 { scans - 1 - y } else { y };
        unsafe { core::slice::from_raw_parts(bits.add(row * stride), stride) }
    };
    if matches!(bpp, 1 | 4 | 8 | 24) && cb != 12 {
        let mut out = Vec::with_capacity(stride * scans);
        for y in 0..scans {
            out.extend_from_slice(src(y));
        }
        // A plain 40-byte header, bottom-up.
        let n = bitmap::dib_header(bmi, usage).1;
        let mut nh = Vec::with_capacity(40 + 4 * n);
        nh.extend_from_slice(&hdr[..40.min(hdr.len())]);
        nh.resize(40, 0);
        nh[0..4].copy_from_slice(&40u32.to_le_bytes());
        nh[8..12].copy_from_slice(&(scans as u32).to_le_bytes());
        nh[16..20].copy_from_slice(&0u32.to_le_bytes());
        nh.extend_from_slice(&hdr[cb.min(hdr.len())..]);
        return (nh, out);
    }
    if cb == 12 {
        return (hdr, (0..scans).flat_map(|y| src(y).to_vec()).collect());
    }
    // 16 and 32 bits per pel: to 24.
    let m = masks(bmi, bpp, comp);
    let ostride = (w * 3).div_ceil(4) * 4;
    let mut out = alloc::vec![0u8; ostride * scans];
    for y in 0..scans {
        let r = src(y);
        if r.is_empty() {
            break;
        }
        for x in 0..w {
            let v = if bpp == 16 { u16::from_le_bytes([r[2 * x], r[2 * x + 1]]) as u32 } else { u32::from_le_bytes([r[4 * x], r[4 * x + 1], r[4 * x + 2], r[4 * x + 3]]) };
            let o = y * ostride + 3 * x;
            out[o] = channel(v, m[2]);
            out[o + 1] = channel(v, m[1]);
            out[o + 2] = channel(v, m[0]);
        }
    }
    hdr.truncate(40);
    hdr[8..12].copy_from_slice(&(scans as u32).to_le_bytes());
    hdr[14..16].copy_from_slice(&24u16.to_le_bytes());
    hdr[16..20].copy_from_slice(&0u32.to_le_bytes());
    (hdr, out)
}

/// GetDIBits into a DIB of any format: the PM bitmap's rows (24 bits
/// for 16 and 32 bit DIBs), converted and turned around as the header
/// asks. The rows copied.
fn read_dib(h: u16, bmi: *const u8, bits: *mut u8, start: i32, scans: i32) -> i32 {
    let Some((_, bw, bh, _)) = bitmap::bitmap_of(h) else { return 0 };
    let (w, dh, bpp, comp) = dib_fields(bmi);
    let w = (w.max(0) as usize).min(bw as usize).max(1);
    let scans = scans.clamp(0, bh - start.max(0));
    if bits.is_null() || scans <= 0 {
        return 0;
    }
    let cb = l32(bmi, 0) as usize;
    let direct = matches!(bpp, 1 | 4 | 8 | 24);
    let qbpp = if direct { bpp } else { 24 };
    let qstride = (bw as usize * qbpp as usize).div_ceil(32) * 4;
    let mut buf = alloc::vec![0u8; qstride * scans as usize];
    let n = bitmap::dib_header(bmi, 0).1;
    let mut q = Vec::with_capacity(40 + 4 * n);
    q.extend_from_slice(unsafe { core::slice::from_raw_parts(bmi, 40.min(cb)) });
    q.resize(40, 0);
    q[0..4].copy_from_slice(&40u32.to_le_bytes());
    q[4..8].copy_from_slice(&(bw as u32).to_le_bytes());
    q[8..12].copy_from_slice(&(scans as u32).to_le_bytes());
    q[14..16].copy_from_slice(&qbpp.to_le_bytes());
    q[16..20].copy_from_slice(&0u32.to_le_bytes());
    if direct && bpp <= 8 {
        q.extend_from_slice(unsafe { core::slice::from_raw_parts(bmi.add(cb), 4 * n) });
    }
    let got = bitmap::with_ps(h, |hps, _| unsafe { GpiQueryBitmapBits(hps, start, scans, buf.as_mut_ptr(), q.as_mut_ptr()) }).unwrap_or(0).max(0) as usize;
    // PM gives the colour table of 1, 4 and 8-bit bits: the caller's.
    if direct && bpp <= 8 && q.len() >= 40 + 4 * n {
        // PM's light grey of 16 colours is 0xcccccc, Windows' 0xc0c0c0:
        // Access knows the pels it takes as transparent by it.
        if bpp == 4 && n == 16 && q[68..71] == [0xcc; 3] {
            q[68..71].fill(0xc0);
        }
        unsafe { core::ptr::copy_nonoverlapping(q.as_ptr().add(40), bmi.add(cb) as *mut u8, 4 * n) };
    }
    let dstride = (w * bpp as usize).div_ceil(32) * 4;
    let total = dh.unsigned_abs() as usize;
    let m = masks(bmi, bpp, comp);
    let pack = |v: u8, mask: u32| -> u32 {
        if mask == 0 {
            return 0;
        }
        let shift = mask.trailing_zeros();
        let bits = (mask >> shift).count_ones();
        let c = if bits >= 8 { (v as u32) << (bits - 8) } else { v as u32 >> (8 - bits) };
        c << shift & mask
    };
    for y in 0..got {
        // The buffer holds the scans asked for, from `start` up (a top-down
        // DIB's from its top down).
        let drow = if dh < 0 { (got).saturating_sub(1 + y) } else { y };
        let _ = total;
        let s = &buf[y * qstride..(y + 1) * qstride];
        let d = unsafe { core::slice::from_raw_parts_mut(bits.add(drow * dstride), dstride) };
        if direct {
            let k = dstride.min(qstride);
            d[..k].copy_from_slice(&s[..k]);
            continue;
        }
        for x in 0..w {
            let (b, g, r) = (s[3 * x], s[3 * x + 1], s[3 * x + 2]);
            let v = pack(r, m[0]) | pack(g, m[1]) | pack(b, m[2]);
            if bpp == 16 {
                d[2 * x..2 * x + 2].copy_from_slice(&(v as u16).to_le_bytes());
            } else {
                d[4 * x..4 * x + 4].copy_from_slice(&v.to_le_bytes());
            }
        }
    }
    got as i32
}

/// Scans between a 32-bit DIB section and 32-bit bits of the same size and
/// masks: as they are, the high byte (alpha), which PM's bitmaps do not
/// have, too. None: the two are not alike. `bits` holds the scans from
/// `start` on.
fn copy_dib32(h: u16, bmi: *const u8, bits: *mut u8, start: i32, scans: i32, to_section: bool) -> Option<i32> {
    let s = section(h).filter(|s| s.bpp == 32)?;
    let (w, dh, bpp, comp) = dib_fields(bmi);
    let scomp = dib_fields(s.bmi.as_ptr()).3;
    if bpp != 32 || w != s.w || !matches!(comp, 0 | 3) || !matches!(scomp, 0 | 3) || l32(bmi, 0) < 40 || masks(bmi, 32, comp) != masks(s.bmi.as_ptr(), 32, scomp) {
        return None;
    }
    let sh = s.height.abs();
    let start = start.max(0);
    let n = scans.clamp(0, (sh - start).max(0));
    let stride = w as usize * 4;
    for y in 0..n {
        let srow = if s.height < 0 { sh - 1 - (start + y) } else { start + y };
        let drow = if dh < 0 { n - 1 - y } else { y };
        let (a, b) = ((s.bits + srow as usize * stride) as *mut u8, unsafe { bits.add(drow as usize * stride) });
        unsafe { if to_section { core::ptr::copy(b, a, stride) } else { core::ptr::copy(a, b, stride) } };
    }
    Some(n)
}

/// CreateDIBSection(hdc, bmi, usage, ppvBits, hSection, offset): the bits
/// are the program's file mapping's from `offset` on, if it gives one
/// (Chromium's processes hand each other the pages they have drawn so).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateDIBSection(hdc: u32, bmi: *const u8, usage: u32, ppv: *mut usize, section: u32, offset: u32) -> usize {
    if bmi.is_null() {
        return 0;
    }
    let (w, h, bpp, _) = dib_fields(bmi);
    if w <= 0 || h == 0 || !matches!(bpp, 1 | 4 | 8 | 16 | 24 | 32) {
        return crate::fail(87, 0);
    }
    let stride = (w as usize * bpp as usize).div_ceil(32) * 4;
    let size = stride * h.unsigned_abs() as usize;
    let (mut p, mut view): (*mut u8, usize) = (core::ptr::null_mut(), 0);
    if section != 0 {
        // (A view starts at a multiple of 64 KB. FILE_MAP_WRITE.)
        let skip = offset & 0xffff;
        view = if offset % 4 == 0 { crate::kern::map_view(section, 2, 0, offset - skip, size + skip as usize) } else { 0 };
        if view == 0 {
            return crate::fail(87, 0);
        }
        p = (view + skip as usize) as *mut u8;
    } else if unsafe { os2::DosAllocMem(&mut p, size.max(1) as u32, os2::PAG_READ | os2::PAG_WRITE | os2::PAG_COMMIT) } != 0 {
        return crate::fail(8, 0);
    }
    let b = new_bitmap(w, h.abs(), if bpp == 1 { 1 } else { 24 });
    if b == 0 {
        free_bits(p as usize, view);
        return crate::fail(8, 0);
    }
    // The header and colours as given (DIB_PAL_COLORS: looked up now).
    let (len, _) = bitmap::dib_header(bmi, usage as u16);
    let mut info = bitmap::dib_info(h16(hdc), bmi, usage as u16);
    if l32(bmi, 16) == 3 && l32(bmi, 0) == 40 {
        info.extend_from_slice(unsafe { core::slice::from_raw_parts(bmi.add(40), 12) });
    }
    let _ = len;
    SECTIONS.get().push(Section { h: b, bits: p as usize, view, bmi: info, w, height: h, bpp, size });
    upload(b);
    if !ppv.is_null() {
        unsafe { *ppv = p as usize };
    }
    crate::handle(b as u32)
}

fn free_bits(bits: usize, view: usize) {
    if view != 0 {
        crate::kern::unmap_view(view);
    } else {
        unsafe { os2::DosFreeMem(bits as *mut u8) };
    }
}

/// A DIB section's bitmap is deleted: its bits go.
fn section_deleted(h: u16) {
    let v = SECTIONS.get();
    if let Some(i) = v.iter().position(|s| s.h == h) {
        let s = v.remove(i);
        free_bits(s.bits, s.view);
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdiFlush() -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdiSetBatchLimit(_n: u32) -> u32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdiGetBatchLimit() -> u32 {
    1
}

// ---- DC attributes ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetBkColor(h: u32, c: u32) -> u32 {
    crate::emf::set_bk_color(h16(h), c);
    if dc(h16(h)).is_none() {
        return 0xffff_ffff;
    }
    gdi::set_bk_color(h16(h), c)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetTextColor(h: u32, c: u32) -> u32 {
    crate::emf::set_text_color(h16(h), c);
    if dc(h16(h)).is_none() {
        return 0xffff_ffff;
    }
    gdi::set_text_color(h16(h), c)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetBkColor(h: u32) -> u32 {
    gdi::bk_color(h16(h))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetTextColor(h: u32) -> u32 {
    gdi::text_color(h16(h))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetBkMode(h: u32, m: u32) -> u32 {
    crate::emf::set_bk_mode(h16(h), m as i32);
    if m != OPAQUE as u32 && m != TRANSPARENT as u32 {
        return 0;
    }
    gdi::set_bk_mode(h16(h), m as u16) as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetBkMode(h: u32) -> u32 {
    dc(h16(h)).map_or(0, |d| d.s.bk_mode as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetROP2(h: u32, r: u32) -> u32 {
    crate::emf::set_rop2(h16(h), r as i32);
    dc(h16(h)).map_or(0, |d| core::mem::replace(&mut d.s.rop2, r as u16) as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetROP2(h: u32) -> u32 {
    dc(h16(h)).map_or(0, |d| d.s.rop2 as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetTextAlign(h: u32, a: u32) -> u32 {
    crate::emf::set_text_align(h16(h), a);
    dc(h16(h)).map_or(0xffff_ffff, |d| core::mem::replace(&mut d.s.align, a as u16) as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetTextAlign(h: u32) -> u32 {
    dc(h16(h)).map_or(0xffff_ffff, |d| d.s.align as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetStretchBltMode(h: u32, m: u32) -> u32 {
    crate::emf::set_stretch_mode(h16(h), m as i32);
    gdi::set_stretch_mode(h16(h), m as u16) as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetStretchBltMode(h: u32) -> u32 {
    gdi::stretch_mode(h16(h)) as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetPolyFillMode(h: u32, m: u32) -> u32 {
    crate::emf::set_poly_fill_mode(h16(h), m as i32);
    gdi::set_poly_fill_mode(h16(h), m as u16) as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPolyFillMode(h: u32) -> u32 {
    gdi::poly_fill_mode(h16(h)) as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetTextCharacterExtra(_h: u32, _n: i32) -> i32 {
    if crate::tracing() { trace(format_args!("W32 SetTextCharacterExtra {_h:#x} {_n}")); }
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetTextCharacterExtra(_h: u32) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetTextJustification(_h: u32, _e: i32, _b: i32) -> i32 {
    if crate::tracing() { trace(format_args!("W32 SetTextJustification {_h:#x} {_e} {_b}")); }
    1
}

/// SetGraphicsMode: GM_COMPATIBLE (1); GM_ADVANCED (2) is accepted, but
/// there are no world transforms.
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetGraphicsMode(_h: u32, m: i32) -> i32 {
    if m == 1 || m == 2 { 1 } else { 0 }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetGraphicsMode(_h: u32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetWorldTransform(_h: u32, _x: usize) -> i32 {
    crate::fail(120, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ModifyWorldTransform(_h: u32, _x: usize, _m: u32) -> i32 {
    crate::fail(120, 0)
}

/// GetWorldTransform: the identity.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetWorldTransform(_h: u32, x: *mut f32) -> i32 {
    if !x.is_null() {
        for (i, v) in [1.0f32, 0.0, 0.0, 1.0, 0.0, 0.0].iter().enumerate() {
            unsafe { x.add(i).write_unaligned(*v) };
        }
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetLayout(_h: u32, _l: u32) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetLayout(_h: u32) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetBrushOrgEx(_h: u32, _x: i32, _y: i32, old: usize) -> i32 {
    write_point(old, (0, 0));
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetBrushOrgEx(_h: u32, p: usize) -> i32 {
    write_point(p, (0, 0));
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetMapperFlags(_h: u32, _f: u32) -> u32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetICMMode(_h: u32, _m: i32) -> i32 {
    1
}


// ---- Mapping ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetMapMode(h: u32, m: i32) -> i32 {
    crate::emf::set_map_mode(h16(h), m);
    if crate::tracing() {
        trace(format_args!("W32 SetMapMode {h:#x} {m}"));
    }
    let Some(d) = dc(h16(h)) else { return 0 };
    if !(1..=8).contains(&m) {
        return 0;
    }
    let m = m as u16;
    let old = core::mem::replace(&mut d.s.map, m);
    let dpi = if d.kind == DcKind::Printer { 300 } else { 96 };
    if let Some((w, v)) = gdi::fixed_extents(m, dpi) {
        d.s.wext = w;
        d.s.vext = v;
    } else if m == gdi::MM_TEXT || (old != gdi::MM_ISOTROPIC && old != gdi::MM_ANISOTROPIC) {
        d.s.wext = (1, 1);
        d.s.vext = (1, 1);
    }
    old as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetMapMode(h: u32) -> i32 {
    dc(h16(h)).map_or(0, |d| d.s.map as i32)
}

/// Set one of the window/viewport origins/extents (0 window origin, 1
/// window extent, 2 viewport origin, 3 viewport extent).
fn set_mapping(h: u32, which: u32, x: i32, y: i32, old: usize) -> i32 {
    crate::emf::simple(h16(h), [10, 9, 12, 11][(which as usize).min(3)], &[x, y]);
    if crate::tracing() {
        trace(format_args!("W32 SetMapping {h:#x} {} {x},{y}", ["window org", "window ext", "viewport org", "viewport ext"][which.min(3) as usize]));
    }
    let Some(d) = dc(h16(h)) else { return 0 };
    let fixed_ext = which % 2 == 1 && d.s.map != gdi::MM_ISOTROPIC && d.s.map != gdi::MM_ANISOTROPIC;
    let slot = match which {
        0 => &mut d.s.worg,
        1 => &mut d.s.wext,
        2 => &mut d.s.vorg,
        _ => &mut d.s.vext,
    };
    write_point(old, *slot);
    if !fixed_ext && !(which % 2 == 1 && (x == 0 || y == 0)) {
        *slot = (x, y);
    }
    if d.s.map == gdi::MM_ISOTROPIC && which % 2 == 1 {
        gdi::isotropic(d);
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetWindowOrgEx(h: u32, x: i32, y: i32, old: usize) -> i32 {
    set_mapping(h, 0, x, y, old)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetWindowExtEx(h: u32, x: i32, y: i32, old: usize) -> i32 {
    set_mapping(h, 1, x, y, old)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetViewportOrgEx(h: u32, x: i32, y: i32, old: usize) -> i32 {
    set_mapping(h, 2, x, y, old)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetViewportExtEx(h: u32, x: i32, y: i32, old: usize) -> i32 {
    set_mapping(h, 3, x, y, old)
}

fn offset_org(h: u32, window: bool, dx: i32, dy: i32, old: usize) -> i32 {
    let Some(d) = dc(h16(h)) else { return 0 };
    let slot = if window { &mut d.s.worg } else { &mut d.s.vorg };
    write_point(old, *slot);
    *slot = (slot.0 + dx, slot.1 + dy);
    let o = *slot;
    // Recorded as the new origin, as Windows does.
    crate::emf::simple(h16(h), if window { 10 } else { 12 }, &[o.0, o.1]);
    if crate::tracing() {
        trace(format_args!("W32 OffsetOrg {h:#x} window {window} {dx},{dy} -> {o:?}"));
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OffsetWindowOrgEx(h: u32, x: i32, y: i32, old: usize) -> i32 {
    offset_org(h, true, x, y, old)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OffsetViewportOrgEx(h: u32, x: i32, y: i32, old: usize) -> i32 {
    offset_org(h, false, x, y, old)
}

fn scale_ext(h: u32, window: bool, xn: i32, xd: i32, yn: i32, yd: i32, old: usize) -> i32 {
    let Some(d) = dc(h16(h)) else { return 0 };
    let aniso = d.s.map == gdi::MM_ISOTROPIC || d.s.map == gdi::MM_ANISOTROPIC;
    let slot = if window { &mut d.s.wext } else { &mut d.s.vext };
    let o = *slot;
    write_point(old, o);
    if aniso && xd != 0 && yd != 0 {
        *slot = (o.0 * xn / xd, o.1 * yn / yd);
        let e = *slot;
        crate::emf::simple(h16(h), if window { 9 } else { 11 }, &[e.0, e.1]);
        if d.s.map == gdi::MM_ISOTROPIC {
            gdi::isotropic(d);
        }
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ScaleWindowExtEx(h: u32, xn: i32, xd: i32, yn: i32, yd: i32, old: usize) -> i32 {
    scale_ext(h, true, xn, xd, yn, yd, old)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ScaleViewportExtEx(h: u32, xn: i32, xd: i32, yn: i32, yd: i32, old: usize) -> i32 {
    scale_ext(h, false, xn, xd, yn, yd, old)
}

fn get_mapping(h: u32, which: u32, p: usize) -> i32 {
    let Some(d) = dc(h16(h)) else { return 0 };
    write_point(p, match which {
        0 => d.s.worg,
        1 => d.s.wext,
        2 => d.s.vorg,
        _ => d.s.vext,
    });
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetWindowOrgEx(h: u32, p: usize) -> i32 {
    get_mapping(h, 0, p)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetWindowExtEx(h: u32, p: usize) -> i32 {
    get_mapping(h, 1, p)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetViewportOrgEx(h: u32, p: usize) -> i32 {
    get_mapping(h, 2, p)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetViewportExtEx(h: u32, p: usize) -> i32 {
    get_mapping(h, 3, p)
}

fn convert_points(h: u32, p: usize, n: i32, to_log: bool) -> i32 {
    let Some(d) = dc(h16(h)) else { return 0 };
    for i in 0..n.max(0) as u32 {
        let Some((x, y)) = crate::read_point(p + (8 * i) as usize) else { break };
        write_point(p + (8 * i) as usize, if to_log { gdi::to_log(d, x, y) } else { gdi::to_dev(d, x, y) });
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DPtoLP(h: u32, p: usize, n: i32) -> i32 {
    convert_points(h, p, n, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LPtoDP(h: u32, p: usize, n: i32) -> i32 {
    convert_points(h, p, n, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetDCOrgEx(h: u32, p: usize) -> i32 {
    match gdi::dc_origin(h16(h)) {
        Some(o) => {
            write_point(p, o);
            1
        }
        None => 0,
    }
}

// ---- Lines and shapes ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn MoveToEx(h: u32, x: i32, y: i32, old: usize) -> i32 {
    crate::emf::move_to(h16(h), x, y);
    let Some(d) = dc(h16(h)) else { return 0 };
    let o = core::mem::replace(&mut d.s.pos, (x, y));
    crate::path::move_to(h16(h), (x, y));
    write_point(old, o);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCurrentPositionEx(h: u32, p: usize) -> i32 {
    let Some(d) = dc(h16(h)) else { return 0 };
    write_point(p, d.s.pos);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LineTo(h: u32, x: i32, y: i32) -> i32 {
    if crate::tracing() {
        trace(format_args!("W32 LineTo {h:#x} {:?} -> {x},{y} pen {:?}", dc(h16(h)).map(|d| d.s.pos), dc(h16(h)).map(|d| (gdi::pen_color(d), d.s.rop2))));
    }
    crate::emf::line_to(h16(h), x, y);
    let hdc = h16(h);
    if crate::path::lines_to(hdc, &[(x, y)]) {
        return 1;
    }
    drawing(hdc, hdc, || {
        let Some(d) = dc(hdc) else { return 0 };
        let (x0, y0) = d.s.pos;
        d.s.pos = (x, y);
        let Some((color, width)) = gdi::pen_color(d) else { return 1 };
        let from = gdi::pm_pt(d, x0, y0);
        let to = gdi::pm_pt(d, x, y);
        unsafe {
            GpiSetColor(d.hps, gdi::rgb(color));
            GpiSetLineWidth(d.hps, width << 16);
            GpiMove(d.hps, &from);
            GpiLine(d.hps, &to);
        }
        1
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rectangle(h: u32, l: i32, t: i32, r: i32, b: i32) -> i32 {
    if crate::tracing() {
        trace(format_args!("W32 Rectangle {h:#x} {l},{t},{r},{b} pen {:?}", dc(h16(h)).map(|d| (gdi::pen_color(d), d.s.rop2))));
    }
    crate::emf::rect(h16(h), crate::emf::RECTANGLE, l, t, r, b);
    let hdc = h16(h);
    if crate::path::figure(hdc, &[(l, t), (l, b), (r, b), (r, t)], false, true) {
        return 1;
    }
    drawing(hdc, hdc, || gdi::rectangle(hdc, l, t, r, b) as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RoundRect(h: u32, l: i32, t: i32, r: i32, b: i32, w: i32, hh: i32) -> i32 {
    crate::emf::round_rect(h16(h), l, t, r, b, w, hh);
    let hdc = h16(h);
    if crate::path::recording(hdc) {
        // The four corners' quarter ellipses, counter-clockwise from the
        // right side's top.
        let (w2, h2) = (w / 2, hh / 2);
        let mut pts = crate::draw::arc_points(r - w, t, r, t + hh, r, t + h2, r - w2, t);
        pts.extend(crate::draw::arc_points(l, t, l + w, t + hh, l + w2, t, l, t + h2));
        pts.extend(crate::draw::arc_points(l, b - hh, l + w, b, l, b - h2, l + w2, b));
        pts.extend(crate::draw::arc_points(r - w, b - hh, r, b, r - w2, b, r, b - h2));
        return crate::path::figure(hdc, &pts, false, true) as i32;
    }
    drawing(hdc, hdc, || gdi::round_rect(hdc, l, t, r, b, w, hh) as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Ellipse(h: u32, l: i32, t: i32, r: i32, b: i32) -> i32 {
    crate::emf::rect(h16(h), crate::emf::ELLIPSE, l, t, r, b);
    let hdc = h16(h);
    if crate::path::recording(hdc) {
        let cy = (t + b) / 2;
        let mut pts = crate::draw::arc_points(l, t, r, b, r, cy, r, cy);
        pts.pop();
        return crate::path::figure(hdc, &pts, false, true) as i32;
    }
    drawing(hdc, hdc, || {
        let Some(d) = dc(hdc) else { return 0 };
        gdi::ellipse(d, l, t, r, b);
        1
    })
}

pub fn read_pts(p: usize, n: i32) -> Vec<(i32, i32)> {
    if p == 0 || n <= 0 {
        return Vec::new();
    }
    region::read_points(p as *const u8, n as usize)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Polygon(h: u32, p: usize, n: i32) -> i32 {
    let hdc = h16(h);
    let pts = read_pts(p, n);
    crate::emf::poly(hdc, crate::emf::POLYGON, &pts);
    if crate::tracing() {
        trace(format_args!("W32 Polygon {h:#x} {pts:?}"));
    }
    if crate::path::figure(hdc, &pts, false, true) {
        return 1;
    }
    if pts.len() < 2 {
        return 0;
    }
    drawing(hdc, hdc, || gdi::poly(hdc, &pts, true, true) as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Polyline(h: u32, p: usize, n: i32) -> i32 {
    let hdc = h16(h);
    let pts = read_pts(p, n);
    crate::emf::poly(hdc, crate::emf::POLYLINE, &pts);
    if crate::tracing() {
        trace(format_args!("W32 Polyline {h:#x} {pts:?} pen {:?}", dc(hdc).map(|d| (gdi::pen_color(d), d.s.rop2))));
    }
    if crate::path::figure(hdc, &pts, false, false) {
        return 1;
    }
    if pts.len() < 2 {
        return 0;
    }
    drawing(hdc, hdc, || gdi::poly(hdc, &pts, false, false) as i32)
}

/// PolylineTo: from the current position through the points.
#[unsafe(no_mangle)]
pub extern "stdcall" fn PolylineTo(h: u32, p: usize, n: u32) -> i32 {
    let hdc = h16(h);
    let mut pts = read_pts(p, n as i32);
    crate::emf::poly(hdc, crate::emf::POLYLINETO, &pts);
    if crate::path::lines_to(hdc, &pts) {
        return 1;
    }
    let Some(d) = dc(hdc) else { return 0 };
    pts.insert(0, d.s.pos);
    if let Some(&l) = pts.last() {
        d.s.pos = l;
    }
    drawing(hdc, hdc, || gdi::poly(hdc, &pts, false, false) as i32)
}

fn poly_counts(p: usize, c: usize, n: i32) -> Vec<Vec<(i32, i32)>> {
    let mut polys = Vec::new();
    if p == 0 || c == 0 {
        return polys;
    }
    let mut at = 0;
    for i in 0..n.max(0) as u32 {
        let k = crate::rd32(c, (4 * i) as usize) as i32;
        polys.push(read_pts(p + 8 * at, k));
        at += k.max(0) as usize;
    }
    polys
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PolyPolygon(h: u32, p: usize, c: usize, n: i32) -> i32 {
    let hdc = h16(h);
    let polys = poly_counts(p, c, n);
    crate::emf::poly_poly(hdc, crate::emf::POLYPOLYGON, &polys);
    if crate::tracing() {
        trace(format_args!("W32 PolyPolygon {h:#x} {polys:?}"));
    }
    if crate::path::recording(hdc) {
        for p in &polys {
            crate::path::figure(hdc, p, false, true);
        }
        return 1;
    }
    drawing(hdc, hdc, || gdi::poly_poly(hdc, &polys) as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PolyPolyline(h: u32, p: usize, c: usize, n: u32) -> i32 {
    let hdc = h16(h);
    let polys = poly_counts(p, c, n as i32);
    crate::emf::poly_poly(hdc, crate::emf::POLYPOLYLINE, &polys);
    if crate::tracing() {
        trace(format_args!("W32 PolyPolyline {h:#x} {polys:?}"));
    }
    if crate::path::recording(hdc) {
        for p in &polys {
            crate::path::figure(hdc, p, false, false);
        }
        return 1;
    }
    drawing(hdc, hdc, || {
        for pl in &polys {
            gdi::poly(hdc, pl, false, false);
        }
        1
    })
}

/// PolyBezier: each segment as a line of points along the curve.
#[unsafe(no_mangle)]
pub extern "stdcall" fn PolyBezier(h: u32, p: usize, n: u32) -> i32 {
    let pts = read_pts(p, n as i32);
    crate::emf::poly(h16(h), crate::emf::POLYBEZIER, &pts);
    if pts.len() < 4 || pts.len() % 3 != 1 {
        return 0;
    }
    if crate::path::figure(h16(h), &pts, true, false) {
        return 1;
    }
    let mut line = alloc::vec![pts[0]];
    let mut i = 0;
    while i + 3 < pts.len() {
        let (a, b, c, d) = (pts[i], pts[i + 1], pts[i + 2], pts[i + 3]);
        for k in 1..=16 {
            let t = k as f32 / 16.0;
            let u = 1.0 - t;
            let f = |a: i32, b: i32, c: i32, d: i32| (u * u * u * a as f32 + 3.0 * u * u * t * b as f32 + 3.0 * u * t * t * c as f32 + t * t * t * d as f32) as i32;
            line.push((f(a.0, b.0, c.0, d.0), f(a.1, b.1, c.1, d.1)));
        }
        i += 3;
    }
    let hdc = h16(h);
    drawing(hdc, hdc, || gdi::poly(hdc, &line, false, false) as i32)
}

fn arc_like(h: u32, kind: u8, l: i32, t: i32, r: i32, b: i32, x1: i32, y1: i32, x2: i32, y2: i32) -> i32 {
    let hdc = h16(h);
    let mut pts = crate::gdi2::arc_pts(hdc, l, t, r, b, x1, y1, x2, y2);
    if crate::path::recording(hdc) {
        if kind == 1 {
            pts.insert(0, ((l + r) / 2, (t + b) / 2));
        }
        return crate::path::figure(hdc, &pts, false, kind != 0) as i32;
    }
    drawing(hdc, hdc, || match kind {
        0 => gdi::poly(hdc, &pts, false, false) as i32,
        1 => {
            pts.insert(0, ((l + r) / 2, (t + b) / 2));
            gdi::poly(hdc, &pts, true, true) as i32
        }
        _ => gdi::poly(hdc, &pts, true, true) as i32,
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Arc(h: u32, l: i32, t: i32, r: i32, b: i32, x1: i32, y1: i32, x2: i32, y2: i32) -> i32 {
    crate::emf::arc(h16(h), crate::emf::ARC, [l, t, r, b, x1, y1, x2, y2]);
    arc_like(h, 0, l, t, r, b, x1, y1, x2, y2)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Pie(h: u32, l: i32, t: i32, r: i32, b: i32, x1: i32, y1: i32, x2: i32, y2: i32) -> i32 {
    crate::emf::arc(h16(h), crate::emf::PIE, [l, t, r, b, x1, y1, x2, y2]);
    arc_like(h, 1, l, t, r, b, x1, y1, x2, y2)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Chord(h: u32, l: i32, t: i32, r: i32, b: i32, x1: i32, y1: i32, x2: i32, y2: i32) -> i32 {
    crate::emf::arc(h16(h), crate::emf::CHORD, [l, t, r, b, x1, y1, x2, y2]);
    arc_like(h, 2, l, t, r, b, x1, y1, x2, y2)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PatBlt(h: u32, x: i32, y: i32, w: i32, hh: i32, rop: u32) -> i32 {
    if crate::tracing() {
        trace(format_args!("W32 PatBlt {h:#x} {x},{y} {w}x{hh} rop {rop:#x}"));
    }
    crate::emf::pat_blt(h16(h), x, y, w, hh, rop);
    let hdc = h16(h);
    let r = [x.min(x + w), y.min(y + hh), x.max(x + w), y.max(y + hh)];
    drawing(hdc, hdc, || {
        let br = gdi::brush_of(hdc);
        match rop {
            0x0055_0009 => gdi::invert(hdc, r),
            0x0000_0042 => gdi::fill(hdc, r, 0),
            0x00ff_0062 => gdi::fill(hdc, r, 0xffffff),
            0x00f0_0021 if !gdi::is_pattern(br) => gdi::fill_rect(hdc, r, br),
            _ => {
                bitmap::blit(hdc, r[0], r[1], r[2] - r[0], r[3] - r[1], 0, 0, 0, rop);
            }
        }
        1
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetPixel(h: u32, x: i32, y: i32, c: u32) -> u32 {
    crate::emf::set_pixel(h16(h), x, y, c);
    let hdc = h16(h);
    if dc(hdc).is_none() {
        return 0xffff_ffff;
    }
    drawing(hdc, hdc, || gdi::fill(hdc, [x, y, x + 1, y + 1], c));
    let c = gdi::rgb(c) as u32;
    (c & 0xff) << 16 | c & 0xff00 | (c >> 16) & 0xff
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetPixelV(h: u32, x: i32, y: i32, c: u32) -> i32 {
    crate::emf::set_pixel(h16(h), x, y, c);
    (SetPixel(h, x, y, c) != 0xffff_ffff) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPixel(h: u32, x: i32, y: i32) -> u32 {
    let hdc = h16(h);
    if let Some(b) = dc_section(hdc) {
        upload(b);
    }
    let Some(d) = dc(hdc) else { return 0xffff_ffff };
    let c = unsafe { GpiQueryPel(d.hps, &gdi::pm_pt(d, x, y)) } as u32;
    (c & 0xff) << 16 | (c & 0xff00) | (c >> 16) & 0xff
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FloodFill(h: u32, x: i32, y: i32, c: u32) -> i32 {
    let hdc = h16(h);
    drawing(hdc, hdc, || crate::draw::flood(hdc, x, y, c, false) as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ExtFloodFill(h: u32, x: i32, y: i32, c: u32, t: u32) -> i32 {
    let hdc = h16(h);
    drawing(hdc, hdc, || crate::draw::flood(hdc, x, y, c, t == 1) as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SaveDC(h: u32) -> i32 {
    crate::emf::save_dc(h16(h));
    let Some(d) = dc(h16(h)) else { return 0 };
    // A copy of the clip region, for RestoreDC to put back.
    let mut copy = 0;
    if d.clipped {
        let cur = unsafe { GpiQueryClipRegion(d.hps) };
        if cur != 0 {
            copy = unsafe { GpiCreateRegion(d.hps, 0, core::ptr::null()) };
            if copy != 0 && unsafe { GpiCombineRegion(d.hps, copy, cur, 0, 2) } == 0 {
                unsafe { GpiDestroyRegion(d.hps, copy) };
                copy = 0;
            }
        }
    }
    d.saved.push((d.s, d.clipped, copy, d.bitmap));
    if crate::tracing() {
        trace(format_args!("W32 SaveDC {h:#x} -> {}", d.saved.len()));
    }
    d.saved.len() as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RestoreDC(h: u32, lvl: i32) -> i32 {
    if crate::tracing() {
        trace(format_args!("W32 RestoreDC {h:#x} {lvl}"));
    }
    let Some(d) = dc(h16(h)) else { return 0 };
    let n = d.saved.len() as i32;
    let keep = if lvl < 0 { n + lvl } else { lvl - 1 };
    if keep < 0 || keep >= n {
        return 0;
    }
    // (A metafile has the level as a relative one: it may be played on a
    // DC with states of its own saved.)
    crate::emf::restore_dc(h16(h), keep - n);
    let Some(d) = dc(h16(h)) else { return 0 };
    let (s, clipped, copy, bm) = d.saved[keep as usize];
    // The copies of the states dropped above this one go.
    for &(_, _, c, _) in &d.saved[keep as usize + 1..] {
        if c != 0 {
            unsafe { GpiDestroyRegion(d.hps, c) };
        }
    }
    d.saved.truncate(keep as usize);
    d.s = s;
    // A memory DC's bitmap is part of the state too.
    if d.kind == DcKind::Memory && d.bitmap != bm {
        SelectObject(h, if bm == 0 { bitmap::default_bitmap() } else { bm } as u32);
    }
    let Some(d) = dc(h16(h)) else { return 0 };
    let mut old = 0;
    if copy != 0 {
        // The clip region it had (the copy becomes the PS's).
        unsafe { GpiSetClipRegion(d.hps, copy, &mut old) };
        d.clipped = true;
    } else if d.clipped && !clipped {
        unsafe { GpiSetClipRegion(d.hps, 0, &mut old) };
        d.clipped = false;
    }
    if old != 0 {
        unsafe { GpiDestroyRegion(d.hps, old) };
    }
    1
}

// ---- Objects ----

/// The stock objects (GetStockObject(i) is object i): WHITE_BRUSH ...
/// SYSTEM_FIXED_FONT (16), DEFAULT_GUI_FONT (17), DC_BRUSH (18), DC_PEN
/// (19).
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetStockObject(i: i32) -> usize {
    match i {
        0..=8 | 10..=16 => {
            gdi::obj(OBJ_BASE);
            crate::handle((OBJ_BASE + 2 * i as u16) as u32)
        }
        17 => crate::handle(gui_font() as u32),
        18 => crate::handle((OBJ_BASE) as u32),
        19 => crate::handle((OBJ_BASE + 2 * 7) as u32),
        _ => 0,
    }
}

/// DEFAULT_GUI_FONT: 8-point MS Sans Serif.
fn gui_font() -> u16 {
    static F: Global<u16> = Global::new(0);
    let f = F.get();
    if *f == 0 {
        *f = gdi::new_obj(Obj::Font(gdi::font_of(-11, 0, 400, false, false, 0x22, b"MS Sans Serif")));
    }
    *f
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SelectObject(h: u32, o: u32) -> usize {
    crate::emf::select(h16(h), h16(o));
    let (hdc, o) = (h16(h), h16(o));
    let Some(d) = dc(hdc) else { return 0 };
    match obj(o) {
        Some(Obj::Brush { .. }) => crate::handle(core::mem::replace(&mut d.s.brush, o) as u32),
        Some(Obj::Pen { .. }) => crate::handle(core::mem::replace(&mut d.s.pen, o) as u32),
        Some(Obj::Font(_)) => {
            let old = core::mem::replace(&mut d.s.font, o) as u32;
            if crate::tracing() {
                trace(format_args!("W32 SelectObject {hdc:#x} {old:#x} -> {}", traced_font(h)));
            }
            crate::handle(old)
        }
        Some(Obj::Bitmap { .. }) => {
            // (A DIB section selected until now has what was drawn in it:
            // [`drawing`] sees to that. What the program has written to
            // its bits since must stay.)
            let r = bitmap::select(hdc, o) as u32;
            if crate::tracing() {
                trace(format_args!("W32 SelectObject {hdc:#x} bitmap {o:#x} -> {r:#x}"));
            }
            if section(o).is_some() {
                upload(o);
            }
            crate::handle(r)
        }
        Some(Obj::Region(_)) => crate::handle(region::select_clip(hdc, o)),
        _ => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeleteObject(o: u32) -> i32 {
    crate::emf::deleted(h16(o));
    let o = h16(o);
    if o == 0 {
        return 0;
    }
    let sec = section(o).is_some();
    let bm = crate::tracing() && bitmap::bitmap_of(o).is_some();
    let ok = gdi::delete_object(o);
    if bm {
        trace(format_args!("W32 DeleteObject bitmap {o:#x} -> {ok}"));
    }
    if ok && sec {
        section_deleted(o);
    }
    ok as i32
}

/// GetObjectType: OBJ_PEN 1, OBJ_BRUSH 2, OBJ_DC 3, OBJ_PAL 5, OBJ_FONT
/// 6, OBJ_BITMAP 7, OBJ_REGION 8, OBJ_MEMDC 10.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetObjectType(h: u32) -> u32 {
    if crate::emf::is_metafile(h) { return crate::emf::OBJ_ENHMETAFILE; }
    if crate::wmf::is_metafile(h) { return 9; }
    if crate::wmf::is_metafile_dc(h) { return 4; }
    if crate::emf::is_metafile_dc(h16(h)) { return crate::emf::OBJ_ENHMETADC; }
    let h = h16(h);
    if let Some(d) = dc(h) {
        return if d.kind == DcKind::Memory { 10 } else { 3 };
    }
    match obj(h) {
        Some(Obj::Pen { .. }) => 1,
        Some(Obj::Brush { .. }) => 2,
        Some(Obj::Palette(_)) => 5,
        Some(Obj::Font(_)) => 6,
        Some(Obj::Bitmap { .. }) => 7,
        Some(Obj::Region(_)) => 8,
        _ => crate::fail(6, 0),
    }
}

/// GetCurrentObject(hdc, type).
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCurrentObject(h: u32, ty: u32) -> usize {
    let Some(d) = dc(h16(h)) else { return 0 };
    crate::handle((match ty {
        1 => d.s.pen,
        2 => d.s.brush,
        5 => d.s.palette,
        6 => d.s.font,
        // (A memory DC's own 1x1 one, as SelectObject gives it back.)
        7 if d.bitmap == 0 && d.kind == DcKind::Memory => bitmap::default_bitmap(),
        7 => d.bitmap,
        _ => 0,
    }) as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateSolidBrush(c: u32) -> usize {
    crate::handle(gdi::new_obj(Obj::Brush { color: c & 0xffffff, null: false, pat: None, src: 0 }) as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateHatchBrush(style: i32, c: u32) -> usize {
    let s = (style as u16).min(5);
    crate::handle(gdi::new_obj(Obj::Brush { color: c & 0xffffff, null: false, pat: Some(Pat::Hatch(s)), src: s }) as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreatePatternBrush(b: u32) -> usize {
    crate::handle(bitmap::pattern_brush(h16(b)) as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateDIBPatternBrushPt(p: *const u8, usage: u32) -> usize {
    crate::handle(bitmap::dib_pattern_brush(p, usage as u16) as u32)
}

/// LOGBRUSH: lbStyle, lbColor, lbHatch (BS_SOLID 0, BS_NULL 1,
/// BS_HATCHED 2, BS_PATTERN 3, BS_DIBPATTERNPT 6).
fn brush_from(style: u32, c: u32, hatch: usize) -> u16 {
    match style {
        2 => gdi::new_obj(Obj::Brush { color: c & 0xffffff, null: false, pat: Some(Pat::Hatch((hatch as u16).min(5))), src: hatch as u16 }),
        3 => bitmap::pattern_brush(h16(hatch as u32)),
        5 | 6 => bitmap::dib_pattern_brush(hatch as *const u8, c as u16),
        _ => gdi::new_obj(Obj::Brush { color: c & 0xffffff, null: style == 1, pat: None, src: 0 }),
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateBrushIndirect(p: usize) -> usize {
    if p == 0 {
        return 0;
    }
    // (lbHatch may be an address: BS_DIBPATTERNPT.)
    let hatch = unsafe { ((p + 8) as *const usize).read_unaligned() };
    crate::handle(brush_from(crate::rd32(p, 0), crate::rd32(p, 4), hatch) as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreatePen(style: i32, width: i32, c: u32) -> usize {
    if crate::tracing() {
        trace(format_args!("W32 CreatePen {style} {width} {c:#x}"));
    }
    crate::handle(gdi::new_obj(Obj::Pen { style: (style & 0xf) as u16, width: width.max(0) as u16, color: c & 0xffffff }) as u32)
}

/// LOGPEN: lopnStyle, lopnWidth (POINT), lopnColor.
#[unsafe(no_mangle)]
pub extern "stdcall" fn CreatePenIndirect(p: usize) -> usize {
    if p == 0 {
        return 0;
    }
    CreatePen(crate::rd32(p, 0) as i32, crate::rd32(p, 4) as i32, crate::rd32(p, 12))
}

/// ExtCreatePen(style, width, LOGBRUSH, nstyles, styles): the pen's
/// colour from the brush.
#[unsafe(no_mangle)]
pub extern "stdcall" fn ExtCreatePen(style: u32, width: u32, lb: usize, _n: u32, _s: usize) -> usize {
    if crate::tracing() {
        let r = |o| if lb != 0 { crate::rd32(lb, o) } else { 0 };
        trace(format_args!("W32 ExtCreatePen {style:#x} {width} brush {} {:#x} {:#x} styles {_n}", r(0), r(4), r(8)));
    }
    let c = if lb != 0 { crate::rd32(lb, 4) } else { 0 };
    let s = if lb != 0 && crate::rd32(lb, 0) == 1 { 5 } else { style & 0xf };
    crate::handle(gdi::new_obj(Obj::Pen { style: s as u16, width: width as u16, color: c & 0xffffff }) as u32)
}

/// CreateFont's arguments to a font.
fn font(height: i32, width: i32, weight: i32, italic: u32, underline: u32, pitch: u32, face: &[u8]) -> u32 {
    if crate::tracing() { trace(format_args!("W32 CreateFont {height} {width} {weight} {:?}", alloc::string::String::from_utf8_lossy(face))); }
    let weight = if weight <= 0 { 400 } else { weight as u16 };
    let h = gdi::new_obj(Obj::Font(gdi::font_of(height, width, weight, italic & 0xff != 0, underline & 0xff != 0, pitch as u8, face)));
    crate::gdi2::set_alias(h, face);
    h as u32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateFontA(h: i32, w: i32, _e: i32, _o: i32, weight: i32, it: u32, ul: u32, _so: u32, _cs: u32, _op: u32, _cp: u32, _q: u32, pitch: u32, face: *const u8) -> usize {
    crate::handle(font(h, w, weight, it, ul, pitch, unsafe { crate::cstr(face) }))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateFontW(h: i32, w: i32, _e: i32, _o: i32, weight: i32, it: u32, ul: u32, _so: u32, _cs: u32, _op: u32, _cp: u32, _q: u32, pitch: u32, face: *const u16) -> usize {
    crate::handle(font(h, w, weight, it, ul, pitch, &crate::narrow(unsafe { crate::wstr(face) })))
}

/// LOGFONT: lfHeight, lfWidth, lfEscapement, lfOrientation, lfWeight,
/// lfItalic, lfUnderline, lfStrikeOut, lfCharSet, lfOutPrecision,
/// lfClipPrecision, lfQuality, lfPitchAndFamily, lfFaceName[32].
fn font_indirect(p: usize, wide: bool) -> u32 {
    if p == 0 {
        return 0;
    }
    let b = |o: u32| unsafe { *((p + o as usize) as *const u8) } as u32;
    let face = if wide {
        let w = unsafe { core::slice::from_raw_parts((p + 28) as *const u16, 32) };
        let n = w.iter().position(|&c| c == 0).unwrap_or(32);
        crate::narrow(&w[..n])
    } else {
        let a = unsafe { core::slice::from_raw_parts((p + 28) as *const u8, 32) };
        let n = a.iter().position(|&c| c == 0).unwrap_or(32);
        a[..n].to_vec()
    };
    font(crate::rd32(p, 0) as i32, crate::rd32(p, 4) as i32, crate::rd32(p, 16) as i32, b(20), b(21), b(27), &face)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateFontIndirectA(p: usize) -> usize {
    let r = font_indirect(p, false);
    if crate::tracing() && r != 0 { crate::trace(format_args!("W32 CreateFontIndirect h {} w {} -> {r:#x}", crate::rd32(p, 0) as i32, crate::rd32(p, 4) as i32)); }
    crate::handle(r)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateFontIndirectW(p: usize) -> usize {
    let r = font_indirect(p, true);
    if crate::tracing() && r != 0 { crate::trace(format_args!("W32 CreateFontIndirect h {} w {} -> {r:#x}", crate::rd32(p, 0) as i32, crate::rd32(p, 4) as i32)); }
    crate::handle(r)
}

/// CreateFontIndirectEx(ENUMLOGFONTEXDV): its LOGFONT comes first.
#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateFontIndirectExW(p: usize) -> usize {
    crate::handle(font_indirect(p, true))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateFontIndirectExA(p: usize) -> usize {
    crate::handle(font_indirect(p, false))
}

/// The font a DC has, for the trace: handle, face, height, weight.
fn traced_font(h: u32) -> alloc::string::String {
    let Some(d) = dc(h16(h)) else { return "no DC".into() };
    match obj(d.s.font) {
        Some(Obj::Font(f)) => alloc::format!("[{:#x} {} {} {}]", d.s.font, alloc::string::String::from_utf8_lossy(face_name(&f)), f.height, f.weight),
        _ => alloc::format!("[{:#x} gone]", d.s.font),
    }
}

/// The face name of a font.
fn face_name(f: &Font) -> &'static [u8] {
    gdi::wface_of(f.wface).name
}

/// A LOGFONT (A: 60 bytes, W: 92) of a font.
pub fn logfont(f: &Font, wide: bool) -> Vec<u8> {
    let wf = gdi::wface_of(f.wface);
    let h = if f.height == 0 { 16 } else { f.height };
    let mut b = Vec::with_capacity(92);
    for v in [h, f.width, 0, 0, f.weight as i32] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    b.extend_from_slice(&[f.italic as u8, f.underline as u8, 0, wf.charset, 0, 0, 0, wf.family]);
    if wide {
        let mut name = [0u16; 32];
        for (i, &c) in wf.name.iter().take(31).enumerate() {
            name[i] = c as u16;
        }
        for c in name {
            b.extend_from_slice(&c.to_le_bytes());
        }
    } else {
        let mut name = [0u8; 32];
        let n = wf.name.len().min(31);
        name[..n].copy_from_slice(&wf.name[..n]);
        b.extend_from_slice(&name);
    }
    b
}

/// GetObject: LOGPEN, LOGBRUSH, LOGFONT, BITMAP (DIBSECTION for a DIB
/// section when there is room), or a palette's entry count.
fn get_object(o: u32, cb: i32, p: *mut u8, wide: bool) -> i32 {
    let o = h16(o);
    let mut b = Vec::new();
    match obj(o) {
        Some(Obj::Brush { color, null, pat, src }) => {
            let style: u32 = match pat {
                _ if null => 1,
                None => 0,
                Some(Pat::Hatch(_)) => 2,
                Some(_) if bitmap::bitmap_of(src).is_some() => 3,
                Some(_) => 6,
            };
            b.extend_from_slice(&style.to_le_bytes());
            b.extend_from_slice(&color.to_le_bytes());
            b.extend_from_slice(&(if style <= 1 { 0 } else { src as usize }).to_le_bytes());
        }
        Some(Obj::Pen { style, width, color }) => {
            for v in [style as u32, width as u32, 0, color] {
                b.extend_from_slice(&v.to_le_bytes());
            }
        }
        // BITMAP: type, width, height, bytes per row, planes, bits per
        // pel, bits.
        Some(Obj::Bitmap { w, h, bpp, .. }) => {
            let sec = section(o);
            let (sbpp, bits) = sec.map_or((bpp, 0), |s| (s.bpp, s.bits));
            let row = if sec.is_some() { (w * sbpp as i32 + 31) / 32 * 4 } else { (w * bpp as i32 + 15) / 16 * 2 };
            for v in [0, w, h, row] {
                b.extend_from_slice(&v.to_le_bytes());
            }
            b.extend_from_slice(&1u16.to_le_bytes());
            b.extend_from_slice(&sbpp.to_le_bytes());
            b.resize(crate::at(20, 24), 0);
            b.extend_from_slice(&(bits as usize).to_le_bytes());
            // DIBSECTION: the header, dsBitfields, dshSection, dsOffset.
            if let Some(s) = sec.filter(|_| cb >= crate::at(84, 104) as i32) {
                let mut hdr = s.bmi[..40.min(s.bmi.len())].to_vec();
                hdr.resize(40, 0);
                hdr[0..4].copy_from_slice(&40u32.to_le_bytes());
                b.extend_from_slice(&hdr);
                let m = masks(s.bmi.as_ptr(), s.bpp, l32(s.bmi.as_ptr(), 16));
                for v in m {
                    b.extend_from_slice(&v.to_le_bytes());
                }
                b.resize(crate::at(84, 104), 0);
            }
        }
        Some(Obj::Palette(p)) => b.extend_from_slice(&(p.len() as u16).to_le_bytes()),
        Some(Obj::Font(f)) => b = logfont(&f, wide),
        _ => return 0,
    }
    if p.is_null() {
        return b.len() as i32;
    }
    let n = b.len().min(cb.max(0) as usize);
    unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), p, n) };
    n as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetObjectA(o: u32, cb: i32, p: *mut u8) -> i32 {
    let r = get_object(o, cb, p, false);
    if crate::tracing() { crate::trace(format_args!("W32 GetObject {o:#x} cb {cb} -> {r} [{} {} {}]", if p.is_null() { 0 } else { crate::rd32(p as usize, 0) }, if p.is_null() { 0 } else { crate::rd32(p as usize, 4) }, if p.is_null() { 0 } else { crate::rd32(p as usize, 8) })); }
    r
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetObjectW(o: u32, cb: i32, p: *mut u8) -> i32 {
    let r = get_object(o, cb, p, true);
    if crate::tracing() { crate::trace(format_args!("W32 GetObject {o:#x} cb {cb} -> {r} [{} {} {}]", if p.is_null() { 0 } else { crate::rd32(p as usize, 0) }, if p.is_null() { 0 } else { crate::rd32(p as usize, 4) }, if p.is_null() { 0 } else { crate::rd32(p as usize, 8) })); }
    r
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn UnrealizeObject(_o: u32) -> i32 {
    1
}


// ---- Text ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn TextOutA(h: u32, x: i32, y: i32, s: usize, n: i32) -> i32 {
    if crate::tracing() { trace(format_args!("W32 TextOutA {h:#x} {x},{y} {:?}", alloc::string::String::from_utf8_lossy(&text_arg(s, n.max(0), false)))); }
    text_out(h, x, y, &text_arg(s, n.max(0), false), &[])
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn TextOutW(h: u32, x: i32, y: i32, s: usize, n: i32) -> i32 {
    if crate::tracing() { trace(format_args!("W32 TextOutW {h:#x} {x},{y} {:?}", alloc::string::String::from_utf8_lossy(&text_arg(s, n.max(0), true)))); }
    let (t, ex) = wide_arg(h, s, n);
    text_out(h, x, y, &t, &ex)
}

fn text_out(h: u32, x: i32, y: i32, t: &[u8], ex: &[gdi::Beyond]) -> i32 {
    crate::emf::text(h16(h), x, y, 0, None, t, ex);
    let hdc = h16(h);
    if dc(hdc).is_none() {
        return 0;
    }
    drawing(hdc, hdc, || gdi::text_out(hdc, x, y, t, ex));
    1
}

/// ExtTextOut(hdc, x, y, options, rect, text, n, dx): ETO_OPAQUE 2,
/// ETO_CLIPPED 4.
fn ext_text_out(h: u32, x: i32, y: i32, opts: u32, r: u32, t: &[u8]) -> i32 {
    ext_text_out_dx(h, x, y, opts, r as usize, t, &[], &[])
}

/// The lpDx advances of an ExtTextOut of `n` characters (pairs with
/// ETO_PDY 0x2000), if the text came out one byte per character.
fn advances(dx: usize, n: u32, opts: u32, t: &[u8]) -> Vec<(i32, i32)> {
    if dx == 0 || t.len() != n as usize {
        return Vec::new();
    }
    (0..n).map(|i| if opts & 0x2000 != 0 {
        (crate::rd32(dx, (8 * i) as usize) as i32, crate::rd32(dx, (8 * i + 4) as usize) as i32)
    } else {
        (crate::rd32(dx, (4 * i) as usize) as i32, 0)
    }).collect()
}

fn ext_text_out_dx(h: u32, x: i32, y: i32, opts: u32, r: usize, t: &[u8], ex: &[gdi::Beyond], dx: &[(i32, i32)]) -> i32 {
    crate::emf::text(h16(h), x, y, opts, crate::read_rect(r), t, ex);
    let hdc = h16(h);
    if dc(hdc).is_none() {
        return 0;
    }
    drawing(hdc, hdc, || {
        let rect = read_rect(r);
        if let Some(rc) = rect {
            if opts & 2 != 0 {
                gdi::fill(hdc, rc, gdi::bk_color(hdc));
            }
        }
        let draw = || {
            if dx.len() == t.len() {
                gdi::text_out_dx(hdc, x, y, t, ex, dx);
            } else {
                gdi::text_out(hdc, x, y, t, ex);
            }
        };
        match rect {
            _ if t.is_empty() => {}
            // Within the DC's own clip, which stays.
            Some(rc) if opts & 4 != 0 => region::with_clip(hdc, rc, draw),
            _ => draw(),
        }
    });
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ExtTextOutA(h: u32, x: i32, y: i32, o: u32, r: usize, s: usize, n: u32, dx: usize) -> i32 {
    let t = text_arg(s, n as i32, false);
    if crate::tracing() {
        trace(format_args!("W32 ExtTextOutA {h:#x} {} {x},{y} {:?} dx {:?}", traced_font(h), alloc::string::String::from_utf8_lossy(&t), advances(dx, n, o, &t)));
    }
    let a = advances(dx, n, o, &t);
    ext_text_out_dx(h, x, y, o, r, &t, &[], &a)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ExtTextOutW(h: u32, x: i32, y: i32, o: u32, r: usize, s: usize, n: u32, dx: usize) -> i32 {
    // ETO_GLYPH_INDEX (0x10): glyph indexes are not characters here.
    let (t, ex) = if o & 0x10 != 0 { Default::default() } else { wide_arg(h, s, n as i32) };
    let a = advances(dx, n, o, &t);
    if crate::tracing() {
        trace(format_args!("W32 ExtTextOutW {h:#x} {} {x},{y} {:?} beyond {ex:x?} dx {a:?}", traced_font(h), alloc::string::String::from_utf8_lossy(&t)));
    }
    ext_text_out_dx(h, x, y, o, r, &t, &ex, &a)
}

fn extent(h: u32, (t, ex): (Vec<u8>, Vec<gdi::Beyond>), p: usize) -> i32 {
    let hdc = h16(h);
    if dc(hdc).is_none() {
        return 0;
    }
    write_point(p, (gdi::widths_of(hdc, &t, &ex).iter().sum(), gdi::line_height(hdc)));
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetTextExtentPoint32A(h: u32, s: usize, n: i32, p: usize) -> i32 {
    let r = extent(h, (text_arg(s, n.max(0), false), Vec::new()), p);
    if crate::tracing() && r != 0 { crate::trace(format_args!("W32 GetTextExtent {h:#x} {} n {n} -> {}x{}", traced_font(h), crate::rd32(p, 0), crate::rd32(p, 4))); }
    r
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetTextExtentPoint32W(h: u32, s: usize, n: i32, p: usize) -> i32 {
    let r = extent(h, wide_arg(h, s, n), p);
    if crate::tracing() && r != 0 { crate::trace(format_args!("W32 GetTextExtent {h:#x} {} n {n} -> {}x{}", traced_font(h), crate::rd32(p, 0), crate::rd32(p, 4))); }
    r
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetTextExtentPointA(h: u32, s: usize, n: i32, p: usize) -> i32 {
    extent(h, (text_arg(s, n.max(0), false), Vec::new()), p)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetTextExtentPointW(h: u32, s: usize, n: i32, p: usize) -> i32 {
    extent(h, wide_arg(h, s, n), p)
}

/// GetTextExtentExPoint(hdc, text, n, max, fit, dx, size): how many
/// characters fit in `max`, and each one's end.
fn extent_ex(h: u32, (t, ex): (Vec<u8>, Vec<gdi::Beyond>), max: i32, fit: usize, dx: usize, size: usize) -> i32 {
    let hdc = h16(h);
    if dc(hdc).is_none() {
        return 0;
    }
    let mut x = 0;
    let mut k = 0;
    for (i, w) in gdi::widths_of(hdc, &t, &ex).into_iter().enumerate() {
        x += w;
        if dx != 0 {
            crate::wr32(dx, (4 * i as u32) as usize, x as u32);
        }
        if x <= max {
            k = i + 1;
        }
    }
    if fit != 0 {
        crate::wr32(fit, 0, k as u32);
    }
    write_point(size, (x, gdi::line_height(hdc)));
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetTextExtentExPointA(h: u32, s: usize, n: i32, max: i32, fit: usize, dx: usize, size: usize) -> i32 {
    extent_ex(h, (text_arg(s, n.max(0), false), Vec::new()), max, fit, dx, size)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetTextExtentExPointW(h: u32, s: usize, n: i32, max: i32, fit: usize, dx: usize, size: usize) -> i32 {
    extent_ex(h, wide_arg(h, s, n), max, fit, dx, size)
}

/// TEXTMETRIC (A: 56 bytes, W: 60) from the DC's font.
fn text_metrics(h: u32, p: usize, wide: bool) -> i32 {
    let hdc = h16(h);
    if dc(hdc).is_none() || p == 0 {
        return 0;
    }
    let t = gdi::text_metrics(hdc);
    let i16at = |o: usize| i16::from_le_bytes([t[o], t[o + 1]]) as i32;
    let mut b = Vec::with_capacity(60);
    // Height, Ascent, Descent, InternalLeading, ExternalLeading,
    // AveCharWidth, MaxCharWidth, Weight, Overhang, DigitizedAspectX/Y.
    for v in [i16at(0), i16at(2), i16at(4), i16at(6), i16at(8), i16at(10), i16at(12), i16at(14), 0, 96, 96] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    // First, last, default and break characters.
    if wide {
        for c in [0x20u16, 0xfffc, 0x1f, 0x20] {
            b.extend_from_slice(&c.to_le_bytes());
        }
    } else {
        b.extend_from_slice(&[0x20, 0xff, 0x1f, 0x20]);
    }
    // Italic, Underlined, StruckOut, PitchAndFamily, CharSet.
    b.extend_from_slice(&[t[16], t[17], t[18], t[23], t[24]]);
    b.resize(if wide { 60 } else { 56 }, 0);
    unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), p as *mut u8, b.len()) };
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetTextMetricsA(h: u32, p: usize) -> i32 {
    let r = text_metrics(h, p, false);
    if crate::tracing() && r != 0 { crate::trace(format_args!("W32 GetTextMetrics {h:#x} -> h {} asc {} avew {}", crate::rd32(p, 0) as i32, crate::rd32(p, 4) as i32, crate::rd32(p, 20) as i32)); }
    r
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetTextMetricsW(h: u32, p: usize) -> i32 {
    let r = text_metrics(h, p, true);
    if crate::tracing() && r != 0 { crate::trace(format_args!("W32 GetTextMetrics {h:#x} -> h {} asc {} avew {}", crate::rd32(p, 0) as i32, crate::rd32(p, 4) as i32, crate::rd32(p, 20) as i32)); }
    r
}

pub fn text_face(h: u32, cb: i32, buf: usize, wide: bool) -> i32 {
    text_face_as(h, cb, buf, wide, false)
}

/// GetTextFace (or, `alias`, GetTextFaceAlias: the name the font was
/// asked for where it is drawn with another face).
pub fn text_face_as(h: u32, cb: i32, buf: usize, wide: bool, alias: bool) -> i32 {
    let font = dc(h16(h)).map_or(0, |d| d.s.font);
    let real: &[u8] = match obj(font) {
        Some(Obj::Font(f)) => face_name(&f),
        _ => b"System",
    };
    let asked = if alias { crate::gdi2::alias(font) } else { None };
    let asked = asked.filter(|a| !a.eq_ignore_ascii_case(real));
    let face: &[u8] = asked.as_deref().unwrap_or(real);
    if buf == 0 {
        return face.len() as i32 + 1;
    }
    if wide { crate::copy_out_w(&crate::to_wide(face), buf as *mut u16, cb) as i32 } else { crate::copy_out(face, buf as *mut u8, cb) as i32 }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetTextFaceA(h: u32, cb: i32, buf: usize) -> i32 {
    text_face(h, cb, buf, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetTextFaceW(h: u32, cb: i32, buf: usize) -> i32 {
    text_face(h, cb, buf, true)
}

/// GetCharWidth(32)A/W: each character's advance (gdi::char_width_of:
/// PM's for code page 1252's characters, the outline's for the rest).
fn char_width(h: u32, first: u32, last: u32, p: usize, wide: bool) -> i32 {
    let hdc = h16(h);
    if p == 0 || dc(hdc).is_none() || last < first {
        return 0;
    }
    for (i, c) in (first..=last).enumerate() {
        crate::wr32(p, (4 * i as u32) as usize, gdi::char_width_of(hdc, c, wide) as u32);
    }
    if crate::tracing() {
        let at = |c: u32| if (first..=last).contains(&c) { crate::rd32(p, (4 * (c - first)) as usize) as i32 } else { -1 };
        trace(format_args!("W32 GetCharWidth {h:#x} {first:#x}..{last:#x} first {} H {} e {} l {}", crate::rd32(p, 0) as i32, at(0x48), at(0x65), at(0x6c)));
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCharWidthA(h: u32, f: u32, l: u32, p: usize) -> i32 {
    char_width(h, f, l, p, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCharWidthW(h: u32, f: u32, l: u32, p: usize) -> i32 {
    char_width(h, f, l, p, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCharWidth32A(h: u32, f: u32, l: u32, p: usize) -> i32 {
    char_width(h, f, l, p, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCharWidth32W(h: u32, f: u32, l: u32, p: usize) -> i32 {
    char_width(h, f, l, p, true)
}

/// GetCharABCWidths: from the face's outlines (glyph.rs); the raster
/// faces, which Windows refuses, A and C 0 and B the width.
fn abc(h: u32, first: u32, last: u32, p: usize, wide: bool) -> i32 {
    if crate::tracing() { trace(format_args!("W32 GetCharABCWidths {h:#x} {first:#x}..{last:#x}")); }
    let hdc = h16(h);
    if p == 0 || dc(hdc).is_none() || last < first {
        return 0;
    }
    let w = gdi::char_widths(hdc);
    for (i, c) in (first..=last).enumerate() {
        let o = p + (12 * i as u32) as usize;
        let (a, b, cc) = crate::glyph::char_abc(hdc, c, wide)
            .unwrap_or((0, if c < 256 { w[c as usize] as i32 } else { gdi::ave_width(hdc) }, 0));
        crate::wr32(o, 0, a as u32);
        crate::wr32(o, 4, b as u32);
        crate::wr32(o, 8, cc as u32);
    }
    1
}

/// GetCharABCWidthsFloat: unrounded, from the outlines (glyph.rs); the
/// raster faces A and C 0, B the width.
fn abc_float(h: u32, first: u32, last: u32, p: usize, wide: bool) -> i32 {
    let hdc = h16(h);
    if p == 0 || dc(hdc).is_none() || last < first {
        return 0;
    }
    let w = gdi::char_widths(hdc);
    for (i, c) in (first..=last).enumerate() {
        let o = p + (12 * i as u32) as usize;
        let (a, b, cc) = crate::glyph::char_abc_float(hdc, c, wide)
            .unwrap_or((0.0, if c < 256 { w[c as usize] as f32 } else { gdi::ave_width(hdc) as f32 }, 0.0));
        crate::wr32(o, 0, a.to_bits());
        crate::wr32(o, 4, b.to_bits());
        crate::wr32(o, 8, cc.to_bits());
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCharABCWidthsFloatA(h: u32, f: u32, l: u32, p: usize) -> i32 {
    abc_float(h, f, l, p, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCharABCWidthsFloatW(h: u32, f: u32, l: u32, p: usize) -> i32 {
    abc_float(h, f, l, p, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCharABCWidthsA(h: u32, f: u32, l: u32, p: usize) -> i32 {
    abc(h, f, l, p, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCharABCWidthsW(h: u32, f: u32, l: u32, p: usize) -> i32 {
    abc(h, f, l, p, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetTextCharset(h: u32) -> i32 {
    match dc(h16(h)).and_then(|d| obj(d.s.font)) {
        Some(Obj::Font(f)) => gdi::wface_of(f.wface).charset as i32,
        _ => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetTextCharsetInfo(h: u32, p: usize, _f: u32) -> i32 {
    if p != 0 {
        unsafe { core::ptr::write_bytes(p as *mut u8, 0, 24) };
    }
    GetTextCharset(h)
}


/// The font faces for EnumFontFamilies(Ex) and EnumFonts: the callback
/// gets (ENUMLOGFONT(EX), NEW)TEXTMETRIC(EX), FontType, lParam) for each
/// face (or the one named), until it returns 0.
fn enum_fonts(h: u32, name: &[u8], f: usize, lp: usize, wide: bool) -> i32 {
    if crate::tracing() { crate::trace(format_args!("W32 EnumFonts {:?}", alloc::string::String::from_utf8_lossy(name))); }
    let _ = h16(h);
    // One font per face (no face named), or each size of a raster face
    // and each style of a TrueType one (WIN16's EnumFonts).
    let mut list: Vec<(usize, i32, u32, bool)> = Vec::new();
    // A face named: only its installed font loaded, not every one.
    let count = if name.is_empty() {
        gdi::face_count()
    } else {
        let _ = gdi::find_face(name);
        gdi::face_count_loaded()
    };
    for i in (0..count).filter(|&i| gdi::face_listed(i)) {
        let wf = gdi::wface_of(i as u8);
        if name.is_empty() {
            let height = if wf.tt { -16 } else { wf.sizes.first().copied().unwrap_or(16) };
            list.push((i, height, if i == 0 { 700 } else { 400 }, false));
        } else if wf.name.eq_ignore_ascii_case(name) {
            if wf.tt {
                for (weight, italic) in [(400, false), (700, false), (400, true), (700, true)] {
                    list.push((i, -16, weight, italic));
                }
            } else {
                for &hh in wf.sizes {
                    list.push((i, hh, if i == 0 { 700 } else { 400 }, false));
                }
            }
        }
    }
    let mut r = 1;
    for (i, height, weight, italic) in list {
        let wf = gdi::wface_of(i as u8);
        let ft = gdi::face_font(i as u8, height, weight as u16, italic);
        // NEWTEXTMETRICEX: the font's metrics in a scratch DC.
        let mem = bitmap::create_memory_dc();
        let fo = gdi::new_obj(Obj::Font(ft));
        gdi::select_font(mem, fo);
        let mut tm = [0u8; 96];
        text_metrics(mem as u32, tm.as_mut_ptr() as usize, wide);
        gdi::release_dc(mem);
        gdi::delete_object(fo);
        // NEWTEXTMETRIC's TrueType fields after TEXTMETRIC (56 bytes, 60
        // for W): ntmFlags (NTM_ITALIC 1, NTM_BOLD 0x20, NTM_REGULAR 0x40),
        // ntmSizeEM, ntmCellHeight, ntmAvgWidth.
        if wf.tt {
            let o = if wide { 60 } else { 56 };
            let rd = |k: usize| i32::from_le_bytes(tm[k..k + 4].try_into().unwrap());
            let flags = if italic { 1 } else { 0 } | if weight >= 700 { 0x20 } else { 0 } | if !italic && weight < 700 { 0x40 } else { 0 };
            let (height, internal, ave) = (rd(0), rd(12), rd(20));
            for (i, v) in [flags, 2048, (height - internal) as u32, ave as u32].iter().enumerate() {
                tm[o + 4 * i..o + 4 * i + 4].copy_from_slice(&v.to_le_bytes());
            }
        }
        // ENUMLOGFONTEX: LOGFONT (the cell height, the average width),
        // full name (64), style (32), script (32).
        let mut lf = logfont(&ft, wide);
        let rdtm = |o: usize| i32::from_le_bytes(tm[o..o + 4].try_into().unwrap());
        lf[0..4].copy_from_slice(&rdtm(0).to_le_bytes());
        lf[4..8].copy_from_slice(&rdtm(20).to_le_bytes());
        let style: &[u8] = match (weight >= 700, italic) {
            (false, false) => b"Regular",
            (true, false) => b"Bold",
            (false, true) => b"Italic",
            (true, true) => b"Bold Italic",
        };
        let mut full = wf.name.to_vec();
        if wf.tt && style != b"Regular" {
            full.push(b' ');
            full.extend_from_slice(style);
        }
        let pad = |b: &mut Vec<u8>, s: &[u8], n: usize| {
            if wide {
                for k in 0..n {
                    let c = if k + 1 < n { s.get(k).copied().unwrap_or(0) } else { 0 } as u16;
                    b.extend_from_slice(&c.to_le_bytes());
                }
            } else {
                for k in 0..n {
                    b.push(if k + 1 < n { s.get(k).copied().unwrap_or(0) } else { 0 });
                }
            }
        };
        pad(&mut lf, &full, 64);
        pad(&mut lf, style, 32);
        pad(&mut lf, b"Western", 32);
        // RASTER_FONTTYPE 1, TRUETYPE_FONTTYPE 4.
        let ty = if wf.tt { 4 } else { 1 };
        r = crate::wnd::call_enum_font(f, lf.as_ptr() as usize, tm.as_ptr() as usize, ty, lp);
        if r == 0 {
            break;
        }
    }
    r as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumFontFamiliesA(h: u32, name: usize, f: usize, lp: usize) -> i32 {
    enum_fonts(h, crate::far_str(name).unwrap_or(b""), f, lp, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumFontFamiliesW(h: u32, name: usize, f: usize, lp: usize) -> i32 {
    enum_fonts(h, &wide_str(name).unwrap_or_default(), f, lp, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumFontsA(h: u32, name: usize, f: usize, lp: usize) -> i32 {
    enum_fonts(h, crate::far_str(name).unwrap_or(b""), f, lp, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumFontsW(h: u32, name: usize, f: usize, lp: usize) -> i32 {
    enum_fonts(h, &wide_str(name).unwrap_or_default(), f, lp, true)
}

/// EnumFontFamiliesEx(hdc, LOGFONT, proc, lParam, flags): the face named
/// in the LOGFONT (all faces for an empty name).
#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumFontFamiliesExA(h: u32, lf: usize, f: usize, lp: usize, _fl: u32) -> i32 {
    let name = if lf == 0 { Vec::new() } else { unsafe { crate::cstr((lf + 28) as *const u8) }.to_vec() };
    enum_fonts(h, &name, f, lp, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumFontFamiliesExW(h: u32, lf: usize, f: usize, lp: usize, _fl: u32) -> i32 {
    let name = if lf == 0 { Vec::new() } else { crate::narrow(unsafe { crate::wstr((lf + 28) as *const u16) }) };
    enum_fonts(h, &name, f, lp, true)
}

/// A file name argument (A or W form; a NULL is empty).
fn file_arg(p: usize, wide: bool) -> Vec<u8> {
    match (p, wide) {
        (0, _) => Vec::new(),
        (_, true) => crate::narrow(unsafe { crate::wstr(p as *const u16) }),
        (_, false) => unsafe { crate::cstr(p as *const u8) }.to_vec(),
    }
}

/// A font file PM has loaded (under `src.key`) becomes Windows faces:
/// each family of its fonts one face (a TrueType file's one, a .FON's
/// raster fonts with their cell heights as the face's sizes), a style's
/// file added to a face of that name. EnumFonts lists it if `listed`. A
/// family named as one of the built-in faces stays the built-in one.
/// Returns the number of fonts.
fn add_faces(src: gdi::FontSrc, file: &gpi::fontfile::FontFile, listed: bool) -> i32 {
    gdi::forget_averages();
    let added = gdi::added();
    let mut touched = Vec::new();
    for face in &file.faces {
        let family = crate::narrow(&face.family);
        let style = (face.weight >= 600) as usize + 2 * face.italic as usize;
        let k = match added.iter().position(|a| a.face.name.eq_ignore_ascii_case(&family)) {
            Some(k) => k,
            None => {
                let wf = gdi::WFace { name: alloc::boxed::Box::leak(family.into_boxed_slice()), pm: 5, family: face.pitch_family, tt: file.truetype, charset: face.charset, sizes: &[] };
                added.push(gdi::Added { face: alloc::boxed::Box::leak(alloc::boxed::Box::new(wf)), files: Default::default(), listed: false });
                added.len() - 1
            }
        };
        let a = &mut added[k];
        if !file.truetype && face.height > 0 && !a.face.sizes.contains(&face.height) {
            let mut sizes = a.face.sizes.to_vec();
            sizes.push(face.height);
            sizes.sort_unstable();
            let wf = gdi::WFace { name: a.face.name, pm: 5, family: a.face.family, tt: false, charset: a.face.charset, sizes: alloc::boxed::Box::leak(sizes.into_boxed_slice()) };
            a.face = alloc::boxed::Box::leak(alloc::boxed::Box::new(wf));
        }
        if a.files[style].as_ref().is_none_or(|f| f.key != src.key) {
            a.files[style] = Some(gdi::FontSrc { key: src.key.clone(), data: src.data });
            if !touched.contains(&k) {
                touched.push(k);
            }
        }
        a.listed |= listed;
    }
    for k in touched {
        crate::glyph::forget_added(k);
    }
    file.faces.len() as i32
}

/// AddFontResource(Ex): a TrueType file or a .FON (a bare name is also
/// looked for in PSFONTS), drawn by PM from the file (GpiLoadFonts),
/// as Windows faces (add_faces); EnumFonts lists them unless
/// FR_NOT_ENUM. Returns how many fonts were added: 0 for a file PM
/// cannot draw (a collection, CFF outlines).
fn add_font_resource(name: &[u8], fl: u32) -> i32 {
    const FR_NOT_ENUM: u32 = 0x20;
    let Some((data, path)) = font_head(name) else { return 0 };
    let Some(file) = gpi::fontfile::parse(&data) else { return 0 };
    if file.truetype && file.faces.len() != 1 || unsafe { crate::pm::GpiLoadFonts(crate::hab(), crate::z(&path).as_ptr()) } == 0 {
        return 0;
    }
    add_faces(gdi::FontSrc { key: path, data: None }, &file, fl & FR_NOT_ENUM == 0)
}

/// Take a loaded file's faces away (fonts made from them keep drawing):
/// FALSE if none were added from it.
fn remove_faces(key: &[u8]) -> i32 {
    let mut any = false;
    for a in gdi::added().iter_mut() {
        for f in a.files.iter_mut() {
            if f.as_ref().is_some_and(|f| f.key.eq_ignore_ascii_case(key)) {
                *f = None;
                any = true;
            }
        }
    }
    if any {
        unsafe { crate::pm::GpiUnloadFonts(crate::hab(), crate::z(key).as_ptr()) };
    }
    any as i32
}

// ---- Fonts installed system-wide ----
//
// Windows loads at startup every font its registry lists (HKLM
// SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts, and the Windows 9x
// key): "Tahoma Bold (TrueType)" = TAHOMABD.TTF, a bare name in the
// Fonts folder. Here each is added (as AddFontResource) the first time a
// program asks for its family, or for every face (EnumFonts): Word 2000
// stops when Tahoma, which its setup installs, is not there.

unsafe extern "C" {
    #[link_name = "REGISTRY.RegOpenKeyExA"]
    fn r_RegOpenKeyExA(h: u32, sub: *const u8, opt: u32, sam: u32, out: *mut u32) -> u32;
    #[link_name = "REGISTRY.RegEnumValueA"]
    fn r_RegEnumValueA(h: u32, i: u32, name: *mut u8, nlen: *mut u32, r: u32, ty: *mut u32, data: *mut u8, dlen: *mut u32) -> u32;
    #[link_name = "REGISTRY.RegCloseKey"]
    fn r_RegCloseKey(h: u32) -> u32;
}

/// An installed font: its family (the value's name without "(TrueType)"
/// and the style words), its file, whether it has been added.
struct Installed {
    family: Vec<u8>,
    file: Vec<u8>,
    added: bool,
}

static INSTALLED: Global<Option<Vec<Installed>>> = Global::new(None);

fn family_of(value: &[u8]) -> Vec<u8> {
    let mut v = value;
    if let Some(i) = v.iter().position(|&c| c == b'(') {
        v = &v[..i];
    }
    let mut words: Vec<&[u8]> = v.split(|&c| c == b' ').filter(|w| !w.is_empty()).collect();
    const STYLES: [&[u8]; 6] = [b"Bold", b"Italic", b"Regular", b"Oblique", b"Normal", b"&"];
    while words.len() > 1 && STYLES.iter().any(|s| s.eq_ignore_ascii_case(words[words.len() - 1])) {
        words.pop();
    }
    words.join(&b' ')
}

fn installed() -> &'static mut Vec<Installed> {
    INSTALLED.get().get_or_insert_with(|| {
        let mut v: Vec<Installed> = Vec::new();
        for key in [&b"SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion\\Fonts\0"[..], b"SOFTWARE\\Microsoft\\Windows\\CurrentVersion\\Fonts\0"] {
            let mut h = 0;
            if unsafe { r_RegOpenKeyExA(0x8000_0002, key.as_ptr(), 0, 1, &mut h) } != 0 {
                continue;
            }
            for i in 0.. {
                let (mut name, mut data) = ([0u8; 260], [0u8; 300]);
                let (mut nl, mut dl, mut ty) = (260u32, 300u32, 0u32);
                if unsafe { r_RegEnumValueA(h, i, name.as_mut_ptr(), &mut nl, 0, &mut ty, data.as_mut_ptr(), &mut dl) } != 0 {
                    break;
                }
                let file = &data[..(dl as usize).min(300)];
                let file = &file[..file.iter().position(|&c| c == 0).unwrap_or(file.len())];
                // (Those named "(rs2)" are PM's own faces.)
                if (ty == 1 || ty == 2) && !file.is_empty() && !name[..nl as usize].ends_with(b"(rs2)") && !v.iter().any(|e| e.file.eq_ignore_ascii_case(file)) {
                    v.push(Installed { family: family_of(&name[..nl as usize]), file: file.to_vec(), added: false });
                }
            }
            unsafe { r_RegCloseKey(h) };
        }
        v
    })
}

/// Add the installed fonts of a family (None: all of them) not added yet;
/// those of a built-in face stay the built-in one. Whether any was.
pub fn load_installed(family: Option<&[u8]>) -> bool {
    let mut any = false;
    for e in installed().iter_mut() {
        if e.added || family.is_some_and(|f| !f.eq_ignore_ascii_case(&e.family)) {
            continue;
        }
        e.added = true;
        if gdi::FACES.iter().any(|f| f.name.eq_ignore_ascii_case(&e.family)) {
            continue;
        }
        any |= add_font_resource(&e.file, 0) > 0;
    }
    any
}

/// RemoveFontResource(Ex): the file's faces go.
fn remove_font_resource(name: &[u8]) -> i32 {
    match font_head(name) {
        Some((_, path)) => remove_faces(&path),
        None => 0,
    }
}

/// AddFontMemResourceEx's fonts so far (its handles count them).
static MEM_FONTS: crate::Global<u32> = crate::Global::new(0);

fn mem_key(h: u32) -> Vec<u8> {
    alloc::format!("*MEMFONT{h}").into_bytes()
}

/// AddFontMemResourceEx(data, n, NULL, &count): a font file's bytes (a
/// TrueType file or a .FON) as AddFontResource adds a file, for this
/// process and not listed by EnumFonts; the fonts' count in `count`.
/// Returns a handle for RemoveFontMemResourceEx, 0 for bytes PM cannot
/// draw.
#[unsafe(no_mangle)]
pub extern "stdcall" fn AddFontMemResourceEx(p: usize, n: u32, r: usize, count: usize) -> usize {
    if count != 0 {
        crate::wr32(count, 0, 0);
    }
    if p == 0 || n == 0 || r != 0 || count == 0 {
        return crate::fail(87, 0);
    }
    let data: &'static [u8] = alloc::boxed::Box::leak(unsafe { core::slice::from_raw_parts(p as *const u8, n as usize) }.to_vec().into_boxed_slice());
    let Some(file) = gpi::fontfile::parse(data) else { return 0 };
    let h = *MEM_FONTS.get() + 1;
    let key = mem_key(h);
    if file.truetype && file.faces.len() != 1 || unsafe { crate::pm::Rs2GpiLoadFontData(data.as_ptr(), n, crate::z(&key).as_ptr()) } == 0 {
        return 0;
    }
    *MEM_FONTS.get() = h;
    let fonts = add_faces(gdi::FontSrc { key, data: Some(data) }, &file, false);
    crate::wr32(count, 0, fonts as u32);
    crate::handle(h)
}

/// RemoveFontMemResourceEx(handle): AddFontMemResourceEx's fonts go.
#[unsafe(no_mangle)]
pub extern "stdcall" fn RemoveFontMemResourceEx(h: u32) -> i32 {
    if h == 0 || h > *MEM_FONTS.get() {
        return 0;
    }
    remove_faces(&mem_key(h))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AddFontResourceA(f: usize) -> i32 {
    add_font_resource(&file_arg(f, false), 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AddFontResourceW(f: usize) -> i32 {
    add_font_resource(&file_arg(f, true), 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AddFontResourceExA(f: usize, fl: u32, _r: usize) -> i32 {
    add_font_resource(&file_arg(f, false), fl)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AddFontResourceExW(f: usize, fl: u32, _r: usize) -> i32 {
    add_font_resource(&file_arg(f, true), fl)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RemoveFontResourceA(f: usize) -> i32 {
    remove_font_resource(&file_arg(f, false))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RemoveFontResourceW(f: usize) -> i32 {
    remove_font_resource(&file_arg(f, true))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RemoveFontResourceExA(f: usize, _fl: u32, _r: usize) -> i32 {
    remove_font_resource(&file_arg(f, false))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RemoveFontResourceExW(f: usize, _fl: u32, _r: usize) -> i32 {
    remove_font_resource(&file_arg(f, true))
}


/// A font file named as Windows names one (a bare name also looked for
/// in PSFONTS): its bytes and OS/2 path.
fn font_file(name: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    font_read(name, crate::emf::read_path)
}

/// As font_file, but of a TrueType file only what names its font.
fn font_head(name: &[u8]) -> Option<(Vec<u8>, Vec<u8>)> {
    font_read(name, |p| crate::emf::read_parts(p, gpi::fontfile::head).or_else(|| crate::emf::read_path(p)))
}

fn font_read(name: &[u8], read: impl Fn(&[u8]) -> Option<Vec<u8>>) -> Option<(Vec<u8>, Vec<u8>)> {
    let path: Vec<u8> = name.iter().map(|&c| if c == b'/' { b'\\' } else { c }).collect();
    let bare = !path.iter().any(|&c| c == b'\\' || c == b':');
    read(&path).map(|d| (d, path.clone())).or_else(|| {
        if !bare {
            return None;
        }
        // A bare name is also looked for in Windows' Fonts folder (where
        // installers copy a font before adding it: Office 2000's setup
        // does Tahoma.TTF so), then in PSFONTS.
        let fonts = crate::kern::windows_dir().map(|mut w| {
            w.extend_from_slice(b"\\FONTS\\");
            w.extend_from_slice(&path);
            w
        });
        if let Some(d) = fonts.as_ref().and_then(|f| read(f)) {
            return Some((d, fonts.unwrap()));
        }
        let ps = crate::glyph::psfonts_path(&path);
        read(&ps).map(|d| (d, ps))
    })
}

/// GetFontResourceInfo(W)(file, size, buffer, type): what a font file
/// (TrueType, OpenType, a collection or a .FON; a bare name also looked
/// for in Windows' Fonts folder and PSFONTS) holds, by type: 0 the number of fonts, 1 its
/// description (full names joined with " & ", or a .FON's), 2 a LOGFONT
/// of each font (height and width 0 for a scalable one), 3 whether it is
/// TrueType, 4 a TrueType file's path, 5 whether it was removed (never).
/// `size` gives the buffer's bytes and gets those needed (all that's
/// done for 0 or no buffer); too few is ERROR_INSUFFICIENT_BUFFER.
fn font_resource_info(name: Vec<u8>, size: u32, p: u32, ty: u32, wide: bool) -> i32 {
    const ERROR_FILE_NOT_FOUND: u32 = 2;
    const ERROR_INVALID_PARAMETER: u32 = 87;
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
    let fail = |e: u32| crate::fail(e, 0);
    if size == 0 || name.is_empty() {
        return fail(ERROR_INVALID_PARAMETER);
    }
    let Some((data, path)) = font_file(&name) else { return fail(ERROR_FILE_NOT_FOUND) };
    let Some(file) = gpi::fontfile::parse(&data) else { return fail(ERROR_INVALID_PARAMETER) };
    let text = |w: &[u16]| -> Vec<u8> {
        let mut b = Vec::new();
        if wide {
            for &c in w.iter().chain([0u16].iter()) {
                b.extend_from_slice(&c.to_le_bytes());
            }
        } else {
            b.extend(crate::narrow(w));
            b.push(0);
        }
        b
    };
    let out: Vec<u8> = match ty {
        0 => (file.faces.len() as u32).to_le_bytes().to_vec(),
        1 => text(&file.description),
        2 => {
            let mut b = Vec::new();
            for f in &file.faces {
                for v in [f.height, f.width, 0, 0, f.weight] {
                    b.extend_from_slice(&v.to_le_bytes());
                }
                // OUT_TT_PRECIS for a TrueType face.
                let out_precis = if file.truetype { 4 } else { 0 };
                b.extend_from_slice(&[f.italic as u8, f.underline as u8, f.strikeout as u8, f.charset, out_precis, 0, 0, f.pitch_family]);
                let n = f.family.len().min(31);
                let mut face = text(&f.family[..n]);
                face.resize(if wide { 64 } else { 32 }, 0);
                b.extend(face);
            }
            b
        }
        3 => (file.truetype as u32).to_le_bytes().to_vec(),
        4 if file.truetype => text(&crate::to_wide(&path)),
        5 => 0u32.to_le_bytes().to_vec(),
        _ => return fail(ERROR_INVALID_PARAMETER),
    };
    let have = crate::rd32(size as usize, 0) as usize;
    crate::wr32(size as usize, 0, out.len() as u32);
    if have == 0 || p == 0 {
        return 1;
    }
    if have < out.len() {
        return fail(ERROR_INSUFFICIENT_BUFFER);
    }
    unsafe { core::ptr::copy_nonoverlapping(out.as_ptr(), p as *mut u8, out.len()) };
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetFontResourceInfoW(name: usize, size: u32, p: u32, ty: u32) -> i32 {
    let n = if name == 0 { Vec::new() } else { crate::narrow(unsafe { crate::wstr(name as *const u16) }) };
    font_resource_info(n, size, p, ty, true)
}

/// The A form (NT's GetFontResourceInfo): an ANSI name, strings and
/// LOGFONTAs.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetFontResourceInfo(name: usize, size: u32, p: u32, ty: u32) -> i32 {
    let n = if name == 0 { Vec::new() } else { unsafe { crate::cstr(name as *const u8) }.to_vec() };
    font_resource_info(n, size, p, ty, false)
}

// ---- The device ----

/// GetDeviceCaps: PM's display (true colour, or 256 colours with a
/// palette), 96 dots per inch.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetDeviceCaps(h: u32, i: i32) -> i32 {
    if let Some(v) = crate::emf::caps(h16(h), i) { return v; }
    if let Some(v) = crate::print::caps(h16(h), i as u16) {
        return v as i32;
    }
    let q = |v| unsafe { WinQuerySysValue(HWND_DESKTOP, v) };
    let bits = display_bits();
    let pal = bits == 8;
    match i {
        0 => 0x400,      // DRIVERVERSION
        2 => 1,          // TECHNOLOGY: DT_RASDISPLAY
        4 => q(SV_CXSCREEN) * 254 / 960,
        6 => q(SV_CYSCREEN) * 254 / 960,
        8 => q(SV_CXSCREEN),
        10 => q(SV_CYSCREEN),
        12 => if pal { 8 } else { 32 }, // BITSPIXEL
        14 => 1,         // PLANES
        16 => 0,         // NUMBRUSHES
        18 => 0,         // NUMPENS
        20 => 0,         // NUMMARKERS
        22 => 0,         // NUMFONTS
        24 if pal => 20, // NUMCOLORS
        24 => -1,
        26 => 0,         // PDEVICESIZE
        28 => 0xff,      // CURVECAPS
        30 => 0xfe,      // LINECAPS
        32 => 0xff,      // POLYGONALCAPS
        34 => 0x7807,    // TEXTCAPS
        36 => 1,         // CLIPCAPS
        // RASTERCAPS: BITBLT, BITMAP64, GDI20_OUTPUT, DI_BITMAP,
        // DIBTODEV, STRETCHBLT, STRETCHDIB (and PALETTE).
        38 => 0x0001 | 0x0008 | 0x0010 | 0x0080 | 0x0200 | 0x0800 | 0x2000 | if pal { 0x0100 } else { 0 },
        40 | 42 => 36,   // ASPECTX, ASPECTY
        44 => 51,        // ASPECTXY
        88 | 90 => 96,   // LOGPIXELSX/Y
        104 if pal => 256, // SIZEPALETTE
        106 if pal => 20,  // NUMRESERVED
        108 => if pal { 18 } else { 24 }, // COLORRES
        116 => 60,       // VREFRESH
        117 => q(SV_CYSCREEN),
        118 => q(SV_CXSCREEN),
        120 => 0,        // SHADEBLENDCAPS
        _ => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateCompatibleDC(_h: u32) -> usize {
    crate::handle(bitmap::create_memory_dc() as u32)
}

/// CreateDC and CreateIC: the display (a memory DC: the screen itself
/// is PM's); printers are not reached this way yet.
/// CreateDC / CreateIC: a printer's DC (print.rs), or a memory DC for
/// the display.
fn create_dc(d: usize, dev: usize, o: usize, dm: usize, wide: bool, output: bool) -> u32 {
    let s = |p: u32| -> Vec<u8> { if wide { crate::wide_str(p as usize).unwrap_or_default() } else { crate::far_str(p as usize).unwrap_or(b"").to_vec() } };
    // (A DEVMODEW's fields after the device name are DEVMODEA's 32 bytes
    // further on.)
    let dm = if wide && dm != 0 { dm + 32 } else { dm };
    // The display by a monitor's device name (\\.\DISPLAY1, as
    // EnumDisplayDevices and GetMonitorInfo name it; Java's AWT asks so):
    // the screen's DC, as GetDC(NULL) gives.
    let display = |n: &[u8]| n.len() >= 11 && n[..11].eq_ignore_ascii_case(b"\\\\.\\DISPLAY");
    if display(&s(d as u32)) || display(&s(dev as u32)) || s(d as u32).eq_ignore_ascii_case(b"DISPLAY") {
        let h = crate::wnd::get_dc(0);
        if h != 0 {
            DISPLAY_DCS.get().push(h);
            return h as u32;
        }
    }
    match crate::print::create(&s(d as u32), &s(dev as u32), &s(o as u32), dm, output) {
        Some(h) => h as u32,
        None => bitmap::create_memory_dc() as u32,
    }
}

/// The screen DCs CreateDC made (DeleteDC lets them go).
static DISPLAY_DCS: Global<Vec<u16>> = Global::new(Vec::new());

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateDCA(d: usize, dev: usize, o: usize, i: usize) -> usize {
    crate::handle(create_dc(d, dev, o, i, false, true))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateDCW(d: usize, dev: usize, o: usize, i: usize) -> usize {
    crate::handle(create_dc(d, dev, o, i, true, true))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateICA(d: usize, dev: usize, o: usize, i: usize) -> usize {
    crate::handle(create_dc(d, dev, o, i, false, false))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateICW(d: usize, dev: usize, o: usize, i: usize) -> usize {
    crate::handle(create_dc(d, dev, o, i, true, false))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeleteDC(h: u32) -> i32 {
    let hdc = h16(h);
    if crate::print::is_printer(hdc) {
        gdi::release_dc(hdc);
        crate::print::close(hdc);
        return 1;
    }
    let ds = DISPLAY_DCS.get();
    if let Some(i) = ds.iter().position(|&x| x == hdc) {
        ds.remove(i);
        return gdi::release_dc(hdc) as i32;
    }
    if dc(hdc).is_some_and(|d| d.kind != DcKind::Memory) {
        return 0;
    }
    gdi::release_dc(hdc) as i32
}

// ---- Clipping and regions ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn IntersectClipRect(h: u32, l: i32, t: i32, r: i32, b: i32) -> i32 {
    if crate::tracing() {
        trace(format_args!("W32 IntersectClipRect {h:#x} {l},{t},{r},{b}"));
    }
    crate::emf::intersect_clip(h16(h), [l, t, r, b]);
    let Some(d) = dc(h16(h)) else { return 0 };
    let rc = gdi::pm_rect(d, [l, t, r, b]);
    d.clipped = true;
    unsafe { GpiIntersectClipRectangle(d.hps, &rc) as i32 }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ExcludeClipRect(h: u32, l: i32, t: i32, r: i32, b: i32) -> i32 {
    crate::emf::exclude_clip(h16(h), [l, t, r, b]);
    let Some(d) = dc(h16(h)) else { return 0 };
    let rc = gdi::pm_rect(d, [l, t, r, b]);
    d.clipped = true;
    unsafe { GpiExcludeClipRectangle(d.hps, &rc) as i32 }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SelectClipRgn(h: u32, r: u32) -> i32 {
    if crate::tracing() {
        trace(format_args!("W32 SelectClipRgn {h:#x} {r:#x} {:?}", region::rects(h16(r))));
    }
    crate::emf::select_clip_rgn(h16(h), &if r == 0 { Vec::new() } else { region::rects(h16(r)).unwrap_or_default() }, 5);
    region::select_clip(h16(h), h16(r)) as i32
}

/// ExtSelectClipRgn(hdc, hrgn, mode): the DC's clip region combined with
/// a region in device units (RGN_AND 1, OR 2, XOR 3, DIFF 4, COPY 5); no
/// region only with RGN_COPY.
#[unsafe(no_mangle)]
pub extern "stdcall" fn ExtSelectClipRgn(h: u32, r: u32, mode: i32) -> i32 {
    let hdc = h16(h);
    if mode == 5 {
        return SelectClipRgn(h, r);
    }
    let with = region::rects(h16(r));
    if crate::tracing() {
        trace(format_args!("W32 ExtSelectClipRgn {h:#x} {r:#x} {with:?} mode {mode}"));
    }
    let Some(with) = with.filter(|_| dc(hdc).is_some() && (1..=4).contains(&mode)) else { return 0 };
    crate::emf::select_clip_rgn(hdc, &with, mode);
    // Without a clip region all of the DC's surface is the clip.
    let cur = region::clip_of(hdc).unwrap_or_else(|| region::rect(-0x4000, -0x4000, 0x4000, 0x4000));
    let n = region::new(region::combine(&cur, &with, mode as u16));
    let k = region::select_clip(hdc, n);
    gdi::delete_object(n);
    k as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetClipBox(h: u32, r: usize) -> i32 {
    let Some(d) = dc(h16(h)) else { return 0 };
    let mut rc = RectL::default();
    let kind = unsafe { GpiQueryClipBox(d.hps, &mut rc) };
    let (l, t) = gdi::to_log(d, rc.l, d.height - rc.t - 1);
    let (rr, b) = gdi::to_log(d, rc.r + 1, d.height - rc.b);
    write_rect(r, [l.min(rr), t.min(b), l.max(rr), t.max(b)]);
    if (1..=3).contains(&kind) { kind } else { 2 }
}

/// GetClipRgn(hdc, hrgn): 1 with the DC's clip region copied into
/// `hrgn` (device units), 0 when the DC has none, -1 on error.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetClipRgn(h: u32, r: u32) -> i32 {
    if dc(h16(h)).is_none() || region::region(h16(r)).is_none() {
        return -1;
    }
    match region::clip_of(h16(h)) {
        Some(rs) => {
            region::set(h16(r), rs);
            1
        }
        None => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OffsetClipRgn(h: u32, x: i32, y: i32) -> i32 {
    let Some(d) = dc(h16(h)) else { return 0 };
    let (x0, y0) = gdi::to_dev(d, 0, 0);
    let (x1, y1) = gdi::to_dev(d, x, y);
    let p = PointL { x: x1 - x0, y: -(y1 - y0) };
    unsafe { GpiOffsetClipRegion(d.hps, &p) as i32 }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PtVisible(h: u32, x: i32, y: i32) -> i32 {
    let Some(d) = dc(h16(h)) else { return 0 };
    let mut rc = RectL::default();
    unsafe { GpiQueryClipBox(d.hps, &mut rc) };
    let p = gdi::pm_pt(d, x, y);
    (p.x >= rc.l && p.x <= rc.r && p.y >= rc.b && p.y <= rc.t) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RectVisible(h: u32, r: usize) -> i32 {
    let Some(q) = read_rect(r) else { return 0 };
    let Some(d) = dc(h16(h)) else { return 0 };
    let mut rc = RectL::default();
    unsafe { GpiQueryClipBox(d.hps, &mut rc) };
    let p = gdi::pm_rect(d, q);
    (p.l <= rc.r && p.r > rc.l && p.b <= rc.t && p.t > rc.b) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateRectRgn(l: i32, t: i32, r: i32, b: i32) -> usize {
    if crate::tracing() {
        trace(format_args!("W32 CreateRectRgn {l},{t},{r},{b}"));
    }
    crate::handle(region::new(region::rect(l, t, r, b)) as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateRectRgnIndirect(p: usize) -> usize {
    let r = read_rect(p).unwrap_or([0; 4]);
    CreateRectRgn(r[0], r[1], r[2], r[3])
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateEllipticRgn(l: i32, t: i32, r: i32, b: i32) -> usize {
    crate::handle(region::new(region::ellipse(l, t, r, b)) as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateEllipticRgnIndirect(p: usize) -> usize {
    let r = read_rect(p).unwrap_or([0; 4]);
    CreateEllipticRgn(r[0], r[1], r[2], r[3])
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreatePolygonRgn(p: usize, n: i32, mode: i32) -> usize {
    let pts = read_pts(p, n);
    if pts.len() < 3 {
        return crate::handle(region::new(Vec::new()) as u32);
    }
    crate::handle(region::new(region::polygons(&[pts], mode as u16)) as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreatePolyPolygonRgn(p: usize, c: usize, n: i32, mode: i32) -> usize {
    crate::handle(region::new(region::polygons(&poly_counts(p, c, n), mode as u16)) as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateRoundRectRgn(l: i32, t: i32, r: i32, b: i32, w: i32, h: i32) -> usize {
    let (w, h) = (w.min(r - l), h.min(b - t));
    let mut v = region::combine(&region::rect(l + w / 2, t, r - w / 2, b), &region::rect(l, t + h / 2, r, b - h / 2), 2);
    for (x, y) in [(l, t), (r - w, t), (l, b - h), (r - w, b - h)] {
        v = region::combine(&v, &region::ellipse(x, y, x + w, y + h), 2);
    }
    crate::handle(region::new(v) as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CombineRgn(d: u32, s1: u32, s2: u32, m: i32) -> i32 {
    let Some(r1) = region::region(h16(s1)) else { return 0 };
    let r = if m == 5 {
        r1
    } else {
        let Some(r2) = region::region(h16(s2)) else { return 0 };
        region::combine(&r1, &r2, m as u16)
    };
    if crate::tracing() {
        trace(format_args!("W32 CombineRgn {d:#x} {s1:#x} {s2:#x} mode {m} -> {r:?}"));
    }
    region::set(h16(d), r) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EqualRgn(a: u32, b: u32) -> i32 {
    match (region::region(h16(a)), region::region(h16(b))) {
        (Some(p), Some(q)) => region::combine(&p, &q, 3).is_empty() as i32,
        _ => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OffsetRgn(h: u32, dx: i32, dy: i32) -> i32 {
    let Some(r) = region::region(h16(h)) else { return 0 };
    region::set(h16(h), r.iter().map(|q| [q[0] + dx, q[1] + dy, q[2] + dx, q[3] + dy]).collect()) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetRgnBox(h: u32, p: usize) -> i32 {
    let Some(r) = region::region(h16(h)) else { return 0 };
    write_rect(p, region::bounds(&r));
    region::kind(&r) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PtInRegion(h: u32, x: i32, y: i32) -> i32 {
    region::region(h16(h)).is_some_and(|r| r.iter().any(|q| x >= q[0] && x < q[2] && y >= q[1] && y < q[3])) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RectInRegion(h: u32, p: usize) -> i32 {
    let q = read_rect(p).unwrap_or([0; 4]);
    region::region(h16(h)).is_some_and(|r| !region::combine(&r, &region::rect(q[0], q[1], q[2], q[3]), 1).is_empty()) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetRectRgn(h: u32, l: i32, t: i32, r: i32, b: i32) -> i32 {
    region::set(h16(h), region::rect(l, t, r, b));
    1
}

/// GetRegionData(hrgn, size, RGNDATA): RGNDATAHEADER (dwSize, iType,
/// nCount, nRgnSize, rcBound) and the rectangles.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetRegionData(h: u32, size: u32, p: usize) -> u32 {
    let Some(r) = region::region(h16(h)) else { return 0 };
    let need = 32 + 16 * r.len() as u32;
    if p == 0 || size < need {
        return need;
    }
    for (o, v) in [(0, 32), (4, 1), (8, r.len() as u32), (12, 16 * r.len() as u32)] {
        crate::wr32(p, o, v);
    }
    write_rect(p + 16, region::bounds(&r));
    for (i, q) in r.iter().enumerate() {
        write_rect(p + 32 + (16 * i as u32) as usize, *q);
    }
    need
}

/// ExtCreateRegion(xform, size, RGNDATA): the rectangles (no transform).
#[unsafe(no_mangle)]
pub extern "stdcall" fn ExtCreateRegion(_x: usize, _size: u32, p: usize) -> usize {
    if crate::tracing() && p != 0 {
        let r = |o: u32| unsafe { ((p + crate::handle(o)) as *const i32).read_unaligned() };
        trace(format_args!("W32 ExtCreateRegion n {} bound {},{},{},{}", r(8), r(16), r(20), r(24), r(28)));
    }
    if p == 0 {
        return 0;
    }
    let n = crate::rd32(p, 8);
    let v = (0..n.min(65536)).filter_map(|i| read_rect(p + 32 + crate::handle(16 * i))).collect();
    crate::handle(region::new(region::combine(&v, &Vec::new(), 2)) as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FillRgn(h: u32, r: u32, br: u32) -> i32 {
    if crate::tracing() {
        trace(format_args!("W32 FillRgn {h:#x} {:?} brush {br:#x}", region::rects(h16(r))));
    }
    let hdc = h16(h);
    let Some(rs) = region::region(h16(r)) else { return 0 };
    // The DC's ROP2 combines brush and screen (Access highlights a field's
    // selected text with two fills), as a pattern blit's code: ROP2's
    // table is (pattern, destination), a ROP3's (pattern, source, dest.).
    let rop = dc(hdc).map_or(12, |d| d.s.rop2.wrapping_sub(1) as u32 & 15);
    drawing(hdc, hdc, || {
        if rop == 12 {
            for q in rs {
                gdi::fill_rect(hdc, q, h16(br));
            }
        } else if let Some(d) = dc(hdc) {
            let code = (rop & 3) * 0x05 | (rop >> 2) * 0x50;
            let old = core::mem::replace(&mut d.s.brush, h16(br));
            for q in rs {
                bitmap::blit(hdc, q[0], q[1], q[2] - q[0], q[3] - q[1], 0, 0, 0, code << 16);
            }
            if let Some(d) = dc(hdc) {
                d.s.brush = old;
            }
        }
    });
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PaintRgn(h: u32, r: u32) -> i32 {
    let br = gdi::brush_of(h16(h));
    FillRgn(h, r, br as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn InvertRgn(h: u32, r: u32) -> i32 {
    if crate::tracing() {
        trace(format_args!("W32 InvertRgn {h:#x} {:?}", region::rects(h16(r))));
    }
    let hdc = h16(h);
    let Some(rs) = region::region(h16(r)) else { return 0 };
    drawing(hdc, hdc, || {
        for q in rs {
            gdi::invert(hdc, q);
        }
    });
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FrameRgn(h: u32, r: u32, br: u32, w: i32, hh: i32) -> i32 {
    let hdc = h16(h);
    let Some(r) = region::region(h16(r)) else { return 0 };
    let shift = |dx: i32, dy: i32| -> region::Rects { r.iter().map(|q| [q[0] + dx, q[1] + dy, q[2] + dx, q[3] + dy]).collect() };
    let mut inner = r.clone();
    for (dx, dy) in [(w, 0), (-w, 0), (0, hh), (0, -hh)] {
        inner = region::combine(&inner, &shift(dx, dy), 1);
    }
    drawing(hdc, hdc, || {
        for q in region::combine(&r, &inner, 4) {
            gdi::fill_rect(hdc, q, h16(br));
        }
    });
    1
}

// ---- Bitmaps ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateCompatibleBitmap(h: u32, w: i32, hh: i32) -> usize {
    let mono = dc(h16(h)).is_some_and(|d| d.kind == DcKind::Memory) && bitmap::is_mono(h16(h));
    crate::handle(new_bitmap(w.max(1), hh.max(1), if mono { 1 } else { display_bits() }) as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateDiscardableBitmap(h: u32, w: i32, hh: i32) -> usize {
    CreateCompatibleBitmap(h, w, hh)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateBitmap(w: i32, h: i32, planes: u32, bpp: u32, bits: *const u8) -> usize {
    crate::handle(bitmap::create_bitmap(w, h, (planes * bpp) as u16, bits))
}

/// BITMAP: bmType, bmWidth, bmHeight, bmWidthBytes, bmPlanes,
/// bmBitsPixel, bmBits.
#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateBitmapIndirect(p: usize) -> usize {
    if p == 0 {
        return 0;
    }
    let bpp = crate::rd16(p, 16) * crate::rd16(p, 18);
    crate::handle(bitmap::create_bitmap(crate::rd32(p, 4) as i32, crate::rd32(p, 8) as i32, bpp, crate::rdw(p, crate::at(20, 24)) as *const u8))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetBitmapBits(h: u32, n: u32, p: *const u8) -> i32 {
    bitmap::set_ddb_bits(h16(h), p, n as usize) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetBitmapBits(h: u32, n: i32, p: *mut u8) -> i32 {
    bitmap::get_ddb_bits(h16(h), p, n.max(0) as usize) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetBitmapDimensionEx(_h: u32, p: usize) -> i32 {
    write_point(p, (0, 0));
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetBitmapDimensionEx(_h: u32, _x: i32, _y: i32, p: usize) -> i32 {
    write_point(p, (0, 0));
    1
}

/// SetDIBits(hdc, hbm, start, scans, bits, bmi, usage).
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetDIBits(hdc: u32, hbm: u32, start: u32, scans: u32, bits: *const u8, bmi: *const u8, usage: u32) -> i32 {
    if bits.is_null() || bmi.is_null() {
        return 0;
    }
    let b = h16(hbm);
    if let Some(n) = copy_dib32(b, bmi, bits as *mut u8, start as i32, scans as i32, true) {
        upload(b);
        return n;
    }
    let (hdr, data) = normalize_dib(h16(hdc), bmi, bits, usage as u16, scans as i32);
    let r = bitmap::with_ps(b, |hps, _| unsafe { GpiSetBitmapBits(hps, start as i32, scans as i32, data.as_ptr(), hdr.as_ptr()) }).unwrap_or(0).max(0);
    if section(b).is_some() {
        download(b);
    }
    r
}

/// GetDIBits(hdc, hbm, start, scans, bits, bmi, usage): no bits, the
/// header is filled in.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetDIBits(_hdc: u32, hbm: u32, start: u32, scans: u32, bits: *mut u8, bmi: *mut u8, _usage: u32) -> i32 {
    if crate::tracing() {
        trace(format_args!("W32 GetDIBits {hbm:#x} {start}+{scans} bits {bits:p}"));
    }
    let b = h16(hbm);
    let Some((_, w, bh, bpp)) = bitmap::bitmap_of(b) else { return 0 };
    if bmi.is_null() {
        return 0;
    }
    if section(b).is_some() {
        upload(b);
    }
    let cb = l32(bmi, 0) as usize;
    if cb >= 16 && (bits.is_null() || w16(bmi, 14) == 0) {
        // A bitmap of the display's format has the depth GetDeviceCaps
        // gives (BITSPIXEL 32 unless PM runs at 256 colours): Java's AWT
        // learns the screen's pixel format so.
        let screen = if display_bits() == 8 { 8 } else { 32 };
        let sbpp = section(b).map_or(if bpp == 1 { 1 } else if bpp == display_bits() { screen } else { 24 }, |s| s.bpp);
        unsafe {
            (bmi.add(4) as *mut u32).write_unaligned(w as u32);
            (bmi.add(8) as *mut u32).write_unaligned(bh as u32);
            (bmi.add(12) as *mut u16).write_unaligned(1);
            if w16(bmi, 14) == 0 {
                (bmi.add(14) as *mut u16).write_unaligned(sbpp);
            }
            if cb >= 24 {
                let stride = (w as usize * w16(bmi, 14) as usize).div_ceil(32) * 4;
                (bmi.add(16) as *mut u32).write_unaligned(0);
                (bmi.add(20) as *mut u32).write_unaligned((stride * bh as usize) as u32);
            }
        }
        if bits.is_null() {
            return bh;
        }
    }
    // BI_BITFIELDS asked of 16 or 32 bits: the masks are filled in (they
    // follow the header), as Windows does.
    let (_, _, qbpp, comp) = dib_fields(bmi);
    if comp == 3 && matches!(qbpp, 16 | 32) && cb == 40 {
        let m: [u32; 3] = if qbpp == 16 { [0xf800, 0x07e0, 0x001f] } else { [0xff_0000, 0xff00, 0xff] };
        for (i, v) in m.iter().enumerate() {
            unsafe { (bmi.add(40 + 4 * i) as *mut u32).write_unaligned(*v) };
        }
    }
    if let Some(n) = copy_dib32(b, bmi, bits, start as i32, scans as i32, false) {
        return n;
    }
    read_dib(b, bmi, bits, start as i32, scans as i32)
}

/// CreateDIBitmap(hdc, header, init, bits, bmi, usage).
#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateDIBitmap(hdc: u32, hdr: *const u8, init: u32, bits: *const u8, bmi: *const u8, usage: u32) -> usize {
    if hdr.is_null() {
        return 0;
    }
    let (w, h, bpp, _) = dib_fields(hdr);
    let mono = bpp == 1 && dc(h16(hdc)).is_none_or(|d| d.kind == DcKind::Memory && bitmap::is_mono(h16(hdc)));
    let b = new_bitmap(w.max(1), h.unsigned_abs().max(1) as i32, if mono { 1 } else { display_bits() });
    if b != 0 && init & CBM_INIT != 0 && !bits.is_null() && !bmi.is_null() {
        SetDIBits(hdc, b as u32, 0, h.unsigned_abs(), bits, bmi, usage);
    }
    crate::handle(b as u32)
}

/// SetDIBitsToDevice(hdc, x, y, w, h, sx, sy, start, scans, bits, bmi,
/// usage): the bits hold rows start.. of the DIB (counted from the
/// bottom).
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetDIBitsToDevice(h: u32, x: i32, y: i32, w: u32, hh: u32, sx: i32, sy: i32, start: u32, scans: u32, bits: *const u8, bmi: *const u8, usage: u32) -> i32 {
    if crate::tracing() {
        trace(format_args!("W32 SetDIBitsToDevice {h:#x} {x},{y} {w}x{hh} from {sx},{sy} scans {start}+{scans} of {}", if bmi.is_null() { 0 } else { dib_fields(bmi).1 }));
    }
    if bmi.is_null() || bits.is_null() {
        return 0;
    }
    let hdc = h16(h);
    let (_, dib_h, _, _) = dib_fields(bmi);
    let (w, hh) = (w as i32, hh as i32);
    // In the normalized (bottom-up) rows given: the source's bottom row.
    // A bottom-up DIB's sy counts from its bottom (the lower-left corner,
    // as Windows has it); a top-down one's from its top.
    let (scans, start) = (scans as i32, start as i32);
    let sy_bu = if dib_h > 0 { sy - start } else { dib_h.abs() - sy - hh - start };
    let (hdr, data) = normalize_dib(hdc, bmi, bits, usage as u16, scans);
    if start == 0 && scans >= dib_h.abs() {
        crate::emf::dib(hdc, x, y, w, hh, [sx, dib_h.abs() - sy - hh, w, hh], &hdr, &data, 0x00cc_0020);
    }
    drawing(hdc, hdc, || {
        let Some(d) = dc(hdc) else { return 0 };
        let (dh, hps) = (d.height, d.hps);
        let (x, y) = gdi::to_dev(d, x, y);
        bitmap::blit_colors(hdc);
        let mono = bitmap::dib_for_mono(hdc, &hdr, &data);
        let (hdr, data, rop) = match &mono {
            Some((h, d)) => (h, d, bitmap::invert_src(0xcc)),
            None => (&hdr, &data, 0xcc),
        };
        let pts = [
            PointL { x, y: dh - y - hh },
            PointL { x: x + w - 1, y: dh - y - 1 },
            PointL { x: sx, y: sy_bu },
            PointL { x: sx + w, y: sy_bu + hh },
        ];
        unsafe { GpiDrawBits(hps, data.as_ptr(), hdr.as_ptr(), 4, pts.as_ptr(), rop as i32, 2) };
        scans
    })
}

/// StretchDIBits(hdc, x, y, w, h, sx, sy, sw, sh, bits, bmi, usage, rop).
#[unsafe(no_mangle)]
pub extern "stdcall" fn StretchDIBits(h: u32, x: i32, y: i32, w: i32, hh: i32, sx: i32, sy: i32, sw: i32, sh: i32, bits: *const u8, bmi: *const u8, usage: u32, rop: u32) -> i32 {
    if crate::tracing() {
        let (bw, bh, bpp, _) = if bmi.is_null() { (0, 0, 0, 0) } else { dib_fields(bmi) };
        trace(format_args!("W32 StretchDIBits {h:#x} {x},{y} {w}x{hh} from {sx},{sy} {sw}x{sh} of {bw}x{bh}x{bpp} rop {rop:#x}"));
    }
    if bmi.is_null() || bits.is_null() {
        return 0;
    }
    let hdc = h16(h);
    let (_, dib_h, _, _) = dib_fields(bmi);
    let (hdr, data) = normalize_dib(hdc, bmi, bits, usage as u16, dib_h.abs());
    crate::emf::dib(hdc, x, y, w, hh, [sx, sy, sw, sh], &hdr, &data, rop);
    drawing(hdc, hdc, || {
        let Some(d) = dc(hdc) else { return 0 };
        let (dh, hps) = (d.height, d.hps);
        // A negative width or height mirrors the picture.
        let r = gdi::dev_rect(d, [x, y, x + w, y + hh]);
        let (dx, dy, dw, dhh) = (r[0], r[1], r[2] - r[0], r[3] - r[1]);
        bitmap::blit_colors(hdc);
        let mono = bitmap::dib_for_mono(hdc, &hdr, &data);
        let (hdr, data, rop3) = match &mono {
            Some((h, d)) => (h, d, bitmap::invert_src((rop >> 16) as u8)),
            None => (&hdr, &data, (rop >> 16) as u8),
        };
        let flip_x = (w < 0) != (sw < 0);
        let flip_y = (hh < 0) != (sh < 0);
        let (sx0, sw) = if sw < 0 { (sx + sw, -sw) } else { (sx, sw) };
        let (sy0, sh) = if sh < 0 { (sy + sh, -sh) } else { (sy, sh) };
        let syb = dib_h.abs() - sy0 - sh;
        let mut pts = [
            PointL { x: dx, y: dh - dy - dhh },
            PointL { x: dx + dw - 1, y: dh - dy - 1 },
            PointL { x: sx0, y: syb },
            PointL { x: sx0 + sw, y: syb + sh },
        ];
        if flip_x {
            pts.swap(0, 1);
            let (a, b) = (pts[0].y, pts[1].y);
            pts[0].y = b;
            pts[1].y = a;
        }
        if flip_y {
            let (a, b) = (pts[0].y, pts[1].y);
            pts[0].y = b;
            pts[1].y = a;
        }
        unsafe { GpiDrawBits(hps, data.as_ptr(), hdr.as_ptr(), 4, pts.as_ptr(), rop3 as i32, 2) };
        sh
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn BitBlt(h: u32, x: i32, y: i32, w: i32, hh: i32, src: u32, sx: i32, sy: i32, rop: u32) -> i32 {
    if crate::tracing() {
        trace(format_args!("W32 BitBlt {h:#x} {x},{y} {w}x{hh} from {src:#x} {sx},{sy} rop {rop:#x}"));
    }
    let (dst, src) = (h16(h), h16(src));
    drawing(dst, src, || {
        crate::emf::blt(dst, x, y, w, hh, src, sx, sy, w, hh, rop);
        bitmap::blt(dst, x, y, w, hh, src, sx, sy, w, hh, rop) as i32
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn StretchBlt(h: u32, x: i32, y: i32, w: i32, hh: i32, src: u32, sx: i32, sy: i32, sw: i32, sh: i32, rop: u32) -> i32 {
    if crate::tracing() {
        trace(format_args!("W32 StretchBlt {h:#x} {x},{y} {w}x{hh} from {src:#x} {sx},{sy} {sw}x{sh} rop {rop:#x}"));
    }
    let (dst, src) = (h16(h), h16(src));
    drawing(dst, src, || {
        crate::emf::blt(dst, x, y, w, hh, src, sx, sy, sw, sh, rop);
        bitmap::blt(dst, x, y, w, hh, src, sx, sy, sw, sh, rop) as i32
    })
}

/// MaskBlt: the foreground ROP (the low 24 bits of `rop`) where the
/// monochrome mask is 1, the background ROP (its high byte) where it is
/// 0. Both results are made in bitmaps from a copy of the target, the
/// mask cuts each down to its pels (a monochrome source gives the text
/// colour for 0s and the background colour for 1s) and their OR goes
/// back. (Qt, Delphi's CLX, draws transparent labels so: the text on a
/// black pixmap, MAKEROP4(D, SRCCOPY) with the text's mask.)
#[unsafe(no_mangle)]
pub extern "stdcall" fn MaskBlt(h: u32, x: i32, y: i32, w: i32, hh: i32, src: u32, sx: i32, sy: i32, mask: u32, mx: i32, my: i32, rop: u32) -> i32 {
    const SRCCOPY: u32 = 0x00cc_0020;
    const SRCAND: u32 = 0x0088_00c6;
    const SRCPAINT: u32 = 0x00ee_0086;
    const DSNA: u32 = 0x0022_0326;
    let fore = rop & 0x00ff_ffff;
    let back = (rop >> 8) & 0x00ff_0000;
    if mask == 0 || fore >> 16 == back >> 16 {
        return BitBlt(h, x, y, w, hh, src, sx, sy, fore);
    }
    if w <= 0 || hh <= 0 {
        return 1;
    }
    // The mask's DC: the one it is selected in (Qt keeps its bitmaps
    // selected), else one of ours.
    let held = gdi::hdc_with_bitmap(h16(mask)).map(|d| d as u32);
    let mdc = held.unwrap_or_else(|| CreateCompatibleDC(h) as u32);
    let old_mask = if held.is_none() { SelectObject(mdc, mask) } else { 0 };
    let brush = gdi::brush_of(h16(h)) as u32;
    let part = |r: u32, keep: u32| -> (u32, u32, u32) {
        let t = CreateCompatibleDC(h);
        let b = CreateCompatibleBitmap(h, w, hh);
        let old = SelectObject(t as u32, b as u32);
        SelectObject(t as u32, brush);
        BitBlt(t as u32, 0, 0, w, hh, h, x, y, SRCCOPY);
        BitBlt(t as u32, 0, 0, w, hh, src, sx, sy, r);
        SetTextColor(t as u32, 0);
        SetBkColor(t as u32, 0x00ff_ffff);
        BitBlt(t as u32, 0, 0, w, hh, mdc, mx, my, keep);
        (t as u32, b as u32, old as u32)
    };
    let (f, fb, fold) = part(fore, SRCAND);
    let (b, bb, bold) = part(back, DSNA);
    BitBlt(b, 0, 0, w, hh, f, 0, 0, SRCPAINT);
    let ok = BitBlt(h, x, y, w, hh, b, 0, 0, SRCCOPY);
    for (t, bm, old) in [(f, fb, fold), (b, bb, bold)] {
        SelectObject(t, old);
        DeleteDC(t);
        DeleteObject(bm);
    }
    if held.is_none() {
        SelectObject(mdc, old_mask as u32);
        DeleteDC(mdc);
    }
    ok
}

/// TransparentBlt (MSIMG32): the source but its pels of one colour.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GdiTransparentBlt(h: u32, x: i32, y: i32, w: i32, hh: i32, src: u32, sx: i32, sy: i32, sw: i32, sh: i32, key: u32) -> i32 {
    let (dst, s) = (h16(h), h16(src));
    let Some(sd) = dc(s) else { return 0 };
    let (bw, bh) = gdi::dc_size(s);
    let _ = sd;
    if let Some(b) = dc_section(s) {
        upload(b);
    }
    let Some(px) = bitmap::read_pels(s, bw, bh) else { return 0 };
    let key = key & 0xffffff;
    drawing(dst, dst, || {
        for yy in 0..hh.max(0) {
            for xx in 0..w.max(0) {
                let (u, v) = (sx + xx * sw / w.max(1), sy + yy * sh / hh.max(1));
                if u < 0 || v < 0 || u >= bw || v >= bh {
                    continue;
                }
                let c = px[((bh - 1 - v) * bw + u) as usize];
                if c != key {
                    gdi::fill(dst, [x + xx, y + yy, x + xx + 1, y + yy + 1], c);
                }
            }
        }
    });
    1
}

/// GdiAlphaBlend (MSIMG32's AlphaBlend): constant alpha 255 is a copy;
/// otherwise the pels are mixed here.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GdiAlphaBlend(h: u32, x: i32, y: i32, w: i32, hh: i32, src: u32, sx: i32, sy: i32, sw: i32, sh: i32, bf: u32) -> i32 {
    let alpha = (bf >> 16) & 0xff;
    let per_pel = (bf >> 24) & 1 != 0;
    if alpha == 255 && !per_pel {
        return StretchBlt(h, x, y, w, hh, src, sx, sy, sw, sh, 0x00cc_0020);
    }
    let (dst, s) = (h16(h), h16(src));
    let (bw, bh) = gdi::dc_size(s);
    if let Some(b) = dc_section(s) {
        upload(b);
    }
    let Some(spx) = bitmap::read_pels(s, bw, bh) else { return 0 };
    // Per-pel alpha: the section's own bits have it.
    let abits = dc_section(s).and_then(section).filter(|sec| sec.bpp == 32).map(|sec| (sec.bits, sec.height));
    if crate::tracing() {
        let m = ((bh / 2) * bw + bw / 2) as usize;
        let pa = abits.map(|(p, _)| unsafe { *((p + m * 4) as *const u32) });
        trace(format_args!("W32 AlphaBlend {h:#x} {x},{y} {w}x{hh} from {src:#x} {sx},{sy} {sw}x{sh} ({bw}x{bh}) bf {bf:#x}, middle {pa:x?} read {:x?}", spx.get(m)));
    }
    let (dw, dh) = gdi::dc_size(dst);
    if let Some(b) = dc_section(dst) {
        upload(b);
    }
    let Some(dpx) = bitmap::read_pels(dst, dw, dh) else { return 0 };
    drawing(dst, dst, || {
        for yy in 0..hh.max(0) {
            for xx in 0..w.max(0) {
                let (u, v) = (sx + xx * sw / w.max(1), sy + yy * sh / hh.max(1));
                let (tx, ty) = (x + xx, y + yy);
                if u < 0 || v < 0 || u >= bw || v >= bh || tx < 0 || ty < 0 || tx >= dw || ty >= dh {
                    continue;
                }
                let c = spx[((bh - 1 - v) * bw + u) as usize];
                let t = dpx[((dh - 1 - ty) * dw + tx) as usize];
                let pa = match abits {
                    Some((p, sh_)) if per_pel => {
                        let row = if sh_ < 0 { v } else { bh - 1 - v };
                        unsafe { *((p + (row * bw + u) as usize * 4 + 3) as *const u8) as u32 }
                    }
                    _ => 255,
                };
                let a = alpha * pa / 255;
                let mix = |k: u32| -> u32 {
                    let (cs, ct) = ((c >> k) & 0xff, (t >> k) & 0xff);
                    // Premultiplied source (AC_SRC_ALPHA).
                    let cs = if per_pel { cs * alpha / 255 } else { cs * a / 255 };
                    ((cs + ct * (255 - a) / 255).min(255)) << k
                };
                gdi::fill(dst, [tx, ty, tx + 1, ty + 1], mix(0) | mix(8) | mix(16));
            }
        }
    });
    1
}

/// GdiGradientFill (MSIMG32's GradientFill): rectangles
/// (GRADIENT_FILL_RECT_H 0, _V 1) shaded between their corners' colours;
/// triangles (2) in their first vertex's colour.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GdiGradientFill(h: u32, v: usize, _nv: u32, m: usize, nm: u32, mode: u32) -> i32 {
    let hdc = h16(h);
    // TRIVERTEX: x, y, Red, Green, Blue, Alpha (16 bits each).
    let vert = |i: u32| {
        let p = v + (16 * i) as usize;
        let c = |o: u32| (crate::rd16(p, o as usize) >> 8) as u32;
        ((crate::rd32(p, 0) as i32, crate::rd32(p, 4) as i32), c(8) | c(10) << 8 | c(12) << 16)
    };
    drawing(hdc, hdc, || {
        for k in 0..nm {
            if mode == 2 {
                let (a, ca) = vert(crate::rd32(m, (12 * k) as usize));
                let (b, _) = vert(crate::rd32(m, (12 * k + 4) as usize));
                let (c, _) = vert(crate::rd32(m, (12 * k + 8) as usize));
                let old = gdi::brush_of(hdc);
                let br = gdi::new_obj(Obj::Brush { color: ca, null: false, pat: None, src: 0 });
                if let Some(d) = dc(hdc) {
                    d.s.brush = br;
                }
                gdi::poly(hdc, &[a, b, c], true, true);
                if let Some(d) = dc(hdc) {
                    d.s.brush = old;
                }
                gdi::delete_object(br);
                continue;
            }
            let (a, ca) = vert(crate::rd32(m, (8 * k) as usize));
            let (b, cb) = vert(crate::rd32(m, (8 * k + 4) as usize));
            let (l, t, r, bt) = (a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1));
            let n = if mode == 0 { r - l } else { bt - t };
            for i in 0..n.max(1) {
                let f = |s: u32| -> u32 {
                    let (x0, x1) = ((ca >> s) & 0xff, (cb >> s) & 0xff);
                    ((x0 as i32 + (x1 as i32 - x0 as i32) * i / n.max(1)) as u32 & 0xff) << s
                };
                let c = f(0) | f(8) | f(16);
                let rc = if mode == 0 { [l + i, t, l + i + 1, bt] } else { [l, t + i, r, t + i + 1] };
                gdi::fill(hdc, rc, c);
            }
        }
    });
    1
}

// ---- Palettes ----

/// CreatePalette(LOGPALETTE: version, count, entries).
#[unsafe(no_mangle)]
pub extern "stdcall" fn CreatePalette(p: usize) -> usize {
    if p == 0 {
        return 0;
    }
    let n = crate::rd16(p, 2) as u32;
    let v = (0..n.min(1024)).map(|i| crate::rd32(p, crate::handle(4 + 4 * i))).collect();
    crate::handle(gdi::new_obj(Obj::Palette(v)) as u32)
}

/// CreateHalftonePalette: the system's colours.
#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateHalftonePalette(_h: u32) -> usize {
    crate::handle(gdi::new_obj(Obj::Palette(bitmap::system_colors())) as u32)
}

fn palette_entries(h: u32, start: u32, n: u32, p: usize, set: bool) -> u32 {
    let h = h16(h);
    let Some(Obj::Palette(pal)) = gdi::obj_mut(h) else { return 0 };
    if p == 0 {
        return if set { 0 } else { pal.len() as u32 };
    }
    let mut done = 0;
    for i in 0..n {
        let k = (start + i) as usize;
        if k >= pal.len() {
            break;
        }
        if set {
            pal[k] = crate::rd32(p, (4 * i) as usize);
        } else {
            crate::wr32(p, (4 * i) as usize, pal[k]);
        }
        done += 1;
    }
    if set && done != 0 {
        bitmap::pm_palette_entries(h, start as usize, done as usize, false);
    }
    done
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPaletteEntries(h: u32, s: u32, n: u32, p: usize) -> u32 {
    palette_entries(h, s, n, p, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetPaletteEntries(h: u32, s: u32, n: u32, p: usize) -> u32 {
    palette_entries(h, s, n, p, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AnimatePalette(h: u32, s: u32, n: u32, p: usize) -> i32 {
    let hp = h16(h);
    if let (Some(Obj::Palette(pal)), true) = (gdi::obj_mut(hp), p != 0) {
        for i in 0..n {
            if let Some(e) = pal.get_mut((s + i) as usize) {
                *e = crate::rd32(p, (4 * i) as usize);
            }
        }
        bitmap::pm_palette_entries(hp, s as usize, n as usize, true);
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ResizePalette(h: u32, n: u32) -> i32 {
    let h = h16(h);
    let Some(Obj::Palette(pal)) = gdi::obj_mut(h) else { return 0 };
    pal.resize(n as usize, 0);
    bitmap::forget_palette(h);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetNearestPaletteIndex(h: u32, c: u32) -> u32 {
    let Some(Obj::Palette(pal)) = gdi::obj(h16(h)) else { return 0xffff_ffff };
    bitmap::nearest(&pal, c) as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetNearestColor(_h: u32, c: u32) -> u32 {
    let rgb = (c & 0xff) << 16 | c & 0xff00 | (c >> 16) & 0xff;
    let n = unsafe {
        let hps = WinGetScreenPS(1);
        let n = GpiQueryNearestColor(hps, 0, rgb as i32);
        WinReleasePS(hps);
        n
    };
    if n < 0 { c & 0xffffff } else { bitmap::from_pm(n as u32) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetSystemPaletteUse(_h: u32, _u: u32) -> u32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetSystemPaletteUse(_h: u32) -> u32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetSystemPaletteEntries(_h: u32, s: u32, n: u32, p: usize) -> u32 {
    let all = bitmap::system_colors();
    if p == 0 {
        return 256;
    }
    for i in 0..n {
        crate::wr32(p, (4 * i) as usize, all.get((s + i) as usize).copied().unwrap_or(0));
    }
    n
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SelectPalette(h: u32, p: u32, _bg: i32) -> usize {
    let (hdc, p) = (h16(h), h16(p));
    let old = gdi::select_palette(hdc, p);
    if old != 0 && display_bits() == 8 {
        if let Some(d) = dc(hdc) {
            unsafe { GpiSelectPalette(d.hps, bitmap::pm_palette(p)) };
        }
    }
    crate::handle(old as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RealizePalette(h: u32) -> u32 {
    bitmap::realize_palette(h16(h))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn UpdateColors(_h: u32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetColorSpace(_h: u32) -> usize {
    0
}

/// SetDIBColorTable / GetDIBColorTable: a DIB section's colours.
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetDIBColorTable(h: u32, start: u32, n: u32, p: usize) -> u32 {
    let Some(b) = dc_section(h16(h)) else { return 0 };
    let Some(s) = SECTIONS.get().iter_mut().find(|s| s.h == b) else { return 0 };
    let cb = l32(s.bmi.as_ptr(), 0) as usize;
    let mut done = 0;
    for i in 0..n {
        let o = cb + 4 * (start + i) as usize;
        if o + 4 > s.bmi.len() {
            break;
        }
        s.bmi[o..o + 4].copy_from_slice(&crate::rd32(p, (4 * i) as usize).to_le_bytes());
        done += 1;
    }
    upload(b);
    done
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetDIBColorTable(h: u32, start: u32, n: u32, p: usize) -> u32 {
    let Some(s) = dc_section(h16(h)).and_then(section) else { return 0 };
    let cb = l32(s.bmi.as_ptr(), 0) as usize;
    let mut done = 0;
    for i in 0..n {
        let o = cb + 4 * (start + i) as usize;
        if o + 4 > s.bmi.len() {
            break;
        }
        crate::wr32(p, (4 * i) as usize, l32(s.bmi.as_ptr(), o));
        done += 1;
    }
    done
}

// ---- Paths: gdi2.rs and path.rs ----

// ---- Printing (no printers yet) ----

// ---- Printing (print.rs) ----

/// StartDoc(hdc, DOCINFO): cbSize, lpszDocName, lpszOutput.
fn start_doc(h: u32, di: usize, wide: bool) -> i32 {
    let name = if di == 0 {
        Vec::new()
    } else {
        let p = crate::rdw(di, crate::W);
        if wide { crate::wide_str(p).unwrap_or_default() } else { crate::far_str(p).unwrap_or(b"").to_vec() }
    };
    sp(crate::print::start_doc(h16(h), &name))
}

/// A WIN16-style result (SP_ERROR 0xFFFF...) as Win32's (negative).
fn sp(r: u32) -> i32 {
    if r >= 0xfff0 { r as u16 as i16 as i32 } else { r as i32 }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn StartDocA(h: u32, d: usize) -> i32 {
    start_doc(h, d, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn StartDocW(h: u32, d: usize) -> i32 {
    start_doc(h, d, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EndDoc(h: u32) -> i32 {
    sp(crate::print::end_doc(h16(h)))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn StartPage(h: u32) -> i32 {
    if crate::print::in_doc(h16(h)) { 1 } else { -1 }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EndPage(h: u32) -> i32 {
    sp(crate::print::new_frame(h16(h)))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AbortDoc(h: u32) -> i32 {
    sp(crate::print::abort_doc(h16(h)))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetAbortProc(h: u32, p: usize) -> i32 {
    if crate::print::set_abort(h16(h), p) { 1 } else { -1 }
}

/// Escape(hdc, escape, cbIn, lpIn, lpOut): the printing escapes.
#[unsafe(no_mangle)]
pub extern "stdcall" fn Escape(h: u32, e: i32, n: i32, i: usize, o: usize) -> i32 {
    sp(crate::print::esc_call(h16(h), e, n, i, o))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ExtEscape(h: u32, e: i32, n: i32, i: usize, _no: i32, o: usize) -> i32 {
    sp(crate::print::esc_call(h16(h), e, n, i, o))
}

/// Rs2W32PrinterProfile(app, key, buf, max): WIN.INI's printer entries
/// (print.rs `profile`; key 0: the list of keys, NUL-separated): the
/// bytes copied, -1 for an entry that is not a printer one.
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2W32PrinterProfile(app: usize, key: usize, buf: usize, max: i32) -> i32 {
    let Some(v) = crate::print::profile(crate::far_str(app).unwrap_or(b""), crate::far_str(key)) else { return -1 };
    let n = v.len().min(max.max(0) as usize);
    if buf != 0 {
        unsafe { core::ptr::copy_nonoverlapping(v.as_ptr(), buf as *mut u8, n) };
    }
    n as i32
}

/// Rs2W32QueryAbort(hdc): the abort procedure's answer (go on?).
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2W32QueryAbort(h: u32) -> i32 {
    crate::print::keep_going(h16(h)) as i32
}

// ---- Enhanced metafiles: none (stage 3) ----

// MSIMG32's names.

#[unsafe(no_mangle)]
pub extern "stdcall" fn AlphaBlend(h: u32, x: i32, y: i32, w: i32, hh: i32, src: u32, sx: i32, sy: i32, sw: i32, sh: i32, bf: u32) -> i32 {
    GdiAlphaBlend(h, x, y, w, hh, src, sx, sy, sw, sh, bf)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn TransparentBlt(h: u32, x: i32, y: i32, w: i32, hh: i32, src: u32, sx: i32, sy: i32, sw: i32, sh: i32, key: u32) -> i32 {
    GdiTransparentBlt(h, x, y, w, hh, src, sx, sy, sw, sh, key)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GradientFill(h: u32, v: usize, nv: u32, m: usize, nm: u32, mode: u32) -> i32 {
    GdiGradientFill(h, v, nv, m, nm, mode)
}
