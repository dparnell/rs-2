//! Areas: shapes combined.

use alloc::boxed::Box as B;
use alloc::vec::Vec;

use gpi::Rect;
use gpi::region::{Op, Region as Rects, Spans};

use crate::geom::{Matrix, Path, R};
use crate::raster::{self, Box};

pub const BIG: i32 = 1 << 22;

#[derive(Clone, Debug)]
pub enum Region {
    Empty,
    Infinite,
    Rect(R),
    Path(Path),
    Mix(u32, B<Region>, B<Region>),
}

/// CombineMode.
pub const REPLACE: u32 = 0;
pub const INTERSECT: u32 = 1;
pub const UNION: u32 = 2;
pub const XOR: u32 = 3;
pub const EXCLUDE: u32 = 4;
pub const COMPLEMENT: u32 = 5;

impl Region {
    pub fn combine(&mut self, o: Region, mode: u32) {
        let a = core::mem::replace(self, Region::Empty);
        *self = match (mode, a, o) {
            (REPLACE, _, o) => o,
            (INTERSECT, Region::Infinite, o) | (INTERSECT, o, Region::Infinite) => o,
            (INTERSECT, Region::Empty, _) | (INTERSECT, _, Region::Empty) => Region::Empty,
            (UNION | XOR, Region::Empty, o) | (UNION | XOR, o, Region::Empty) => o,
            (UNION, Region::Infinite, _) | (UNION, _, Region::Infinite) => Region::Infinite,
            (EXCLUDE, a, Region::Empty) => a,
            (EXCLUDE, Region::Empty, _) | (EXCLUDE, _, Region::Infinite) => Region::Empty,
            (COMPLEMENT, Region::Empty, o) => o,
            (COMPLEMENT, Region::Infinite, _) | (COMPLEMENT, _, Region::Empty) => Region::Empty,
            (m, a, o) => Region::Mix(m, B::new(a), B::new(o)),
        };
    }

    pub fn transform(&mut self, m: &Matrix) {
        match self {
            Region::Rect(r) if m.upright() => {
                let (a, b) = (m.at((r.x, r.y)), m.at((r.x + r.w, r.y + r.h)));
                *r = R::new(a.0.min(b.0), a.1.min(b.1), (b.0 - a.0).abs(), (b.1 - a.1).abs());
            }
            Region::Rect(r) => {
                let mut p = Path::default();
                p.rect(*r);
                p.transform(m);
                *self = Region::Path(p);
            }
            Region::Path(p) => p.transform(m),
            Region::Mix(_, a, b) => {
                a.transform(m);
                b.transform(m);
            }
            _ => {}
        }
    }

    /// As pixels, in `m`'s space: those whose middle is in it.
    pub fn pixels(&self, m: &Matrix) -> Rects {
        let all = Box::new(-BIG, -BIG, BIG, BIG);
        match self {
            Region::Empty => Rects::new(),
            Region::Infinite => Rects::from_rect(Rect::new(-BIG, -BIG, BIG, BIG)),
            Region::Rect(r) if m.upright() => {
                let (a, b) = (m.at((r.x, r.y)), m.at((r.x + r.w, r.y + r.h)));
                let c = |v: f64| (crate::ceil(v - 0.5 - 1e-6) as i32).clamp(-BIG, BIG);
                let r = Rect::new(c(a.0.min(b.0)), c(a.1.min(b.1)), c(a.0.max(b.0)), c(a.1.max(b.1)));
                if r.is_empty() { Rects::new() } else { Rects::from_rect(r) }
            }
            Region::Rect(r) => {
                let mut p = Path::default();
                p.rect(*r);
                Region::Path(p).pixels(m)
            }
            Region::Path(p) => {
                let f = p.flatten(m, 0.1);
                let mut s = Spans::new();
                raster::fill(&f, p.winding, false, all.and(&Box::around(&f, 0.0)), &mut |y, x, c| {
                    let mut from = None;
                    for (i, &v) in c.iter().chain(&[0]).enumerate() {
                        match (from, v > 127) {
                            (None, true) => from = Some(i),
                            (Some(a), false) => {
                                s.add(y, x + a as i32, x + i as i32);
                                from = None;
                            }
                            _ => {}
                        }
                    }
                });
                s.into_region()
            }
            Region::Mix(mode, a, b) => {
                let (a, b) = (a.pixels(m), b.pixels(m));
                match *mode {
                    INTERSECT => a.combine(&b, Op::And),
                    UNION => a.combine(&b, Op::Or),
                    XOR => a.combine(&b, Op::Xor),
                    EXCLUDE => a.combine(&b, Op::Diff),
                    _ => b.combine(&a, Op::Diff),
                }
            }
        }
    }

    /// The rectangle round it; None for an infinite one.
    pub fn bounds(&self, m: &Matrix) -> Option<R> {
        match self {
            Region::Empty => Some(R::default()),
            Region::Infinite => None,
            Region::Rect(r) => R::around(r.corners().map(|p| m.at(p))),
            Region::Path(p) => Some(R::around(p.flatten(m, 0.1).iter().flat_map(|f| f.pts.iter().copied())).unwrap_or_default()),
            Region::Mix(..) => {
                let r = self.pixels(m);
                if r.is_empty() {
                    return Some(R::default());
                }
                let b = r.bounds();
                (b.right - b.left < BIG).then(|| R::new(b.left as f64, b.bottom as f64, b.width() as f64, b.height() as f64))
            }
        }
    }
}

/// A region's rectangles, top to bottom.
pub fn rects(r: &Rects) -> Vec<Box> {
    r.rects().iter().map(|r| Box::new(r.left, r.bottom, r.right, r.top)).collect()
}
