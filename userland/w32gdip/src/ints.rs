//! The functions that take whole numbers (their names end in I): each is
//! the one with fractions after a conversion.

use alloc::vec::Vec;

use gdip::geom::Path;
use gdip::region::Region;

use crate::attrs::Attrs;
use crate::brush::{self, Brush};
use crate::font::{self, Family, Format};
use crate::graphics::{self, Graphics};
use crate::image::Image;
use crate::pen::Pen;
use crate::*;

fn point(p: &PointI) -> PointF {
    PointF { x: p.x as f32, y: p.y as f32 }
}

fn area(r: &RectI) -> RectF {
    RectF { x: r.x as f32, y: r.y as f32, w: r.w as f32, h: r.h as f32 }
}

fn whole(p: PointF) -> PointI {
    PointI { x: libm::rintf(p.x) as i32, y: libm::rintf(p.y) as i32 }
}

/// A rectangle of whole numbers round one that is not.
fn round(r: RectF) -> RectI {
    let (x, y) = (libm::floorf(r.x) as i32, libm::floorf(r.y) as i32);
    RectI { x, y, w: libm::ceilf(r.x + r.w) as i32 - x, h: libm::ceilf(r.y + r.h) as i32 - y }
}

fn points(p: *const PointI, n: i32) -> Option<Vec<PointF>> {
    many(p, n).map(|v| v.iter().map(point).collect())
}

