//! GDI32's less common calls: arcs and Béziers from the current
//! position, PolyDraw, the path calls (path.rs), the DC attributes that
//! only report back what was set (arc direction, miter limit, bounds,
//! relative/absolute, colour adjustment, the DC pen and brush colours),
//! LineDDA, CombineTransform, PlgBlt, PolyTextOut, TranslateCharsetInfo,
//! EnumObjects, colour spaces and ICM (no colour management: colours
//! are as given), the gamma ramp, and the rest that programs probe for.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crate::gdi::{self, dc};
use crate::path::{self, PT_BEZIERTO, PT_CLOSEFIGURE, PT_LINETO, PT_MOVETO};

fn h16(h: u32) -> u16 {
    (h & 0xffff) as u16
}

/// What a DC keeps that drawing does not use (or only arcs do).
#[derive(Clone)]
pub struct Attrs {
    /// AD_COUNTERCLOCKWISE (1) or AD_CLOCKWISE (2).
    pub arc_dir: i32,
    pub miter: f32,
    /// SetBoundsRect's rectangle (None: reset) and DCB_ENABLE.
    pub bounds: Option<[i32; 4]>,
    pub bounds_on: bool,
    pub rel_abs: i32,
    pub color_adj: [u8; 24],
    pub dc_brush: u32,
    pub dc_pen: u32,
    pub color_space: u32,
    /// SetMetaRgn's region (rectangles, device units).
    pub meta: Option<Vec<[i32; 4]>>,
}

impl Default for Attrs {
    fn default() -> Attrs {
        // COLORADJUSTMENT: size 24, flags 0, illuminant 0 (default), the
        // gammas 10000, reference black 0 and white 10000, the rest 0.
        let mut ca = [0u8; 24];
        ca[0..2].copy_from_slice(&24u16.to_le_bytes());
        for (o, v) in [(6, 10000u16), (8, 10000), (10, 10000), (12, 0), (14, 10000)] {
            ca[o..o + 2].copy_from_slice(&v.to_le_bytes());
        }
        Attrs { arc_dir: 1, miter: 10.0, bounds: None, bounds_on: false, rel_abs: 1, color_adj: ca, dc_brush: 0xffffff, dc_pen: 0, color_space: STOCK_COLOR_SPACE, meta: None }
    }
}

static ATTRS: crate::Global<BTreeMap<u16, Attrs>> = crate::Global::new(BTreeMap::new());

pub fn attrs(hdc: u16) -> &'static mut Attrs {
    ATTRS.get().entry(hdc).or_default()
}

/// A released DC's attributes go.
pub fn forget(hdc: u16) {
    ATTRS.get().remove(&hdc);
}

