//! Lines with a width: the shape they cover.

use alloc::boxed::Box;
use alloc::vec::Vec;

use crate::geom::{Figure, Matrix, P, Path};
use crate::sqrt;

/// LineCap (and DashCap).
#[derive(Clone, Debug, Default)]
pub enum Cap {
    #[default]
    Flat,
    Square,
    Round,
    Triangle,
    /// 0x11 square, 0x12 round, 0x13 diamond, 0x14 arrow.
    Anchor(u32),
    Custom(Box<Custom>),
}

/// A cap of the program's: its y axis goes out of the line's end; the
/// pen's width is 1.
#[derive(Clone, Debug, Default)]
pub struct Custom {
    pub fill: Path,
    pub stroke: Path,
    pub inset: f64,
    pub scale: f64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Join {
    #[default]
    Miter,
    Bevel,
    Round,
}

#[derive(Clone, Debug)]
pub struct Style {
    pub width: f64,
    pub start: Cap,
    pub end: Cap,
    pub dash_cap: Cap,
    pub join: Join,
    pub miter: f64,
    /// Lengths on and off in widths (empty: solid).
    pub dash: Vec<f64>,
    pub dash_offset: f64,
    /// Pairs of 0..1 across the width (empty: all of it).
    pub compound: Vec<f64>,
}

impl Default for Style {
    fn default() -> Style {
        Style { width: 1.0, start: Cap::Flat, end: Cap::Flat, dash_cap: Cap::Flat, join: Join::Miter, miter: 10.0, dash: Vec::new(), dash_offset: 0.0, compound: Vec::new() }
    }
}

fn sub(a: P, b: P) -> P {
    (a.0 - b.0, a.1 - b.1)
}
fn along(a: P, d: P, k: f64) -> P {
    (a.0 + d.0 * k, a.1 + d.1 * k)
}
fn len(a: P) -> f64 {
    sqrt(a.0 * a.0 + a.1 * a.1)
}

/// The figures that filled by winding are the lines of `f`; round parts
/// at most `flat` off.
pub fn widen(f: &[Figure], s: &Style, flat: f64) -> Vec<Figure> {
    let mut out = Vec::new();
    for f in f {
        let mut pts: Vec<P> = Vec::with_capacity(f.pts.len() + 1);
        for &p in &f.pts {
            if pts.last().is_none_or(|&l| len(sub(l, p)) > 1e-9) {
                pts.push(p);
            }
        }
        let mut closed = f.closed;
        while closed && pts.len() > 1 && len(sub(pts[0], pts[pts.len() - 1])) < 1e-9 {
            pts.pop();
        }
        if pts.len() < 3 && closed {
            // There and back.
            closed = false;
        }
        if pts.len() < 2 {
            continue;
        }
        if s.dash.iter().sum::<f64>() * s.width <= 1e-6 {
            one(&pts, closed, &s.start, &s.end, s, flat, &mut out);
            continue;
        }
        if closed {
            pts.push(pts[0]);
        }
        let parts = dashes(&pts, s);
        let n = parts.len();
        for (i, p) in parts.iter().enumerate() {
            let a = if i == 0 && !f.closed { &s.start } else { &s.dash_cap };
            let b = if i + 1 == n && !f.closed { &s.end } else { &s.dash_cap };
            one(p, false, a, b, s, flat, &mut out);
        }
    }
    out
}

/// The parts of a line its dashes show.
pub fn dashes(pts: &[P], s: &Style) -> Vec<Vec<P>> {
    let pat: Vec<f64> = s.dash.iter().map(|d| (d * s.width).max(0.0)).collect();
    let pat = if pat.len() % 2 == 1 { [pat.clone(), pat].concat() } else { pat };
    let total: f64 = pat.iter().sum();
    let mut at = libm::fmod(s.dash_offset * s.width, total);
    if at < 0.0 {
        at += total;
    }
    let mut i = 0;
    while at >= pat[i] && at > 0.0 {
        at -= pat[i];
        i = (i + 1) % pat.len();
    }
    let mut left = pat[i] - at;
    let mut out: Vec<Vec<P>> = Vec::new();
    let mut cur: Vec<P> = if i % 2 == 0 { alloc::vec![pts[0]] } else { Vec::new() };
    for w in pts.windows(2) {
        let d = sub(w[1], w[0]);
        let l = len(d);
        // (Dashes too small to see: the whole line.)
        if l / total > 100_000.0 {
            return alloc::vec![pts.to_vec()];
        }
        let mut done = 0.0;
        while l - done > left {
            done += left;
            let p = along(w[0], d, done / l);
            if i % 2 == 0 {
                cur.push(p);
                out.push(core::mem::take(&mut cur));
            } else {
                cur = alloc::vec![p];
            }
            i = (i + 1) % pat.len();
            left = pat[i];
        }
        left -= l - done;
        if i % 2 == 0 {
            cur.push(w[1]);
        }
    }
    if cur.len() > 1 {
        out.push(cur);
    }
    out
}

fn one(pts: &[P], closed: bool, start: &Cap, end: &Cap, s: &Style, flat: f64, out: &mut Vec<Figure>) {
    let hw = s.width / 2.0;
    let mut pts = pts.to_vec();
    if !closed {
        for (cap, first) in [(start, true), (end, false)] {
            let by = match cap {
                Cap::Anchor(0x14) => s.width * 1.5,
                Cap::Custom(c) => c.inset * c.scale * s.width,
                _ => continue,
            };
            let n = pts.len();
            let (a, b) = if first { (0, 1) } else { (n - 1, n - 2) };
            let d = sub(pts[a], pts[b]);
            let l = len(d);
            if l < 1e-9 {
                continue;
            }
            let d = (d.0 / l, d.1 / l);
            // The cap stands at the line's own end.
            cap_shape(cap, pts[a], d, s.width, flat, out);
            pts[a] = along(pts[a], d, -by.min(l - 1e-6));
        }
        for (cap, p, q) in [(start, pts[0], pts[1]), (end, pts[pts.len() - 1], pts[pts.len() - 2])] {
            if let Cap::Anchor(k) = cap
                && *k != 0x14
            {
                let d = sub(p, q);
                let l = len(d).max(1e-9);
                cap_shape(cap, p, (d.0 / l, d.1 / l), s.width, flat, out);
            }
        }
    }
    let whole = [0.0, 1.0];
    let pairs = if s.compound.len() >= 2 { &s.compound[..] } else { &whole[..] };
    let full = pairs.len() == 2 && pairs[0] <= 0.0 && pairs[1] >= 1.0;
    for c in pairs.chunks_exact(2) {
        let (o0, o1) = ((c[0] - 0.5) * s.width, (c[1] - 0.5) * s.width);
        let a = side(&pts, closed, o1, s, flat);
        let mut b = side(&pts, closed, o0, s, flat);
        b.reverse();
        if closed {
            out.push(Figure { pts: a, closed: true });
            out.push(Figure { pts: b, closed: true });
            continue;
        }
        let n = pts.len();
        let mut v = a;
        if full {
            cap_edge(end, pts[n - 1], pts[n - 2], hw, flat, &mut v);
        }
        v.extend(b);
        if full {
            cap_edge(start, pts[0], pts[1], hw, flat, &mut v);
        }
        out.push(Figure { pts: v, closed: true });
    }
}

/// Points on the arc round `c` from `c + a`, turning by `by` radians;
/// neither end's.
fn turn(c: P, a: P, by: f64, flat: f64, v: &mut Vec<P>) {
    let r = len(a);
    let step = 2.0 * libm::acos((1.0 - flat / r.max(1e-9)).clamp(0.0, 0.999));
    let n = (crate::ceil(by.abs() / step) as usize).clamp(1, 128);
    for i in 1..n {
        let (s, k) = (libm::sin(by * i as f64 / n as f64), libm::cos(by * i as f64 / n as f64));
        v.push((c.0 + a.0 * k - a.1 * s, c.1 + a.0 * s + a.1 * k));
    }
}

/// The line `off` to the side of `pts` (positive: to the left going
/// along, as seen).
fn side(pts: &[P], closed: bool, off: f64, s: &Style, flat: f64) -> Vec<P> {
    let n = pts.len();
    let segs = if closed { n } else { n - 1 };
    let dir = |i: usize| {
        let d = sub(pts[(i + 1) % n], pts[i]);
        let l = len(d);
        (d.0 / l, d.1 / l)
    };
    let normal = |d: P| (d.1 * off, -d.0 * off);
    let mut v = Vec::new();
    if !closed {
        v.push(along(pts[0], normal(dir(0)), 1.0));
    }
    for j in if closed { 0..segs } else { 1..segs } {
        let (d0, d1) = (dir((j + segs - 1) % segs), dir(j));
        let p = pts[j];
        let (n0, n1) = (normal(d0), normal(d1));
        let cross = d0.0 * d1.1 - d0.1 * d1.0;
        let dot = d0.0 * d1.0 + d0.1 * d1.1;
        let (a, b) = (along(p, n0, 1.0), along(p, n1, 1.0));
        if cross.abs() < 1e-9 && dot > 0.0 {
            v.push(a);
            continue;
        }
        if cross * off < 0.0 {
            // On the inside the sides meet, if they are long enough to.
            let back = (off * cross / (1.0 + dot).max(1e-9)).abs();
            let l = |i: usize| len(sub(pts[(i + 1) % n], pts[i % n]));
            if back <= l((j + segs - 1) % segs) && back <= l(j) {
                let k = 1.0 / (1.0 + dot);
                v.push((p.0 + (n0.0 + n1.0) * k, p.1 + (n0.1 + n1.1) * k));
                continue;
            }
            v.extend_from_slice(&[a, p, b]);
            continue;
        }
        v.push(a);
        match s.join {
            Join::Miter => {
                // One over the cosine of half the turn.
                let ratio = sqrt(2.0 / (1.0 + dot).max(1e-9));
                if ratio <= s.miter.max(1.0) {
                    let k = 1.0 / (1.0 + dot);
                    v.push((p.0 + (n0.0 + n1.0) * k, p.1 + (n0.1 + n1.1) * k));
                }
            }
            Join::Round => turn(p, n0, libm::atan2(cross, dot), flat, &mut v),
            Join::Bevel => {}
        }
        v.push(b);
    }
    if !closed {
        v.push(along(pts[n - 1], normal(dir(segs - 1)), 1.0));
    }
    v
}

/// The edge of a cap that is part of the line, from its one corner to the
/// other (neither's point).
fn cap_edge(cap: &Cap, p: P, from: P, hw: f64, flat: f64, v: &mut Vec<P>) {
    let d = sub(p, from);
    let l = len(d).max(1e-9);
    let d = (d.0 / l * hw, d.1 / l * hw);
    let n = (d.1, -d.0);
    match cap {
        Cap::Square => v.extend_from_slice(&[(p.0 + n.0 + d.0, p.1 + n.1 + d.1), (p.0 - n.0 + d.0, p.1 - n.1 + d.1)]),
        Cap::Triangle => v.push(along(p, d, 1.0)),
        Cap::Round => turn(p, n, core::f64::consts::PI, flat, v),
        _ => {}
    }
}

/// A cap's own shape; `d`: out of the line, length 1.
fn cap_shape(cap: &Cap, p: P, d: P, w: f64, flat: f64, out: &mut Vec<Figure>) {
    let n = (d.1, -d.0);
    let at = |x: f64, y: f64| (p.0 + (d.0 * y - n.0 * x) * w, p.1 + (d.1 * y - n.1 * x) * w);
    match cap {
        Cap::Anchor(k) => {
            let h = core::f64::consts::FRAC_1_SQRT_2;
            let pts = match k {
                0x11 => alloc::vec![at(-h, -h), at(-h, h), at(h, h), at(h, -h)],
                0x12 => {
                    let mut v = alloc::vec![at(1.0, 0.0)];
                    let a = sub(v[0], p);
                    turn(p, a, 2.0 * core::f64::consts::PI, flat, &mut v);
                    v
                }
                0x13 => alloc::vec![at(-1.0, 0.0), at(0.0, 1.0), at(1.0, 0.0), at(0.0, -1.0)],
                _ => alloc::vec![at(0.0, 0.0), at(1.0, -1.732), at(-1.0, -1.732)],
            };
            out.push(right_way(Figure { pts, closed: true }));
        }
        Cap::Custom(c) => {
            let k = c.scale;
            let m = Matrix([-n.0 * w * k, -n.1 * w * k, d.0 * w * k, d.1 * w * k, p.0, p.1]);
            out.extend(c.fill.flatten(&m, flat).into_iter().map(right_way));
            let s = Style { width: w, ..Default::default() };
            out.extend(widen(&c.stroke.flatten(&m, flat), &s, flat));
        }
        _ => {}
    }
}

/// Turned the way lines are, so that winding adds up.
fn right_way(mut f: Figure) -> Figure {
    let n = f.pts.len();
    let area: f64 = (0..n).map(|i| (f.pts[i], f.pts[(i + 1) % n])).map(|(a, b)| a.0 * b.1 - b.0 * a.1).sum();
    if area < 0.0 {
        f.pts.reverse();
    }
    f
}
