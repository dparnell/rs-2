//! Scaling, turning and palettes.

use alloc::vec::Vec;

use crate::Frame;
use crate::format::*;

pub const NEAREST: u32 = 0;
pub const LINEAR: u32 = 1;
pub const CUBIC: u32 = 2;
pub const FANT: u32 = 3;

/// For each place along one side: the source pixels and their weights
/// (which add up to 65536).
fn weights(from: u32, to: u32, mode: u32) -> Vec<(u32, Vec<u32>)> {
    let r = from as f64 / to as f64;
    (0..to)
        .map(|i| {
            if mode == NEAREST {
                return (((i as u64 * 2 + 1) * from as u64 / (to as u64 * 2)) as u32, alloc::vec![65536]);
            }
            let (a, b) = (i as f64 * r, (i + 1) as f64 * r);
            if mode == FANT && r > 1.0 {
                // The average of what the pixel covers.
                let (s, e) = (a as u32, (libm::ceil(b) as u32).min(from));
                let mut w: Vec<u32> = (s..e).map(|p| (((b.min(p as f64 + 1.0) - a.max(p as f64)) / r).max(0.0) * 65536.0) as u32).collect();
                let sum: u32 = w.iter().sum();
                let mid = w.len() / 2;
                w[mid] += 65536 - sum.min(65536);
                return (s, w);
            }
            let c = ((a + b) / 2.0 - 0.5).clamp(0.0, (from - 1) as f64);
            let s = (c as u32).min(from - 1);
            let f = ((c - s as f64) * 65536.0) as u32;
            if f == 0 || s + 1 >= from { (s, alloc::vec![65536]) } else { (s, alloc::vec![65536 - f, f]) }
        })
        .collect()
}

/// Whether [`scale`] mixes pixels of this format itself (8 bits a
/// channel); other formats are scaled by the nearest pixel.
pub fn mixes(pf: Pf) -> bool {
    matches!(pf, GRAY8 | ALPHA8 | BGR24 | RGB24 | BGR32 | BGRA32 | PBGRA32 | RGB32 | RGBA32 | PRGBA32 | CMYK32)
}

/// The picture `w` by `h` pixels large.
pub fn scale(s: &Frame, w: u32, h: u32, mode: u32) -> Option<Frame> {
    let mut o = Frame::new(w, h, s.pf)?;
    o.pal = s.pal.clone();
    o.dpi = s.dpi;
    if w == 0 || h == 0 || s.w == 0 || s.h == 0 {
        return Some(o);
    }
    let mode = if mixes(s.pf) { mode } else { NEAREST };
    let (xs, ys) = (weights(s.w, w, mode), weights(s.h, h, mode));
    let bits = s.pf.bpp();
    if mode == NEAREST {
        for y in 0..h {
            let r = s.row(ys[y as usize].0);
            let d = o.row_mut(y);
            if bits < 8 {
                for (x, p) in xs.iter().enumerate() {
                    let mut b = [0u8];
                    copy_bits(r, p.0, &mut b, 1, bits);
                    let at = x * bits as usize;
                    d[at / 8] |= b[0] >> (8 - bits) << (8 - bits) >> (at % 8);
                }
            } else {
                let n = bits as usize / 8;
                for (x, p) in xs.iter().enumerate() {
                    let i = p.0 as usize * n;
                    d[x * n..x * n + n].copy_from_slice(&r[i..i + n]);
                }
            }
        }
        return Some(o);
    }
    let n = bits as usize / 8;
    // Each source row across, then the rows together.
    let across = |r: &[u8]| -> Vec<u32> {
        let mut v = Vec::with_capacity(w as usize * n);
        for (at, ws) in &xs {
            for c in 0..n {
                v.push(ws.iter().enumerate().map(|(i, &k)| r[(*at as usize + i) * n + c] as u32 * k >> 8).sum());
            }
        }
        v
    };
    let mut kept: Vec<(u32, Vec<u32>)> = Vec::new();
    for y in 0..h {
        let (at, ws) = &ys[y as usize];
        kept.retain(|k| k.0 >= *at);
        let mut sum = alloc::vec![32768u64 * 256; w as usize * n];
        for (i, &k) in ws.iter().enumerate() {
            let sy = at + i as u32;
            if !kept.iter().any(|r| r.0 == sy) {
                kept.push((sy, across(s.row(sy))));
            }
            if let Some(r) = kept.iter().find(|r| r.0 == sy) {
                for (a, &v) in sum.iter_mut().zip(&r.1) {
                    *a += v as u64 * k as u64;
                }
            }
        }
        for (d, v) in o.row_mut(y).iter_mut().zip(&sum) {
            *d = (v >> 24).min(255) as u8;
        }
    }
    Some(o)
}

/// Where pixel (x, y) of a picture turned as WICBitmapTransformOptions
/// say comes from in the `w` by `h` source.
pub fn turned(x: u32, y: u32, w: u32, h: u32, how: u32) -> (u32, u32) {
    // Rotated first, then flipped.
    let (ow, oh) = if how & 1 != 0 { (h, w) } else { (w, h) };
    let x = if how & 8 != 0 { ow - 1 - x } else { x };
    let y = if how & 16 != 0 { oh - 1 - y } else { y };
    match how & 3 {
        0 => (x, y),
        1 => (y, h - 1 - x),
        2 => (w - 1 - x, h - 1 - y),
        _ => (w - 1 - y, x),
    }
}

