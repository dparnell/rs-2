//! Image and Bitmap: pictures, their files, pixels and properties.

use alloc::string::String;

use gdip::blend::{Kept, mul, unmul};
use gdip::paint::Pix;
use wic::codec::{self, Kind};
use wic::format::{self, Pf};

use crate::attrs::Attrs;
use crate::metafile::Meta;
use crate::win::*;
use crate::*;

pub type Guid = [u8; 16];

/// xxxxxxxx-0728-11d3-9d7b-0000f81ef32e: what files are.
const fn format_id(d: u32) -> Guid {
    let a = d.to_le_bytes();
    [a[0], a[1], a[2], a[3], 0x28, 0x07, 0xd3, 0x11, 0x9d, 0x7b, 0, 0, 0xf8, 0x1e, 0xf3, 0x2e]
}
/// 557cf4xx-1a04-11d3-9a73-0000f81ef32e: what reads and writes them.
const fn codec_id(d: u32) -> Guid {
    let a = (0x557c_f400 + d).to_le_bytes();
    [a[0], a[1], a[2], a[3], 0x04, 0x1a, 0xd3, 0x11, 0x9a, 0x73, 0, 0, 0xf8, 0x1e, 0xf3, 0x2e]
}
const MEMORY: Guid = format_id(0xb96b_3caa);
pub const EMF: Guid = format_id(0xb96b_3cac);
pub const WMF: Guid = format_id(0xb96b_3cad);
const TIME: Guid = [0x6d, 0xbd, 0xed, 0x6a, 0xb5, 0x3f, 0x8a, 0x41, 0x83, 0xa6, 0x7f, 0x45, 0x22, 0x9d, 0xc8, 0x72];
const PAGE: Guid = [0xdc, 0x86, 0x62, 0x74, 0x80, 0x61, 0x7e, 0x4c, 0x8e, 0x3f, 0xee, 0x73, 0x33, 0xa7, 0xa4, 0x83];
const QUALITY: Guid = [0xb5, 0xe4, 0x5b, 0x1d, 0x4a, 0xfa, 0x2d, 0x45, 0x9c, 0xdd, 0x5d, 0xb3, 0x51, 0x05, 0xe7, 0xeb];

struct Codec {
    id: u32,
    format: u32,
    kind: Option<Kind>,
    name: &'static str,
    ext: &'static str,
    mime: &'static str,
    sig: &'static [u8],
    writes: bool,
}

const CODECS: [Codec; 8] = [
    Codec { id: 0, format: 0xb96b_3cab, kind: Some(Kind::Bmp), name: "BMP", ext: "*.BMP;*.DIB;*.RLE", mime: "image/bmp", sig: b"BM", writes: true },
    Codec { id: 1, format: 0xb96b_3cae, kind: Some(Kind::Jpeg), name: "JPEG", ext: "*.JPG;*.JPEG;*.JPE;*.JFIF", mime: "image/jpeg", sig: b"\xff\xd8", writes: true },
    Codec { id: 2, format: 0xb96b_3cb0, kind: Some(Kind::Gif), name: "GIF", ext: "*.GIF", mime: "image/gif", sig: b"GIF8", writes: true },
    Codec { id: 5, format: 0xb96b_3cb1, kind: Some(Kind::Tiff), name: "TIFF", ext: "*.TIF;*.TIFF", mime: "image/tiff", sig: b"II", writes: true },
    Codec { id: 6, format: 0xb96b_3caf, kind: Some(Kind::Png), name: "PNG", ext: "*.PNG", mime: "image/png", sig: b"\x89PNG\r\n\x1a\n", writes: true },
    Codec { id: 7, format: 0xb96b_3cb5, kind: Some(Kind::Ico), name: "ICO", ext: "*.ICO", mime: "image/x-icon", sig: b"\0\0\x01\0", writes: false },
    Codec { id: 3, format: 0xb96b_3cac, kind: None, name: "EMF", ext: "*.EMF", mime: "image/x-emf", sig: b"\x01\0\0\0", writes: false },
    Codec { id: 4, format: 0xb96b_3cad, kind: None, name: "WMF", ext: "*.WMF", mime: "image/x-wmf", sig: b"\xd7\xcd\xc6\x9a", writes: false },
];

// PixelFormat.
pub const P1: u32 = 0x0003_0101;
pub const P4: u32 = 0x0003_0402;
pub const P8: u32 = 0x0003_0803;
pub const RGB24: u32 = 0x0002_1808;
pub const RGB32: u32 = 0x0002_2009;
pub const ARGB: u32 = 0x0026_200a;
pub const PARGB: u32 = 0x000e_200b;
const FORMATS: [(u32, Pf); 13] = [
    (P1, format::INDEXED1),
    (P4, format::INDEXED4),
    (P8, format::INDEXED8),
    (0x0010_1004, format::GRAY16),
    (0x0002_1005, format::BGR555),
    (0x0002_1006, format::BGR565),
    (0x0006_1007, format::BGRA5551),
    (RGB24, format::BGR24),
    (RGB32, format::BGR32),
    (ARGB, format::BGRA32),
    (PARGB, format::PBGRA32),
    (0x0010_300c, format::BGR48),
    (0x0034_400d, format::BGRA64),
];

pub fn pf(p: u32) -> Option<Pf> {
    if p == 0x001a_400e {
        return Some(format::PBGRA64);
    }
    FORMATS.iter().find(|f| f.0 == p).map(|f| f.1)
}

/// What a bitmap's pixels are in: its own memory or the program's.
enum Store {
    Own(Vec<u32>),
    Lent,
}

struct Lock {
    /// What UnlockBits puts back: where, the format, whether to.
    r: RectI,
    pf: u32,
    stride: i32,
    bits: *mut u8,
    own: Option<Vec<u32>>,
    write: bool,
}

pub struct Bitmap {
    pub w: i32,
    pub h: i32,
    pub pf: u32,
    pub stride: i32,
    pub bits: *mut u8,
    _store: Store,
    pub pal: Vec<u32>,
    pal_flags: u32,
    lock: Option<Lock>,
}

pub enum What {
    Bitmap(Bitmap),
    Meta(Meta),
}

/// PropertyItem.
#[derive(Clone)]
struct Property {
    id: u32,
    ty: u16,
    v: Vec<u8>,
}

pub struct Image {
    pub what: What,
    pub dpi: (f64, f64),
    pub raw: Guid,
    /// All of an animation's pictures, and which is shown.
    frames: Vec<wic::Frame>,
    at: usize,
    props: Vec<Property>,
    flags: u32,
}

impl Bitmap {
    pub fn new(w: i32, h: i32, f: u32) -> Option<Bitmap> {
        let p = pf(f)?;
        if w <= 0 || h <= 0 {
            return None;
        }
        let stride = p.stride(w as u32).next_multiple_of(4);
        let n = stride.checked_mul(h as usize).filter(|&n| n < 0x4000_0000)?;
        let mut v: Vec<u32> = Vec::new();
        v.try_reserve_exact(n / 4).ok()?;
        v.resize(n / 4, 0);
        let bits = v.as_mut_ptr() as *mut u8;
        let pal = match f {
            P1 => wic::ops::fixed_palette(2, false),
            P4 => EGA.to_vec(),
            P8 => wic::ops::fixed_palette(7, true),
            _ => Vec::new(),
        };
        Some(Bitmap { w, h, pf: f, stride: stride as i32, bits, _store: Store::Own(v), pal, pal_flags: 0, lock: None })
    }

