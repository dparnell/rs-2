//! AM_MEDIA_TYPE: what flows between two pins.

use alloc::vec::Vec;

use crate::com::*;
use crate::pix;
use crate::sys::*;
use crate::{PTR, at};

pub const MEDIATYPE_VIDEO: Guid = four(camera::fourcc(b"vids"));
pub const FORMAT_VIDEOINFO: Guid = guid(0x0558_9f80, 0xc356, 0x11ce, [0xbf, 0x01, 0, 0xaa, 0, 0x55, 0x59, 0x5a]);
const FORMAT_VIDEOINFO2: Guid = guid(0xf72a_76a0, 0xeb0a, 0x11d0, [0xac, 0xe4, 0, 0, 0xc0, 0xcc, 0x16, 0xba]);
/// How many bytes AM_MEDIA_TYPE has.
pub const MT_SIZE: usize = at(72, 88);
const PUNK: usize = at(60, 64);
const CB: usize = at(64, 72);
const PB: usize = at(68, 80);

/// A FOURCC's GUID.
const fn four(f: u32) -> Guid {
    guid(f, 0, 0x10, [0x80, 0, 0, 0xaa, 0, 0x38, 0x9b, 0x71])
}

/// MEDIASUBTYPE_RGB...
const fn rgb(n: u32) -> Guid {
    guid(0xe436_eb00 + n, 0x524f, 0x11ce, [0x9f, 0x53, 0, 0x20, 0xaf, 0x0b, 0xa7, 0x70])
}

const ARGB32: Guid = guid(0x773c_9ac0, 0x3274, 0x11d0, [0xb7, 0x24, 0, 0xaa, 0, 0x6c, 0x1a, 0x01]);

fn subtype(f: u32) -> Guid {
    match f {
        pix::RGB565 => rgb(0x7b),
        pix::RGB555 => rgb(0x7c),
        pix::RGB24 => rgb(0x7d),
        pix::RGB32 => rgb(0x7e),
        f => four(pix::windows_fourcc(f)),
    }
}

#[derive(Clone, PartialEq)]
pub struct Mt {
    pub major: Guid,
    pub sub: Guid,
    fixed: u32,
    temporal: u32,
    sample: u32,
    pub format: Guid,
    pub data: Vec<u8>,
}

/// A video type's picture.
#[derive(Clone, Copy, PartialEq)]
pub struct Pic {
    pub format: u32,
    pub w: u32,
    pub h: u32,
    /// An RGB picture with the top row first (a negative height).
    pub top_down: bool,
    /// Between pictures, in units of 100 ns.
    pub interval: u32,
}

impl Pic {
    pub fn whole(&self) -> (u32, u32, u32) {
        (self.format, self.w, self.h)
    }
}

impl Mt {
    pub fn video(format: u32, w: u32, h: u32, interval: u32) -> Mt {
        // VIDEOINFOHEADER: two rectangles, the bit rate, the error rate,
        // AvgTimePerFrame, the BITMAPINFOHEADER.
        let size = pix::size(format, w, h) as u32;
        let rate = (size as u64 * 8 * 10_000_000 / interval.max(1) as u64).min(i32::MAX as u64) as u32;
        let mut d = Vec::new();
        for v in [0, 0, 0, 0, 0, 0, 0, 0, rate, 0, interval, 0].iter().chain(&pix::header(format, w, h)) {
            d.extend_from_slice(&u32::to_le_bytes(*v));
        }
        if format == pix::RGB565 {
            for v in [0xf800u32, 0x07e0, 0x001f] {
                d.extend_from_slice(&v.to_le_bytes());
            }
        }
        Mt { major: MEDIATYPE_VIDEO, sub: subtype(format), fixed: (format != camera::MJPG) as u32, temporal: 0, sample: size, format: FORMAT_VIDEOINFO, data: d }
    }

