//! The codecs as COM objects: what is known of them (IWICComponentInfo
//! and what derives from it), decoders and encoders.

use alloc::vec::Vec;

use wic::codec::{self, Kind};
use wic::format::{self, Pf};
use wic::{Frame, encode};

use crate::com::*;
use crate::com_thunks;
use crate::{palette, source, stream};

const VENDOR: Guid = guid(0xf0e749ca, 0xedef, 0x4589, [0xa7, 0x3a, 0xee, 0x0e, 0x62, 0x6a, 0x2a, 0x2b]);
const CLSID_CONVERTER: Guid = guid(0x1a3f11dc, 0xb514, 0x4b17, [0x8c, 0x5f, 0x21, 0x54, 0x51, 0x38, 0x52, 0xf1]);

const IID_INFO: Guid = guid(0x23bc3f0a, 0x698b, 0x4357, [0x88, 0x6b, 0xf2, 0x4d, 0x50, 0x67, 0x13, 0x34]);
const IID_CODEC_INFO: Guid = guid(0xe87a44c4, 0xb76e, 0x4c47, [0x8b, 0x09, 0x29, 0x8e, 0xb1, 0x2a, 0x27, 0x14]);
const IID_DECODER_INFO: Guid = guid(0xd8cd007f, 0xd08f, 0x4191, [0x9b, 0xfc, 0x23, 0x6e, 0xa7, 0xf0, 0xe4, 0xb5]);
const IID_ENCODER_INFO: Guid = guid(0x94c9b4ee, 0xa09f, 0x4f92, [0x8a, 0x1e, 0x4a, 0x9b, 0xce, 0x7e, 0x76, 0xfb]);
const IID_CONVERTER_INFO: Guid = guid(0x9f34fb65, 0x13f4, 0x4f15, [0xbc, 0x57, 0x37, 0x26, 0xb5, 0xe5, 0x3d, 0x9f]);
const IID_FORMAT_INFO: Guid = guid(0xe8eda601, 0x3d48, 0x431a, [0xab, 0x44, 0x69, 0x05, 0x9b, 0xe8, 0x8b, 0xbe]);
const IID_FORMAT_INFO2: Guid = guid(0xa9db33a2, 0xaf5f, 0x43c7, [0xb6, 0x79, 0x74, 0xf5, 0x98, 0x4b, 0x5a, 0xa4]);
const IID_DECODER: Guid = guid(0x9edde9e7, 0x8dee, 0x47ea, [0x99, 0xdf, 0xe6, 0xfa, 0xf2, 0xed, 0x44, 0xbf]);
const IID_ENCODER: Guid = wi(0x103);
const IID_FRAME_ENCODE: Guid = wi(0x105);
const IID_PROPERTY_BAG2: Guid = guid(0x22f55882, 0x280b, 0x11d0, [0xa8, 0xa9, 0x00, 0xa0, 0xc9, 0x0c, 0x20, 0x04]);

struct Codec {
    kind: Kind,
    name: &'static str,
    container: Guid,
    decoder: Guid,
    /// None: pictures of this kind are only read.
    encoder: Option<Guid>,
    mime: &'static str,
    ext: &'static str,
    start: &'static [u8],
}

