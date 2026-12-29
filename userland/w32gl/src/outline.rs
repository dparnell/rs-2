//! wglUseFontOutlinesA/W: display lists of a DC's font's glyphs as
//! geometry, as Windows' OPENGL32 makes them. Each glyph's outline comes
//! from W32USER's GetGlyphOutline (GGO_NATIVE) in the DC's font, scaled
//! so the em is 1.0. Curves are flattened to within `deviation` (in those
//! units). WGL_FONT_POLYGONS: the glyph's face tessellated by GLU at z 0
//! (normal +z); with `extrusion`, its back at z -extrusion (normal -z) and
//! the sides between, each quad with its outward normal.
//! WGL_FONT_LINES: each contour a line loop (and again at the back with
//! `extrusion`). Every list ends by moving x on by the glyph's advance;
//! GLYPHMETRICSFLOAT gets each glyph's box, origin and advance.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicPtr, Ordering};

use gpi::math::sqrt;
use gpi::ttf::Op;

use crate::exports;

macro_rules! call {
    ($f:expr, ($($t:ty),*) -> $r:ty, $($a:expr),*) => {{
        let f: extern "stdcall" fn($($t),*) -> $r = unsafe { core::mem::transmute($f) };
        f($($a),*)
    }};
}

macro_rules! gl {
    ($name:ident, ($($t:ty),*), $($a:expr),*) => {{
        let f: extern "C" fn() = exports::$name;
        let f: extern "stdcall" fn($($t),*) = unsafe { core::mem::transmute(f) };
        f($($a),*)
    }};
}

macro_rules! glr {
    ($name:ident, ($($t:ty),*) -> $r:ty, $($a:expr),*) => {{
        let f: extern "C" fn() = exports::$name;
        let f: extern "stdcall" fn($($t),*) -> $r = unsafe { core::mem::transmute(f) };
        f($($a),*)
    }};
}

fn addr(f: extern "C" fn()) -> usize {
    f as usize
}

const GL_COMPILE: u32 = 0x1300;
const GL_LINE_LOOP: u32 = 0x0002;
const GL_QUADS: u32 = 0x0007;
const GLU_TESS_BEGIN: u32 = 100100;
const GLU_TESS_VERTEX: u32 = 100101;
const GLU_TESS_END: u32 = 100102;
const GLU_TESS_COMBINE: u32 = 100105;
const GLU_TESS_WINDING_RULE: u32 = 100140;
const GLU_TESS_WINDING_NONZERO: f64 = 100131.0;
const WGL_FONT_POLYGONS: u32 = 1;

/// W32USER's `name` (stdcall), 0 if not there.
fn user(name: &[u8]) -> usize {
    let mut m = 0u32;
    let mut p = 0usize;
    unsafe {
        if os2::DosQueryModuleHandle(c"W32USER".as_ptr().cast(), &mut m) != 0
            || os2::DosQueryProcAddr(m, 0, name.as_ptr(), &mut p) != 0
        {
            return 0;
        }
    }
    p
}

const GGO_NATIVE: u32 = 2;
const TT_PRIM_LINE: u16 = 1;
const TT_PRIM_QSPLINE: u16 = 2;

