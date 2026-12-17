//! Matrices and paths.

use alloc::vec::Vec;

use crate::sqrt;

pub type P = (f64, f64);

/// Points are rows: (x, y, 1) times m11 m12 / m21 m22 / dx dy.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Matrix(pub [f64; 6]);

pub const IDENTITY: Matrix = Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

impl Matrix {
    pub fn translation(x: f64, y: f64) -> Matrix {
        Matrix([1.0, 0.0, 0.0, 1.0, x, y])
    }
    pub fn scaling(x: f64, y: f64) -> Matrix {
        Matrix([x, 0.0, 0.0, y, 0.0, 0.0])
    }
    /// Clockwise on the screen, in degrees.
    pub fn rotation(deg: f64) -> Matrix {
        let (s, c) = sin_cos_deg(deg);
        Matrix([c, s, -s, c, 0.0, 0.0])
    }
    pub fn shearing(x: f64, y: f64) -> Matrix {
        Matrix([1.0, y, x, 1.0, 0.0, 0.0])
    }
    /// This one's effect, then `o`'s.
    pub fn then(&self, o: &Matrix) -> Matrix {
        let (a, b) = (&self.0, &o.0);
        Matrix([
            a[0] * b[0] + a[1] * b[2],
            a[0] * b[1] + a[1] * b[3],
            a[2] * b[0] + a[3] * b[2],
            a[2] * b[1] + a[3] * b[3],
            a[4] * b[0] + a[5] * b[2] + b[4],
            a[4] * b[1] + a[5] * b[3] + b[5],
        ])
    }
    pub fn at(&self, p: P) -> P {
        let m = &self.0;
        (p.0 * m[0] + p.1 * m[2] + m[4], p.0 * m[1] + p.1 * m[3] + m[5])
    }
    /// A vector: no translation.
    pub fn vector(&self, p: P) -> P {
        let m = &self.0;
        (p.0 * m[0] + p.1 * m[2], p.0 * m[1] + p.1 * m[3])
    }
    pub fn det(&self) -> f64 {
        self.0[0] * self.0[3] - self.0[1] * self.0[2]
    }
    pub fn inverse(&self) -> Option<Matrix> {
        let d = self.det();
        if d.abs() < 1e-12 || !d.is_finite() {
            return None;
        }
        let m = &self.0;
        Some(Matrix([m[3] / d, -m[1] / d, -m[2] / d, m[0] / d, (m[2] * m[5] - m[3] * m[4]) / d, (m[1] * m[4] - m[0] * m[5]) / d]))
    }
    /// How much longer things get, about.
    pub fn scale(&self) -> f64 {
        sqrt(self.det().abs())
    }
    pub fn is_identity(&self) -> bool {
        self.near(&IDENTITY)
    }
    pub fn near(&self, o: &Matrix) -> bool {
        self.0.iter().zip(&o.0).all(|(a, b)| (a - b).abs() < 1e-5)
    }
    /// Only translation and scaling (upright rectangles stay so).
    pub fn upright(&self) -> bool {
        self.0[1].abs() < 1e-9 && self.0[2].abs() < 1e-9
    }
    /// The one taking a rectangle to the parallelogram of these corners
    /// (top left, top right, bottom left).
    pub fn rect_to(r: R, to: &[P; 3]) -> Option<Matrix> {
        if r.w == 0.0 || r.h == 0.0 {
            return None;
        }
        let (a, b, c) = (to[0], to[1], to[2]);
        let m = [(b.0 - a.0) / r.w, (b.1 - a.1) / r.w, (c.0 - a.0) / r.h, (c.1 - a.1) / r.h];
        Some(Matrix([m[0], m[1], m[2], m[3], a.0 - r.x * m[0] - r.y * m[2], a.1 - r.x * m[1] - r.y * m[3]]))
    }
}