    pub fn read(p: usize) -> Option<Mt> {
        (p != 0).then(|| Mt {
            major: guid_at(p),
            sub: guid_at(p + 16),
            fixed: rd(p, 32),
            temporal: rd(p, 36),
            sample: rd(p, 40),
            format: guid_at(p + 44),
            data: bytes(rdp(p, PB), rd(p, CB) as usize).to_vec(),
        })
    }

    /// Write it at `p`, its format block in CoTaskMemAlloc's memory.
    pub fn write(&self, p: usize) -> bool {
        put_bytes(p, &[0; MT_SIZE]);
        put_bytes(p, &self.major);
        put_bytes(p + 16, &self.sub);
        wr(p, 32, self.fixed);
        wr(p, 36, self.temporal);
        wr(p, 40, self.sample);
        put_bytes(p + 44, &self.format);
        if !self.data.is_empty() {
            let b = unsafe { CoTaskMemAlloc(self.data.len()) };
            if b == 0 {
                return false;
            }
            put_bytes(b, &self.data);
            wr(p, CB, self.data.len() as u32);
            wrp(p, PB, b);
        }
        true
    }

    /// A new AM_MEDIA_TYPE, for the program to free.
    pub fn give(&self) -> usize {
        let p = unsafe { CoTaskMemAlloc(MT_SIZE) };
        if p != 0 && !self.write(p) {
            unsafe { CoTaskMemFree(p) };
            return 0;
        }
        p
    }

    /// As an argument of `f`.
    pub fn pass<R>(&self, f: impl FnOnce(usize) -> R) -> R {
        let mut b = [0u64; MT_SIZE / 8];
        let p = b.as_mut_ptr() as usize;
        self.write(p);
        let r = f(p);
        clear(p);
        r
    }

    /// Nothing in it is left open.
    pub fn whole(&self) -> bool {
        self.major != GUID_NULL && self.sub != GUID_NULL && self.format != GUID_NULL
    }

    /// Whether it is what `wish`, which can leave things open, asks for.
    pub fn suits(&self, wish: &Mt) -> bool {
        let same = |a: &Guid, b: &Guid| *b == GUID_NULL || a == b;
        same(&self.major, &wish.major) && same(&self.sub, &wish.sub) && same(&self.format, &wish.format) && (wish.format == GUID_NULL || wish.data.is_empty() || self.data == wish.data)
    }

    /// The picture, if it is video of a format known here.
    pub fn pic(&self) -> Option<Pic> {
        if self.major != MEDIATYPE_VIDEO {
            return None;
        }
        let at = match self.format {
            FORMAT_VIDEOINFO => 48,
            FORMAT_VIDEOINFO2 => 72,
            _ => return None,
        };
        let w = |o: usize| self.data.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]));
        let (wd, ht) = (w(at + 4)?, w(at + 8)? as i32);
        let mut format = pix::of_header(w(at + 16)?, w(at + 12)? >> 16)?;
        // The subtype says it too; RGB555 and RGB565 only it, often.
        if self.sub == rgb(0x7b) {
            format = pix::RGB565;
        }
        if self.sub != subtype(format) && !(self.sub == ARGB32 && format == pix::RGB32) {
            return None;
        }
        if wd == 0 || ht == 0 || wd > 16384 || ht.unsigned_abs() > 16384 {
            return None;
        }
        Some(Pic { format, w: wd, h: ht.unsigned_abs(), top_down: ht < 0 && pix::is_rgb(format), interval: w(40)? })
    }
}

/// Free what an AM_MEDIA_TYPE has (FreeMediaType).
fn clear(p: usize) {
    let b = rdp(p, PB);
    if b != 0 {
        unsafe { CoTaskMemFree(b) };
    }
    let u = rdp(p, PUNK);
    drop(Ref::take(u));
    put_bytes(p + CB, &[0; 4]);
    put_bytes(p + PB, &[0; PTR]);
}

/// What was given as a new one (DeleteMediaType).
pub fn delete(p: usize) {
    if p != 0 {
        clear(p);
        unsafe { CoTaskMemFree(p) };
    }
}
