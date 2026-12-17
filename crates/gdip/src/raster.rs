//! Shapes to pixels.

use alloc::vec::Vec;

use crate::geom::Figure;
use crate::{ceil, floor};

/// Pixels x0..x1 by y0..y1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct Box {
    pub x0: i32,
    pub y0: i32,
    pub x1: i32,
    pub y1: i32,
}

impl Box {
    pub fn new(x0: i32, y0: i32, x1: i32, y1: i32) -> Box {
        Box { x0, y0, x1, y1 }
    }
    pub fn empty(&self) -> bool {
        self.x1 <= self.x0 || self.y1 <= self.y0
    }
    pub fn and(&self, o: &Box) -> Box {
        Box { x0: self.x0.max(o.x0), y0: self.y0.max(o.y0), x1: self.x1.min(o.x1), y1: self.y1.min(o.y1) }
    }
    /// The pixels some figures can touch, `by` more each way.
    pub fn around(f: &[Figure], by: f64) -> Box {
        match crate::geom::R::around(f.iter().flat_map(|f| f.pts.iter().copied())) {
            Some(r) => Box::new(floor(r.x - by) as i32, floor(r.y - by) as i32, (ceil(r.x + r.w + by) as i32).saturating_add(1), (ceil(r.y + r.h + by) as i32).saturating_add(1)),
            None => Box::default(),
        }
    }
}

struct Edge {
    y0: f64,
    y1: f64,
    x0: f64,
    slope: f64,
    dir: i32,
}

/// Fill figures (all taken as closed): for each row with something in it,
/// `out(y, x, coverage)`. Pixel i is i..i + 1, seen at its middle without
/// `smooth`.
pub fn fill(figures: &[Figure], winding: bool, smooth: bool, clip: Box, out: &mut dyn FnMut(i32, i32, &[u8])) {
    let mut edges = Vec::new();
    let (mut top, mut bottom) = (f64::MAX, f64::MIN);
    for f in figures {
        let n = f.pts.len();
        for i in 0..n {
            let (a, b) = (f.pts[i], f.pts[(i + 1) % n]);
            if a.1 == b.1 || !(a.0 + a.1 + b.0 + b.1).is_finite() {
                continue;
            }
            let (p, q, dir) = if a.1 < b.1 { (a, b, 1) } else { (b, a, -1) };
            edges.push(Edge { y0: p.1, y1: q.1, x0: p.0, slope: (q.0 - p.0) / (q.1 - p.1), dir });
            top = top.min(p.1);
            bottom = bottom.max(q.1);
        }
    }
    if edges.is_empty() || clip.empty() {
        return;
    }
    edges.sort_by(|a, b| a.y0.total_cmp(&b.y0));
    let y0 = (floor(top) as i32).max(clip.y0);
    let y1 = (ceil(bottom) as i32).min(clip.y1);
    let subs = if !smooth {
        1
    } else if y1 - y0 < 300 {
        16
    } else {
        8
    };
    let w = (clip.x1 - clip.x0) as usize;
    let mut acc = alloc::vec![0f32; w + 2];
    let mut cov = alloc::vec![0u8; w];
    let mut active: Vec<usize> = Vec::new();
    let mut next = 0;
    let mut hits: Vec<(f64, i32)> = Vec::new();
    let (cx0, width) = (clip.x0 as f64, w as f64);
    for y in y0..y1 {
        while next < edges.len() && edges[next].y0 < (y + 1) as f64 {
            active.push(next);
            next += 1;
        }
        active.retain(|&e| edges[e].y1 > y as f64);
        if active.is_empty() {
            continue;
        }
        let (mut lo, mut hi) = (w, 0usize);
        for k in 0..subs {
            let sy = y as f64 + (k as f64 + 0.5) / subs as f64;
            hits.clear();
            for &e in &active {
                let e = &edges[e];
                if e.y0 <= sy && sy < e.y1 {
                    hits.push((e.x0 + (sy - e.y0) * e.slope - cx0, e.dir));
                }
            }
            hits.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut wind = 0;
            for i in 0..hits.len().saturating_sub(1) {
                wind += hits[i].1;
                if if winding { wind == 0 } else { i & 1 == 1 } {
                    continue;
                }
                let (a, b) = (hits[i].0.clamp(0.0, width), hits[i + 1].0.clamp(0.0, width));
                if !smooth {
                    let (a, b) = (ceil(a - 0.5) as usize, ceil(b - 0.5) as usize);
                    if a < b {
                        (lo, hi) = (lo.min(a), hi.max(b));
                        acc[a] += 1.0;
                        acc[b] -= 1.0;
                    }
                } else if a < b {
                    let unit = 1.0 / subs as f32;
                    let mut edge = |x: f64, d: f32| {
                        let i = x as usize;
                        let part = (x - i as f64) as f32;
                        acc[i] += d * (1.0 - part);
                        acc[i + 1] += d * part;
                        i
                    };
                    let i = edge(a, unit);
                    let j = edge(b, -unit);
                    (lo, hi) = (lo.min(i), hi.max((j + 1).min(w)));
                }
            }
        }
        if lo < hi {
            let mut sum = 0f32;
            for i in lo..hi {
                sum += acc[i];
                cov[i] = (sum * 255.0 + 0.5).clamp(0.0, 255.0) as u8;
            }
            acc[lo..(hi + 2).min(w + 2)].fill(0.0);
            out(y, clip.x0 + lo as i32, &cov[lo..hi]);
        }
    }
}

/// A line one pixel wide, its ends included: `out(x, y)` (`clip`ped).
/// `dash` is asked along the way whether the pixel is drawn.
pub fn thin(a: (f64, f64), b: (f64, f64), clip: Box, out: &mut dyn FnMut(i32, i32)) {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let r = |v: f64| floor(v + 0.5);
    let steep = dy.abs() > dx.abs();
    let (a, b) = if steep { ((a.1, a.0), (b.1, b.0)) } else { (a, b) };
    let (a, b) = if a.0 <= b.0 { (a, b) } else { (b, a) };
    let slope = if b.0 == a.0 { 0.0 } else { (b.1 - a.1) / (b.0 - a.0) };
    let (lo, hi) = if steep { (clip.y0, clip.y1) } else { (clip.x0, clip.x1) };
    let (i0, i1) = (r(a.0).max(lo as f64) as i32, r(b.0).min(hi as f64 - 1.0) as i32);
    for i in i0..=i1 {
        let v = r(a.1 + (i as f64 - a.0).clamp(0.0, b.0 - a.0) * slope) as i32;
        let (x, y) = if steep { (v, i) } else { (i, v) };
        if x >= clip.x0 && x < clip.x1 && y >= clip.y0 && y < clip.y1 {
            out(x, y);
        }
    }
}
