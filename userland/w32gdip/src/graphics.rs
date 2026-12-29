//! Graphics: what is drawn on, its state, and shapes and pictures onto
//! it.
//!
//! Three spaces: the world's (the program's coordinates), the device's
//! (whole numbers are the middles of pixels), and the raster's, where
//! pixel i is i..i + 1: the device's moved by half a pixel, unless the
//! PixelOffsetMode says pixels are there already.
//!
//! A picture of 32 bits a pixel is drawn on in place, others by rows
//! converted. Of a DC the part a thing covers is copied to a canvas,
//! drawn on there and copied back, which GDI clips; where reading back
//! is not possible (metafiles, printers) the canvas starts empty and is
//! blended onto it.

use alloc::rc::Rc;

use gdip::blend::{self, Kept, mul};
use gdip::geom::{Figure, IDENTITY, Path};
use gdip::paint::{self, Mix, Paint, Pix};
use gdip::raster::{self, Box as Area};
use gdip::region::{self as area, Region};

use crate::attrs::Attrs;
use crate::brush::Brush;
use crate::image::{Bitmap, Image, What};
use crate::matrix::join;
use crate::pen::Pen;
use crate::win::*;
use crate::*;

enum Dest {
    /// `window`: whose DC it is, to be given back.
    Dc { hdc: u32, window: u32, reads: bool, owned: bool },
    Image(*mut Image),
}

#[derive(Clone)]
struct State {
    world: Matrix,
    page_unit: u32,
    page_scale: f32,
    /// From a container's page to the device.
    base: Matrix,
    clip: Region,
    /// The clip of the containers round it.
    outer: Region,
    smoothing: u32,
    offset: u32,
    interpolation: u32,
    mode: u32,
    quality: u32,
    hint: u32,
    contrast: u32,
    origin: (i32, i32),
}

impl State {
    fn new() -> State {
        State {
            world: IDENTITY,
            page_unit: 1,
            page_scale: 1.0,
            base: IDENTITY,
            clip: Region::Infinite,
            outer: Region::Infinite,
            smoothing: 0,
            offset: 0,
            interpolation: 3,
            mode: 0,
            quality: 0,
            hint: 0,
            contrast: 4,
            origin: (0, 0),
        }
    }
}

pub struct Graphics {
    dest: Dest,
    pub dpi: f64,
    s: State,
    /// The clip's pixels (None: not worked out since it changed).
    pixels: Option<Rc<Vec<Area>>>,
    saved: Vec<(u32, State)>,
    next: u32,
    /// GdipGetDC's, for a picture: what it was.
    lent: Option<(Canvas, Vec<u32>)>,
    /// A metafile's recording ends with it.
    pub meta: *mut Image,
}

/// What a shape's rows go to.
struct Target<'a> {
    clip: &'a [Area],
    copy: bool,
    /// Pixel (x0, y0) is `bits`' first.
    x0: i32,
    y0: i32,
    onto: Onto<'a>,
}

enum Onto<'a> {
    Canvas(&'a mut [u32], i32, Kept),
    Bitmap(&'a mut Bitmap),
}

impl Target<'_> {
    /// Colours (premultiplied) on pixels x.. of row y, as covered.
    fn span(&mut self, y: i32, x: i32, cov: &[u8], colors: &[u32]) {
        for c in self.clip.iter().skip_while(|c| c.y1 <= y).take_while(|c| c.y0 <= y) {
            let (a, b) = (c.x0.max(x), c.x1.min(x + cov.len() as i32));
            if a >= b || c.y1 <= y {
                continue;
            }
            let (i, n) = ((a - x) as usize, (b - a) as usize);
            let (cov, colors) = (&cov[i..i + n], &colors[i..i + n]);
            match &mut self.onto {
                Onto::Canvas(d, w, kept) => {
                    let at = ((y - self.y0) * *w + a - self.x0) as usize;
                    blend::row(&mut d[at..at + n], *kept, colors, cov, self.copy);
                }
                Onto::Bitmap(b) => {
                    let kept = b.kept();
                    if let Some(d) = b.direct(y, a, n as i32) {
                        blend::row(d, kept, colors, cov, self.copy);
                    } else {
                        let mut v = alloc::vec![0u32; n];
                        b.read(y, a, &mut v);
                        blend::row(&mut v, kept, colors, cov, self.copy);
                        b.write(y, a, &v);
                    }
                }
            }
        }
    }
}

/// GDI's transformation of a DC (viewport and window origins, modes).
fn dc_matrix(hdc: u32) -> Matrix {
    let mut p = [PointI { x: 0, y: 0 }, PointI { x: 4096, y: 0 }, PointI { x: 0, y: 4096 }];
    if unsafe { LPtoDP(hdc, p.as_mut_ptr(), 3) } == 0 {
        return IDENTITY;
    }
    let (o, a, b) = (p[0], p[1], p[2]);
    let k = 4096.0;
    Matrix([(a.x - o.x) as f64 / k, (a.y - o.y) as f64 / k, (b.x - o.x) as f64 / k, (b.y - o.y) as f64 / k, o.x as f64, o.y as f64])
}

impl Graphics {
    fn on(dest: Dest, dpi: f64) -> Graphics {
        Graphics { dest, dpi, s: State::new(), pixels: None, saved: Vec::new(), next: 1, lent: None, meta: core::ptr::null_mut() }
    }

    pub fn of_dc(hdc: u32, window: u32, owned: bool) -> Option<Graphics> {
        let ty = unsafe { GetObjectType(hdc) };
        if ty == 0 {
            return None;
        }
        // Metafile DCs; printers (DT_RASPRINTER), plotters...
        let reads = !matches!(ty, 4 | 13) && unsafe { GetDeviceCaps(hdc, 2) } == 1;
        let dpi = unsafe { GetDeviceCaps(hdc, 88) };
        let mut g = Graphics::on(Dest::Dc { hdc, window, reads, owned }, if dpi > 0 { dpi as f64 } else { 96.0 });
        g.s.base = dc_matrix(hdc);
        Some(g)
    }

    fn page(&self) -> Matrix {
        let k = self.s.page_scale as f64 * unit(self.s.page_unit, self.dpi);
        Matrix::scaling(k, k)
    }

