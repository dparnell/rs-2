//! Pen, CustomLineCap, AdjustableArrowCap.

use alloc::boxed::Box;

use gdip::geom::{Figure, IDENTITY};
use gdip::stroke::{self, Cap, Custom, Join, Style};

use crate::brush::Brush;
use crate::matrix::join;
use crate::path::Path;
use crate::*;

#[derive(Clone)]
pub struct Pen {
    pub brush: Brush,
    pub width: f32,
    pub unit: u32,
    start: u32,
    end: u32,
    dash_cap: u32,
    start_custom: Option<Box<LineCap>>,
    end_custom: Option<Box<LineCap>>,
    join: u32,
    miter: f32,
    pub mode: u32,
    pub dash_style: u32,
    dash: Vec<f32>,
    dash_offset: f32,
    compound: Vec<f32>,
    pub to: Matrix,
}

fn plain(k: u32) -> Cap {
    match k {
        1 => Cap::Square,
        2 => Cap::Round,
        3 => Cap::Triangle,
        0x11..=0x14 => Cap::Anchor(k),
        _ => Cap::Flat,
    }
}

impl Pen {
    pub fn new(brush: Brush, width: f32, unit: u32) -> Pen {
        Pen {
            brush,
            width,
            unit,
            start: 0,
            end: 0,
            dash_cap: 0,
            start_custom: None,
            end_custom: None,
            join: 0,
            miter: 10.0,
            mode: 0,
            dash_style: 0,
            dash: Vec::new(),
            dash_offset: 0.0,
            compound: Vec::new(),
            to: IDENTITY,
        }
    }

    /// The dashes, in widths.
    pub fn pattern(&self) -> Vec<f64> {
        let v: &[f32] = match self.dash_style {
            1 => &[3.0, 1.0],
            2 => &[1.0, 1.0],
            3 => &[3.0, 1.0, 1.0, 1.0],
            4 => &[3.0, 1.0, 1.0, 1.0, 1.0, 1.0],
            5 => &self.dash,
            _ => &[],
        };
        v.iter().map(|&d| d as f64).collect()
    }

    /// Whole lines without ends of their own, all of one kind across.
    pub fn plain(&self) -> bool {
        self.pattern().is_empty() && self.compound.is_empty() && [self.start, self.end].iter().all(|c| *c < 0x10) && self.start_custom.is_none() && self.end_custom.is_none()
    }

    /// How its lines are drawn when they are `width` wide.
    pub fn style(&self, width: f64) -> Style {
        let cap = |k: u32, c: &Option<Box<LineCap>>| c.as_ref().map_or_else(|| plain(k), |c| c.cap());
        Style {
            width,
            start: cap(self.start, &self.start_custom),
            end: cap(self.end, &self.end_custom),
            dash_cap: plain(self.dash_cap),
            join: match self.join {
                1 => Join::Bevel,
                2 => Join::Round,
                _ => Join::Miter,
            },
            miter: self.miter as f64,
            dash: self.pattern(),
            dash_offset: self.dash_offset as f64,
            compound: self.compound.iter().map(|&c| c as f64).collect(),
        }
    }

    /// The shape of `p` drawn with it, in `m`'s space; `scale`: how much
    /// larger than that things are shown (no line is thinner than a
    /// pixel).
    pub fn widen(&self, p: &Path, m: &Matrix, flat: f64, scale: f64) -> Vec<Figure> {
        let width = self.width as f64 * if self.unit == 0 { 1.0 } else { unit(self.unit, screen_dpi()) };
        self.widen_to(p, m, flat, width, scale * m.scale())
    }

