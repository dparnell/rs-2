//! W32WIC.DLL: WINDOWSCODECS.DLL and WINDOWSCODECSEXT.DLL of rs2's Win32
//! layer (docs/WIN32.md, "The Windows Imaging Component"). .NET's WPF
//! reads and converts every picture with it.
//!
//! - com.rs: objects, vtables, other objects' methods;
//! - source.rs: bitmaps, frames, converters, scalers and the others that
//!   are picture sources;
//! - codecs.rs: decoders, encoders and what is known of them;
//! - palette.rs: palettes and colour contexts; stream.rs: IWICStream;
//! - proxies.rs: the interfaces' methods as functions (WPF calls them);
//! - the pictures themselves: crates/wic.
//!
//! Not here: metadata (none is ever found), colour management (a colour
//! transform only changes the pixel format), HD Photo, files of more than
//! one picture made.

#![no_std]
#![no_main]
#![allow(non_snake_case)]
#![allow(clippy::missing_safety_doc, clippy::too_many_arguments)]

extern crate alloc;
extern crate os2;

mod codecs;
pub mod com;
mod palette;
mod proxies;
mod source;
mod stream;
#[cfg(target_arch = "x86")]
mod thunks;

#[cfg(target_arch = "x86_64")]
include!(concat!(env!("OUT_DIR"), "/w64.rs"));

/// The size of a pointer (docs/WIN64.md).
pub const PTR: usize = size_of::<usize>();

/// An offset in a structure: in the 32-bit and in the 64-bit one.
pub const fn at(o32: usize, o64: usize) -> usize {
    if PTR == 8 { o64 } else { o32 }
}

use alloc::vec::Vec;

use wic::Frame;
use wic::format::{self, Pf};

use com::*;
use source::Body;

const CLSID_FACTORY: Guid = guid(0xcacaf262, 0x9370, 0x4615, [0xa1, 0x3b, 0x9f, 0x55, 0x39, 0xda, 0x4c, 0x0a]);
const IID_FACTORY: Guid = guid(0xec5ec8a9, 0xc395, 0x4314, [0x9c, 0x77, 0x54, 0xd7, 0xa9, 0x35, 0xff, 0x70]);
const IID_COMPONENT_FACTORY: Guid = guid(0x412d0c3a, 0x9650, 0x44fa, [0xaf, 0x5b, 0xdd, 0x2a, 0x06, 0xc8, 0xe8, 0xfb]);
const IID_ENUM_UNKNOWN: Guid = ole(0x100);
const WINCODEC_SDK: [u32; 2] = [0x236, 0x237];

unsafe extern "stdcall" {
    #[link_name = "W32USER.GetDC"]
    fn GetDC(h: u32) -> u32;
    #[link_name = "W32USER.ReleaseDC"]
    fn ReleaseDC(h: u32, hdc: u32) -> i32;
    #[link_name = "W32USER.GetObjectW"]
    fn GetObjectW(h: u32, n: i32, p: *mut u8) -> i32;
    #[link_name = "W32USER.GetDIBits"]
    fn GetDIBits(hdc: u32, hbm: u32, start: u32, n: u32, bits: *mut u8, bmi: *mut u8, usage: u32) -> i32;
    #[link_name = "W32USER.DeleteObject"]
    fn DeleteObject(o: u32) -> i32;
    #[link_name = "W32USER.GetIconInfo"]
    fn GetIconInfo(h: u32, ii: *mut IconInfo) -> i32;
    #[link_name = "W32KERN.MapViewOfFile"]
    fn MapViewOfFile(h: u32, access: u32, off_hi: u32, off_lo: u32, n: usize) -> usize;
    #[link_name = "W32KERN.UnmapViewOfFile"]
    fn UnmapViewOfFile(p: usize) -> i32;
}

#[unsafe(no_mangle)]
#[cfg_attr(target_arch = "x86", unsafe(link_section = ".text.start"))]
pub extern "C" fn _start(_hmod: u32, _flag: u32) -> u32 {
    1
}

// ---- The factory (IWICImagingFactory, IWICComponentFactory) ----

fn new_factory() -> usize {
    make(&FACTORY_VTBL, ())
}

unsafe extern "C" fn qi(this: usize, iid: *const Guid, o: *mut usize) -> u32 {
    query_self(this, iid, o, &[IID_FACTORY, IID_COMPONENT_FACTORY], "IWICImagingFactory")
}

