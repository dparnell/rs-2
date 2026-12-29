//! Metafiles. One is GDI's enhanced metafile, whatever it came from (a
//! WMF is made into one); it is drawn by GDI, and recorded by drawing on
//! GDI's metafile DC.

use alloc::vec::Vec;

use gdip::blend;
use gdip::paint::Pix;

use crate::attrs::Attrs;
use crate::graphics::{Graphics, draw_image};
use crate::image::{ARGB, Bitmap, EMF, Image, WMF, What};
use crate::win::*;
use crate::*;

const PLACEABLE: u32 = 0x9ac6_cdd7;

/// Where a finished recording goes.
enum Out {
    Nowhere,
    File(Vec<u16>),
    Stream(usize),
}

pub struct Meta {
    /// Its handle; 0 while it is recorded.
    h: u32,
    /// The DC it is recorded on.
    dc: u32,
    out: Out,
    /// MetafileType: Wmf, WmfPlaceable, Emf.
    kind: u32,
    /// A WMF's METAHEADER, its size, and a placeable one's box and units
    /// an inch.
    wmf: ([u8; 18], u32, [i32; 4], u32),
    limit: u32,
    /// The records played by an enumeration's callback.
    played: Option<Vec<u8>>,
}

impl Meta {
    fn new(h: u32, kind: u32) -> Meta {
        Meta { h, dc: 0, out: Out::Nowhere, kind, wmf: ([0; 18], 0, [0; 4], 96), limit: 96, played: None }
    }

    pub fn load(d: &[u8]) -> Option<Meta> {
        let u = |at: usize| d.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        let w = |at: usize| d.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
        if u(0)? == 1 && u(40)? == 0x464d_4520 {
            let h = unsafe { SetEnhMetaFileBits(d.len() as u32, d.as_ptr()) };
            return (h != 0).then(|| Meta::new(h, 3));
        }
        let placeable = u(0)? == PLACEABLE;
        let at = if placeable { 22 } else { 0 };
        if !matches!(w(at)?, 1 | 2) || w(at + 2)? != 9 || !matches!(w(at + 4)?, 0x100 | 0x300) {
            return None;
        }
        let i = |at: usize| w(at).unwrap_or(0) as i16 as i32;
        let header = placeable.then(|| ([i(6), i(8), i(10), i(12)], w(14).unwrap_or(96) as u32));
        Meta::of_wmf(&d[at..], header)
    }

    fn of_wmf(d: &[u8], placeable: Option<([i32; 4], u32)>) -> Option<Meta> {
        // METAFILEPICT: MM_ANISOTROPIC, the size in 1/100 mm, no handle.
        let size = placeable.map(|(b, inch)| {
            let k = |n: i32| (n.unsigned_abs() as u64 * 2540 / inch.max(1) as u64) as i32;
            let mut p = [0i32; at(16, 24) / 4];
            p[..3].copy_from_slice(&[8, k(b[2] - b[0]), k(b[3] - b[1])]);
            p
        });
        let h = unsafe { SetWinMetaFileBits(d.len() as u32, d.as_ptr(), 0, size.as_ref().map_or(core::ptr::null(), |s| s.as_ptr())) };
        if h == 0 {
            return None;
        }
        let mut m = Meta::new(h, if placeable.is_some() { 2 } else { 1 });
        if let Some(b) = d.get(..18) {
            m.wmf.0.copy_from_slice(b);
        }
        m.wmf.1 = d.len() as u32;
        if let Some((b, inch)) = placeable {
            (m.wmf.2, m.wmf.3) = (b, inch.max(1));
        }
        Some(m)
    }

    fn header(&self) -> [u32; 25] {
        let mut v = [0u32; 25];
        unsafe { GetEnhMetaFileHeader(self.h, 100, v.as_mut_ptr()) };
        v
    }