/// A glyph's outline (em units) and advance from GetGlyphOutline
/// (`f`, A or W) in the DC's font, an em `em` pels high: TTPOLYGONHEADERs
/// and their TTPOLYCURVEs, POINTFX 16.16 pels.
fn native(f: usize, hdc: u32, ch: u32, em: f64) -> Option<(Vec<Op>, f64)> {
    // Through a MAT2 that makes the em about 1024 pels, so the advance
    // (whole pels) is precise.
    let k = (1024.0 / em).clamp(1.0, 30000.0);
    let kf = (k * 65536.0) as u32;
    let mat: [u32; 4] = [kf, 0, 0, kf];
    let em = em * kf as f64 / 65536.0;
    let mut gm = [0u32; 5];
    let get = |cb: u32, buf: *mut u8, gm: *mut u32| {
        call!(f, (u32, u32, u32, *mut u32, u32, *mut u8, *const u32) -> u32, hdc, ch, GGO_NATIVE, gm, cb, buf, mat.as_ptr())
    };
    let n = get(0, core::ptr::null_mut(), gm.as_mut_ptr());
    if n == u32::MAX {
        return None;
    }
    let mut b = alloc::vec![0u8; n as usize];
    if n > 0 && get(n, b.as_mut_ptr(), gm.as_mut_ptr()) == u32::MAX {
        return None;
    }
    let adv = (gm[4] as u16 as i16) as f64 / em;
    let u16at = |o: usize| u16::from_le_bytes([b[o], b[o + 1]]);
    let fx = |o: usize| i32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]]) as f64 / 65536.0 / em;
    let pt = |o: usize| (fx(o), fx(o + 4));
    let mut ops = Vec::new();
    let mut pos = 0usize;
    while pos + 16 <= b.len() {
        let cb = u32::from_le_bytes([b[pos], b[pos + 1], b[pos + 2], b[pos + 3]]) as usize;
        let end = (pos + cb).min(b.len());
        if cb < 16 {
            break;
        }
        ops.push(Op::M(pt(pos + 8)));
        let mut p = pos + 16;
        while p + 4 <= end {
            let (kind, k) = (u16at(p), u16at(p + 2) as usize);
            let pts: Vec<(f64, f64)> = (0..k).filter(|i| p + 4 + 8 * i + 8 <= end).map(|i| pt(p + 4 + 8 * i)).collect();
            match kind {
                TT_PRIM_LINE => ops.extend(pts.iter().map(|&q| Op::L(q))),
                // Off-curve points, the last on the curve; between two
                // off-curve ones, the on-curve point is their middle.
                TT_PRIM_QSPLINE => {
                    for i in 0..pts.len().saturating_sub(1) {
                        let e = if i + 2 == pts.len() {
                            pts[i + 1]
                        } else {
                            ((pts[i].0 + pts[i + 1].0) / 2.0, (pts[i].1 + pts[i + 1].1) / 2.0)
                        };
                        ops.push(Op::Q(pts[i], e));
                    }
                }
                _ => {
                    for c in pts.chunks_exact(3) {
                        ops.push(Op::C(c[0], c[1], c[2]));
                    }
                }
            }
            p += 4 + 8 * k;
        }
        pos += cb;
    }
    Some((ops, adv))
}

/// A glyph's contours, curves flattened to within `dev`; each without
/// its closing point, and without repeated points.
fn contours(ops: &[Op], dev: f64) -> Vec<Vec<(f64, f64)>> {
    let mut out: Vec<Vec<(f64, f64)>> = Vec::new();
    let mut at = (0.0, 0.0);
    let push = |out: &mut Vec<Vec<(f64, f64)>>, p: (f64, f64)| {
        if let Some(c) = out.last_mut() {
            if c.last().is_none_or(|&q| (q.0 - p.0).abs() > 1e-9 || (q.1 - p.1).abs() > 1e-9) {
                c.push(p);
            }
        }
    };
    let steps = |m: f64| -> usize { (sqrt(m / dev) as usize + 1).clamp(1, 64) };
    for &op in ops {
        match op {
            Op::M(p) => {
                out.push(Vec::new());
                at = p;
                push(&mut out, at);
            }
            Op::L(p) => {
                at = p;
                push(&mut out, at);
            }
            Op::Q(c, p) => {
                // The chord's error at step h: |p0 - 2c + p| h² / 4.
                let a = (at.0 - 2.0 * c.0 + p.0, at.1 - 2.0 * c.1 + p.1);
                let n = steps(sqrt(a.0 * a.0 + a.1 * a.1) / 4.0);
                for k in 1..=n {
                    let u = k as f64 / n as f64;
                    let v = 1.0 - u;
                    let q = (v * v * at.0 + 2.0 * v * u * c.0 + u * u * p.0, v * v * at.1 + 2.0 * v * u * c.1 + u * u * p.1);
                    push(&mut out, q);
                }
                at = p;
            }
            Op::C(c1, c2, p) => {
                let d1 = (at.0 - 2.0 * c1.0 + c2.0, at.1 - 2.0 * c1.1 + c2.1);
                let d2 = (c1.0 - 2.0 * c2.0 + p.0, c1.1 - 2.0 * c2.1 + p.1);
                let m = sqrt((d1.0 * d1.0 + d1.1 * d1.1).max(d2.0 * d2.0 + d2.1 * d2.1));
                let n = steps(m * 0.75);
                for k in 1..=n {
                    let u = k as f64 / n as f64;
                    let v = 1.0 - u;
                    let (a, b, c, d) = (v * v * v, 3.0 * v * v * u, 3.0 * v * u * u, u * u * u);
                    push(&mut out, (a * at.0 + b * c1.0 + c * c2.0 + d * p.0, a * at.1 + b * c1.1 + c * c2.1 + d * p.1));
                }
                at = p;
            }
        }
    }
    for c in out.iter_mut() {
        while c.len() > 1 && {
            let (a, b) = (c[0], c[c.len() - 1]);
            (a.0 - b.0).abs() < 1e-9 && (a.1 - b.1).abs() < 1e-9
        } {
            c.pop();
        }
    }
    out.retain(|c| c.len() >= 3);
    out
}