static CODECS: [Codec; 6] = [
    Codec {
        kind: Kind::Bmp,
        name: "BMP",
        container: guid(0x0af1d87e, 0xfcfe, 0x4188, [0xbd, 0xeb, 0xa7, 0x90, 0x64, 0x71, 0xcb, 0xe3]),
        decoder: guid(0x6b462062, 0x7cbf, 0x400d, [0x9f, 0xdb, 0x81, 0x3d, 0xd1, 0x0f, 0x27, 0x78]),
        encoder: Some(guid(0x69be8bb4, 0xd66d, 0x47c8, [0x86, 0x5a, 0xed, 0x15, 0x89, 0x43, 0x37, 0x82])),
        mime: "image/bmp",
        ext: ".bmp,.dib,.rle",
        start: b"BM",
    },
    Codec {
        kind: Kind::Png,
        name: "PNG",
        container: guid(0x1b7cfaf4, 0x713f, 0x473c, [0xbb, 0xcd, 0x61, 0x37, 0x42, 0x5f, 0xae, 0xaf]),
        decoder: guid(0x389ea17b, 0x5078, 0x4cde, [0xb6, 0xef, 0x25, 0xc1, 0x51, 0x75, 0xc7, 0x51]),
        encoder: Some(guid(0x27949969, 0x876a, 0x41d7, [0x94, 0x47, 0x56, 0x8f, 0x6a, 0x35, 0xa4, 0xdc])),
        mime: "image/png",
        ext: ".png",
        start: b"\x89PNG\r\n\x1a\n",
    },
    Codec {
        kind: Kind::Ico,
        name: "ICO",
        container: guid(0xa3a860c4, 0x338f, 0x4c17, [0x91, 0x9a, 0xfb, 0xa4, 0xb5, 0x62, 0x8f, 0x21]),
        decoder: guid(0xc61bfcdf, 0x2e0f, 0x4aad, [0xa8, 0xd7, 0xe0, 0x6b, 0xaf, 0xeb, 0xcd, 0xfe]),
        encoder: None,
        mime: "image/ico,image/x-icon",
        ext: ".ico,.icon",
        start: &[0, 0, 1, 0],
    },
    Codec {
        kind: Kind::Jpeg,
        name: "JPEG",
        container: guid(0x19e4a5aa, 0x5662, 0x4fc5, [0xa0, 0xc0, 0x17, 0x58, 0x02, 0x8e, 0x10, 0x57]),
        decoder: guid(0x9456a480, 0xe88b, 0x43ea, [0x9e, 0x73, 0x0b, 0x2d, 0x9b, 0x71, 0xb1, 0xca]),
        encoder: Some(guid(0x1a34f5c1, 0x4a5a, 0x46dc, [0xb6, 0x44, 0x1f, 0x45, 0x67, 0xe7, 0xa6, 0x76])),
        mime: "image/jpeg,image/jpe,image/jpg",
        ext: ".jpeg,.jpe,.jpg,.jfif,.exif",
        start: &[0xff, 0xd8],
    },
    Codec {
        kind: Kind::Tiff,
        name: "TIFF",
        container: guid(0x163bcc30, 0xe2e9, 0x4f0b, [0x96, 0x1d, 0xa3, 0xe9, 0xfd, 0xb7, 0x88, 0xa3]),
        decoder: guid(0xb54e85d9, 0xfe23, 0x499f, [0x8b, 0x88, 0x6a, 0xce, 0xa7, 0x13, 0x75, 0x2b]),
        encoder: Some(guid(0x0131be10, 0x2001, 0x4c5f, [0xa9, 0xb0, 0xcc, 0x88, 0xfa, 0xb6, 0x4c, 0xe8])),
        mime: "image/tiff,image/tif",
        ext: ".tiff,.tif",
        start: b"II*\0",
    },
    Codec {
        kind: Kind::Gif,
        name: "GIF",
        container: guid(0x1f8a5601, 0x7d4d, 0x4cbd, [0x9c, 0x82, 0x1b, 0xc8, 0xd4, 0xee, 0xb9, 0xa5]),
        decoder: guid(0x381dda3c, 0x9ce9, 0x4834, [0xa2, 0x3e, 0x1f, 0x98, 0xf8, 0xfc, 0x52, 0xbe]),
        encoder: Some(guid(0x114f5598, 0x0b22, 0x40a0, [0x86, 0xa1, 0xc8, 0x3e, 0xa4, 0x95, 0xad, 0xbd])),
        mime: "image/gif",
        ext: ".gif",
        start: b"GIF8",
    },
];

fn codec_of(k: Kind) -> &'static Codec {
    CODECS.iter().find(|c| c.kind == k).unwrap_or(&CODECS[0])
}

// ---- What is known of a component ----

#[derive(Clone, Copy)]
pub enum What {
    Decoder(Kind),
    Encoder(Kind),
    Converter,
    Format(Pf),
}

type Info = Obj<What>;

pub fn new_info(w: What) -> usize {
    match w {
        What::Decoder(_) => make(&DECODER_INFO_VTBL, w),
        What::Encoder(_) => make(&ENCODER_INFO_VTBL, w),
        What::Converter => make(&CONVERTER_INFO_VTBL, w),
        What::Format(_) => make(&FORMAT_INFO_VTBL, w),
    }
}

/// The component of a class id (a pixel format's is its GUID).
pub fn find(g: &Guid) -> Option<What> {
    for c in &CODECS {
        if c.decoder == *g {
            return Some(What::Decoder(c.kind));
        }
        if c.encoder == Some(*g) {
            return Some(What::Encoder(c.kind));
        }
    }
    if *g == CLSID_CONVERTER {
        return Some(What::Converter);
    }
    Pf::of_guid(g).map(What::Format)
}

/// Every component of these types (WICComponentType).
pub fn all(types: u32) -> Vec<usize> {
    let mut v = Vec::new();
    for c in &CODECS {
        if types & 1 != 0 {
            v.push(new_info(What::Decoder(c.kind)));
        }
        if types & 2 != 0 && c.encoder.is_some() {
            v.push(new_info(What::Encoder(c.kind)));
        }
    }
    if types & 4 != 0 {
        v.push(new_info(What::Converter));
    }
    if types & 0x20 != 0 {
        v.extend(format::ALL.iter().map(|&f| new_info(What::Format(f))));
    }
    v
}

unsafe extern "C" fn i_qi(this: &Info, iid: *const Guid, o: *mut usize) -> u32 {
    let has: &[Guid] = match this.v {
        What::Decoder(_) => &[IID_INFO, IID_CODEC_INFO, IID_DECODER_INFO],
        What::Encoder(_) => &[IID_INFO, IID_CODEC_INFO, IID_ENCODER_INFO],
        What::Converter => &[IID_INFO, IID_CONVERTER_INFO],
        What::Format(_) => &[IID_INFO, IID_FORMAT_INFO, IID_FORMAT_INFO2],
    };
    query_self(this as *const Info as usize, iid, o, has, "IWICComponentInfo")
}

unsafe extern "C" fn i_type(this: &Info, o: *mut u32) -> u32 {
    put(
        o,
        match this.v {
            What::Decoder(_) => 1,
            What::Encoder(_) => 2,
            What::Converter => 4,
            What::Format(_) => 0x20,
        },
    );
    S_OK
}

unsafe extern "C" fn i_clsid(this: &Info, o: *mut Guid) -> u32 {
    let g = match this.v {
        What::Decoder(k) => codec_of(k).decoder,
        What::Encoder(k) => codec_of(k).encoder.unwrap_or_default(),
        What::Converter => CLSID_CONVERTER,
        What::Format(f) => f.guid(),
    };
    put_guid(o, &g)
}

