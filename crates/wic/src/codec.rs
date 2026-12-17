//! Picture files in.

use alloc::vec::Vec;

use crate::Frame;
use crate::format::*;
use crate::png;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    NotKnown,
    Damaged,
    Unsupported,
    TooLarge,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Bmp,
    Png,
    Ico,
    Jpeg,
    Tiff,
    Gif,
}

pub const KINDS: [Kind; 6] = [Kind::Bmp, Kind::Png, Kind::Ico, Kind::Jpeg, Kind::Tiff, Kind::Gif];

/// What a file is, by its first bytes.
pub fn identify(d: &[u8]) -> Option<Kind> {
    Some(match d {
        _ if d.starts_with(png::SIG) => Kind::Png,
        [b'B', b'M', ..] => Kind::Bmp,
        [0xff, 0xd8, 0xff, ..] => Kind::Jpeg,
        _ if d.starts_with(b"GIF87a") || d.starts_with(b"GIF89a") => Kind::Gif,
        _ if d.starts_with(b"II*\0") || d.starts_with(b"MM\0*") => Kind::Tiff,
        // Icons, and cursors.
        [0, 0, 1 | 2, 0, n, m, ..] if *n != 0 || *m != 0 => Kind::Ico,
        _ => return None,
    })
}

fn le16(d: &[u8], i: usize) -> Option<u32> {
    d.get(i..i + 2).map(|b| u16::from_le_bytes([b[0], b[1]]) as u32)
}

