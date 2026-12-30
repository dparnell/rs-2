//! A font file's contents, and IDWriteFontFace to IDWriteFontFace3.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use gpi::math::floor;
use gpi::ttf::{Op, Outline, Ttf};

use crate::com::*;
use crate::{FILEFORMAT, objects, vtbl};

/// DWRITE_FONT_METRICS.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Metrics {
    pub units: u16,
    pub ascent: u16,
    pub descent: u16,
    pub gap: i16,
    pub cap: u16,
    pub x: u16,
    pub under: i16,
    pub under_size: u16,
    pub strike: i16,
    pub strike_size: u16,
}

/// DWRITE_FONT_METRICS1.
#[repr(C)]
pub struct Metrics1 {
    m: Metrics,
    bbox: [i16; 4],
    sub: [i16; 4],
    sup: [i16; 4],
    typo: i32,
}

/// A font as read from a file.
pub struct Data {
    ttf: Ttf,
    /// What `ttf` points into: never changed, dropped after it.
    bytes: Box<[u8]>,
    pub m: Metrics,
    pub weight: u32,
    pub stretch: u32,
    /// 0 upright, 1 oblique, 2 italic.
    pub style: u32,
    pub panose: [u8; 10],
    pub symbol: bool,
    pub mono: bool,
}

fn be(b: &[u8], o: usize) -> u16 {
    b.get(o..o + 2).map_or(0, |x| u16::from_be_bytes([x[0], x[1]]))
}
fn be32(b: &[u8], o: usize) -> usize {
    (be(b, o) as usize) << 16 | be(b, o + 2) as usize
}