/// The vertices GLU_TESS_COMBINE made for the polygon being tessellated.
static COMBINED: AtomicPtr<Vec<Box<[f64; 3]>>> = AtomicPtr::new(core::ptr::null_mut());

extern "stdcall" fn combine(coords: *const f64, _d: *const u32, _w: *const f32, out: *mut usize) {
    let v = Box::new(unsafe { [*coords, *coords.add(1), *coords.add(2)] });
    let p = &*v as *const [f64; 3] as usize;
    let list = COMBINED.load(Ordering::Acquire);
    if !list.is_null() {
        unsafe { (*list).push(v) };
    } else {
        Box::leak(v);
    }
    unsafe { *out = p };
}

/// The glyph's face at z, facing +z (`front`) or -z, tessellated.
fn face(tess: usize, cs: &[Vec<(f64, f64)>], z: f64, front: bool) {
    let verts: Vec<Vec<[f64; 3]>> = cs.iter().map(|c| c.iter().map(|&(x, y)| [x, y, z]).collect()).collect();
    let nz = if front { 1.0 } else { -1.0 };
    gl!(glNormal3f, (f32, f32, f32), 0.0, 0.0, nz as f32);
    gl!(gluTessNormal, (usize, f64, f64, f64), tess, 0.0, 0.0, nz);
    let mut made: Vec<Box<[f64; 3]>> = Vec::new();
    COMBINED.store(&mut made, Ordering::Release);
    gl!(gluTessBeginPolygon, (usize, usize), tess, 0);
    for c in &verts {
        gl!(gluTessBeginContour, (usize), tess);
        for v in c {
            gl!(gluTessVertex, (usize, *const f64, *const f64), tess, v.as_ptr(), v.as_ptr());
        }
        gl!(gluTessEndContour, (usize), tess);
    }
    gl!(gluTessEndPolygon, (usize), tess);
    COMBINED.store(core::ptr::null_mut(), Ordering::Release);
    drop(made);
}

/// The sides between z 0 and z -e: the outline's left of travel is
/// outside (TrueType fills on the right).
fn sides(cs: &[Vec<(f64, f64)>], e: f32) {
    gl!(glBegin, (u32), GL_QUADS);
    for c in cs {
        for i in 0..c.len() {
            let (a, b) = (c[i], c[(i + 1) % c.len()]);
            let (dx, dy) = (b.0 - a.0, b.1 - a.1);
            let l = sqrt(dx * dx + dy * dy);
            if l == 0.0 {
                continue;
            }
            gl!(glNormal3f, (f32, f32, f32), (-dy / l) as f32, (dx / l) as f32, 0.0);
            gl!(glVertex3f, (f32, f32, f32), a.0 as f32, a.1 as f32, 0.0);
            gl!(glVertex3f, (f32, f32, f32), a.0 as f32, a.1 as f32, -e);
            gl!(glVertex3f, (f32, f32, f32), b.0 as f32, b.1 as f32, -e);
            gl!(glVertex3f, (f32, f32, f32), b.0 as f32, b.1 as f32, 0.0);
        }
    }
    gl!(glEnd, (), );
}