/// Signed.
unsafe extern "C" fn i_signed(_this: usize, o: *mut u32) -> u32 {
    put(o, 1);
    S_OK
}

unsafe extern "C" fn i_author(_this: usize, n: u32, p: *mut u16, got: *mut u32) -> u32 {
    put_str("rs2", n, p, got)
}

unsafe extern "C" fn i_vendor(_this: usize, o: *mut Guid) -> u32 {
    put_guid(o, &VENDOR)
}

unsafe extern "C" fn i_version(_this: usize, n: u32, p: *mut u16, got: *mut u32) -> u32 {
    put_str("1.0.0.0", n, p, got)
}

unsafe extern "C" fn i_name(this: &Info, n: u32, p: *mut u16, got: *mut u32) -> u32 {
    let s = match this.v {
        What::Decoder(k) => alloc::format!("{} Decoder", codec_of(k).name),
        What::Encoder(k) => alloc::format!("{} Encoder", codec_of(k).name),
        What::Converter => "Default Pixel Format Converter".into(),
        What::Format(f) => alloc::format!("{} bpp format {}", f.bpp(), f.0),
    };
    put_str(&s, n, p, got)
}

fn kind_of(i: &Info) -> &'static Codec {
    match i.v {
        What::Decoder(k) | What::Encoder(k) => codec_of(k),
        _ => &CODECS[0],
    }
}

unsafe extern "C" fn k_container(this: &Info, o: *mut Guid) -> u32 {
    put_guid(o, &kind_of(this).container)
}

/// The formats a codec (or the converter) has, as a counted array.
unsafe extern "C" fn k_formats(this: &Info, n: u32, p: *mut Guid, got: *mut u32) -> u32 {
    let fits = |f: &Pf| match this.v {
        What::Decoder(k) => codec_formats(k).contains(f),
        What::Encoder(k) => encode::file_format(k, *f) == *f,
        _ => true,
    };
    let v: Vec<Pf> = format::ALL.into_iter().filter(fits).collect();
    if !p.is_null() {
        if (n as usize) < v.len() {
            return SMALL_BUFFER;
        }
        v.iter().enumerate().for_each(|(i, f)| unsafe { p.add(i).write_unaligned(f.guid()) });
    }
    put(got, v.len() as u32);
    S_OK
}

fn codec_formats(k: Kind) -> &'static [Pf] {
    use format::*;
    match k {
        Kind::Bmp => &[INDEXED1, INDEXED4, INDEXED8, BGR555, BGR565, BGR24, BGR32],
        Kind::Png => &[BLACK_WHITE, GRAY2, GRAY4, GRAY8, GRAY16, INDEXED1, INDEXED2, INDEXED4, INDEXED8, BGR24, BGRA32, RGB48, RGBA64],
        Kind::Ico => &[BGRA32],
        Kind::Jpeg => &[GRAY8, BGR24],
        Kind::Tiff => &[INDEXED1, INDEXED4, INDEXED8, BGR24],
        Kind::Gif => &[INDEXED8],
    }
}

unsafe extern "C" fn k_none(_this: usize, n: u32, p: *mut u16, got: *mut u32) -> u32 {
    put_str("", n, p, got)
}

unsafe extern "C" fn k_mime(this: &Info, n: u32, p: *mut u16, got: *mut u32) -> u32 {
    put_str(kind_of(this).mime, n, p, got)
}

unsafe extern "C" fn k_ext(this: &Info, n: u32, p: *mut u16, got: *mut u32) -> u32 {
    put_str(kind_of(this).ext, n, p, got)
}

unsafe extern "C" fn k_animation(this: &Info, o: *mut u32) -> u32 {
    put(o, (kind_of(this).kind == Kind::Gif) as u32);
    S_OK
}

unsafe extern "C" fn k_no(_this: usize, o: *mut u32) -> u32 {
    put(o, 0);
    S_OK
}

unsafe extern "C" fn k_lossless(this: &Info, o: *mut u32) -> u32 {
    put(o, (kind_of(this).kind != Kind::Jpeg) as u32);
    S_OK
}

unsafe extern "C" fn k_frames(this: &Info, o: *mut u32) -> u32 {
    put(o, matches!(kind_of(this).kind, Kind::Gif | Kind::Ico | Kind::Tiff) as u32);
    S_OK
}

unsafe extern "C" fn k_matches(this: &Info, s: *const u16, o: *mut u32) -> u32 {
    if s.is_null() || o.is_null() {
        return E_INVALIDARG;
    }
    let mut v = alloc::string::String::new();
    let mut i = 0;
    while let c @ 1.. = unsafe { s.add(i).read_unaligned() } {
        v.push(c as u8 as char);
        i += 1;
    }
    put(o, kind_of(this).mime.split(',').any(|m| m.eq_ignore_ascii_case(&v)) as u32);
    S_OK
}