pub fn readable(d: &[u8]) -> bool {
    // Only looked at here: the borrow ends with the call.
    Ttf::parse(unsafe { core::mem::transmute::<&[u8], &'static [u8]>(d) }).is_some()
}

impl Data {
    pub fn read(bytes: Box<[u8]>) -> Option<Arc<Data>> {
        // The box does not move its bytes, and `ttf` goes before it.
        let ttf = Ttf::parse(unsafe { core::mem::transmute::<&[u8], &'static [u8]>(&bytes) })?;
        let mut d = Data { ttf, bytes, m: Metrics::default(), weight: 400, stretch: 5, style: 0, panose: [0; 10], symbol: false, mono: false };
        let (os2, hhea, post) = (d.table(b"OS/2").to_vec(), d.table(b"hhea").to_vec(), d.table(b"post").to_vec());
        let signed = |t: &[u8], o| be(t, o) as i16;
        let selection = be(&os2, 62);
        let u = d.ttf.units;
        let mut m = Metrics {
            units: u,
            under: if post.is_empty() { -(u as i16) / 10 } else { signed(&post, 8) },
            under_size: if post.is_empty() { u / 20 } else { be(&post, 10) },
            ..Default::default()
        };
        if os2.len() >= 78 {
            // USE_TYPO_METRICS, else the Windows ones with hhea's gap.
            if selection & 0x80 != 0 {
                m.ascent = signed(&os2, 68).max(0) as u16;
                m.descent = (-(signed(&os2, 70) as i32)).max(0) as u16;
                m.gap = signed(&os2, 72);
            } else {
                m.ascent = be(&os2, 74);
                m.descent = be(&os2, 76);
                let h = signed(&hhea, 4) as i32 - signed(&hhea, 6) as i32 + signed(&hhea, 8) as i32;
                m.gap = (h - m.ascent as i32 - m.descent as i32).max(0) as i16;
            }
            m.strike_size = be(&os2, 26);
            m.strike = signed(&os2, 28);
            d.weight = (be(&os2, 4) as u32).clamp(1, 999);
            d.stretch = (be(&os2, 6) as u32).clamp(1, 9);
            d.panose.copy_from_slice(&os2[32..42]);
            d.style = if selection & 1 != 0 { 2 } else if selection & 0x200 != 0 { 1 } else { 0 };
        } else {
            m.ascent = signed(&hhea, 4).max(0) as u16;
            m.descent = (-(signed(&hhea, 6) as i32)).max(0) as u16;
            m.gap = signed(&hhea, 8);
            m.strike = (u / 4) as i16;
            m.strike_size = u / 20;
            d.weight = if d.ttf.bold { 700 } else { 400 };
            d.style = if d.ttf.italic { 2 } else { 0 };
        }
        m.x = if d.ttf.x_height > 0 { d.ttf.x_height as u16 } else { u / 2 };
        m.cap = if d.ttf.cap_height > 0 { d.ttf.cap_height as u16 } else { u / 10 * 7 };
        d.m = m;
        d.mono = be32(&post, 12) != 0 || d.panose[0] == 2 && d.panose[3] == 9;
        let cmap = d.table(b"cmap");
        d.symbol = (0..be(cmap, 2) as usize).any(|i| be(cmap, 4 + 8 * i) == 3 && be(cmap, 6 + 8 * i) == 0);
        Some(Arc::new(d))
    }

    /// A table's bytes (none: empty).
    pub fn table(&self, tag: &[u8]) -> &[u8] {
        let b = &self.bytes;
        (0..be(b, 4) as usize)
            .map(|i| 12 + 16 * i)
            .find(|&r| b.get(r..r + 4) == Some(tag))
            .and_then(|r| b.get(be32(b, r + 8)..be32(b, r + 8) + be32(b, r + 12)))
            .unwrap_or(&[])
    }

    pub fn size(&self) -> usize {
        self.bytes.len()
    }

    /// A name of the font: Windows' in English, else the Macintosh's.
    pub fn name(&self, id: u16) -> Option<String> {
        let t = self.table(b"name");
        let strings = be(t, 4) as usize;
        let mut mac = None;
        for i in 0..be(t, 2) as usize {
            let r = 6 + 12 * i;
            if be(t, r + 6) != id {
                continue;
            }
            let at = strings + be(t, r + 10) as usize;
            let Some(s) = t.get(at..at + be(t, r + 8) as usize) else { continue };
            match (be(t, r), be(t, r + 4)) {
                (3, 0x409) => {
                    let w: Vec<u16> = s.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect();
                    return Some(String::from_utf16_lossy(&w));
                }
                (1, _) => mac = Some(s.iter().map(|&c| c as char).collect()),
                _ => {}
            }
        }
        mac
    }

    /// The family as DirectWrite names it, and the face in it.
    pub fn family(&self) -> String {
        self.name(16).or_else(|| self.name(1)).unwrap_or_default()
    }
    pub fn face(&self) -> String {
        self.name(17).or_else(|| self.name(2)).unwrap_or_default()
    }

    pub fn glyph(&self, c: u32) -> u16 {
        char::from_u32(c).map_or(0, |c| self.ttf.glyph_index(c))
    }
    pub fn has(&self, c: u32) -> bool {
        self.glyph(c) != 0
    }
    pub fn glyphs(&self) -> u16 {
        self.ttf.glyphs
    }
    pub fn advance(&self, g: u16) -> i32 {
        self.ttf.advance(g) as i32
    }
    pub fn outline(&self, g: u16) -> Outline {
        if g < self.ttf.glyphs { self.ttf.outline(g) } else { Vec::new() }
    }

    /// The ranges of characters it has.
    fn ranges(&self) -> Vec<[u32; 2]> {
        let mut v: Vec<[u32; 2]> = Vec::new();
        for c in (0x20..0xffffu32).filter(|&c| self.has(c)) {
            match v.last_mut() {
                Some(r) if r[1] + 1 == c => r[1] = c,
                _ => v.push([c, c]),
            }
        }
        v
    }
}

/// The box around an outline: left, bottom, right, top.
fn bounds(o: &Outline) -> Option<[f64; 4]> {
    let mut b: Option<[f64; 4]> = None;
    let mut add = |p: (f64, f64)| {
        let r = b.get_or_insert([p.0, p.1, p.0, p.1]);
        *r = [r[0].min(p.0), r[1].min(p.1), r[2].max(p.0), r[3].max(p.1)];
    };
    for op in o {
        match *op {
            Op::M(p) | Op::L(p) => add(p),
            Op::Q(a, p) => {
                add(a);
                add(p);
            }
            Op::C(a, c, p) => {
                add(a);
                add(c);
                add(p);
            }
        }
    }
    b
}

pub struct Face {
    pub data: Arc<Data>,
    pub file: Ref,
    pub index: u32,
    /// DWRITE_FONT_SIMULATIONS: 1 bold, 2 oblique.
    pub sim: u32,
}

/// How much further a simulated bold glyph goes, as a part of the em.
pub const BOLDER: f64 = 1.0 / 40.0;
/// The slant of a simulated oblique (20 degrees).
pub const SLANT: f64 = 0.364;

pub fn open(f: Ref, index: u32, sim: u32) -> Result<usize, u32> {
    if index != 0 {
        return Err(E_INVALIDARG);
    }
    let data = objects::known(&f).map_or_else(|| Data::read(crate::file::bytes(&f)?).ok_or(FILEFORMAT), Ok)?;
    Ok(new(data, f, index, sim))
}

pub fn new(data: Arc<Data>, file: Ref, index: u32, sim: u32) -> usize {
    make(&vtbl::FACE, Face { data, file, index, sim })
}

/// The data and simulations of a face, if it is one of this DLL's.
pub fn of(p: usize) -> Option<&'static Face> {
    is_of(p, &vtbl::FACE).then(|| unsafe { &(*(p as *const Obj<Face>)).v })
}

type This<'a> = &'a Obj<Face>;

/// DWRITE_FONT_FACE_TYPE_TRUETYPE.
pub(crate) unsafe extern "C" fn face_GetType(_this: usize) -> u32 {
    1
}

pub(crate) unsafe extern "C" fn face_GetFiles(this: This, n: *mut u32, files: *mut usize) -> u32 {
    if n.is_null() {
        return E_INVALIDARG;
    }
    if !files.is_null() {
        if unsafe { *n } < 1 {
            return crate::INSUFFICIENT_BUFFER;
        }
        put(files, this.v.file.clone().give());
    }
    put(n, 1);
    S_OK
}

pub(crate) unsafe extern "C" fn face_GetIndex(this: This) -> u32 {
    this.v.index
}
pub(crate) unsafe extern "C" fn face_GetSimulations(this: This) -> u32 {
    this.v.sim
}
pub(crate) unsafe extern "C" fn face_IsSymbolFont(this: This) -> i32 {
    this.v.data.symbol as i32
}
pub(crate) unsafe extern "C" fn face_GetMetrics(this: This, m: *mut Metrics) {
    put(m, this.v.data.m);
}
pub(crate) unsafe extern "C" fn face_GetGlyphCount(this: This) -> u16 {
    this.v.data.glyphs()
}

/// DWRITE_GLYPH_METRICS: left side bearing, advance, right side bearing,
/// top side bearing, vertical advance, bottom side bearing, vertical origin.
pub(crate) unsafe extern "C" fn face_GetDesignGlyphMetrics(this: This, g: *const u16, n: u32, out: *mut [i32; 7], _sideways: i32) -> u32 {
    let d = &this.v.data;
    let origin = d.m.ascent as i32;
    let height = origin + d.m.descent as i32;
    for i in 0..n as usize {
        let g = unsafe { g.add(i).read_unaligned() };
        let adv = d.advance(g);
        let [l, b, r, t] = bounds(&d.outline(g)).unwrap_or([0.0, origin as f64, adv as f64, origin as f64]).map(|v| floor(v + 0.5) as i32);
        put(unsafe { out.add(i) }, [l, adv, adv - r, origin - t, height, height - (origin - b), origin]);
    }
    S_OK
}

pub(crate) unsafe extern "C" fn face_GetGlyphIndices(this: This, c: *const u32, n: u32, out: *mut u16) -> u32 {
    for i in 0..n as usize {
        put(unsafe { out.add(i) }, this.v.data.glyph(unsafe { c.add(i).read_unaligned() }));
    }
    S_OK
}

pub(crate) unsafe extern "C" fn face_TryGetFontTable(this: This, tag: u32, p: *mut usize, n: *mut u32, cx: *mut usize, exists: *mut i32) -> u32 {
    let t = this.v.data.table(&tag.to_le_bytes());
    put(p, if t.is_empty() { 0 } else { t.as_ptr() as usize });
    put(n, t.len() as u32);
    put(cx, 0);
    put(exists, !t.is_empty() as i32);
    S_OK
}
pub(crate) unsafe extern "C" fn face_ReleaseFontTable(_this: usize, _cx: usize) {}

/// The outline to an IDWriteGeometrySink: y downwards, scaled to `em`.
pub(crate) unsafe extern "C" fn face_GetGlyphRunOutline(this: This, em: f32, g: *const u16, adv: *const f32, off: *const [f32; 2], n: u32, _sideways: i32, rtl: i32, sink: usize) -> u32 {
    if sink == 0 {
        return E_INVALIDARG;
    }
    let f = |slot: usize| unsafe { *(*(sink as *const *const usize)).add(slot) };
    let fill: extern "stdcall" fn(usize, u32) = unsafe { core::mem::transmute(f(3)) };
    // D2D1_POINT_2F goes by value: eight bytes.
    let begin: extern "stdcall" fn(usize, u64, u32) = unsafe { core::mem::transmute(f(5)) };
    let lines: extern "stdcall" fn(usize, *const [f32; 2], u32) = unsafe { core::mem::transmute(f(6)) };
    let curves: extern "stdcall" fn(usize, *const [f32; 6], u32) = unsafe { core::mem::transmute(f(7)) };
    let end: extern "stdcall" fn(usize, u32) = unsafe { core::mem::transmute(f(8)) };
    fill(sink, 1); // D2D1_FILL_MODE_WINDING
    let d = &this.v.data;
    let s = em as f64 / d.m.units as f64;
    let slant = if this.v.sim & 2 != 0 { SLANT } else { 0.0 };
    let mut pen = 0.0f64;
    for i in 0..n as usize {
        let g = unsafe { g.add(i).read_unaligned() };
        let a = if adv.is_null() { d.advance(g) as f64 * s } else { unsafe { adv.add(i).read_unaligned() as f64 } };
        let o = if off.is_null() { [0.0; 2] } else { unsafe { off.add(i).read_unaligned() } };
        let (x0, y0) = if rtl != 0 { (pen - a - o[0] as f64, -o[1] as f64) } else { (pen + o[0] as f64, -o[1] as f64) };
        pen += if rtl != 0 { -a } else { a };
        let t = |p: (f64, f64)| [(x0 + (p.0 + slant * p.1) * s) as f32, (y0 - p.1 * s) as f32];
        let mut at = (0.0, 0.0);
        let mut open = false;
        for op in d.outline(g) {
            match op {
                Op::M(p) => {
                    if open {
                        end(sink, 1); // D2D1_FIGURE_END_CLOSED
                    }
                    let q = t(p);
                    begin(sink, q[0].to_bits() as u64 | (q[1].to_bits() as u64) << 32, 0); // FILLED
                    open = true;
                    at = p;
                }
                Op::L(p) => {
                    lines(sink, &t(p), 1);
                    at = p;
                }
                Op::Q(c, p) => {
                    let k = 2.0 / 3.0;
                    let (a, b) = ((at.0 + (c.0 - at.0) * k, at.1 + (c.1 - at.1) * k), (p.0 + (c.0 - p.0) * k, p.1 + (c.1 - p.1) * k));
                    let (a, b, e) = (t(a), t(b), t(p));
                    curves(sink, &[a[0], a[1], b[0], b[1], e[0], e[1]], 1);
                    at = p;
                }
                Op::C(a, b, p) => {
                    let (a, b, e) = (t(a), t(b), t(p));
                    curves(sink, &[a[0], a[1], b[0], b[1], e[0], e[1]], 1);
                    at = p;
                }
            }
        }
        if open {
            end(sink, 1);
        }
    }
    S_OK
}

/// NATURAL_SYMMETRIC for all but the largest sizes (outlines).
fn mode(em: f32, ppd: f32) -> u32 {
    if em * ppd > 100.0 { 6 } else { 5 }
}

pub(crate) unsafe extern "C" fn face_GetRecommendedRenderingMode(_this: usize, em: f32, ppd: f32, _measure: u32, _params: usize, o: *mut u32) -> u32 {
    put(o, mode(em, ppd));
    S_OK
}
pub(crate) unsafe extern "C" fn face_GetRecommendedRenderingMode1(_this: usize, em: f32, _dpi_x: f32, dpi_y: f32, _m: usize, _sideways: i32, _threshold: u32, _measure: u32, o: *mut u32) -> u32 {
    put(o, mode(em, dpi_y / 96.0));
    S_OK
}
pub(crate) unsafe extern "C" fn face_GetRecommendedRenderingMode2(_this: usize, em: f32, _dpi_x: f32, dpi_y: f32, _m: usize, _sideways: i32, _threshold: u32, _measure: u32, _params: usize, o: *mut u32, grid: *mut u32) -> u32 {
    put(o, mode(em, dpi_y / 96.0));
    put(grid, 1); // DWRITE_GRID_FIT_MODE_DISABLED
    S_OK
}
pub(crate) unsafe extern "C" fn face_GetRecommendedRenderingMode3(this: usize, em: f32, dpi_x: f32, dpi_y: f32, m: usize, sideways: i32, threshold: u32, measure: u32, params: usize, o: *mut u32, grid: *mut u32) -> u32 {
    unsafe { face_GetRecommendedRenderingMode2(this, em, dpi_x, dpi_y, m, sideways, threshold, measure, params, o, grid) }
}

pub(crate) unsafe extern "C" fn face_GetGdiCompatibleMetrics(this: This, _em: f32, _ppd: f32, _m: usize, o: *mut Metrics) -> u32 {
    put(o, this.v.data.m);
    S_OK
}
pub(crate) unsafe extern "C" fn face_GetGdiCompatibleMetrics1(this: This, _em: f32, _ppd: f32, _m: usize, o: *mut Metrics1) -> u32 {
    put(o, metrics1(&this.v.data));
    S_OK
}
pub(crate) unsafe extern "C" fn face_GetGdiCompatibleGlyphMetrics(this: This, _em: f32, _ppd: f32, _m: usize, _natural: i32, g: *const u16, n: u32, o: *mut [i32; 7], sideways: i32) -> u32 {
    unsafe { face_GetDesignGlyphMetrics(this, g, n, o, sideways) }
}

pub fn metrics1(d: &Data) -> Metrics1 {
    let (head, os2) = (d.table(b"head"), d.table(b"OS/2"));
    let s = |t: &[u8], o| be(t, o) as i16;
    Metrics1 {
        m: d.m,
        // Left, top, right, bottom.
        bbox: [s(head, 36), s(head, 42), s(head, 40), s(head, 38)],
        // Position x and y, size x and y.
        sub: [s(os2, 14), -s(os2, 16), s(os2, 10), s(os2, 12)],
        sup: [s(os2, 22), s(os2, 24), s(os2, 18), s(os2, 20)],
        typo: (be(os2, 62) >> 7 & 1) as i32,
    }
}

pub(crate) unsafe extern "C" fn face_GetMetrics1(this: This, o: *mut Metrics1) {
    put(o, metrics1(&this.v.data));
}

/// DWRITE_CARET_METRICS: slope rise and run, offset.
pub(crate) unsafe extern "C" fn face_GetCaretMetrics(this: This, o: *mut [i16; 3]) {
    let h = this.v.data.table(b"hhea");
    put(o, [be(h, 18) as i16, be(h, 20) as i16, be(h, 22) as i16]);
}

pub fn put_ranges(d: &Data, max: u32, o: *mut [u32; 2], n: *mut u32) -> u32 {
    let v = d.ranges();
    for (i, r) in v.iter().take(max as usize).enumerate() {
        put(if o.is_null() { o } else { unsafe { o.add(i) } }, *r);
    }
    put(n, v.len() as u32);
    if v.len() > max as usize { crate::INSUFFICIENT_BUFFER } else { S_OK }
}

pub(crate) unsafe extern "C" fn face_GetUnicodeRanges(this: This, max: u32, o: *mut [u32; 2], n: *mut u32) -> u32 {
    put_ranges(&this.v.data, max, o, n)
}
pub(crate) unsafe extern "C" fn face_IsMonospacedFont(this: This) -> i32 {
    this.v.data.mono as i32
}

pub(crate) unsafe extern "C" fn face_GetDesignGlyphAdvances(this: This, n: u32, g: *const u16, o: *mut i32, _sideways: i32) -> u32 {
    for i in 0..n as usize {
        put(unsafe { o.add(i) }, this.v.data.advance(unsafe { g.add(i).read_unaligned() }));
    }
    S_OK
}

/// Advances that are whole pels, in font units.
pub(crate) unsafe extern "C" fn face_GetGdiCompatibleGlyphAdvances(this: This, em: f32, ppd: f32, _m: usize, _natural: i32, _sideways: i32, n: u32, g: *const u16, o: *mut i32) -> u32 {
    let k = em as f64 * ppd as f64 / this.v.data.m.units as f64;
    for i in 0..n as usize {
        let a = this.v.data.advance(unsafe { g.add(i).read_unaligned() }) as f64;
        put(unsafe { o.add(i) }, if k > 0.0 { floor(floor(a * k + 0.5) / k + 0.5) as i32 } else { a as i32 });
    }
    S_OK
}

/// No kerning from the font's old `kern` table: whoever lays text out
/// reads its GPOS itself.
pub(crate) unsafe extern "C" fn face_GetKerningPairAdjustments(_this: usize, n: u32, _g: usize, o: *mut i32) -> u32 {
    for i in 0..n as usize {
        put(unsafe { o.add(i) }, 0);
    }
    S_OK
}
pub(crate) unsafe extern "C" fn face_HasKerningPairs(_this: usize) -> i32 {
    0
}
pub(crate) unsafe extern "C" fn face_HasVerticalGlyphVariants(_this: usize) -> i32 {
    0
}
pub(crate) unsafe extern "C" fn face_GetVerticalGlyphVariants(_this: usize, n: u32, g: *const u16, o: *mut u16) -> u32 {
    for i in 0..n as usize {
        unsafe { put(o.add(i), g.add(i).read_unaligned()) };
    }
    S_OK
}

pub(crate) unsafe extern "C" fn face_IsColorFont(_this: usize) -> i32 {
    0
}
pub(crate) unsafe extern "C" fn face_GetColorPaletteCount(_this: usize) -> u32 {
    0
}
pub(crate) unsafe extern "C" fn face_GetPaletteEntryCount(_this: usize) -> u32 {
    0
}

pub(crate) unsafe extern "C" fn face_GetFontFaceReference(this: This, o: *mut usize) -> u32 {
    out(o, Ok(objects::reference(&this.v)))
}
pub(crate) unsafe extern "C" fn face_GetPanose(this: This, o: *mut [u8; 10]) {
    put(o, this.v.data.panose);
}
pub(crate) unsafe extern "C" fn face_GetWeight(this: This) -> u32 {
    objects::weight(&this.v.data, this.v.sim)
}
pub(crate) unsafe extern "C" fn face_GetStretch(this: This) -> u32 {
    this.v.data.stretch
}
pub(crate) unsafe extern "C" fn face_GetStyle(this: This) -> u32 {
    objects::style(&this.v.data, this.v.sim)
}
pub(crate) unsafe extern "C" fn face_GetFamilyNames(this: This, o: *mut usize) -> u32 {
    out(o, Ok(objects::names(this.v.data.family())))
}
pub(crate) unsafe extern "C" fn face_GetFaceNames(this: This, o: *mut usize) -> u32 {
    out(o, Ok(objects::names(this.v.data.face())))
}
pub(crate) unsafe extern "C" fn face_GetInformationalStrings(this: This, id: u32, o: *mut usize, exists: *mut i32) -> u32 {
    objects::informational(&this.v.data, id, o, exists)
}
pub(crate) unsafe extern "C" fn face_HasCharacter(this: This, c: u32) -> i32 {
    this.v.data.has(c) as i32
}
pub(crate) unsafe extern "C" fn face_IsCharacterLocal(this: This, c: u32) -> i32 {
    this.v.data.has(c) as i32
}
pub(crate) unsafe extern "C" fn face_IsGlyphLocal(_this: usize, _g: u32) -> i32 {
    1
}
pub(crate) unsafe extern "C" fn face_AreCharactersLocal(_this: usize, _c: usize, _n: u32, _get: i32, o: *mut i32) -> u32 {
    put(o, 1);
    S_OK
}
pub(crate) unsafe extern "C" fn face_AreGlyphsLocal(_this: usize, _g: usize, _n: u32, _get: i32, o: *mut i32) -> u32 {
    put(o, 1);
    S_OK
}