// WICBitmapPaletteType.
pub const MEDIAN_CUT: u32 = 1;
pub const GRAY16_PALETTE: u32 = 11;
pub const GRAY256_PALETTE: u32 = 12;

/// One of the fixed palettes; empty for an unknown one.
pub fn fixed_palette(kind: u32, clear: bool) -> Vec<u32> {
    let rgb = |r: u32, g: u32, b: u32| 0xff00_0000 | r << 16 | g << 8 | b;
    let greys = |n: u32| (0..n).map(|i| rgb(1, 1, 1).wrapping_sub(0xff00_0000) * (i * 255 / (n - 1)) | 0xff00_0000).collect::<Vec<u32>>();
    let cube = |r: u32, g: u32, b: u32| {
        let mut v = Vec::new();
        for i in 0..r {
            for j in 0..g {
                for k in 0..b {
                    v.push(rgb(i * 255 / (r - 1), j * 255 / (g - 1), k * 255 / (b - 1)));
                }
            }
        }
        v
    };
    let mut v = match kind {
        2 => greys(2),
        3 => cube(2, 2, 2),
        4 => cube(3, 3, 3),
        5 => cube(4, 4, 4),
        6 => cube(5, 5, 5),
        7 => cube(6, 6, 6),
        8 => cube(6, 7, 6),
        9 => cube(8, 8, 4),
        10 => greys(4),
        11 => greys(16),
        12 => greys(256),
        _ => return Vec::new(),
    };
    if (3..8).contains(&kind) {
        // Windows's grey and the halves, which the cubes lack.
        for c in [0xffc0_c0c0, 0xff80_8080, 0xff80_0000, 0xff00_8000, 0xff00_0080, 0xff80_8000, 0xff80_0080, 0xff00_8080] {
            if !v.contains(&c) {
                v.push(c);
            }
        }
    }
    if clear {
        v.truncate(255);
        v.push(0);
    }
    v
}

/// A palette of at most `n` colours for a picture (median cut).
pub fn made_palette(f: &Frame, n: usize, clear: bool) -> Vec<u32> {
    let n = n.clamp(2, 256) - clear as usize;
    // Counted to 5 bits a channel, with the sums of the true colours.
    let mut hist = alloc::vec![[0u64; 4]; 1 << 15];
    let mut row = alloc::vec![0u8; f.w as usize * 4];
    for y in 0..f.h {
        convert_row(f.row(y), f.pf, &f.pal, &mut row, BGRA32, &[], f.w as usize);
        for p in row.chunks_exact(4).filter(|p| p[3] >= 128) {
            let e = &mut hist[(p[2] as usize >> 3) << 10 | (p[1] as usize >> 3) << 5 | p[0] as usize >> 3];
            e[0] += 1;
            e[1] += p[2] as u64;
            e[2] += p[1] as u64;
            e[3] += p[0] as u64;
        }
    }
    let all: Vec<(usize, [u64; 4])> = hist.into_iter().enumerate().filter(|e| e.1[0] > 0).collect();
    let mut boxes = alloc::vec![all];
    let chan = |i: usize, c: usize| i >> (10 - c * 5) & 31;
    while boxes.len() < n {
        // The widest box, by its longest side.
        let side = |b: &Vec<(usize, [u64; 4])>| {
            (0..3)
                .map(|c| {
                    let it = || b.iter().map(|e| chan(e.0, c));
                    (it().max().unwrap_or(0) - it().min().unwrap_or(0), c)
                })
                .max()
                .unwrap_or((0, 0))
        };
        let Some((i, (len, c))) = boxes.iter().enumerate().map(|(i, b)| (i, side(b))).max_by_key(|e| e.1.0) else { break };
        if len == 0 {
            break;
        }
        let mut b = boxes.swap_remove(i);
        b.sort_by_key(|e| chan(e.0, c));
        let half: u64 = b.iter().map(|e| e.1[0]).sum::<u64>() / 2;
        let mut sum = 0;
        let mut cut = b.iter().position(|e| {
            sum += e.1[0];
            sum >= half
        });
        cut = cut.map(|k| (k + 1).min(b.len() - 1));
        let t = b.split_off(cut.unwrap_or(1).max(1));
        boxes.push(b);
        boxes.push(t);
    }
    let mut v: Vec<u32> = boxes
        .iter()
        .filter_map(|b| {
            let s = b.iter().fold([0u64; 4], |a, e| [a[0] + e.1[0], a[1] + e.1[1], a[2] + e.1[2], a[3] + e.1[3]]);
            (s[0] > 0).then(|| 0xff00_0000 | ((s[1] / s[0]) as u32) << 16 | ((s[2] / s[0]) as u32) << 8 | (s[3] / s[0]) as u32)
        })
        .collect();
    if clear || v.is_empty() {
        v.push(0);
    }
    v
}
