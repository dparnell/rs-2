//! Everything that is an IWICBitmapSource: bitmaps, a decoder's frames,
//! format converters, scalers, clippers, flip-rotators and colour
//! transforms. They have one vtable's first eight methods between them.
//! What is made from another source keeps no pixels: it asks the source
//! each time, so a bitmap changed meanwhile comes out as it is now.

use alloc::vec::Vec;

use wic::Frame;
use wic::format::{self, Pf};
use wic::ops;

use crate::com::*;
use crate::com_thunks;
use crate::palette;

pub const IID_SOURCE: Guid = wi(0x120);
pub const IID_BITMAP: Guid = wi(0x121);
const IID_LOCK: Guid = wi(0x123);
const IID_CONVERTER: Guid = wi(0x301);
const IID_SCALER: Guid = wi(0x302);
const IID_CLIPPER: Guid = guid(0xe4fbcf03, 0x223d, 0x4e81, [0x93, 0x33, 0xd6, 0x35, 0x55, 0x6d, 0xd1, 0xb5]);
const IID_TURNER: Guid = guid(0x5009834f, 0x2d6a, 0x41ce, [0x9e, 0x1b, 0x17, 0xc5, 0xaf, 0xf7, 0xa7, 0x82]);
const IID_TRANSFORM: Guid = guid(0xb66f034f, 0xd0e2, 0x40ab, [0xb4, 0x36, 0x6d, 0xe3, 0x9e, 0x32, 0x1a, 0x94]);
const IID_FRAME: Guid = guid(0x3b16811b, 0x6a43, 0x4ec9, [0xa8, 0x13, 0x3d, 0x93, 0x0c, 0x13, 0xb9, 0x40]);

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct Rect {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

unsafe extern "stdcall" {
    #[link_name = "W32KERN.UnmapViewOfFile"]
    fn UnmapViewOfFile(p: usize) -> i32;
}

/// Pixels in memory: this object's or a file mapping's view.
pub struct Pixels {
    pub f: Frame,
    /// The view, and where the pixels are in it.
    pub view: Option<(usize, *mut u8)>,
}

impl Pixels {
    fn base(&mut self) -> *mut u8 {
        self.view.map_or(self.f.data.as_mut_ptr(), |v| v.1)
    }
    fn row(&self, y: u32) -> &[u8] {
        match self.view {
            Some((_, p)) => unsafe { core::slice::from_raw_parts(p.add(y as usize * self.f.stride), self.f.stride) },
            None => self.f.row(y),
        }
    }
}

impl Drop for Pixels {
    fn drop(&mut self) {
        if let Some((v, _)) = self.view {
            unsafe { UnmapViewOfFile(v) };
        }
    }
}

pub enum Body {
    Empty,
    Pixels(Pixels),
    Convert { src: Ref, sf: Pf, df: Pf, pal: Vec<u32> },
    Scale { src: Ref, w: u32, h: u32, mode: u32 },
    Clip { src: Ref, r: Rect },
    Turn { src: Ref, how: u32 },
}

pub type Source = Obj<Body>;

// ---- What any source says ----

pub fn size_of(s: usize) -> Result<(u32, u32), u32> {
    let (mut w, mut h) = (0u32, 0u32);
    let r = call(s, 3, &[addr(&mut w), addr(&mut h)]);
    if failed(r) { Err(r) } else { Ok((w, h)) }
}

pub fn format_of(s: usize) -> Result<Pf, u32> {
    let mut g = [0u8; 16];
    let r = call(s, 4, &[addr(&mut g)]);
    if failed(r) {
        return Err(r);
    }
    Pf::of_guid(&g).ok_or_else(|| {
        trace(format_args!("pixel format {g:02x?}: not known"));
        UNSUPPORTED_FORMAT
    })
}

pub fn dpi_of(s: usize) -> (f64, f64) {
    let (mut x, mut y) = (96.0f64, 96.0f64);
    call(s, 5, &[addr(&mut x), addr(&mut y)]);
    (x, y)
}

/// A source's palette; empty when it has none.
pub fn palette_of(s: usize) -> Vec<u32> {
    let Some(p) = Ref::take(palette::new(Vec::new())) else { return Vec::new() };
    call(s, 6, &[p.get()]);
    palette::colours(p.get())
}

/// Pixels of a source: `r` of it.
fn pixels_of(s: usize, r: Rect, pf: Pf) -> Result<Frame, u32> {
    let mut f = Frame::new(r.w as u32, r.h as u32, pf).ok_or(E_OUTOFMEMORY)?;
    let mut r = r;
    let e = call(s, 7, &[addr(&mut r), f.stride, f.data.len(), f.data.as_mut_ptr() as usize]);
    if failed(e) { Err(e) } else { Ok(f) }
}

/// All of a source, in memory.
pub fn frame_of(s: usize) -> Result<Frame, u32> {
    let (w, h) = size_of(s)?;
    let pf = format_of(s)?;
    let mut f = pixels_of(s, Rect { x: 0, y: 0, w: w as i32, h: h as i32 }, pf)?;
    f.dpi = dpi_of(s);
    if pf.indexed() {
        f.pal = palette_of(s);
    }
    Ok(f)
}

impl Body {
    fn size(&self) -> Result<(u32, u32), u32> {
        match self {
            Body::Empty => Err(NOT_INITIALIZED),
            Body::Pixels(p) => Ok((p.f.w, p.f.h)),
            Body::Convert { src, .. } => size_of(src.get()),
            Body::Scale { w, h, .. } => Ok((*w, *h)),
            Body::Clip { r, .. } => Ok((r.w as u32, r.h as u32)),
            Body::Turn { src, how } => size_of(src.get()).map(|(w, h)| if how & 1 != 0 { (h, w) } else { (w, h) }),
        }
    }

    fn format(&self) -> Result<Pf, u32> {
        match self {
            // A converter says this before it has a source.
            Body::Empty => Ok(format::DONT_CARE),
            Body::Pixels(p) => Ok(p.f.pf),
            Body::Convert { df, .. } => Ok(*df),
            Body::Scale { src, .. } | Body::Clip { src, .. } | Body::Turn { src, .. } => format_of(src.get()),
        }
    }

    /// `r` (inside the picture) to `d`, rows `stride` bytes apart.
    fn copy(&self, r: Rect, stride: usize, d: &mut [u8]) -> Result<(), u32> {
        let (w, h) = (r.w as u32, r.h as u32);
        match self {
            Body::Empty => return Err(NOT_INITIALIZED),
            Body::Pixels(p) => {
                for (y, d) in d.chunks_mut(stride).take(h as usize).enumerate() {
                    format::copy_bits(p.row(r.y as u32 + y as u32), r.x as u32, d, w, p.f.pf.bpp());
                }
            }
            Body::Convert { src, sf, df, pal } => {
                let spal = if sf.indexed() { palette_of(src.get()) } else { Vec::new() };
                // Not more than some rows at a time.
                let step = ((1 << 20) / sf.stride(w).max(1)).max(1) as u32;
                let mut rows = d.chunks_mut(stride);
                for y in (0..h).step_by(step as usize) {
                    let n = step.min(h - y);
                    let f = pixels_of(src.get(), Rect { x: r.x, y: r.y + y as i32, w: r.w, h: n as i32 }, *sf)?;
                    for (i, d) in rows.by_ref().take(n as usize).enumerate() {
                        format::convert_row(f.row(i as u32), *sf, &spal, d, *df, pal, w as usize);
                    }
                }
            }
            Body::Scale { src, w: sw, h: sh, mode } => {
                let mut f = frame_of(src.get())?;
                // A colour without alpha must not colour its neighbours.
                let own = f.pf;
                if *mode != ops::NEAREST && own == format::BGRA32 {
                    f = f.to(format::PBGRA32, &[]).ok_or(E_OUTOFMEMORY)?;
                }
                let f = ops::scale(&f, *sw, *sh, *mode).ok_or(E_OUTOFMEMORY)?;
                let f = if f.pf != own { f.to(own, &[]).ok_or(E_OUTOFMEMORY)? } else { f };
                for (y, d) in d.chunks_mut(stride).take(h as usize).enumerate() {
                    format::copy_bits(f.row(r.y as u32 + y as u32), r.x as u32, d, w, f.pf.bpp());
                }
            }
            Body::Clip { src, r: c } => {
                let mut t = Rect { x: r.x + c.x, y: r.y + c.y, ..r };
                let e = call(src.get(), 7, &[addr(&mut t), stride, d.len(), d.as_mut_ptr() as usize]);
                if failed(e) {
                    return Err(e);
                }
            }
            Body::Turn { src, how } => {
                let (sw, sh) = size_of(src.get())?;
                let f = frame_of(src.get())?;
                let bits = f.pf.bpp();
                let n = bits as usize / 8;
                for (y, d) in d.chunks_mut(stride).take(h as usize).enumerate() {
                    for x in 0..w {
                        let (sx, sy) = ops::turned(r.x as u32 + x, (r.y + y as i32) as u32, sw, sh, *how);
                        let s = f.row(sy);
                        if n > 0 {
                            let (a, b) = (x as usize * n, sx as usize * n);
                            d[a..a + n].copy_from_slice(&s[b..b + n]);
                        } else {
                            let mut b = [0u8];
                            format::copy_bits(s, sx, &mut b, 1, bits);
                            let at = (x * bits) as usize;
                            let m = !(0xffu8 >> bits) >> (at % 8);
                            d[at / 8] = d[at / 8] & !m | b[0] >> (at % 8) & m;
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

// ---- IWICBitmapSource ----

unsafe extern "C" fn get_size(this: &Source, w: *mut u32, h: *mut u32) -> u32 {
    if w.is_null() || h.is_null() {
        return E_INVALIDARG;
    }
    match this.v.size() {
        Ok((a, b)) => {
            put(w, a);
            put(h, b);
            S_OK
        }
        Err(e) => e,
    }
}

unsafe extern "C" fn get_format(this: &Source, g: *mut Guid) -> u32 {
    this.v.format().map_or_else(|e| e, |f| put_guid(g, &f.guid()))
}

unsafe extern "C" fn get_dpi(this: &Source, x: *mut f64, y: *mut f64) -> u32 {
    let d = match &this.v {
        Body::Empty => return NOT_INITIALIZED,
        Body::Pixels(p) => p.f.dpi,
        Body::Convert { src, .. } | Body::Scale { src, .. } | Body::Clip { src, .. } | Body::Turn { src, .. } => dpi_of(src.get()),
    };
    put_f64(x, d.0);
    put_f64(y, d.1);
    S_OK
}

unsafe extern "C" fn copy_palette(this: &Source, p: usize) -> u32 {
    if p == 0 {
        return E_INVALIDARG;
    }
    let c = match &this.v {
        Body::Empty => return NOT_INITIALIZED,
        Body::Pixels(f) => &f.f.pal,
        Body::Convert { pal, .. } => pal,
        Body::Scale { src, .. } | Body::Clip { src, .. } | Body::Turn { src, .. } => return call(src.get(), 6, &[p]),
    };
    if c.is_empty() {
        return NO_PALETTE;
    }
    // InitializeCustom
    call(p, 4, &[c.as_ptr() as usize, c.len()])
}

/// A rectangle given (null: all), if it is inside the picture.
fn rect_in(r: *const Rect, (w, h): (u32, u32)) -> Option<Rect> {
    if r.is_null() {
        return Some(Rect { x: 0, y: 0, w: w as i32, h: h as i32 });
    }
    let r = unsafe { r.read_unaligned() };
    (r.x >= 0 && r.y >= 0 && r.w >= 0 && r.h >= 0 && r.x as u32 + r.w as u32 <= w && r.y as u32 + r.h as u32 <= h).then_some(r)
}

unsafe extern "C" fn copy_pixels(this: &Source, r: *const Rect, stride: u32, size: u32, buf: *mut u8) -> u32 {
    let (Ok(all), Ok(pf)) = (this.v.size(), this.v.format()) else { return NOT_INITIALIZED };
    let Some(r) = rect_in(r, all) else { return E_INVALIDARG };
    if buf.is_null() {
        return E_INVALIDARG;
    }
    if r.w == 0 || r.h == 0 {
        return S_OK;
    }
    let n = (r.w as u64 * pf.bpp() as u64).div_ceil(8);
    if (stride as u64) < n {
        return E_INVALIDARG;
    }
    let need = stride as u64 * (r.h as u64 - 1) + n;
    if (size as u64) < need {
        return SMALL_BUFFER;
    }
    let d = unsafe { core::slice::from_raw_parts_mut(buf, need as usize) };
    this.v.copy(r, stride as usize, d).map_or_else(
        |e| {
            trace(format_args!("CopyPixels {r:?}: {e:08x}"));
            e
        },
        |_| S_OK,
    )
}

macro_rules! qi {
    ($($f:ident $what:literal $($iid:ident),+;)*) => {
        $(unsafe extern "C" fn $f(this: usize, iid: *const Guid, o: *mut usize) -> u32 {
            query_self(this, iid, o, &[IID_SOURCE, $($iid),+], $what)
        })*
    };
}

qi! {
    bitmap_qi "IWICBitmap" IID_BITMAP;
    frame_qi "IWICBitmapFrameDecode" IID_FRAME;
    converter_qi "IWICFormatConverter" IID_CONVERTER;
    scaler_qi "IWICBitmapScaler" IID_SCALER;
    clipper_qi "IWICBitmapClipper" IID_CLIPPER;
    turner_qi "IWICBitmapFlipRotator" IID_TURNER;
    transform_qi "IWICColorTransform" IID_TRANSFORM;
}

// ---- IWICBitmap ----

pub struct Lock {
    _of: Ref,
    w: u32,
    h: u32,
    pf: Pf,
    stride: u32,
    p: usize,
}

unsafe extern "C" fn lock(this: &mut Source, r: *const Rect, _flags: u32, o: *mut usize) -> u32 {
    let me = this as *mut Source as usize;
    let Body::Pixels(p) = &mut this.v else { return NOT_INITIALIZED };
    let Some(r) = rect_in(r, (p.f.w, p.f.h)) else { return out(o, Err(E_INVALIDARG)) };
    let bits = r.x as usize * p.f.pf.bpp() as usize;
    if bits % 8 != 0 {
        return out(o, Err(E_INVALIDARG));
    }
    let (pf, stride) = (p.f.pf, p.f.stride);
    let at = p.base() as usize + r.y as usize * stride + bits / 8;
    let Some(of) = Ref::of(me) else { return E_INVALIDARG };
    out(o, Ok(make(&LOCK_VTBL, Lock { _of: of, w: r.w as u32, h: r.h as u32, pf, stride: stride as u32, p: at })))
}

unsafe extern "C" fn set_palette(this: &mut Source, p: usize) -> u32 {
    let Body::Pixels(b) = &mut this.v else { return NOT_INITIALIZED };
    if p == 0 {
        return E_INVALIDARG;
    }
    if b.f.pf.indexed() {
        b.f.pal = palette::colours(p);
    }
    S_OK
}

unsafe extern "C" fn set_dpi(this: &mut Source, x: f64, y: f64) -> u32 {
    let Body::Pixels(b) = &mut this.v else { return NOT_INITIALIZED };
    b.f.dpi = (x, y);
    S_OK
}

unsafe extern "C" fn lock_qi(this: usize, iid: *const Guid, o: *mut usize) -> u32 {
    query_self(this, iid, o, &[IID_LOCK], "IWICBitmapLock")
}

unsafe extern "C" fn lock_size(this: &Obj<Lock>, w: *mut u32, h: *mut u32) -> u32 {
    put(w, this.v.w);
    put(h, this.v.h);
    S_OK
}

unsafe extern "C" fn lock_stride(this: &Obj<Lock>, s: *mut u32) -> u32 {
    put(s, this.v.stride);
    S_OK
}

unsafe extern "C" fn lock_data(this: &Obj<Lock>, n: *mut u32, p: *mut usize) -> u32 {
    let l = &this.v;
    put(n, if l.h == 0 { 0 } else { l.stride * (l.h - 1) + (l.w * l.pf.bpp()).div_ceil(8) });
    put(p, l.p);
    S_OK
}

unsafe extern "C" fn lock_format(this: &Obj<Lock>, g: *mut Guid) -> u32 {
    put_guid(g, &this.v.pf.guid())
}

// ---- IWICBitmapFrameDecode ----

unsafe extern "C" fn no_metadata(_this: usize, o: *mut usize) -> u32 {
    put(o, 0);
    UNSUPPORTED
}

unsafe extern "C" fn no_contexts(_this: usize, _n: u32, _c: usize, got: *mut u32) -> u32 {
    put(got, 0);
    S_OK
}

unsafe extern "C" fn no_thumbnail(_this: usize, o: *mut usize) -> u32 {
    put(o, 0);
    NO_THUMBNAIL
}

// ---- The others' Initialize ----

/// Initialize once, with a source.
fn set(this: &mut Source, src: usize, b: impl FnOnce(Ref) -> Result<Body, u32>) -> u32 {
    if !matches!(this.v, Body::Empty) {
        return WRONG_STATE;
    }
    let Some(s) = Ref::of(src) else { return E_INVALIDARG };
    match b(s) {
        Ok(b) => {
            this.v = b;
            S_OK
        }
        Err(e) => {
            trace(format_args!("Initialize: {e:08x}"));
            e
        }
    }
}

unsafe extern "C" fn convert(this: &mut Source, src: usize, g: *const Guid, _dither: u32, p: usize, _alpha: f64, kind: u32) -> u32 {
    if g.is_null() {
        return E_INVALIDARG;
    }
    let g = unsafe { g.read_unaligned() };
    set(this, src, |src| {
        let Some(df) = Pf::of_guid(&g).filter(|f| *f != format::DONT_CARE) else {
            trace(format_args!("converter: to pixel format {g:02x?}"));
            return Err(UNSUPPORTED_FORMAT);
        };
        let sf = format_of(src.get())?;
        let mut pal = Vec::new();
        if df.indexed() {
            if p != 0 {
                pal = palette::colours(p);
            }
            if pal.is_empty() && sf.indexed() && sf.bpp() <= df.bpp() {
                pal = palette_of(src.get());
            }
            if pal.is_empty() && kind != 0 && kind != ops::MEDIAN_CUT {
                pal = ops::fixed_palette(kind, false);
            }
            if pal.is_empty() {
                pal = ops::made_palette(&frame_of(src.get())?, 1 << df.bpp(), sf.alpha());
            }
            pal.truncate(1 << df.bpp());
        }
        Ok(Body::Convert { src, sf, df, pal })
    })
}

unsafe extern "C" fn can_convert(_this: usize, s: *const Guid, d: *const Guid, o: *mut u32) -> u32 {
    if s.is_null() || d.is_null() || o.is_null() {
        return E_INVALIDARG;
    }
    let f = |g: *const Guid| Pf::of_guid(&unsafe { g.read_unaligned() });
    put(o, f(s).zip(f(d)).is_some_and(|(s, d)| format::can_convert(s, d)) as u32);
    S_OK
}

unsafe extern "C" fn scale(this: &mut Source, src: usize, w: u32, h: u32, mode: u32) -> u32 {
    if w == 0 || h == 0 || mode > ops::FANT {
        return E_INVALIDARG;
    }
    set(this, src, |src| Ok(Body::Scale { src, w, h, mode }))
}

unsafe extern "C" fn clip(this: &mut Source, src: usize, r: *const Rect) -> u32 {
    set(this, src, |src| {
        let r = rect_in(r, size_of(src.get())?).ok_or(E_INVALIDARG)?;
        Ok(Body::Clip { src, r })
    })
}

unsafe extern "C" fn turn(this: &mut Source, src: usize, how: u32) -> u32 {
    set(this, src, |src| Ok(Body::Turn { src, how }))
}

/// A colour transform: only the pixel format changes, as if both
/// contexts were the same.
unsafe extern "C" fn transform(this: &mut Source, src: usize, _from: usize, _to: usize, g: *const Guid) -> u32 {
    unsafe { convert(this, src, g, 0, 0, 0.0, 0) }
}

com_thunks! {
    __wic_bitmap_qi => bitmap_qi, 12;
    __wic_frame_qi => frame_qi, 12;
    __wic_converter_qi => converter_qi, 12;
    __wic_scaler_qi => scaler_qi, 12;
    __wic_clipper_qi => clipper_qi, 12;
    __wic_turner_qi => turner_qi, 12;
    __wic_transform_qi => transform_qi, 12;
    __wic_addref => addref, 4;
    __wic_src_unref => unref::<Body>, 4;
    __wic_src_size => get_size, 12;
    __wic_src_format => get_format, 8;
    __wic_src_dpi => get_dpi, 12;
    __wic_src_palette => copy_palette, 8;
    __wic_src_pixels => copy_pixels, 20;
    __wic_bitmap_lock => lock, 16;
    __wic_bitmap_set_palette => set_palette, 8;
    __wic_bitmap_set_dpi => set_dpi, 20;
    __wic_lock_qi => lock_qi, 12;
    __wic_lock_unref => unref::<Lock>, 4;
    __wic_lock_size => lock_size, 12;
    __wic_lock_stride => lock_stride, 8;
    __wic_lock_data => lock_data, 12;
    __wic_lock_format => lock_format, 8;
    __wic_no_metadata => no_metadata, 8;
    __wic_no_contexts => no_contexts, 16;
    __wic_no_thumbnail => no_thumbnail, 8;
    __wic_convert => convert, 32;
    __wic_can_convert => can_convert, 16;
    __wic_scale => scale, 20;
    __wic_clip => clip, 12;
    __wic_turn => turn, 12;
    __wic_transform => transform, 20;
}

macro_rules! source_vtbl {
    ($name:ident $n:literal $qi:ident $($m:ident),*) => {
        pub static $name: Vtbl<$n> = Vtbl([$qi, __wic_addref, __wic_src_unref, __wic_src_size, __wic_src_format, __wic_src_dpi, __wic_src_palette, __wic_src_pixels, $($m),*]);
    };
}

source_vtbl!(BITMAP_VTBL 11 __wic_bitmap_qi __wic_bitmap_lock, __wic_bitmap_set_palette, __wic_bitmap_set_dpi);
source_vtbl!(FRAME_VTBL 11 __wic_frame_qi __wic_no_metadata, __wic_no_contexts, __wic_no_thumbnail);
source_vtbl!(CONVERTER_VTBL 10 __wic_converter_qi __wic_convert, __wic_can_convert);
source_vtbl!(SCALER_VTBL 9 __wic_scaler_qi __wic_scale);
source_vtbl!(CLIPPER_VTBL 9 __wic_clipper_qi __wic_clip);
source_vtbl!(TURNER_VTBL 9 __wic_turner_qi __wic_turn);
source_vtbl!(TRANSFORM_VTBL 9 __wic_transform_qi __wic_transform);

static LOCK_VTBL: Vtbl<7> = Vtbl([__wic_lock_qi, __wic_addref, __wic_lock_unref, __wic_lock_size, __wic_lock_stride, __wic_lock_data, __wic_lock_format]);

pub fn new_bitmap(f: Frame, view: Option<(usize, *mut u8)>) -> usize {
    make(&BITMAP_VTBL, Body::Pixels(Pixels { f, view }))
}

pub fn new_frame(f: Frame) -> usize {
    make(&FRAME_VTBL, Body::Pixels(Pixels { f, view: None }))
}