unsafe extern "C" fn from_filename(_this: usize, name: *const u16, _vendor: usize, _access: u32, _opt: u32, o: *mut usize) -> u32 {
    out(o, codecs::decoder_of_file(name))
}

unsafe extern "C" fn from_stream(_this: usize, stm: usize, _vendor: usize, _opt: u32, o: *mut usize) -> u32 {
    out(o, codecs::decoder_of_stream(stm))
}

unsafe extern "C" fn from_handle(_this: usize, h: usize, _vendor: usize, _opt: u32, o: *mut usize) -> u32 {
    out(o, stream::read_handle(h as u32).and_then(|b| codecs::decoder_for(&b)))
}

unsafe extern "C" fn component_info(_this: usize, clsid: *const Guid, o: *mut usize) -> u32 {
    if clsid.is_null() {
        return E_INVALIDARG;
    }
    let g = unsafe { clsid.read_unaligned() };
    out(
        o,
        codecs::find(&g).map(codecs::new_info).ok_or_else(|| {
            trace(format_args!("component {g:02x?}: none"));
            NO_COMPONENT
        }),
    )
}

unsafe extern "C" fn decoder(_this: usize, g: *const Guid, _vendor: usize, o: *mut usize) -> u32 {
    if g.is_null() {
        return E_INVALIDARG;
    }
    out(o, codecs::decoder_by_container(&unsafe { g.read_unaligned() }))
}

unsafe extern "C" fn encoder(_this: usize, g: *const Guid, _vendor: usize, o: *mut usize) -> u32 {
    if g.is_null() {
        return E_INVALIDARG;
    }
    out(o, codecs::encoder_by_container(&unsafe { g.read_unaligned() }))
}

unsafe extern "C" fn new_palette(_this: usize, o: *mut usize) -> u32 {
    out(o, Ok(palette::new(Vec::new())))
}

unsafe extern "C" fn new_converter(_this: usize, o: *mut usize) -> u32 {
    out(o, Ok(make(&source::CONVERTER_VTBL, Body::Empty)))
}

unsafe extern "C" fn new_scaler(_this: usize, o: *mut usize) -> u32 {
    out(o, Ok(make(&source::SCALER_VTBL, Body::Empty)))
}

unsafe extern "C" fn new_clipper(_this: usize, o: *mut usize) -> u32 {
    out(o, Ok(make(&source::CLIPPER_VTBL, Body::Empty)))
}

unsafe extern "C" fn new_turner(_this: usize, o: *mut usize) -> u32 {
    out(o, Ok(make(&source::TURNER_VTBL, Body::Empty)))
}

unsafe extern "C" fn new_stream(_this: usize, o: *mut usize) -> u32 {
    out(o, Ok(stream::new()))
}

unsafe extern "C" fn new_context(_this: usize, o: *mut usize) -> u32 {
    out(o, Ok(palette::new_context()))
}

unsafe extern "C" fn new_transform(_this: usize, o: *mut usize) -> u32 {
    out(o, Ok(make(&source::TRANSFORM_VTBL, Body::Empty)))
}

fn format_at(g: *const Guid) -> Result<Pf, u32> {
    if g.is_null() {
        return Err(E_INVALIDARG);
    }
    let g = unsafe { g.read_unaligned() };
    Pf::of_guid(&g).filter(|f| *f != format::DONT_CARE).ok_or_else(|| {
        trace(format_args!("a bitmap of pixel format {g:02x?}: not known"));
        UNSUPPORTED_FORMAT
    })
}

unsafe extern "C" fn bitmap(_this: usize, w: u32, h: u32, g: *const Guid, _opt: u32, o: *mut usize) -> u32 {
    if w == 0 || h == 0 {
        return out(o, Err(E_INVALIDARG));
    }
    out(o, format_at(g).and_then(|f| Frame::new(w, h, f).ok_or(E_OUTOFMEMORY)).map(|f| source::new_bitmap(f, None)))
}

unsafe extern "C" fn bitmap_from_source(_this: usize, s: usize, _opt: u32, o: *mut usize) -> u32 {
    if s == 0 {
        return out(o, Err(E_INVALIDARG));
    }
    out(o, source::frame_of(s).map(|f| source::new_bitmap(f, None)))
}