    /// The pixels an inch of the device it was made for.
    pub fn dpi(&self) -> (f64, f64) {
        let h = self.header();
        let k = |px: u32, mm: u32| if px > 0 && mm > 0 { px as f64 * 25.4 / mm as f64 } else { 96.0 };
        (k(h[18], h[20]), k(h[19], h[21]))
    }

    /// Its frame in its device's pixels.
    pub fn frame(&self) -> [i32; 4] {
        let (h, dpi) = (self.header(), self.dpi());
        let k = |v: u32, d: f64| libm::rint(v as i32 as f64 * d / 2540.0) as i32;
        let (x, y) = (k(h[6], dpi.0), k(h[7], dpi.1));
        [x, y, (k(h[8], dpi.0) - x).max(1), (k(h[9], dpi.1) - y).max(1)]
    }

    pub fn size(&self) -> (i32, i32) {
        let f = self.frame();
        (f[2], f[3])
    }

    pub fn bytes(&self) -> Vec<u8> {
        unsafe {
            let n = GetEnhMetaFileBits(self.h, 0, core::ptr::null_mut());
            let mut v = alloc::vec![0u8; n as usize];
            GetEnhMetaFileBits(self.h, n, v.as_mut_ptr());
            v
        }
    }

    pub fn copy(&self) -> Meta {
        let h = unsafe { CopyEnhMetaFileW(self.h, core::ptr::null()) };
        let mut m = Meta::new(h, self.kind);
        (m.wmf, m.limit) = (self.wmf, self.limit);
        m
    }

    /// Drawn w x h large, premultiplied. GDI knows no alpha: what is the
    /// same on black and on white is opaque.
    pub fn render(&self, w: i32, h: i32) -> Option<Pix> {
        let draw = |back: u32| {
            let mut c = Canvas::new(w, h)?;
            c.pixels().fill(back);
            unsafe { PlayEnhMetaFile(c.hdc, self.h, &[0, 0, w, h]) };
            Some(c)
        };
        let (mut black, mut white) = (draw(0)?, draw(0xff_ffff)?);
        let data = black.pixels().iter().zip(white.pixels().iter()).map(|(&b, &w)| {
            let seen = |s: u32| 255 - ((w >> s & 255) as i32 - (b >> s & 255) as i32).clamp(0, 255) as u32;
            let a = seen(0).max(seen(8)).max(seen(16));
            let c = |s: u32| (b >> s & 255).min(a) << s;
            a << 24 | c(16) | c(8) | c(0)
        });
        Some(Pix { w, h, data: data.collect() })
    }

    pub fn picture(&self) -> Option<Bitmap> {
        let (w, h) = self.size();
        let (w, h) = (w.min(8192), h.min(8192));
        let mut p = self.render(w, h)?;
        p.data.iter_mut().for_each(|c| *c = blend::unmul(*c));
        let mut b = Bitmap::new(w, h, ARGB)?;
        p.data.chunks_exact(w as usize).enumerate().for_each(|(y, r)| b.write(y as i32, 0, r));
        Some(b)
    }

    pub fn recording(&self) -> u32 {
        self.dc
    }

    /// The recording's end.
    pub fn finish(&mut self) {
        if self.dc == 0 {
            return;
        }
        self.h = unsafe { CloseEnhMetaFile(self.dc) };
        self.dc = 0;
        match core::mem::replace(&mut self.out, Out::Nowhere) {
            Out::Nowhere => {}
            Out::File(name) => {
                write_file(&name, &self.bytes());
            }
            Out::Stream(s) => {
                write_stream(s, &self.bytes());
                stream_release(s);
            }
        }
    }