    pub fn widen_to(&self, p: &Path, m: &Matrix, flat: f64, width: f64, scale: f64) -> Vec<Figure> {
        let k = scale.max(1e-9);
        let width = width.max(1.0 / k / self.to.scale().max(1e-9));
        // Drawn where the pen's own transformation is none.
        let own = Matrix([self.to.0[0], self.to.0[1], self.to.0[2], self.to.0[3], 0.0, 0.0]);
        let back = own.inverse().unwrap_or(IDENTITY);
        let flat = flat / m.scale().max(1e-9);
        let mut f = stroke::widen(&p.flatten(&back, flat), &self.style(width), flat);
        let m = own.then(m);
        for f in &mut f {
            f.pts.iter_mut().for_each(|p| *p = m.at(*p));
        }
        f
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreatePen1(c: u32, w: f32, u: u32, o: *mut *mut Pen) -> Status {
    give(o, Pen::new(Brush::Solid(c), w, u))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreatePen2(b: *mut Brush, w: f32, u: u32, o: *mut *mut Pen) -> Status {
    give(o, Pen::new(get!(b).clone(), w, u))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipClonePen(p: *mut Pen, o: *mut *mut Pen) -> Status {
    give(o, get!(p).clone())
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDeletePen(p: *mut Pen) -> Status {
    free(p)
}

/// A pair of functions that set and get a field.
macro_rules! field {
    ($($set:ident $get:ident $t:ty: $o:ty, $f:ident;)*) => {$(
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $set(p: *mut $o, v: $t) -> Status {
            get!(p).$f = v;
            OK
        }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $get(p: *mut $o, v: *mut $t) -> Status {
            put(v, get!(p).$f)
        }
    )*};
}

field! {
    GdipSetPenWidth GdipGetPenWidth f32: Pen, width;
    GdipSetPenUnit GdipGetPenUnit u32: Pen, unit;
    GdipSetPenDashCap197819 GdipGetPenDashCap197819 u32: Pen, dash_cap;
    GdipSetPenLineJoin GdipGetPenLineJoin u32: Pen, join;
    GdipSetPenMiterLimit GdipGetPenMiterLimit f32: Pen, miter;
    GdipSetPenMode GdipGetPenMode u32: Pen, mode;
    GdipSetPenDashOffset GdipGetPenDashOffset f32: Pen, dash_offset;
    GdipSetCustomLineCapBaseCap GdipGetCustomLineCapBaseCap u32: LineCap, base;
    GdipSetCustomLineCapBaseInset GdipGetCustomLineCapBaseInset f32: LineCap, inset;
    GdipSetCustomLineCapStrokeJoin GdipGetCustomLineCapStrokeJoin u32: LineCap, join;
    GdipSetCustomLineCapWidthScale GdipGetCustomLineCapWidthScale f32: LineCap, scale;
    GdipSetAdjustableArrowCapHeight GdipGetAdjustableArrowCapHeight f32: LineCap, height;
    GdipSetAdjustableArrowCapWidth GdipGetAdjustableArrowCapWidth f32: LineCap, width;
    GdipSetAdjustableArrowCapMiddleInset GdipGetAdjustableArrowCapMiddleInset f32: LineCap, middle;
    GdipSetAdjustableArrowCapFillState GdipGetAdjustableArrowCapFillState i32: LineCap, filled;
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetPenStartCap(p: *mut Pen, k: u32) -> Status {
    let p = get!(p);
    (p.start, p.start_custom) = (k, None);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetPenEndCap(p: *mut Pen, k: u32) -> Status {
    let p = get!(p);
    (p.end, p.end_custom) = (k, None);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetPenLineCap197819(p: *mut Pen, a: u32, b: u32, d: u32) -> Status {
    GdipSetPenStartCap(p, a);
    GdipSetPenEndCap(p, b);
    GdipSetPenDashCap197819(p, d)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPenStartCap(p: *mut Pen, o: *mut u32) -> Status {
    put(o, get!(p).start)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPenEndCap(p: *mut Pen, o: *mut u32) -> Status {
    put(o, get!(p).end)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetPenCustomStartCap(p: *mut Pen, c: *mut LineCap) -> Status {
    let c = get!(c).clone();
    let p = get!(p);
    (p.start, p.start_custom) = (0xff, Some(Box::new(c)));
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetPenCustomEndCap(p: *mut Pen, c: *mut LineCap) -> Status {
    let c = get!(c).clone();
    let p = get!(p);
    (p.end, p.end_custom) = (0xff, Some(Box::new(c)));
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPenCustomStartCap(p: *mut Pen, o: *mut *mut LineCap) -> Status {
    match &get!(p).start_custom {
        Some(c) => give(o, (**c).clone()),
        None => put(o, core::ptr::null_mut()),
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPenCustomEndCap(p: *mut Pen, o: *mut *mut LineCap) -> Status {
    match &get!(p).end_custom {
        Some(c) => give(o, (**c).clone()),
        None => put(o, core::ptr::null_mut()),
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetPenColor(p: *mut Pen, c: u32) -> Status {
    get!(p).brush = Brush::Solid(c);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPenColor(p: *mut Pen, o: *mut u32) -> Status {
    match get!(p).brush {
        Brush::Solid(c) => put(o, c),
        _ => INVALID,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetPenBrushFill(p: *mut Pen, b: *mut Brush) -> Status {
    get!(p).brush = get!(b).clone();
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPenBrushFill(p: *mut Pen, o: *mut *mut Brush) -> Status {
    give(o, get!(p).brush.clone())
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPenFillType(p: *mut Pen, o: *mut u32) -> Status {
    put(o, get!(p).brush.kind())
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetPenDashStyle(p: *mut Pen, s: u32) -> Status {
    let p = get!(p);
    p.dash_style = s;
    if s == 5 && p.dash.is_empty() {
        p.dash = alloc::vec![1.0];
    }
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPenDashStyle(p: *mut Pen, o: *mut u32) -> Status {
    put(o, get!(p).dash_style)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPenDashCount(p: *mut Pen, o: *mut i32) -> Status {
    put(o, get!(p).pattern().len() as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetPenDashArray(p: *mut Pen, d: *const f32, n: i32) -> Status {
    let (p, Some(d)) = (get!(p), many(d, n)) else { return INVALID };
    if n <= 0 || d.iter().any(|&d| d < 0.0) || d.iter().sum::<f32>() <= 0.0 {
        return INVALID;
    }
    p.dash = d.to_vec();
    p.dash_style = 5;
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPenDashArray(p: *mut Pen, d: *mut f32, n: i32) -> Status {
    let (p, Some(d)) = (get!(p), many_mut(d, n)) else { return INVALID };
    d.iter_mut().zip(p.pattern()).for_each(|(d, v)| *d = v as f32);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPenCompoundCount(p: *mut Pen, o: *mut i32) -> Status {
    put(o, get!(p).compound.len() as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetPenCompoundArray(p: *mut Pen, d: *const f32, n: i32) -> Status {
    let (p, Some(d)) = (get!(p), many(d, n)) else { return INVALID };
    if n <= 0 || n % 2 == 1 {
        return INVALID;
    }
    p.compound = d.to_vec();
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPenCompoundArray(p: *mut Pen, d: *mut f32, n: i32) -> Status {
    let (p, Some(d)) = (get!(p), many_mut(d, n)) else { return INVALID };
    d.iter_mut().zip(&p.compound).for_each(|(d, v)| *d = *v);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetPenTransform(p: *mut Pen, m: *mut Matrix) -> Status {
    get!(p).to = *get!(m);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPenTransform(p: *mut Pen, m: *mut Matrix) -> Status {
    *get!(m) = get!(p).to;
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipResetPenTransform(p: *mut Pen) -> Status {
    get!(p).to = IDENTITY;
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipMultiplyPenTransform(p: *mut Pen, m: *mut Matrix, order: u32) -> Status {
    let m = *get!(m);
    join(&mut get!(p).to, &m, order)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipTranslatePenTransform(p: *mut Pen, x: f32, y: f32, order: u32) -> Status {
    join(&mut get!(p).to, &Matrix::translation(x as f64, y as f64), order)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipScalePenTransform(p: *mut Pen, x: f32, y: f32, order: u32) -> Status {
    join(&mut get!(p).to, &Matrix::scaling(x as f64, y as f64), order)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipRotatePenTransform(p: *mut Pen, a: f32, order: u32) -> Status {
    join(&mut get!(p).to, &Matrix::rotation(a as f64), order)
}

// ---- Caps of the program's ----

#[derive(Clone, Default)]
pub struct LineCap {
    fill: Path,
    stroke: Path,
    base: u32,
    inset: f32,
    start: u32,
    end: u32,
    join: u32,
    scale: f32,
    /// An AdjustableArrowCap.
    arrow: bool,
    height: f32,
    width: f32,
    middle: f32,
    filled: i32,
}

impl LineCap {
    fn cap(&self) -> Cap {
        let mut c = Custom { fill: self.fill.clone(), stroke: self.stroke.clone(), inset: self.inset as f64, scale: self.scale as f64 };
        if self.arrow {
            let (h, w, m) = (self.height as f64, self.width as f64 / 2.0, self.middle as f64);
            let mut p = Path::default();
            if self.filled != 0 {
                p.polygon(&[(0.0, 0.0), (-w, -h), (0.0, m - h), (w, -h)]);
                c.fill = p;
                c.inset = h - m;
            } else {
                p.lines(&[(-w, -h), (0.0, 0.0), (w, -h)]);
                c.stroke = p;
                c.inset = 0.0;
            }
        }
        Cap::Custom(Box::new(c))
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateCustomLineCap(fill: *mut Path, stroke: *mut Path, base: u32, inset: f32, o: *mut *mut LineCap) -> Status {
    if fill.is_null() && stroke.is_null() {
        return INVALID;
    }
    let of = |p: *mut Path| unsafe { p.as_ref() }.cloned().unwrap_or_default();
    give(o, LineCap { fill: of(fill), stroke: of(stroke), base, inset, scale: 1.0, ..Default::default() })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateAdjustableArrowCap(h: f32, w: f32, filled: i32, o: *mut *mut LineCap) -> Status {
    give(o, LineCap { arrow: true, height: h, width: w, filled, scale: 1.0, ..Default::default() })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCloneCustomLineCap(c: *mut LineCap, o: *mut *mut LineCap) -> Status {
    give(o, get!(c).clone())
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDeleteCustomLineCap(c: *mut LineCap) -> Status {
    free(c)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetCustomLineCapType(c: *mut LineCap, o: *mut u32) -> Status {
    put(o, get!(c).arrow as u32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetCustomLineCapStrokeCaps(c: *mut LineCap, a: u32, b: u32) -> Status {
    let c = get!(c);
    (c.start, c.end) = (a, b);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetCustomLineCapStrokeCaps(c: *mut LineCap, a: *mut u32, b: *mut u32) -> Status {
    let c = get!(c);
    put(a, c.start);
    put(b, c.end)
}