unsafe extern "C" fn bitmap_from_rect(_this: usize, s: usize, x: i32, y: i32, w: i32, h: i32, o: *mut usize) -> u32 {
    let Some(c) = Ref::take(make(&source::CLIPPER_VTBL, Body::Empty)) else { return E_OUTOFMEMORY };
    let mut r = source::Rect { x, y, w, h };
    let e = call(c.get(), 8, &[s, addr(&mut r)]);
    if failed(e) {
        return out(o, Err(e));
    }
    out(o, source::frame_of(c.get()).map(|f| source::new_bitmap(f, None)))
}

unsafe extern "C" fn bitmap_from_memory(_this: usize, w: u32, h: u32, g: *const Guid, stride: u32, size: u32, p: *const u8, o: *mut usize) -> u32 {
    let go = || {
        let pf = format_at(g)?;
        let n = (w as u64 * pf.bpp() as u64).div_ceil(8);
        if w == 0 || h == 0 || p.is_null() || (stride as u64) < n || (size as u64) < stride as u64 * (h as u64 - 1) + n {
            return Err(E_INVALIDARG);
        }
        let mut f = Frame::new(w, h, pf).ok_or(E_OUTOFMEMORY)?;
        for y in 0..h {
            let s = unsafe { core::slice::from_raw_parts(p.add(y as usize * stride as usize), n as usize) };
            f.row_mut(y)[..n as usize].copy_from_slice(s);
        }
        Ok(source::new_bitmap(f, None))
    };
    out(o, go())
}

/// ICONINFO.
#[repr(C)]
#[derive(Default)]
struct IconInfo {
    icon: i32,
    x: u32,
    y: u32,
    mask: usize,
    colour: usize,
}

/// A GDI bitmap's pixels, as 32 bits each; and how many bits its own
/// have.
fn gdi_pixels(hbm: u32) -> Result<(Frame, u32), u32> {
    let mut bm = [0u32; at(24, 32) / 4];
    if hbm == 0 || unsafe { GetObjectW(hbm, at(24, 32) as i32, bm.as_mut_ptr() as *mut u8) } == 0 {
        return Err(E_INVALIDARG);
    }
    let (w, h, bits) = (bm[1], bm[2], bm[4] >> 16);
    let mut f = Frame::new(w, h, format::BGR32).ok_or(E_OUTOFMEMORY)?;
    let mut bmi = [0u32; 11];
    bmi[0] = 40;
    bmi[1] = w;
    bmi[2] = (h as i32).wrapping_neg() as u32;
    bmi[3] = 1 | 32 << 16;
    unsafe {
        let dc = GetDC(0);
        let n = GetDIBits(dc, hbm, 0, h, f.data.as_mut_ptr(), bmi.as_mut_ptr() as *mut u8, 0);
        ReleaseDC(0, dc);
        if n == 0 {
            return Err(E_INVALIDARG);
        }
    }
    Ok((f, bits))
}

unsafe extern "C" fn bitmap_from_hbitmap(_this: usize, hbm: u32, _pal: u32, opt: u32, o: *mut usize) -> u32 {
    out(
        o,
        gdi_pixels(hbm).map(|(mut f, bits)| {
            match (bits, opt) {
                (32, 0) => f.pf = format::BGRA32,
                (32, 1) => f.pf = format::PBGRA32,
                _ => {}
            }
            source::new_bitmap(f, None)
        }),
    )
}

unsafe extern "C" fn bitmap_from_hicon(_this: usize, h: u32, o: *mut usize) -> u32 {
    let mut ii = IconInfo::default();
    if h == 0 || unsafe { GetIconInfo(h, &mut ii) } == 0 {
        return out(o, Err(E_INVALIDARG));
    }
    let go = || {
        let mask = gdi_pixels(ii.mask as u32)?.0;
        // Without colours the mask is two pictures high: the masks, then
        // the pixels.
        let mut f = if ii.colour != 0 {
            gdi_pixels(ii.colour as u32)?.0
        } else {
            let mut f = Frame::new(mask.w, mask.h / 2, format::BGR32).ok_or(E_OUTOFMEMORY)?;
            let n = f.data.len();
            f.data.copy_from_slice(&mask.data[n..2 * n]);
            f
        };
        f.pf = format::BGRA32;
        if f.data.chunks_exact(4).all(|p| p[3] == 0) {
            for (p, m) in f.data.chunks_exact_mut(4).zip(mask.data.chunks_exact(4)) {
                if m[0] != 0 { p.fill(0) } else { p[3] = 255 }
            }
        }
        Ok(source::new_bitmap(f, None))
    };
    let r = go();
    for b in [ii.mask as u32, ii.colour as u32] {
        if b != 0 {
            unsafe { DeleteObject(b) };
        }
    }
    out(o, r)
}