    /// World to device.
    pub fn device(&self) -> Matrix {
        self.s.world.then(&self.page()).then(&self.s.base)
    }

    pub fn offset(&self) -> f64 {
        if matches!(self.s.offset, 2 | 4) { 0.0 } else { 0.5 }
    }

    /// World to raster.
    pub fn raster(&self) -> Matrix {
        self.device().then(&Matrix::translation(self.offset(), self.offset()))
    }

    fn smooth(&self) -> bool {
        matches!(self.s.smoothing, 2 | 4 | 5)
    }

    fn mix(&self) -> Mix {
        match self.s.interpolation {
            5 => Mix::Nearest,
            2 | 4 | 7 => Mix::Cubic,
            _ => Mix::Linear,
        }
    }

    /// The surface's pixels (a DC's: those of its clip box).
    fn bounds(&self) -> Area {
        match &self.dest {
            Dest::Image(i) => {
                let (w, h) = unsafe { (**i).size() };
                Area::new(0, 0, w, h)
            }
            Dest::Dc { hdc, .. } => plain(*hdc, || {
                let mut r = [0i32; 4];
                unsafe { GetClipBox(*hdc, &mut r) };
                Area::new(r[0], r[1], r[2], r[3])
            }),
        }
    }

    fn clip(&mut self) -> Rc<Vec<Area>> {
        if let Some(p) = &self.pixels {
            return p.clone();
        }
        let mut r = self.s.clip.clone();
        r.combine(self.s.outer.clone(), area::INTERSECT);
        let p = Rc::new(area::rects(&r.pixels(&IDENTITY)));
        self.pixels = Some(p.clone());
        p
    }

    /// Draw within `part`: `f` gives rows to the target.
    fn draw(&mut self, part: Area, copy: bool, f: &mut dyn FnMut(&mut Target, Area)) -> Status {
        let clip = self.clip();
        let mut within = part.and(&self.bounds());
        match &clip[..] {
            [] => return OK,
            [one] => within = within.and(one),
            all => {
                let b = all.iter().copied().reduce(|a, b| Area::new(a.x0.min(b.x0), a.y0.min(b.y0), a.x1.max(b.x1), a.y1.max(b.y1)));
                within = within.and(&b.unwrap_or_default());
            }
        }
        if within.empty() {
            return OK;
        }
        match &self.dest {
            Dest::Image(i) => {
                let Some(b) = (unsafe { (**i).bitmap() }) else { return NOT_IMPLEMENTED };
                f(&mut Target { clip: &clip, copy, x0: 0, y0: 0, onto: Onto::Bitmap(b) }, within);
                OK
            }
            &Dest::Dc { hdc, reads, .. } => plain(hdc, || {
                let (w, h) = (within.x1 - within.x0, within.y1 - within.y0);
                let Some(mut c) = Canvas::new(w, h) else { return NO_MEMORY };
                let kept = if reads {
                    unsafe { BitBlt(c.hdc, 0, 0, w, h, hdc, within.x0, within.y0, SRCCOPY) };
                    Kept::Rgb
                } else {
                    c.pixels().fill(0);
                    Kept::Premultiplied
                };
                f(&mut Target { clip: &clip, copy, x0: within.x0, y0: within.y0, onto: Onto::Canvas(c.pixels(), w, kept) }, within);
                unsafe {
                    if reads {
                        BitBlt(hdc, within.x0, within.y0, w, h, c.hdc, 0, 0, SRCCOPY);
                    } else {
                        GdiAlphaBlend(hdc, within.x0, within.y0, w, h, c.hdc, 0, 0, w, h, 0x01ff_0000);
                    }
                }
                OK
            }),
        }
    }

    /// Fill figures of the raster's space.
    pub fn shape(&mut self, figures: &[Figure], winding: bool, smooth: bool, paint: &Paint) -> Status {
        let copy = self.s.mode == 1;
        let mut colors = Vec::new();
        self.draw(Area::around(figures, 0.0), copy, &mut |t, within| {
            colors.resize((within.x1 - within.x0) as usize, 0);
            raster::fill(figures, winding, smooth, within, &mut |y, x, cov| {
                let c = &mut colors[..cov.len()];
                paint.row(y, x, c);
                t.span(y, x, cov, c);
            });
        })
    }

    /// A whole rectangle of pixels of one colour, quickly where GDI can.
    fn solid(&mut self, r: Area, color: u32) -> Status {
        if let Dest::Dc { hdc, .. } = self.dest
            && color >> 24 == 255
        {
            let clip = self.clip();
            let c = (color >> 16 & 255) | color & 0xff00 | (color & 255) << 16;
            return plain(hdc, || unsafe {
                let b = CreateSolidBrush(c);
                for k in clip.iter() {
                    let k = k.and(&r);
                    if !k.empty() {
                        FillRect(hdc, &[k.x0, k.y0, k.x1, k.y1], b);
                    }
                }
                DeleteObject(b);
                OK
            });
        }
        let copy = self.s.mode == 1;
        self.draw(r, copy, &mut |t, w| {
            let n = (w.x1 - w.x0) as usize;
            let (cov, colors) = (alloc::vec![255u8; n], alloc::vec![mul(color); n]);
            (w.y0..w.y1).for_each(|y| t.span(y, w.x0, &cov, &colors));
        })
    }

    /// A brush's colours in the raster's space.
    pub fn paint(&self, b: &Brush) -> Option<Paint> {
        let o = self.offset();
        let m = match b {
            // (A picture's pixels have their middles where the device's
            // do.)
            Brush::Texture(_) => Matrix::translation(-o, -o).then(&self.raster()),
            _ => self.raster(),
        };
        b.paint(&m, self.s.origin, self.mix())
    }

    pub fn fill(&mut self, b: &Brush, p: &Path) -> Status {
        let Some(paint) = self.paint(b) else { return OK };
        let m = self.raster();
        self.shape(&p.flatten(&m, 0.25), p.winding, self.smooth(), &paint)
    }