fn le32(d: &[u8], i: usize) -> Option<u32> {
    d.get(i..i + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

/// The pictures of a file (a file damaged after its first picture: those
/// before the damage).
pub fn decode(d: &[u8]) -> Result<(Kind, Vec<Frame>), Error> {
    let k = identify(d).ok_or(Error::NotKnown)?;
    let one = |f: Frame| alloc::vec![f];
    let v = match k {
        Kind::Png => one(png::decode(d)?),
        Kind::Bmp => one(bmp(d)?),
        Kind::Jpeg => one(jpeg(d)?),
        Kind::Tiff => one(from_image(mmimage::tiff::decode(d).map_err(err)?)?),
        Kind::Gif => gif(d)?,
        Kind::Ico => ico(d)?,
    };
    Ok((k, v))
}

fn err(e: mmimage::Error) -> Error {
    match e {
        mmimage::Error::NotThisFormat => Error::NotKnown,
        mmimage::Error::Unsupported => Error::Unsupported,
        _ => Error::Damaged,
    }
}

/// One of mmimage's pictures.
fn from_image(i: mmimage::Image) -> Result<Frame, Error> {
    let pf = match i.bits {
        1 => INDEXED1,
        4 => INDEXED4,
        8 => INDEXED8,
        _ => BGR24,
    };
    let mut f = Frame::new(i.width, i.height, pf).ok_or(Error::TooLarge)?;
    let n = f.data.len().min(i.data.len());
    f.data[..n].copy_from_slice(&i.data[..n]);
    f.pal = i.palette.iter().map(|c| 0xff00_0000 | (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32).collect();
    Ok(f)
}

/// The resolution of a Windows bitmap's header.
fn bmp_dpi(h: &[u8]) -> (f64, f64) {
    let f = |i| le32(h, i).filter(|&v| v > 0 && v < 1 << 24).map_or(96.0, |v| v as f64 * 0.0254);
    if le32(h, 0).is_some_and(|n| n >= 40) { (f(24), f(28)) } else { (96.0, 96.0) }
}

/// An uncompressed bitmap's rows, as they are in the file.
fn bmp_rows(f: &mut Frame, d: &[u8], flip: bool) {
    let (n, h) = (f.stride, f.h);
    for (y, s) in d.chunks(n).take(h as usize).enumerate() {
        let y = if flip { h - 1 - y as u32 } else { y as u32 };
        f.row_mut(y)[..s.len()].copy_from_slice(s);
    }
}

fn bmp(d: &[u8]) -> Result<Frame, Error> {
    let h = d.get(14..).ok_or(Error::Damaged)?;
    let size = le32(h, 0).ok_or(Error::Damaged)?;
    let (bits, comp) = (le16(h, 14).unwrap_or(0), le32(h, 16).unwrap_or(0));
    if size >= 40 && (bits == 16 || bits == 32) && (comp == 0 || comp == 3) {
        let (w, ht) = (le32(h, 4).unwrap_or(0), le32(h, 8).unwrap_or(0) as i32);
        let m = |i: usize| le32(h, 40 + i * 4).unwrap_or(0);
        let pf = match (bits, comp) {
            (16, 0) => Some(BGR555),
            (32, 0) => Some(BGR32),
            (16, _) if [m(0), m(1), m(2)] == [0xf800, 0x7e0, 0x1f] => Some(BGR565),
            (16, _) if [m(0), m(1), m(2)] == [0x7c00, 0x3e0, 0x1f] => Some(BGR555),
            (32, _) if [m(0), m(1), m(2)] == [0xff0000, 0xff00, 0xff] => Some(BGR32),
            _ => None,
        };
        if let Some(pf) = pf {
            if w == 0 || w > 1 << 20 || ht == 0 || ht == i32::MIN {
                return Err(Error::Damaged);
            }
            let mut f = Frame::new(w, ht.unsigned_abs(), pf).ok_or(Error::TooLarge)?;
            f.dpi = bmp_dpi(h);
            let at = le32(d, 10).unwrap_or(54) as usize;
            bmp_rows(&mut f, d.get(at..).ok_or(Error::Damaged)?, ht > 0);
            return Ok(f);
        }
    }
    let mut f = from_image(mmimage::bmp::decode(d).map_err(err)?)?;
    f.dpi = bmp_dpi(h);
    Ok(f)
}

fn jpeg(d: &[u8]) -> Result<Frame, Error> {
    let i = mmimage::jpeg::decode(d).map_err(err)?;
    let grey = i.is_grey();
    let mut f = from_image(i)?;
    if grey {
        // One component: the shades themselves.
        f = f.to(GRAY8, &[]).ok_or(Error::TooLarge)?;
    }
    // JFIF's density.
    let mut at = 2;
    while d.get(at) == Some(&0xff) {
        let (Some(&m), Some(n)) = (d.get(at + 1), d.get(at + 2..at + 4)) else { break };
        let n = u16::from_be_bytes([n[0], n[1]]) as usize;
        if m == 0xda || n < 2 {
            break;
        }
        if let (0xe0, Some(b)) = (m, d.get(at + 4..at + 18))
            && b.starts_with(b"JFIF\0")
        {
            let (x, y) = (u16::from_be_bytes([b[8], b[9]]) as f64, u16::from_be_bytes([b[10], b[11]]) as f64);
            let s = match b[7] {
                1 => 1.0,
                2 => 2.54,
                _ => 0.0,
            };
            if s > 0.0 && x > 0.0 && y > 0.0 {
                f.dpi = (x * s, y * s);
            }
            break;
        }
        at += 2 + n;
    }
    Ok(f)
}

fn gif(d: &[u8]) -> Result<Vec<Frame>, Error> {
    let table = |at: usize, n: usize| -> Option<Vec<u32>> { Some(d.get(at..at + n * 3)?.chunks_exact(3).map(|c| 0xff00_0000 | (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32).collect()) };
    let fl = *d.get(10).ok_or(Error::Damaged)?;
    let mut at = 13;
    let mut global = Vec::new();
    if fl & 0x80 != 0 {
        let n = 2usize << (fl & 7);
        global = table(at, n).ok_or(Error::Damaged)?;
        at += n * 3;
    }
    let blocks = |mut at: usize| {
        let mut v = Vec::new();
        while let Some(&n) = d.get(at).filter(|&&n| n != 0) {
            v.extend_from_slice(&d[(at + 1).min(d.len())..(at + 1 + n as usize).min(d.len())]);
            at += 1 + n as usize;
        }
        (v, at + 1)
    };
    let mut out: Vec<Frame> = Vec::new();
    let mut clear = None;
    let r = (|| -> Option<()> {
        loop {
            match *d.get(at)? {
                0x21 => {
                    let (b, next) = blocks(at + 2);
                    if d.get(at + 1) == Some(&0xf9) && b.len() >= 4 {
                        clear = (b[0] & 1 != 0).then_some(b[3]);
                    }
                    at = next;
                }
                0x2c => {
                    let (w, h, f) = (le16(d, at + 5)?, le16(d, at + 7)?, *d.get(at + 9)?);
                    at += 10;
                    let mut pal = if f & 0x80 != 0 {
                        let n = 2usize << (f & 7);
                        at += n * 3;
                        table(at - n * 3, n)?
                    } else {
                        global.clone()
                    };
                    let min = *d.get(at)?;
                    if !(1..=11).contains(&min) || w == 0 || h == 0 {
                        return None;
                    }
                    let (z, next) = blocks(at + 1);
                    at = next;
                    let px = mmimage::gif::lzw_decode(&z, min, w as usize * h as usize).ok()?;
                    if let Some(i) = clear.take() {
                        if let Some(c) = pal.get_mut(i as usize) {
                            *c &= 0xff_ffff;
                        }
                    }
                    let mut p = Frame::new(w, h, INDEXED8)?;
                    p.pal = pal;
                    let mut rows = px.chunks_exact(w as usize);
                    let passes: &[(u32, usize)] = if f & 0x40 != 0 { &[(0, 8), (4, 8), (2, 4), (1, 2)] } else { &[(0, 1)] };
                    for &(s, step) in passes {
                        for y in (s..h).step_by(step) {
                            p.row_mut(y)[..w as usize].copy_from_slice(rows.next()?);
                        }
                    }
                    out.push(p);
                }
                0x3b => return Some(()),
                _ => return None,
            }
        }
    })();
    if r.is_none() && out.is_empty() {
        return Err(Error::Damaged);
    }
    Ok(out)
}

/// An icon's pictures, each with its mask as alpha.
fn ico(d: &[u8]) -> Result<Vec<Frame>, Error> {
    let n = le16(d, 4).unwrap_or(0) as usize;
    let mut v = Vec::new();
    for i in 0..n {
        let e = 6 + i * 16;
        let (Some(len), Some(at)) = (le32(d, e + 8), le32(d, e + 12)) else { break };
        let Some(b) = d.get(at as usize..) else { continue };
        let b = &b[..b.len().min(len as usize)];
        let f = if b.starts_with(png::SIG) { png::decode(b).ok().and_then(|f| f.to(BGRA32, &[])) } else { ico_dib(b) };
        v.extend(f);
    }
    if v.is_empty() { Err(Error::Damaged) } else { Ok(v) }
}

fn ico_dib(b: &[u8]) -> Option<Frame> {
    let (size, w, h, bits) = (le32(b, 0)?, le32(b, 4)?, le32(b, 8)? / 2, le16(b, 14)?);
    if size < 40 || w == 0 || h == 0 || w > 4096 || h > 4096 {
        return None;
    }
    let pf = match bits {
        1 => INDEXED1,
        4 => INDEXED4,
        8 => INDEXED8,
        16 => BGR555,
        24 => BGR24,
        32 => BGRA32,
        _ => return None,
    };
    let used = le32(b, 32)?.min(256) as usize;
    let n = if bits > 8 { 0 } else if used != 0 { used } else { 1 << bits };
    let mut at = size as usize;
    let mut f = Frame::new(w, h, pf)?;
    f.pal = b.get(at..at + n * 4)?.chunks_exact(4).map(|c| 0xff00_0000 | u32::from_le_bytes([c[0], c[1], c[2], 0])).collect();
    at += n * 4;
    bmp_rows(&mut f, b.get(at..)?, true);
    at += f.data.len();
    // 32 bits with alpha have no use for the mask.
    let blank = pf == BGRA32 && f.data.chunks_exact(4).all(|p| p[3] == 0);
    let mut o = if pf == BGRA32 && !blank {
        return Some(f);
    } else if blank {
        f.pf = BGR32;
        f.to(BGRA32, &[])?
    } else {
        f.to(BGRA32, &[])?
    };
    let ms = INDEXED1.stride(w);
    for y in 0..h {
        let Some(m) = b.get(at + (h - 1 - y) as usize * ms..) else { continue };
        let row = o.row_mut(y);
        for x in 0..w as usize {
            if m.get(x / 8).is_some_and(|v| v & 0x80 >> (x % 8) != 0) {
                row[x * 4..x * 4 + 4].fill(0);
            }
        }
    }
    Some(o)
}