    pub fn row(&self, y: i32) -> &[u8] {
        unsafe { core::slice::from_raw_parts(self.bits.offset(y as isize * self.stride as isize), self.wic().stride(self.w as u32).min(self.stride.unsigned_abs() as usize)) }
    }
    pub fn row_mut(&mut self, y: i32) -> &mut [u8] {
        let n = self.wic().stride(self.w as u32).min(self.stride.unsigned_abs() as usize);
        unsafe { core::slice::from_raw_parts_mut(self.bits.offset(y as isize * self.stride as isize), n) }
    }
    fn wic(&self) -> Pf {
        pf(self.pf).unwrap_or(format::BGRA32)
    }

    /// Part of a row as it is kept, where that is 32 bits a pixel.
    pub fn direct(&mut self, y: i32, x: i32, n: i32) -> Option<&mut [u32]> {
        if !matches!(self.pf, RGB32 | ARGB | PARGB) {
            return None;
        }
        unsafe { Some(core::slice::from_raw_parts_mut((self.bits.offset(y as isize * self.stride as isize) as *mut u32).add(x as usize), n as usize)) }
    }
    pub fn kept(&self) -> Kept {
        match self.pf {
            ARGB => Kept::Argb,
            PARGB => Kept::Premultiplied,
            f if f & 0x0004_0000 != 0 => Kept::Argb,
            _ => Kept::Rgb,
        }
    }

    /// Colours (not premultiplied) from x on.
    pub fn read(&self, y: i32, x: i32, o: &mut [u32]) {
        let (s, p) = (self.row(y), self.wic());
        match self.pf {
            ARGB | RGB32 | PARGB => {
                for (o, b) in o.iter_mut().zip(s[x as usize * 4..].chunks_exact(4)) {
                    let c = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                    *o = match self.pf {
                        RGB32 => c | 0xff00_0000,
                        PARGB => unmul(c),
                        _ => c,
                    };
                }
            }
            _ => {
                for (i, o) in o.iter_mut().enumerate() {
                    let c = format::get(s, p, &self.pal, x as usize + i);
                    *o = (c[3] as u32 >> 8) << 24 | (c[0] as u32 >> 8) << 16 | (c[1] as u32 >> 8) << 8 | c[2] as u32 >> 8;
                }
            }
        }
    }

    pub fn write(&mut self, y: i32, x: i32, c: &[u32]) {
        let (p, f) = (self.wic(), self.pf);
        if let Some(d) = self.direct(y, x, c.len() as i32) {
            d.iter_mut().zip(c).for_each(|(d, &c)| {
                *d = match f {
                    PARGB => mul(c),
                    RGB32 => c | 0xff00_0000,
                    _ => c,
                }
            });
            return;
        }
        let pal = core::mem::take(&mut self.pal);
        let d = self.row_mut(y);
        let mut last = None;
        for (i, &c) in c.iter().enumerate() {
            let at = x as usize + i;
            if pal.is_empty() {
                format::put(d, p, &pal, at, format::argb(c));
                continue;
            }
            // (The nearest colour is looked for once for a run.)
            let k = match last {
                Some((l, k)) if l == c => k,
                _ => format::nearest(&pal, format::argb(c)) as u8,
            };
            last = Some((c, k));
            match f {
                P8 => d[at] = k,
                P4 => {
                    let s = if at & 1 == 0 { 4 } else { 0 };
                    d[at / 2] = d[at / 2] & !(15 << s) | k << s;
                }
                _ => {
                    let s = 7 - (at & 7);
                    d[at / 8] = d[at / 8] & !(1 << s) | k << s;
                }
            }
        }
        self.pal = pal;
    }

    fn frame(&self) -> Option<wic::Frame> {
        let mut f = wic::Frame::new(self.w as u32, self.h as u32, self.wic())?;
        for y in 0..self.h {
            let n = f.stride.min(self.stride.unsigned_abs() as usize);
            f.row_mut(y as u32)[..n].copy_from_slice(&self.row(y)[..n]);
        }
        f.pal = self.pal.clone();
        Some(f)
    }

    /// Part of it (which may reach over its edges) in another format.
    pub fn copy(&self, r: RectI, f: u32) -> Option<Bitmap> {
        let mut o = Bitmap::new(r.w, r.h, f)?;
        if f == self.pf && !self.pal.is_empty() {
            o.pal = self.pal.clone();
            o.pal_flags = self.pal_flags;
        }
        let mut v = alloc::vec![0u32; r.w as usize];
        for y in 0..r.h {
            if r.x == 0 && f == self.pf && r.w == self.w {
                let n = o.row(y).len().min(self.row(r.y + y).len());
                o.row_mut(y)[..n].copy_from_slice(&self.row(r.y + y)[..n]);
                continue;
            }
            self.read(r.y + y, r.x, &mut v);
            o.write(y, 0, &v);
        }
        Some(o)
    }
}

const EGA: [u32; 16] = [
    0xff00_0000, 0xff80_0000, 0xff00_8000, 0xff80_8000, 0xff00_0080, 0xff80_0080, 0xff00_8080, 0xff80_8080, 0xffc0_c0c0, 0xffff_0000, 0xff00_ff00, 0xffff_ff00, 0xff00_00ff, 0xffff_00ff, 0xff00_ffff,
    0xffff_ffff,
];

impl Image {
    pub fn new(what: What, raw: Guid) -> Image {
        Image { what, dpi: (screen_dpi(), screen_dpi()), raw, frames: Vec::new(), at: 0, props: Vec::new(), flags: 0 }
    }
    pub fn of_bitmap(b: Bitmap) -> Image {
        Image::new(What::Bitmap(b), MEMORY)
    }
    pub fn of_pix(p: &Pix) -> Option<Image> {
        let mut b = Bitmap::new(p.w, p.h, ARGB)?;
        for y in 0..p.h {
            let s = &p.data[(y * p.w) as usize..][..p.w as usize];
            b.direct(y, 0, p.w)?.iter_mut().zip(s).for_each(|(d, &s)| *d = unmul(s));
        }
        Some(Image::of_bitmap(b))
    }

    /// In pixels.
    pub fn size(&self) -> (i32, i32) {
        match &self.what {
            What::Bitmap(b) => (b.w, b.h),
            What::Meta(m) => m.size(),
        }
    }
    pub fn bitmap(&mut self) -> Option<&mut Bitmap> {
        match &mut self.what {
            What::Bitmap(b) => Some(b),
            _ => None,
        }
    }