fn loops(cs: &[Vec<(f64, f64)>], z: f32) {
    for c in cs {
        gl!(glBegin, (u32), GL_LINE_LOOP);
        for &(x, y) in c {
            gl!(glVertex3f, (f32, f32, f32), x as f32, y as f32, z);
        }
        gl!(glEnd, (), );
    }
}

#[allow(clippy::too_many_arguments)]
pub extern "C" fn use_font_outlines(hdc: u32, first: u32, count: u32, base: u32, dev: f32, ext: f32, format: u32, gmf: *mut f32, wide: u32) -> u32 {
    // The em: TEXTMETRIC's height less its internal leading.
    let metrics = user(b"GetTextMetricsA\0");
    let glyph = user(if wide != 0 { b"GetGlyphOutlineW\0" } else { b"GetGlyphOutlineA\0" });
    if metrics == 0 || glyph == 0 || hdc == 0 {
        return 0;
    }
    let mut tm = [0i32; 16];
    if call!(metrics, (u32, *mut i32) -> i32, hdc, tm.as_mut_ptr()) == 0 {
        return 0;
    }
    let em = (tm[0] - tm[3]).max(1) as f64;
    let dev = if dev > 0.0 { dev as f64 } else { 0.005 };
    let ext = ext.max(0.0);
    let polygons = format == WGL_FONT_POLYGONS;

    let tess = if polygons { glr!(gluNewTess, () -> usize,) } else { 0 };
    if polygons {
        if tess == 0 {
            return 0;
        }
        gl!(gluTessCallback, (usize, u32, usize), tess, GLU_TESS_BEGIN, addr(exports::glBegin));
        gl!(gluTessCallback, (usize, u32, usize), tess, GLU_TESS_VERTEX, addr(exports::glVertex3dv));
        gl!(gluTessCallback, (usize, u32, usize), tess, GLU_TESS_END, addr(exports::glEnd));
        gl!(gluTessCallback, (usize, u32, usize), tess, GLU_TESS_COMBINE, combine as *const () as usize);
        gl!(gluTessProperty, (usize, u32, f64), tess, GLU_TESS_WINDING_RULE, GLU_TESS_WINDING_NONZERO);
    }
    for i in 0..count {
        let c = first + i;
        let Some((ops, adv)) = native(glyph, hdc, if wide != 0 { c & 0xffff } else { c & 0xff }, em) else {
            if polygons {
                gl!(gluDeleteTess, (usize), tess);
            }
            return 0;
        };
        let cs = contours(&ops, dev);
        gl!(glNewList, (u32, u32), base + i, GL_COMPILE);
        if polygons {
            face(tess, &cs, 0.0, true);
            if ext > 0.0 {
                face(tess, &cs, -ext as f64, false);
                sides(&cs, ext);
            }
        } else {
            gl!(glNormal3f, (f32, f32, f32), 0.0, 0.0, 1.0);
            loops(&cs, 0.0);
            if ext > 0.0 {
                loops(&cs, -ext);
            }
        }
        gl!(glTranslatef, (f32, f32, f32), adv as f32, 0.0, 0.0);
        gl!(glEndList, (), );
        if !gmf.is_null() {
            // GLYPHMETRICSFLOAT: black box x, y; origin (left, top);
            // cell increment x, y.
            let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
            for &(x, y) in cs.iter().flatten() {
                (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
            }
            if x0 > x1 {
                (x0, y0, x1, y1) = (0.0, 0.0, 0.0, 0.0);
            }
            let m = [x1 - x0, y1 - y0, x0, y1, adv, 0.0];
            for (k, v) in m.iter().enumerate() {
                unsafe { *gmf.add(6 * i as usize + k) = *v as f32 };
            }
        }
    }
    if polygons {
        gl!(gluDeleteTess, (usize), tess);
    }
    1
}
