//! Windows metafiles (WMF, HMETAFILE): Windows 3.x's records of GDI
//! calls in 16-bit logical units. PlayMetaFile and EnumMetaFile's
//! PlayMetaFileRecord make the calls on the DC (the DC's own mapping
//! applies); CreateMetaFile records into an enhanced metafile DC (emf.rs)
//! and CloseMetaFile converts what it recorded, as GetWinMetaFileBits
//! does; SetWinMetaFileBits plays a WMF into an enhanced metafile. Files
//! may start with Aldus' placeable header (GetMetaFile skips it).

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crate::gdi32;

const HMF_BASE: u32 = 0x00e8_0000;

static FILES: crate::Global<Vec<Option<Vec<u8>>>> = crate::Global::new(Vec::new());

fn store(b: Vec<u8>) -> u32 {
    let f = FILES.get();
    let i = match f.iter().position(|e| e.is_none()) {
        Some(i) => {
            f[i] = Some(b);
            i
        }
        None => {
            f.push(Some(b));
            f.len() - 1
        }
    };
    HMF_BASE + 1 + i as u32
}

fn bytes(h: u32) -> Option<&'static Vec<u8>> {
    let i = h.checked_sub(HMF_BASE + 1)? as usize;
    FILES.get().get(i)?.as_ref()
}

pub fn is_metafile(h: u32) -> bool {
    bytes(h).is_some()
}

fn w16(b: &[u8], o: usize) -> u16 {
    b.get(o..o + 2).map_or(0, |s| u16::from_le_bytes([s[0], s[1]]))
}