unsafe extern "C" fn enumerate(_this: usize, types: u32, _opt: u32, o: *mut usize) -> u32 {
    let items = codecs::all(types).into_iter().filter_map(Ref::take).collect();
    out(o, Ok(make(&ENUM_VTBL, Enum { items, at: 0 })))
}

/// What there is none of, with `o` the last of 2, 3 or 4 arguments.
unsafe extern "C" fn none2(_this: usize, _a: usize, o: *mut usize) -> u32 {
    out(o, Err(UNSUPPORTED))
}

unsafe extern "C" fn none3(_this: usize, _a: usize, _b: usize, o: *mut usize) -> u32 {
    out(o, Err(UNSUPPORTED))
}

unsafe extern "C" fn none4(_this: u32, _a: u32, _b: u32, _c: u32, o: *mut usize) -> u32 {
    out(o, Err(UNSUPPORTED))
}

unsafe extern "C" fn none5(_this: u32, _a: u32, _b: u32, _c: u32, _d: u32, o: *mut usize) -> u32 {
    out(o, Err(UNSUPPORTED))
}

unsafe extern "C" fn new_bag(_this: u32, _p: u32, _n: u32, o: *mut usize) -> u32 {
    out(o, Ok(codecs::new_bag()))
}

// ---- IEnumUnknown ----

pub struct Enum {
    items: Vec<Ref>,
    at: usize,
}

unsafe extern "C" fn en_qi(this: usize, iid: *const Guid, o: *mut usize) -> u32 {
    query_self(this, iid, o, &[IID_ENUM_UNKNOWN], "IEnumUnknown")
}

unsafe extern "C" fn en_next(this: &mut Obj<Enum>, n: u32, o: *mut usize, got: *mut u32) -> u32 {
    let e = &mut this.v;
    let m = (e.items.len() - e.at).min(n as usize);
    for i in 0..m {
        put(unsafe { o.add(i) }, e.items[e.at + i].clone().give());
    }
    e.at += m;
    put(got, m as u32);
    if m == n as usize { S_OK } else { S_FALSE }
}

unsafe extern "C" fn en_skip(this: &mut Obj<Enum>, n: u32) -> u32 {
    let e = &mut this.v;
    let ok = n as usize <= e.items.len() - e.at;
    e.at = (e.at + n as usize).min(e.items.len());
    if ok { S_OK } else { S_FALSE }
}

unsafe extern "C" fn en_reset(this: &mut Obj<Enum>) -> u32 {
    this.v.at = 0;
    S_OK
}

unsafe extern "C" fn en_clone(this: &Obj<Enum>, o: *mut usize) -> u32 {
    out(o, Ok(make(&ENUM_VTBL, Enum { items: this.v.items.clone(), at: this.v.at })))
}

com_thunks! {
    __wic_qi => qi, 12;
    __wic_fac_addref => addref, 4;
    __wic_fac_unref => unref::<()>, 4;
    __wic_from_filename => from_filename, 24;
    __wic_from_stream => from_stream, 20;
    __wic_from_handle => from_handle, 20;
    __wic_component_info => component_info, 12;
    __wic_decoder => decoder, 16;
    __wic_encoder => encoder, 16;
    __wic_new_palette => new_palette, 8;
    __wic_new_converter => new_converter, 8;
    __wic_new_scaler => new_scaler, 8;
    __wic_new_clipper => new_clipper, 8;
    __wic_new_turner => new_turner, 8;
    __wic_new_stream => new_stream, 8;
    __wic_new_context => new_context, 8;
    __wic_new_transform => new_transform, 8;
    __wic_bitmap => bitmap, 24;
    __wic_bitmap_from_source => bitmap_from_source, 16;
    __wic_bitmap_from_rect => bitmap_from_rect, 28;
    __wic_bitmap_from_memory => bitmap_from_memory, 32;
    __wic_bitmap_from_hbitmap => bitmap_from_hbitmap, 20;
    __wic_bitmap_from_hicon => bitmap_from_hicon, 12;
    __wic_enumerate => enumerate, 16;
    __wic_none2 => none2, 12;
    __wic_none3 => none3, 16;
    __wic_none4 => none4, 20;
    __wic_none5 => none5, 24;
    __wic_new_bag => new_bag, 16;
    __wic_en_qi => en_qi, 12;
    __wic_en_unref => unref::<Enum>, 4;
    __wic_en_next => en_next, 16;
    __wic_en_skip => en_skip, 8;
    __wic_en_reset => en_reset, 4;
    __wic_en_clone => en_clone, 8;
    __wic_cf_qi => cf_qi, 12;
    __wic_cf_ref => cf_ref, 4;
    __wic_cf_create => cf_create, 16;
    __wic_cf_lock => cf_lock, 8;
}