    /// Part of it, premultiplied, as an ImageAttributes has it for things
    /// of a kind.
    pub fn pix(&mut self, part: (i32, i32, i32, i32), a: Option<&Attrs>, kind: u32) -> Option<Pix> {
        let drawn;
        let b = match &self.what {
            What::Bitmap(b) => b,
            What::Meta(m) => {
                drawn = m.picture()?;
                &drawn
            }
        };
        let (x, y, w, h) = part;
        let n = (w as usize).checked_mul(h as usize).filter(|&n| w > 0 && h > 0 && n < 1 << 28)?;
        let mut data: Vec<u32> = Vec::new();
        data.try_reserve_exact(n).ok()?;
        data.resize(n, 0);
        // (Outside the picture: nothing.)
        let (x0, x1) = (x.max(0), (x + w).min(b.w));
        for (j, d) in data.chunks_exact_mut(w as usize).enumerate() {
            let sy = y + j as i32;
            if sy < 0 || sy >= b.h || x0 >= x1 {
                continue;
            }
            let d = &mut d[(x0 - x) as usize..(x1 - x) as usize];
            b.read(sy, x0, d);
            if let Some(a) = a {
                a.apply(kind, d);
            }
            d.iter_mut().for_each(|c| *c = mul(*c));
        }
        Some(Pix { w, h, data })
    }

    /// From a file's bytes.
    pub fn load(d: &[u8]) -> Result<Image, Status> {
        if let Some(m) = Meta::load(d) {
            let raw = if d.starts_with(b"\x01\0\0\0") { EMF } else { WMF };
            let dpi = m.dpi();
            let mut i = Image::new(What::Meta(m), raw);
            i.dpi = dpi;
            return Ok(i);
        }
        let (kind, frames) = codec::decode(d).map_err(|e| match e {
            codec::Error::NotKnown => UNKNOWN_FORMAT,
            codec::Error::TooLarge => NO_MEMORY,
            _ => INVALID,
        })?;
        // An icon file: its largest picture with the most colours.
        let best = if kind == Kind::Ico { (0..frames.len()).max_by_key(|&i| (frames[i].w * frames[i].h, frames[i].pf.bpp())).unwrap_or(0) } else { 0 };
        let f = frames.get(best).ok_or(INVALID)?;
        let mut i = Image::new(What::Bitmap(from_frame(f).ok_or(NO_MEMORY)?), format_id(CODECS.iter().find(|c| c.kind == Some(kind)).map_or(0, |c| c.format)));
        i.dpi = if f.dpi.0 > 0.0 && f.dpi.1 > 0.0 { f.dpi } else { (96.0, 96.0) };
        // ReadOnly, HasRealPixelSize, (HasRealDpi,) and the colours' kind.
        i.flags = 0x0001_0000 | 0x2000 | if f.pf.bpp() <= 8 && grey(&f.pal) { 0x40 } else { 0x10 } | if f.pf.alpha() || f.pal.iter().any(|c| c >> 24 != 255) { 2 } else { 0 };
        if kind == Kind::Gif {
            let (delays, loops) = gif_times(d);
            let mut v = Vec::new();
            (0..frames.len()).for_each(|i| v.extend(delays.get(i).copied().unwrap_or(0).to_le_bytes()));
            i.props.push(Property { id: 0x5100, ty: 4, v });
            if let Some(n) = loops {
                i.props.push(Property { id: 0x5101, ty: 3, v: n.to_le_bytes().to_vec() });
            }
            i.frames = frames;
        }
        Ok(i)
    }

    /// As a file.
    fn save(&self, id: &Guid, params: *const u8) -> Result<Vec<u8>, Status> {
        let c = CODECS.iter().find(|c| codec_id(c.id) == *id).ok_or(NO_FILE)?;
        if let What::Meta(m) = &self.what
            && c.kind.is_none()
        {
            return Ok(m.bytes());
        }
        let drawn;
        let b = match &self.what {
            What::Bitmap(b) => b,
            What::Meta(m) => {
                drawn = m.picture().ok_or(NO_MEMORY)?;
                &drawn
            }
        };
        let mut f = b.frame().ok_or(NO_MEMORY)?;
        f.dpi = self.dpi;
        // EncoderParameters: how many, then each's GUID, count, type,
        // value (a pointer).
        let mut quality = 75;
        if !params.is_null() {
            let n = unsafe { (params as *const u32).read_unaligned() }.min(32);
            for i in 0..n as usize {
                let p = unsafe { params.add(PTR + i * at(28, 32)) };
                let g = unsafe { (p as *const Guid).read_unaligned() };
                let v = unsafe { (p.add(24) as *const *const u32).read_unaligned() };
                if g == QUALITY && !v.is_null() {
                    quality = unsafe { v.read_unaligned() }.min(100) as u8;
                }
            }
        }
        // (GDI+ writes icons, and metafiles, as PNG.)
        let k = if c.writes { c.kind.unwrap_or(Kind::Png) } else { Kind::Png };
        wic::encode::encode(k, &f, quality).ok_or(NO_MEMORY)
    }

    fn show(&mut self, i: usize) -> Status {
        if i == self.at || self.frames.is_empty() && i == 0 {
            return OK;
        }
        match self.frames.get(i).map(from_frame) {
            Some(Some(b)) => {
                self.what = What::Bitmap(b);
                self.at = i;
                OK
            }
            Some(None) => NO_MEMORY,
            None => INVALID,
        }
    }
}

fn grey(p: &[u32]) -> bool {
    !p.is_empty() && p.iter().all(|c| c >> 16 & 255 == c >> 8 & 255 && c >> 8 & 255 == c & 255)
}

fn from_frame(f: &wic::Frame) -> Option<Bitmap> {
    let (to, pal) = match f.pf {
        format::INDEXED2 | format::GRAY2 | format::GRAY4 => (P8, f.pal.clone()),
        format::BLACK_WHITE => (P1, alloc::vec![0xff00_0000, !0]),
        format::GRAY8 => (P8, wic::ops::fixed_palette(wic::ops::GRAY256_PALETTE, false)),
        p => match FORMATS.iter().find(|x| x.1 == p && x.0 != 0x0010_1004) {
            Some(x) => (x.0, f.pal.clone()),
            None => (if p.alpha() { ARGB } else { RGB24 }, Vec::new()),
        },
    };
    let mut b = Bitmap::new(f.w as i32, f.h as i32, to)?;
    let pal = if to == P8 && pal.is_empty() { wic::ops::fixed_palette(wic::ops::GRAY256_PALETTE, false) } else { pal };
    if !pal.is_empty() {
        b.pal_flags = pal.iter().any(|c| c >> 24 != 255) as u32 | (grey(&pal) as u32) << 1;
        b.pal = pal;
    }
    let d = pf(to)?;
    for y in 0..f.h {
        if d == f.pf || f.pf == format::GRAY8 {
            let n = b.row(y as i32).len().min(f.row(y).len());
            b.row_mut(y as i32)[..n].copy_from_slice(&f.row(y)[..n]);
        } else {
            let pal = b.pal.clone();
            format::convert_row(f.row(y), f.pf, &f.pal, b.row_mut(y as i32), d, &pal, f.w as usize);
        }
    }
    Some(b)
}

/// A GIF's frames' delays (hundredths of a second) and its loop count.
fn gif_times(d: &[u8]) -> (Vec<u32>, Option<u16>) {
    let (mut v, mut loops) = (Vec::new(), None);
    let g = |i: usize| d.get(i).copied().unwrap_or(0) as usize;
    let mut at = 13 + if g(10) & 0x80 != 0 { 3 << ((g(10) & 7) + 1) } else { 0 };
    let mut delay = 0;
    let skip = |mut at: usize| {
        while g(at) != 0 {
            at += g(at) + 1;
        }
        at + 1
    };
    while at < d.len() {
        match d[at] {
            0x21 => {
                if g(at + 1) == 0xf9 {
                    delay = (g(at + 4) | g(at + 5) << 8) as u32;
                } else if g(at + 1) == 0xff && d.get(at + 3..at + 14) == Some(b"NETSCAPE2.0") {
                    loops = Some((g(at + 16) | g(at + 17) << 8) as u16);
                }
                at = skip(at + 2);
            }
            0x2c => {
                v.push(delay);
                delay = 0;
                let t = g(at + 9);
                at = skip(at + 10 + if t & 0x80 != 0 { 3 << ((t & 7) + 1) } else { 0 } + 1);
            }
            _ => break,
        }
    }
    (v, loops)
}