fn areas(r: *const RectI, n: i32) -> Option<Vec<RectF>> {
    many(r, n).map(|v| v.iter().map(area).collect())
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAddPathArcI(p: *mut Path, x: i32, y: i32, w: i32, h: i32, a: f32, s: f32) -> Status {
    path::GdipAddPathArc(p, x as f32, y as f32, w as f32, h as f32, a, s)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAddPathBezierI(p: *mut Path, a: i32, b: i32, c: i32, d: i32, e: i32, f: i32, g: i32, h: i32) -> Status {
    path::GdipAddPathBezier(p, a as f32, b as f32, c as f32, d as f32, e as f32, f as f32, g as f32, h as f32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAddPathBeziersI(p: *mut Path, q: *const PointI, n: i32) -> Status {
    let Some(q) = points(q, n) else { return INVALID };
    path::GdipAddPathBeziers(p, q.as_ptr(), n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAddPathClosedCurve2I(p: *mut Path, q: *const PointI, n: i32, t: f32) -> Status {
    let Some(q) = points(q, n) else { return INVALID };
    path::GdipAddPathClosedCurve2(p, q.as_ptr(), n, t)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAddPathClosedCurveI(p: *mut Path, q: *const PointI, n: i32) -> Status {
    let Some(q) = points(q, n) else { return INVALID };
    path::GdipAddPathClosedCurve(p, q.as_ptr(), n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAddPathCurve2I(p: *mut Path, q: *const PointI, n: i32, t: f32) -> Status {
    let Some(q) = points(q, n) else { return INVALID };
    path::GdipAddPathCurve2(p, q.as_ptr(), n, t)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAddPathCurve3I(p: *mut Path, q: *const PointI, n: i32, from: i32, segs: i32, t: f32) -> Status {
    let Some(q) = points(q, n) else { return INVALID };
    path::GdipAddPathCurve3(p, q.as_ptr(), n, from, segs, t)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAddPathCurveI(p: *mut Path, q: *const PointI, n: i32) -> Status {
    let Some(q) = points(q, n) else { return INVALID };
    path::GdipAddPathCurve(p, q.as_ptr(), n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAddPathEllipseI(p: *mut Path, x: i32, y: i32, w: i32, h: i32) -> Status {
    path::GdipAddPathEllipse(p, x as f32, y as f32, w as f32, h as f32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAddPathLine2I(p: *mut Path, q: *const PointI, n: i32) -> Status {
    let Some(q) = points(q, n) else { return INVALID };
    path::GdipAddPathLine2(p, q.as_ptr(), n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAddPathLineI(p: *mut Path, x: i32, y: i32, u: i32, v: i32) -> Status {
    path::GdipAddPathLine(p, x as f32, y as f32, u as f32, v as f32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAddPathPieI(p: *mut Path, x: i32, y: i32, w: i32, h: i32, a: f32, s: f32) -> Status {
    path::GdipAddPathPie(p, x as f32, y as f32, w as f32, h as f32, a, s)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAddPathPolygonI(p: *mut Path, q: *const PointI, n: i32) -> Status {
    let Some(q) = points(q, n) else { return INVALID };
    path::GdipAddPathPolygon(p, q.as_ptr(), n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAddPathRectangleI(p: *mut Path, x: i32, y: i32, w: i32, h: i32) -> Status {
    path::GdipAddPathRectangle(p, x as f32, y as f32, w as f32, h as f32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAddPathRectanglesI(p: *mut Path, r: *const RectI, n: i32) -> Status {
    let Some(r) = areas(r, n) else { return INVALID };
    path::GdipAddPathRectangles(p, r.as_ptr(), n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAddPathStringI(p: *mut Path, s: *const u16, n: i32, family: *mut Family, style: u32, em: f32, r: *const RectI, f: *mut Format) -> Status {
    font::GdipAddPathString(p, s, n, family, style, em, &area(get!(r.cast_mut())), f)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipBeginContainerI(g: *mut Graphics, to: *const RectI, from: *const RectI, u: u32, o: *mut u32) -> Status {
    graphics::GdipBeginContainer(g, &area(get!(to.cast_mut())), &area(get!(from.cast_mut())), u, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCombineRegionRectI(r: *mut Region, b: *const RectI, mode: u32) -> Status {
    region::GdipCombineRegionRect(r, &area(get!(b.cast_mut())), mode)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateLineBrushFromRectI(r: *const RectI, a: u32, b: u32, mode: u32, wrap: u32, o: *mut *mut Brush) -> Status {
    brush::GdipCreateLineBrushFromRect(&area(get!(r.cast_mut())), a, b, mode, wrap, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateLineBrushFromRectWithAngleI(r: *const RectI, a: u32, b: u32, deg: f32, scaled: i32, wrap: u32, o: *mut *mut Brush) -> Status {
    brush::GdipCreateLineBrushFromRectWithAngle(&area(get!(r.cast_mut())), a, b, deg, scaled, wrap, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateLineBrushI(p: *const PointI, q: *const PointI, a: u32, b: u32, wrap: u32, o: *mut *mut Brush) -> Status {
    brush::GdipCreateLineBrush(&point(get!(p.cast_mut())), &point(get!(q.cast_mut())), a, b, wrap, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateMatrix3I(r: *const RectI, p: *const PointI, o: *mut *mut Matrix) -> Status {
    let Some(p) = points(p, 3) else { return INVALID };
    matrix::GdipCreateMatrix3(&area(get!(r.cast_mut())), p.as_ptr(), o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreatePath2I(p: *const PointI, t: *const u8, n: i32, mode: u32, o: *mut *mut Path) -> Status {
    let Some(p) = points(p, n) else { return INVALID };
    path::GdipCreatePath2(p.as_ptr(), t, n, mode, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreatePathGradientI(p: *const PointI, n: i32, wrap: u32, o: *mut *mut Brush) -> Status {
    let Some(p) = points(p, n) else { return INVALID };
    brush::GdipCreatePathGradient(p.as_ptr(), n, wrap, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateRegionRectI(r: *const RectI, o: *mut *mut Region) -> Status {
    region::GdipCreateRegionRect(&area(get!(r.cast_mut())), o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateTexture2I(i: *mut Image, wrap: u32, x: i32, y: i32, w: i32, h: i32, o: *mut *mut Brush) -> Status {
    brush::GdipCreateTexture2(i, wrap, x as f32, y as f32, w as f32, h as f32, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateTextureIAI(i: *mut Image, a: *mut Attrs, x: i32, y: i32, w: i32, h: i32, o: *mut *mut Brush) -> Status {
    brush::GdipCreateTextureIA(i, a, x as f32, y as f32, w as f32, h as f32, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawArcI(g: *mut Graphics, pen: *mut Pen, x: i32, y: i32, w: i32, h: i32, a: f32, s: f32) -> Status {
    graphics::GdipDrawArc(g, pen, x as f32, y as f32, w as f32, h as f32, a, s)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawBezierI(g: *mut Graphics, pen: *mut Pen, a: i32, b: i32, c: i32, d: i32, e: i32, f: i32, u: i32, v: i32) -> Status {
    graphics::GdipDrawBezier(g, pen, a as f32, b as f32, c as f32, d as f32, e as f32, f as f32, u as f32, v as f32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawBeziersI(g: *mut Graphics, pen: *mut Pen, q: *const PointI, n: i32) -> Status {
    let Some(q) = points(q, n) else { return INVALID };
    graphics::GdipDrawBeziers(g, pen, q.as_ptr(), n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawClosedCurve2I(g: *mut Graphics, pen: *mut Pen, q: *const PointI, n: i32, t: f32) -> Status {
    let Some(q) = points(q, n) else { return INVALID };
    graphics::GdipDrawClosedCurve2(g, pen, q.as_ptr(), n, t)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawClosedCurveI(g: *mut Graphics, pen: *mut Pen, q: *const PointI, n: i32) -> Status {
    let Some(q) = points(q, n) else { return INVALID };
    graphics::GdipDrawClosedCurve(g, pen, q.as_ptr(), n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawCurve2I(g: *mut Graphics, pen: *mut Pen, q: *const PointI, n: i32, t: f32) -> Status {
    let Some(q) = points(q, n) else { return INVALID };
    graphics::GdipDrawCurve2(g, pen, q.as_ptr(), n, t)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawCurve3I(g: *mut Graphics, pen: *mut Pen, q: *const PointI, n: i32, from: i32, segs: i32, t: f32) -> Status {
    let Some(q) = points(q, n) else { return INVALID };
    graphics::GdipDrawCurve3(g, pen, q.as_ptr(), n, from, segs, t)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawCurveI(g: *mut Graphics, pen: *mut Pen, q: *const PointI, n: i32) -> Status {
    let Some(q) = points(q, n) else { return INVALID };
    graphics::GdipDrawCurve(g, pen, q.as_ptr(), n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawEllipseI(g: *mut Graphics, pen: *mut Pen, x: i32, y: i32, w: i32, h: i32) -> Status {
    graphics::GdipDrawEllipse(g, pen, x as f32, y as f32, w as f32, h as f32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawImageI(g: *mut Graphics, i: *mut Image, x: i32, y: i32) -> Status {
    graphics::GdipDrawImage(g, i, x as f32, y as f32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawImagePointRectI(g: *mut Graphics, i: *mut Image, x: i32, y: i32, sx: i32, sy: i32, sw: i32, sh: i32, u: u32) -> Status {
    graphics::GdipDrawImagePointRect(g, i, x as f32, y as f32, sx as f32, sy as f32, sw as f32, sh as f32, u)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawImagePointsI(g: *mut Graphics, i: *mut Image, p: *const PointI, n: i32) -> Status {
    let Some(p) = points(p, n) else { return INVALID };
    graphics::GdipDrawImagePoints(g, i, p.as_ptr(), n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawImagePointsRectI(g: *mut Graphics, i: *mut Image, p: *const PointI, n: i32, sx: i32, sy: i32, sw: i32, sh: i32, u: u32, a: *mut Attrs, cb: usize, data: usize) -> Status {
    let Some(p) = points(p, n) else { return INVALID };
    graphics::GdipDrawImagePointsRect(g, i, p.as_ptr(), n, sx as f32, sy as f32, sw as f32, sh as f32, u, a, cb, data)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawImageRectI(g: *mut Graphics, i: *mut Image, x: i32, y: i32, w: i32, h: i32) -> Status {
    graphics::GdipDrawImageRect(g, i, x as f32, y as f32, w as f32, h as f32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawImageRectRectI(g: *mut Graphics, i: *mut Image, x: i32, y: i32, w: i32, h: i32, sx: i32, sy: i32, sw: i32, sh: i32, u: u32, a: *mut Attrs, cb: usize, data: usize) -> Status {
    graphics::GdipDrawImageRectRect(g, i, x as f32, y as f32, w as f32, h as f32, sx as f32, sy as f32, sw as f32, sh as f32, u, a, cb, data)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawLineI(g: *mut Graphics, pen: *mut Pen, x: i32, y: i32, u: i32, v: i32) -> Status {
    graphics::GdipDrawLine(g, pen, x as f32, y as f32, u as f32, v as f32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawLinesI(g: *mut Graphics, pen: *mut Pen, q: *const PointI, n: i32) -> Status {
    let Some(q) = points(q, n) else { return INVALID };
    graphics::GdipDrawLines(g, pen, q.as_ptr(), n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawPieI(g: *mut Graphics, pen: *mut Pen, x: i32, y: i32, w: i32, h: i32, a: f32, s: f32) -> Status {
    graphics::GdipDrawPie(g, pen, x as f32, y as f32, w as f32, h as f32, a, s)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawPolygonI(g: *mut Graphics, pen: *mut Pen, q: *const PointI, n: i32) -> Status {
    let Some(q) = points(q, n) else { return INVALID };
    graphics::GdipDrawPolygon(g, pen, q.as_ptr(), n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawRectangleI(g: *mut Graphics, pen: *mut Pen, x: i32, y: i32, w: i32, h: i32) -> Status {
    graphics::GdipDrawRectangle(g, pen, x as f32, y as f32, w as f32, h as f32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawRectanglesI(g: *mut Graphics, pen: *mut Pen, r: *const RectI, n: i32) -> Status {
    let Some(r) = areas(r, n) else { return INVALID };
    graphics::GdipDrawRectangles(g, pen, r.as_ptr(), n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipFillClosedCurve2I(g: *mut Graphics, b: *mut Brush, q: *const PointI, n: i32, t: f32, mode: u32) -> Status {
    let Some(q) = points(q, n) else { return INVALID };
    graphics::GdipFillClosedCurve2(g, b, q.as_ptr(), n, t, mode)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipFillClosedCurveI(g: *mut Graphics, b: *mut Brush, q: *const PointI, n: i32) -> Status {
    let Some(q) = points(q, n) else { return INVALID };
    graphics::GdipFillClosedCurve(g, b, q.as_ptr(), n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipFillEllipseI(g: *mut Graphics, b: *mut Brush, x: i32, y: i32, w: i32, h: i32) -> Status {
    graphics::GdipFillEllipse(g, b, x as f32, y as f32, w as f32, h as f32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipFillPieI(g: *mut Graphics, b: *mut Brush, x: i32, y: i32, w: i32, h: i32, a: f32, s: f32) -> Status {
    graphics::GdipFillPie(g, b, x as f32, y as f32, w as f32, h as f32, a, s)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipFillPolygon2I(g: *mut Graphics, b: *mut Brush, q: *const PointI, n: i32) -> Status {
    let Some(q) = points(q, n) else { return INVALID };
    graphics::GdipFillPolygon2(g, b, q.as_ptr(), n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipFillPolygonI(g: *mut Graphics, b: *mut Brush, q: *const PointI, n: i32, mode: u32) -> Status {
    let Some(q) = points(q, n) else { return INVALID };
    graphics::GdipFillPolygon(g, b, q.as_ptr(), n, mode)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipFillRectangleI(g: *mut Graphics, b: *mut Brush, x: i32, y: i32, w: i32, h: i32) -> Status {
    graphics::GdipFillRectangle(g, b, x as f32, y as f32, w as f32, h as f32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipFillRectanglesI(g: *mut Graphics, b: *mut Brush, r: *const RectI, n: i32) -> Status {
    let Some(r) = areas(r, n) else { return INVALID };
    graphics::GdipFillRectangles(g, b, r.as_ptr(), n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetClipBoundsI(g: *mut Graphics, o: *mut RectI) -> Status {
    let mut v = RectF::default();
    let e = graphics::GdipGetClipBounds(g, &mut v);
    if e == OK { put(o, round(v)) } else { e }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetLineRectI(b: *mut Brush, o: *mut RectI) -> Status {
    let mut v = RectF::default();
    let e = brush::GdipGetLineRect(b, &mut v);
    if e == OK { put(o, round(v)) } else { e }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPathGradientCenterPointI(b: *mut Brush, o: *mut PointI) -> Status {
    let mut v = PointF::default();
    let e = brush::GdipGetPathGradientCenterPoint(b, &mut v);
    if e == OK { put(o, whole(v)) } else { e }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPathGradientRectI(b: *mut Brush, o: *mut RectI) -> Status {
    let mut v = RectF::default();
    let e = brush::GdipGetPathGradientRect(b, &mut v);
    if e == OK { put(o, round(v)) } else { e }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetRegionBoundsI(r: *mut Region, g: *mut Graphics, o: *mut RectI) -> Status {
    let mut v = RectF::default();
    let e = region::GdipGetRegionBounds(r, g, &mut v);
    if e == OK { put(o, round(v)) } else { e }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetVisibleClipBoundsI(g: *mut Graphics, o: *mut RectI) -> Status {
    let mut v = RectF::default();
    let e = graphics::GdipGetVisibleClipBounds(g, &mut v);
    if e == OK { put(o, round(v)) } else { e }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipIsOutlineVisiblePathPointI(p: *mut Path, x: i32, y: i32, pen: *mut Pen, g: *mut Graphics, o: *mut i32) -> Status {
    path::GdipIsOutlineVisiblePathPoint(p, x as f32, y as f32, pen, g, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipIsVisiblePathPointI(p: *mut Path, x: i32, y: i32, g: *mut Graphics, o: *mut i32) -> Status {
    path::GdipIsVisiblePathPoint(p, x as f32, y as f32, g, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipIsVisiblePointI(g: *mut Graphics, x: i32, y: i32, o: *mut i32) -> Status {
    graphics::GdipIsVisiblePoint(g, x as f32, y as f32, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipIsVisibleRectI(g: *mut Graphics, x: i32, y: i32, w: i32, h: i32, o: *mut i32) -> Status {
    graphics::GdipIsVisibleRect(g, x as f32, y as f32, w as f32, h as f32, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipIsVisibleRegionPointI(r: *mut Region, x: i32, y: i32, g: *mut Graphics, o: *mut i32) -> Status {
    region::GdipIsVisibleRegionPoint(r, x as f32, y as f32, g, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipIsVisibleRegionRectI(r: *mut Region, x: i32, y: i32, w: i32, h: i32, g: *mut Graphics, o: *mut i32) -> Status {
    region::GdipIsVisibleRegionRect(r, x as f32, y as f32, w as f32, h as f32, g, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetClipRectI(g: *mut Graphics, x: i32, y: i32, w: i32, h: i32, mode: u32) -> Status {
    graphics::GdipSetClipRect(g, x as f32, y as f32, w as f32, h as f32, mode)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetPathGradientCenterPointI(b: *mut Brush, p: *const PointI) -> Status {
    brush::GdipSetPathGradientCenterPoint(b, &point(get!(p.cast_mut())))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipTransformMatrixPointsI(m: *mut Matrix, p: *mut PointI, n: i32) -> Status {
    let Some(mut v) = points(p, n) else { return INVALID };
    let e = matrix::GdipTransformMatrixPoints(m, v.as_mut_ptr(), n);
    if e == OK {
        many_mut(p, n).unwrap_or(&mut []).iter_mut().zip(v).for_each(|(o, v)| *o = whole(v));
        OK
    } else { e }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipTransformPointsI(g: *mut Graphics, to: u32, from: u32, p: *mut PointI, n: i32) -> Status {
    let Some(mut v) = points(p, n) else { return INVALID };
    let e = graphics::GdipTransformPoints(g, to, from, v.as_mut_ptr(), n);
    if e == OK {
        many_mut(p, n).unwrap_or(&mut []).iter_mut().zip(v).for_each(|(o, v)| *o = whole(v));
        OK
    } else { e }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipTranslateClipI(g: *mut Graphics, x: i32, y: i32) -> Status {
    graphics::GdipTranslateClip(g, x as f32, y as f32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipTranslateRegionI(r: *mut Region, x: i32, y: i32) -> Status {
    region::GdipTranslateRegion(r, x as f32, y as f32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipVectorTransformMatrixPointsI(m: *mut Matrix, p: *mut PointI, n: i32) -> Status {
    let Some(mut v) = points(p, n) else { return INVALID };
    let e = matrix::GdipVectorTransformMatrixPoints(m, v.as_mut_ptr(), n);
    if e == OK {
        many_mut(p, n).unwrap_or(&mut []).iter_mut().zip(v).for_each(|(o, v)| *o = whole(v));
        OK
    } else { e }
}
