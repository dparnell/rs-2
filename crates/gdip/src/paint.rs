//! Brushes: the colour at a pixel.

use alloc::rc::Rc;
use alloc::vec::Vec;

use crate::blend::mul;
use crate::floor;
use crate::geom::{Matrix, P, R};

/// A picture, premultiplied.
#[derive(Debug, Default, Clone)]
pub struct Pix {
    pub w: i32,
    pub h: i32,
    pub data: Vec<u32>,
}

/// WrapMode.
pub const TILE: u32 = 0;
pub const FLIP_X: u32 = 1;
pub const FLIP_Y: u32 = 2;
pub const CLAMP: u32 = 4;

impl Pix {
    /// The pixel there, the picture's part `r` repeated as `wrap` says.
    fn at(&self, r: &(i32, i32, i32, i32), wrap: u32, outside: u32, x: i32, y: i32) -> u32 {
        let (x0, y0, w, h) = *r;
        let (mut u, mut v) = (x - x0, y - y0);
        if u < 0 || v < 0 || u >= w || v >= h {
            if wrap == CLAMP {
                return outside;
            }
            let odd = (u.div_euclid(w) & 1 == 1, v.div_euclid(h) & 1 == 1);
            (u, v) = (u.rem_euclid(w), v.rem_euclid(h));
            if odd.0 && wrap & FLIP_X != 0 {
                u = w - 1 - u;
            }
            if odd.1 && wrap & FLIP_Y != 0 {
                v = h - 1 - v;
            }
        }
        self.data.get(((y0 + v) as usize) * self.w as usize + (x0 + u) as usize).copied().unwrap_or(0)
    }

    /// Half as large, each pixel the mean of four.
    pub fn halved(&self) -> Pix {
        let (w, h) = ((self.w / 2).max(1), (self.h / 2).max(1));
        let mut data = Vec::with_capacity((w * h) as usize);
        for y in 0..h {
            for x in 0..w {
                let p = |dx: i32, dy: i32| self.data[((y * 2 + dy).min(self.h - 1) * self.w + (x * 2 + dx).min(self.w - 1)) as usize];
                let q = [p(0, 0), p(1, 0), p(0, 1), p(1, 1)];
                let f = |s: u32| (q.iter().map(|c| c >> s & 255).sum::<u32>() + 2) / 4 << s;
                data.push(f(24) | f(16) | f(8) | f(0));
            }
        }
        Pix { w, h, data }
    }
}

/// How a picture's pixels are mixed.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Mix {
    Nearest,
    Linear,
    Cubic,
}

pub enum Paint {
    /// Premultiplied.
    Solid(u32),
    Hatch { bits: [u8; 8], fg: u32, bg: u32, org: (i32, i32) },
    /// `to`: a pixel's middle to the picture's pixels, of which number n
    /// is n..n + 1. (`inside`: not a tile's repetition but what lies
    /// within the picture only, its edges not mixed with nothing.)
    Image { pix: Rc<Pix>, part: (i32, i32, i32, i32), wrap: u32, outside: u32, to: Matrix, mix: Mix, inside: bool },
    /// How far along: a * x + b * y + c, then the colours.
    Line { k: [f64; 3], flip: bool, colors: Vec<u32> },
    /// From the edge (0) to the middle (the last colour).
    Star { to: Matrix, middle: P, edge: Vec<P>, edge_colors: Vec<[f32; 4]>, middle_color: [f32; 4], blend: Vec<f32>, colors: Option<Vec<u32>>, wrap: u32, tile: R },
}

pub const STEPS: usize = 1024;

/// A colour's channels: A, R, G, B.
pub fn channels(c: u32) -> [f32; 4] {
    [(c >> 24) as f32, (c >> 16 & 255) as f32, (c >> 8 & 255) as f32, (c & 255) as f32]
}

pub fn between(a: [f32; 4], b: [f32; 4], t: f32) -> u32 {
    let f = |i: usize| (a[i] + (b[i] - a[i]) * t + 0.5) as u32;
    f(0) << 24 | f(1) << 16 | f(2) << 8 | f(3)
}

/// What a list of positions (rising, 0 to 1) has at `t`: the index before
/// it and how far on.
fn spot(pos: &[f32], t: f32) -> (usize, f32) {
    let n = pos.len();
    if n < 2 || t <= pos[0] {
        return (0, 0.0);
    }
    for i in 1..n {
        if t <= pos[i] {
            let d = pos[i] - pos[i - 1];
            return (i - 1, if d > 0.0 { (t - pos[i - 1]) / d } else { 1.0 });
        }
    }
    (n - 2, 1.0)
}

