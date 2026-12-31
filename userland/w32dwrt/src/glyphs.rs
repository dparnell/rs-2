//! IDWriteGlyphRunAnalysis: a run of glyphs drawn into an alpha texture.

use alloc::vec::Vec;

use gpi::math::{ceil, floor};
use gpi::ttf::{Coverage, Op};

use crate::com::*;
use crate::face::{self, BOLDER, SLANT};
use crate::vtbl;

/// DWRITE_GLYPH_RUN.
#[repr(C)]
pub struct Run {
    face: usize,
    em: f32,
    n: u32,
    glyphs: *const u16,
    advances: *const f32,
    offsets: *const [f32; 2],
    sideways: i32,
    bidi: u32,
}

/// The texture (DWRITE_TEXTURE_ALIASED_1x1 or CLEARTYPE_3x1), where it
/// lies and its pels.
pub struct Analysis {
    /// 0: one byte a pel, 1: three (red, green, blue).
    kind: u32,
    left: i32,
    top: i32,
    w: i32,
    h: i32,
    pels: Vec<u8>,
}

/// The run's figures in pels, y downwards.
fn figures(run: &Run, ppd: f64, m: [f64; 6], x: f64, y: f64) -> Result<(Vec<Op>, f64), u32> {
    let f = face::of(run.face).ok_or(E_INVALIDARG)?;
    let d = &f.data;
    let s = run.em as f64 / d.m.units as f64;
    let slant = if f.sim & 2 != 0 { SLANT } else { 0.0 };
    let rtl = run.bidi & 1 != 0;
    let (mut v, mut pen) = (Vec::new(), 0.0f64);
    for i in 0..run.n as usize {
        let g = unsafe { run.glyphs.add(i).read_unaligned() };
        let a = if run.advances.is_null() { d.advance(g) as f64 * s } else { unsafe { run.advances.add(i).read_unaligned() as f64 } };
        let o = if run.offsets.is_null() { [0.0; 2] } else { unsafe { run.offsets.add(i).read_unaligned() } };
        let x0 = if rtl { pen - a - o[0] as f64 } else { pen + o[0] as f64 };
        pen += if rtl { -a } else { a };
        let t = |p: (f64, f64)| {
            let (gx, gy) = (x + x0 + (p.0 + slant * p.1) * s, y - o[1] as f64 - p.1 * s);
            ((gx * m[0] + gy * m[2] + m[4]) * ppd, (gx * m[1] + gy * m[3] + m[5]) * ppd)
        };
        v.extend(d.outline(g).into_iter().map(|op| match op {
            Op::M(p) => Op::M(t(p)),
            Op::L(p) => Op::L(t(p)),
            Op::Q(a, p) => Op::Q(t(a), t(p)),
            Op::C(a, b, p) => Op::C(t(a), t(b), t(p)),
        }));
    }
    let bolder = if f.sim & 1 != 0 { run.em as f64 * ppd * BOLDER } else { 0.0 };
    Ok((v, bolder))
}

pub unsafe fn analyse(run: *const Run, ppd: f32, m: *const [f32; 6], mode: u32, aa: u32, x: f32, y: f32) -> Result<usize, u32> {
    if run.is_null() {
        return Err(E_INVALIDARG);
    }
    let m = if m.is_null() { [1.0, 0.0, 0.0, 1.0, 0.0, 0.0] } else { unsafe { m.read_unaligned() }.map(|v| v as f64) };
    let (ops, bolder) = figures(unsafe { &*run }, ppd as f64, m, x as f64, y as f64)?;
    // ALIASED, or DWRITE_TEXT_ANTIALIAS_MODE_GRAYSCALE: a byte a pel.
    let kind = (mode != 1 && aa != 1) as u32;
    let mut a = Analysis { kind, left: 0, top: 0, w: 0, h: 0, pels: Vec::new() };
    let mut b: Option<[f64; 4]> = None;
    for p in ops.iter().flat_map(|o| match *o {
        Op::M(p) | Op::L(p) => [p, p, p],
        Op::Q(a, p) => [a, p, p],
        Op::C(a, c, p) => [a, c, p],
    }) {
        let r = b.get_or_insert([p.0, p.1, p.0, p.1]);
        *r = [r[0].min(p.0), r[1].min(p.1), r[2].max(p.0), r[3].max(p.1)];
    }
    if let Some([l, t, r, bot]) = b {
        // ClearType's filter reaches a pel to each side.
        let edge = kind as i32;
        a.left = floor(l) as i32 - edge;
        a.top = floor(t) as i32;
        a.w = ceil(r + bolder) as i32 + edge - a.left;
        a.h = ceil(bot) as i32 - a.top;
        if a.w > 8192 || a.h > 8192 {
            return Err(E_INVALIDARG);
        }
        a.pels = draw(&ops, &a, bolder, mode == 1);
    }
    Ok(make(&vtbl::ANALYSIS, a))
}

