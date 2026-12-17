//! PNG files (RFC 2083).

use alloc::vec::Vec;

use crate::Frame;
use crate::codec::Error;
use crate::format::*;

pub const SIG: &[u8] = b"\x89PNG\r\n\x1a\n";

fn be32(d: &[u8], i: usize) -> Option<u32> {
    d.get(i..i + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let p = a as i32 + b as i32 - c as i32;
    let (pa, pb, pc) = ((p - a as i32).abs(), (p - b as i32).abs(), (p - c as i32).abs());
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

/// Undo a row's filter; `up` is the row above (zeros for the first).
fn unfilter(kind: u8, row: &mut [u8], up: &[u8], bpp: usize) -> bool {
    for i in 0..row.len() {
        let a = if i >= bpp { row[i - bpp] } else { 0 };
        let b = up[i];
        let c = if i >= bpp { up[i - bpp] } else { 0 };
        let add = match kind {
            0 => return true,
            1 => a,
            2 => b,
            3 => ((a as u16 + b as u16) / 2) as u8,
            4 => paeth(a, b, c),
            _ => return false,
        };
        row[i] = row[i].wrapping_add(add);
    }
    true
}

pub fn decode(d: &[u8]) -> Result<Frame, Error> {
    if !d.starts_with(SIG) {
        return Err(Error::NotKnown);
    }
    let mut at = 8;
    let mut head: Option<[u8; 13]> = None;
    let mut pal: Vec<u32> = Vec::new();
    let mut trns: Option<Vec<u8>> = None;
    let mut dpi = (96.0, 96.0);
    let mut z = Vec::new();
    while let (Some(n), Some(kind)) = (be32(d, at), d.get(at + 4..at + 8)) {
        // What there is of a chunk cut short.
        let body = &d[at + 8..(at + 8).saturating_add(n as usize).min(d.len())];
        match kind {
            b"IHDR" => head = body.get(..13).and_then(|b| b.try_into().ok()),
            b"PLTE" => pal = body.chunks_exact(3).take(256).map(|c| 0xff00_0000 | (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32).collect(),
            b"tRNS" => trns = Some(body.to_vec()),
            b"pHYs" if body.len() >= 9 && body[8] == 1 => {
                let f = |i| be32(body, i).filter(|&v| v > 0).map_or(96.0, |v| v as f64 * 0.0254);
                dpi = (f(0), f(4));
            }
            b"IDAT" => z.extend_from_slice(body),
            b"IEND" => break,
            _ => {}
        }
        at = (at + 12).saturating_add(n as usize);
    }
    let h = head.ok_or(Error::Damaged)?;
    let (w, ht) = (be32(&h, 0).unwrap_or(0), be32(&h, 4).unwrap_or(0));
    let (depth, colour, lace) = (h[8] as usize, h[9], h[12] != 0);
    if w == 0 || ht == 0 || w > 65535 * 8 || ht > 65535 * 8 {
        return Err(Error::Damaged);
    }
    let (chans, ok) = match colour {
        0 => (1, matches!(depth, 1 | 2 | 4 | 8 | 16)),
        3 => (1, matches!(depth, 1 | 2 | 4 | 8) && !pal.is_empty()),
        2 => (3, matches!(depth, 8 | 16)),
        4 => (2, matches!(depth, 8 | 16)),
        6 => (4, matches!(depth, 8 | 16)),
        _ => (0, false),
    };
    if !ok {
        return Err(Error::Damaged);
    }
    let bits = chans * depth;
    let bpp = bits.div_ceil(8);
    let row_len = |w: usize| (w * bits).div_ceil(8);
    // The passes: start and step of x and y.
    const ADAM7: [[usize; 4]; 7] = [[0, 0, 8, 8], [4, 0, 8, 8], [0, 4, 4, 8], [2, 0, 4, 4], [0, 2, 2, 4], [1, 0, 2, 2], [0, 1, 1, 2]];
    let passes: &[[usize; 4]] = if lace { &ADAM7 } else { &[[0, 0, 1, 1]] };
    let (wu, hu) = (w as usize, ht as usize);
    let mut total = 0usize;
    for p in passes {
        let (pw, ph) = ((wu + p[2] - 1).saturating_sub(p[0]) / p[2], (hu + p[3] - 1).saturating_sub(p[1]) / p[3]);
        if pw > 0 {
            total = total.saturating_add(ph.saturating_mul(1 + row_len(pw)));
        }
    }
    if total > 0x4000_0000 {
        return Err(Error::TooLarge);
    }
    let mut raw: Vec<u8> = Vec::new();
    raw.try_reserve(total).map_err(|_| Error::TooLarge)?;
    // Data that ends early (or is too long) still gives its picture.
    let _ = inflate::inflate::<()>(z.get(2..).ok_or(Error::Damaged)?, &mut |p| {
        raw.extend_from_slice(&p[..p.len().min(total - raw.len())]);
        if raw.len() == total { Err(()) } else { Ok(()) }
    });
    if raw.is_empty() {
        return Err(Error::Damaged);
    }
    raw.resize(total, 0);

    // The pixels as the file has them, one row after another.
    let rl = row_len(wu);
    let mut px = Vec::new();
    px.try_reserve(rl * hu).map_err(|_| Error::TooLarge)?;
    px.resize(rl * hu, 0u8);
    let mut at = 0;
    for p in passes {
        let (pw, ph) = ((wu + p[2] - 1).saturating_sub(p[0]) / p[2], (hu + p[3] - 1).saturating_sub(p[1]) / p[3]);
        if pw == 0 {
            continue;
        }
        let n = row_len(pw);
        let mut up = alloc::vec![0u8; n];
        for y in 0..ph {
            let kind = raw[at];
            let row = &mut raw[at + 1..at + 1 + n];
            at += 1 + n;
            if !unfilter(kind, row, &up, bpp) {
                return Err(Error::Damaged);
            }
            up.copy_from_slice(row);
            let o = &mut px[(p[1] + y * p[3]) * rl..][..rl];
            if !lace {
                o.copy_from_slice(row);
            } else if bits >= 8 {
                for x in 0..pw {
                    let t = (p[0] + x * p[2]) * bpp;
                    o[t..t + bpp].copy_from_slice(&row[x * bpp..(x + 1) * bpp]);
                }
            } else {
                for x in 0..pw {
                    let v = row[x * bits / 8] << (x * bits % 8) >> (8 - bits) << (8 - bits);
                    let t = (p[0] + x * p[2]) * bits;
                    o[t / 8] |= v >> (t % 8);
                }
            }
        }
    }

    let key = |i: usize| trns.as_ref().and_then(|t| t.get(i * 2..i * 2 + 2)).map(|b| u16::from_be_bytes([b[0], b[1]]));
    let pf = match (colour, depth) {
        (0, 1) if trns.is_none() => BLACK_WHITE,
        (0, 2) if trns.is_none() => GRAY2,
        (0, 4) if trns.is_none() => GRAY4,
        (0, 8) if trns.is_none() => GRAY8,
        (0, 16) if trns.is_none() => GRAY16,
        (0, 16) => RGBA64,
        (3, 1) => INDEXED1,
        (3, 2) => INDEXED2,
        (3, 4) => INDEXED4,
        (3, _) => INDEXED8,
        (2, 8) if trns.is_none() => BGR24,
        (2, 16) if trns.is_none() => RGB48,
        (2 | 4 | 6, 16) => RGBA64,
        _ => BGRA32,
    };
    let mut f = Frame::new(w, ht, pf).ok_or(Error::TooLarge)?;
    f.dpi = dpi;
    if colour == 3 {
        for (c, &a) in pal.iter_mut().zip(trns.iter().flatten()) {
            *c = *c & 0xff_ffff | (a as u32) << 24;
        }
        f.pal = pal;
    }
    let keys = [key(0), key(1), key(2)];
    for y in 0..ht {
        let s = &px[y as usize * rl..][..rl];
        let o = f.row_mut(y);
        if pf.bpp() as usize == bits && !matches!(pf, BGR24 | BGRA32 | GRAY16 | RGB48 | RGBA64) {
            o[..rl].copy_from_slice(s);
            continue;
        }
        // A sample, 16 bits (8: the byte alone for the key's sake).
        let smp = |x: usize, c: usize| -> u16 {
            let i = x * chans + c;
            match depth {
                16 => u16::from_be_bytes([s[i * 2], s[i * 2 + 1]]),
                8 => s[i] as u16,
                _ => (s[i * depth / 8] >> (8 - depth - i * depth % 8)) as u16 & ((1 << depth) - 1),
            }
        };
        for x in 0..wu {
            let (c, a) = match colour {
                0 => {
                    let v = smp(x, 0);
                    ([v, v, v], Some(v) != keys[0])
                }
                4 => ([smp(x, 0); 3], true),
                _ => {
                    let c = [smp(x, 0), smp(x, 1), smp(x, 2)];
                    (c, trns.is_none() || [Some(c[0]), Some(c[1]), Some(c[2])] != keys)
                }
            };
            let alpha = match colour {
                4 => smp(x, 1),
                6 => smp(x, 3),
                _ if a => if depth == 16 { 0xffff } else { 0xff },
                _ => 0,
            };
            match pf {
                GRAY16 => o[x * 2..x * 2 + 2].copy_from_slice(&c[0].to_le_bytes()),
                RGB48 | RGBA64 => {
                    let n = pf.bpp() as usize / 8;
                    for (i, v) in [c[0], c[1], c[2], alpha].into_iter().enumerate().take(n / 2) {
                        o[x * n + i * 2..x * n + i * 2 + 2].copy_from_slice(&v.to_le_bytes());
                    }
                }
                BGR24 => o[x * 3..x * 3 + 3].copy_from_slice(&[c[2] as u8, c[1] as u8, c[0] as u8]),
                _ => {
                    // Grey below 8 bits with a transparent shade.
                    let m = if depth < 8 { 255 / ((1u16 << depth) - 1) } else { 1 };
                    o[x * 4..x * 4 + 4].copy_from_slice(&[(c[2] * m) as u8, (c[1] * m) as u8, (c[0] * m) as u8, alpha as u8]);
                }
            }
        }
    }
    Ok(f)
}

fn chunk(o: &mut Vec<u8>, kind: &[u8; 4], body: &[u8]) {
    o.extend_from_slice(&(body.len() as u32).to_be_bytes());
    o.extend_from_slice(kind);
    o.extend_from_slice(body);
    let c = inflate::crc32(inflate::crc32(0, kind), body);
    o.extend_from_slice(&c.to_be_bytes());
}

/// The formats a PNG file has as they are; others are converted to one.
pub fn file_format(pf: Pf) -> Pf {
    match pf {
        INDEXED1 | INDEXED2 | INDEXED4 | INDEXED8 | BLACK_WHITE | GRAY2 | GRAY4 | GRAY8 | GRAY16 | BGR24 | BGRA32 | RGB48 | RGBA64 => pf,
        PRGBA64 | BGRA64 | PBGRA64 | RGBA_FLOAT | PRGBA_FLOAT => RGBA64,
        BGR48 | RGB_FLOAT | BGR101010 => RGB48,
        GRAY_FLOAT => GRAY16,
        _ if pf.alpha() => BGRA32,
        _ => BGR24,
    }
}

/// A PNG file of a picture in one of [`file_format`]'s formats.
pub fn encode(f: &Frame) -> Vec<u8> {
    let (depth, colour) = match f.pf {
        BLACK_WHITE => (1, 0),
        GRAY2 => (2, 0),
        GRAY4 => (4, 0),
        GRAY8 => (8, 0),
        GRAY16 => (16, 0),
        INDEXED1 => (1, 3),
        INDEXED2 => (2, 3),
        INDEXED4 => (4, 3),
        INDEXED8 => (8, 3),
        BGR24 => (8, 2),
        RGB48 => (16, 2),
        RGBA64 => (16, 6),
        _ => (8, 6),
    };
    let mut o = SIG.to_vec();
    let mut h = [0u8; 13];
    h[..4].copy_from_slice(&f.w.to_be_bytes());
    h[4..8].copy_from_slice(&f.h.to_be_bytes());
    h[8] = depth;
    h[9] = colour;
    chunk(&mut o, b"IHDR", &h);
    let mut phys = [0u8; 9];
    let m = |v: f64| ((v / 0.0254 + 0.5) as u32).to_be_bytes();
    phys[..4].copy_from_slice(&m(f.dpi.0));
    phys[4..8].copy_from_slice(&m(f.dpi.1));
    phys[8] = 1;
    chunk(&mut o, b"pHYs", &phys);
    if colour == 3 {
        let p: Vec<u8> = f.pal.iter().take(1 << depth).flat_map(|c| [(c >> 16) as u8, (c >> 8) as u8, *c as u8]).collect();
        chunk(&mut o, b"PLTE", &p);
        if f.pal.iter().any(|c| c >> 24 != 255) {
            let a: Vec<u8> = f.pal.iter().take(1 << depth).map(|c| (c >> 24) as u8).collect();
            chunk(&mut o, b"tRNS", &a);
        }
    }
    let bits = f.pf.bpp() as usize;
    let n = (f.w as usize * bits).div_ceil(8);
    let bpp = bits.div_ceil(8);
    let mut raw = Vec::with_capacity((n + 1) * f.h as usize);
    let mut up = alloc::vec![0u8; n];
    for y in 0..f.h {
        let mut r = f.row(y)[..n].to_vec();
        match f.pf {
            BGR24 | BGRA32 => r.chunks_exact_mut(bpp).for_each(|p| p.swap(0, 2)),
            GRAY16 | RGB48 | RGBA64 => r.chunks_exact_mut(2).for_each(|p| p.swap(0, 1)),
            _ => {}
        }
        if bits < 8 || f.pf == INDEXED8 {
            raw.push(0);
            raw.extend_from_slice(&r);
        } else {
            raw.push(4);
            for i in 0..n {
                let (a, c) = if i >= bpp { (r[i - bpp], up[i - bpp]) } else { (0, 0) };
                raw.push(r[i].wrapping_sub(paeth(a, up[i], c)));
            }
        }
        up = r;
    }
    let mut z = alloc::vec![0x78, 0x9c];
    z.extend_from_slice(&inflate::deflate(&raw));
    z.extend_from_slice(&inflate::adler32(&raw).to_be_bytes());
    chunk(&mut o, b"IDAT", &z);
    chunk(&mut o, b"IEND", &[]);
    o
}