/// `STEPS` blend factors, from a Blend's.
pub fn factors(factor: &[f32], pos: &[f32]) -> Vec<f32> {
    (0..STEPS)
        .map(|i| {
            let t = i as f32 / (STEPS - 1) as f32;
            if factor.len() < 2 || factor.len() != pos.len() {
                return t;
            }
            let (j, k) = spot(pos, t);
            factor[j] + (factor[j + 1] - factor[j]) * k
        })
        .collect()
}

/// `STEPS` colours (premultiplied) from a ColorBlend's.
pub fn ramp(colors: &[u32], pos: &[f32]) -> Vec<u32> {
    (0..STEPS)
        .map(|i| {
            let (j, k) = spot(pos, i as f32 / (STEPS - 1) as f32);
            let a = colors.get(j).copied().unwrap_or(0);
            mul(between(channels(a), channels(colors.get(j + 1).copied().unwrap_or(a)), k))
        })
        .collect()
}

/// `STEPS` colours (premultiplied) from one to another.
pub fn blended(a: u32, b: u32, factors: &[f32]) -> Vec<u32> {
    factors.iter().map(|&f| mul(between(channels(a), channels(b), f.clamp(0.0, 1.0)))).collect()
}

/// Two channels at a time (premultiplied colours mixed).
fn lerp(a: u32, b: u32, k: u32) -> u32 {
    let (lo, hi) = ((a & 0xff00ff, b & 0xff00ff), (a >> 8 & 0xff00ff, b >> 8 & 0xff00ff));
    let f = |p: (u32, u32)| ((p.0 * (256 - k) + p.1 * k + 0x800080) >> 8) & 0xff00ff;
    f(lo) | f(hi) << 8
}