fn draw(ops: &[Op], a: &Analysis, bolder: f64, hard: bool) -> Vec<u8> {
    let k = if a.kind == 1 { 3 } else { 1 };
    let (w, h) = (a.w as usize * k, a.h as usize);
    let cover = |dx: f64| {
        let mut c = Coverage::new(w, h);
        let t = |p: (f64, f64)| ((p.0 + dx - a.left as f64) * k as f64, p.1 - a.top as f64);
        let (mut at, mut start) = ((0.0, 0.0), (0.0, 0.0));
        for op in ops {
            match *op {
                Op::M(p) => {
                    c.line(at, start);
                    at = t(p);
                    start = at;
                }
                Op::L(p) => {
                    c.line(at, t(p));
                    at = t(p);
                }
                Op::Q(q, p) => {
                    c.quad(at, t(q), t(p));
                    at = t(p);
                }
                Op::C(q, r, p) => {
                    c.cubic(at, t(q), t(r), t(p));
                    at = t(p);
                }
            }
        }
        c.line(at, start);
        c.linear()
    };
    let mut v = cover(0.0);
    if bolder > 0.0 {
        // Bold: the glyph again, a little to the right (and between).
        for dx in [bolder / 2.0, bolder] {
            v.iter_mut().zip(cover(dx)).for_each(|(a, b)| *a = (*a).max(b));
        }
    }
    if hard {
        v.iter_mut().for_each(|c| *c = if *c >= 128 { 255 } else { 0 });
    } else if k == 3 {
        // Each third of a pel over its neighbours: 1 2 3 2 1, of nine.
        for row in v.chunks_exact_mut(w) {
            let r = row.to_vec();
            let g = |i: usize, d: isize| r.get(i.wrapping_add_signed(d)).copied().unwrap_or(0) as u32;
            for (i, c) in row.iter_mut().enumerate() {
                *c = ((g(i, -2) + 2 * g(i, -1) + 3 * g(i, 0) + 2 * g(i, 1) + g(i, 2)) / 9) as u8;
            }
        }
    }
    v
}

pub(crate) unsafe extern "C" fn analysis_GetAlphaTextureBounds(this: &Obj<Analysis>, kind: u32, r: *mut [i32; 4]) -> u32 {
    let a = &this.v;
    put(r, if kind == a.kind { [a.left, a.top, a.left + a.w, a.top + a.h] } else { [0; 4] });
    S_OK
}

pub(crate) unsafe extern "C" fn analysis_CreateAlphaTexture(this: &Obj<Analysis>, kind: u32, r: *const [i32; 4], buf: *mut u8, size: u32) -> u32 {
    let a = &this.v;
    if r.is_null() || buf.is_null() {
        return E_INVALIDARG;
    }
    if kind != a.kind {
        return 0x8898_5009; // DWRITE_E_UNSUPPORTEDOPERATION: made for the other texture type
    }
    let [l, t, rr, b] = unsafe { r.read_unaligned() };
    let k = if kind == 1 { 3 } else { 1 };
    let (w, h) = ((rr - l).max(0) as usize, (b - t).max(0) as usize);
    let Some(n) = w.checked_mul(h).and_then(|n| n.checked_mul(k)) else { return E_INVALIDARG };
    if n > size as usize {
        return crate::INSUFFICIENT_BUFFER;
    }
    let o = unsafe { core::slice::from_raw_parts_mut(buf, n) };
    o.fill(0);
    for y in t.max(a.top)..b.min(a.top + a.h) {
        let (x0, x1) = (l.max(a.left), rr.min(a.left + a.w));
        if x0 >= x1 {
            break;
        }
        let from = ((y - a.top) as usize * a.w as usize + (x0 - a.left) as usize) * k;
        let to = ((y - t) as usize * w + (x0 - l) as usize) * k;
        let len = (x1 - x0) as usize * k;
        o[to..to + len].copy_from_slice(&a.pels[from..from + len]);
    }
    S_OK
}

/// The parameters' gamma, contrast and ClearType level.
pub(crate) unsafe extern "C" fn analysis_GetAlphaBlendParams(_this: usize, _params: usize, gamma: *mut f32, contrast: *mut f32, level: *mut f32) -> u32 {
    let p = crate::objects::Params::default();
    put(gamma, p.gamma);
    put(contrast, p.contrast);
    put(level, p.level);
    S_OK
}