pub fn sin_cos_deg(deg: f64) -> (f64, f64) {
    // The quarter turns exactly.
    let d = libm::fmod(deg, 360.0);
    let d = if d < 0.0 { d + 360.0 } else { d };
    match d {
        0.0 => (0.0, 1.0),
        90.0 => (1.0, 0.0),
        180.0 => (0.0, -1.0),
        270.0 => (-1.0, 0.0),
        _ => {
            let r = d * core::f64::consts::PI / 180.0;
            (libm::sin(r), libm::cos(r))
        }
    }
}

/// A rectangle.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct R {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl R {
    pub fn new(x: f64, y: f64, w: f64, h: f64) -> R {
        R { x, y, w, h }
    }
    pub fn corners(&self) -> [P; 4] {
        [(self.x, self.y), (self.x + self.w, self.y), (self.x + self.w, self.y + self.h), (self.x, self.y + self.h)]
    }
    /// The one round some points.
    pub fn around(p: impl IntoIterator<Item = P>) -> Option<R> {
        let (mut a, mut b) = ((f64::MAX, f64::MAX), (f64::MIN, f64::MIN));
        for p in p {
            a = (a.0.min(p.0), a.1.min(p.1));
            b = (b.0.max(p.0), b.1.max(p.1));
        }
        (a.0 <= b.0 && a.1 <= b.1).then(|| R::new(a.0, a.1, b.0 - a.0, b.1 - a.1))
    }
}

pub const START: u8 = 0;
pub const LINE: u8 = 1;
pub const BEZIER: u8 = 3;
pub const KIND: u8 = 7;
pub const MARKER: u8 = 0x20;
pub const CLOSE: u8 = 0x80;

/// A figure's points joined by lines.
#[derive(Clone, Debug, Default)]
pub struct Figure {
    pub pts: Vec<P>,
    pub closed: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Path {
    pub pts: Vec<P>,
    pub types: Vec<u8>,
    pub winding: bool,
    /// The next point starts a figure.
    pub fresh: bool,
}

impl Path {
    fn starts(&self) -> bool {
        self.fresh || self.types.last().is_none_or(|t| t & CLOSE != 0)
    }

    /// Go to a figure's first point, or by a line to it.
    fn to(&mut self, p: P) {
        if self.starts() {
            self.pts.push(p);
            self.types.push(START);
            self.fresh = false;
        } else if self.pts.last() != Some(&p) {
            self.pts.push(p);
            self.types.push(LINE);
        }
    }

    pub fn lines(&mut self, p: &[P]) {
        let Some((&a, rest)) = p.split_first() else { return };
        self.to(a);
        for &q in rest {
            self.pts.push(q);
            self.types.push(LINE);
        }
    }

    /// The first point, then three for each curve.
    pub fn beziers(&mut self, p: &[P]) {
        let Some((&a, rest)) = p.split_first() else { return };
        self.to(a);
        for c in rest.chunks_exact(3) {
            self.pts.extend_from_slice(c);
            self.types.extend_from_slice(&[BEZIER; 3]);
        }
    }

    pub fn close(&mut self) {
        if let Some(t) = self.types.last_mut() {
            *t |= CLOSE;
        }
        self.fresh = true;
    }

    /// Close every figure.
    pub fn close_all(&mut self) {
        let n = self.types.len();
        for i in 0..n {
            if i + 1 == n || self.types[i + 1] & KIND == START {
                self.types[i] |= CLOSE;
            }
        }
        self.fresh = true;
    }

    pub fn polygon(&mut self, p: &[P]) {
        self.fresh = true;
        self.lines(p);
        // A last point that is the first one again is the closing line.
        if p.len() > 3 && p.first() == p.last() {
            self.pts.pop();
            self.types.pop();
        }
        self.close();
    }

    pub fn rect(&mut self, r: R) {
        self.polygon(&r.corners());
    }

    pub fn ellipse(&mut self, r: R) {
        self.fresh = true;
        self.beziers(&arc(r, 0.0, 360.0));
        self.close();
    }

    pub fn arc(&mut self, r: R, start: f64, sweep: f64) {
        self.beziers(&arc(r, start, sweep));
    }

    pub fn pie(&mut self, r: R, start: f64, sweep: f64) {
        self.fresh = true;
        self.lines(&[(r.x + r.w / 2.0, r.y + r.h / 2.0)]);
        self.beziers(&arc(r, start, sweep));
        self.close();
    }