static FACTORY_VTBL: Vtbl<35> = Vtbl([
    __wic_qi,
    __wic_fac_addref,
    __wic_fac_unref,
    __wic_from_filename,
    __wic_from_stream,
    __wic_from_handle,
    __wic_component_info,
    __wic_decoder,
    __wic_encoder,
    __wic_new_palette,
    __wic_new_converter,
    __wic_new_scaler,
    __wic_new_clipper,
    __wic_new_turner,
    __wic_new_stream,
    __wic_new_context,
    __wic_new_transform,
    __wic_bitmap,
    __wic_bitmap_from_source,
    __wic_bitmap_from_rect,
    __wic_bitmap_from_memory,
    __wic_bitmap_from_hbitmap,
    __wic_bitmap_from_hicon,
    __wic_enumerate,
    // CreateFastMetadataEncoderFrom..., CreateQueryWriter...
    __wic_none2,
    __wic_none2,
    __wic_none3,
    __wic_none3,
    // IWICComponentFactory: metadata readers and writers.
    __wic_none5,
    __wic_none5,
    __wic_none4,
    __wic_none3,
    __wic_none2,
    __wic_none2,
    __wic_new_bag,
]);

static ENUM_VTBL: Vtbl<7> = Vtbl([__wic_en_qi, __wic_fac_addref, __wic_en_unref, __wic_en_next, __wic_en_skip, __wic_en_reset, __wic_en_clone]);

// ---- The class factory ----

#[repr(C)]
struct Class {
    vtbl: *const Fp,
    make: fn() -> usize,
}
unsafe impl Sync for Class {}

static CF_VTBL: Vtbl<5> = Vtbl([__wic_cf_qi, __wic_cf_ref, __wic_cf_ref, __wic_cf_create, __wic_cf_lock]);
static FACTORY_CLASS: Class = Class { vtbl: CF_VTBL.0.as_ptr(), make: new_factory };

unsafe extern "C" fn cf_qi(this: usize, iid: *const Guid, o: *mut usize) -> u32 {
    query_self(this, iid, o, &[IID_ICLASSFACTORY], "IClassFactory")
}

unsafe extern "C" fn cf_ref(_this: usize) -> u32 {
    1
}

unsafe extern "C" fn cf_create(this: &Class, outer: usize, iid: *const Guid, o: *mut usize) -> u32 {
    if o.is_null() || iid.is_null() {
        return E_INVALIDARG;
    }
    if outer != 0 {
        return CLASS_E_NOAGGREGATION;
    }
    Ref::take((this.make)()).map_or(E_OUTOFMEMORY, |r| call(r.get(), 0, &[iid as usize, o as usize]))
}