    fn fill_rects(&mut self, b: &Brush, rects: impl Iterator<Item = R>) -> Status {
        let m = self.raster();
        let upright = m.upright();
        for r in rects {
            if r.w <= 0.0 || r.h <= 0.0 {
                continue;
            }
            if let Brush::Solid(c) = b
                && upright
            {
                let (p, q) = (m.at((r.x, r.y)), m.at((r.x + r.w, r.y + r.h)));
                let (x0, y0, x1, y1) = (p.0.min(q.0), p.1.min(q.1), p.0.max(q.0), p.1.max(q.1));
                let near = |v: f64| libm::fabs(v - libm::rint(v)) < 1e-3;
                if !self.smooth() || [x0, y0, x1, y1].iter().all(|&v| near(v)) {
                    let i = |v: f64| libm::ceil((v - 0.5).clamp(-1e8, 1e8)) as i32;
                    self.solid(Area::new(i(x0), i(y0), i(x1), i(y1)), *c);
                    continue;
                }
            }
            let mut p = Path::default();
            p.rect(r);
            let e = self.fill(b, &p);
            if e != OK {
                return e;
            }
        }
        OK
    }

    pub fn stroke(&mut self, pen: &Pen, p: &Path) -> Status {
        let Some(paint) = self.paint(&pen.brush) else { return OK };
        let device = self.device();
        let k = device.scale().max(1e-9);
        // Its width in the world.
        let width = match pen.unit {
            0 => pen.width as f64,
            u => pen.width as f64 * unit(u, self.dpi) / k,
        };
        if width * k <= 1.01 && !self.smooth() && pen.plain() {
            return self.thin(&p.flatten(&device, 0.25), &paint);
        }
        let figures = pen.widen_to(p, &self.raster(), 0.25, width, k);
        self.shape(&figures, true, self.smooth(), &paint)
    }

    /// Lines a pixel wide (of the device's space).
    fn thin(&mut self, figures: &[Figure], paint: &Paint) -> Status {
        let copy = self.s.mode == 1;
        self.draw(Area::around(figures, 1.0), copy, &mut |t, r| {
            // (Each pixel once, however many lines are on it.)
            let w = (r.x1 - r.x0) as usize;
            let mut mask = alloc::vec![0u8; w * (r.y1 - r.y0) as usize];
            for f in figures {
                let n = f.pts.len();
                let last = if f.closed { n } else { n.saturating_sub(1).max(1) };
                for i in 0..last {
                    raster::thin(f.pts[i], f.pts[(i + 1).min(if f.closed { i + 1 } else { n - 1 }) % n], r, &mut |x, y| {
                        mask[(y - r.y0) as usize * w + (x - r.x0) as usize] = 255;
                    });
                }
            }
            let mut colors = alloc::vec![0u32; w];
            for (y, m) in mask.chunks_exact(w).enumerate() {
                let Some(a) = m.iter().position(|&c| c != 0) else { continue };
                let b = m.iter().rposition(|&c| c != 0).unwrap_or(a) + 1;
                let y = r.y0 + y as i32;
                paint.row(y, r.x0 + a as i32, &mut colors[..b - a]);
                t.span(y, r.x0 + a as i32, &m[a..b], &colors[..b - a]);
            }
        })
    }

    /// Draw the part `src` (pixels) of a picture on the parallelogram
    /// `to` of the world.
    fn picture(&mut self, i: &mut Image, src: R, to: &[P; 3], a: Option<&Attrs>) -> Status {
        let Some(map) = Matrix::rect_to(src, to) else { return OK };
        let o = self.offset();
        // From the picture's pixels to the raster's.
        let m = map.then(&self.device());
        let whole = m.then(&Matrix::translation(o, o));
        let m = Matrix::translation(-o, -o).then(&whole);
        let Some(mut back) = m.inverse() else { return OK };
        let mut shape = Path::default();
        shape.rect(src);
        let figures = shape.flatten(&whole, 0.25);
        // What of it can be seen.
        let clip = self.clip();
        let Some(b) = clip.iter().copied().reduce(|a, b| Area::new(a.x0.min(b.x0), a.y0.min(b.y0), a.x1.max(b.x1), a.y1.max(b.y1))) else { return OK };
        let seen = Area::around(&figures, 1.0).and(&self.bounds()).and(&b);
        if seen.empty() {
            return OK;
        }
        let (iw, ih) = i.size();
        if let What::Meta(meta) = &i.what {
            // Drawn at the size it has here.
            let k = |x: f64, y: f64| libm::sqrt(x * x + y * y);
            let (kx, ky) = (k(m.0[0], m.0[1]), k(m.0[2], m.0[3]));
            let size = |n: i32, k: f64| libm::ceil(n as f64 * k).clamp(1.0, 4096.0) as i32;
            let (w, h) = (size(iw, kx), size(ih, ky));
            let Some(mut pix) = meta.render(w, h) else { return NO_MEMORY };
            if let Some(a) = a {
                pix.data.iter_mut().for_each(|c| *c = blend::unmul(*c));
                a.apply(1, &mut pix.data);
                pix.data.iter_mut().for_each(|c| *c = mul(*c));
            }
            let to = back.then(&Matrix::scaling(w as f64 / iw.max(1) as f64, h as f64 / ih.max(1) as f64));
            let paint = Paint::Image { part: (0, 0, w, h), pix: Rc::new(pix), wrap: paint::CLAMP, outside: 0, to, mix: self.mix(), inside: true };
            return self.shape(&figures, true, self.smooth(), &paint);
        }
        // (The part of the picture behind that.)
        let c = R::new(seen.x0 as f64, seen.y0 as f64, (seen.x1 - seen.x0) as f64, (seen.y1 - seen.y0) as f64).corners();
        let Some(v) = R::around(c.iter().map(|&p| back.at(p))) else { return OK };
        let cut = |v: f64| v.clamp(-1e8, 1e8);
        let tiled = a.is_some_and(|a| a.wrap != paint::CLAMP);
        let full = (
            libm::floor(cut(src.x)) as i32,
            libm::floor(cut(src.y)) as i32,
            libm::ceil(cut(src.x + src.w)) as i32,
            libm::ceil(cut(src.y + src.h)) as i32,
        );
        let mut part = (full.0, full.1, full.2 - full.0, full.3 - full.1);
        if !tiled {
            let (x0, y0) = (full.0.max(libm::floor(cut(v.x)) as i32 - 3), full.1.max(libm::floor(cut(v.y)) as i32 - 3));
            let (x1, y1) = (full.2.min(libm::ceil(cut(v.x + v.w)) as i32 + 3), full.3.min(libm::ceil(cut(v.y + v.h)) as i32 + 3));
            part = (x0, y0, x1 - x0, y1 - y0);
        }
        if part.2 <= 0 || part.3 <= 0 {
            return OK;
        }
        let Some(mut pix) = i.pix(part, a, 1) else { return NO_MEMORY };
        back = back.then(&Matrix::translation(-part.0 as f64, -part.1 as f64));
        if matches!(self.s.interpolation, 2 | 6 | 7) {
            // Made smaller by halves first.
            while back.scale() >= 1.9 && pix.w > 1 && pix.h > 1 {
                let (w, h) = (pix.w, pix.h);
                pix = pix.halved();
                back = back.then(&Matrix::scaling(pix.w as f64 / w as f64, pix.h as f64 / h as f64));
            }
        }
        // (What is beyond the picture's edges is mixed in by Windows if
        // no wrapping is asked for: pictures made larger fade out there.
        // Not here.)
        let all = (0, 0, pix.w, pix.h);
        let wrap = a.map_or(paint::CLAMP, |a| a.wrap);
        let paint = Paint::Image { pix: Rc::new(pix), part: all, wrap, outside: 0, to: back, mix: self.mix(), inside: true };
        self.shape(&figures, true, self.smooth(), &paint)
    }