    /// A cardinal spline through points `from..=from + n`.
    pub fn curve(&mut self, p: &[P], from: usize, n: usize, tension: f64) {
        if let Some(b) = curve(p, tension).get(from * 3..=(from + n) * 3) {
            self.beziers(b);
        }
    }

    pub fn closed_curve(&mut self, p: &[P], tension: f64) {
        self.fresh = true;
        self.beziers(&closed_curve(p, tension));
        self.close();
    }

    /// Another's figures, the first joined to this one's last if asked.
    pub fn append(&mut self, o: &Path, connect: bool) {
        let joins = connect && !self.starts();
        for (i, (&p, &t)) in o.pts.iter().zip(&o.types).enumerate() {
            let t = if i == 0 && joins { t & !KIND | LINE } else { t };
            self.pts.push(p);
            self.types.push(t);
        }
        if !o.pts.is_empty() {
            self.fresh = o.fresh;
        }
    }

    pub fn transform(&mut self, m: &Matrix) {
        self.pts.iter_mut().for_each(|p| *p = m.at(*p));
    }

    /// The index ranges of the figures.
    pub fn figures(&self) -> Vec<(usize, usize)> {
        let mut v = Vec::new();
        let mut from = 0;
        for i in 1..=self.types.len() {
            if i == self.types.len() || self.types[i] & KIND == START || self.types[i - 1] & CLOSE != 0 {
                v.push((from, i));
                from = i;
            }
        }
        v
    }

    /// The figures as lines, in `m`'s space, curves at most `flat` from
    /// where they should be.
    pub fn flatten(&self, m: &Matrix, flat: f64) -> Vec<Figure> {
        let mut out = Vec::new();
        for (a, b) in self.figures() {
            let mut f = Figure { pts: Vec::new(), closed: self.types[b - 1] & CLOSE != 0 };
            let mut i = a;
            while i < b {
                if self.types[i] & KIND == BEZIER && i > a && i + 2 < b {
                    let q = [m.at(self.pts[i - 1]), m.at(self.pts[i]), m.at(self.pts[i + 1]), m.at(self.pts[i + 2])];
                    bezier(&q, flat, &mut f.pts);
                    i += 3;
                } else {
                    f.pts.push(m.at(self.pts[i]));
                    i += 1;
                }
            }
            out.push(f);
        }
        out
    }

    /// Of lines only.
    pub fn of(figures: &[Figure], winding: bool) -> Path {
        let mut p = Path { winding, ..Default::default() };
        for f in figures {
            p.fresh = true;
            p.lines(&f.pts);
            if f.closed {
                p.close();
            }
        }
        p
    }