fn w32(b: &[u8], o: usize) -> u32 {
    b.get(o..o + 4).map_or(0, |s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

/// A WMF's bytes without a placeable header, if they look like one
/// (METAHEADER: type 1 or 2, a 9-word header).
fn normalize(mut b: Vec<u8>) -> Option<Vec<u8>> {
    if w32(&b, 0) == 0x9ac6_cdd7 {
        b.drain(..22);
    }
    (b.len() >= 18 && matches!(w16(&b, 0), 1 | 2) && w16(&b, 2) == 9).then_some(b)
}

/// The records: (function, the record's bytes), not the header or EOF.
fn records(b: &[u8]) -> Vec<(u16, core::ops::Range<usize>)> {
    let mut out = Vec::new();
    let mut o = 18;
    let end = ((w32(b, 6) as usize) * 2).min(b.len());
    while o + 6 <= end {
        let size = w32(b, o) as usize * 2;
        let f = w16(b, o + 4);
        if size < 6 || o + size > end || f == 0 {
            break;
        }
        out.push((f, o..o + size));
        o += size;
    }
    out
}

// ---- Playing ----

/// A metafile being played: the DC and its object table.
struct WPlay {
    hdc: u32,
    objs: Vec<u32>,
}

impl WPlay {
    /// A new object into the first free slot of the table.
    fn add(&mut self, h: u32) {
        match self.objs.iter().position(|&o| o == 0) {
            Some(i) => self.objs[i] = h,
            None => self.objs.push(h),
        }
    }

    fn obj(&self, i: u16) -> u32 {
        self.objs.get(i as usize).copied().unwrap_or(0)
    }

    /// One record (its parameters start at 6, in reverse order of the
    /// call's arguments).
    fn record(&mut self, f: u16, r: &[u8]) {
        let t = self.hdc;
        let p = |i: usize| w16(r, 6 + 2 * i) as i16 as i32;
        let pu = |i: usize| w16(r, 6 + 2 * i) as u32;
        let p32 = |i: usize| pu(i) | pu(i + 1) << 16;
        let nwords = (r.len() - 6) / 2;
        match f {
            0x0201 => {
                gdi32::SetBkColor(t, p32(0));
            }
            0x0209 => {
                gdi32::SetTextColor(t, p32(0));
            }
            0x0102 => {
                gdi32::SetBkMode(t, pu(0));
            }
            0x0103 => {
                gdi32::SetMapMode(t, p(0));
            }
            0x0104 => {
                gdi32::SetROP2(t, pu(0));
            }
            0x0105 => {
                crate::gdi2::SetRelAbs(t, p(0));
            }
            0x0106 => {
                gdi32::SetPolyFillMode(t, pu(0));
            }
            0x0107 => {
                gdi32::SetStretchBltMode(t, pu(0));
            }
            0x0108 => {
                gdi32::SetTextCharacterExtra(t, p(0));
            }
            0x020a => {
                gdi32::SetTextJustification(t, p(1), p(0));
            }
            0x012e => {
                gdi32::SetTextAlign(t, pu(0));
            }
            0x0231 => {
                gdi32::SetMapperFlags(t, p32(0));
            }
            0x020b => {
                gdi32::SetWindowOrgEx(t, p(1), p(0), 0);
            }
            0x020c => {
                gdi32::SetWindowExtEx(t, p(1), p(0), 0);
            }
            0x020d => {
                gdi32::SetViewportOrgEx(t, p(1), p(0), 0);
            }
            0x020e => {
                gdi32::SetViewportExtEx(t, p(1), p(0), 0);
            }
            0x020f => {
                gdi32::OffsetWindowOrgEx(t, p(1), p(0), 0);
            }
            0x0211 => {
                gdi32::OffsetViewportOrgEx(t, p(1), p(0), 0);
            }
            0x0410 => {
                gdi32::ScaleWindowExtEx(t, p(3), p(2), p(1), p(0), 0);
            }
            0x0412 => {
                gdi32::ScaleViewportExtEx(t, p(3), p(2), p(1), p(0), 0);
            }
            0x0213 => {
                gdi32::LineTo(t, p(1), p(0));
            }
            0x0214 => {
                gdi32::MoveToEx(t, p(1), p(0), 0);
            }
            0x0415 => {
                gdi32::ExcludeClipRect(t, p(3), p(2), p(1), p(0));
            }
            0x0416 => {
                gdi32::IntersectClipRect(t, p(3), p(2), p(1), p(0));
            }
            0x0220 => {
                gdi32::OffsetClipRgn(t, p(1), p(0));
            }
            0x0817 | 0x081a | 0x0830 => {
                let g = match f {
                    0x0817 => gdi32::Arc,
                    0x081a => gdi32::Pie,
                    _ => gdi32::Chord,
                };
                g(t, p(7), p(6), p(5), p(4), p(3), p(2), p(1), p(0));
            }
            0x0418 => {
                gdi32::Ellipse(t, p(3), p(2), p(1), p(0));
            }
            0x041b => {
                gdi32::Rectangle(t, p(3), p(2), p(1), p(0));
            }
            0x061c => {
                gdi32::RoundRect(t, p(5), p(4), p(3), p(2), p(1), p(0));
            }
            0x0419 => {
                gdi32::FloodFill(t, p(3), p(2), p32(0));
            }
            0x0548 => {
                gdi32::ExtFloodFill(t, p(4), p(3), p32(1), pu(0));
            }
            0x061d => {
                gdi32::PatBlt(t, p(5), p(4), p(3), p(2), p32(0));
            }
            0x001e => {
                gdi32::SaveDC(t);
            }
            0x0127 => {
                gdi32::RestoreDC(t, p(0));
            }
            0x041f => {
                gdi32::SetPixelV(t, p(3), p(2), p32(0));
            }
            0x0521 => {
                // count, string (padded to words), y, x.
                let n = pu(0) as usize;
                let s = r.get(8..8 + n).unwrap_or(&[]).to_vec();
                let at = 4 + n.div_ceil(2);
                gdi32::TextOutA(t, p(at), p(at - 1), s.as_ptr() as usize, n as i32);
            }
            0x0a32 => {
                // y, x, count, options, [rectangle], string, [dx].
                let (y, x, n, opts) = (p(0), p(1), pu(2) as usize, pu(3));
                let mut o = 4;
                let rc = if opts & 6 != 0 {
                    o += 4;
                    [p(4), p(5), p(6), p(7)]
                } else {
                    [0; 4]
                };
                let s = r.get(6 + 2 * o..6 + 2 * o + n).unwrap_or(&[]).to_vec();
                o += n.div_ceil(2);
                let dx: Vec<i32> = if nwords >= o + n { (0..n).map(|i| p(o + i)).collect() } else { Vec::new() };
                let rp = if opts & 6 != 0 { rc.as_ptr() as usize } else { 0 };
                let dp = if dx.is_empty() { 0 } else { dx.as_ptr() as usize };
                gdi32::ExtTextOutA(t, x, y, opts, rp, s.as_ptr() as usize, s.len() as u32, dp);
            }
            0x0324 | 0x0325 => {
                let n = pu(0) as usize;
                let pts: Vec<i32> = (0..2 * n).map(|i| p(1 + i)).collect();
                if f == 0x0324 {
                    gdi32::Polygon(t, pts.as_ptr() as usize, n as i32);
                } else {
                    gdi32::Polyline(t, pts.as_ptr() as usize, n as i32);
                }
            }
            0x0538 => {
                let np = pu(0) as usize;
                let counts: Vec<u32> = (0..np).map(|i| pu(1 + i)).collect();
                let total: usize = counts.iter().map(|&c| c as usize).sum();
                let pts: Vec<i32> = (0..2 * total).map(|i| p(1 + np + i)).collect();
                gdi32::PolyPolygon(t, pts.as_ptr() as usize, counts.as_ptr() as usize, np as i32);
            }
            0x0940 | 0x0b41 => {
                // rop, (source size,) source y, x, (a word if no DIB),
                // destination size and position, the DIB.
                let stretch = f == 0x0b41;
                let fixed = if stretch { 10 } else { 8 };
                let rop = p32(0);
                if nwords == fixed + 1 {
                    let o = if stretch { 7 } else { 5 };
                    gdi32::PatBlt(t, p(o + 3), p(o + 2), p(o + 1), p(o), rop);
                    return;
                }
                let (sh, sw, sy, sx, o) = if stretch { (p(2), p(3), p(4), p(5), 6) } else { (p(4), p(5), p(2), p(3), 4) };
                let (dh, dw, dy, dx) = (p(o), p(o + 1), p(o + 2), p(o + 3));
                let dib = &r[6 + 2 * (o + 4)..];
                let (sw, sh) = if stretch { (sw, sh) } else { (dw, dh) };
                let bits = dib_bits(dib);
                gdi32::StretchDIBits(t, dx, dy, dw, dh, sx, crate::emf::dib_src_y(dib, sy, sh), sw, sh, dib[bits..].as_ptr(), dib.as_ptr(), 0, rop);
            }
            0x0f43 => {
                // rop, usage, source h, w, y, x, destination h, w, y, x, DIB.
                let dib = &r[6 + 2 * 11..];
                let bits = dib_bits(dib);
                gdi32::StretchDIBits(t, p(10), p(9), p(8), p(7), p(6), p(5), p(4), p(3), dib[bits..].as_ptr(), dib.as_ptr(), pu(2), p32(0));
            }
            0x0d33 => {
                // usage, scans, start, y, x (DIB), h, w, y, x, DIB.
                let dib = &r[6 + 2 * 9..];
                let bits = dib_bits(dib);
                gdi32::SetDIBitsToDevice(t, p(8), p(7), pu(6), pu(5), p(4), p(3), pu(2), pu(1), dib[bits..].as_ptr(), dib.as_ptr(), pu(0));
            }
            0x0626 => {
                // Escapes: MFCOMMENT (15) as a GdiComment.
                if pu(0) == 15 {
                    let n = pu(1) as usize;
                    if let Some(d) = r.get(10..10 + n) {
                        crate::gdi2::GdiComment(t, n as u32, d.as_ptr());
                    }
                }
            }
            0x0228 => {
                gdi32::FillRgn(t, self.obj(pu(0) as u16), self.obj(pu(1) as u16));
            }
            0x0429 => {
                gdi32::FrameRgn(t, self.obj(pu(0) as u16), self.obj(pu(1) as u16), p(3), p(2));
            }
            0x012a => {
                gdi32::InvertRgn(t, self.obj(pu(0) as u16));
            }
            0x012b => {
                gdi32::PaintRgn(t, self.obj(pu(0) as u16));
            }
            0x012c => {
                gdi32::SelectClipRgn(t, self.obj(pu(0) as u16));
            }
            0x012d => {
                let h = self.obj(pu(0) as u16);
                if h != 0 {
                    if gdi32::GetObjectType(h) == 8 {
                        gdi32::SelectClipRgn(t, h);
                    } else {
                        gdi32::SelectObject(t, h);
                    }
                }
            }
            0x0234 => {
                gdi32::SelectPalette(t, self.obj(pu(0) as u16), 1);
            }
            0x0035 => {
                gdi32::RealizePalette(t);
            }
            0x01f0 => {
                let i = pu(0) as usize;
                if let Some(h) = self.objs.get_mut(i) {
                    if *h != 0 {
                        gdi32::DeleteObject(*h);
                    }
                    *h = 0;
                }
            }
            0x02fa => {
                // LOGPEN16: style, width (x, y), colour.
                let h = gdi32::CreatePen(p(0), p(1), p32(3));
                self.add(h as u32);
            }
            0x02fc => {
                // LOGBRUSH16: style, colour, hatch.
                let lb = [pu(0), p32(1), pu(3)];
                let h = gdi32::CreateBrushIndirect(lb.as_ptr() as usize);
                self.add(h as u32);
            }
            0x0142 => {
                // style, usage, a packed DIB.
                let dib = &r[10..];
                let h = gdi32::CreateDIBPatternBrushPt(dib.as_ptr(), pu(1));
                self.add(h as u32);
            }
            0x01f9 => {
                // A Windows 2 bitmap pattern: a grey brush stands in.
                let h = gdi32::CreateSolidBrush(0x808080);
                self.add(h as u32);
            }
            0x02fb => {
                // LOGFONT16.
                let b = |o: usize| r.get(6 + o).copied().unwrap_or(0) as u32;
                let face_at = 6 + 18;
                let face_end = r[face_at..].iter().position(|&c| c == 0).map_or(r.len(), |e| face_at + e);
                let mut face = r[face_at..face_end.min(face_at + 31)].to_vec();
                face.push(0);
                let h = unsafe {
                    gdi32::CreateFontA(p(0), p(1), p(2), p(3), p(4), b(10), b(11), b(12), b(13), b(14), b(15), b(16), b(17), face.as_ptr())
                };
                self.add(h as u32);
            }
            0x00f7 => {
                // LOGPALETTE: version, count, PALETTEENTRYs.
                let n = pu(1) as usize;
                let mut lp = Vec::with_capacity(4 + 4 * n);
                lp.extend_from_slice(&0x300u16.to_le_bytes());
                lp.extend_from_slice(&(n as u16).to_le_bytes());
                lp.extend_from_slice(r.get(10..10 + 4 * n).unwrap_or(&[]));
                let h = gdi32::CreatePalette(lp.as_ptr() as usize);
                self.add(h as u32);
            }
            0x0037 | 0x0436 => {
                // first, count, entries (to the selected palette).
                let pal = gdi32::GetCurrentObject(t, 5);
                let e = r.get(10..).unwrap_or(&[]);
                if f == 0x0037 {
                    gdi32::SetPaletteEntries(pal as u32, pu(0), pu(1), e.as_ptr() as usize);
                } else {
                    gdi32::AnimatePalette(pal as u32, pu(0), pu(1), e.as_ptr() as usize);
                }
            }
            0x0139 => {
                gdi32::ResizePalette(gdi32::GetCurrentObject(t, 5) as u32, pu(0));
            }
            0x06ff => {
                let h = region16(r);
                self.add(h);
            }
            _ => {}
        }
    }
}

/// The offset of a packed DIB's bits: after its header and colour table.
fn dib_bits(dib: &[u8]) -> usize {
    let hs = w32(dib, 0) as usize;
    if hs == 12 {
        let bpp = w16(dib, 10);
        return 12 + if bpp <= 8 { 3 << bpp } else { 0 };
    }
    let bpp = w16(dib, 14);
    let used = w32(dib, 32) as usize;
    let colors = if used != 0 { used } else if bpp <= 8 { 1 << bpp } else { 0 };
    let masks = if w32(dib, 16) == 3 && hs == 40 { 12 } else { 0 };
    hs + masks + 4 * colors
}

/// META_CREATEREGION's Region16: its scans' rectangles.
fn region16(r: &[u8]) -> u32 {
    let b = &r[6..];
    let scans = w16(b, 10) as usize;
    let mut rgn = gdi32::CreateRectRgn(0, 0, 0, 0);
    let mut o = 22;
    for _ in 0..scans {
        let n = w16(b, o) as usize;
        let (top, bottom) = (w16(b, o + 2) as i16 as i32, w16(b, o + 4) as i16 as i32);
        for k in 0..n / 2 {
            let (l, rr) = (w16(b, o + 6 + 4 * k) as i16 as i32, w16(b, o + 8 + 4 * k) as i16 as i32);
            let one = gdi32::CreateRectRgn(l, top, rr, bottom);
            gdi32::CombineRgn(rgn as u32, rgn as u32, one as u32, 2);
            gdi32::DeleteObject(one as u32);
        }
        o += 6 + 2 * n + 2;
    }
    if rgn == 0 {
        rgn = gdi32::CreateRectRgn(0, 0, 0, 0);
    }
    rgn as u32
}

/// PlayMetaFile(hdc, hmf): the records on hdc; its objects deleted, its
/// selections and attributes undone.
#[unsafe(no_mangle)]
pub extern "stdcall" fn PlayMetaFile(hdc: u32, h: u32) -> i32 {
    if crate::tracing() {
        crate::trace(format_args!("W32 PlayMetaFile {hdc:#x}"));
    }
    let Some(b) = bytes(h).cloned() else { return 0 };
    let mut p = WPlay { hdc, objs: alloc::vec![0; w16(&b, 10) as usize] };
    let level = gdi32::SaveDC(hdc);
    for (f, at) in records(&b) {
        p.record(f, &b[at]);
    }
    gdi32::RestoreDC(hdc, level);
    for &o in &p.objs {
        if o != 0 {
            gdi32::DeleteObject(o);
        }
    }
    1
}

/// The table of the EnumMetaFile under way on a DC (PlayMetaFileRecord's).
static ENUMS: crate::Global<Vec<(u32, usize)>> = crate::Global::new(Vec::new());

/// EnumMetaFile(hdc, hmf, proc, data): proc(hdc, HANDLETABLE, METARECORD,
/// nObjects, data) for each record until it returns 0.
#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumMetaFile(hdc: u32, h: u32, f: usize, lp: usize) -> i32 {
    if crate::tracing() {
        crate::trace(format_args!("W32 EnumMetaFile {hdc:#x}"));
    }
    let Some(b) = bytes(h).cloned() else { return 0 };
    if f == 0 {
        return 0;
    }
    let n = (w16(&b, 10) as usize).max(1);
    let mut table = alloc::vec![0usize; n];
    ENUMS.get().push((hdc, table.as_mut_ptr() as usize));
    let mut ret = 1;
    for (_, at) in records(&b) {
        if crate::call4_5(f, crate::handle(hdc), table.as_mut_ptr() as usize, b[at].as_ptr() as usize, n as usize, lp) == 0 {
            ret = 0;
            break;
        }
    }
    ENUMS.get().pop();
    for &o in &table {
        if o != 0 {
            gdi32::DeleteObject(o as u32);
        }
    }
    ret
}

/// PlayMetaFileRecord(hdc, HANDLETABLE, METARECORD, nObjects): one record
/// on hdc, its objects in the table.
#[unsafe(no_mangle)]
pub extern "stdcall" fn PlayMetaFileRecord(hdc: u32, ht: *mut usize, rec: *const u8, n: u32) -> i32 {
    if rec.is_null() {
        return 0;
    }
    let size = unsafe { (rec as *const u32).read_unaligned() } as usize * 2;
    if size < 6 {
        return 0;
    }
    let r = unsafe { core::slice::from_raw_parts(rec, size) }.to_vec();
    let f = w16(&r, 4);
    let objs = if ht.is_null() { Vec::new() } else { (0..n as usize).map(|i| unsafe { *ht.add(i) } as u32).collect() };
    let mut p = WPlay { hdc, objs };
    // A new object goes in a free slot of the table as given.
    let full = p.objs.iter().all(|&o| o != 0);
    p.record(f, &r);
    if !ht.is_null() {
        for (i, &o) in p.objs.iter().take(n as usize).enumerate() {
            unsafe { *ht.add(i) = crate::handle(o) };
        }
    }
    let _ = full;
    1
}

// ---- Recording: an enhanced metafile DC, converted at CloseMetaFile ----

/// The DCs CreateMetaFile made: (hdc, the file to write, if named).
static DCS: crate::Global<Vec<(u32, Vec<u8>)>> = crate::Global::new(Vec::new());

pub fn is_metafile_dc(hdc: u32) -> bool {
    DCS.get().iter().any(|d| d.0 == hdc)
}

fn create(file: Vec<u8>) -> u32 {
    let hdc = crate::emf::CreateEnhMetaFileA(0, 0, 0, 0);
    if hdc != 0 {
        DCS.get().push((hdc as u32, file));
    }
    hdc as u32
}

fn str_arg(p: usize, wide: bool) -> Vec<u8> {
    match (p, wide) {
        (0, _) => Vec::new(),
        (_, true) => crate::narrow(unsafe { crate::wstr(p as *const u16) }),
        (_, false) => unsafe { crate::cstr(p as *const u8) }.to_vec(),
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateMetaFileA(file: usize) -> usize {
    crate::handle(create(str_arg(file, false)))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateMetaFileW(file: usize) -> usize {
    crate::handle(create(str_arg(file, true)))
}

/// CloseMetaFile(hdc): the metafile recorded (written to its file if it
/// was named).
#[unsafe(no_mangle)]
pub extern "stdcall" fn CloseMetaFile(hdc: u32) -> usize {
    if crate::tracing() {
        crate::trace(format_args!("W32 CloseMetaFile {hdc:#x}"));
    }
    let dcs = DCS.get();
    let Some(i) = dcs.iter().position(|d| d.0 == hdc) else { return 0 };
    let (_, file) = dcs.remove(i);
    let hemf = crate::emf::CloseEnhMetaFile(hdc);
    let Some(e) = crate::emf::emf_bytes(hemf as u32).cloned() else { return 0 };
    crate::emf::DeleteEnhMetaFile(hemf as u32);
    let w = from_emf(&e);
    if !file.is_empty() && !crate::emf::write_path(&file, &w) {
        return 0;
    }
    crate::handle(store(w))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeleteMetaFile(h: u32) -> i32 {
    let Some(i) = h.checked_sub(HMF_BASE + 1).map(|i| i as usize) else { return 0 };
    match FILES.get().get_mut(i) {
        Some(e @ Some(_)) => {
            *e = None;
            1
        }
        _ => 0,
    }
}

fn get(file: Vec<u8>) -> u32 {
    match crate::emf::read_path(&file).and_then(normalize) {
        Some(b) => store(b),
        None => crate::fail(2, 0),
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetMetaFileA(file: usize) -> usize {
    crate::handle(get(str_arg(file, false)))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetMetaFileW(file: usize) -> usize {
    crate::handle(get(str_arg(file, true)))
}

/// CopyMetaFile(A/W)(hmf, file): a copy (in memory for no name).
fn copy(h: u32, file: Vec<u8>) -> u32 {
    let Some(b) = bytes(h).cloned() else { return 0 };
    if !file.is_empty() && !crate::emf::write_path(&file, &b) {
        return 0;
    }
    store(b)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CopyMetaFileA(h: u32, file: usize) -> usize {
    crate::handle(copy(h, str_arg(file, false)))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CopyMetaFileW(h: u32, file: usize) -> usize {
    crate::handle(copy(h, str_arg(file, true)))
}

/// GetMetaFileBitsEx(hmf, n, buffer): its size, or that many bytes.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetMetaFileBitsEx(h: u32, n: u32, p: *mut u8) -> u32 {
    let Some(b) = bytes(h) else { return 0 };
    if p.is_null() {
        return b.len() as u32;
    }
    let k = b.len().min(n as usize);
    unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), p, k) };
    k as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetMetaFileBitsEx(n: u32, p: *const u8) -> usize {
    if p.is_null() {
        return 0;
    }
    match normalize(unsafe { core::slice::from_raw_parts(p, n as usize) }.to_vec()) {
        Some(b) => crate::handle(store(b)),
        None => crate::fail(87, 0),
    }
}

/// SetWinMetaFileBits(n, wmf, hdcRef, METAFILEPICT): the WMF played into
/// an enhanced metafile (its frame from the picture's extents in
/// MM_ANISOTROPIC and MM_ISOTROPIC, HIMETRIC; else what is drawn).
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetWinMetaFileBits(n: u32, p: *const u8, r: u32, mfp: usize) -> usize {
    if p.is_null() {
        return 0;
    }
    let Some(b) = normalize(unsafe { core::slice::from_raw_parts(p, n as usize) }.to_vec()) else { return 0 };
    let (mm, xe, ye) = if mfp != 0 { (crate::rd32(mfp, 0) as i32, crate::rd32(mfp, 4) as i32, crate::rd32(mfp, 8) as i32) } else { (8, 0, 0) };
    let frame = [0i32, 0, xe, ye];
    let fp = if (mm == 7 || mm == 8) && xe > 0 && ye > 0 { frame.as_ptr() as usize } else { 0 };
    let hdc = crate::emf::CreateEnhMetaFileA(r, 0, fp, 0);
    if hdc == 0 {
        return 0;
    }
    if mfp != 0 {
        gdi32::SetMapMode(hdc as u32, mm);
    }
    let h = store(b);
    PlayMetaFile(hdc as u32, h);
    DeleteMetaFile(h);
    crate::emf::CloseEnhMetaFile(hdc as u32)
}

/// GetWinMetaFileBits(hemf, n, buffer, mapmode, hdcRef): the enhanced
/// metafile as a WMF (its records in its own logical units); its size,
/// or that many bytes.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetWinMetaFileBits(h: u32, n: u32, p: *mut u8, _mm: i32, _r: u32) -> u32 {
    let Some(e) = crate::emf::emf_bytes(h) else { return 0 };
    let w = from_emf(e);
    if p.is_null() {
        return w.len() as u32;
    }
    if (n as usize) < w.len() {
        return 0;
    }
    unsafe { core::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len()) };
    w.len() as u32
}

// ---- Enhanced to Windows metafile ----

/// A WMF being written: its records and object slots.
struct Writer {
    recs: Vec<u8>,
    max: u32,
    slots: Vec<bool>,
    /// The enhanced metafile's object indices (and stock objects,
    /// 0x8000_0000 | n) to slots.
    map: BTreeMap<u32, u16>,
    pos: (i32, i32),
}

impl Writer {
    fn emit(&mut self, f: u16, params: &[u16]) {
        let size = 3 + params.len() as u32;
        self.recs.extend_from_slice(&size.to_le_bytes());
        self.recs.extend_from_slice(&f.to_le_bytes());
        for &v in params {
            self.recs.extend_from_slice(&v.to_le_bytes());
        }
        self.max = self.max.max(size);
    }

    /// An object record into the first free slot, for `key`.
    fn create(&mut self, key: u32, f: u16, params: &[u16]) {
        let slot = match self.slots.iter().position(|&u| !u) {
            Some(i) => i,
            None => {
                self.slots.push(false);
                self.slots.len() - 1
            }
        };
        self.slots[slot] = true;
        self.emit(f, params);
        self.map.insert(key, slot as u16);
    }

    fn select(&mut self, key: u32) {
        if key & 0x8000_0000 != 0 && !self.map.contains_key(&key) {
            self.stock(key);
        }
        if let Some(&s) = self.map.get(&key) {
            self.emit(0x012d, &[s]);
        }
    }

    fn delete(&mut self, key: u32) {
        if let Some(s) = self.map.remove(&key) {
            self.emit(0x01f0, &[s]);
            self.slots[s as usize] = false;
        }
    }

    /// A stock object made as an object of the metafile (WMF has no stock
    /// references): the brushes, pens and the system fonts.
    fn stock(&mut self, key: u32) {
        let i = key & 0x7fff_ffff;
        let brush = |c: u32, style: u16| [style, c as u16, (c >> 16) as u16, 0];
        match i {
            0..=4 => {
                let c = [0xffffff, 0xc0c0c0, 0x808080, 0x404040, 0][i as usize];
                self.create(key, 0x02fc, &brush(c, 0));
            }
            5 => self.create(key, 0x02fc, &brush(0, 1)),
            6 | 7 => {
                let c: u32 = if i == 6 { 0xffffff } else { 0 };
                self.create(key, 0x02fa, &[0, 1, 0, c as u16, (c >> 16) as u16]);
            }
            8 => self.create(key, 0x02fa, &[5, 1, 0, 0, 0]),
            10..=17 => {
                let fixed = matches!(i, 10 | 11 | 16);
                let face: &[u8] = if fixed { b"Fixedsys" } else { b"System" };
                let mut lf = alloc::vec![0u16; 9 + 16];
                lf[4] = if i == 12 { 400 } else { 700 };
                lf[8] = if fixed { 0x31 << 8 } else { 0x22 << 8 };
                for (k, &c) in face.iter().enumerate() {
                    let w = &mut lf[9 + k / 2];
                    *w |= (c as u16) << (8 * (k % 2));
                }
                self.create(key, 0x02fb, &lf);
            }
            _ => {}
        }
    }
}

/// Words of a byte string, padded.
fn words(b: &[u8]) -> Vec<u16> {
    b.chunks(2).map(|c| c[0] as u16 | (c.get(1).copied().unwrap_or(0) as u16) << 8).collect()
}

/// The enhanced metafile `e` as a WMF.
pub fn from_emf(e: &[u8]) -> Vec<u8> {
    let rd = |b: &[u8], o: usize| w32(b, o);
    let ri = |b: &[u8], o: usize| w32(b, o) as i32;
    let mut w = Writer { recs: Vec::new(), max: 0, slots: Vec::new(), map: BTreeMap::new(), pos: (0, 0) };
    let s16 = |v: i32| v.clamp(-32768, 32767) as i16 as u16;
    let mut o = 0usize;
    let end = (rd(e, 48) as usize).min(e.len());
    while o + 8 <= end {
        let (ty, size) = (rd(e, o), rd(e, o + 4) as usize);
        if size < 8 || o + size > end || ty == 14 {
            break;
        }
        let r = &e[o..o + size];
        let a = |i: usize| ri(r, 8 + 4 * i);
        let au = |i: usize| rd(r, 8 + 4 * i);
        // Points of a poly record: (x, y) from offset 28 (16- or 32-bit).
        let pts = |n: usize, off: usize, short: bool| -> Vec<(i32, i32)> {
            (0..n)
                .map(|i| if short { (w16(r, off + 4 * i) as i16 as i32, w16(r, off + 4 * i + 2) as i16 as i32) } else { (ri(r, off + 8 * i), ri(r, off + 8 * i + 4)) })
                .collect()
        };
        let poly = |w: &mut Writer, f: u16, p: &[(i32, i32)]| {
            let mut v = alloc::vec![p.len() as u16];
            for &(x, y) in p {
                v.push(s16(x));
                v.push(s16(y));
            }
            w.emit(f, &v);
        };
        match ty {
            25 => w.emit(0x0201, &[au(0) as u16, (au(0) >> 16) as u16]),
            24 => w.emit(0x0209, &[au(0) as u16, (au(0) >> 16) as u16]),
            18 => w.emit(0x0102, &[au(0) as u16]),
            20 => w.emit(0x0104, &[au(0) as u16]),
            22 => w.emit(0x012e, &[au(0) as u16, 0]),
            21 => w.emit(0x0107, &[au(0) as u16]),
            19 => w.emit(0x0106, &[au(0) as u16]),
            17 => w.emit(0x0103, &[au(0) as u16]),
            10 => w.emit(0x020b, &[s16(a(1)), s16(a(0))]),
            9 => w.emit(0x020c, &[s16(a(1)), s16(a(0))]),
            12 => w.emit(0x020d, &[s16(a(1)), s16(a(0))]),
            11 => w.emit(0x020e, &[s16(a(1)), s16(a(0))]),
            33 => w.emit(0x001e, &[]),
            34 => w.emit(0x0127, &[s16(a(0))]),
            27 => {
                w.pos = (a(0), a(1));
                w.emit(0x0214, &[s16(a(1)), s16(a(0))]);
            }
            54 => {
                w.pos = (a(0), a(1));
                w.emit(0x0213, &[s16(a(1)), s16(a(0))]);
            }
            43 | 42 => w.emit(if ty == 43 { 0x041b } else { 0x0418 }, &[s16(a(3)), s16(a(2)), s16(a(1)), s16(a(0))]),
            44 => w.emit(0x061c, &[s16(a(5)), s16(a(4)), s16(a(3)), s16(a(2)), s16(a(1)), s16(a(0))]),
            45 | 46 | 47 => {
                let f = match ty {
                    45 => 0x0817,
                    46 => 0x0830,
                    _ => 0x081a,
                };
                w.emit(f, &[s16(a(7)), s16(a(6)), s16(a(5)), s16(a(4)), s16(a(3)), s16(a(2)), s16(a(1)), s16(a(0))]);
            }
            30 | 29 => w.emit(if ty == 30 { 0x0416 } else { 0x0415 }, &[s16(a(3)), s16(a(2)), s16(a(1)), s16(a(0))]),
            15 => w.emit(0x041f, &[au(2) as u16, (au(2) >> 16) as u16, s16(a(1)), s16(a(0))]),
            3 | 4 | 86 | 87 | 2 | 85 | 6 | 89 | 5 | 88 => {
                let short = ty >= 85;
                let n = rd(r, 24) as usize;
                if 28 + n * if short { 4 } else { 8 } > r.len() {
                    o += size;
                    continue;
                }
                let p = pts(n, 28, short);
                match ty {
                    3 | 86 => poly(&mut w, 0x0324, &p),
                    4 | 87 => poly(&mut w, 0x0325, &p),
                    2 | 85 => {
                        let mut line = alloc::vec![p[0]];
                        for c in p[1..].chunks_exact(3) {
                            let a0 = *line.last().unwrap();
                            line.extend(crate::path::bezier_points(a0, c[0], c[1], c[2]));
                        }
                        poly(&mut w, 0x0325, &line);
                    }
                    6 | 89 => {
                        let mut line = alloc::vec![w.pos];
                        line.extend_from_slice(&p);
                        w.pos = *line.last().unwrap();
                        poly(&mut w, 0x0325, &line);
                        w.emit(0x0214, &[s16(w.pos.1), s16(w.pos.0)]);
                    }
                    _ => {
                        let mut line = alloc::vec![w.pos];
                        for c in p.chunks_exact(3) {
                            let a0 = *line.last().unwrap();
                            line.extend(crate::path::bezier_points(a0, c[0], c[1], c[2]));
                        }
                        w.pos = *line.last().unwrap();
                        poly(&mut w, 0x0325, &line);
                        w.emit(0x0214, &[s16(w.pos.1), s16(w.pos.0)]);
                    }
                }
            }
            8 | 7 | 91 | 90 => {
                let short = ty >= 90;
                let (np, n) = (rd(r, 24) as usize, rd(r, 28) as usize);
                let off = 32 + 4 * np;
                if np > 0x4000 || off + n * if short { 4 } else { 8 } > r.len() {
                    o += size;
                    continue;
                }
                let counts: Vec<usize> = (0..np).map(|i| rd(r, 32 + 4 * i) as usize).collect();
                let p = pts(n, off, short);
                if ty == 8 || ty == 91 {
                    let mut v = alloc::vec![np as u16];
                    v.extend(counts.iter().map(|&c| c as u16));
                    for &(x, y) in &p {
                        v.push(s16(x));
                        v.push(s16(y));
                    }
                    w.emit(0x0538, &v);
                } else {
                    let mut at = 0;
                    for &c in &counts {
                        poly(&mut w, 0x0325, &p[at..(at + c).min(p.len())]);
                        at += c;
                    }
                }
            }
            38 => {
                // ihPen, LOGPEN: style, width (POINT), colour.
                let c = au(4);
                w.create(au(0), 0x02fa, &[au(1) as u16, s16(a(2)), s16(a(3)), c as u16, (c >> 16) as u16]);
            }
            95 => {
                let c = au(8);
                let style = if a(7) == 1 { 5 } else { (a(5) & 0xf) as u16 };
                w.create(au(0), 0x02fa, &[style, s16(a(6)), 0, c as u16, (c >> 16) as u16]);
            }
            39 => {
                let c = au(2);
                w.create(au(0), 0x02fc, &[au(1) as u16, c as u16, (c >> 16) as u16, au(3) as u16]);
            }
            94 => {
                let (off_bmi, cb_bmi, off_bits, cb_bits) = (au(2) as usize, au(3) as usize, au(4) as usize, au(5) as usize);
                let mut v = alloc::vec![5u16, au(1) as u16];
                let mut packed = Vec::new();
                if let (Some(m), Some(b)) = (r.get(off_bmi..off_bmi + cb_bmi), r.get(off_bits..off_bits + cb_bits)) {
                    packed.extend_from_slice(m);
                    packed.extend_from_slice(b);
                }
                v.extend(words(&packed));
                w.create(au(0), 0x0142, &v);
            }
            82 => {
                // ihFont, LOGFONTW: to LOGFONT16 with an ANSI face.
                let lf = &r[12..];
                let i = |o: usize| ri(lf, o);
                let b = |o: usize| lf.get(o).copied().unwrap_or(0) as u16;
                let mut v = alloc::vec![s16(i(0)), s16(i(4)), s16(i(8)), s16(i(12)), s16(i(16)), b(20) | b(21) << 8, b(22) | b(23) << 8, b(24) | b(25) << 8, b(26) | b(27) << 8];
                let face: Vec<u16> = (0..32).map(|k| w16(lf, 28 + 2 * k)).take_while(|&c| c != 0).collect();
                let mut fa = crate::narrow(&face);
                fa.truncate(31);
                fa.resize(32, 0);
                v.extend(words(&fa));
                w.create(au(0), 0x02fb, &v);
            }
            37 => w.select(au(0)),
            40 => w.delete(au(0)),
            84 | 83 => {
                // EMRTEXT at 36: reference point, chars, offString,
                // options, rectangle, offDx.
                let t = 36;
                let (x, y, n, off, opts) = (ri(r, t), ri(r, t + 4), rd(r, t + 8) as usize, rd(r, t + 12) as usize, rd(r, t + 16));
                let s: Vec<u8> = if ty == 84 {
                    let u: Vec<u16> = (0..n).map(|k| w16(r, off + 2 * k)).collect();
                    crate::narrow(&u)
                } else {
                    r.get(off..off + n).unwrap_or(&[]).to_vec()
                };
                let mut v = alloc::vec![s16(y), s16(x), s.len() as u16, opts as u16];
                if opts & 6 != 0 {
                    for k in 0..4 {
                        v.push(s16(ri(r, t + 20 + 4 * k)));
                    }
                }
                v.extend(words(&s));
                let dx_off = rd(r, t + 36) as usize;
                if dx_off != 0 && dx_off + 4 * n <= r.len() {
                    v.extend((0..s.len()).map(|k| s16(ri(r, dx_off + 4 * k))));
                }
                w.emit(0x0a32, &v);
            }
            76 | 77 => {
                let rop = au(8);
                let (x, y, cx, cy) = (a(4), a(5), a(6), a(7));
                let (off_bmi, cb_bmi, off_bits, cb_bits) = (au(19) as usize, au(20) as usize, au(21) as usize, au(22) as usize);
                if cb_bmi == 0 {
                    w.emit(0x061d, &[rop as u16, (rop >> 16) as u16, s16(cy), s16(cx), s16(y), s16(x)]);
                } else {
                    let (sw, sh) = if ty == 77 { (a(23), a(24)) } else { (cx, cy) };
                    let mut v = alloc::vec![rop as u16, (rop >> 16) as u16, s16(sh), s16(sw), s16(a(10)), s16(a(9)), s16(cy), s16(cx), s16(y), s16(x)];
                    let mut packed = r.get(off_bmi..off_bmi + cb_bmi).unwrap_or(&[]).to_vec();
                    packed.extend_from_slice(r.get(off_bits..off_bits + cb_bits).unwrap_or(&[]));
                    v.extend(words(&packed));
                    w.emit(0x0b41, &v);
                }
            }
            81 => {
                // StretchDIBits: x, y, xSrc, ySrc, cxSrc, cySrc, offBmi,
                // cbBmi, offBits, cbBits, usage, rop, cxDest, cyDest.
                let (off_bmi, cb_bmi, off_bits, cb_bits) = (au(10) as usize, au(11) as usize, au(12) as usize, au(13) as usize);
                let rop = au(15);
                let mut v = alloc::vec![rop as u16, (rop >> 16) as u16, au(14) as u16, s16(a(9)), s16(a(8)), s16(a(7)), s16(a(6)), s16(a(17)), s16(a(16)), s16(a(5)), s16(a(4))];
                let mut packed = r.get(off_bmi..off_bmi + cb_bmi).unwrap_or(&[]).to_vec();
                packed.extend_from_slice(r.get(off_bits..off_bits + cb_bits).unwrap_or(&[]));
                v.extend(words(&packed));
                w.emit(0x0f43, &v);
            }
            80 => {
                // SetDIBitsToDevice: x, y, xSrc, ySrc, cx, cy, offBmi,
                // cbBmi, offBits, cbBits, usage, start, scans.
                let (off_bmi, cb_bmi, off_bits, cb_bits) = (au(10) as usize, au(11) as usize, au(12) as usize, au(13) as usize);
                let mut v = alloc::vec![au(14) as u16, au(16) as u16, au(15) as u16, s16(a(7)), s16(a(6)), s16(a(9)), s16(a(8)), s16(a(5)), s16(a(4))];
                let mut packed = r.get(off_bmi..off_bmi + cb_bmi).unwrap_or(&[]).to_vec();
                packed.extend_from_slice(r.get(off_bits..off_bits + cb_bits).unwrap_or(&[]));
                v.extend(words(&packed));
                w.emit(0x0d33, &v);
            }
            70 => {
                // GdiComment: an MFCOMMENT escape.
                let n = au(0) as usize;
                let d = r.get(12..12 + n).unwrap_or(&[]);
                let mut v = alloc::vec![15u16, n as u16];
                v.extend(words(d));
                w.emit(0x0626, &v);
            }
            _ => {}
        }
        o += size;
    }
    w.emit(0, &[]);
    let mut out = Vec::with_capacity(18 + w.recs.len());
    let total = (18 + w.recs.len()) as u32 / 2;
    for v in [1u16, 9, 0x300] {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&total.to_le_bytes());
    out.extend_from_slice(&(w.slots.len() as u16).to_le_bytes());
    out.extend_from_slice(&w.max.to_le_bytes());
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&w.recs);
    out
}
