//! Pixel formats as Windows names them, and pictures turned from one into
//! another.
//!
//! A format is a FOURCC ([`camera`]'s), or the number of bits of an RGB
//! one (15: 5-5-5, 16: 5-6-5). RGB pictures have their bottom row first.

use alloc::vec::Vec;

use camera::{GREY, I420, MJPG, NV12, UYVY, YUY2, fourcc};

pub const RGB24: u32 = 24;
pub const RGB32: u32 = 32;
pub const RGB565: u32 = 16;
pub const RGB555: u32 = 15;

/// What Windows calls 8 bits of grey.
const Y800: u32 = fourcc(b"Y800");

pub fn is_rgb(f: u32) -> bool {
    matches!(f, RGB24 | RGB32 | RGB565 | RGB555)
}

pub fn known(f: u32) -> bool {
    is_rgb(f) || matches!(f, MJPG | YUY2 | UYVY | NV12 | I420 | GREY)
}

/// A FOURCC as Windows writes it, and back.
pub fn windows_fourcc(f: u32) -> u32 {
    if f == GREY { Y800 } else { f }
}

pub fn own_fourcc(f: u32) -> u32 {
    const IYUV: u32 = fourcc(b"IYUV");
    match f {
        Y800 => GREY,
        IYUV => I420,
        f => f,
    }
}

/// Bits a pixel, as biBitCount says them.
pub fn bits(f: u32) -> u32 {
    match f {
        RGB555 => 16,
        f if is_rgb(f) => f,
        MJPG => 24,
        NV12 | I420 => 12,
        GREY => 8,
        _ => 16,
    }
}

pub fn row(f: u32, w: u32) -> usize {
    (w as usize * bits(f) as usize).div_ceil(8).next_multiple_of(4)
}

/// The bytes of a picture; for Motion JPEG, more than one takes.
pub fn size(f: u32, w: u32, h: u32) -> usize {
    match f {
        f if is_rgb(f) => row(f, w) * h as usize,
        MJPG => (w as usize * h as usize * 2).max(0x1_0000),
        f => camera::picture_size(f, w, h),
    }
}

/// A BITMAPINFOHEADER.
pub fn header(f: u32, w: u32, h: u32) -> [u32; 10] {
    // BI_RGB is 5-5-5 for 16 bits; 5-6-5 is BI_BITFIELDS, with masks after.
    let compression = match f {
        RGB565 => 3,
        f if is_rgb(f) => 0,
        f => windows_fourcc(f),
    };
    [40, w, h, 1 | bits(f) << 16, compression, size(f, w, h) as u32, 0, 0, 0, 0]
}

/// The format of a BITMAPINFOHEADER.
pub fn of_header(compression: u32, bit_count: u32) -> Option<u32> {
    let f = match (compression, bit_count) {
        (0, 16) => RGB555,
        (0, b) => b,
        (3, 16) => RGB565,
        (3, 32) => RGB32,
        (c, _) => own_fourcc(c),
    };
    known(f).then_some(f)
}

/// Buffers used again from picture to picture.
#[derive(Default)]
pub struct Work {
    bgr: Vec<u8>,
    fitted: Vec<u8>,
}

/// A picture of one format and size in another: `out` gets it. Only RGB
/// is made; any other format has to be what the picture is already.
/// False if the picture is not what it should be.
pub fn convert(work: &mut Work, from: (u32, u32, u32), data: &[u8], to: (u32, u32, u32), out: &mut Vec<u8>) -> bool {
    let ((f, w, h), (tf, tw, th)) = (from, to);
    if from == to {
        let whole = f == MJPG || data.len() >= size(f, w, h);
        if whole {
            out.clear();
            out.extend_from_slice(data);
        }
        return whole;
    }
    if !is_rgb(tf) || w == 0 || h == 0 {
        return false;
    }
    let bgr: &[u8] = if f == RGB24 {
        if data.len() < size(f, w, h) {
            return false;
        }
        data
    } else if is_rgb(f) {
        if !to_24(f, w, h, data, &mut work.bgr) {
            return false;
        }
        &work.bgr
    } else {
        if !camera::pixels::to_bgr(f, w, h, data, &mut work.bgr) {
            return false;
        }
        &work.bgr
    };
    let bgr = if (w, h) == (tw, th) {
        bgr
    } else {
        fit(bgr, w, h, tw, th, &mut work.fitted);
        &work.fitted
    };
    from_24(tf, tw, th, bgr, out);
    true
}

fn to_24(f: u32, w: u32, h: u32, data: &[u8], out: &mut Vec<u8>) -> bool {
    let (from, to) = (row(f, w), row(RGB24, w));
    if data.len() < from * h as usize {
        return false;
    }
    out.resize(to * h as usize, 0);
    for (s, d) in data.chunks_exact(from).zip(out.chunks_exact_mut(to)) {
        for (x, d) in d.chunks_exact_mut(3).take(w as usize).enumerate() {
            if f == RGB32 {
                d.copy_from_slice(&s[x * 4..][..3]);
            } else {
                let v = s[x * 2] as u32 | (s[x * 2 + 1] as u32) << 8;
                let five = |v: u32| ((v & 31) * 255 / 31) as u8;
                let g = if f == RGB565 { ((v >> 5 & 63) * 255 / 63) as u8 } else { five(v >> 5) };
                d.copy_from_slice(&[five(v), g, five(v >> if f == RGB565 { 11 } else { 10 })]);
            }
        }
    }
    true
}

fn from_24(f: u32, w: u32, h: u32, bgr: &[u8], out: &mut Vec<u8>) {
    if f == RGB24 {
        out.clear();
        out.extend_from_slice(bgr);
        return;
    }
    let (from, to) = (row(RGB24, w), row(f, w));
    out.resize(to * h as usize, 0);
    for (s, d) in bgr.chunks_exact(from).zip(out.chunks_exact_mut(to)) {
        for (x, s) in s.chunks_exact(3).take(w as usize).enumerate() {
            let [b, g, r] = [s[0] as u32, s[1] as u32, s[2] as u32];
            match f {
                RGB32 => d[x * 4..][..4].copy_from_slice(&[s[0], s[1], s[2], 0xff]),
                _ => {
                    let v = if f == RGB565 { b >> 3 | g >> 2 << 5 | r >> 3 << 11 } else { b >> 3 | g >> 3 << 5 | r >> 3 << 10 };
                    d[x * 2..][..2].copy_from_slice(&(v as u16).to_le_bytes());
                }
            }
        }
    }
}

/// A 24-bit picture in another size: the nearest pixels.
fn fit(bgr: &[u8], w: u32, h: u32, tw: u32, th: u32, out: &mut Vec<u8>) {
    let (from, to) = (row(RGB24, w), row(RGB24, tw));
    out.resize(to * th as usize, 0);
    for (y, d) in out.chunks_exact_mut(to).enumerate() {
        let s = &bgr[(y * h as usize / th as usize) * from..][..from];
        for (x, d) in d.chunks_exact_mut(3).take(tw as usize).enumerate() {
            d.copy_from_slice(&s[x * w as usize / tw as usize * 3..][..3]);
        }
    }
}
