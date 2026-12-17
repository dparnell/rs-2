//! Brushes.

use alloc::rc::Rc;

use gdip::blend::mul;
use gdip::geom::{Figure, IDENTITY, Path};
use gdip::paint::{self, Mix, Paint, Pix, channels};

use crate::attrs::Attrs;
use crate::image::Image;
use crate::matrix::join;
use crate::*;

/// How a gradient's colours go: a Blend, or the colours themselves.
#[derive(Clone)]
pub struct Ramp {
    factors: Vec<f32>,
    pos: Vec<f32>,
    preset: Option<(Vec<u32>, Vec<f32>)>,
}

impl Default for Ramp {
    fn default() -> Ramp {
        Ramp { factors: alloc::vec![1.0], pos: alloc::vec![0.0], preset: None }
    }
}

#[derive(Clone)]
pub struct Line {
    r: R,
    /// How far along a point is: k0 x + k1 y + k2.
    k: [f64; 3],
    colors: [u32; 2],
    ramp: Ramp,
    wrap: u32,
    gamma: i32,
    to: Matrix,
}

#[derive(Clone)]
pub struct Star {
    path: Path,
    edge: Vec<P>,
    middle: P,
    middle_color: u32,
    around: Vec<u32>,
    ramp: Ramp,
    focus: (f32, f32),
    wrap: u32,
    gamma: i32,
    to: Matrix,
}

#[derive(Clone)]
pub struct Texture {
    pix: Rc<Pix>,
    wrap: u32,
    to: Matrix,
}

#[derive(Clone)]
pub enum Brush {
    Solid(u32),
    Hatch(u32, u32, u32),
    Texture(Texture),
    Star(Star),
    Line(Line),
}

impl Brush {
    pub fn kind(&self) -> u32 {
        match self {
            Brush::Solid(_) => 0,
            Brush::Hatch(..) => 1,
            Brush::Texture(_) => 2,
            Brush::Star(_) => 3,
            Brush::Line(_) => 4,
        }
    }

    /// Its colours in a space `world` leads to (raster pixels); `org`:
    /// where hatches start; `tint`: what an ImageAttributes makes of a
    /// colour.
    pub fn paint(&self, world: &Matrix, org: (i32, i32), mix: Mix) -> Option<Paint> {
        let back = |to: &Matrix| to.then(world).inverse();
        Some(match self {
            Brush::Solid(c) => Paint::Solid(mul(*c)),
            Brush::Hatch(s, f, b) => Paint::Hatch { bits: paint::hatch(*s)?, fg: mul(*f), bg: mul(*b), org },
            Brush::Texture(t) => Paint::Image { pix: t.pix.clone(), part: (0, 0, t.pix.w, t.pix.h), wrap: t.wrap, outside: 0, to: back(&t.to)?, mix, inside: false },
            Brush::Line(l) => {
                let m = back(&l.to)?.0;
                let k = [l.k[0] * m[0] + l.k[1] * m[1], l.k[0] * m[2] + l.k[1] * m[3], l.k[0] * m[4] + l.k[1] * m[5] + l.k[2]];
                let colors = match &l.ramp.preset {
                    Some((c, p)) => paint::ramp(c, p),
                    None => paint::blended(l.colors[0], l.colors[1], &paint::factors(&l.ramp.factors, &l.ramp.pos)),
                };
                Paint::Line { k, flip: matches!(l.wrap, 1 | 3), colors }
            }
            Brush::Star(s) => {
                let n = s.edge.len();
                let around = |i: usize| s.around.get(i).or(s.around.last()).copied().unwrap_or(!0);
                // The middle reaches as far as the focus says.
                let stretch = |v: Vec<f32>| -> Vec<f32> {
                    let f = ((s.focus.0 + s.focus.1) / 2.0).clamp(0.0, 0.999);
                    if f == 0.0 { v } else { (0..v.len()).map(|i| v[((i as f32 / (1.0 - f)) as usize).min(v.len() - 1)]).collect() }
                };
                Paint::Star {
                    to: back(&s.to)?,
                    middle: s.middle,
                    edge: s.edge.clone(),
                    edge_colors: (0..n).map(|i| channels(around(i))).collect(),
                    middle_color: channels(s.middle_color),
                    blend: stretch(paint::factors(&s.ramp.factors, &s.ramp.pos)),
                    colors: s.ramp.preset.as_ref().map(|(c, p)| paint::ramp(c, p)),
                    wrap: s.wrap,
                    tile: R::around(s.edge.iter().copied()).unwrap_or_default(),
                }
            }
        })
    }
}