// ---- Making, loading, saving ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateBitmapFromScan0(w: i32, h: i32, stride: i32, f: u32, bits: *mut u8, o: *mut *mut Image) -> Status {
    let Some(p) = pf(f) else { return INVALID };
    if o.is_null() || w <= 0 || h <= 0 {
        return INVALID;
    }
    let Some(mut b) = (if bits.is_null() { Bitmap::new(w, h, f) } else { Bitmap::new(1, 1, f) }) else { return NO_MEMORY };
    if !bits.is_null() {
        if stride.unsigned_abs() < p.stride(w as u32) as u32 / 4 * 4 && stride & 3 != 0 {
            return INVALID;
        }
        b = Bitmap { w, h, stride, bits, _store: Store::Lent, ..b };
    }
    give(o, Image::of_bitmap(b))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipLoadImageFromFile(name: *const u16, o: *mut *mut Image) -> Status {
    let n = text(name, -1);
    if o.is_null() || n.is_empty() {
        return INVALID;
    }
    let Some(d) = read_file(&n) else {
        trace(format_args!("no file {}", String::from_utf16_lossy(&n)));
        return NO_FILE;
    };
    loaded(&d, o)
}

fn loaded(d: &[u8], o: *mut *mut Image) -> Status {
    match Image::load(d) {
        Ok(i) => give(o, i),
        Err(e) => {
            trace(format_args!("a picture of {} bytes: {e}", d.len()));
            e
        }
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipLoadImageFromFileICM(name: *const u16, o: *mut *mut Image) -> Status {
    GdipLoadImageFromFile(name, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipLoadImageFromStream(s: usize, o: *mut *mut Image) -> Status {
    if s == 0 || o.is_null() {
        return INVALID;
    }
    loaded(&read_stream(s), o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipLoadImageFromStreamICM(s: usize, o: *mut *mut Image) -> Status {
    GdipLoadImageFromStream(s, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateBitmapFromFile(name: *const u16, o: *mut *mut Image) -> Status {
    only_bitmap(GdipLoadImageFromFile(name, o), o)
}

/// A metafile as a bitmap: its picture.
fn only_bitmap(e: Status, o: *mut *mut Image) -> Status {
    if e == OK {
        let p = unsafe { *o };
        let i = get!(p);
        if let What::Meta(m) = &i.what {
            match m.picture() {
                Some(b) => i.what = What::Bitmap(b),
                None => return NO_MEMORY,
            }
        }
    }
    e
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateBitmapFromFileICM(name: *const u16, o: *mut *mut Image) -> Status {
    GdipCreateBitmapFromFile(name, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateBitmapFromStream(s: usize, o: *mut *mut Image) -> Status {
    only_bitmap(GdipLoadImageFromStream(s, o), o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateBitmapFromStreamICM(s: usize, o: *mut *mut Image) -> Status {
    GdipCreateBitmapFromStream(s, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateBitmapFromGraphics(w: i32, h: i32, g: *mut graphics::Graphics, o: *mut *mut Image) -> Status {
    let dpi = get!(g).dpi;
    let Some(b) = Bitmap::new(w, h, PARGB) else { return INVALID };
    give(o, Image { dpi: (dpi, dpi), ..Image::of_bitmap(b) })
}

/// A GDI bitmap's colours, rows from the top.
fn hbitmap(h: u32) -> Option<Bitmap> {
    let mut bm = [0u32; 21];
    if unsafe { GetObjectW(h, at(24, 32) as i32, bm.as_mut_ptr() as _) } == 0 {
        return None;
    }
    let (w, hh, bpp) = (bm[1] as i32, bm[2] as i32, bm[4] >> 16);
    let mut b = Bitmap::new(w, hh, if bpp == 32 { RGB32 } else { RGB24 })?;
    let mut v = alloc::vec![0u32; (w * hh) as usize];
    let mut bmi = bmi32(w, hh);
    unsafe {
        let dc = GetDC(0);
        let n = GetDIBits(dc, h, 0, hh as u32, v.as_mut_ptr() as _, bmi.as_mut_ptr() as _, 0);
        ReleaseDC(0, dc);
        if n == 0 {
            return None;
        }
    }
    for y in 0..hh {
        let r = &mut v[(y * w) as usize..][..w as usize];
        r.iter_mut().for_each(|c| *c |= 0xff00_0000);
        b.write(y, 0, r);
    }
    Some(b)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateBitmapFromHBITMAP(h: u32, _pal: u32, o: *mut *mut Image) -> Status {
    match hbitmap(h) {
        Some(b) => give(o, Image::of_bitmap(b)),
        None => INVALID,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateBitmapFromHICON(h: u32, o: *mut *mut Image) -> Status {
    let mut ii = IconInfo::default();
    if unsafe { GetIconInfo(h, &mut ii) } == 0 {
        return INVALID;
    }
    let ii = [ii.mask as u32, ii.color as u32];
    let (mask, color) = (hbitmap(ii[0]), if ii[1] != 0 { hbitmap(ii[1]) } else { None });
    // (32-bit icons have their opacity in the colours' top bytes.)
    let mut alpha = None;
    if let Some(c) = &color {
        let mut v = alloc::vec![0u32; (c.w * c.h) as usize];
        let mut bmi = bmi32(c.w, c.h);
        unsafe {
            let dc = GetDC(0);
            GetDIBits(dc, ii[1], 0, c.h as u32, v.as_mut_ptr() as _, bmi.as_mut_ptr() as _, 0);
            ReleaseDC(0, dc);
        }
        if v.iter().any(|c| c >> 24 != 0) {
            alpha = Some(v);
        }
    }
    unsafe {
        DeleteObject(ii[0]);
        if ii[1] != 0 {
            DeleteObject(ii[1]);
        }
    }
    let Some(m) = mask else { return INVALID };
    let (w, hh) = (m.w, if color.is_some() { m.h } else { m.h / 2 });
    let Some(mut b) = Bitmap::new(w, hh, ARGB) else { return NO_MEMORY };
    let (mut r, mut k) = (alloc::vec![0u32; w as usize], alloc::vec![0u32; w as usize]);
    for y in 0..hh {
        m.read(y, 0, &mut k);
        match (&color, &alpha) {
            (Some(_), Some(v)) => r.copy_from_slice(&v[(y * w) as usize..][..w as usize]),
            (Some(c), _) => c.read(y, 0, &mut r),
            _ => m.read(hh + y, 0, &mut r),
        }
        if alpha.is_none() {
            r.iter_mut().zip(&k).for_each(|(c, k)| if k & 0xffffff != 0 { *c = 0 });
        }
        b.write(y, 0, &r);
    }
    give(o, Image::of_bitmap(b))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateBitmapFromGdiDib(bmi: *const u8, bits: *const u8, o: *mut *mut Image) -> Status {
    if bmi.is_null() || bits.is_null() {
        return INVALID;
    }
    let r = |i: usize| unsafe { (bmi.add(i) as *const u32).read_unaligned() };
    let (size, w, h, bpp, comp) = (r(0) as usize, r(4) as i32, r(8) as i32, r(12) >> 16, r(16));
    let used = if bpp <= 8 { if r(32) == 0 { 1 << bpp } else { r(32) } } else { 0 };
    let head = size + if comp == 3 && size == 40 { 12 } else { 0 } + used as usize * 4;
    let n = (w.max(0) as usize * bpp as usize).div_ceil(32) * 4 * h.unsigned_abs() as usize;
    let n = if r(20) > 0 && comp != 0 { r(20) as usize } else { n };
    // As a bitmap file.
    let mut d = b"BM".to_vec();
    d.extend(((14 + head + n) as u32).to_le_bytes());
    d.extend([0; 4]);
    d.extend(((14 + head) as u32).to_le_bytes());
    d.extend(unsafe { core::slice::from_raw_parts(bmi, head) });
    d.extend(unsafe { core::slice::from_raw_parts(bits, n) });
    match Image::load(&d) {
        Ok(i) => give(o, Image { raw: MEMORY, ..i }),
        Err(e) => e,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateBitmapFromResource(h: usize, name: usize, o: *mut *mut Image) -> Status {
    let b = unsafe { LoadBitmapW(h, name) };
    if b == 0 {
        return INVALID;
    }
    let e = GdipCreateBitmapFromHBITMAP(b, 0, o);
    unsafe { DeleteObject(b) };
    e
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateHBITMAPFromBitmap(i: *mut Image, o: *mut usize, back: u32) -> Status {
    let Some(b) = get!(i).bitmap() else { return INVALID };
    let Some((h, bits)) = section(b.w, b.h) else { return WIN32 };
    let mut r = alloc::vec![0u32; b.w as usize];
    for y in 0..b.h {
        b.read(y, 0, &mut r);
        // On the background; its opacity stays (premultiplied) for those
        // who ask for a clear one.
        r.iter_mut().for_each(|c| *c = gdip::blend::over(mul(*c), mul(back)));
        unsafe { core::ptr::copy_nonoverlapping(r.as_ptr(), bits.add((y * b.w) as usize), r.len()) };
    }
    unsafe { GdiFlush() };
    put(o, handle(h))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateHICONFromBitmap(i: *mut Image, o: *mut usize) -> Status {
    let Some(b) = get!(i).bitmap() else { return INVALID };
    let Some((color, bits)) = section(b.w, b.h) else { return WIN32 };
    let n = (b.w as usize).div_ceil(16) * 2;
    let mut mask = alloc::vec![0u8; n * b.h as usize];
    let mut r = alloc::vec![0u32; b.w as usize];
    for y in 0..b.h {
        b.read(y, 0, &mut r);
        for (x, c) in r.iter().enumerate() {
            if c >> 24 < 128 {
                mask[y as usize * n + x / 8] |= 0x80 >> (x & 7);
            }
        }
        unsafe { core::ptr::copy_nonoverlapping(r.as_ptr(), bits.add((y * b.w) as usize), r.len()) };
    }
    let h = unsafe {
        let m = CreateBitmap(b.w, b.h, 1, 1, mask.as_ptr());
        let h = CreateIconIndirect(&IconInfo { icon: 1, x: 0, y: 0, mask: handle(m), color: handle(color) });
        DeleteObject(m);
        DeleteObject(color);
        h
    };
    if h == 0 { WIN32 } else { put(o, handle(h)) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateBitmapFromDirectDrawSurface(_s: usize, _o: *mut *mut Image) -> Status {
    NOT_IMPLEMENTED
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSaveImageToFile(i: *mut Image, name: *const u16, id: *const Guid, params: *const u8) -> Status {
    let (i, n) = (get!(i), text(name, -1));
    if id.is_null() || n.is_empty() {
        return INVALID;
    }
    match i.save(&unsafe { id.read_unaligned() }, params) {
        Ok(d) if write_file(&n, &d) => OK,
        Ok(_) => WIN32,
        Err(e) => e,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSaveImageToStream(i: *mut Image, s: usize, id: *const Guid, params: *const u8) -> Status {
    let i = get!(i);
    if id.is_null() || s == 0 {
        return INVALID;
    }
    match i.save(&unsafe { id.read_unaligned() }, params) {
        Ok(d) if write_stream(s, &d) => OK,
        Ok(_) => WIN32,
        Err(e) => e,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSaveAdd(i: *mut Image, _p: *const u8) -> Status {
    let _ = get!(i);
    NOT_IMPLEMENTED
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSaveAddImage(i: *mut Image, _n: *mut Image, _p: *const u8) -> Status {
    let _ = get!(i);
    NOT_IMPLEMENTED
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetEncoderParameterListSize(_i: *mut Image, _id: *const Guid, n: *mut u32) -> Status {
    put(n, 0);
    NOT_IMPLEMENTED
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetEncoderParameterList(_i: *mut Image, _id: *const Guid, _n: u32, _o: *mut u32) -> Status {
    NOT_IMPLEMENTED
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCloneImage(i: *mut Image, o: *mut *mut Image) -> Status {
    let i = get!(i);
    let what = match &i.what {
        What::Bitmap(b) => match b.copy(RectI { x: 0, y: 0, w: b.w, h: b.h }, b.pf) {
            Some(b) => What::Bitmap(b),
            None => return NO_MEMORY,
        },
        What::Meta(m) => What::Meta(m.copy()),
    };
    give(o, Image { what, dpi: i.dpi, raw: i.raw, frames: i.frames.clone(), at: i.at, props: i.props.clone(), flags: i.flags })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDisposeImage(i: *mut Image) -> Status {
    free(i)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipImageForceValidation(i: *mut Image) -> Status {
    let _ = get!(i);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipImageSetAbort(i: *mut Image, _a: usize) -> Status {
    let _ = get!(i);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCloneBitmapArea(x: f32, y: f32, w: f32, h: f32, f: u32, i: *mut Image, o: *mut *mut Image) -> Status {
    let f2 = |v: f32| libm::roundf(v) as i32;
    GdipCloneBitmapAreaI(f2(x), f2(y), f2(w), f2(h), f, i, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCloneBitmapAreaI(x: i32, y: i32, w: i32, h: i32, f: u32, i: *mut Image, o: *mut *mut Image) -> Status {
    let i = get!(i);
    let Some(b) = i.bitmap() else { return INVALID };
    if x < 0 || y < 0 || w <= 0 || h <= 0 || x + w > b.w || y + h > b.h {
        // (What System.Drawing turns into its OutOfMemoryException.)
        return NO_MEMORY;
    }
    let f = if f == 0 { b.pf } else { f };
    match b.copy(RectI { x, y, w, h }, f) {
        Some(b) => {
            let (dpi, raw) = (i.dpi, i.raw);
            give(o, Image { dpi, raw, ..Image::of_bitmap(b) })
        }
        None => NO_MEMORY,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipBitmapConvertFormat(i: *mut Image, f: u32, _dither: u32, kind: u32, pal: *mut u32, _t: f32) -> Status {
    let Some(b) = get!(i).bitmap() else { return INVALID };
    let mut n = match Bitmap::new(b.w, b.h, f) {
        Some(n) => n,
        None => return INVALID,
    };
    if !pal.is_null() && kind == 0 && f & 0x10000 != 0 {
        n.pal = palette_of(pal);
    }
    let mut r = alloc::vec![0u32; b.w as usize];
    for y in 0..b.h {
        b.read(y, 0, &mut r);
        n.write(y, 0, &r);
    }
    *b = n;
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipInitializePalette(pal: *mut u32, kind: u32, _n: i32, clear: i32, i: *mut Image) -> Status {
    if pal.is_null() {
        return INVALID;
    }
    let room = unsafe { pal.add(1).read_unaligned() } as usize;
    let v = if kind == 1 {
        let Some(f) = get!(i).bitmap().and_then(|b| b.frame()) else { return INVALID };
        wic::ops::made_palette(&f, room.clamp(2, 256), clear != 0)
    } else {
        wic::ops::fixed_palette(kind, clear != 0)
    };
    write_palette(pal, v.iter().any(|c| c >> 24 == 0) as u32, &v[..v.len().min(room)])
}

// ---- What a picture is ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetImageType(i: *mut Image, o: *mut u32) -> Status {
    put(o, if matches!(get!(i).what, What::Bitmap(_)) { 1 } else { 2 })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetImageWidth(i: *mut Image, o: *mut u32) -> Status {
    put(o, get!(i).size().0 as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetImageHeight(i: *mut Image, o: *mut u32) -> Status {
    put(o, get!(i).size().1 as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetImageDimension(i: *mut Image, w: *mut f32, h: *mut f32) -> Status {
    let s = get!(i).size();
    put(w, s.0 as f32);
    put(h, s.1 as f32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetImageBounds(i: *mut Image, r: *mut RectF, u: *mut u32) -> Status {
    let s = get!(i).size();
    put(u, 2);
    put(r, RectF { x: 0.0, y: 0.0, w: s.0 as f32, h: s.1 as f32 })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetImageHorizontalResolution(i: *mut Image, o: *mut f32) -> Status {
    put(o, get!(i).dpi.0 as f32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetImageVerticalResolution(i: *mut Image, o: *mut f32) -> Status {
    put(o, get!(i).dpi.1 as f32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipBitmapSetResolution(i: *mut Image, x: f32, y: f32) -> Status {
    if x <= 0.0 || y <= 0.0 {
        return INVALID;
    }
    get!(i).dpi = (x as f64, y as f64);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetImageFlags(i: *mut Image, o: *mut u32) -> Status {
    let i = get!(i);
    let f = match &i.what {
        What::Bitmap(_) if i.flags != 0 => i.flags,
        What::Bitmap(b) => if b.pf & 0x40000 != 0 { 2 } else { 0 },
        _ => 0x0001 | 0x2000 | 0x1000,
    };
    put(o, f)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetImageRawFormat(i: *mut Image, o: *mut Guid) -> Status {
    put(o, get!(i).raw)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetImagePixelFormat(i: *mut Image, o: *mut u32) -> Status {
    put(o, get!(i).bitmap().map_or(RGB32, |b| b.pf))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetImagePaletteSize(i: *mut Image, o: *mut i32) -> Status {
    // A ColorPalette has room for one colour.
    put(o, get!(i).bitmap().map_or(12, |b| 8 + 4 * b.pal.len().max(1) as i32))
}

fn write_palette(p: *mut u32, flags: u32, v: &[u32]) -> Status {
    unsafe {
        p.write_unaligned(flags);
        p.add(1).write_unaligned(v.len() as u32);
        v.iter().enumerate().for_each(|(i, c)| p.add(2 + i).write_unaligned(*c));
    }
    OK
}

fn palette_of(p: *const u32) -> Vec<u32> {
    let n = unsafe { p.add(1).read_unaligned() }.min(256) as usize;
    (0..n).map(|i| unsafe { p.add(2 + i).read_unaligned() }).collect()
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetImagePalette(i: *mut Image, p: *mut u32, size: i32) -> Status {
    let i = get!(i);
    if p.is_null() {
        return INVALID;
    }
    let (f, v) = i.bitmap().map_or((0, Vec::new()), |b| (b.pal_flags, b.pal.clone()));
    if size < 8 + 4 * v.len() as i32 {
        return INVALID;
    }
    write_palette(p, f, &v)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetImagePalette(i: *mut Image, p: *const u32) -> Status {
    let i = get!(i);
    if p.is_null() {
        return INVALID;
    }
    if let Some(b) = i.bitmap() {
        b.pal = palette_of(p);
        b.pal_flags = unsafe { p.read_unaligned() };
    }
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetImageThumbnail(i: *mut Image, w: u32, h: u32, o: *mut *mut Image, _abort: usize, _data: usize) -> Status {
    let i = get!(i);
    let (w, h) = if w == 0 || h == 0 { (120, 120) } else { (w, h) };
    let (sw, sh) = i.size();
    let Some(p) = i.pix((0, 0, sw, sh), None, 0) else { return NO_MEMORY };
    let mut f = match wic::Frame::new(p.w as u32, p.h as u32, format::PBGRA32) {
        Some(f) => f,
        None => return NO_MEMORY,
    };
    f.data.chunks_exact_mut(4).zip(&p.data).for_each(|(d, c)| d.copy_from_slice(&c.to_le_bytes()));
    // (Averaged.)
    match wic::ops::scale(&f, w, h, 3).as_ref().and_then(from_frame) {
        Some(b) => give(o, Image::of_bitmap(b)),
        None => NO_MEMORY,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipImageRotateFlip(i: *mut Image, how: u32) -> Status {
    let i = get!(i);
    let Some(b) = i.bitmap() else { return NOT_IMPLEMENTED };
    // RotateFlipType: quarter turns, 4 flips left to right after.
    let turn = how & 3;
    let (w, h) = if turn & 1 == 1 { (b.h, b.w) } else { (b.w, b.h) };
    let Some(mut n) = Bitmap::new(w, h, b.pf) else { return NO_MEMORY };
    n.pal = b.pal.clone();
    n.pal_flags = b.pal_flags;
    let all = (b.w * b.h) as usize;
    let mut s = alloc::vec![0u32; all];
    for y in 0..b.h {
        b.read(y, 0, &mut s[(y * b.w) as usize..][..b.w as usize]);
    }
    let mut r = alloc::vec![0u32; w as usize];
    for y in 0..h {
        for x in 0..w {
            let x0 = if how & 4 != 0 { w - 1 - x } else { x };
            let (sx, sy) = match turn {
                0 => (x0, y),
                1 => (y, b.h - 1 - x0),
                2 => (b.w - 1 - x0, b.h - 1 - y),
                _ => (b.w - 1 - y, x0),
            };
            r[x as usize] = s[(sy * b.w + sx) as usize];
        }
        n.write(y, 0, &r);
    }
    *b = n;
    if turn & 1 == 1 {
        i.dpi = (i.dpi.1, i.dpi.0);
    }
    OK
}

// ---- Pixels ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipBitmapGetPixel(i: *mut Image, x: i32, y: i32, o: *mut u32) -> Status {
    let Some(b) = get!(i).bitmap() else { return INVALID };
    if x < 0 || y < 0 || x >= b.w || y >= b.h {
        return INVALID;
    }
    let mut c = [0];
    b.read(y, x, &mut c);
    put(o, c[0])
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipBitmapSetPixel(i: *mut Image, x: i32, y: i32, c: u32) -> Status {
    let Some(b) = get!(i).bitmap() else { return INVALID };
    if x < 0 || y < 0 || x >= b.w || y >= b.h || !b.pal.is_empty() {
        return INVALID;
    }
    b.write(y, x, &[c]);
    OK
}

#[repr(C)]
pub struct BitmapData {
    w: u32,
    h: u32,
    stride: i32,
    pf: u32,
    bits: *mut u8,
    reserved: usize,
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipBitmapLockBits(i: *mut Image, r: *const RectI, flags: u32, f: u32, d: *mut BitmapData) -> Status {
    let (i, d) = (get!(i), get!(d));
    let Some(b) = i.bitmap() else { return INVALID };
    if b.lock.is_some() {
        return WRONG_STATE;
    }
    let r = unsafe { r.as_ref() }.copied().unwrap_or(RectI { x: 0, y: 0, w: b.w, h: b.h });
    if r.x < 0 || r.y < 0 || r.w <= 0 || r.h <= 0 || r.x + r.w > b.w || r.y + r.h > b.h {
        return INVALID;
    }
    let f = if f == 0 { b.pf } else { f };
    let Some(p) = pf(f) else { return INVALID };
    let (read, write, theirs) = (flags & 1 != 0, flags & 2 != 0, flags & 4 != 0);
    let bpp = p.bpp() as i32;
    let mut l = Lock { r, pf: f, stride: 0, bits: core::ptr::null_mut(), own: None, write };
    if f == b.pf && !theirs && r.x * bpp % 8 == 0 {
        // The pixels themselves.
        l.stride = b.stride;
        l.bits = unsafe { b.bits.offset(r.y as isize * b.stride as isize + (r.x * bpp / 8) as isize) };
        l.write = false;
    } else {
        if theirs {
            (l.stride, l.bits) = (d.stride, d.bits);
        } else {
            l.stride = p.stride(r.w as u32).next_multiple_of(4) as i32;
            let mut v = alloc::vec![0u32; (l.stride * r.h) as usize / 4];
            l.bits = v.as_mut_ptr() as *mut u8;
            l.own = Some(v);
        }
        if read {
            let mut v = alloc::vec![0u32; r.w as usize];
            let mut t = lent(&l, &b.pal);
            for y in 0..r.h {
                b.read(r.y + y, r.x, &mut v);
                t.write(y, 0, &v);
            }
        }
    }
    (d.w, d.h, d.stride, d.pf, d.bits) = (r.w as u32, r.h as u32, l.stride, f, l.bits);
    b.lock = Some(l);
    OK
}

/// The locked pixels as a bitmap.
fn lent(l: &Lock, pal: &[u32]) -> Bitmap {
    Bitmap { w: l.r.w, h: l.r.h, pf: l.pf, stride: l.stride, bits: l.bits, _store: Store::Lent, pal: if l.pf & 0x10000 != 0 { pal.to_vec() } else { Vec::new() }, pal_flags: 0, lock: None }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipBitmapUnlockBits(i: *mut Image, _d: *mut BitmapData) -> Status {
    let Some(b) = get!(i).bitmap() else { return INVALID };
    let Some(l) = b.lock.take() else { return WRONG_STATE };
    if l.write {
        let s = lent(&l, &b.pal);
        let mut v = alloc::vec![0u32; l.r.w as usize];
        for y in 0..l.r.h {
            s.read(y, 0, &mut v);
            b.write(l.r.y + y, l.r.x, &v);
        }
    }
    drop(l.own);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipBitmapGetHistogramSize(f: u32, n: *mut u32) -> Status {
    let _ = f;
    put(n, 256)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipBitmapGetHistogram(i: *mut Image, f: u32, n: u32, a: *mut u32, b: *mut u32, c: *mut u32, d: *mut u32) -> Status {
    let Some(p) = get!(i).bitmap() else { return INVALID };
    if n != 256 {
        return INVALID;
    }
    // HistogramFormat: ARGB, PARGB, RGB, gray, B, G, R, A.
    let want: &[u32] = match f {
        0 | 1 => &[24, 16, 8, 0],
        2 => &[16, 8, 0],
        3 => &[99],
        4 => &[0],
        5 => &[8],
        6 => &[16],
        7 => &[24],
        _ => return INVALID,
    };
    let out = [a, b, c, d];
    for (k, &s) in want.iter().enumerate() {
        let Some(o) = many_mut(out[k], 256) else { return INVALID };
        o.fill(0);
        let mut r = alloc::vec![0u32; p.w as usize];
        for y in 0..p.h {
            p.read(y, 0, &mut r);
            for &c in &r {
                let v = if s == 99 { ((c >> 16 & 255) * 77 + (c >> 8 & 255) * 151 + (c & 255) * 28) >> 8 } else { c >> s & 255 };
                o[v as usize] += 1;
            }
        }
    }
    OK
}

// ---- An animation's pictures ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipImageGetFrameDimensionsCount(i: *mut Image, n: *mut u32) -> Status {
    let _ = get!(i);
    put(n, 1)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipImageGetFrameDimensionsList(i: *mut Image, g: *mut Guid, n: u32) -> Status {
    if n == 0 {
        return INVALID;
    }
    put(g, if get!(i).frames.is_empty() { PAGE } else { TIME })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipImageGetFrameCount(i: *mut Image, _g: *const Guid, n: *mut u32) -> Status {
    put(n, get!(i).frames.len().max(1) as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipImageSelectActiveFrame(i: *mut Image, _g: *const Guid, n: u32) -> Status {
    get!(i).show(n as usize)
}

// ---- Properties ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPropertyCount(i: *mut Image, n: *mut u32) -> Status {
    put(n, get!(i).props.len() as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPropertyIdList(i: *mut Image, n: u32, o: *mut u32) -> Status {
    let i = get!(i);
    let Some(o) = many_mut(o, n as i32) else { return INVALID };
    if n as usize != i.props.len() {
        return INVALID;
    }
    o.iter_mut().zip(&i.props).for_each(|(o, p)| *o = p.id);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPropertyItemSize(i: *mut Image, id: u32, n: *mut u32) -> Status {
    match get!(i).props.iter().find(|p| p.id == id) {
        Some(p) => put(n, (ITEM + p.v.len()) as u32),
        None => NO_PROPERTY,
    }
}

/// PropertyItem as programs have it.
#[repr(C)]
pub struct Item {
    id: u32,
    n: u32,
    /// (16 bits and two unused.)
    ty: u32,
    v: *mut u8,
}

const ITEM: usize = size_of::<Item>();

/// PropertyItem at `o`, its value at `v`.
fn write_item(p: &Property, o: *mut Item, v: *mut u8) {
    unsafe {
        o.write_unaligned(Item { id: p.id, n: p.v.len() as u32, ty: p.ty as u32, v });
        core::ptr::copy_nonoverlapping(p.v.as_ptr(), v, p.v.len());
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPropertyItem(i: *mut Image, id: u32, size: u32, o: *mut Item) -> Status {
    let i = get!(i);
    let Some(p) = i.props.iter().find(|p| p.id == id) else { return NO_PROPERTY };
    if o.is_null() || (size as usize) < ITEM + p.v.len() {
        return INVALID;
    }
    write_item(p, o, unsafe { o.add(1) } as *mut u8);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPropertySize(i: *mut Image, size: *mut u32, n: *mut u32) -> Status {
    let i = get!(i);
    put(n, i.props.len() as u32);
    put(size, i.props.iter().map(|p| (ITEM + p.v.len()) as u32).sum())
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetAllPropertyItems(i: *mut Image, size: u32, n: u32, o: *mut Item) -> Status {
    let i = get!(i);
    if o.is_null() || n as usize != i.props.len() || size < i.props.iter().map(|p| (ITEM + p.v.len()) as u32).sum() {
        return INVALID;
    }
    let mut v = unsafe { o.add(i.props.len()) } as *mut u8;
    for (k, p) in i.props.iter().enumerate() {
        write_item(p, unsafe { o.add(k) }, v);
        v = unsafe { v.add(p.v.len()) };
    }
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipRemovePropertyItem(i: *mut Image, id: u32) -> Status {
    let i = get!(i);
    let n = i.props.len();
    i.props.retain(|p| p.id != id);
    if i.props.len() == n { NO_PROPERTY } else { OK }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetPropertyItem(i: *mut Image, p: *const Item) -> Status {
    let i = get!(i);
    if p.is_null() {
        return INVALID;
    }
    let p = unsafe { p.read_unaligned() };
    let Some(v) = many(p.v as *const u8, p.n as i32) else { return INVALID };
    let n = Property { id: p.id, ty: p.ty as u16, v: v.to_vec() };
    match i.props.iter_mut().find(|p| p.id == n.id) {
        Some(p) => *p = n,
        None => i.props.push(n),
    }
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipFindFirstImageItem(_i: *mut Image, _d: usize) -> Status {
    NO_PROPERTY
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipFindNextImageItem(_i: *mut Image, _d: usize) -> Status {
    NO_PROPERTY
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetImageItemData(_i: *mut Image, _d: usize) -> Status {
    NO_PROPERTY
}

// ---- The codecs ----

/// ImageCodecInfo's size: two GUIDs, five pointers, four numbers, two
/// pointers.
const INFO: usize = at(76, 104);

/// ImageCodecInfo of those that do (reading, or writing), their texts
/// after them.
fn infos(writing: bool, o: *mut u8, size: u32, count: Option<u32>) -> (u32, u32) {
    let list: Vec<&Codec> = CODECS.iter().filter(|c| !writing || c.writes).collect();
    let n = list.len() as u32;
    let mut at = n * INFO as u32;
    if count.is_some_and(|c| c != n) {
        return (n, 0);
    }
    let room = !o.is_null();
    let put = |at: &mut u32, b: &[u8]| -> usize {
        let p = *at;
        *at += b.len() as u32;
        if room && *at <= size {
            unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), o.add(p as usize), b.len()) };
        }
        o as usize + p as usize
    };
    for (i, c) in list.iter().enumerate() {
        let w = |s: &str| -> Vec<u8> { s.encode_utf16().chain([0]).flat_map(|c| c.to_le_bytes()).collect() };
        let names = [
            put(&mut at, &w(&alloc::format!("Built-in {} Codec", c.name))),
            0,
            put(&mut at, &w(c.name)),
            put(&mut at, &w(c.ext)),
            put(&mut at, &w(c.mime)),
        ];
        let sig = put(&mut at, c.sig);
        let mask = put(&mut at, &alloc::vec![0xff; c.sig.len()]);
        at = at.next_multiple_of(4);
        // Encoder, decoder, bitmaps or drawings, built in.
        let flags = c.writes as u32 | 2 | if c.kind.is_some() { 4 } else { 8 } | 0x10000;
        let mut e = Vec::new();
        e.extend(codec_id(c.id));
        e.extend(format_id(c.format));
        names.iter().for_each(|v| e.extend(v.to_le_bytes()));
        [flags, 1, 1, c.sig.len() as u32].iter().for_each(|v| e.extend(v.to_le_bytes()));
        [sig, mask].iter().for_each(|v| e.extend(v.to_le_bytes()));
        if room && (i + 1) * INFO <= size as usize {
            unsafe { core::ptr::copy_nonoverlapping(e.as_ptr(), o.add(i * INFO), INFO) };
        }
    }
    (n, at)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetImageDecodersSize(n: *mut u32, size: *mut u32) -> Status {
    let r = infos(false, core::ptr::null_mut(), 0, None);
    put(n, r.0);
    put(size, r.1)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetImageEncodersSize(n: *mut u32, size: *mut u32) -> Status {
    let r = infos(true, core::ptr::null_mut(), 0, None);
    put(n, r.0);
    put(size, r.1)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetImageDecoders(n: u32, size: u32, o: *mut u8) -> Status {
    if o.is_null() || infos(false, o, size, Some(n)).1 == 0 { INVALID } else { OK }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetImageEncoders(n: u32, size: u32, o: *mut u8) -> Status {
    if o.is_null() || infos(true, o, size, Some(n)).1 == 0 { INVALID } else { OK }
}

// ---- Effects: made, but they change nothing ----

#[cfg(target_arch = "x86")]
#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateEffect(a: u32, b: u32, c: u32, d: u32, o: *mut *mut Vec<u8>) -> Status {
    trace(format_args!("effect {a:08x} {b:08x} {c:08x} {d:08x}"));
    give(o, Vec::new())
}

/// A GUID by value is a pointer to one here.
#[cfg(target_arch = "x86_64")]
#[unsafe(export_name = "GdipCreateEffect")]
extern "C" fn create_effect(g: *const Guid, o: *mut *mut Vec<u8>) -> Status {
    trace(format_args!("effect {:02x?}", unsafe { g.read_unaligned() }));
    give(o, Vec::new())
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDeleteEffect(e: *mut Vec<u8>) -> Status {
    free(e)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetEffectParameterSize(e: *mut Vec<u8>, n: *mut u32) -> Status {
    put(n, get!(e).len() as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetEffectParameters(e: *mut Vec<u8>, p: *const u8, n: u32) -> Status {
    let Some(v) = many(p, n as i32) else { return INVALID };
    *get!(e) = v.to_vec();
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetEffectParameters(e: *mut Vec<u8>, n: *mut u32, p: *mut u8) -> Status {
    let (e, size) = (get!(e), *get!(n) as usize);
    if size < e.len() || p.is_null() {
        return INVALID;
    }
    unsafe { core::ptr::copy_nonoverlapping(e.as_ptr(), p, e.len()) };
    put(n, e.len() as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipBitmapApplyEffect(i: *mut Image, _e: usize, _r: *mut RectI, _aux: i32, _pa: usize, _pn: usize) -> Status {
    let _ = get!(i);
    NOT_IMPLEMENTED
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipBitmapCreateApplyEffect(_i: usize, _n: i32, _e: usize, _r: usize, _ro: usize, _o: usize, _aux: i32, _pa: usize, _pn: usize) -> Status {
    NOT_IMPLEMENTED
}
