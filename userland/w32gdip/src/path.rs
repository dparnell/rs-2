//! GraphicsPath and GraphicsPathIterator.

use gdip::geom::{CLOSE, Figure, IDENTITY, KIND, MARKER, START};
pub use gdip::geom::Path;

use crate::graphics::Graphics;
use crate::pen::Pen;
use crate::*;

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreatePath(mode: u32, o: *mut *mut Path) -> Status {
    give(o, Path { winding: mode == 1, ..Default::default() })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreatePath2(p: *const PointF, t: *const u8, n: i32, mode: u32, o: *mut *mut Path) -> Status {
    let (Some(p), Some(t)) = (pts(p, n), many(t, n)) else { return INVALID };
    let mut types = t.to_vec();
    if let Some(t) = types.first_mut() {
        *t &= !KIND;
    }
    give(o, Path { pts: p, types, winding: mode == 1, fresh: false })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipClonePath(p: *mut Path, o: *mut *mut Path) -> Status {
    give(o, get!(p).clone())
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDeletePath(p: *mut Path) -> Status {
    free(p)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipResetPath(p: *mut Path) -> Status {
    *get!(p) = Path::default();
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPointCount(p: *mut Path, o: *mut i32) -> Status {
    put(o, get!(p).pts.len() as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPathTypes(p: *mut Path, o: *mut u8, n: i32) -> Status {
    let (p, Some(o)) = (get!(p), many_mut(o, n)) else { return INVALID };
    if o.len() < p.types.len() {
        return SMALL_BUFFER;
    }
    o[..p.types.len()].copy_from_slice(&p.types);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPathPoints(p: *mut Path, o: *mut PointF, n: i32) -> Status {
    let (p, Some(o)) = (get!(p), many_mut(o, n)) else { return INVALID };
    if o.len() < p.pts.len() {
        return SMALL_BUFFER;
    }
    o.iter_mut().zip(&p.pts).for_each(|(o, &p)| *o = ptf(p));
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPathPointsI(p: *mut Path, o: *mut PointI, n: i32) -> Status {
    let (p, Some(o)) = (get!(p), many_mut(o, n)) else { return INVALID };
    if o.len() < p.pts.len() {
        return SMALL_BUFFER;
    }
    o.iter_mut().zip(&p.pts).for_each(|(o, &p)| *o = PointI { x: libm::round(p.0) as i32, y: libm::round(p.1) as i32 });
    OK
}

#[repr(C)]
pub struct PathData {
    n: i32,
    pts: *mut PointF,
    types: *mut u8,
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPathData(p: *mut Path, d: *mut PathData) -> Status {
    let d = get!(d);
    d.n = get!(p).pts.len() as i32;
    match GdipGetPathPoints(p, d.pts, d.n) {
        OK => GdipGetPathTypes(p, d.types, d.n),
        e => e,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPathFillMode(p: *mut Path, o: *mut u32) -> Status {
    put(o, get!(p).winding as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetPathFillMode(p: *mut Path, m: u32) -> Status {
    get!(p).winding = m == 1;
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipStartPathFigure(p: *mut Path) -> Status {
    get!(p).fresh = true;
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipClosePathFigure(p: *mut Path) -> Status {
    get!(p).close();
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipClosePathFigures(p: *mut Path) -> Status {
    get!(p).close_all();
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetPathMarker(p: *mut Path) -> Status {
    if let Some(t) = get!(p).types.last_mut() {
        *t |= MARKER;
    }
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipClearPathMarkers(p: *mut Path) -> Status {
    get!(p).types.iter_mut().for_each(|t| *t &= !MARKER);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipReversePath(p: *mut Path) -> Status {
    get!(p).reverse();
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPathLastPoint(p: *mut Path, o: *mut PointF) -> Status {
    match get!(p).pts.last() {
        Some(&p) => put(o, ptf(p)),
        None => INVALID,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAddPathLine(p: *mut Path, x: f32, y: f32, u: f32, v: f32) -> Status {
    get!(p).lines(&[(x as f64, y as f64), (u as f64, v as f64)]);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAddPathLine2(p: *mut Path, q: *const PointF, n: i32) -> Status {
    let (p, Some(q)) = (get!(p), pts(q, n)) else { return INVALID };
    p.lines(&q);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAddPathArc(p: *mut Path, x: f32, y: f32, w: f32, h: f32, a: f32, s: f32) -> Status {
    get!(p).arc(rect(x, y, w, h), a as f64, s as f64);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAddPathBezier(p: *mut Path, a: f32, b: f32, c: f32, d: f32, e: f32, f: f32, g: f32, h: f32) -> Status {
    get!(p).beziers(&[(a, b), (c, d), (e, f), (g, h)].map(|p| (p.0 as f64, p.1 as f64)));
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAddPathBeziers(p: *mut Path, q: *const PointF, n: i32) -> Status {
    let (p, Some(q)) = (get!(p), pts(q, n)) else { return INVALID };
    if n % 3 != 1 {
        return INVALID;
    }
    p.beziers(&q);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAddPathCurve(p: *mut Path, q: *const PointF, n: i32) -> Status {
    GdipAddPathCurve2(p, q, n, 1.0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAddPathCurve2(p: *mut Path, q: *const PointF, n: i32, t: f32) -> Status {
    GdipAddPathCurve3(p, q, n, 0, n - 1, t)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAddPathCurve3(p: *mut Path, q: *const PointF, n: i32, from: i32, segs: i32, t: f32) -> Status {
    let (p, Some(q)) = (get!(p), pts(q, n)) else { return INVALID };
    if n < 2 || from < 0 || segs < 1 || from + segs > n - 1 {
        return INVALID;
    }
    p.curve(&q, from as usize, segs as usize, t as f64);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAddPathClosedCurve(p: *mut Path, q: *const PointF, n: i32) -> Status {
    GdipAddPathClosedCurve2(p, q, n, 1.0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAddPathClosedCurve2(p: *mut Path, q: *const PointF, n: i32, t: f32) -> Status {
    let (p, Some(q)) = (get!(p), pts(q, n)) else { return INVALID };
    if n < 3 {
        return INVALID;
    }
    p.closed_curve(&q, t as f64);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAddPathRectangle(p: *mut Path, x: f32, y: f32, w: f32, h: f32) -> Status {
    get!(p).rect(rect(x, y, w, h));
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAddPathRectangles(p: *mut Path, r: *const RectF, n: i32) -> Status {
    let (p, Some(r)) = (get!(p), many(r, n)) else { return INVALID };
    r.iter().for_each(|r| p.rect(rectf(r)));
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAddPathEllipse(p: *mut Path, x: f32, y: f32, w: f32, h: f32) -> Status {
    get!(p).ellipse(rect(x, y, w, h));
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAddPathPie(p: *mut Path, x: f32, y: f32, w: f32, h: f32, a: f32, s: f32) -> Status {
    get!(p).pie(rect(x, y, w, h), a as f64, s as f64);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAddPathPolygon(p: *mut Path, q: *const PointF, n: i32) -> Status {
    let (p, Some(q)) = (get!(p), pts(q, n)) else { return INVALID };
    if n < 3 {
        return INVALID;
    }
    p.polygon(&q);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAddPathPath(p: *mut Path, o: *mut Path, connect: i32) -> Status {
    let o = get!(o).clone();
    get!(p).append(&o, connect != 0);
    OK
}

fn matrix(m: *mut Matrix) -> Matrix {
    unsafe { m.as_ref() }.copied().unwrap_or(IDENTITY)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipFlattenPath(p: *mut Path, m: *mut Matrix, flat: f32) -> Status {
    let p = get!(p);
    *p = Path::of(&p.flatten(&matrix(m), flat as f64), p.winding);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipWindingModeOutline(p: *mut Path, m: *mut Matrix, flat: f32) -> Status {
    let p = get!(p);
    *p = Path::of(&p.flatten(&matrix(m), flat as f64), true);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipWidenPath(p: *mut Path, pen: *mut Pen, m: *mut Matrix, flat: f32) -> Status {
    let (p, pen) = (get!(p), get!(pen));
    let f = pen.widen(p, &matrix(m), flat as f64, 1.0);
    *p = Path::of(&f, true);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipWarpPath(p: *mut Path, m: *mut Matrix, q: *const PointF, n: i32, x: f32, y: f32, w: f32, h: f32, mode: u32, flat: f32) -> Status {
    let (p, Some(q)) = (get!(p), pts(q, n)) else { return INVALID };
    if n != 3 && n != 4 || w == 0.0 || h == 0.0 {
        return INVALID;
    }
    // The corners: top left, top right, bottom left, bottom right.
    let d = if n == 4 { q[3] } else { (q[1].0 + q[2].0 - q[0].0, q[1].1 + q[2].1 - q[0].1) };
    // Perspective: the square to the four corners.
    let (dx1, dx2, sx) = (q[1].0 - d.0, q[2].0 - d.0, q[0].0 - q[1].0 + d.0 - q[2].0);
    let (dy1, dy2, sy) = (q[1].1 - d.1, q[2].1 - d.1, q[0].1 - q[1].1 + d.1 - q[2].1);
    let det = dx1 * dy2 - dx2 * dy1;
    let (g, k) = if det.abs() < 1e-12 { (0.0, 0.0) } else { ((sx * dy2 - dx2 * sy) / det, (dx1 * sy - sx * dy1) / det) };
    let warp = |p: P| {
        let (u, v) = ((p.0 - x as f64) / w as f64, (p.1 - y as f64) / h as f64);
        if mode == 1 {
            let f = |a: f64, b: f64, c: f64, d: f64| (a * (1.0 - u) + b * u) * (1.0 - v) + (c * (1.0 - u) + d * u) * v;
            return (f(q[0].0, q[1].0, q[2].0, d.0), f(q[0].1, q[1].1, q[2].1, d.1));
        }
        let z = g * u + k * v + 1.0;
        let f = |a: f64, b: f64, c: f64| ((b - a + g * b) * u + (c - a + k * c) * v + a) / z;
        (f(q[0].0, q[1].0, q[2].0), f(q[0].1, q[1].1, q[2].1))
    };
    let mut f = p.flatten(&IDENTITY, flat as f64);
    let m = matrix(m);
    for f in &mut f {
        f.pts.iter_mut().for_each(|p| *p = m.at(warp(*p)));
    }
    *p = Path::of(&f, p.winding);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipTransformPath(p: *mut Path, m: *mut Matrix) -> Status {
    get!(p).transform(&matrix(m));
    OK
}

fn bounds(f: &[Figure]) -> R {
    R::around(f.iter().flat_map(|f| f.pts.iter().copied())).unwrap_or_default()
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPathWorldBounds(p: *mut Path, o: *mut RectF, m: *mut Matrix, pen: *mut Pen) -> Status {
    let p = get!(p);
    let m = matrix(m);
    let b = match unsafe { pen.as_ref() } {
        Some(pen) => bounds(&pen.widen(p, &m, 0.25, 1.0)),
        None => bounds(&p.flatten(&m, 0.1)),
    };
    put(o, to_rectf(b))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPathWorldBoundsI(p: *mut Path, o: *mut RectI, m: *mut Matrix, pen: *mut Pen) -> Status {
    let mut r = RectF::default();
    let e = GdipGetPathWorldBounds(p, &mut r, m, pen);
    if e != OK {
        return e;
    }
    let f = |v: f32| libm::round(v as f64) as i32;
    put(o, RectI { x: f(r.x), y: f(r.y), w: f(r.w), h: f(r.h) })
}

/// Whether a point is in what figures fill.
fn inside(f: &[Figure], winding: bool, at: P) -> bool {
    let (mut wind, mut crossings) = (0, 0);
    for f in f {
        let n = f.pts.len();
        for i in 0..n {
            let (a, b) = (f.pts[i], f.pts[(i + 1) % n]);
            if (a.1 <= at.1) != (b.1 <= at.1) && a.0 + (at.1 - a.1) * (b.0 - a.0) / (b.1 - a.1) > at.0 {
                crossings += 1;
                wind += if b.1 > a.1 { 1 } else { -1 };
            }
        }
    }
    if winding { wind != 0 } else { crossings & 1 == 1 }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipIsVisiblePathPoint(p: *mut Path, x: f32, y: f32, _g: *mut Graphics, o: *mut i32) -> Status {
    let p = get!(p);
    put(o, inside(&p.flatten(&IDENTITY, 0.1), p.winding, (x as f64, y as f64)) as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipIsOutlineVisiblePathPoint(p: *mut Path, x: f32, y: f32, pen: *mut Pen, g: *mut Graphics, o: *mut i32) -> Status {
    let (p, pen) = (get!(p), get!(pen));
    let k = unsafe { g.as_ref() }.map_or(1.0, |g| g.device().scale());
    put(o, inside(&pen.widen(p, &IDENTITY, 0.1, k), true, (x as f64, y as f64)) as i32)
}

// ---- The iterator ----

pub struct Iter {
    p: Path,
    /// Where the subpaths, types and markers got to.
    sub: usize,
    kind: usize,
    mark: usize,
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreatePathIter(o: *mut *mut Iter, p: *mut Path) -> Status {
    let p = unsafe { p.as_ref() }.cloned().unwrap_or_default();
    give(o, Iter { p, sub: 0, kind: 0, mark: 0 })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDeletePathIter(i: *mut Iter) -> Status {
    free(i)
}

impl Iter {
    fn next_sub(&mut self) -> Option<(usize, usize, bool)> {
        let &(a, b) = self.p.figures().iter().find(|f| f.0 >= self.sub)?;
        self.sub = b;
        self.kind = a;
        Some((a, b, self.p.types[b - 1] & CLOSE != 0))
    }
    fn next_mark(&mut self) -> Option<(usize, usize)> {
        let a = self.mark;
        if a >= self.p.types.len() {
            return None;
        }
        let b = self.p.types[a..].iter().position(|t| t & MARKER != 0).map_or(self.p.types.len(), |n| a + n + 1);
        self.mark = b;
        Some((a, b))
    }
    fn part(&self, a: usize, b: usize) -> Path {
        let mut p = Path { pts: self.p.pts[a..b].to_vec(), types: self.p.types[a..b].to_vec(), winding: self.p.winding, fresh: false };
        if let Some(t) = p.types.first_mut() {
            *t = *t & !KIND | START;
        }
        p
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipPathIterNextSubpath(i: *mut Iter, n: *mut i32, a: *mut i32, b: *mut i32, closed: *mut i32) -> Status {
    let (x, y, c) = get!(i).next_sub().unwrap_or((0, 0, true));
    put(n, (y - x) as i32);
    put(a, x as i32);
    put(b, (y as i32 - 1).max(0));
    put(closed, c as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipPathIterNextSubpathPath(i: *mut Iter, n: *mut i32, p: *mut Path, closed: *mut i32) -> Status {
    let i = get!(i);
    match i.next_sub() {
        Some((a, b, c)) => {
            if let Some(p) = unsafe { p.as_mut() } {
                *p = i.part(a, b);
            }
            put(closed, c as i32);
            put(n, (b - a) as i32)
        }
        None => {
            put(closed, 1);
            put(n, 0)
        }
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipPathIterNextPathType(i: *mut Iter, n: *mut i32, ty: *mut u8, a: *mut i32, b: *mut i32) -> Status {
    let i = get!(i);
    let t = &i.p.types;
    // Within the subpath last asked for.
    let end = i.sub.min(t.len());
    if i.kind + 1 >= end {
        return put(n, 0);
    }
    let from = i.kind;
    let k = t[from + 1] & KIND;
    let mut to = from + 1;
    while to + 1 < end && t[to + 1] & KIND == k {
        to += 1;
    }
    i.kind = to;
    put(ty, k);
    put(a, from as i32);
    put(b, to as i32);
    put(n, (to - from + 1) as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipPathIterNextMarker(i: *mut Iter, n: *mut i32, a: *mut i32, b: *mut i32) -> Status {
    match get!(i).next_mark() {
        Some((x, y)) => {
            put(a, x as i32);
            put(b, y as i32 - 1);
            put(n, (y - x) as i32)
        }
        None => put(n, 0),
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipPathIterNextMarkerPath(i: *mut Iter, n: *mut i32, p: *mut Path) -> Status {
    let i = get!(i);
    match i.next_mark() {
        Some((a, b)) => {
            if let Some(p) = unsafe { p.as_mut() } {
                *p = i.part(a, b);
            }
            put(n, (b - a) as i32)
        }
        None => put(n, 0),
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipPathIterGetCount(i: *mut Iter, n: *mut i32) -> Status {
    put(n, get!(i).p.pts.len() as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipPathIterGetSubpathCount(i: *mut Iter, n: *mut i32) -> Status {
    put(n, get!(i).p.figures().iter().filter(|f| f.1 > f.0).count() as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipPathIterIsValid(i: *mut Iter, o: *mut i32) -> Status {
    let _ = get!(i);
    put(o, 1)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipPathIterHasCurve(i: *mut Iter, o: *mut i32) -> Status {
    put(o, get!(i).p.types.iter().any(|t| t & KIND == 3) as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipPathIterRewind(i: *mut Iter) -> Status {
    let i = get!(i);
    (i.sub, i.kind, i.mark) = (0, 0, 0);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipPathIterEnumerate(i: *mut Iter, n: *mut i32, p: *mut PointF, t: *mut u8, count: i32) -> Status {
    let len = get!(i).p.pts.len() as i32;
    if count < len {
        return put(n, 0);
    }
    GdipPathIterCopyData(i, n, p, t, 0, len - 1)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipPathIterCopyData(i: *mut Iter, n: *mut i32, p: *mut PointF, t: *mut u8, a: i32, b: i32) -> Status {
    let i = get!(i);
    if a < 0 || b < a || b as usize >= i.p.pts.len() {
        return put(n, 0);
    }
    let len = b - a + 1;
    let (Some(p), Some(t)) = (many_mut(p, len), many_mut(t, len)) else { return INVALID };
    for (k, j) in (a as usize..=b as usize).enumerate() {
        p[k] = ptf(i.p.pts[j]);
        t[k] = i.p.types[j];
    }
    put(n, len)
}