/// WICBitmapPattern: position (8 bytes), length, bytes, mask, from the
/// end (32 or 40 bytes); the bytes follow the array.
unsafe extern "C" fn d_patterns(this: &Info, size: u32, p: *mut u8, n: *mut u32, need: *mut u32) -> u32 {
    let s = kind_of(this).start;
    let head = crate::at(32, 40);
    let total = (head + 2 * s.len()) as u32;
    put(n, 1);
    put(need, total);
    if p.is_null() {
        return S_OK;
    }
    if size < total {
        return SMALL_BUFFER;
    }
    unsafe {
        core::ptr::write_bytes(p, 0, head);
        let w = |i: usize, v: usize| (p.add(i) as *mut usize).write_unaligned(v);
        (p.add(8) as *mut u32).write_unaligned(s.len() as u32);
        w(crate::at(12, 16), p as usize + head);
        w(crate::at(16, 24), p as usize + head + s.len());
        core::ptr::copy_nonoverlapping(s.as_ptr(), p.add(head), s.len());
        core::ptr::write_bytes(p.add(head + s.len()), 0xff, s.len());
    }
    S_OK
}

unsafe extern "C" fn d_matches(this: &Info, stm: usize, o: *mut u32) -> u32 {
    if stm == 0 {
        return E_INVALIDARG;
    }
    let mut b = [0u8; 16];
    let mut got = 0u32;
    call(stm, 3, &[addr(&mut b), 16, addr(&mut got)]);
    put(o, (codec::identify(&b) == Some(kind_of(this).kind)) as u32);
    S_OK
}

unsafe extern "C" fn i_create(this: &Info, o: *mut usize) -> u32 {
    out(
        o,
        Ok(match this.v {
            What::Decoder(k) => new_decoder(Some(k)),
            What::Encoder(k) => new_encoder(k),
            _ => make(&source::CONVERTER_VTBL, source::Body::Empty),
        }),
    )
}

fn pf_of(i: &Info) -> Pf {
    if let What::Format(f) = i.v { f } else { format::DONT_CARE }
}

unsafe extern "C" fn f_guid(this: &Info, o: *mut Guid) -> u32 {
    put_guid(o, &pf_of(this).guid())
}

unsafe extern "C" fn f_context(_this: usize, o: *mut usize) -> u32 {
    put(o, 0);
    UNSUPPORTED
}

unsafe extern "C" fn f_bits(this: &Info, o: *mut u32) -> u32 {
    put(o, pf_of(this).bpp());
    S_OK
}

unsafe extern "C" fn f_channels(this: &Info, o: *mut u32) -> u32 {
    put(o, pf_of(this).channels());
    S_OK
}

unsafe extern "C" fn f_mask(this: &Info, ch: u32, n: u32, p: *mut u8, got: *mut u32) -> u32 {
    let Some(m) = pf_of(this).mask(ch) else { return E_INVALIDARG };
    put(got, m.len() as u32);
    if !p.is_null() {
        if (n as usize) < m.len() {
            return SMALL_BUFFER;
        }
        unsafe { core::ptr::copy_nonoverlapping(m.as_ptr(), p, m.len()) };
    }
    S_OK
}

unsafe extern "C" fn f_transparent(this: &Info, o: *mut u32) -> u32 {
    put(o, pf_of(this).alpha() as u32);
    S_OK
}

/// Indexed, unsigned integer or float.
unsafe extern "C" fn f_numeric(this: &Info, o: *mut u32) -> u32 {
    let f = pf_of(this);
    put(o, if f.indexed() { 1 } else if matches!(f, format::GRAY_FLOAT | format::RGBA_FLOAT | format::PRGBA_FLOAT | format::RGB_FLOAT) { 5 } else { 2 });
    S_OK
}

// ---- IWICBitmapDecoder ----

#[derive(Default)]
pub struct Decoder {
    /// The kind it was made for, or found.
    kind: Option<Kind>,
    frames: Vec<Ref>,
}

pub fn new_decoder(kind: Option<Kind>) -> usize {
    make(&DECODER_VTBL, Decoder { kind, frames: Vec::new() })
}

/// A decoder for a file's contents.
pub fn decoder_for(b: &[u8]) -> Result<usize, u32> {
    let (kind, v) = codec::decode(b).map_err(|e| {
        trace(format_args!("decode: {} bytes, {:02x?}: {e:?}", b.len(), &b[..b.len().min(12)]));
        match e {
            codec::Error::NotKnown => NO_COMPONENT,
            codec::Error::TooLarge => E_OUTOFMEMORY,
            codec::Error::Unsupported => UNSUPPORTED,
            codec::Error::Damaged => BAD_IMAGE,
        }
    })?;
    if tracing() {
        trace(format_args!("decode: {kind:?}, {} frames, {}x{} {:?}", v.len(), v[0].w, v[0].h, v[0].pf));
    }
    let frames = v.into_iter().filter_map(|f| Ref::take(source::new_frame(f))).collect();
    Ok(make(&DECODER_VTBL, Decoder { kind: Some(kind), frames }))
}

pub fn decoder_by_container(g: &Guid) -> Result<usize, u32> {
    CODECS.iter().find(|c| c.container == *g).map(|c| new_decoder(Some(c.kind))).ok_or(NO_COMPONENT)
}

pub fn encoder_by_container(g: &Guid) -> Result<usize, u32> {
    CODECS.iter().find(|c| c.container == *g && c.encoder.is_some()).map(|c| new_encoder(c.kind)).ok_or(NO_COMPONENT)
}

type Dec = Obj<Decoder>;

unsafe extern "C" fn e_qi(this: usize, iid: *const Guid, o: *mut usize) -> u32 {
    query_self(this, iid, o, &[IID_DECODER], "IWICBitmapDecoder")
}