unsafe extern "C" fn cf_lock(_this: usize, _on: u32) -> u32 {
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DllGetClassObject(clsid: *const Guid, iid: *const Guid, o: *mut usize) -> u32 {
    if o.is_null() || clsid.is_null() {
        return E_POINTER;
    }
    put(o, 0);
    if unsafe { clsid.read_unaligned() } != CLSID_FACTORY {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    unsafe { cf_qi(&FACTORY_CLASS as *const Class as usize, iid, o) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DllCanUnloadNow() -> u32 {
    S_FALSE
}

/// rs2's registry has the class from the start (userland/registry).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DllRegisterServer() -> u32 {
    S_OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DllUnregisterServer() -> u32 {
    S_OK
}

// ---- Functions ----

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WICCreateImagingFactory_Proxy(sdk: u32, o: *mut usize) -> u32 {
    if !WINCODEC_SDK.contains(&sdk) {
        trace(format_args!("WICCreateImagingFactory_Proxy: SDK version {sdk:#x}"));
    }
    out(o, Ok(new_factory()))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WICCreateColorContext_Proxy(_factory: usize, o: *mut usize) -> u32 {
    out(o, Ok(palette::new_context()))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WICCreateColorTransform_Proxy(o: *mut usize) -> u32 {
    out(o, Ok(make(&source::TRANSFORM_VTBL, Body::Empty)))
}

/// WICConvertBitmapSource(format, source, out): the source itself when it
/// is in that format.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WICConvertBitmapSource(g: *const Guid, s: usize, o: *mut usize) -> u32 {
    if g.is_null() || s == 0 {
        return E_INVALIDARG;
    }
    let go = || {
        let want = format_at(g)?;
        if source::format_of(s)? == want {
            add_ref(s);
            return Ok(s);
        }
        let c = Ref::take(make(&source::CONVERTER_VTBL, Body::Empty)).ok_or(E_OUTOFMEMORY)?;
        let e = call_convert(c.get(), s, g);
        if failed(e) { Err(e) } else { Ok(c.give()) }
    };
    out(o, go())
}

/// IWICFormatConverter::Initialize, without dithering or palette.
fn call_convert(c: usize, s: usize, g: *const Guid) -> u32 {
    type F = extern "stdcall" fn(usize, usize, *const Guid, u32, usize, f64, u32) -> u32;
    let f: F = unsafe { core::mem::transmute(*(*(c as *const *const usize)).add(8)) };
    f(c, s, g, 0, 0, 0.0, 0)
}

/// WICSetEncoderFormat_Proxy(source, palette, frame, out): the source in
/// the format the frame will have.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WICSetEncoderFormat_Proxy(s: usize, _pal: usize, frame: usize, o: *mut usize) -> u32 {
    if s == 0 || frame == 0 {
        return E_INVALIDARG;
    }
    let mut g = [0u8; 16];
    let r = call(s, 4, &[addr(&mut g)]);
    if failed(r) {
        return out(o, Err(r));
    }
    let r = call(frame, 6, &[addr(&mut g)]);
    if failed(r) {
        return out(o, Err(r));
    }
    unsafe { WICConvertBitmapSource(&g, s, o) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WICCreateBitmapFromSection(w: u32, h: u32, g: *const Guid, section: u32, stride: u32, offset: u32, o: *mut usize) -> u32 {
    unsafe { WICCreateBitmapFromSectionEx(w, h, g, section, stride, offset, 1, o) }
}

/// A bitmap in a file mapping (access 0: only read).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WICCreateBitmapFromSectionEx(w: u32, h: u32, g: *const Guid, section: u32, stride: u32, offset: u32, access: u32, o: *mut usize) -> u32 {
    let go = || {
        let pf = format_at(g)?;
        if w == 0 || h == 0 || section == 0 || (stride as usize) < (w as usize * pf.bpp() as usize).div_ceil(8) {
            return Err(E_INVALIDARG);
        }
        // FILE_MAP_WRITE or FILE_MAP_READ.
        let v = unsafe { MapViewOfFile(section, if access != 0 { 2 } else { 4 }, 0, 0, 0) };
        if v == 0 {
            return Err(E_INVALIDARG);
        }
        let Some(mut f) = Frame::new(w, 0, pf) else {
            unsafe { UnmapViewOfFile(v) };
            return Err(E_OUTOFMEMORY);
        };
        f.h = h;
        f.stride = stride as usize;
        Ok(source::new_bitmap(f, Some((v, (v + offset as usize) as *mut u8))))
    };
    out(o, go())
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WICMapGuidToShortName(_g: *const Guid, _n: u32, _p: *mut u16, got: *mut u32) -> u32 {
    put(got, 0);
    0x8898_2f40 // WINCODEC_ERR_PROPERTYNOTFOUND
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WICMapShortNameToGuid(_s: *const u16, _g: *mut Guid) -> u32 {
    0x8898_2f40
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WICMapSchemaToName(_g: *const Guid, _schema: *const u16, _n: u32, _p: *mut u16, got: *mut u32) -> u32 {
    put(got, 0);
    0x8898_2f40
}