    /// The points in the other order.
    pub fn reverse(&mut self) {
        let mut o = Path { winding: self.winding, fresh: self.fresh, ..Default::default() };
        for &(a, b) in self.figures().iter().rev() {
            for i in (a..b).rev() {
                o.pts.push(self.pts[i]);
                // A point's kind is how it is reached from the one before.
                let mut t = if i + 1 == b { START } else { self.types[i + 1] & KIND };
                t |= self.types[i] & MARKER;
                if i == a && self.types[b - 1] & CLOSE != 0 {
                    t |= CLOSE;
                }
                o.types.push(t);
            }
        }
        *self = o;
    }
}

fn bezier(q: &[P; 4], flat: f64, out: &mut Vec<P>) {
    let d = |a: P, b: P, c: P| {
        let (x, y) = (a.0 - 2.0 * b.0 + c.0, a.1 - 2.0 * b.1 + c.1);
        sqrt(x * x + y * y)
    };
    let dd = d(q[0], q[1], q[2]).max(d(q[1], q[2], q[3]));
    // The distance from a curve cut in n is 6/8 dd / n^2 at most.
    let n = (libm::ceil(sqrt(0.75 * dd / flat.max(1e-6))) as usize).clamp(1, 200);
    for i in 1..n {
        let t = i as f64 / n as f64;
        let u = 1.0 - t;
        let (a, b, c, e) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
        out.push((a * q[0].0 + b * q[1].0 + c * q[2].0 + e * q[3].0, a * q[0].1 + b * q[1].1 + c * q[2].1 + e * q[3].1));
    }
    out.push(q[3]);
}

/// Part of a rectangle's ellipse, as curves; none for an empty one.
pub fn arc(r: R, start: f64, sweep: f64) -> Vec<P> {
    let (rx, ry) = (r.w / 2.0, r.h / 2.0);
    let (cx, cy) = (r.x + rx, r.y + ry);
    let sweep = sweep.clamp(-360.0, 360.0);
    let pi = core::f64::consts::PI;
    // The angles are those seen, not the ellipse's parameter.
    let unstretch = |deg: f64| {
        if rx == ry || rx == 0.0 || ry == 0.0 {
            return deg * pi / 180.0;
        }
        let whole = crate::floor(deg / 90.0 + 0.5) * 90.0;
        if whole == deg {
            return deg * pi / 180.0;
        }
        let (s, c) = sin_cos_deg(deg);
        let a = libm::atan2(s / ry, c / rx);
        // In the turn the angle is in.
        a + crate::floor((deg * pi / 180.0 - a) / (2.0 * pi) + 0.5) * 2.0 * pi
    };
    let (a0, a1) = (unstretch(start), if sweep.abs() >= 360.0 { unstretch(start) + sweep * pi / 180.0 } else { unstretch(start + sweep) });
    let n = ceil_to(((a1 - a0).abs() / (pi / 2.0) - 1e-9).max(0.0)).max(1);
    let step = (a1 - a0) / n as f64;
    let k = 4.0 / 3.0 * libm::tan(step / 4.0);
    let mut v = Vec::with_capacity(n * 3 + 1);
    let at = |a: f64| {
        let (s, c) = sin_cos_deg(a * 180.0 / pi);
        (c, s)
    };
    let pt = |x: f64, y: f64| (cx + rx * x, cy + ry * y);
    let (c, s) = at(a0);
    v.push(pt(c, s));
    for i in 0..n {
        let ((c0, s0), (c1, s1)) = (at(a0 + step * i as f64), at(a0 + step * (i + 1) as f64));
        v.push(pt(c0 - k * s0, s0 + k * c0));
        v.push(pt(c1 + k * s1, s1 - k * c1));
        v.push(pt(c1, s1));
    }
    v
}

fn ceil_to(x: f64) -> usize {
    crate::ceil(x) as usize
}

const TENSION: f64 = 0.3;

pub fn curve(p: &[P], tension: f64) -> Vec<P> {
    let n = p.len();
    if n < 2 {
        return Vec::new();
    }
    let t = tension * TENSION;
    let tangent = |i: usize| {
        let (a, b) = (p[i.saturating_sub(1)], p[(i + 1).min(n - 1)]);
        (t * (b.0 - a.0), t * (b.1 - a.1))
    };
    let mut v = alloc::vec![p[0]];
    for i in 0..n - 1 {
        let (a, b) = (tangent(i), tangent(i + 1));
        v.extend_from_slice(&[(p[i].0 + a.0, p[i].1 + a.1), (p[i + 1].0 - b.0, p[i + 1].1 - b.1), p[i + 1]]);
    }
    v
}

pub fn closed_curve(p: &[P], tension: f64) -> Vec<P> {
    let n = p.len();
    if n < 3 {
        return Vec::new();
    }
    let t = tension * TENSION;
    let tangent = |i: usize| {
        let (a, b) = (p[(i + n - 1) % n], p[(i + 1) % n]);
        (t * (b.0 - a.0), t * (b.1 - a.1))
    };
    let mut v = alloc::vec![p[0]];
    for i in 0..n {
        let j = (i + 1) % n;
        let (a, b) = (tangent(i), tangent(j));
        v.extend_from_slice(&[(p[i].0 + a.0, p[i].1 + a.1), (p[j].0 - b.0, p[j].1 - b.1), p[j]]);
    }
    v
}