pub fn clockwise(hdc: u16) -> bool {
    ATTRS.get().get(&hdc).is_some_and(|a| a.arc_dir == 2)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetArcDirection(h: u32, d: i32) -> i32 {
    if dc(h16(h)).is_none() || !(1..=2).contains(&d) {
        return crate::fail(87, 0);
    }
    core::mem::replace(&mut attrs(h16(h)).arc_dir, d)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetArcDirection(h: u32) -> i32 {
    if dc(h16(h)).is_none() {
        return 0;
    }
    attrs(h16(h)).arc_dir
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetMiterLimit(h: u32, l: f32, old: *mut f32) -> i32 {
    if dc(h16(h)).is_none() || l < 1.0 {
        return 0;
    }
    let o = core::mem::replace(&mut attrs(h16(h)).miter, l);
    if !old.is_null() {
        unsafe { old.write_unaligned(o) };
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetMiterLimit(h: u32, l: *mut f32) -> i32 {
    if dc(h16(h)).is_none() || l.is_null() {
        return 0;
    }
    unsafe { l.write_unaligned(attrs(h16(h)).miter) };
    1
}

/// SetDCBrushColor/SetDCPenColor: the DC_BRUSH and DC_PEN colours; the
/// previous one back (CLR_INVALID for a bad DC).
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetDCBrushColor(h: u32, c: u32) -> u32 {
    if dc(h16(h)).is_none() {
        return 0xffff_ffff;
    }
    core::mem::replace(&mut attrs(h16(h)).dc_brush, c)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetDCPenColor(h: u32, c: u32) -> u32 {
    if dc(h16(h)).is_none() {
        return 0xffff_ffff;
    }
    core::mem::replace(&mut attrs(h16(h)).dc_pen, c)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetDCBrushColor(h: u32) -> u32 {
    if dc(h16(h)).is_none() { 0xffff_ffff } else { attrs(h16(h)).dc_brush }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetDCPenColor(h: u32) -> u32 {
    if dc(h16(h)).is_none() { 0xffff_ffff } else { attrs(h16(h)).dc_pen }
}

const DCB_RESET: u32 = 1;
const DCB_ACCUMULATE: u32 = 2;
const DCB_SET: u32 = 3;
const DCB_ENABLE: u32 = 4;
const DCB_DISABLE: u32 = 8;

/// SetBoundsRect(hdc, rect, flags): the bounds rectangle as the program
/// keeps it (drawing does not add to it). Returns the state before.
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetBoundsRect(h: u32, r: usize, fl: u32) -> u32 {
    if dc(h16(h)).is_none() {
        return 0;
    }
    let a = attrs(h16(h));
    let was = if a.bounds.is_some() { DCB_SET } else { DCB_RESET } | if a.bounds_on { DCB_ENABLE } else { DCB_DISABLE };
    if fl & DCB_RESET != 0 {
        a.bounds = None;
    }
    if fl & DCB_ACCUMULATE != 0
        && let Some(n) = crate::read_rect(r)
    {
        a.bounds = Some(match a.bounds {
            Some(b) => [b[0].min(n[0]), b[1].min(n[1]), b[2].max(n[2]), b[3].max(n[3])],
            None => n,
        });
    }
    if fl & DCB_ENABLE != 0 {
        a.bounds_on = true;
    }
    if fl & DCB_DISABLE != 0 {
        a.bounds_on = false;
    }
    was
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetBoundsRect(h: u32, r: usize, fl: u32) -> u32 {
    if dc(h16(h)).is_none() || r == 0 {
        return 0;
    }
    let a = attrs(h16(h));
    crate::write_rect(r, a.bounds.unwrap_or([0; 4]));
    let st = if a.bounds.is_some() { DCB_SET } else { DCB_RESET };
    if fl & DCB_RESET != 0 {
        a.bounds = None;
    }
    st
}

/// SetRelAbs/GetRelAbs (Windows 3.x): ABSOLUTE 1 or RELATIVE 2, kept.
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetRelAbs(h: u32, m: i32) -> i32 {
    if dc(h16(h)).is_none() || !(1..=2).contains(&m) {
        return 0;
    }
    core::mem::replace(&mut attrs(h16(h)).rel_abs, m)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetRelAbs(h: u32, _f: u32) -> i32 {
    if dc(h16(h)).is_none() { 0 } else { attrs(h16(h)).rel_abs }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetColorAdjustment(h: u32, p: *const u8) -> i32 {
    if dc(h16(h)).is_none() || p.is_null() {
        return 0;
    }
    unsafe { core::ptr::copy_nonoverlapping(p, attrs(h16(h)).color_adj.as_mut_ptr(), 24) };
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetColorAdjustment(h: u32, p: *mut u8) -> i32 {
    if dc(h16(h)).is_none() || p.is_null() {
        return 0;
    }
    unsafe { core::ptr::copy_nonoverlapping(attrs(h16(h)).color_adj.as_ptr(), p, 24) };
    1
}

// ---- Lines, arcs and Béziers from the current position ----

/// An arc's points from (x1, y1) to (x2, y2) in the DC's arc direction.
pub fn arc_pts(hdc: u16, l: i32, t: i32, r: i32, b: i32, x1: i32, y1: i32, x2: i32, y2: i32) -> Vec<(i32, i32)> {
    if clockwise(hdc) {
        let mut v = crate::draw::arc_points(l, t, r, b, x2, y2, x1, y1);
        v.reverse();
        v
    } else {
        crate::draw::arc_points(l, t, r, b, x1, y1, x2, y2)
    }
}

/// Lines from the current position through `pts` (drawn, or into the
/// path); the current position moves to the last.
fn lines_from_current(hdc: u16, pts: &[(i32, i32)]) -> i32 {
    if pts.is_empty() {
        return 1;
    }
    if path::lines_to(hdc, pts) {
        return 1;
    }
    let Some(d) = dc(hdc) else { return 0 };
    let mut line = alloc::vec![d.s.pos];
    line.extend_from_slice(pts);
    d.s.pos = *pts.last().unwrap();
    crate::gdi32::drawing(hdc, hdc, || gdi::poly(hdc, &line, false, false) as i32)
}

/// ArcTo(hdc, rect, start radial, end radial): a line from the current
/// position to the arc's start, then the arc.
#[unsafe(no_mangle)]
pub extern "stdcall" fn ArcTo(h: u32, l: i32, t: i32, r: i32, b: i32, x1: i32, y1: i32, x2: i32, y2: i32) -> i32 {
    let hdc = h16(h);
    if dc(hdc).is_none() {
        return 0;
    }
    lines_from_current(hdc, &arc_pts(hdc, l, t, r, b, x1, y1, x2, y2))
}

/// AngleArc(hdc, x, y, radius, start, sweep): degrees, counter-clockwise
/// (y up) for a positive sweep; a line from the current position to its
/// start.
#[unsafe(no_mangle)]
pub extern "stdcall" fn AngleArc(h: u32, x: i32, y: i32, r: u32, start: f32, sweep: f32) -> i32 {
    let hdc = h16(h);
    if dc(hdc).is_none() {
        return 0;
    }
    let rad = core::f32::consts::PI / 180.0;
    let steps = ((sweep.abs() / 360.0) * (r as f32).max(8.0) * 6.0) as i32 + 2;
    let pts: Vec<(i32, i32)> = (0..=steps)
        .map(|i| {
            let a = (start + sweep * i as f32 / steps as f32) * rad;
            let px = x as f32 + r as f32 * crate::draw::cos(a);
            let py = y as f32 - r as f32 * crate::draw::sin(a);
            ((px + if px < 0.0 { -0.5 } else { 0.5 }) as i32, (py + if py < 0.0 { -0.5 } else { 0.5 }) as i32)
        })
        .collect();
    lines_from_current(hdc, &pts)
}

/// PolyBezierTo(hdc, points, n): Béziers (three points each) from the
/// current position.
#[unsafe(no_mangle)]
pub extern "stdcall" fn PolyBezierTo(h: u32, p: usize, n: u32) -> i32 {
    let hdc = h16(h);
    if dc(hdc).is_none() || n % 3 != 0 {
        return 0;
    }
    let pts = crate::gdi32::read_pts(p, n as i32);
    crate::emf::poly(hdc, crate::emf::POLYBEZIERTO, &pts);
    if path::beziers_to(hdc, &pts) {
        return 1;
    }
    let mut line = Vec::new();
    let mut at = dc(hdc).map_or((0, 0), |d| d.s.pos);
    for c in pts.chunks_exact(3) {
        line.extend(path::bezier_points(at, c[0], c[1], c[2]));
        at = c[2];
    }
    lines_from_current(hdc, &line)
}

/// PolyDraw(hdc, points, types, n): moves, lines and Béziers (PT_*), a
/// figure closed by PT_CLOSEFIGURE.
#[unsafe(no_mangle)]
pub extern "stdcall" fn PolyDraw(h: u32, p: usize, t: *const u8, n: i32) -> i32 {
    let hdc = h16(h);
    if dc(hdc).is_none() || t.is_null() || n < 0 {
        return 0;
    }
    let pts = crate::gdi32::read_pts(p, n);
    let types = unsafe { core::slice::from_raw_parts(t, n as usize) };
    // Check the types first: Béziers come in threes.
    let mut i = 0;
    while i < types.len() {
        match types[i] & !PT_CLOSEFIGURE {
            PT_MOVETO | PT_LINETO => i += 1,
            PT_BEZIERTO if i + 2 < types.len() && types[i + 1] & !PT_CLOSEFIGURE == PT_BEZIERTO && types[i + 2] & !PT_CLOSEFIGURE == PT_BEZIERTO => i += 3,
            _ => return 0,
        }
    }
    if path::poly_draw(hdc, &pts, types) {
        return 1;
    }
    let mut start = dc(hdc).map_or((0, 0), |d| d.s.pos);
    let mut i = 0;
    while i < pts.len() {
        let ty = types[i];
        match ty & !PT_CLOSEFIGURE {
            PT_MOVETO => {
                crate::gdi32::MoveToEx(h, pts[i].0, pts[i].1, 0);
                start = pts[i];
                i += 1;
            }
            PT_LINETO => {
                lines_from_current(hdc, &[pts[i]]);
                i += 1;
            }
            _ => {
                let at = dc(hdc).map_or((0, 0), |d| d.s.pos);
                let line = path::bezier_points(at, pts[i], pts[i + 1], pts[i + 2]);
                lines_from_current(hdc, &line);
                i += 3;
            }
        }
        if ty & PT_CLOSEFIGURE != 0 {
            lines_from_current(hdc, &[start]);
        }
    }
    1
}

/// GetPath(hdc, points, types, n): the closed path; with n 0 the count.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetPath(h: u32, p: usize, t: *mut u8, n: i32) -> i32 {
    let Some(path) = path::closed(h16(h)) else { return crate::fail(1003, -1) };
    let k = path.pts.len() as i32;
    if n == 0 {
        return k;
    }
    if n < k || p == 0 || t.is_null() {
        return crate::fail(87, -1);
    }
    for (i, (&(x, y), &ty)) in path.pts.iter().zip(&path.types).enumerate() {
        crate::wr32(p, (8 * i as u32) as usize, x as u32);
        crate::wr32(p, (8 * i as u32 + 4) as usize, y as u32);
        unsafe { *t.add(i) = ty };
    }
    k
}

/// LineDDA(x1, y1, x2, y2, proc, data): proc(x, y, data) for each point
/// of the line but its last.
#[unsafe(no_mangle)]
pub extern "stdcall" fn LineDDA(x1: i32, y1: i32, x2: i32, y2: i32, f: usize, lp: usize) -> i32 {
    if f == 0 {
        return 0;
    }
    let (dx, dy) = ((x2 - x1).abs(), -(y2 - y1).abs());
    let (sx, sy) = (if x1 < x2 { 1 } else { -1 }, if y1 < y2 { 1 } else { -1 });
    let (mut x, mut y, mut err) = (x1, y1, dx + dy);
    while (x, y) != (x2, y2) {
        crate::call4_3(f, x as usize, y as usize, lp);
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x += sx;
        }
        if e2 <= dx {
            err += dx;
            y += sy;
        }
    }
    1
}

/// CombineTransform(out, a, b): the XFORM that is `a` then `b`.
#[unsafe(no_mangle)]
pub extern "stdcall" fn CombineTransform(out: *mut f32, a: *const f32, b: *const f32) -> i32 {
    if out.is_null() || a.is_null() || b.is_null() {
        return 0;
    }
    let r = |p: *const f32, i: usize| unsafe { p.add(i).read_unaligned() };
    let (a11, a12, a21, a22, adx, ady) = (r(a, 0), r(a, 1), r(a, 2), r(a, 3), r(a, 4), r(a, 5));
    let (b11, b12, b21, b22, bdx, bdy) = (r(b, 0), r(b, 1), r(b, 2), r(b, 3), r(b, 4), r(b, 5));
    let v = [
        a11 * b11 + a12 * b21,
        a11 * b12 + a12 * b22,
        a21 * b11 + a22 * b21,
        a21 * b12 + a22 * b22,
        adx * b11 + ady * b21 + bdx,
        adx * b12 + ady * b22 + bdy,
    ];
    for (i, x) in v.iter().enumerate() {
        unsafe { out.add(i).write_unaligned(*x) };
    }
    1
}

/// PlgBlt(dest, points[3], src, x, y, w, h, mask, mx, my): the source
/// rectangle onto the parallelogram (upper left, upper right, lower
/// left). An upright one is StretchBlt; any other is drawn pel by pel
/// (the mask, where given, picks the pels).
#[unsafe(no_mangle)]
pub extern "stdcall" fn PlgBlt(h: u32, p: usize, src: u32, sx: i32, sy: i32, w: i32, hh: i32, mask: u32, mx: i32, my: i32) -> i32 {
    if p == 0 || w == 0 || hh == 0 {
        return 0;
    }
    let pts = crate::gdi32::read_pts(p, 3);
    let (a, b, c) = (pts[0], pts[1], pts[2]);
    if mask == 0 && a.1 == b.1 && a.0 == c.0 {
        return crate::gdi32::StretchBlt(h, a.0, a.1, b.0 - a.0, c.1 - a.1, src, sx, sy, w, hh, 0x00cc_0020);
    }
    // Each source pel to the destination's point: a + (u/w)(b - a) + (v/h)(c - a).
    let (ux, uy) = ((b.0 - a.0) as f32 / w as f32, (b.1 - a.1) as f32 / w as f32);
    let (vx, vy) = ((c.0 - a.0) as f32 / hh as f32, (c.1 - a.1) as f32 / hh as f32);
    // Two samples a pel in each direction so the destination has no holes.
    for j in 0..hh.abs() * 2 {
        for i in 0..w.abs() * 2 {
            let (u, v) = (i as f32 / 2.0, j as f32 / 2.0);
            let (si, sj) = ((u as i32) * w.signum(), (v as i32) * hh.signum());
            if mask != 0 {
                let m = crate::gdi32::GetPixel(mask, mx + si, my + sj);
                if m == 0 {
                    continue;
                }
            }
            let col = crate::gdi32::GetPixel(src, sx + si, sy + sj);
            if col == 0xffff_ffff {
                continue;
            }
            let x = a.0 as f32 + u * ux * w.signum() as f32 + v * vx * hh.signum() as f32;
            let y = a.1 as f32 + u * uy * w.signum() as f32 + v * vy * hh.signum() as f32;
            crate::gdi32::SetPixel(h, x as i32, y as i32, col);
        }
    }
    1
}

/// PolyTextOut(A/W)(hdc, POLYTEXT[], n): ExtTextOut for each (x, y, n,
/// string, flags, rectangle, dx).
fn poly_text_out(h: u32, p: usize, n: i32, wide: bool) -> i32 {
    if p == 0 || n < 0 {
        return 0;
    }
    for i in 0..n as u32 {
        let o = p + crate::at(40, 56) * i as usize;
        let (x, y, len, s, fl, dx) = (crate::rd32(o, 0) as i32, crate::rd32(o, 4) as i32, crate::rd32(o, 8), crate::rdw(o, crate::at(12, 16)), crate::rd32(o, crate::at(16, 24)), crate::rdw(o, crate::at(36, 48)));
        let rc = o + crate::at(20, 28);
        let ok = if wide { crate::gdi32::ExtTextOutW(h, x, y, fl, rc, s, len, dx) } else { crate::gdi32::ExtTextOutA(h, x, y, fl, rc, s, len, dx) };
        if ok == 0 {
            return 0;
        }
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PolyTextOutA(h: u32, p: usize, n: i32) -> i32 {
    poly_text_out(h, p, n, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PolyTextOutW(h: u32, p: usize, n: i32) -> i32 {
    poly_text_out(h, p, n, true)
}

/// The character sets: (charset, ANSI code page, its fsCsb bit).
const CHARSETS: &[(u32, u32, u32)] = &[
    (0, 1252, 0),
    (238, 1250, 1),
    (204, 1251, 2),
    (161, 1253, 3),
    (162, 1254, 4),
    (177, 1255, 5),
    (178, 1256, 6),
    (186, 1257, 7),
    (163, 1258, 8),
    (222, 874, 16),
    (128, 932, 17),
    (134, 936, 18),
    (129, 949, 19),
    (136, 950, 20),
    (130, 1361, 21),
    (2, 42, 31),
];

/// TranslateCharsetInfo(src, CHARSETINFO, flags): a character set, code
/// page (TCI_SRCCHARSET 1, TCI_SRCCODEPAGE 2: `src` is the value) or
/// font signature (TCI_SRCFONTSIG 3: `src` points at fsCsb) to the
/// others.
#[unsafe(no_mangle)]
pub extern "stdcall" fn TranslateCharsetInfo(src: usize, cs: usize, fl: u32) -> i32 {
    if cs == 0 {
        return 0;
    }
    let found = match fl {
        1 => CHARSETS.iter().find(|c| c.0 == src as u32),
        // The process's ANSI code page is the OS/2 one (850 or 437:
        // GetACP, LOCALE_IDEFAULTANSICODEPAGE): ANSI_CHARSET, as 1252
        // (Microsoft Agent checks its language's code page so).
        2 if src == 850 || src == 437 => {
            crate::wr32(cs, 0, 0);
            crate::wr32(cs, 4, src as u32);
            for k in 0..6 {
                crate::wr32(cs, 8 + 4 * k, 0);
            }
            crate::wr32(cs, 24, 1);
            return 1;
        }
        2 => CHARSETS.iter().find(|c| c.1 == src as u32),
        3 if src != 0 => {
            let bits = crate::rd32(src, 0);
            CHARSETS.iter().find(|c| bits & (1 << c.2) != 0)
        }
        _ => None,
    };
    let Some(&(charset, cp, bit)) = found else { return 0 };
    crate::wr32(cs, 0, charset);
    crate::wr32(cs, 4, cp);
    for k in 0..6 {
        crate::wr32(cs, 8 + 4 * k, 0);
    }
    crate::wr32(cs, 24, 1 << bit);
    1
}

/// EnumObjects(hdc, OBJ_PEN or OBJ_BRUSH, proc, data): proc(LOGPEN or
/// LOGBRUSH, data) for the solid pens and brushes of the 16 VGA colours
/// and the hatched brushes, until it returns 0.
#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumObjects(h: u32, ty: i32, f: usize, lp: usize) -> i32 {
    const VGA: [u32; 16] = [
        0x000000, 0x800000, 0x008000, 0x808000, 0x000080, 0x800080, 0x008080, 0xc0c0c0, 0x808080, 0xff0000, 0x00ff00, 0xffff00, 0x0000ff, 0xff00ff, 0x00ffff, 0xffffff,
    ];
    if dc(h16(h)).is_none() || f == 0 {
        return 0;
    }
    let bgr = |c: u32| ((c & 0xff) << 16) | (c & 0xff00) | ((c >> 16) & 0xff);
    let mut r = 1;
    match ty {
        1 => {
            for &c in &VGA {
                // LOGPEN: style, width (POINT), colour.
                let lp_ = [0u32, 1, 0, bgr(c)];
                r = crate::call4_2(f, lp_.as_ptr() as usize, lp) as i32;
                if r == 0 {
                    break;
                }
            }
        }
        2 => {
            let mut list: Vec<[u32; 4]> = VGA.iter().map(|&c| [0, bgr(c), 0, 0]).collect();
            for hs in 0..6 {
                list.push([2, 0, hs, 0]);
            }
            for b in list {
                r = crate::call4_2(f, b.as_ptr() as usize, lp) as i32;
                if r == 0 {
                    break;
                }
            }
        }
        _ => return crate::fail(87, 0),
    }
    r
}

/// CreateDIBPatternBrush(HGLOBAL of a packed DIB, usage).
#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateDIBPatternBrush(hg: usize, usage: u32) -> usize {
    let p = crate::kern::global_lock(hg);
    if p == 0 {
        return 0;
    }
    let b = crate::gdi32::CreateDIBPatternBrushPt(p as *const u8, usage);
    crate::kern::global_unlock(hg);
    b
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FixBrushOrgEx(_h: u32, _x: i32, _y: i32, _p: usize) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CancelDC(h: u32) -> i32 {
    dc(h16(h)).is_some() as i32
}

/// DrawEscape: no drawing escapes (0: not implemented by the device).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DrawEscape(_h: u32, _e: i32, _n: i32, _p: usize) -> i32 {
    0
}

/// ResetDC(A/W)(hdc, DEVMODE): the DC as it is (its device's settings
/// are those it was made with).
#[unsafe(no_mangle)]
pub extern "stdcall" fn ResetDCA(h: u32, _dm: usize) -> usize {
    if dc(h16(h)).is_some() { crate::handle(h) } else { 0 }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ResetDCW(h: u32, _dm: usize) -> usize {
    ResetDCA(h, _dm)
}

/// GetAspectRatioFilterEx: none (SetMapperFlags' aspect filtering does
/// not change which fonts are chosen).
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetAspectRatioFilterEx(h: u32, p: usize) -> i32 {
    if dc(h16(h)).is_none() {
        return 0;
    }
    crate::write_point(p, (0, 0));
    1
}

/// GetRasterizerCaps(RASTERIZER_STATUS, n): TrueType available and
/// enabled.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetRasterizerCaps(p: *mut i16, n: u32) -> i32 {
    if p.is_null() || n < 6 {
        return 0;
    }
    unsafe {
        p.write_unaligned(6);
        p.add(1).write_unaligned(3);
        p.add(2).write_unaligned(0);
    }
    1
}

/// GetCharWidthFloat(A/W)(hdc, first, last, float[]): the advances
/// unrounded (the outlines'; a raster face's whole pels).
fn char_width_float(h: u32, first: u32, last: u32, p: *mut f32, wide: bool) -> i32 {
    let hdc = h16(h);
    if p.is_null() || dc(hdc).is_none() || last < first {
        return 0;
    }
    for (i, c) in (first..=last).enumerate() {
        let w = match crate::glyph::char_abc_float(hdc, c, wide) {
            Some((a, b, cc)) => a + b + cc,
            None => gdi::char_width_of(hdc, c, wide) as f32,
        };
        // (Windows gives sixteenths of what one expects: Git Bash's window
        // multiplies by 16.)
        unsafe { p.add(i).write_unaligned(w / 16.0) };
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCharWidthFloatA(h: u32, f: u32, l: u32, p: *mut f32) -> i32 {
    char_width_float(h, f, l, p, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCharWidthFloatW(h: u32, f: u32, l: u32, p: *mut f32) -> i32 {
    char_width_float(h, f, l, p, true)
}

/// GdiComment(hdc, n, data): a comment record in a metafile being
/// recorded; other DCs take it and do nothing.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GdiComment(h: u32, n: u32, p: *const u8) -> i32 {
    if p.is_null() && n != 0 {
        return 0;
    }
    let data = if n == 0 { &[][..] } else { unsafe { core::slice::from_raw_parts(p, n as usize) } };
    crate::emf::comment(h16(h), data);
    dc(h16(h)).is_some() as i32
}

/// CreateScalableFontResource(A/W)(hidden, fot, ttf, path): the .FOT
/// file is a copy of the TrueType file (which AddFontResource then
/// takes); FALSE if the TrueType file is not there or not one.
fn scalable_font_resource(fot: Vec<u8>, ttf: Vec<u8>, path: Vec<u8>) -> i32 {
    let mut name = path.clone();
    if !name.is_empty() && !name.ends_with(b"\\") && !name.ends_with(b"/") {
        name.push(b'\\');
    }
    name.extend_from_slice(&ttf);
    let Some(data) = crate::emf::read_path(&name).or_else(|| crate::emf::read_path(&ttf)) else { return crate::fail(2, 0) };
    if !gpi::fontfile::parse(&data).is_some_and(|f| f.truetype) {
        return crate::fail(87, 0);
    }
    if crate::emf::read_path(&fot).is_some() {
        return crate::fail(80, 0);
    }
    crate::emf::write_path(&fot, &data) as i32
}

fn str_arg(p: usize, wide: bool) -> Vec<u8> {
    match (p, wide) {
        (0, _) => Vec::new(),
        (_, true) => crate::narrow(unsafe { crate::wstr(p as *const u16) }),
        (_, false) => unsafe { crate::cstr(p as *const u8) }.to_vec(),
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateScalableFontResourceA(_hidden: u32, fot: usize, ttf: usize, path: usize) -> i32 {
    scalable_font_resource(str_arg(fot, false), str_arg(ttf, false), str_arg(path, false))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateScalableFontResourceW(_hidden: u32, fot: usize, ttf: usize, path: usize) -> i32 {
    scalable_font_resource(str_arg(fot, true), str_arg(ttf, true), str_arg(path, true))
}

// ---- Regions of a DC ----

/// SetMetaRgn: the clip region becomes the meta region (its bounding
/// box; a DC without one has none) and the clip region is reset.
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetMetaRgn(h: u32) -> i32 {
    let hdc = h16(h);
    if dc(hdc).is_none() {
        return 0;
    }
    let mut r = [0i32; 4];
    let kind = crate::gdi32::GetClipBox(h, r.as_mut_ptr() as usize);
    attrs(hdc).meta = Some(alloc::vec![r]);
    crate::gdi32::SelectClipRgn(h, 0);
    kind
}

/// GetMetaRgn(hdc, hrgn): 1 with the meta region copied, 0 if none.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetMetaRgn(h: u32, r: u32) -> i32 {
    let hdc = h16(h);
    if dc(hdc).is_none() || r == 0 {
        return 0;
    }
    match &attrs(hdc).meta {
        Some(m) => (crate::region::set(h16(r), m.clone()) != 0) as i32,
        None => 0,
    }
}

/// GetRandomRgn(hdc, hrgn, which): SYSRGN (4) the DC's visible area in
/// screen coordinates (its clip box there); 1 CLIPRGN and 3 APIRGN its
/// clip box; 2 METARGN the meta region. 1 with the region, 0 if none.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetRandomRgn(h: u32, r: u32, which: i32) -> i32 {
    let hdc = h16(h);
    if dc(hdc).is_none() || r == 0 {
        return -1;
    }
    let mut b = [0i32; 4];
    match which {
        2 => return GetMetaRgn(h, r),
        1 | 3 | 4 => {
            if crate::gdi32::GetClipBox(h, b.as_mut_ptr() as usize) == 0 {
                return -1;
            }
            if which == 4 {
                let mut o = (0i32, 0i32);
                if let Some(org) = gdi::dc_origin(hdc) {
                    o = org;
                }
                b = [b[0] + o.0, b[1] + o.1, b[2] + o.0, b[3] + o.1];
            }
            (crate::region::set(h16(r), alloc::vec![b]) != 0) as i32
        }
        _ => -1,
    }
}

// ---- Colour spaces, ICM and the gamma ramp ----

/// The stock colour space (sRGB) and those made: their LOGCOLORSPACE.
const STOCK_COLOR_SPACE: u32 = 0x00cc_0001;
static SPACES: crate::Global<Vec<Option<Vec<u8>>>> = crate::Global::new(Vec::new());

fn space_handle(i: usize) -> u32 {
    0x00cc_0002 + i as u32
}

fn space(h: u32) -> Option<&'static Vec<u8>> {
    let i = h.checked_sub(0x00cc_0002)? as usize;
    SPACES.get().get(i)?.as_ref()
}

/// CreateColorSpace(A/W)(LOGCOLORSPACE): kept as given (A 328 bytes, W
/// 588).
fn create_color_space(p: *const u8, wide: bool) -> u32 {
    if p.is_null() {
        return 0;
    }
    let n = if wide { 588 } else { 328 };
    let v = unsafe { core::slice::from_raw_parts(p, n) }.to_vec();
    let s = SPACES.get();
    s.push(Some(v));
    space_handle(s.len() - 1)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateColorSpaceA(p: *const u8) -> usize {
    crate::handle(create_color_space(p, false))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateColorSpaceW(p: *const u8) -> usize {
    crate::handle(create_color_space(p, true))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeleteColorSpace(h: u32) -> i32 {
    if h == STOCK_COLOR_SPACE {
        return 1;
    }
    let Some(i) = h.checked_sub(0x00cc_0002).map(|i| i as usize) else { return 0 };
    match SPACES.get().get_mut(i) {
        Some(s @ Some(_)) => {
            *s = None;
            1
        }
        _ => 0,
    }
}

/// SetColorSpace(hdc, space): the previous one back.
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetColorSpace(h: u32, s: u32) -> usize {
    if dc(h16(h)).is_none() || (s != STOCK_COLOR_SPACE && space(s).is_none()) {
        return 0;
    }
    crate::handle(core::mem::replace(&mut attrs(h16(h)).color_space, s))
}

/// GetLogColorSpace(A/W)(space, LOGCOLORSPACE, n): as made; the stock
/// one sRGB (LCS_sRGB, LCS_GM_IMAGES).
fn log_color_space(h: u32, p: *mut u8, n: u32, wide: bool) -> i32 {
    let size = if wide { 588 } else { 328 };
    if p.is_null() || n < size as u32 {
        return 0;
    }
    let v = if h == STOCK_COLOR_SPACE {
        let mut v = alloc::vec![0u8; size];
        // lcsSignature 'PSOC', lcsVersion 0x400, lcsSize, lcsCSType
        // LCS_sRGB, lcsIntent LCS_GM_IMAGES.
        v[0..4].copy_from_slice(&0x5053_4f43u32.to_le_bytes());
        v[4..8].copy_from_slice(&0x400u32.to_le_bytes());
        v[8..12].copy_from_slice(&(size as u32).to_le_bytes());
        v[12..16].copy_from_slice(&0x7352_4742u32.to_le_bytes());
        v[16..20].copy_from_slice(&4u32.to_le_bytes());
        v
    } else {
        match space(h) {
            Some(v) => v.clone(),
            None => return 0,
        }
    };
    unsafe { core::ptr::copy_nonoverlapping(v.as_ptr(), p, size.min(v.len())) };
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetLogColorSpaceA(h: u32, p: *mut u8, n: u32) -> i32 {
    log_color_space(h, p, n, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetLogColorSpaceW(h: u32, p: *mut u8, n: u32) -> i32 {
    log_color_space(h, p, n, true)
}

/// CheckColorsInGamut(hdc, RGBTRIPLE[], out, n): every colour is in
/// gamut (each byte 0).
#[unsafe(no_mangle)]
pub extern "stdcall" fn CheckColorsInGamut(h: u32, _c: usize, out: *mut u8, n: u32) -> i32 {
    if dc(h16(h)).is_none() || out.is_null() {
        return 0;
    }
    unsafe { core::ptr::write_bytes(out, 0, n as usize) };
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ColorCorrectPalette(h: u32, _pal: u32, _first: u32, _n: u32) -> i32 {
    dc(h16(h)).is_some() as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ColorMatchToTarget(h: u32, t: u32, _a: u32) -> i32 {
    (dc(h16(h)).is_some() && dc(h16(t)).is_some()) as i32
}

/// EnumICMProfiles: there are no colour profiles (-1).
#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumICMProfilesA(_h: u32, _f: usize, _lp: usize) -> i32 {
    -1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumICMProfilesW(_h: u32, _f: usize, _lp: usize) -> i32 {
    -1
}

/// GetICMProfile: no profile is installed.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetICMProfileA(_h: u32, n: usize, _p: usize) -> i32 {
    if n != 0 {
        crate::wr32(n, 0, 0);
    }
    crate::fail(2, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetICMProfileW(h: u32, n: usize, p: usize) -> i32 {
    GetICMProfileA(h, n, p)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetICMProfileA(h: u32, _p: usize) -> i32 {
    dc(h16(h)).is_some() as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetICMProfileW(h: u32, _p: usize) -> i32 {
    dc(h16(h)).is_some() as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn UpdateICMRegKeyA(_r: u32, _cm: usize, _f: usize, _c: u32) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn UpdateICMRegKeyW(_r: u32, _cm: usize, _f: usize, _c: u32) -> i32 {
    1
}

/// The display's gamma ramp (3 x 256 WORDs): the identity until set;
/// SetDeviceGammaRamp keeps it (the display is not changed).
static GAMMA: crate::Global<Option<[u16; 768]>> = crate::Global::new(None);

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetDeviceGammaRamp(h: u32, p: *mut u16) -> i32 {
    if dc(h16(h)).is_none() || p.is_null() {
        return 0;
    }
    let ramp = GAMMA.get().unwrap_or_else(|| core::array::from_fn(|i| ((i % 256) as u16) * 257));
    unsafe { core::ptr::copy_nonoverlapping(ramp.as_ptr(), p, 768) };
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetDeviceGammaRamp(h: u32, p: *const u16) -> i32 {
    if dc(h16(h)).is_none() || p.is_null() {
        return 0;
    }
    let mut r = [0u16; 768];
    unsafe { core::ptr::copy_nonoverlapping(p, r.as_mut_ptr(), 768) };
    *GAMMA.get() = Some(r);
    1
}

// ---- Paths: the calls (path.rs keeps them) ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn BeginPath(h: u32) -> i32 {
    let hdc = h16(h);
    crate::emf::path(hdc, crate::emf::BEGIN_PATH);
    if dc(hdc).is_none() {
        return 0;
    }
    path::begin(hdc);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EndPath(h: u32) -> i32 {
    crate::emf::path(h16(h), crate::emf::END_PATH);
    if path::end(h16(h)) { 1 } else { crate::fail(1003, 0) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AbortPath(h: u32) -> i32 {
    path::abort(h16(h));
    dc(h16(h)).is_some() as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CloseFigure(h: u32) -> i32 {
    crate::emf::path(h16(h), crate::emf::CLOSE_FIGURE);
    if path::close_figure(h16(h)) { 1 } else { crate::fail(1003, 0) }
}

/// Draw the closed path's figures with the pen and/or the brush, then
/// discard it.
fn draw_path(h: u32, stroke: bool, fill: bool) -> i32 {
    if crate::tracing() {
        crate::trace(format_args!("W32 path {h:#x} {:?} pen {:?}", path::closed(h16(h)).map(|p| path::figures(p)), gdi::dc(h16(h)).map(|d| (gdi::pen_color(d), d.s.rop2, gdi::stretch_mode(h16(h))))));
    }
    let hdc = h16(h);
    let Some(p) = path::take(hdc) else { return crate::fail(1003, 0) };
    let figs = path::figures(&p);
    let Some(d) = dc(hdc) else { return 0 };
    let (pen, brush) = (d.s.pen, d.s.brush);
    // The stock NULL_PEN (8) and NULL_BRUSH (5).
    let null = |i: u16| gdi::OBJ_BASE + 2 * i;
    crate::gdi32::drawing(hdc, hdc, || {
        if fill {
            let polys: Vec<Vec<(i32, i32)>> = figs.iter().map(|f| f.0.clone()).filter(|f| f.len() >= 3).collect();
            if let Some(d) = dc(hdc) {
                if !stroke {
                    d.s.pen = null(8);
                }
            }
            gdi::poly_poly(hdc, &polys);
            if let Some(d) = dc(hdc) {
                d.s.pen = pen;
            }
            if stroke {
                // poly_poly closed them; the open figures' outlines are
                // closed too, as Windows strokes a filled path.
                return 1;
            }
        }
        if stroke {
            if let Some(d) = dc(hdc) {
                d.s.brush = null(5);
            }
            for (pts, close) in &figs {
                if pts.len() >= 2 {
                    gdi::poly(hdc, pts, false, *close);
                }
            }
            if let Some(d) = dc(hdc) {
                d.s.brush = brush;
            }
        }
        1
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn StrokePath(h: u32) -> i32 {
    crate::emf::path(h16(h), crate::emf::STROKE_PATH);
    draw_path(h, true, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FillPath(h: u32) -> i32 {
    crate::emf::path(h16(h), crate::emf::FILL_PATH);
    draw_path(h, false, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn StrokeAndFillPath(h: u32) -> i32 {
    crate::emf::path(h16(h), crate::emf::STROKE_AND_FILL_PATH);
    draw_path(h, true, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FlattenPath(h: u32) -> i32 {
    if path::flatten(h16(h)) { 1 } else { crate::fail(1003, 0) }
}

/// WidenPath: the path as the selected pen would draw it.
#[unsafe(no_mangle)]
pub extern "stdcall" fn WidenPath(h: u32) -> i32 {
    let hdc = h16(h);
    let w = dc(hdc).and_then(|d| gdi::pen_color(d)).map_or(1, |(_, w)| w);
    if path::widen(hdc, w) { 1 } else { crate::fail(1003, 0) }
}

/// The closed path's region (its figures filled with the DC's fill
/// mode), the path discarded.
fn path_region(hdc: u16) -> Option<Vec<[i32; 4]>> {
    let p = path::take(hdc)?;
    let mode = dc(hdc).map_or(1, |d| d.s.poly_fill);
    let polys: Vec<Vec<(i32, i32)>> = path::figures(&p).into_iter().map(|f| f.0).filter(|f| f.len() >= 3).collect();
    Some(crate::region::polygons(&polys, mode))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PathToRegion(h: u32) -> usize {
    match path_region(h16(h)) {
        Some(r) => crate::handle(crate::region::new(r) as u32),
        None => crate::fail(1003, 0),
    }
}

/// SelectClipPath(hdc, mode): the path's region combined with the clip
/// region (ExtSelectClipRgn's modes).
#[unsafe(no_mangle)]
pub extern "stdcall" fn SelectClipPath(h: u32, mode: i32) -> i32 {
    crate::emf::select_clip_path(h16(h), mode);
    let Some(r) = path_region(h16(h)) else { return crate::fail(1003, 0) };
    let rgn = crate::region::new(r) as u32;
    let ok = crate::gdi32::ExtSelectClipRgn(h, rgn, mode);
    crate::gdi32::DeleteObject(rgn);
    (ok != 0) as i32
}

// ---- Undocumented calls programs and UXTHEME use ----

/// GetCharABCWidthsFloatI(hdc, first, n, indices, ABCFLOAT[]): by glyph
/// index, from GetCharABCWidthsI's whole pels.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCharABCWidthsFloatI(h: u32, first: u32, n: u32, gi: u32, p: *mut f32) -> i32 {
    if p.is_null() {
        return 0;
    }
    let mut abc = alloc::vec![0i32; 3 * n as usize];
    if crate::glyph::GetCharABCWidthsI(h, first, n, gi as usize, abc.as_mut_ptr() as usize) == 0 {
        return 0;
    }
    for (i, v) in abc.iter().enumerate() {
        unsafe { p.add(i).write_unaligned(*v as f32) };
    }
    1
}

/// GetTransform(hdc, which, XFORM): the world and page transforms are
/// the identity here (no world transforms).
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetTransform(h: u32, _which: u32, x: *mut f32) -> i32 {
    if dc(h16(h)).is_none() || x.is_null() {
        return 0;
    }
    for (i, v) in [1.0f32, 0.0, 0.0, 1.0, 0.0, 0.0].iter().enumerate() {
        unsafe { x.add(i).write_unaligned(*v) };
    }
    1
}

/// PolyPatBlt(hdc, rop, PATRECT[], n, mode): PatBlt of each rectangle
/// (x, y, width, height, brush; a NULL brush is the DC's).
#[unsafe(no_mangle)]
pub extern "stdcall" fn PolyPatBlt(h: u32, rop: u32, p: u32, n: u32, _mode: u32) -> i32 {
    if dc(h16(h)).is_none() || p == 0 {
        return 0;
    }
    for i in 0..n {
        let o = p + 20 * i;
        let br = crate::rd32(o as usize, 16);
        let old = if br != 0 { crate::gdi32::SelectObject(h, br) } else { 0 };
        crate::gdi32::PatBlt(h, crate::rd32(o as usize, 0) as i32, crate::rd32(o as usize, 4) as i32, crate::rd32(o as usize, 8) as i32, crate::rd32(o as usize, 12) as i32, rop);
        if old != 0 {
            crate::gdi32::SelectObject(h, old as u32);
        }
    }
    1
}

/// GdiGetCharDimensions(hdc, TEXTMETRICW or NULL, &height): the average
/// width of the alphabet (as USER sizes dialogs), the text height.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GdiGetCharDimensions(h: u32, tm: usize, height: usize) -> i32 {
    let hdc = h16(h);
    if dc(hdc).is_none() {
        return 0;
    }
    let mut t = [0u8; 60];
    crate::gdi32::GetTextMetricsW(h, t.as_mut_ptr() as usize);
    if tm != 0 {
        unsafe { core::ptr::copy_nonoverlapping(t.as_ptr(), tm as *mut u8, 60) };
    }
    if height != 0 {
        crate::wr32(height, 0, u32::from_le_bytes([t[0], t[1], t[2], t[3]]));
    }
    let abc = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
    (gdi::text_width(hdc, abc) + 26) / 52
}

/// MirrorRgn(hwnd, hrgn): the region flipped left to right across the
/// window's width.
#[unsafe(no_mangle)]
pub extern "stdcall" fn MirrorRgn(hwnd: u32, r: u32) -> i32 {
    let mut wr = [0i32; 4];
    if crate::user32::GetWindowRect(hwnd, wr.as_mut_ptr() as usize) == 0 {
        return 0;
    }
    let w = wr[2] - wr[0];
    let Some(rects) = crate::region::rects(h16(r)) else { return 0 };
    let m: Vec<[i32; 4]> = rects.iter().map(|x| [w - x[2], x[1], w - x[0], x[3]]).collect();
    (crate::region::set(h16(r), m) != 0) as i32
}

/// GetCharWidthInfo(hdc, CHWIDTHINFO): the font's most negative A and C
/// widths (0 if none overhang) and its narrowest advance, over code page
/// 1252's characters (a raster face's A and C are 0).
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCharWidthInfo(h: u32, p: usize) -> i32 {
    let hdc = h16(h);
    if dc(hdc).is_none() || p == 0 {
        return 0;
    }
    let (mut neg_a, mut neg_c, mut min_d) = (0i32, 0i32, i32::MAX);
    for c in 0x20..=0xffu32 {
        let (a, _, cc) = crate::glyph::char_abc(hdc, c, false).unwrap_or((0, 0, 0));
        neg_a = neg_a.min(a);
        neg_c = neg_c.min(cc);
        let d = gdi::char_width_of(hdc, c, false);
        if d > 0 {
            min_d = min_d.min(d);
        }
    }
    crate::wr32(p, 0, neg_a as u32);
    crate::wr32(p, 4, neg_c as u32);
    crate::wr32(p, 8, if min_d == i32::MAX { 0 } else { min_d } as u32);
    1
}

/// GetFontRealizationInfo(hdc, FONT_REALIZATION_INFO): its size (16, or
/// 24 with the file count, face index and simulations), flags (1: an
/// outline font), the cache number and instance (the font's handle),
/// and for 24 one file, face 0, and the bold (1) and italic (2) PM
/// simulates (a face without its own bold or italic file).
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetFontRealizationInfo(h: u32, p: usize) -> i32 {
    let hdc = h16(h);
    let Some(d) = dc(hdc) else { return 0 };
    if p == 0 {
        return 0;
    }
    let size = crate::rd32(p, 0);
    if size != 16 && size != 24 {
        return 0;
    }
    let font = d.s.font;
    let f = match gdi::obj(font) {
        Some(gdi::Obj::Font(f)) => f,
        _ => gdi::sys_font(),
    };
    let outline = gdi::wface_of(f.wface).tt;
    crate::wr32(p, 4, outline as u32);
    crate::wr32(p, 8, 0);
    crate::wr32(p, 12, font as u32);
    if size == 24 {
        crate::wr32(p, 16, 1);
        let real = crate::glyph::real_style(hdc);
        let want = (f.weight >= 600) as u32 | (f.italic as u32) << 1;
        let sims = want & !real.unwrap_or(want);
        crate::wr32(p, 20, sims << 16);
    }
    1
}

/// The face names fonts were asked for (CreateFont's), by handle.
static ALIASES: crate::Global<BTreeMap<u16, Vec<u8>>> = crate::Global::new(BTreeMap::new());

pub fn set_alias(h: u16, face: &[u8]) {
    let n = &face[..face.iter().position(|&c| c == 0).unwrap_or(face.len())];
    let n = n.trim_ascii();
    if n.is_empty() {
        ALIASES.get().remove(&h);
    } else {
        ALIASES.get().insert(h, n.to_vec());
    }
}

pub fn alias(h: u16) -> Option<Vec<u8>> {
    ALIASES.get().get(&h).cloned()
}

pub fn forget_alias(h: u16) {
    ALIASES.get().remove(&h);
}

/// GetTextFaceAliasW(hdc, n, buffer): the face name the DC's font was
/// asked for when it is drawn with another face ("MS Shell Dlg" drawn as
/// MS Sans Serif), else GetTextFace's.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetTextFaceAliasW(h: u32, n: i32, p: usize) -> i32 {
    crate::gdi32::text_face_as(h, n, p, true, true)
}

/// GetFontAssocStatus(hdc): no font association (the DBCS fonts Windows
/// links to an ANSI one): 0.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetFontAssocStatus(h: u32) -> u32 {
    let _ = dc(h16(h));
    0
}