macro_rules! of_kind {
    ($b:expr, $k:ident) => {
        match get!($b) {
            Brush::$k(x) => x,
            _ => return INVALID,
        }
    };
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCloneBrush(b: *mut Brush, o: *mut *mut Brush) -> Status {
    give(o, get!(b).clone())
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDeleteBrush(b: *mut Brush) -> Status {
    free(b)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetBrushType(b: *mut Brush, o: *mut u32) -> Status {
    put(o, get!(b).kind())
}

// ---- Solid, hatch ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateSolidFill(c: u32, o: *mut *mut Brush) -> Status {
    give(o, Brush::Solid(c))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetSolidFillColor(b: *mut Brush, c: u32) -> Status {
    *of_kind!(b, Solid) = c;
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetSolidFillColor(b: *mut Brush, o: *mut u32) -> Status {
    put(o, *of_kind!(b, Solid))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateHatchBrush(s: u32, f: u32, b: u32, o: *mut *mut Brush) -> Status {
    if s > 52 {
        return INVALID;
    }
    give(o, Brush::Hatch(s, f, b))
}

fn hatch(b: *mut Brush, o: *mut u32, f: impl Fn(u32, u32, u32) -> u32) -> Status {
    match get!(b) {
        Brush::Hatch(s, c, d) => put(o, f(*s, *c, *d)),
        _ => INVALID,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetHatchStyle(b: *mut Brush, o: *mut u32) -> Status {
    hatch(b, o, |s, _, _| s)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetHatchForegroundColor(b: *mut Brush, o: *mut u32) -> Status {
    hatch(b, o, |_, f, _| f)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetHatchBackgroundColor(b: *mut Brush, o: *mut u32) -> Status {
    hatch(b, o, |_, _, b| b)
}

// ---- Textures ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateTexture(i: *mut Image, wrap: u32, o: *mut *mut Brush) -> Status {
    let (w, h) = get!(i).size();
    GdipCreateTexture2(i, wrap, 0.0, 0.0, w as f32, h as f32, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateTexture2(i: *mut Image, wrap: u32, x: f32, y: f32, w: f32, h: f32, o: *mut *mut Brush) -> Status {
    texture(i, core::ptr::null_mut(), wrap, [x, y, w, h], o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateTextureIA(i: *mut Image, a: *mut Attrs, x: f32, y: f32, w: f32, h: f32, o: *mut *mut Brush) -> Status {
    let wrap = unsafe { a.as_ref() }.map_or(0, |a| a.wrap);
    texture(i, a, wrap, [x, y, w, h], o)
}

fn texture(i: *mut Image, a: *mut Attrs, wrap: u32, r: [f32; 4], o: *mut *mut Brush) -> Status {
    let i = get!(i);
    let (w, h) = i.size();
    if r[0] < 0.0 || r[1] < 0.0 || r[2] <= 0.0 || r[3] <= 0.0 || r[0] + r[2] > w as f32 + 0.5 || r[1] + r[3] > h as f32 + 0.5 {
        return INVALID;
    }
    let part = (r[0] as i32, r[1] as i32, (r[2] as i32).max(1), (r[3] as i32).max(1));
    match i.pix(part, unsafe { a.as_ref() }, 1) {
        Some(p) => give(o, Brush::Texture(Texture { pix: Rc::new(p), wrap, to: IDENTITY })),
        None => NO_MEMORY,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetTextureImage(b: *mut Brush, o: *mut *mut Image) -> Status {
    let t = of_kind!(b, Texture);
    match Image::of_pix(&t.pix) {
        Some(i) => give(o, i),
        None => NO_MEMORY,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetTextureWrapMode(b: *mut Brush, w: u32) -> Status {
    of_kind!(b, Texture).wrap = w;
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetTextureWrapMode(b: *mut Brush, o: *mut u32) -> Status {
    put(o, of_kind!(b, Texture).wrap)
}

// ---- Along a line ----

fn line(r: R, k: [f64; 3], a: u32, b: u32, wrap: u32, o: *mut *mut Brush) -> Status {
    if wrap == 4 {
        return INVALID;
    }
    give(o, Brush::Line(Line { r, k, colors: [a, b], ramp: Ramp::default(), wrap, gamma: 0, to: IDENTITY }))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateLineBrush(p: *const PointF, q: *const PointF, a: u32, b: u32, wrap: u32, o: *mut *mut Brush) -> Status {
    let (Some(p), Some(q)) = (unsafe { p.as_ref() }, unsafe { q.as_ref() }) else { return INVALID };
    let (p, q) = (pt(p), pt(q));
    let d = (q.0 - p.0, q.1 - p.1);
    let l = d.0 * d.0 + d.1 * d.1;
    if l == 0.0 {
        return NO_MEMORY;
    }
    let k = [d.0 / l, d.1 / l, -(p.0 * d.0 + p.1 * d.1) / l];
    let mut r = R::around([p, q]).unwrap_or_default();
    // A rectangle in any case.
    if r.w == 0.0 {
        r = R::new(r.x - r.h / 2.0, r.y, r.h, r.h);
    } else if r.h == 0.0 {
        r = R::new(r.x, r.y - r.w / 2.0, r.w, r.w);
    }
    line(r, k, a, b, wrap, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateLineBrushFromRect(r: *const RectF, a: u32, b: u32, mode: u32, wrap: u32, o: *mut *mut Brush) -> Status {
    let deg = match mode {
        0 => 0.0,
        1 => 90.0,
        2 => 45.0,
        3 => 135.0,
        _ => return INVALID,
    };
    GdipCreateLineBrushFromRectWithAngle(r, a, b, deg, 1, wrap, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateLineBrushFromRectWithAngle(r: *const RectF, a: u32, b: u32, deg: f32, scaled: i32, wrap: u32, o: *mut *mut Brush) -> Status {
    let Some(r) = (unsafe { r.as_ref() }).map(rectf) else { return INVALID };
    if r.w == 0.0 || r.h == 0.0 {
        return NO_MEMORY;
    }
    let (s, c) = gdip::geom::sin_cos_deg(deg as f64);
    let k = if scaled != 0 {
        // As on a square, then stretched: the lines of one colour go
        // along the other diagonal at 45 degrees.
        let l = s.abs() + c.abs();
        let (kx, ky) = (c / l, s / l);
        [kx / r.w, ky / r.h, 0.5 - kx * 0.5 - ky * 0.5 - kx * r.x / r.w - ky * r.y / r.h]
    } else {
        let l = r.w.abs() * c.abs() + r.h.abs() * s.abs();
        [c / l, s / l, 0.5 - ((r.x + r.w / 2.0) * c + (r.y + r.h / 2.0) * s) / l]
    };
    line(r, k, a, b, wrap, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetLineColors(b: *mut Brush, c: u32, d: u32) -> Status {
    of_kind!(b, Line).colors = [c, d];
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetLineColors(b: *mut Brush, o: *mut [u32; 2]) -> Status {
    put(o, of_kind!(b, Line).colors)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetLineRect(b: *mut Brush, o: *mut RectF) -> Status {
    put(o, to_rectf(of_kind!(b, Line).r))
}

// ---- From the edges of a path to its middle ----

fn star(path: Path, wrap: u32, o: *mut *mut Brush) -> Status {
    let f: Vec<Figure> = path.flatten(&IDENTITY, 0.1);
    let Some(mut edge) = f.into_iter().next().map(|f| f.pts) else { return NO_MEMORY };
    if edge.len() > 1 && edge.first() == edge.last() {
        edge.pop();
    }
    if edge.len() < 2 {
        return NO_MEMORY;
    }
    // The middle: the mean of the points.
    let n = path.pts.len() as f64;
    let s = path.pts.iter().fold((0.0, 0.0), |a, p| (a.0 + p.0, a.1 + p.1));
    give(
        o,
        Brush::Star(Star { middle: (s.0 / n, s.1 / n), path, edge, middle_color: 0xff00_0000, around: alloc::vec![!0], ramp: Ramp::default(), focus: (0.0, 0.0), wrap, gamma: 0, to: IDENTITY }),
    )
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreatePathGradient(p: *const PointF, n: i32, wrap: u32, o: *mut *mut Brush) -> Status {
    let Some(p) = pts(p, n).filter(|p| p.len() > 1) else { return NO_MEMORY };
    let mut path = Path::default();
    path.polygon(&p);
    star(path, wrap, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreatePathGradientFromPath(p: *mut Path, o: *mut *mut Brush) -> Status {
    let mut p = get!(p).clone();
    p.close_all();
    let e = star(p, 4, o);
    if e == OK
        && let Brush::Star(s) = unsafe { &mut **o }
    {
        s.middle_color = !0;
    }
    e
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetPathGradientCenterColor(b: *mut Brush, c: u32) -> Status {
    of_kind!(b, Star).middle_color = c;
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPathGradientCenterColor(b: *mut Brush, o: *mut u32) -> Status {
    put(o, of_kind!(b, Star).middle_color)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetPathGradientCenterPoint(b: *mut Brush, p: *const PointF) -> Status {
    let Some(p) = (unsafe { p.as_ref() }) else { return INVALID };
    of_kind!(b, Star).middle = pt(p);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPathGradientCenterPoint(b: *mut Brush, o: *mut PointF) -> Status {
    put(o, ptf(of_kind!(b, Star).middle))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetPathGradientSurroundColorsWithCount(b: *mut Brush, c: *const u32, n: *mut i32) -> Status {
    let s = of_kind!(b, Star);
    let Some(c) = many(c, *get!(n)) else { return INVALID };
    if c.is_empty() || c.len() > s.path.pts.len() {
        return INVALID;
    }
    s.around = c.to_vec();
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPathGradientSurroundColorsWithCount(b: *mut Brush, c: *mut u32, n: *mut i32) -> Status {
    let s = of_kind!(b, Star);
    let Some(c) = many_mut(c, *get!(n)) else { return INVALID };
    c.iter_mut().enumerate().for_each(|(i, c)| *c = s.around.get(i).or(s.around.last()).copied().unwrap_or(!0));
    put(n, s.around.len() as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPathGradientSurroundColorCount(b: *mut Brush, n: *mut i32) -> Status {
    put(n, of_kind!(b, Star).path.pts.len() as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPathGradientPointCount(b: *mut Brush, n: *mut i32) -> Status {
    put(n, of_kind!(b, Star).path.pts.len() as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPathGradientPath(b: *mut Brush, p: *mut Path) -> Status {
    *get!(p) = of_kind!(b, Star).path.clone();
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetPathGradientPath(b: *mut Brush, _p: *const Path) -> Status {
    let _ = of_kind!(b, Star);
    NOT_IMPLEMENTED
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPathGradientRect(b: *mut Brush, o: *mut RectF) -> Status {
    put(o, to_rectf(R::around(of_kind!(b, Star).edge.iter().copied()).unwrap_or_default()))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetPathGradientFocusScales(b: *mut Brush, x: f32, y: f32) -> Status {
    of_kind!(b, Star).focus = (x, y);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetPathGradientFocusScales(b: *mut Brush, x: *mut f32, y: *mut f32) -> Status {
    let f = of_kind!(b, Star).focus;
    put(x, f.0);
    put(y, f.1)
}

// ---- What both gradients have ----

impl Ramp {
    /// A bell or a triangle with its top at `focus`.
    fn shape(&mut self, focus: f32, scale: f32, bell: bool) -> Status {
        if !(0.0..=1.0).contains(&focus) || !(0.0..=1.0).contains(&scale) {
            return INVALID;
        }
        self.preset = None;
        (self.factors, self.pos) = (Vec::new(), Vec::new());
        let n = if bell { 32 } else { 1 };
        let up = |t: f32| {
            if bell {
                // A smooth step.
                scale * (1.0 - libm::cosf(t * core::f32::consts::PI)) / 2.0
            } else {
                scale * t
            }
        };
        if focus > 0.0 {
            for i in 0..=n {
                self.pos.push(focus * i as f32 / n as f32);
                self.factors.push(up(i as f32 / n as f32));
            }
        } else {
            self.pos.push(0.0);
            self.factors.push(scale);
        }
        if focus < 1.0 {
            for i in 1..=n {
                self.pos.push(focus + (1.0 - focus) * i as f32 / n as f32);
                self.factors.push(up(1.0 - i as f32 / n as f32));
            }
        }
        OK
    }
}

macro_rules! gradient {
    ($k:ident: $count:ident $get:ident $set:ident $pcount:ident $pget:ident $pset:ident $sigma:ident $linear:ident $wrapset:ident $wrapget:ident $gset:ident $gget:ident) => {
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $count(b: *mut Brush, n: *mut i32) -> Status {
            put(n, of_kind!(b, $k).ramp.factors.len() as i32)
        }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $get(b: *mut Brush, f: *mut f32, p: *mut f32, n: i32) -> Status {
            let r = &of_kind!(b, $k).ramp;
            let (Some(f), Some(p)) = (many_mut(f, n), many_mut(p, n)) else { return INVALID };
            if (n as usize) < r.factors.len() {
                return SMALL_BUFFER;
            }
            f.iter_mut().zip(&r.factors).for_each(|(o, v)| *o = *v);
            p.iter_mut().zip(&r.pos).for_each(|(o, v)| *o = *v);
            OK
        }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $set(b: *mut Brush, f: *const f32, p: *const f32, n: i32) -> Status {
            let r = &mut of_kind!(b, $k).ramp;
            let (Some(f), Some(p)) = (many(f, n), many(p, n)) else { return INVALID };
            if n < 1 || n > 1 && (p[0] != 0.0 || p[n as usize - 1] != 1.0) {
                return INVALID;
            }
            (r.factors, r.pos, r.preset) = (f.to_vec(), p.to_vec(), None);
            OK
        }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $pcount(b: *mut Brush, n: *mut i32) -> Status {
            put(n, of_kind!(b, $k).ramp.preset.as_ref().map_or(0, |p| p.0.len() as i32))
        }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $pget(b: *mut Brush, c: *mut u32, p: *mut f32, n: i32) -> Status {
            let r = &of_kind!(b, $k).ramp;
            let (Some(c), Some(p)) = (many_mut(c, n), many_mut(p, n)) else { return INVALID };
            let Some(q) = &r.preset else { return ERROR };
            c.iter_mut().zip(&q.0).for_each(|(o, v)| *o = *v);
            p.iter_mut().zip(&q.1).for_each(|(o, v)| *o = *v);
            OK
        }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $pset(b: *mut Brush, c: *const u32, p: *const f32, n: i32) -> Status {
            let r = &mut of_kind!(b, $k).ramp;
            let (Some(c), Some(p)) = (many(c, n), many(p, n)) else { return INVALID };
            if n < 2 || p[0] != 0.0 || p[n as usize - 1] != 1.0 {
                return INVALID;
            }
            r.preset = Some((c.to_vec(), p.to_vec()));
            OK
        }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $sigma(b: *mut Brush, focus: f32, scale: f32) -> Status {
            of_kind!(b, $k).ramp.shape(focus, scale, true)
        }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $linear(b: *mut Brush, focus: f32, scale: f32) -> Status {
            of_kind!(b, $k).ramp.shape(focus, scale, false)
        }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $wrapset(b: *mut Brush, w: u32) -> Status {
            of_kind!(b, $k).wrap = w;
            OK
        }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $wrapget(b: *mut Brush, o: *mut u32) -> Status {
            put(o, of_kind!(b, $k).wrap)
        }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $gset(b: *mut Brush, v: i32) -> Status {
            of_kind!(b, $k).gamma = v;
            OK
        }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $gget(b: *mut Brush, o: *mut i32) -> Status {
            put(o, of_kind!(b, $k).gamma)
        }
    };
}

gradient! { Line: GdipGetLineBlendCount GdipGetLineBlend GdipSetLineBlend GdipGetLinePresetBlendCount GdipGetLinePresetBlend GdipSetLinePresetBlend GdipSetLineSigmaBlend GdipSetLineLinearBlend GdipSetLineWrapMode GdipGetLineWrapMode GdipSetLineGammaCorrection GdipGetLineGammaCorrection }
gradient! { Star: GdipGetPathGradientBlendCount GdipGetPathGradientBlend GdipSetPathGradientBlend GdipGetPathGradientPresetBlendCount GdipGetPathGradientPresetBlend GdipSetPathGradientPresetBlend GdipSetPathGradientSigmaBlend GdipSetPathGradientLinearBlend GdipSetPathGradientWrapMode GdipGetPathGradientWrapMode GdipSetPathGradientGammaCorrection GdipGetPathGradientGammaCorrection }

macro_rules! transforms {
    ($k:ident: $get:ident $set:ident $reset:ident $mul:ident $tr:ident $sc:ident $rot:ident) => {
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $get(b: *mut Brush, m: *mut Matrix) -> Status {
            *get!(m) = of_kind!(b, $k).to;
            OK
        }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $set(b: *mut Brush, m: *mut Matrix) -> Status {
            of_kind!(b, $k).to = *get!(m);
            OK
        }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $reset(b: *mut Brush) -> Status {
            of_kind!(b, $k).to = IDENTITY;
            OK
        }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $mul(b: *mut Brush, m: *mut Matrix, order: u32) -> Status {
            let m = *get!(m);
            join(&mut of_kind!(b, $k).to, &m, order)
        }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $tr(b: *mut Brush, x: f32, y: f32, order: u32) -> Status {
            join(&mut of_kind!(b, $k).to, &Matrix::translation(x as f64, y as f64), order)
        }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $sc(b: *mut Brush, x: f32, y: f32, order: u32) -> Status {
            join(&mut of_kind!(b, $k).to, &Matrix::scaling(x as f64, y as f64), order)
        }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $rot(b: *mut Brush, a: f32, order: u32) -> Status {
            join(&mut of_kind!(b, $k).to, &Matrix::rotation(a as f64), order)
        }
    };
}

transforms! { Line: GdipGetLineTransform GdipSetLineTransform GdipResetLineTransform GdipMultiplyLineTransform GdipTranslateLineTransform GdipScaleLineTransform GdipRotateLineTransform }
transforms! { Star: GdipGetPathGradientTransform GdipSetPathGradientTransform GdipResetPathGradientTransform GdipMultiplyPathGradientTransform GdipTranslatePathGradientTransform GdipScalePathGradientTransform GdipRotatePathGradientTransform }
transforms! { Texture: GdipGetTextureTransform GdipSetTextureTransform GdipResetTextureTransform GdipMultiplyTextureTransform GdipTranslateTextureTransform GdipScaleTextureTransform GdipRotateTextureTransform }