impl Paint {
    /// The colours of pixels x0.. of row y.
    pub fn row(&self, y: i32, x0: i32, out: &mut [u32]) {
        let (mx, my) = (x0 as f64 + 0.5, y as f64 + 0.5);
        match self {
            Paint::Solid(c) => out.fill(*c),
            Paint::Hatch { bits, fg, bg, org } => {
                let b = bits[((y - org.1) & 7) as usize];
                for (i, o) in out.iter_mut().enumerate() {
                    *o = if b & 0x80 >> ((x0 + i as i32 - org.0) & 7) != 0 { *fg } else { *bg };
                }
            }
            Paint::Image { pix, part, wrap, outside, to, mix, inside } => {
                if part.2 <= 0 || part.3 <= 0 {
                    return out.fill(0);
                }
                let (mut p, d) = (to.at((mx, my)), (to.0[0], to.0[1]));
                // Straight across, pixel for pixel: no need to mix.
                let whole = |v: f64| (v - floor(v) - 0.5).abs() < 1e-3;
                let mix = if d == (1.0, 0.0) && whole(p.0) && whole(p.1) { Mix::Nearest } else { *mix };
                let get = |x: i32, y: i32| {
                    if *inside { pix.at(part, *wrap, 0, x.clamp(part.0, part.0 + part.2 - 1), y.clamp(part.1, part.1 + part.3 - 1)) } else { pix.at(part, *wrap, *outside, x, y) }
                };
                for o in out {
                    *o = match mix {
                        Mix::Nearest => get(floor(p.0 + 1e-6) as i32, floor(p.1 + 1e-6) as i32),
                        Mix::Linear => {
                            let (u, v) = (p.0 - 0.5, p.1 - 0.5);
                            let (x, y) = (floor(u), floor(v));
                            let (fx, fy) = (((u - x) * 256.0) as u32, ((v - y) * 256.0) as u32);
                            let (x, y) = (x as i32, y as i32);
                            lerp(lerp(get(x, y), get(x + 1, y), fx), lerp(get(x, y + 1), get(x + 1, y + 1), fx), fy)
                        }
                        Mix::Cubic => {
                            let (u, v) = (p.0 - 0.5, p.1 - 0.5);
                            let (x, y) = (floor(u), floor(v));
                            let w = |t: f64| {
                                let t = t as f32;
                                let (a, t2, t3) = (-0.5f32, t * t, t * t * t);
                                [a * (t3 - 2.0 * t2 + t), (a + 2.0) * t3 - (a + 3.0) * t2 + 1.0, -(a + 2.0) * t3 + (2.0 * a + 3.0) * t2 - a * t, a * (t2 - t3)]
                            };
                            let (wx, wy) = (w(u - x), w(v - y));
                            let mut s = [0f32; 4];
                            for (j, &ky) in wy.iter().enumerate() {
                                for (i, &kx) in wx.iter().enumerate() {
                                    let c = channels(get(x as i32 + i as i32 - 1, y as i32 + j as i32 - 1));
                                    (0..4).for_each(|n| s[n] += c[n] * kx * ky);
                                }
                            }
                            let a = s[0].clamp(0.0, 255.0);
                            let f = |i: usize| (s[i].clamp(0.0, a) + 0.5) as u32;
                            f(0) << 24 | f(1) << 16 | f(2) << 8 | f(3)
                        }
                    };
                    p = (p.0 + d.0, p.1 + d.1);
                }
            }
            Paint::Line { k, flip, colors } => {
                let mut t = k[0] * mx + k[1] * my + k[2];
                for o in out {
                    let mut f = t - floor(t);
                    if *flip && (floor(t) as i64) & 1 == 1 {
                        f = 1.0 - f;
                    }
                    *o = colors[((f * (STEPS - 1) as f64 + 0.5) as usize).min(STEPS - 1)];
                    t += k[0];
                }
            }
            Paint::Star { to, middle, edge, edge_colors, middle_color, blend, colors, wrap, tile } => {
                let n = edge.len();
                for (i, o) in out.iter_mut().enumerate() {
                    let mut p = to.at((mx + i as f64, my));
                    if *wrap != CLAMP && tile.w > 0.0 && tile.h > 0.0 {
                        let (tx, ty) = (floor((p.0 - tile.x) / tile.w), floor((p.1 - tile.y) / tile.h));
                        p = (p.0 - tx * tile.w, p.1 - ty * tile.h);
                        if wrap & FLIP_X != 0 && tx as i64 & 1 == 1 {
                            p.0 = 2.0 * tile.x + tile.w - p.0;
                        }
                        if wrap & FLIP_Y != 0 && ty as i64 & 1 == 1 {
                            p.1 = 2.0 * tile.y + tile.h - p.1;
                        }
                    }
                    let q = (p.0 - middle.0, p.1 - middle.1);
                    *o = 0;
                    for j in 0..n {
                        let l = (j + 1) % n;
                        let a = (edge[j].0 - middle.0, edge[j].1 - middle.1);
                        let b = (edge[l].0 - middle.0, edge[l].1 - middle.1);
                        let det = a.0 * b.1 - a.1 * b.0;
                        if det.abs() < 1e-12 {
                            continue;
                        }
                        let (u, v) = ((q.0 * b.1 - q.1 * b.0) / det, (a.0 * q.1 - a.1 * q.0) / det);
                        if u < -1e-9 || v < -1e-9 {
                            continue;
                        }
                        let k = u + v;
                        if k > 1.0 + 1e-6 {
                            continue;
                        }
                        let at = (((1.0 - k) * (STEPS - 1) as f64 + 0.5) as usize).min(STEPS - 1);
                        *o = match colors {
                            Some(c) => c[at],
                            None => {
                                let (c, d) = (edge_colors[j], edge_colors[l]);
                                let t = if k > 1e-9 { (v / k) as f32 } else { 0.0 };
                                let e = [0, 1, 2, 3].map(|i| c[i] + (d[i] - c[i]) * t);
                                mul(between(e, *middle_color, blend[at].clamp(0.0, 1.0)))
                            }
                        };
                        break;
                    }
                }
            }
        }
    }
}