    fn set_clip(&mut self, r: Region, mode: u32) -> Status {
        if mode > 5 {
            return INVALID;
        }
        self.s.clip.combine(r, mode);
        self.pixels = None;
        OK
    }

    fn save(&mut self) -> u32 {
        let id = self.next;
        self.next += 1;
        self.saved.push((id, self.s.clone()));
        id
    }

    fn restore(&mut self, id: u32) -> Status {
        if let Some(i) = self.saved.iter().position(|s| s.0 == id) {
            self.s = self.saved[i].1.clone();
            self.saved.truncate(i);
            self.pixels = None;
        }
        OK
    }

    /// Pixels that can be drawn on, in the world.
    fn visible(&mut self) -> R {
        let b = self.bounds();
        let clip = self.clip();
        let v = clip.iter().map(|c| c.and(&b)).filter(|c| !c.empty()).reduce(|a, b| Area::new(a.x0.min(b.x0), a.y0.min(b.y0), a.x1.max(b.x1), a.y1.max(b.y1)));
        let Some(v) = v else { return R::new(0.0, 0.0, 0.0, 0.0) };
        self.to_world(R::new(v.x0 as f64, v.y0 as f64, (v.x1 - v.x0) as f64, (v.y1 - v.y0) as f64))
    }

    fn to_world(&self, r: R) -> R {
        let Some(m) = self.device().inverse() else { return r };
        R::around(r.corners().iter().map(|&p| m.at(p))).unwrap_or(r)
    }

    pub fn hint(&self) -> u32 {
        self.s.hint
    }
}

/// With a DC's own transformation out of the way.
fn plain<T>(hdc: u32, f: impl FnOnce() -> T) -> T {
    unsafe {
        let mut p = [PointI { x: 0, y: 0 }, PointI { x: 4096, y: 4096 }];
        LPtoDP(hdc, p.as_mut_ptr(), 2);
        if (p[0].x, p[0].y, p[1].x, p[1].y) == (0, 0, 4096, 4096) {
            return f();
        }
        SaveDC(hdc);
        ModifyWorldTransform(hdc, 0, 1);
        SetMapMode(hdc, 1);
        SetWindowOrgEx(hdc, 0, 0, 0);
        SetViewportOrgEx(hdc, 0, 0, 0);
        let r = f();
        RestoreDC(hdc, -1);
        r
    }
}

impl Drop for Graphics {
    fn drop(&mut self) {
        if let Dest::Dc { hdc, window, owned, .. } = self.dest
            && owned
        {
            unsafe { ReleaseDC(window, hdc) };
        }
    }
}

