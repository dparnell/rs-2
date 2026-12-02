//! GDI paths: between BeginPath and EndPath the line and shape calls add
//! figures to the DC's path instead of drawing (logical coordinates, as
//! GetPath gives them: PT_MOVETO, PT_LINETO, PT_BEZIERTO, PT_CLOSEFIGURE
//! on a figure's last point). Arcs and ellipses go in as lines along the
//! curve; text is not added. StrokePath, FillPath, StrokeAndFillPath,
//! PathToRegion and SelectClipPath use the closed path and discard it;
//! FlattenPath turns its Béziers into lines, WidenPath its lines into
//! the pen's outline.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

pub const PT_CLOSEFIGURE: u8 = 1;
pub const PT_LINETO: u8 = 2;
pub const PT_BEZIERTO: u8 = 4;
pub const PT_MOVETO: u8 = 6;

#[derive(Default, Clone)]
pub struct Path {
    pub pts: Vec<(i32, i32)>,
    pub types: Vec<u8>,
    /// Between BeginPath and EndPath.
    pub open: bool,
    /// The next point starts a figure (none yet, or the last closed).
    new_figure: bool,
}

static PATHS: crate::Global<BTreeMap<u16, Path>> = crate::Global::new(BTreeMap::new());

fn paths() -> &'static mut BTreeMap<u16, Path> {
    PATHS.get()
}

/// Whether the DC is recording a path (its drawing calls add to it).
pub fn recording(hdc: u16) -> bool {
    paths().get(&hdc).is_some_and(|p| p.open)
}

pub fn begin(hdc: u16) {
    paths().insert(hdc, Path { open: true, new_figure: true, ..Default::default() });
}

/// EndPath: FALSE without a path bracket.
pub fn end(hdc: u16) -> bool {
    match paths().get_mut(&hdc) {
        Some(p) if p.open => {
            p.open = false;
            true
        }
        _ => false,
    }
}

pub fn abort(hdc: u16) {
    paths().remove(&hdc);
}

/// The DC's closed path (EndPath was called).
pub fn closed(hdc: u16) -> Option<&'static mut Path> {
    paths().get_mut(&hdc).filter(|p| !p.open)
}

fn rec(hdc: u16) -> Option<&'static mut Path> {
    paths().get_mut(&hdc).filter(|p| p.open)
}

fn cur(hdc: u16) -> (i32, i32) {
    crate::gdi::dc(hdc).map_or((0, 0), |d| d.s.pos)
}

fn set_cur(hdc: u16, p: (i32, i32)) {
    if let Some(d) = crate::gdi::dc(hdc) {
        d.s.pos = p;
    }
}

/// MoveToEx in a path: a new figure there (replacing a move just made).
pub fn move_to(hdc: u16, p: (i32, i32)) -> bool {
    let Some(path) = rec(hdc) else { return false };
    if path.types.last() == Some(&PT_MOVETO) {
        *path.pts.last_mut().unwrap() = p;
    } else {
        path.pts.push(p);
        path.types.push(PT_MOVETO);
    }
    path.new_figure = false;
    set_cur(hdc, p);
    true
}

/// Start a figure at the current position if the next point needs one.
fn ensure_start(hdc: u16, path: &mut Path) {
    if path.new_figure || path.pts.is_empty() {
        path.pts.push(cur(hdc));
        path.types.push(PT_MOVETO);
        path.new_figure = false;
    }
}

/// Lines from the current position through `pts` (LineTo, PolylineTo,
/// ArcTo's, AngleArc's); the current position moves to the last.
pub fn lines_to(hdc: u16, pts: &[(i32, i32)]) -> bool {
    let Some(path) = rec(hdc) else { return false };
    ensure_start(hdc, path);
    for &p in pts {
        path.pts.push(p);
        path.types.push(PT_LINETO);
    }
    if let Some(&l) = pts.last() {
        set_cur(hdc, l);
    }
    true
}

/// Béziers from the current position (PolyBezierTo): three points each.
pub fn beziers_to(hdc: u16, pts: &[(i32, i32)]) -> bool {
    let Some(path) = rec(hdc) else { return false };
    ensure_start(hdc, path);
    let n = pts.len() / 3 * 3;
    for &p in &pts[..n] {
        path.pts.push(p);
        path.types.push(PT_BEZIERTO);
    }
    if n > 0 {
        set_cur(hdc, pts[n - 1]);
    }
    true
}

/// A figure of its own: lines (or Béziers after the first point), closed
/// or not (Polyline, Polygon, the shapes; the current position stays).
pub fn figure(hdc: u16, pts: &[(i32, i32)], bezier: bool, close: bool) -> bool {
    let Some(path) = rec(hdc) else { return false };
    let Some((&first, rest)) = pts.split_first() else { return true };
    path.pts.push(first);
    path.types.push(PT_MOVETO);
    let rest = if bezier { &rest[..rest.len() / 3 * 3] } else { rest };
    for &p in rest {
        path.pts.push(p);
        path.types.push(if bezier { PT_BEZIERTO } else { PT_LINETO });
    }
    if close {
        if let Some(t) = path.types.last_mut() {
            *t |= PT_CLOSEFIGURE;
        }
        path.new_figure = true;
    } else {
        path.new_figure = false;
    }
    true
}

/// CloseFigure: the figure's last point closes it.
pub fn close_figure(hdc: u16) -> bool {
    let Some(path) = rec(hdc) else { return false };
    match path.types.last_mut() {
        Some(t) if *t != PT_MOVETO => {
            *t |= PT_CLOSEFIGURE;
            path.new_figure = true;
            true
        }
        _ => false,
    }
}