/// Every frame, with all of it.
unsafe extern "C" fn e_capability(this: &Dec, stm: usize, o: *mut u32) -> u32 {
    if stm == 0 {
        return E_INVALIDARG;
    }
    let mut at = 0u64;
    seek(stm, 0, 1, &mut at);
    let mut b = [0u8; 16];
    let mut got = 0u32;
    call(stm, 3, &[addr(&mut b), 16, addr(&mut got)]);
    seek(stm, at as i64, 0, core::ptr::null_mut());
    let k = codec::identify(&b);
    put(o, if k.is_some() && (this.v.kind.is_none() || this.v.kind == k) { 1 | 2 | 4 } else { 0 });
    S_OK
}

unsafe extern "C" fn e_init(this: &mut Dec, stm: usize, _cache: u32) -> u32 {
    if stm == 0 {
        return E_INVALIDARG;
    }
    if !this.v.frames.is_empty() {
        return WRONG_STATE;
    }
    let (k, v) = match read_all(stm).and_then(|b| codec::decode(&b).map_err(|_| BAD_IMAGE)) {
        Ok(r) => r,
        Err(e) => return e,
    };
    if this.v.kind.is_some_and(|w| w != k) {
        return UNKNOWN_IMAGE;
    }
    this.v.kind = Some(k);
    this.v.frames = v.into_iter().filter_map(|f| Ref::take(source::new_frame(f))).collect();
    S_OK
}

unsafe extern "C" fn e_container(this: &Dec, o: *mut Guid) -> u32 {
    this.v.kind.map_or(NOT_INITIALIZED, |k| put_guid(o, &codec_of(k).container))
}

unsafe extern "C" fn e_info(this: &Dec, o: *mut usize) -> u32 {
    out(o, this.v.kind.map(|k| new_info(What::Decoder(k))).ok_or(NOT_INITIALIZED))
}

/// The palette of the file: a GIF's; the others' are their frames'.
unsafe extern "C" fn e_palette(this: &Dec, p: usize) -> u32 {
    match this.v.frames.first() {
        Some(f) if this.v.kind == Some(Kind::Gif) => call(f.get(), 6, &[p]),
        _ => NO_PALETTE,
    }
}

unsafe extern "C" fn e_none(_this: usize, o: *mut usize) -> u32 {
    put(o, 0);
    UNSUPPORTED
}

unsafe extern "C" fn e_contexts(_this: usize, _n: u32, _c: usize, got: *mut u32) -> u32 {
    put(got, 0);
    UNSUPPORTED
}

unsafe extern "C" fn e_thumbnail(_this: usize, o: *mut usize) -> u32 {
    put(o, 0);
    NO_THUMBNAIL
}

unsafe extern "C" fn e_count(this: &Dec, o: *mut u32) -> u32 {
    if o.is_null() {
        return E_INVALIDARG;
    }
    put(o, this.v.frames.len() as u32);
    S_OK
}

unsafe extern "C" fn e_frame(this: &Dec, i: u32, o: *mut usize) -> u32 {
    out(o, this.v.frames.get(i as usize).map(|f| f.clone().give()).ok_or(FRAME_MISSING))
}

// ---- IWICBitmapEncoder ----

pub struct Encoder {
    kind: Kind,
    stm: Option<Ref>,
    pal: Vec<u32>,
    /// Frames written to the stream (one is all there can be).
    written: u32,
    done: bool,
}

type Enc = Obj<Encoder>;

pub fn new_encoder(kind: Kind) -> usize {
    make(&ENCODER_VTBL, Encoder { kind, stm: None, pal: Vec::new(), written: 0, done: false })
}

unsafe extern "C" fn n_qi(this: usize, iid: *const Guid, o: *mut usize) -> u32 {
    query_self(this, iid, o, &[IID_ENCODER], "IWICBitmapEncoder")
}

unsafe extern "C" fn n_init(this: &mut Enc, stm: usize, _cache: u32) -> u32 {
    if this.v.stm.is_some() {
        return WRONG_STATE;
    }
    this.v.stm = Ref::of(stm);
    if stm == 0 { E_INVALIDARG } else { S_OK }
}

unsafe extern "C" fn n_container(this: &Enc, o: *mut Guid) -> u32 {
    put_guid(o, &codec_of(this.v.kind).container)
}

unsafe extern "C" fn n_info(this: &Enc, o: *mut usize) -> u32 {
    out(o, Ok(new_info(What::Encoder(this.v.kind))))
}

unsafe extern "C" fn n_contexts(_this: usize, _n: u32, _c: usize) -> u32 {
    S_OK
}

unsafe extern "C" fn n_palette(this: &mut Enc, p: usize) -> u32 {
    if p == 0 {
        return E_INVALIDARG;
    }
    this.v.pal = palette::colours(p);
    S_OK
}

unsafe extern "C" fn n_picture(_this: usize, _s: usize) -> u32 {
    UNSUPPORTED
}

unsafe extern "C" fn n_frame(this: &mut Enc, o: *mut usize, bag: *mut usize) -> u32 {
    if !bag.is_null() {
        put(bag, 0);
    }
    if this.v.stm.is_none() {
        return out(o, Err(NOT_INITIALIZED));
    }
    if this.v.written > 0 {
        trace(format_args!("a second frame: not written"));
        return out(o, Err(UNSUPPORTED));
    }
    if !bag.is_null() {
        put(bag, new_bag());
    }
    let me = Ref::of(this as *mut Enc as usize);
    let f = FrameEncode { of: me, f: Frame { w: 0, h: 0, pf: format::DONT_CARE, stride: 0, data: Vec::new(), pal: this.v.pal.clone(), dpi: (96.0, 96.0) }, next: 0, quality: 90 };
    out(o, Ok(make(&FRAME_ENCODE_VTBL, f)))
}

