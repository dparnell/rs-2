//! Picture files out.

use alloc::vec::Vec;

use crate::Frame;
use crate::codec::Kind;
use crate::format::*;
use crate::{ops, png};

/// The format nearest to `pf` a file of this kind has.
pub fn file_format(k: Kind, pf: Pf) -> Pf {
    match k {
        Kind::Png => png::file_format(pf),
        Kind::Gif => INDEXED8,
        Kind::Jpeg => if pf == GRAY8 { GRAY8 } else { BGR24 },
        _ => match pf {
            INDEXED1 | INDEXED4 | INDEXED8 | BGR24 => pf,
            BGR32 | BGRA32 if k == Kind::Bmp => pf,
            BLACK_WHITE => INDEXED1,
            GRAY2 | GRAY4 | INDEXED2 => INDEXED4,
            GRAY8 => INDEXED8,
            _ => BGR24,
        },
    }
}

/// A file of one picture (any format: converted as need be).
pub fn encode(k: Kind, f: &Frame, quality: u8) -> Option<Vec<u8>> {
    let pf = file_format(k, f.pf);
    let mut made = None;
    let f = if pf != f.pf {
        let pal = match pf {
            INDEXED1 => alloc::vec![0xff00_0000, 0xffff_ffff],
            INDEXED4 => if f.pal.is_empty() { ops::fixed_palette(ops::GRAY16_PALETTE, false) } else { f.pal.clone() },
            INDEXED8 if matches!(f.pf, GRAY8 | GRAY4 | GRAY2 | BLACK_WHITE) => ops::fixed_palette(ops::GRAY256_PALETTE, false),
            INDEXED8 if f.pf.indexed() => f.pal.clone(),
            INDEXED8 => ops::made_palette(f, 256, false),
            _ => Vec::new(),
        };
        &*made.insert(f.to(pf, &pal)?)
    } else {
        f
    };
    if k == Kind::Png {
        return Some(png::encode(f));
    }
    if k == Kind::Bmp && pf.bpp() == 32 {
        return Some(bmp32(f));
    }
    let grey;
    let f = if f.pf == GRAY8 {
        grey = f.to(INDEXED8, &ops::fixed_palette(ops::GRAY256_PALETTE, false))?;
        &grey
    } else {
        f
    };
    let mut i = mmimage::Image::new(f.w, f.h, f.pf.bpp() as u8);
    i.palette = f.pal.iter().map(|c| [(c >> 16) as u8, (c >> 8) as u8, *c as u8]).collect();
    i.data.copy_from_slice(&f.data);
    let mut v = match k {
        Kind::Bmp => mmimage::bmp::encode(&i, mmimage::bmp::Kind::Win3),
        Kind::Gif => mmimage::gif::encode(&i),
        Kind::Jpeg => mmimage::jpeg::encode(&i, quality),
        Kind::Tiff => mmimage::tiff::encode(&i, false, false),
        _ => return None,
    };
    if k == Kind::Bmp {
        dpi(&mut v, f);
    }
    Some(v)
}

fn dpi(v: &mut [u8], f: &Frame) {
    let m = |d: f64| ((d / 0.0254 + 0.5) as u32).to_le_bytes();
    if v.len() >= 54 {
        v[38..42].copy_from_slice(&m(f.dpi.0));
        v[42..46].copy_from_slice(&m(f.dpi.1));
    }
}

fn bmp32(f: &Frame) -> Vec<u8> {
    let n = f.data.len() as u32;
    let mut v = b"BM".to_vec();
    for x in [54 + n, 0, 54, 40, f.w, f.h, 1 | 32 << 16, 0, n, 0, 0, 0, 0] {
        v.extend_from_slice(&x.to_le_bytes());
    }
    dpi(&mut v, f);
    for y in (0..f.h).rev() {
        v.extend_from_slice(f.row(y));
    }
    v
}