    /// MetafileHeader.
    fn describe(&self, o: *mut Header) -> Status {
        let h = self.header();
        let (f, dpi) = (self.frame(), self.dpi());
        let mut v = Header { kind: self.kind, size: h[12], version: h[11], flags: 0, dpi: [dpi.0 as f32, dpi.1 as f32], rect: f, header: [0; 22], plus: [0, 0, 0] };
        if self.kind == 3 {
            v.header.copy_from_slice(&h[..22]);
        } else {
            let (m, size, b, inch) = &self.wmf;
            v.size = *size;
            v.version = u16::from_le_bytes([m[4], m[5]]) as u32;
            unsafe { core::ptr::copy_nonoverlapping(m.as_ptr(), v.header.as_mut_ptr() as *mut u8, 18) };
            if self.kind == 2 {
                v.dpi = [*inch as f32; 2];
                v.rect = [b[0], b[1], b[2] - b[0], b[3] - b[1]];
            }
        }
        put(o, v)
    }
}

impl Drop for Meta {
    fn drop(&mut self) {
        self.finish();
        if self.h != 0 {
            unsafe { DeleteEnhMetaFile(self.h) };
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Header {
    kind: u32,
    size: u32,
    version: u32,
    flags: u32,
    dpi: [f32; 2],
    rect: [i32; 4],
    /// METAHEADER or ENHMETAHEADER3.
    header: [u32; 22],
    /// EMF+'s header's size, logical dpi.
    plus: [i32; 3],
}

fn stream_release(s: usize) {
    unsafe {
        let f = *(*(s as *const *const usize)).add(2);
        let f: extern "stdcall" fn(usize) -> u32 = core::mem::transmute(f);
        f(s);
    }
}

fn stream_keep(s: usize) {
    unsafe {
        let f = *(*(s as *const *const usize)).add(1);
        let f: extern "stdcall" fn(usize) -> u32 = core::mem::transmute(f);
        f(s);
    }
}

fn give_meta(o: *mut *mut Image, m: Option<Meta>) -> Status {
    let Some(m) = m else { return ERROR };
    let raw = if m.kind == 3 { EMF } else { WMF };
    let dpi = if m.dc == 0 { m.dpi() } else { (96.0, 96.0) };
    let mut i = Image::new(What::Meta(m), raw);
    i.dpi = dpi;
    give(o, i)
}

fn meta<'a>(i: *mut Image) -> Option<&'a mut Meta> {
    match unsafe { i.as_mut() }.map(|i| &mut i.what) {
        Some(What::Meta(m)) => Some(m),
        _ => None,
    }
}

// ---- Making them ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateMetafileFromEmf(h: u32, delete: i32, o: *mut *mut Image) -> Status {
    let h = if delete != 0 { h } else { unsafe { CopyEnhMetaFileW(h, core::ptr::null()) } };
    give_meta(o, (h != 0).then(|| Meta::new(h, 3)))
}

/// WmfPlaceableFileHeader (packed).
fn placeable(p: *const u8) -> Option<([i32; 4], u32)> {
    let b = many(p, 22)?;
    let i = |at: usize| i16::from_le_bytes([b[at], b[at + 1]]) as i32;
    (b.len() == 22).then(|| ([i(6), i(8), i(10), i(12)], i(14) as u32))
}

fn of_hmf(h: u32, p: *const u8) -> Option<Meta> {
    unsafe {
        let n = GetMetaFileBitsEx(h, 0, core::ptr::null_mut());
        let mut v = alloc::vec![0u8; n as usize];
        GetMetaFileBitsEx(h, n, v.as_mut_ptr());
        Meta::of_wmf(&v, if p.is_null() { None } else { placeable(p) })
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateMetafileFromWmf(h: u32, delete: i32, p: *const u8, o: *mut *mut Image) -> Status {
    let m = of_hmf(h, p);
    if delete != 0 && m.is_some() {
        unsafe { DeleteMetaFile(h) };
    }
    give_meta(o, m)
}

fn from_file(name: *const u16) -> Option<Meta> {
    Meta::load(&read_file(&text(name, -1))?)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateMetafileFromFile(name: *const u16, o: *mut *mut Image) -> Status {
    give_meta(o, from_file(name))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateMetafileFromWmfFile(name: *const u16, p: *const u8, o: *mut *mut Image) -> Status {
    let m = match placeable(p) {
        Some(h) if !p.is_null() => read_file(&text(name, -1)).and_then(|d| if d.starts_with(&PLACEABLE.to_le_bytes()) { Meta::load(&d) } else { Meta::of_wmf(&d, Some(h)) }),
        _ => from_file(name),
    };
    give_meta(o, m)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateMetafileFromStream(s: usize, o: *mut *mut Image) -> Status {
    if s == 0 {
        return INVALID;
    }
    give_meta(o, Meta::load(&read_stream(s)))
}

// ---- About them ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetMetafileHeaderFromEmf(h: u32, o: *mut Header) -> Status {
    // (The handle stays the caller's.)
    let m = core::mem::ManuallyDrop::new(Meta::new(h, 3));
    if m.header()[0] != 1 {
        return INVALID;
    }
    m.describe(o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetMetafileHeaderFromWmf(h: u32, p: *const u8, o: *mut Header) -> Status {
    of_hmf(h, p).map_or(INVALID, |m| m.describe(o))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetMetafileHeaderFromFile(name: *const u16, o: *mut Header) -> Status {
    from_file(name).map_or(ERROR, |m| m.describe(o))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetMetafileHeaderFromStream(s: usize, o: *mut Header) -> Status {
    if s == 0 {
        return INVALID;
    }
    Meta::load(&read_stream(s)).map_or(ERROR, |m| m.describe(o))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetMetafileHeaderFromMetafile(i: *mut Image, o: *mut Header) -> Status {
    meta(i).map_or(INVALID, |m| m.describe(o))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetHemfFromMetafile(i: *mut Image, o: *mut usize) -> Status {
    let Some(m) = meta(i).filter(|m| m.h != 0) else { return INVALID };
    put(o, handle(unsafe { CopyEnhMetaFileW(m.h, core::ptr::null()) }))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetMetafileDownLevelRasterizationLimit(i: *mut Image, o: *mut u32) -> Status {
    meta(i).map_or(INVALID, |m| put(o, m.limit))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetMetafileDownLevelRasterizationLimit(i: *mut Image, v: u32) -> Status {
    let Some(m) = meta(i).filter(|_| v == 0 || v >= 10) else { return INVALID };
    m.limit = if v == 0 { 96 } else { v };
    OK
}

/// A WMF's bits of an EMF; flags: 2, with a placeable header.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipEmfToWmfBits(h: u32, n: u32, p: *mut u8, mode: i32, flags: u32) -> u32 {
    unsafe {
        let dc = GetDC(0);
        let at = if flags & 2 != 0 { 22 } else { 0 };
        let r = if p.is_null() || n < at {
            GetWinMetaFileBits(h, 0, core::ptr::null_mut(), mode, dc)
        } else {
            GetWinMetaFileBits(h, n - at, p.add(at as usize), mode, dc)
        };
        ReleaseDC(0, dc);
        if r == 0 {
            return 0;
        }
        if !p.is_null() && at != 0 && n >= at {
            let f = core::mem::ManuallyDrop::new(Meta::new(h, 3)).header();
            // In twips.
            let k = |v: u32| (v as i32 as i64 * 1440 / 2540) as i16 as u16;
            let mut w = [0u16; 11];
            (w[0], w[1]) = (PLACEABLE as u16, (PLACEABLE >> 16) as u16);
            (0..4).for_each(|i| w[3 + i] = k(f[6 + i]));
            w[7] = 1440;
            w[10] = w[..10].iter().fold(0, |a, b| a ^ b);
            core::ptr::copy_nonoverlapping(w.as_ptr() as *const u8, p, 22);
        }
        r + at
    }
}

// ---- Recording ----

fn record(hdc: u32, frame: Option<[f64; 4]>, u: u32, desc: *const u16, out: Out, o: *mut *mut Image) -> Status {
    if hdc == 0 || !(2..=7).contains(&u) {
        return INVALID;
    }
    // The frame in 1/100 mm.
    let dpi = unsafe { GetDeviceCaps(hdc, 88) }.max(1) as f64;
    let mm = |n: i32| unsafe { GetDeviceCaps(hdc, n) }.max(1) as f64;
    let k = match u {
        7 => 1.0,
        2 => mm(4) * 100.0 / mm(8),
        u => unit(u, dpi) / dpi * 2540.0,
    };
    let r = frame.map(|r| {
        let v = |x: f64| libm::rint(x * k) as i32;
        [v(r[0]), v(r[1]), v(r[0] + r[2]), v(r[1] + r[3])]
    });
    let dc = unsafe { CreateEnhMetaFileW(hdc, core::ptr::null(), r.as_ref().map_or(core::ptr::null(), |r| r), desc) };
    if dc == 0 {
        return ERROR;
    }
    if let Out::Stream(s) = out {
        stream_keep(s);
    }
    let mut m = Meta::new(0, 3);
    (m.dc, m.out) = (dc, out);
    give_meta(o, Some(m))
}

fn floats(r: *const RectF) -> Option<[f64; 4]> {
    unsafe { r.as_ref() }.map(|r| [r.x as f64, r.y as f64, r.w as f64, r.h as f64])
}

fn ints(r: *const RectI) -> Option<[f64; 4]> {
    unsafe { r.as_ref() }.map(|r| [r.x as f64, r.y as f64, r.w as f64, r.h as f64])
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipRecordMetafile(hdc: u32, _ty: u32, r: *const RectF, u: u32, desc: *const u16, o: *mut *mut Image) -> Status {
    record(hdc, floats(r), u, desc, Out::Nowhere, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipRecordMetafileI(hdc: u32, _ty: u32, r: *const RectI, u: u32, desc: *const u16, o: *mut *mut Image) -> Status {
    record(hdc, ints(r), u, desc, Out::Nowhere, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipRecordMetafileFileName(name: *const u16, hdc: u32, _ty: u32, r: *const RectF, u: u32, desc: *const u16, o: *mut *mut Image) -> Status {
    record(hdc, floats(r), u, desc, Out::File(text(name, -1)), o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipRecordMetafileFileNameI(name: *const u16, hdc: u32, _ty: u32, r: *const RectI, u: u32, desc: *const u16, o: *mut *mut Image) -> Status {
    record(hdc, ints(r), u, desc, Out::File(text(name, -1)), o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipRecordMetafileStream(s: usize, hdc: u32, _ty: u32, r: *const RectF, u: u32, desc: *const u16, o: *mut *mut Image) -> Status {
    if s == 0 {
        return INVALID;
    }
    record(hdc, floats(r), u, desc, Out::Stream(s), o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipRecordMetafileStreamI(s: usize, hdc: u32, _ty: u32, r: *const RectI, u: u32, desc: *const u16, o: *mut *mut Image) -> Status {
    if s == 0 {
        return INVALID;
    }
    record(hdc, ints(r), u, desc, Out::Stream(s), o)
}

// ---- Enumerating ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipPlayMetafileRecord(i: *mut Image, ty: u32, _flags: u32, n: u32, p: *const u8) -> Status {
    let Some(m) = meta(i) else { return INVALID };
    let (Some(v), Some(d)) = (&mut m.played, many(p, n as i32)) else { return WRONG_STATE };
    // (The header and the end are there anyway.)
    if ty != 1 && ty != 14 && ty < 0x4000 {
        v.extend(ty.to_le_bytes());
        v.extend((n + 8).to_le_bytes());
        v.extend(d);
    }
    OK
}

type Record = extern "stdcall" fn(u32, u32, u32, *const u8, usize) -> i32;

/// Give a program a metafile's records; the ones it plays (with the one
/// above) make up the picture that is then drawn.
fn enumerate(g: *mut Graphics, i: *mut Image, src: Option<R>, to: Option<[P; 3]>, at: P, cb: usize, data: usize, a: *mut Attrs) -> Status {
    let (g, a) = (get!(g), unsafe { a.as_ref() });
    let Some(m) = meta(i) else { return INVALID };
    if cb == 0 {
        return draw_image(g, get!(i), src, to.as_ref(), at, a);
    }
    let f: Record = unsafe { core::mem::transmute(cb) };
    let (b, kind, wmf) = (m.bytes(), m.kind, m.wmf);
    m.played = Some(Vec::new());
    let u = |at: usize| b.get(at..at + 4).map_or(0, |b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
    let head = (u(4) as usize).min(b.len());
    let (mut p, mut stopped) = (0, false);
    while p + 8 <= b.len() {
        let n = u(p + 4) as usize;
        if n < 8 || p + n > b.len() {
            break;
        }
        if f(u(p), 0, n as u32 - 8, b[p + 8..].as_ptr(), data) == 0 {
            stopped = true;
            break;
        }
        p += n;
    }
    let played = meta(i).and_then(|m| m.played.take()).unwrap_or_default();
    if stopped {
        return 9; // Aborted
    }
    if played.is_empty() {
        return OK;
    }
    let mut v = b[..head].to_vec();
    v.extend(&played);
    v.extend([14u32, 20, 0, 16, 20].iter().flat_map(|v| v.to_le_bytes()));
    let (mut q, mut count) = (0, 0u32);
    while q + 8 <= v.len() {
        q += (u32::from_le_bytes([v[q + 4], v[q + 5], v[q + 6], v[q + 7]]) as usize).max(8);
        count += 1;
    }
    let n = v.len() as u32;
    v[48..52].copy_from_slice(&n.to_le_bytes());
    v[52..56].copy_from_slice(&count.to_le_bytes());
    let h = unsafe { SetEnhMetaFileBits(n, v.as_ptr()) };
    if h == 0 {
        return ERROR;
    }
    let mut m = Meta::new(h, kind);
    m.wmf = wmf;
    let dpi = m.dpi();
    let mut t = Image::new(What::Meta(m), EMF);
    t.dpi = dpi;
    draw_image(g, &mut t, src, to.as_ref(), at, a)
}

fn three(p: Option<Vec<P>>) -> Option<[P; 3]> {
    p.and_then(|p| p[..].try_into().ok())
}

fn sides(r: R) -> Option<[P; 3]> {
    Some([(r.x, r.y), (r.x + r.w, r.y), (r.x, r.y + r.h)])
}

/// A part in a unit, in its pixels.
fn source(i: *mut Image, r: R, u: u32) -> Option<R> {
    let d = unsafe { i.as_ref() }?.dpi;
    let (a, b) = (unit(u, d.0), unit(u, d.1));
    Some(R::new(r.x * a, r.y * b, r.w * a, r.h * b))
}

macro_rules! enumerations {
    ($($name:ident $pt:ident $rc:ident $kind:ident $src:ident;)*) => {$(enumerations! { @$kind $src $name $pt $rc })*};
    (@point all $name:ident $pt:ident $rc:ident) => {
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $name(g: *mut Graphics, i: *mut Image, p: *const $pt, cb: usize, data: usize, a: *mut Attrs) -> Status {
            let p = get!(p.cast_mut());
            enumerate(g, i, None, None, (p.x as f64, p.y as f64), cb, data, a)
        }
    };
    (@points all $name:ident $pt:ident $rc:ident) => {
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $name(g: *mut Graphics, i: *mut Image, p: *const $pt, n: i32, cb: usize, data: usize, a: *mut Attrs) -> Status {
            let Some(to) = three(many(p, n).map(|v| v.iter().map(|p| (p.x as f64, p.y as f64)).collect())) else { return INVALID };
            enumerate(g, i, None, Some(to), (0.0, 0.0), cb, data, a)
        }
    };
    (@rect all $name:ident $pt:ident $rc:ident) => {
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $name(g: *mut Graphics, i: *mut Image, r: *const $rc, cb: usize, data: usize, a: *mut Attrs) -> Status {
            let r = get!(r.cast_mut());
            enumerate(g, i, None, sides(R::new(r.x as f64, r.y as f64, r.w as f64, r.h as f64)), (0.0, 0.0), cb, data, a)
        }
    };
    (@point part $name:ident $pt:ident $rc:ident) => {
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $name(g: *mut Graphics, i: *mut Image, p: *const $pt, s: *const $rc, u: u32, cb: usize, data: usize, a: *mut Attrs) -> Status {
            let (p, s) = (get!(p.cast_mut()), get!(s.cast_mut()));
            enumerate(g, i, source(i, R::new(s.x as f64, s.y as f64, s.w as f64, s.h as f64), u), None, (p.x as f64, p.y as f64), cb, data, a)
        }
    };
    (@points part $name:ident $pt:ident $rc:ident) => {
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $name(g: *mut Graphics, i: *mut Image, p: *const $pt, n: i32, s: *const $rc, u: u32, cb: usize, data: usize, a: *mut Attrs) -> Status {
            let Some(to) = three(many(p, n).map(|v| v.iter().map(|p| (p.x as f64, p.y as f64)).collect())) else { return INVALID };
            let s = get!(s.cast_mut());
            enumerate(g, i, source(i, R::new(s.x as f64, s.y as f64, s.w as f64, s.h as f64), u), Some(to), (0.0, 0.0), cb, data, a)
        }
    };
    (@rect part $name:ident $pt:ident $rc:ident) => {
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $name(g: *mut Graphics, i: *mut Image, r: *const $rc, s: *const $rc, u: u32, cb: usize, data: usize, a: *mut Attrs) -> Status {
            let (r, s) = (get!(r.cast_mut()), get!(s.cast_mut()));
            let to = sides(R::new(r.x as f64, r.y as f64, r.w as f64, r.h as f64));
            enumerate(g, i, source(i, R::new(s.x as f64, s.y as f64, s.w as f64, s.h as f64), u), to, (0.0, 0.0), cb, data, a)
        }
    };
}

enumerations! {
    GdipEnumerateMetafileDestPoint PointF RectF point all;
    GdipEnumerateMetafileDestPointI PointI RectI point all;
    GdipEnumerateMetafileDestPoints PointF RectF points all;
    GdipEnumerateMetafileDestPointsI PointI RectI points all;
    GdipEnumerateMetafileDestRect PointF RectF rect all;
    GdipEnumerateMetafileDestRectI PointI RectI rect all;
    GdipEnumerateMetafileSrcRectDestPoint PointF RectF point part;
    GdipEnumerateMetafileSrcRectDestPointI PointI RectI point part;
    GdipEnumerateMetafileSrcRectDestPoints PointF RectF points part;
    GdipEnumerateMetafileSrcRectDestPointsI PointI RectI points part;
    GdipEnumerateMetafileSrcRectDestRect PointF RectF rect part;
    GdipEnumerateMetafileSrcRectDestRectI PointI RectI rect part;
}

/// A stream of a file, GENERIC_READ or GENERIC_WRITE.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateStreamOnFile(name: *const u16, access: u32, o: *mut usize) -> Status {
    if name.is_null() || o.is_null() {
        return INVALID;
    }
    let mode = match access >> 30 {
        0b10 => 0x20,
        0b01 => 0x1021,
        0b11 => 0x22,
        _ => return INVALID,
    };
    match unsafe { SHCreateStreamOnFileW(name, mode, o) } {
        0 => OK,
        0x8007_0002 | 0x8007_0003 => NO_FILE,
        _ => WIN32,
    }
}