// ---- Making them ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateFromHDC(hdc: u32, o: *mut *mut Graphics) -> Status {
    if hdc == 0 {
        return NO_MEMORY;
    }
    match Graphics::of_dc(hdc, 0, false) {
        Some(g) => give(o, g),
        None => INVALID,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateFromHDC2(hdc: u32, _device: u32, o: *mut *mut Graphics) -> Status {
    GdipCreateFromHDC(hdc, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateFromHWND(h: u32, o: *mut *mut Graphics) -> Status {
    let hdc = unsafe { GetDC(h) };
    match Graphics::of_dc(hdc, h, true) {
        Some(g) => give(o, g),
        None => INVALID,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateFromHWNDICM(h: u32, o: *mut *mut Graphics) -> Status {
    GdipCreateFromHWND(h, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetImageGraphicsContext(i: *mut Image, o: *mut *mut Graphics) -> Status {
    let img = get!(i);
    match &mut img.what {
        // (Pictures with a palette cannot be drawn on.)
        What::Bitmap(b) if b.pf & 0x0001_0000 != 0 => return NO_MEMORY,
        What::Bitmap(_) => {}
        What::Meta(m) => {
            let hdc = m.recording();
            let Some(mut g) = Graphics::of_dc(hdc, 0, false) else { return NO_MEMORY };
            g.meta = i;
            return give(o, g);
        }
    }
    let dpi = img.dpi.0;
    give(o, Graphics::on(Dest::Image(i), dpi))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDeleteGraphics(g: *mut Graphics) -> Status {
    let meta = get!(g).meta;
    let e = free(g);
    if let Some(i) = unsafe { meta.as_mut() }
        && let What::Meta(m) = &mut i.what
    {
        m.finish();
    }
    e
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetDC(g: *mut Graphics, o: *mut usize) -> Status {
    let g = get!(g);
    let i = match g.dest {
        Dest::Dc { hdc, .. } => return put(o, handle(hdc)),
        Dest::Image(i) => i,
    };
    if let Some((c, _)) = &g.lent {
        return put(o, handle(c.hdc));
    }
    let Some(b) = (unsafe { (*i).bitmap() }) else { return NOT_IMPLEMENTED };
    let Some(mut c) = Canvas::new(b.w, b.h) else { return NO_MEMORY };
    let w = b.w as usize;
    for (y, d) in c.pixels().chunks_exact_mut(w).enumerate() {
        b.read(y as i32, 0, d);
        d.iter_mut().for_each(|c| *c = mul(*c));
    }
    let was = c.pixels().to_vec();
    let h = c.hdc;
    g.lent = Some((c, was));
    put(o, handle(h))
}

/// What GDI drew on a picture is there, opaque.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipReleaseDC(g: *mut Graphics, _hdc: u32) -> Status {
    let g = get!(g);
    let (Some((mut c, was)), Dest::Image(i)) = (g.lent.take(), &g.dest) else { return OK };
    let Some(b) = (unsafe { (**i).bitmap() }) else { return OK };
    let w = b.w as usize;
    let mut row = alloc::vec![0u32; w];
    for (y, (d, was)) in c.pixels().chunks_exact(w).zip(was.chunks_exact(w)).enumerate() {
        if d == was {
            continue;
        }
        b.read(y as i32, 0, &mut row);
        for ((r, d), was) in row.iter_mut().zip(d).zip(was) {
            if d != was {
                // (An AlphaBlend onto it leaves the alpha it should.)
                *r = if d >> 24 != 0 && d >> 24 != was >> 24 { blend::unmul(*d) } else { *d | 0xff00_0000 };
            }
        }
        b.write(y as i32, 0, &row);
    }
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipFlush(g: *mut Graphics, _sync: u32) -> Status {
    let _ = get!(g);
    unsafe { GdiFlush() };
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateHalftonePalette() -> usize {
    let p = wic::ops::fixed_palette(7, false);
    let mut l = alloc::vec![0x300u32 | (p.len() as u32) << 16];
    l.extend(p.iter().map(|c| (c >> 16 & 255) | c & 0xff00 | (c & 255) << 16));
    handle(unsafe { CreatePalette(l.as_ptr()) })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetNearestColor(g: *mut Graphics, _c: *mut u32) -> Status {
    let _ = get!(g);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipComment(g: *mut Graphics, _n: u32, _p: *const u8) -> Status {
    let _ = get!(g);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetDpiX(g: *mut Graphics, o: *mut f32) -> Status {
    put(o, get!(g).dpi as f32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetDpiY(g: *mut Graphics, o: *mut f32) -> Status {
    put(o, get!(g).dpi as f32)
}

// ---- State ----

macro_rules! state {
    ($($set:ident $get:ident $f:ident: $t:ty, $ok:expr;)*) => {$(
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $set(g: *mut Graphics, v: $t) -> Status {
            let ok: fn($t) -> bool = $ok;
            if !ok(v) {
                return INVALID;
            }
            get!(g).s.$f = v;
            OK
        }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $get(g: *mut Graphics, o: *mut $t) -> Status {
            put(o, get!(g).s.$f)
        }
    )*};
}

state! {
    GdipSetPageUnit GdipGetPageUnit page_unit: u32, |v| (1..=6).contains(&v);
    GdipSetPageScale GdipGetPageScale page_scale: f32, |v| v > 0.0 && v < 1e9;
    GdipSetSmoothingMode GdipGetSmoothingMode smoothing: u32, |v| v <= 5;
    GdipSetPixelOffsetMode GdipGetPixelOffsetMode offset: u32, |v| v <= 4;
    GdipSetInterpolationMode GdipGetInterpolationMode interpolation: u32, |v| v <= 7;
    GdipSetCompositingMode GdipGetCompositingMode mode: u32, |v| v <= 1;
    GdipSetCompositingQuality GdipGetCompositingQuality quality: u32, |v| v <= 4;
    GdipSetTextRenderingHint GdipGetTextRenderingHint hint: u32, |v| v <= 5;
    GdipSetTextContrast GdipGetTextContrast contrast: u32, |v| v <= 12;
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipResetPageTransform(g: *mut Graphics) -> Status {
    let g = get!(g);
    (g.s.page_unit, g.s.page_scale) = (1, 1.0);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetRenderingOrigin(g: *mut Graphics, x: i32, y: i32) -> Status {
    get!(g).s.origin = (x, y);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetRenderingOrigin(g: *mut Graphics, x: *mut i32, y: *mut i32) -> Status {
    let o = get!(g).s.origin;
    put(x, o.0) | put(y, o.1)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetWorldTransform(g: *mut Graphics, m: *mut Matrix) -> Status {
    let m = *get!(m);
    if m.det() == 0.0 {
        return INVALID;
    }
    get!(g).s.world = m;
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetWorldTransform(g: *mut Graphics, m: *mut Matrix) -> Status {
    *get!(m) = get!(g).s.world;
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipResetWorldTransform(g: *mut Graphics) -> Status {
    get!(g).s.world = IDENTITY;
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipMultiplyWorldTransform(g: *mut Graphics, m: *mut Matrix, order: u32) -> Status {
    let m = *get!(m);
    if m.det() == 0.0 {
        return INVALID;
    }
    join(&mut get!(g).s.world, &m, order)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipTranslateWorldTransform(g: *mut Graphics, x: f32, y: f32, order: u32) -> Status {
    join(&mut get!(g).s.world, &Matrix::translation(x as f64, y as f64), order)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipScaleWorldTransform(g: *mut Graphics, x: f32, y: f32, order: u32) -> Status {
    if x == 0.0 || y == 0.0 {
        return INVALID;
    }
    join(&mut get!(g).s.world, &Matrix::scaling(x as f64, y as f64), order)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipRotateWorldTransform(g: *mut Graphics, a: f32, order: u32) -> Status {
    join(&mut get!(g).s.world, &Matrix::rotation(a as f64), order)
}

/// CoordinateSpace: world, page, device.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipTransformPoints(g: *mut Graphics, to: u32, from: u32, p: *mut PointF, n: i32) -> Status {
    let g = get!(g);
    let Some(p) = many_mut(p, n) else { return INVALID };
    let space = |s: u32| match s {
        0 => Some(g.device()),
        1 => Some(g.page().then(&g.s.base)),
        2 => Some(IDENTITY),
        _ => None,
    };
    let (Some(a), Some(b)) = (space(from), space(to).and_then(|m| m.inverse())) else { return INVALID };
    let m = a.then(&b);
    p.iter_mut().for_each(|p| *p = ptf(m.at(pt(p))));
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSaveGraphics(g: *mut Graphics, o: *mut u32) -> Status {
    let id = get!(g).save();
    put(o, id)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipRestoreGraphics(g: *mut Graphics, id: u32) -> Status {
    get!(g).restore(id)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipEndContainer(g: *mut Graphics, id: u32) -> Status {
    get!(g).restore(id)
}

fn container(g: &mut Graphics, map: Matrix, o: *mut u32) -> Status {
    let id = g.save();
    let mut outer = g.s.outer.clone();
    outer.combine(g.s.clip.clone(), area::INTERSECT);
    g.s = State { base: map.then(&g.device()), outer, ..State::new() };
    g.pixels = None;
    put(o, id)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipBeginContainer2(g: *mut Graphics, o: *mut u32) -> Status {
    container(get!(g), IDENTITY, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipBeginContainer(g: *mut Graphics, to: *const RectF, from: *const RectF, u: u32, o: *mut u32) -> Status {
    let g = get!(g);
    let (Some(to), Some(from)) = (unsafe { to.as_ref() }, unsafe { from.as_ref() }) else { return INVALID };
    if !(2..=6).contains(&u) || from.w <= 0.0 || from.h <= 0.0 {
        return INVALID;
    }
    let k = unit(u, g.dpi);
    let f = rect(from.x * k as f32, from.y * k as f32, from.w * k as f32, from.h * k as f32);
    let t = rectf(to);
    match Matrix::rect_to(f, &[(t.x, t.y), (t.x + t.w, t.y), (t.x, t.y + t.h)]) {
        Some(m) => container(g, m, o),
        None => INVALID,
    }
}

// ---- Clipping ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetClipRect(g: *mut Graphics, x: f32, y: f32, w: f32, h: f32, mode: u32) -> Status {
    let g = get!(g);
    let mut r = Region::Rect(rect(x, y, w, h));
    r.transform(&g.device());
    g.set_clip(r, mode)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetClipPath(g: *mut Graphics, p: *mut Path, mode: u32) -> Status {
    let g = get!(g);
    let mut r = Region::Path(get!(p).clone());
    r.transform(&g.device());
    g.set_clip(r, mode)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetClipRegion(g: *mut Graphics, r: *mut Region, mode: u32) -> Status {
    let g = get!(g);
    let mut r = get!(r).clone();
    r.transform(&g.device());
    g.set_clip(r, mode)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetClipHrgn(g: *mut Graphics, h: u32, mode: u32) -> Status {
    let Some(v) = rgn_rects(h) else { return INVALID };
    get!(g).set_clip(crate::region::of_rects(&v), mode)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetClipGraphics(g: *mut Graphics, o: *mut Graphics, mode: u32) -> Status {
    let r = get!(o).s.clip.clone();
    get!(g).set_clip(r, mode)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipResetClip(g: *mut Graphics) -> Status {
    get!(g).set_clip(Region::Infinite, area::REPLACE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipTranslateClip(g: *mut Graphics, x: f32, y: f32) -> Status {
    let g = get!(g);
    let d = g.device().vector((x as f64, y as f64));
    g.s.clip.transform(&Matrix::translation(d.0, d.1));
    g.pixels = None;
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetClip(g: *mut Graphics, r: *mut Region) -> Status {
    let g = get!(g);
    let mut c = g.s.clip.clone();
    if let Some(m) = g.device().inverse() {
        c.transform(&m);
    }
    *get!(r) = c;
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetClipBounds(g: *mut Graphics, o: *mut RectF) -> Status {
    let g = get!(g);
    let r = g.s.clip.bounds(&IDENTITY).unwrap_or(crate::region::INFINITE);
    put(o, to_rectf(g.to_world(r)))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetVisibleClipBounds(g: *mut Graphics, o: *mut RectF) -> Status {
    let r = get!(g).visible();
    put(o, to_rectf(r))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipIsClipEmpty(g: *mut Graphics, o: *mut i32) -> Status {
    let r = get!(g).clip();
    put(o, r.is_empty() as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipIsVisibleClipEmpty(g: *mut Graphics, o: *mut i32) -> Status {
    let r = get!(g).visible();
    put(o, (r.w <= 0.0) as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipIsVisiblePoint(g: *mut Graphics, x: f32, y: f32, o: *mut i32) -> Status {
    GdipIsVisibleRect(g, x, y, 0.0, 0.0, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipIsVisibleRect(g: *mut Graphics, x: f32, y: f32, w: f32, h: f32, o: *mut i32) -> Status {
    let g = get!(g);
    let m = g.device();
    let Some(r) = R::around(rect(x, y, w, h).corners().iter().map(|&p| m.at(p))) else { return INVALID };
    let b = g.bounds();
    let (x0, y0) = (libm::rint(r.x) as i32, libm::rint(r.y) as i32);
    let (x1, y1) = ((libm::rint(r.x + r.w) as i32).max(x0 + 1), (libm::rint(r.y + r.h) as i32).max(y0 + 1));
    let r = Area::new(x0, y0, x1, y1).and(&b);
    let seen = g.clip().iter().any(|c| !c.and(&r).empty());
    put(o, seen as i32)
}

// ---- Shapes ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGraphicsClear(g: *mut Graphics, c: u32) -> Status {
    let g = get!(g);
    let mode = core::mem::replace(&mut g.s.mode, 1);
    let b = g.bounds();
    let e = g.solid(b, c);
    g.s.mode = mode;
    e
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipFillPath(g: *mut Graphics, b: *mut Brush, p: *mut Path) -> Status {
    get!(g).fill(get!(b), get!(p))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawPath(g: *mut Graphics, pen: *mut Pen, p: *mut Path) -> Status {
    get!(g).stroke(get!(pen), get!(p))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipFillRectangle(g: *mut Graphics, b: *mut Brush, x: f32, y: f32, w: f32, h: f32) -> Status {
    get!(g).fill_rects(get!(b), [rect(x, y, w, h)].into_iter())
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipFillRectangles(g: *mut Graphics, b: *mut Brush, r: *const RectF, n: i32) -> Status {
    let Some(r) = many(r, n) else { return INVALID };
    get!(g).fill_rects(get!(b), r.iter().map(rectf))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipFillRegion(g: *mut Graphics, b: *mut Brush, r: *mut Region) -> Status {
    let (g, b, r) = (get!(g), get!(b), get!(r));
    let mut r = r.clone();
    r.transform(&g.device());
    // (As a clip, for the surface.)
    let was = (g.s.clip.clone(), g.pixels.take());
    g.s.clip.combine(r, area::INTERSECT);
    let a = g.bounds();
    let e = match (g.paint(b), b) {
        (_, Brush::Solid(c)) => g.solid(a, *c),
        (Some(p), _) => {
            let mut f = Path::default();
            f.rect(R::new(a.x0 as f64, a.y0 as f64, (a.x1 - a.x0) as f64, (a.y1 - a.y0) as f64));
            g.shape(&f.flatten(&IDENTITY, 1.0), false, false, &p)
        }
        _ => OK,
    };
    (g.s.clip, g.pixels) = was;
    e
}

fn path(f: impl FnOnce(&mut Path)) -> Path {
    let mut p = Path::default();
    f(&mut p);
    p
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipFillEllipse(g: *mut Graphics, b: *mut Brush, x: f32, y: f32, w: f32, h: f32) -> Status {
    get!(g).fill(get!(b), &path(|p| p.ellipse(rect(x, y, w, h))))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipFillPie(g: *mut Graphics, b: *mut Brush, x: f32, y: f32, w: f32, h: f32, a: f32, s: f32) -> Status {
    get!(g).fill(get!(b), &path(|p| p.pie(rect(x, y, w, h), a as f64, s as f64)))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipFillPolygon(g: *mut Graphics, b: *mut Brush, q: *const PointF, n: i32, mode: u32) -> Status {
    let Some(q) = pts(q, n) else { return INVALID };
    let mut p = path(|p| p.polygon(&q));
    p.winding = mode == 1;
    get!(g).fill(get!(b), &p)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipFillPolygon2(g: *mut Graphics, b: *mut Brush, q: *const PointF, n: i32) -> Status {
    GdipFillPolygon(g, b, q, n, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipFillClosedCurve(g: *mut Graphics, b: *mut Brush, q: *const PointF, n: i32) -> Status {
    GdipFillClosedCurve2(g, b, q, n, 0.5, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipFillClosedCurve2(g: *mut Graphics, b: *mut Brush, q: *const PointF, n: i32, t: f32, mode: u32) -> Status {
    let Some(q) = pts(q, n).filter(|_| n >= 3) else { return INVALID };
    let mut p = path(|p| p.closed_curve(&q, t as f64));
    p.winding = mode == 1;
    get!(g).fill(get!(b), &p)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawLine(g: *mut Graphics, pen: *mut Pen, x: f32, y: f32, u: f32, v: f32) -> Status {
    get!(g).stroke(get!(pen), &path(|p| p.lines(&[(x as f64, y as f64), (u as f64, v as f64)])))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawLines(g: *mut Graphics, pen: *mut Pen, q: *const PointF, n: i32) -> Status {
    let Some(q) = pts(q, n).filter(|_| n >= 2) else { return INVALID };
    get!(g).stroke(get!(pen), &path(|p| p.lines(&q)))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawPolygon(g: *mut Graphics, pen: *mut Pen, q: *const PointF, n: i32) -> Status {
    let Some(q) = pts(q, n).filter(|_| n >= 2) else { return INVALID };
    get!(g).stroke(get!(pen), &path(|p| p.polygon(&q)))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawRectangle(g: *mut Graphics, pen: *mut Pen, x: f32, y: f32, w: f32, h: f32) -> Status {
    GdipDrawRectangles(g, pen, &RectF { x, y, w, h }, 1)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawRectangles(g: *mut Graphics, pen: *mut Pen, r: *const RectF, n: i32) -> Status {
    let (g, pen) = (get!(g), get!(pen));
    let Some(r) = many(r, n) else { return INVALID };
    for r in r {
        let mut r = rectf(r);
        if r.w < 0.0 || r.h < 0.0 {
            continue;
        }
        if pen.mode == 1 {
            // PenAlignmentInset: all of it inside.
            let w = (pen.width as f64).max(1.0);
            let d = libm::floor(w / 2.0);
            r = R::new(r.x + d, r.y + d, (r.w - 2.0 * d).max(0.0), (r.h - 2.0 * d).max(0.0));
        }
        let e = g.stroke(pen, &path(|p| p.polygon(&r.corners())));
        if e != OK {
            return e;
        }
    }
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawEllipse(g: *mut Graphics, pen: *mut Pen, x: f32, y: f32, w: f32, h: f32) -> Status {
    get!(g).stroke(get!(pen), &path(|p| p.ellipse(rect(x, y, w, h))))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawArc(g: *mut Graphics, pen: *mut Pen, x: f32, y: f32, w: f32, h: f32, a: f32, s: f32) -> Status {
    get!(g).stroke(get!(pen), &path(|p| p.arc(rect(x, y, w, h), a as f64, s as f64)))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawPie(g: *mut Graphics, pen: *mut Pen, x: f32, y: f32, w: f32, h: f32, a: f32, s: f32) -> Status {
    get!(g).stroke(get!(pen), &path(|p| p.pie(rect(x, y, w, h), a as f64, s as f64)))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawBezier(g: *mut Graphics, pen: *mut Pen, a: f32, b: f32, c: f32, d: f32, e: f32, f: f32, u: f32, v: f32) -> Status {
    let q = [(a as f64, b as f64), (c as f64, d as f64), (e as f64, f as f64), (u as f64, v as f64)];
    get!(g).stroke(get!(pen), &path(|p| p.beziers(&q)))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawBeziers(g: *mut Graphics, pen: *mut Pen, q: *const PointF, n: i32) -> Status {
    let Some(q) = pts(q, n).filter(|_| n >= 4 && n % 3 == 1) else { return INVALID };
    get!(g).stroke(get!(pen), &path(|p| p.beziers(&q)))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawCurve(g: *mut Graphics, pen: *mut Pen, q: *const PointF, n: i32) -> Status {
    GdipDrawCurve2(g, pen, q, n, 0.5)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawCurve2(g: *mut Graphics, pen: *mut Pen, q: *const PointF, n: i32, t: f32) -> Status {
    GdipDrawCurve3(g, pen, q, n, 0, n - 1, t)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawCurve3(g: *mut Graphics, pen: *mut Pen, q: *const PointF, n: i32, from: i32, segs: i32, t: f32) -> Status {
    let Some(q) = pts(q, n).filter(|_| n >= 2 && from >= 0 && segs >= 1 && from + segs < n) else { return INVALID };
    get!(g).stroke(get!(pen), &path(|p| p.curve(&q, from as usize, segs as usize, t as f64)))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawClosedCurve(g: *mut Graphics, pen: *mut Pen, q: *const PointF, n: i32) -> Status {
    GdipDrawClosedCurve2(g, pen, q, n, 0.5)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawClosedCurve2(g: *mut Graphics, pen: *mut Pen, q: *const PointF, n: i32, t: f32) -> Status {
    let Some(q) = pts(q, n).filter(|_| n >= 3) else { return INVALID };
    get!(g).stroke(get!(pen), &path(|p| p.closed_curve(&q, t as f64)))
}

// ---- Pictures ----

/// A picture's size as it is drawn without one given: as large as its
/// resolution says.
fn natural(g: &Graphics, i: &Image) -> (f64, f64) {
    let (w, h) = i.size();
    let k = unit(g.s.page_unit, g.dpi);
    (w as f64 * g.dpi / i.dpi.0.max(1.0) / k, h as f64 * g.dpi / i.dpi.1.max(1.0) / k)
}

/// All of a picture in its pixels.
fn all(i: &Image) -> R {
    let (w, h) = i.size();
    R::new(0.0, 0.0, w as f64, h as f64)
}

fn upright(r: R) -> [P; 3] {
    [(r.x, r.y), (r.x + r.w, r.y), (r.x, r.y + r.h)]
}

/// A part given in a unit, in the picture's pixels.
fn part(i: &Image, x: f32, y: f32, w: f32, h: f32, u: u32) -> R {
    let (a, b) = (unit(u, i.dpi.0), unit(u, i.dpi.1));
    R::new(x as f64 * a, y as f64 * b, w as f64 * a, h as f64 * b)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawImage(g: *mut Graphics, i: *mut Image, x: f32, y: f32) -> Status {
    let (g, i) = (get!(g), get!(i));
    let (w, h) = natural(g, i);
    g.picture(i, all(i), &upright(R::new(x as f64, y as f64, w, h)), None)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawImageRect(g: *mut Graphics, i: *mut Image, x: f32, y: f32, w: f32, h: f32) -> Status {
    let (g, i) = (get!(g), get!(i));
    g.picture(i, all(i), &upright(rect(x, y, w, h)), None)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawImagePoints(g: *mut Graphics, i: *mut Image, p: *const PointF, n: i32) -> Status {
    let (g, i) = (get!(g), get!(i));
    let Some(p) = pts(p, n).filter(|_| n == 3) else { return INVALID };
    g.picture(i, all(i), &[p[0], p[1], p[2]], None)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawImagePointRect(g: *mut Graphics, i: *mut Image, x: f32, y: f32, sx: f32, sy: f32, sw: f32, sh: f32, u: u32) -> Status {
    let (g, i) = (get!(g), get!(i));
    let s = part(i, sx, sy, sw, sh, u);
    let k = unit(g.s.page_unit, g.dpi);
    let r = R::new(x as f64, y as f64, s.w * g.dpi / i.dpi.0.max(1.0) / k, s.h * g.dpi / i.dpi.1.max(1.0) / k);
    g.picture(i, s, &upright(r), None)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawImageRectRect(g: *mut Graphics, i: *mut Image, x: f32, y: f32, w: f32, h: f32, sx: f32, sy: f32, sw: f32, sh: f32, u: u32, a: *mut Attrs, _cb: usize, _data: usize) -> Status {
    let (g, i) = (get!(g), get!(i));
    let s = part(i, sx, sy, sw, sh, u);
    g.picture(i, s, &upright(rect(x, y, w, h)), unsafe { a.as_ref() })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawImagePointsRect(g: *mut Graphics, i: *mut Image, p: *const PointF, n: i32, sx: f32, sy: f32, sw: f32, sh: f32, u: u32, a: *mut Attrs, _cb: usize, _data: usize) -> Status {
    let (g, i) = (get!(g), get!(i));
    let Some(p) = pts(p, n).filter(|_| n == 3) else { return INVALID };
    let s = part(i, sx, sy, sw, sh, u);
    g.picture(i, s, &[p[0], p[1], p[2]], unsafe { a.as_ref() })
}

/// A CachedBitmap.
pub struct Cached(Rc<Pix>);

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateCachedBitmap(i: *mut Image, g: *mut Graphics, o: *mut *mut Cached) -> Status {
    let _ = get!(g);
    let i = get!(i);
    let (w, h) = i.size();
    match i.pix((0, 0, w, h), None, 1) {
        Some(p) => give(o, Cached(Rc::new(p))),
        None => NO_MEMORY,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDeleteCachedBitmap(c: *mut Cached) -> Status {
    free(c)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawCachedBitmap(g: *mut Graphics, c: *mut Cached, x: i32, y: i32) -> Status {
    let (g, c) = (get!(g), get!(c));
    let at = g.device().at((x as f64, y as f64));
    let (x, y) = (libm::rint(at.0), libm::rint(at.1));
    let (w, h) = (c.0.w, c.0.h);
    let f = path(|p| p.rect(R::new(x, y, w as f64, h as f64))).flatten(&IDENTITY, 1.0);
    let p = Paint::Image { pix: c.0.clone(), part: (0, 0, w, h), wrap: paint::CLAMP, outside: 0, to: Matrix::translation(-x, -y), mix: Mix::Nearest, inside: false };
    g.shape(&f, false, false, &p)
}

/// Draw a picture (GdipEnumerateMetafile...) on a parallelogram.
pub fn draw_image(g: &mut Graphics, i: &mut Image, src: Option<R>, to: Option<&[P; 3]>, at: P, a: Option<&Attrs>) -> Status {
    let s = src.unwrap_or(all(i));
    let (w, h) = natural(g, i);
    let to = to.copied().unwrap_or(upright(R::new(at.0, at.1, w, h)));
    g.picture(i, s, &to, a)
}