unsafe extern "C" fn n_commit(this: &mut Enc) -> u32 {
    if this.v.written == 0 || this.v.done {
        return WRONG_STATE;
    }
    this.v.done = true;
    if let Some(s) = this.v.stm.take() {
        call(s.get(), 8, &[0]);
    }
    S_OK
}

// ---- IWICBitmapFrameEncode ----

pub struct FrameEncode {
    of: Option<Ref>,
    f: Frame,
    /// The next row to come.
    next: u32,
    quality: u8,
}

type Fen = Obj<FrameEncode>;

impl FrameEncode {
    /// The rows' memory, once size and format are known.
    fn begin(&mut self) -> Result<(), u32> {
        if self.f.w == 0 || self.f.pf == format::DONT_CARE {
            return Err(WRONG_STATE);
        }
        if self.f.data.is_empty() {
            let n = Frame::new(self.f.w, self.f.h, self.f.pf).ok_or(E_OUTOFMEMORY)?;
            self.f.stride = n.stride;
            self.f.data = n.data;
        }
        Ok(())
    }
}

unsafe extern "C" fn w_qi(this: usize, iid: *const Guid, o: *mut usize) -> u32 {
    query_self(this, iid, o, &[IID_FRAME_ENCODE], "IWICBitmapFrameEncode")
}

unsafe extern "C" fn w_init(this: &mut Fen, bag: usize) -> u32 {
    if is_of(bag, &BAG_VTBL) {
        this.v.quality = unsafe { (*(bag as *const Obj<Bag>)).v.quality };
    }
    S_OK
}

unsafe extern "C" fn w_size(this: &mut Fen, w: u32, h: u32) -> u32 {
    if w == 0 || h == 0 {
        return E_INVALIDARG;
    }
    (this.v.f.w, this.v.f.h) = (w, h);
    S_OK
}

unsafe extern "C" fn w_dpi(this: &mut Fen, x: f64, y: f64) -> u32 {
    this.v.f.dpi = (x, y);
    S_OK
}

/// The format asked for, or the nearest the file can have.
unsafe extern "C" fn w_format(this: &mut Fen, g: *mut Guid) -> u32 {
    if g.is_null() {
        return E_INVALIDARG;
    }
    let Some(e) = &this.v.of else { return WRONG_STATE };
    let kind = unsafe { (*(e.get() as *const Enc)).v.kind };
    let want = Pf::of_guid(&unsafe { g.read_unaligned() }).filter(|f| *f != format::DONT_CARE).unwrap_or(format::BGR24);
    this.v.f.pf = encode::file_format(kind, want);
    put_guid(g, &this.v.f.pf.guid())
}

unsafe extern "C" fn w_palette(this: &mut Fen, p: usize) -> u32 {
    if p == 0 {
        return E_INVALIDARG;
    }
    this.v.f.pal = palette::colours(p);
    S_OK
}

unsafe extern "C" fn w_pixels(this: &mut Fen, n: u32, stride: u32, size: u32, p: *const u8) -> u32 {
    let v = &mut this.v;
    if let Err(e) = v.begin() {
        return e;
    }
    let len = (v.f.w as usize * v.f.pf.bpp() as usize).div_ceil(8);
    if p.is_null() || (stride as usize) < len || v.next + n > v.f.h || (n > 0 && (size as usize) < (n as usize - 1) * stride as usize + len) {
        return E_INVALIDARG;
    }
    for i in 0..n {
        let s = unsafe { core::slice::from_raw_parts(p.add(i as usize * stride as usize), len) };
        v.f.row_mut(v.next + i)[..len].copy_from_slice(s);
    }
    v.next += n;
    S_OK
}

unsafe extern "C" fn w_source(this: &mut Fen, s: usize, r: *const source::Rect) -> u32 {
    if s == 0 {
        return E_INVALIDARG;
    }
    let go = |v: &mut FrameEncode| -> Result<(), u32> {
        // An empty rectangle is all of it too (WPF gives one).
        let src = if r.is_null() || unsafe { let r = r.read_unaligned(); r.w == 0 && r.h == 0 } {
            source::frame_of(s)?
        } else {
            let c = Ref::take(make(&source::CLIPPER_VTBL, source::Body::Empty)).ok_or(E_OUTOFMEMORY)?;
            let e = call(c.get(), 8, &[s, r as usize]);
            if failed(e) {
                return Err(e);
            }
            source::frame_of(c.get())?
        };
        if v.f.w == 0 {
            (v.f.w, v.f.h) = (src.w, src.h);
        }
        if v.f.pf == format::DONT_CARE {
            let Some(e) = &v.of else { return Err(WRONG_STATE) };
            v.f.pf = encode::file_format(unsafe { (*(e.get() as *const Enc)).v.kind }, src.pf);
        }
        if v.f.pf.indexed() && v.f.pal.is_empty() {
            v.f.pal = if src.pf.indexed() && src.pf.bpp() <= v.f.pf.bpp() { src.pal.clone() } else { wic::ops::made_palette(&src, 1 << v.f.pf.bpp(), false) };
        }
        v.begin()?;
        let src = src.to(v.f.pf, &v.f.pal).ok_or(E_OUTOFMEMORY)?;
        for y in 0..src.h.min(v.f.h - v.next) {
            let n = src.stride.min(v.f.stride);
            let at = v.next + y;
            v.f.row_mut(at)[..n].copy_from_slice(&src.row(y)[..n]);
        }
        v.next = v.f.h.min(v.next + src.h);
        Ok(())
    };
    go(&mut this.v).map_or_else(|e| e, |_| S_OK)
}