/// HatchStyle's patterns, a bit a pixel (the left one's the highest).
pub fn hatch(style: u32) -> Option<[u8; 8]> {
    // 05, 10, 20, 25, ... percent: the pixels of this order below it.
    const ORDER: [[u8; 8]; 8] = [
        [0, 32, 8, 40, 2, 34, 10, 42],
        [48, 16, 56, 24, 50, 18, 58, 26],
        [12, 44, 4, 36, 14, 46, 6, 38],
        [60, 28, 52, 20, 62, 30, 54, 22],
        [3, 35, 11, 43, 1, 33, 9, 41],
        [51, 19, 59, 27, 49, 17, 57, 25],
        [15, 47, 7, 39, 13, 45, 5, 37],
        [63, 31, 55, 23, 61, 29, 53, 21],
    ];
    let pct = |n: u8| {
        let mut b = [0u8; 8];
        for (y, r) in ORDER.iter().enumerate() {
            for (x, &o) in r.iter().enumerate() {
                if o < n {
                    b[y] |= 0x80 >> x;
                }
            }
        }
        b
    };
    Some(match style {
        0 => [0xff, 0, 0, 0, 0, 0, 0, 0],
        1 => [0x80; 8],
        2 => [0x80, 0x40, 0x20, 0x10, 0x08, 0x04, 0x02, 0x01],
        3 => [0x01, 0x02, 0x04, 0x08, 0x10, 0x20, 0x40, 0x80],
        4 => [0xff, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80, 0x80],
        5 => [0x81, 0x42, 0x24, 0x18, 0x18, 0x24, 0x42, 0x81],
        6..=17 => pct([2, 6, 12, 16, 19, 26, 32, 38, 45, 48, 51, 58][style as usize - 6]),
        // Light and dark diagonals, wide ones.
        18 => [0x88, 0x44, 0x22, 0x11, 0x88, 0x44, 0x22, 0x11],
        19 => [0x11, 0x22, 0x44, 0x88, 0x11, 0x22, 0x44, 0x88],
        20 => [0xcc, 0x66, 0x33, 0x99, 0xcc, 0x66, 0x33, 0x99],
        21 => [0x33, 0x66, 0xcc, 0x99, 0x33, 0x66, 0xcc, 0x99],
        22 => [0xc1, 0xe0, 0x70, 0x38, 0x1c, 0x0e, 0x07, 0x83],
        23 => [0x83, 0x07, 0x0e, 0x1c, 0x38, 0x70, 0xe0, 0xc1],
        24 => [0x88; 8],
        25 => [0xff, 0, 0, 0, 0xff, 0, 0, 0],
        26 => [0xaa; 8],
        27 => [0xff, 0, 0xff, 0, 0xff, 0, 0xff, 0],
        28 => [0xcc; 8],
        29 => [0xff, 0xff, 0, 0, 0xff, 0xff, 0, 0],
        30 => [0, 0, 0x88, 0x44, 0x22, 0x11, 0, 0],
        31 => [0, 0, 0x11, 0x22, 0x44, 0x88, 0, 0],
        32 => [0xf0, 0, 0, 0, 0x0f, 0, 0, 0],
        33 => [0x80, 0x80, 0x80, 0x80, 0x08, 0x08, 0x08, 0x08],
        34 => [0x80, 0x10, 0x02, 0x40, 0x08, 0x01, 0x20, 0x04],
        35 => [0xb1, 0x30, 0x03, 0x1b, 0xd8, 0xc0, 0x0c, 0x8d],
        36 => [0x81, 0x42, 0x24, 0x18, 0x81, 0x42, 0x24, 0x18],
        37 => [0, 0x18, 0x25, 0xc0, 0, 0x18, 0x25, 0xc0],
        38 => [0x01, 0x02, 0x04, 0x08, 0x18, 0x24, 0x42, 0x81],
        39 => [0xff, 0x80, 0x80, 0x80, 0xff, 0x08, 0x08, 0x08],
        40 => [0x88, 0x54, 0x22, 0x45, 0x88, 0x14, 0x22, 0x51],
        41 => [0xaa, 0x55, 0xaa, 0x55, 0xf0, 0xf0, 0xf0, 0xf0],
        42 => [0, 0x10, 0x08, 0x10, 0, 0x01, 0x80, 0x01],
        43 => [0xaa, 0, 0x80, 0, 0x80, 0, 0x80, 0],
        44 => [0x80, 0, 0x22, 0, 0x08, 0, 0x22, 0],
        45 => [0x03, 0x84, 0x48, 0x30, 0x0c, 0x02, 0x01, 0x01],
        46 => [0xff, 0x66, 0xff, 0x99, 0xff, 0x66, 0xff, 0x99],
        47 => [0x77, 0x89, 0x8f, 0x8f, 0x77, 0x98, 0xf8, 0xf8],
        48 => [0xff, 0x88, 0x88, 0x88, 0xff, 0x88, 0x88, 0x88],
        49 => [0x99, 0x66, 0x66, 0x99, 0x99, 0x66, 0x66, 0x99],
        50 => [0xf0, 0xf0, 0xf0, 0xf0, 0x0f, 0x0f, 0x0f, 0x0f],
        51 => [0x82, 0x44, 0x28, 0x10, 0x28, 0x44, 0x82, 0x01],
        52 => [0x10, 0x38, 0x7c, 0xfe, 0x7c, 0x38, 0x10, 0],
        _ => return None,
    })
}