/// PolyDraw's points into the path (types as GetPath gives them).
pub fn poly_draw(hdc: u16, pts: &[(i32, i32)], types: &[u8]) -> bool {
    let Some(path) = rec(hdc) else { return false };
    for (&p, &t) in pts.iter().zip(types) {
        if t & !PT_CLOSEFIGURE == PT_MOVETO {
            path.pts.push(p);
            path.types.push(PT_MOVETO);
        } else {
            ensure_start(hdc, path);
            path.pts.push(p);
            path.types.push(t);
        }
        path.new_figure = t & PT_CLOSEFIGURE != 0;
        set_cur(hdc, p);
    }
    true
}

/// A cubic Bézier from `a` as points along it (not `a` itself).
pub fn bezier_points(a: (i32, i32), b: (i32, i32), c: (i32, i32), d: (i32, i32)) -> Vec<(i32, i32)> {
    let len = ((b.0 - a.0).abs() + (b.1 - a.1).abs() + (c.0 - b.0).abs() + (c.1 - b.1).abs() + (d.0 - c.0).abs() + (d.1 - c.1).abs()) as f32;
    let steps = ((len / 4.0) as i32).clamp(4, 64);
    (1..=steps)
        .map(|k| {
            let t = k as f32 / steps as f32;
            let u = 1.0 - t;
            let f = |a: i32, b: i32, c: i32, d: i32| u * u * u * a as f32 + 3.0 * u * u * t * b as f32 + 3.0 * u * t * t * c as f32 + t * t * t * d as f32;
            let r = |v: f32| if v < 0.0 { (v - 0.5) as i32 } else { (v + 0.5) as i32 };
            (r(f(a.0, b.0, c.0, d.0)), r(f(a.1, b.1, c.1, d.1)))
        })
        .collect()
}

/// The path's figures as point lists (Béziers flattened) and whether
/// each is closed.
pub fn figures(p: &Path) -> Vec<(Vec<(i32, i32)>, bool)> {
    let mut out: Vec<(Vec<(i32, i32)>, bool)> = Vec::new();
    let mut i = 0;
    while i < p.pts.len() {
        let t = p.types[i];
        if t == PT_MOVETO || out.is_empty() {
            out.push((alloc::vec![p.pts[i]], false));
            i += 1;
            continue;
        }
        let fig = out.last_mut().unwrap();
        if t & !PT_CLOSEFIGURE == PT_BEZIERTO && i + 2 < p.pts.len() {
            let a = *fig.0.last().unwrap();
            fig.0.extend(bezier_points(a, p.pts[i], p.pts[i + 1], p.pts[i + 2]));
            fig.1 |= p.types[i + 2] & PT_CLOSEFIGURE != 0;
            i += 3;
        } else {
            fig.0.push(p.pts[i]);
            fig.1 |= t & PT_CLOSEFIGURE != 0;
            i += 1;
        }
    }
    out
}

/// FlattenPath: Béziers become lines.
pub fn flatten(hdc: u16) -> bool {
    let Some(p) = closed(hdc) else { return false };
    let figs = figures(p);
    p.pts.clear();
    p.types.clear();
    for (pts, close) in figs {
        for (k, &q) in pts.iter().enumerate() {
            p.pts.push(q);
            p.types.push(if k == 0 { PT_MOVETO } else { PT_LINETO });
        }
        if close && pts.len() > 1 {
            *p.types.last_mut().unwrap() |= PT_CLOSEFIGURE;
        }
    }
    true
}

/// WidenPath: each line of the flattened path becomes a closed figure
/// the pen's width wide (they fill as one with the winding rule).
pub fn widen(hdc: u16, width: i32) -> bool {
    let Some(p) = closed(hdc) else { return false };
    let figs = figures(p);
    let hw = (width.max(1) as f32) / 2.0;
    p.pts.clear();
    p.types.clear();
    for (pts, close) in figs {
        let mut segs: Vec<((i32, i32), (i32, i32))> = pts.windows(2).map(|w| (w[0], w[1])).collect();
        if close && pts.len() > 2 {
            segs.push((*pts.last().unwrap(), pts[0]));
        }
        for (a, b) in segs {
            let (dx, dy) = ((b.0 - a.0) as f32, (b.1 - a.1) as f32);
            let len = crate::draw::sqrt(dx * dx + dy * dy);
            if len == 0.0 {
                continue;
            }
            let (nx, ny) = (-dy / len * hw, dx / len * hw);
            let r = |v: f32| if v < 0.0 { (v - 0.5) as i32 } else { (v + 0.5) as i32 };
            let quad = [
                (r(a.0 as f32 + nx), r(a.1 as f32 + ny)),
                (r(b.0 as f32 + nx), r(b.1 as f32 + ny)),
                (r(b.0 as f32 - nx), r(b.1 as f32 - ny)),
                (r(a.0 as f32 - nx), r(a.1 as f32 - ny)),
            ];
            for (k, &q) in quad.iter().enumerate() {
                p.pts.push(q);
                p.types.push(if k == 0 { PT_MOVETO } else if k == 3 { PT_LINETO | PT_CLOSEFIGURE } else { PT_LINETO });
            }
        }
    }
    true
}

/// The closed path taken away (what a stroke or fill uses).
pub fn take(hdc: u16) -> Option<Path> {
    if closed(hdc).is_some() { paths().remove(&hdc) } else { None }
}

/// A deleted or released DC's path goes.
pub fn forget(hdc: u16) {
    paths().remove(&hdc);
}