unsafe extern "C" fn w_commit(this: &mut Fen) -> u32 {
    let v = &mut this.v;
    if v.f.data.is_empty() || v.next < v.f.h {
        return WRONG_STATE;
    }
    let Some(e) = v.of.take() else { return WRONG_STATE };
    let enc = unsafe { &mut *(e.get() as *mut Enc) };
    if v.f.pf.indexed() && v.f.pal.is_empty() {
        v.f.pal = wic::ops::fixed_palette(wic::ops::GRAY256_PALETTE, false);
    }
    let (Some(stm), Some(b)) = (&enc.v.stm, encode::encode(enc.v.kind, &v.f, v.quality)) else { return WRONG_STATE };
    let r = write_all(stm.get(), &b);
    enc.v.written += 1;
    r
}

// ---- The encoder's options (IPropertyBag2) ----

pub struct Bag {
    quality: u8,
}

pub fn new_bag() -> usize {
    make(&BAG_VTBL, Bag { quality: 90 })
}

const QUALITY: &str = "ImageQuality";

unsafe extern "C" fn b_qi(this: usize, iid: *const Guid, o: *mut usize) -> u32 {
    query_self(this, iid, o, &[IID_PROPERTY_BAG2], "IPropertyBag2")
}

fn is_quality(name: usize) -> bool {
    name != 0 && QUALITY.encode_utf16().chain([0]).enumerate().all(|(i, c)| unsafe { (name as *const u16).add(i).read_unaligned() } == c)
}

/// PROPBAG2's size and where the name is in it, and a VARIANT's size.
const PROPBAG2: usize = crate::at(32, 40);
const NAME: usize = crate::at(12, 16);
const VARIANT: usize = crate::at(16, 24);

unsafe extern "C" fn b_read(this: &Obj<Bag>, n: u32, pb: *const u8, _log: usize, v: *mut u8, e: *mut u32) -> u32 {
    for i in 0..n as usize {
        let known = is_quality(unsafe { (pb.add(i * PROPBAG2 + NAME) as *const usize).read_unaligned() });
        let v = unsafe { v.add(i * VARIANT) } as *mut u32;
        put(v, if known { 4 } else { 0 });
        put(unsafe { v.add(2) }, (this.v.quality as f32 / 100.0).to_bits());
        put(unsafe { e.add(i) }, if known { S_OK } else { E_INVALIDARG });
    }
    S_OK
}

unsafe extern "C" fn b_write(this: &mut Obj<Bag>, n: u32, pb: *const u8, v: *const u8) -> u32 {
    for i in 0..n as usize {
        let name = unsafe { (pb.add(i * PROPBAG2 + NAME) as *const usize).read_unaligned() };
        let v = unsafe { v.add(i * VARIANT) };
        let vt = unsafe { (v as *const u16).read_unaligned() };
        if is_quality(name) && vt == 4 {
            let q = f32::from_bits(unsafe { (v.add(8) as *const u32).read_unaligned() });
            this.v.quality = (q.clamp(0.0, 1.0) * 100.0) as u8;
        }
    }
    S_OK
}

unsafe extern "C" fn b_count(_this: usize, o: *mut u32) -> u32 {
    put(o, 1);
    S_OK
}

unsafe extern "C" fn b_info(_this: usize, _at: u32, _n: u32, _p: usize, got: *mut u32) -> u32 {
    put(got, 0);
    S_OK
}

unsafe extern "C" fn b_load(_this: usize, _n: usize, _h: u32, _o: usize, _l: usize) -> u32 {
    E_NOTIMPL
}

pub fn decoder_of_stream(stm: usize) -> Result<usize, u32> {
    if stm == 0 {
        return Err(E_INVALIDARG);
    }
    decoder_for(&read_all(stm)?)
}

pub fn decoder_of_file(name: *const u16) -> Result<usize, u32> {
    decoder_for(&stream::read_file(name)?)
}

com_thunks! {
    __wic_i_qi => i_qi, 12;
    __wic_i_addref => addref, 4;
    __wic_i_unref => unref::<What>, 4;
    __wic_i_type => i_type, 8;
    __wic_i_clsid => i_clsid, 8;
    __wic_i_signed => i_signed, 8;
    __wic_i_author => i_author, 16;
    __wic_i_vendor => i_vendor, 8;
    __wic_i_version => i_version, 16;
    __wic_i_name => i_name, 16;
    __wic_k_container => k_container, 8;
    __wic_k_formats => k_formats, 16;
    __wic_k_none => k_none, 16;
    __wic_k_mime => k_mime, 16;
    __wic_k_ext => k_ext, 16;
    __wic_k_animation => k_animation, 8;
    __wic_k_no => k_no, 8;
    __wic_k_lossless => k_lossless, 8;
    __wic_k_frames => k_frames, 8;
    __wic_k_matches => k_matches, 12;
    __wic_d_patterns => d_patterns, 20;
    __wic_d_matches => d_matches, 12;
    __wic_i_create => i_create, 8;
    __wic_f_guid => f_guid, 8;
    __wic_f_context => f_context, 8;
    __wic_f_bits => f_bits, 8;
    __wic_f_channels => f_channels, 8;
    __wic_f_mask => f_mask, 20;
    __wic_f_transparent => f_transparent, 8;
    __wic_f_numeric => f_numeric, 8;
    __wic_e_qi => e_qi, 12;
    __wic_e_unref => unref::<Decoder>, 4;
    __wic_e_capability => e_capability, 12;
    __wic_e_init => e_init, 12;
    __wic_e_container => e_container, 8;
    __wic_e_info => e_info, 8;
    __wic_e_palette => e_palette, 8;
    __wic_e_none => e_none, 8;
    __wic_e_contexts => e_contexts, 16;
    __wic_e_thumbnail => e_thumbnail, 8;
    __wic_e_count => e_count, 8;
    __wic_e_frame => e_frame, 12;
    __wic_n_qi => n_qi, 12;
    __wic_n_unref => unref::<Encoder>, 4;
    __wic_n_init => n_init, 12;
    __wic_n_container => n_container, 8;
    __wic_n_info => n_info, 8;
    __wic_n_contexts => n_contexts, 12;
    __wic_n_palette => n_palette, 8;
    __wic_n_picture => n_picture, 8;
    __wic_n_frame => n_frame, 12;
    __wic_n_commit => n_commit, 4;
    __wic_w_qi => w_qi, 12;
    __wic_w_unref => unref::<FrameEncode>, 4;
    __wic_w_init => w_init, 8;
    __wic_w_size => w_size, 12;
    __wic_w_dpi => w_dpi, 20;
    __wic_w_format => w_format, 8;
    __wic_w_palette => w_palette, 8;
    __wic_w_pixels => w_pixels, 20;
    __wic_w_source => w_source, 12;
    __wic_w_commit => w_commit, 4;
    __wic_b_qi => b_qi, 12;
    __wic_b_unref => unref::<Bag>, 4;
    __wic_b_read => b_read, 24;
    __wic_b_write => b_write, 16;
    __wic_b_count => b_count, 8;
    __wic_b_info => b_info, 20;
    __wic_b_load => b_load, 20;
}

macro_rules! info_vtbl {
    ($name:ident $n:literal $($m:ident),*) => {
        static $name: Vtbl<$n> = Vtbl([
            __wic_i_qi, __wic_i_addref, __wic_i_unref, __wic_i_type, __wic_i_clsid, __wic_i_signed, __wic_i_author, __wic_i_vendor, __wic_i_version, __wic_i_version, __wic_i_name, $($m),*
        ]);
    };
}

info_vtbl!(DECODER_INFO_VTBL 26
    __wic_k_container, __wic_k_formats, __wic_k_none, __wic_k_none, __wic_k_none, __wic_k_mime, __wic_k_ext, __wic_k_animation, __wic_k_no, __wic_k_lossless, __wic_k_frames, __wic_k_matches,
    __wic_d_patterns, __wic_d_matches, __wic_i_create);
info_vtbl!(ENCODER_INFO_VTBL 24
    __wic_k_container, __wic_k_formats, __wic_k_none, __wic_k_none, __wic_k_none, __wic_k_mime, __wic_k_ext, __wic_k_animation, __wic_k_no, __wic_k_lossless, __wic_k_frames, __wic_k_matches,
    __wic_i_create);
info_vtbl!(CONVERTER_INFO_VTBL 13 __wic_k_formats, __wic_i_create);
info_vtbl!(FORMAT_INFO_VTBL 18 __wic_f_guid, __wic_f_context, __wic_f_bits, __wic_f_channels, __wic_f_mask, __wic_f_transparent, __wic_f_numeric);

static DECODER_VTBL: Vtbl<14> = Vtbl([
    __wic_e_qi, __wic_i_addref, __wic_e_unref, __wic_e_capability, __wic_e_init, __wic_e_container, __wic_e_info, __wic_e_palette, __wic_e_none, __wic_e_none, __wic_e_contexts, __wic_e_thumbnail,
    __wic_e_count, __wic_e_frame,
]);

static ENCODER_VTBL: Vtbl<13> = Vtbl([
    __wic_n_qi, __wic_i_addref, __wic_n_unref, __wic_n_init, __wic_n_container, __wic_n_info, __wic_n_contexts, __wic_n_palette, __wic_n_picture, __wic_n_picture, __wic_n_frame, __wic_n_commit,
    __wic_e_none,
]);

static FRAME_ENCODE_VTBL: Vtbl<14> = Vtbl([
    __wic_w_qi, __wic_i_addref, __wic_w_unref, __wic_w_init, __wic_w_size, __wic_w_dpi, __wic_w_format, __wic_n_contexts, __wic_w_palette, __wic_n_picture, __wic_w_pixels, __wic_w_source,
    __wic_w_commit, __wic_e_none,
]);

static BAG_VTBL: Vtbl<8> = Vtbl([__wic_b_qi, __wic_i_addref, __wic_b_unref, __wic_b_read, __wic_b_write, __wic_b_count, __wic_b_info, __wic_b_load]);
