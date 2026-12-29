//! GetGlyphOutlineA/W: a glyph of the DC's font as metrics, a bitmap
//! (1 bit, or 5, 17 or 65 levels of grey) or its outline (TrueType's
//! quadratic splines, or cubic Béziers), through the program's MAT2;
//! GetOutlineTextMetricsA/W, GetKerningPairsA/W, GetFontLanguageInfo,
//! the ABC widths, GetGlyphIndicesA/W, the glyph index (`I`) widths and
//! extents, GetCharacterPlacementA/W and GetFontUnicodeRanges from the
//! same file; GetFontData from the face's TrueType file. A face
//! AddFontResource added is read from its own files.
//!
//! The outlines are those of the file PM draws the DC's face with (as
//! PMWIN's fonts.rs picks it: IBM's Type 1 font in PSFONTS where
//! installed, else rs2's Liberation TrueType font), read with gpi's
//! readers. The em is the LOGFONT's, as `apply_font` gives it to PM (a
//! LOGFONT width stretches x); the system font's is PM's lEmHeight. The raster faces (System,
//! Fixedsys, Terminal) are drawn by PM with outline faces too, so they
//! answer as Helvetica and Courier. No hinting: outlines are as designed,
//! scaled.

use alloc::boxed::Box;
use alloc::vec::Vec;

use gpi::font::Outlines;
use gpi::math::{ceil, floor};
use gpi::ttf::{Coverage, Op, Ttf};
use gpi::type1::Type1;

use crate::gdi::{self, dc, obj, Obj};
use crate::pm::GpiQueryFontMetrics;

const GDI_ERROR: u32 = 0xffff_ffff;
const GGO_METRICS: u32 = 0;
const GGO_BITMAP: u32 = 1;
const GGO_NATIVE: u32 = 2;
const GGO_BEZIER: u32 = 3;
const GGO_GRAY2_BITMAP: u32 = 4;
const GGO_GRAY8_BITMAP: u32 = 6;
const GGO_GLYPH_INDEX: u32 = 0x80;
const TT_POLYGON_TYPE: u32 = 24;
const TT_PRIM_LINE: u16 = 1;
const TT_PRIM_QSPLINE: u16 = 2;
const TT_PRIM_CSPLINE: u16 = 3;

/// The faces (sans, serif, mono) by style (regular, bold, italic, bold
/// italic): IBM's file, then rs2's.
const FILES: [[(&[u8], &[u8]); 4]; 3] = [
    [(b"HELV.PFB", b"LIBSANS.TTF"), (b"HELVB.PFB", b"LIBSANSB.TTF"), (b"HELVI.PFB", b"LIBSANSI.TTF"), (b"HELVBI.PFB", b"LIBSANBI.TTF")],
    [(b"TNR.PFB", b"LIBSERIF.TTF"), (b"TNRB.PFB", b"LIBSERFB.TTF"), (b"TNRI.PFB", b"LIBSERFI.TTF"), (b"TNRBI.PFB", b"LIBSRFBI.TTF")],
    [(b"COUR.PFB", b"LIBMONO.TTF"), (b"COURB.PFB", b"LIBMONOB.TTF"), (b"COURI.PFB", b"LIBMONOI.TTF"), (b"COURBI.PFB", b"LIBMONBI.TTF")],
];

/// A family's (sans, serif, mono, then 3 + k for added face k) cache by
/// style, grown as families are asked for.
type Slots<T> = crate::Global<Vec<[Option<T>; 4]>>;

fn slots<T: Copy>(g: &'static Slots<T>, family: usize) -> &'static mut [Option<T>; 4] {
    let v = g.get();
    if v.len() <= family {
        v.resize(family + 1, [None; 4]);
    }
    &mut v[family]
}

/// The faces read so far (each once; None: neither file is there).
static FONTS: Slots<Option<&'static dyn Outlines>> = crate::Global::new(Vec::new());

/// Each face's kerning pairs (Unicode, font units) and its units per em,
/// read once.
static KERNING: Slots<&'static (Vec<(char, char, i32)>, f64)> = crate::Global::new(Vec::new());

/// A file's path in the boot drive's PSFONTS (no NUL).
pub fn psfonts_path(name: &[u8]) -> Vec<u8> {
    let mut v = [0u32; 1];
    // QSV_BOOT_DRIVE
    unsafe { os2::DosQuerySysInfo(5, 5, v.as_mut_ptr(), 4) };
    let drive = if (1..=26).contains(&v[0]) { b'A' + v[0] as u8 - 1 } else { b'C' };
    let mut path = alloc::vec![drive, b':', b'\\'];
    path.extend_from_slice(b"PSFONTS\\");
    path.extend_from_slice(name);
    path
}

fn read_file(name: &[u8]) -> Option<Vec<u8>> {
    let mut path = psfonts_path(name);
    path.push(0);
    let (mut f, mut action) = (0u32, 0u32);
    if unsafe { os2::DosOpen(path.as_ptr(), &mut f, &mut action, 0, 0, 0x0001, 0x0040, core::ptr::null_mut()) } != 0 {
        return None;
    }
    let mut data = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        let mut n = 0;
        if unsafe { os2::DosRead(f, buf.as_mut_ptr(), buf.len() as u32, &mut n) } != 0 || n == 0 {
            break;
        }
        data.extend_from_slice(&buf[..n as usize]);
    }
    unsafe { os2::DosClose(f) };
    Some(data)
}

/// Forget what was read of an added face (AddFontResource gave it other
/// files).
pub fn forget_added(k: usize) {
    *slots(&FONTS, 3 + k) = [None; 4];
    *slots(&KERNING, 3 + k) = [None; 4];
    *slots(&RANGES, 3 + k) = [None; 4];
    *slots(&TT_FILES, 3 + k) = [None; 4];
}

/// The file of an added face's style (AddFontResource's, or
/// AddFontMemResourceEx's bytes).
fn added_file(family: usize, style: usize) -> Option<Vec<u8>> {
    let src = gdi::added().get(family - 3)?.files[style].as_ref()?;
    match src.data {
        Some(d) => Some(d.to_vec()),
        None => crate::emf::read_path(&src.key),
    }
}

fn face(family: usize, style: usize) -> Option<&'static dyn Outlines> {
    let slot = &mut slots(&FONTS, family)[style];
    if let Some(f) = *slot {
        return f;
    }
    if family >= 3 {
        let f = added_file(family, style).and_then(|d| Ttf::parse(Box::leak(d.into_boxed_slice()))).map(|t| &*Box::leak(Box::new(t)) as &'static dyn Outlines);
        *slot = Some(f);
        return f;
    }
    let (pfb, ttf) = FILES[family][style];
    let f: Option<&'static dyn Outlines> = if let Some(t) = read_file(pfb).and_then(|d| Type1::parse(&d)) {
        // The Type 1 font's kerning: its PFM's (PSFONTS\PFM, as IBM
        // installs them).
        let mut name = b"PFM\\".to_vec();
        name.extend_from_slice(&pfb[..pfb.len() - 3]);
        name.extend_from_slice(b"PFM");
        let k = read_file(&name).map(|d| pfm_kerning(&d)).unwrap_or((Vec::new(), 1000.0));
        slots(&KERNING, family)[style] = Some(Box::leak(Box::new(k)));
        Some(Box::leak(Box::new(t)))
    } else if let Some(d) = read_file(ttf) {
        let d: &'static [u8] = Box::leak(d.into_boxed_slice());
        Ttf::parse(d).map(|t| &*Box::leak(Box::new(t)) as &'static dyn Outlines)
    } else {
        None
    };
    *slot = Some(f);
    f
}

/// MAT2's FIXED (fraction, then integer part).
fn fixed(v: u32) -> f64 {
    (v as i32) as f64 / 65536.0
}

fn to_fixed(v: f64) -> u32 {
    (floor(v * 65536.0 + 0.5) as i64) as i32 as u32
}

/// The DC's font, its em in pels, the x stretch, and the outlines PM
/// draws it with.
fn dc_face(hdc: u16) -> Option<(gdi::Font, f64, f64, &'static dyn Outlines, (usize, usize))> {
    let d = dc(hdc)?;
    let f = match obj(d.s.font) {
        Some(Obj::Font(f)) => f,
        _ => gdi::sys_font(),
    };
    // The em: the LOGFONT's (a cell height is about 1.2 em, as
    // apply_font gives PM); for the system font, PM's.
    let hpx = if f.height < 0 { -f.height } else if f.height > 0 { f.height * 5 / 6 } else { 0 };
    let em = if hpx > 0 {
        hpx as f64
    } else {
        gdi::apply_font(d);
        let mut fm = [0u8; 256];
        unsafe { GpiQueryFontMetrics(d.hps, 208, fm.as_mut_ptr()) };
        i32::from_le_bytes([fm[68], fm[69], fm[70], fm[71]]).max(1) as f64
    };
    // The x em: wider by a LOGFONT width, as apply_font has it.
    let xr = if f.width > 0 && hpx > 0 {
        gdi::apply_font(d);
        let b = gdi::char_box(d, &f);
        b[0] as f64 / b[1] as f64
    } else {
        1.0
    };
    let family = match f.face {
        5 => 3 + f.wface as usize - gdi::FACES.len(),
        3 => 1,
        1 | 4 => 2,
        _ => 0,
    };
    // The style asked for, else the nearest the family has.
    let style = (f.weight >= 600) as usize + 2 * f.italic as usize;
    let style = [style, style & 1, style & 2, 0, 1, 2, 3].into_iter().find(|&s| face(family, s).is_some())?;
    let font = face(family, style)?;
    Some((f, em, xr, font, (family, style)))
}

fn glyph_outline(h: u32, ch: u32, format: u32, gm: usize, cb: u32, buf: usize, mat: usize, wide: bool) -> u32 {
    let hdc = (h & 0xffff) as u16;
    if gm == 0 || mat == 0 || format & GGO_GLYPH_INDEX != 0 {
        return GDI_ERROR;
    }
    let format = format & 0x7f;
    if format > GGO_GRAY8_BITMAP {
        return GDI_ERROR;
    }
    let Some((_, em, xr, font, _)) = dc_face(hdc) else { return GDI_ERROR };

    // The character: the A form's in code page 1252.
    let ch = to_char(ch, wide);
    let (outline, adv) = font.outline(ch);
    // The exact scale (scale_for nudges small sizes' x-height to whole
    // pels; not above 40).
    let s = font.scale_for(em * 1000.0) / 1000.0;
    let m = [0, 4, 8, 12].map(|o| fixed(crate::rd32(mat, o)));
    // Font units to device pels (y up): scaled, then MAT2.
    let tx = |p: (f64, f64)| -> (f64, f64) {
        let (x, y) = (p.0 * s * xr, p.1 * s);
        (x * m[0] + y * m[2], x * m[1] + y * m[3])
    };
    let ops: Vec<Op> = outline
        .iter()
        .map(|o| match *o {
            Op::M(p) => Op::M(tx(p)),
            Op::L(p) => Op::L(tx(p)),
            Op::Q(a, b) => Op::Q(tx(a), tx(b)),
            Op::C(a, b, c) => Op::C(tx(a), tx(b), tx(c)),
        })
        .collect();

    // GLYPHMETRICS: the black box (whole pels round the outline), its
    // top-left corner from the origin, and the advance.
    let (mut x0, mut y0, mut x1, mut y1) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for o in &ops {
        let pts: &[(f64, f64)] = match o {
            Op::M(p) | Op::L(p) => core::slice::from_ref(p),
            Op::Q(a, b) => &[*a, *b][..],
            Op::C(a, b, c) => &[*a, *b, *c][..],
        };
        for &(x, y) in pts {
            (x0, y0, x1, y1) = (x0.min(x), y0.min(y), x1.max(x), y1.max(y));
        }
    }
    let empty = x0 > x1;
    let (left, top, bw, bh) = if empty {
        (0, 0, 1, 1)
    } else {
        let (l, t) = (floor(x0) as i32, ceil(y1) as i32);
        (l, t, (ceil(x1) as i32 - l).max(1), (t - floor(y0) as i32).max(1))
    };
    let a = adv * s * xr;
    let (incx, incy) = (floor(a * m[0] + 0.5) as i16, floor(a * m[1] + 0.5) as i16);
    crate::wr32(gm, 0, bw as u32);
    crate::wr32(gm, 4, bh as u32);
    crate::wr32(gm, 8, left as u32);
    crate::wr32(gm, 12, top as u32);
    crate::wr32(gm, 16, incx as u16 as u32 | (incy as u16 as u32) << 16);
    if format == GGO_METRICS {
        return 1;
    }

    let out: Vec<u8> = match format {
        GGO_NATIVE | GGO_BEZIER => curves(&ops, format == GGO_BEZIER),
        _ if empty => Vec::new(),
        _ => bitmap(&ops, format, left, top, bw, bh),
    };
    if cb == 0 || buf == 0 {
        return out.len() as u32;
    }
    if (cb as usize) < out.len() {
        return GDI_ERROR;
    }
    unsafe { core::ptr::copy_nonoverlapping(out.as_ptr(), buf as *mut u8, out.len()) };
    out.len() as u32
}

/// The glyph drawn into its black box: GGO_BITMAP one bit a pel (set at
/// half coverage or more), the grey formats a byte a pel of 0..=4, 16 or
/// 64; rows from the top, each a whole number of dwords.
fn bitmap(ops: &[Op], format: u32, left: i32, top: i32, w: i32, h: i32) -> Vec<u8> {
    let (w, h) = (w as usize, h as usize);
    let mut c = Coverage::new(w + 1, h);
    let pel = |p: (f64, f64)| (p.0 - left as f64, top as f64 - p.1);
    let (mut at, mut start) = ((0.0, 0.0), (0.0, 0.0));
    for o in ops {
        match *o {
            Op::M(p) => {
                if at != start {
                    c.line(pel(at), pel(start));
                }
                (at, start) = (p, p);
            }
            Op::L(p) => {
                c.line(pel(at), pel(p));
                at = p;
            }
            Op::Q(a, b) => {
                c.quad(pel(at), pel(a), pel(b));
                at = b;
            }
            Op::C(a, b, d) => {
                c.cubic(pel(at), pel(a), pel(b), pel(d));
                at = d;
            }
        }
    }
    if at != start {
        c.line(pel(at), pel(start));
    }
    let cov = c.finish();
    let at = |x: usize, y: usize| cov[y * (w + 1) + x] as u32;
    if format == GGO_BITMAP {
        let stride = w.div_ceil(32) * 4;
        let mut out = alloc::vec![0u8; stride * h];
        for y in 0..h {
            for x in 0..w {
                if at(x, y) >= 128 {
                    out[y * stride + x / 8] |= 0x80 >> (x % 8);
                }
            }
        }
        out
    } else {
        let levels = [4u32, 16, 64][(format - GGO_GRAY2_BITMAP) as usize];
        let stride = w.next_multiple_of(4);
        let mut out = alloc::vec![0u8; stride * h];
        for y in 0..h {
            for x in 0..w {
                out[y * stride + x] = ((at(x, y) * levels + 127) / 255) as u8;
            }
        }
        out
    }
}

/// The outline as TTPOLYGONHEADERs, each followed by its TTPOLYCURVEs
/// (POINTFX: 16.16 pels, y up): lines, and quadratic splines (GGO_NATIVE)
/// or cubic Béziers (GGO_BEZIER, the quadratics raised). A Type 1 font's
/// cubics are cubic in both.
fn curves(ops: &[Op], bezier: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut header = usize::MAX;
    let mut cur: Option<(u16, usize)> = None;
    let mut at = (0.0, 0.0);
    let pt = |out: &mut Vec<u8>, p: (f64, f64)| {
        out.extend_from_slice(&to_fixed(p.0).to_le_bytes());
        out.extend_from_slice(&to_fixed(p.1).to_le_bytes());
    };
    let close = |out: &mut Vec<u8>, header: usize| {
        if header != usize::MAX {
            let cb = (out.len() - header) as u32;
            out[header..header + 4].copy_from_slice(&cb.to_le_bytes());
        }
    };
    // A TTPOLYCURVE of `kind` (a run of lines is one), its count kept.
    let begin = |out: &mut Vec<u8>, cur: &mut Option<(u16, usize)>, kind: u16, n: u16| {
        match cur {
            Some((k, o)) if *k == kind && kind == TT_PRIM_LINE => {
                let c = u16::from_le_bytes([out[*o + 2], out[*o + 3]]) + n;
                out[*o + 2..*o + 4].copy_from_slice(&c.to_le_bytes());
            }
            _ => {
                *cur = Some((kind, out.len()));
                out.extend_from_slice(&kind.to_le_bytes());
                out.extend_from_slice(&n.to_le_bytes());
            }
        }
    };
    for o in ops {
        match *o {
            Op::M(p) => {
                close(&mut out, header);
                header = out.len();
                out.extend_from_slice(&0u32.to_le_bytes());
                out.extend_from_slice(&TT_POLYGON_TYPE.to_le_bytes());
                pt(&mut out, p);
                cur = None;
                at = p;
            }
            Op::L(p) => {
                begin(&mut out, &mut cur, TT_PRIM_LINE, 1);
                pt(&mut out, p);
                at = p;
            }
            Op::Q(a, b) if !bezier => {
                begin(&mut out, &mut cur, TT_PRIM_QSPLINE, 2);
                pt(&mut out, a);
                pt(&mut out, b);
                at = b;
            }
            Op::Q(a, b) => {
                let c1 = (at.0 + 2.0 / 3.0 * (a.0 - at.0), at.1 + 2.0 / 3.0 * (a.1 - at.1));
                let c2 = (b.0 + 2.0 / 3.0 * (a.0 - b.0), b.1 + 2.0 / 3.0 * (a.1 - b.1));
                begin(&mut out, &mut cur, TT_PRIM_CSPLINE, 3);
                pt(&mut out, c1);
                pt(&mut out, c2);
                pt(&mut out, b);
                at = b;
            }
            Op::C(a, b, c) => {
                begin(&mut out, &mut cur, TT_PRIM_CSPLINE, 3);
                pt(&mut out, a);
                pt(&mut out, b);
                pt(&mut out, c);
                at = c;
            }
        }
    }
    close(&mut out, header);
    out
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetGlyphOutlineA(h: u32, c: u32, f: u32, gm: usize, cb: u32, buf: usize, mat: usize) -> u32 {
    crate::fpu_quiet("GetGlyphOutlineA", || {
        glyph_outline(h, c, f, gm, cb, buf, mat, false)
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetGlyphOutlineW(h: u32, c: u32, f: u32, gm: usize, cb: u32, buf: usize, mat: usize) -> u32 {
    crate::fpu_quiet("GetGlyphOutlineW", || {
        glyph_outline(h, c, f, gm, cb, buf, mat, true)
    })
}

/// OUTLINETEXTMETRIC (A: 212 bytes, W: 216) for the DC's TrueType face
/// (Arial, Courier New, Times New Roman; 0 for the raster faces, as on
/// Windows): its TEXTMETRIC, then the design metrics of the file PM
/// draws it with in pels at its em, then the names, which are offsets
/// from the start to strings after it: the family (the Windows face),
/// the face ("Arial Bold"), the style and the file's full name. A
/// buffer too small for all of it gets as much as fits.
fn outline_text_metrics(h: u32, cb: u32, p: usize, wide: bool) -> u32 {
    let hdc = (h & 0xffff) as u16;
    let Some((f, em, xr, font, _)) = dc_face(hdc) else { return 0 };
    let wf = &gdi::wface_of(f.wface);
    if !wf.tt {
        return 0;
    }
    let g = font.design();
    let mut tm = [0u8; 60];
    let ok = if wide { crate::gdi32::GetTextMetricsW(h, tm.as_mut_ptr() as usize) } else { crate::gdi32::GetTextMetricsA(h, tm.as_mut_ptr() as usize) };
    if ok == 0 {
        return 0;
    }
    let sy = em / g.units;
    let sx = sy * xr;
    let y = |v: i32| floor(v as f64 * sy + 0.5) as i32;
    let x = |v: i32| floor(v as f64 * sx + 0.5) as i32;

    let mut b: Vec<u8> = Vec::with_capacity(320);
    b.extend_from_slice(&0u32.to_le_bytes());
    b.extend_from_slice(&tm[..if wide { 60 } else { 56 }]);
    // otmFiller, otmPanoseNumber, then to a dword.
    b.push(0);
    b.extend_from_slice(&g.panose);
    b.resize(b.len().next_multiple_of(4), 0);
    let italic_angle = floor(g.italic_angle * 10.0 + 0.5) as i32;
    let bold = f.weight >= 600;
    // fsSelection as the LOGFONT asks: italic 1, underscore 2, bold
    // 0x20, regular 0x40 (strikeout 0x10 is not kept).
    let sel = (g.fs_selection & !0x63) | f.italic as u16 | (f.underline as u16) << 1 | (bold as u16) << 5 | ((!bold && !f.italic) as u16) << 6;
    let (hasc, hdesc, hgap) = g.hhea;
    for v in [
        sel as i32,
        g.fs_type as i32,
        g.slope.0,
        g.slope.1,
        italic_angle,
        g.units as i32,
        y(g.ascender),
        y(g.descender),
        y(g.line_gap),
        y(g.cap_height),
        y(g.x_height),
        // otmrcFontBox: left, top, right, bottom.
        x(g.bbox.0),
        y(g.bbox.3),
        x(g.bbox.2),
        y(g.bbox.1),
        y(hasc),
        y(hdesc),
        y(hgap),
        g.min_ppem as i32,
        x(g.sub_size.0),
        y(g.sub_size.1),
        x(g.sub_offset.0),
        y(g.sub_offset.1),
        x(g.sup_size.0),
        y(g.sup_size.1),
        x(g.sup_offset.0),
        y(g.sup_offset.1),
        y(g.strikeout.0).max(1),
        y(g.strikeout.1),
        y(g.underline.1).max(1),
        y(g.underline.0),
    ] {
        b.extend_from_slice(&v.to_le_bytes());
    }
    let names_at = b.len().next_multiple_of(crate::W);
    b.resize(names_at.next_multiple_of(crate::W) + 4 * crate::W, 0);
    let fixed = b.len();
    debug_assert_eq!(fixed, if crate::W == 8 { 232 } else if wide { 216 } else { 212 });

    let family: &[u8] = wf.name;
    let style: &[u8] = match (bold, f.italic) {
        (false, false) => b"Regular",
        (true, false) => b"Bold",
        (false, true) => b"Italic",
        (true, true) => b"Bold Italic",
    };
    let mut face = family.to_vec();
    if bold || f.italic {
        face.push(b' ');
        face.extend_from_slice(style);
    }
    let full: &[u8] = if g.full_name.is_empty() { &face } else { &g.full_name };
    for (i, s) in [family, &face, style, full].into_iter().enumerate() {
        let at = b.len();
        b[names_at + crate::W * i..names_at + crate::W * (i + 1)].copy_from_slice(&at.to_le_bytes());
        if wide {
            for &c in s {
                b.extend_from_slice(&(c as u16).to_le_bytes());
            }
            b.extend_from_slice(&[0, 0]);
        } else {
            b.extend_from_slice(s);
            b.push(0);
        }
    }
    let size = b.len() as u32;
    b[0..4].copy_from_slice(&size.to_le_bytes());
    if p == 0 {
        return size;
    }
    let n = size.min(cb);
    unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), p as *mut u8, n as usize) };
    n
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetOutlineTextMetricsA(h: u32, cb: u32, p: usize) -> u32 {
    crate::fpu_quiet("GetOutlineTextMetricsA", || {
        outline_text_metrics(h, cb, p, false)
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetOutlineTextMetricsW(h: u32, cb: u32, p: usize) -> u32 {
    crate::fpu_quiet("GetOutlineTextMetricsW", || {
        outline_text_metrics(h, cb, p, true)
    })
}

/// A PFM file's pair kerning (PFMEXTENSION's dfPairKernTable: a count,
/// then KERNPAIRs of two code page 1252 characters and an adjustment in
/// EXTTEXTMETRIC's etmMasterUnits).
fn pfm_kerning(d: &[u8]) -> (Vec<(char, char, i32)>, f64) {
    let u16at = |o: usize| d.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]]));
    let u32at = |o: usize| d.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as usize);
    let ch = |b: u8| if b < 0x80 { b as char } else { char::from_u32(crate::cptab::CP1252[(b - 0x80) as usize] as u32).unwrap_or('?') };
    let units = u32at(119).and_then(|e| u16at(e + 12)).filter(|&u| u > 0).unwrap_or(1000) as f64;
    let mut out = Vec::new();
    if let Some(k) = u32at(131).filter(|&k| k != 0) {
        let n = u16at(k).unwrap_or(0) as usize;
        for i in 0..n {
            let o = k + 2 + 4 * i;
            let (Some(a), Some(b), Some(v)) = (d.get(o), d.get(o + 1), u16at(o + 2)) else { break };
            out.push((ch(*a), ch(*b), v as i16 as i32));
        }
    }
    (out, units)
}

/// The DC's TrueType face's kerning pairs (Unicode, font units; read
/// once) and pels per unit.
fn kerning(hdc: u16) -> Option<(&'static [(char, char, i32)], f64)> {
    let (f, em, xr, font, (family, style)) = dc_face(hdc)?;
    if !gdi::wface_of(f.wface).tt {
        return None;
    }
    let slot = &mut slots(&KERNING, family)[style];
    let k: &'static (Vec<(char, char, i32)>, f64) = match *slot {
        Some(k) => k,
        None => {
            let k = Box::leak(Box::new((font.kerning(), font.design().units)));
            *slot = Some(k);
            k
        }
    };
    Some((&k.0, em * xr / k.1))
}

/// GetFontLanguageInfo(hdc): what GetCharacterPlacement can do with the
/// DC's font: GCP_USEKERNING for a TrueType face with kerning pairs, and
/// nothing else (no reordering, shaping, ligatures, diacritics or
/// kashidas); GCP_ERROR for a bad DC.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetFontLanguageInfo(h: u32) -> u32 {
    const GCP_USEKERNING: u32 = 0x0008;
    const GCP_ERROR: u32 = 0x8000;
    crate::fpu_quiet("GetFontLanguageInfo", || {
        let hdc = (h & 0xffff) as u16;
        if dc(hdc).is_none() {
            return GCP_ERROR;
        }
        match kerning(hdc) {
            Some((k, _)) if !k.is_empty() => GCP_USEKERNING,
            _ => 0,
        }
    })
}

/// GetKerningPairs(hdc, n, KERNINGPAIR *): the DC's TrueType face's
/// pairs (TrueType's kern table, or a Type 1 font's PFM) in logical
/// units at its size: as many as `n` (all of them counted with no
/// buffer); A form pairs as code page 1252 characters, those it lacks
/// left out.
fn kerning_pairs(h: u32, n: u32, p: usize, wide: bool) -> u32 {
    let Some((k, s)) = kerning((h & 0xffff) as u16) else { return 0 };
    let code = |c: char| -> Option<u16> {
        let c = c as u32;
        if wide || c < 0x80 {
            return u16::try_from(c).ok();
        }
        crate::cptab::CP1252.iter().position(|&u| u as u32 == c).map(|i| 0x80 + i as u16)
    };
    let mut count = 0u32;
    for &(a, b, v) in k {
        let (Some(a), Some(b)) = (code(a), code(b)) else { continue };
        if p != 0 {
            if count >= n {
                break;
            }
            let o = p + (8 * count) as usize;
            crate::wr32(o, 0, a as u32 | (b as u32) << 16);
            crate::wr32(o, 4, floor(v as f64 * s + 0.5) as i32 as u32);
        }
        count += 1;
    }
    count
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetKerningPairsA(h: u32, n: u32, p: usize) -> u32 {
    crate::fpu_quiet("GetKerningPairsA", || {
        kerning_pairs(h, n, p, false)
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetKerningPairsW(h: u32, n: u32, p: usize) -> u32 {
    crate::fpu_quiet("GetKerningPairsW", || {
        kerning_pairs(h, n, p, true)
    })
}

/// A character code as the A form (code page 1252) or W form takes it.
pub(crate) fn to_char(c: u32, wide: bool) -> char {
    let u = if wide || c < 0x80 {
        c & 0xffff
    } else if c < 0x100 {
        crate::cptab::CP1252[(c - 0x80) as usize] as u32
    } else {
        c & 0xffff
    };
    char::from_u32(u).unwrap_or(' ')
}

/// An outline's left and right edges scaled by `s` (None: empty).
fn x_extent(outline: &[Op], s: f64) -> Option<(f64, f64)> {
    let (mut x0, mut x1) = (f64::MAX, f64::MIN);
    for o in outline {
        let pts: &[(f64, f64)] = match o {
            Op::M(p) | Op::L(p) => core::slice::from_ref(p),
            Op::Q(a, b) => &[*a, *b][..],
            Op::C(a, b, c) => &[*a, *b, *c][..],
        };
        for &(x, _) in pts {
            (x0, x1) = (x0.min(x * s), x1.max(x * s));
        }
    }
    (x0 <= x1).then_some((x0, x1))
}

/// Whole-pel A and B round an outline (an empty one's B 1, as
/// GetGlyphOutline's black box).
fn ab(outline: &[Op], s: f64) -> (i32, i32) {
    match x_extent(outline, s) {
        Some((x0, x1)) => (floor(x0) as i32, (ceil(x1) as i32 - floor(x0) as i32).max(1)),
        None => (0, 1),
    }
}

/// The DC's TrueType face, its pels per font unit as PM draws it (the
/// x stretch in), and the font (None for the raster faces).
fn tt_face(hdc: u16) -> Option<(f64, &'static dyn Outlines)> {
    let (f, em, xr, font, _) = dc_face(hdc)?;
    if !gdi::wface_of(f.wface).tt {
        return None;
    }
    Some((font.scale_for(em) * xr, font))
}

/// A character's ABC widths in the DC's TrueType face (None for the
/// raster faces): A the left side bearing, B the black box's width
/// (whole pels round the outline at the scale PM draws with), C the rest
/// of the advance (GetCharWidth's).
pub fn char_abc(hdc: u16, c: u32, wide: bool) -> Option<(i32, i32, i32)> {
    crate::fpu_quiet("char_abc", || {
        let (s, font) = tt_face(hdc)?;
        let (outline, _) = font.outline(to_char(c, wide));
        let (a, b) = ab(&outline, s);
        let advance = gdi::char_width_of(hdc, c, wide);
        Some((a, b, advance - a - b))
    })
}

/// The advances of the first 256 characters from the outlines, for a
/// TrueType face at a size past `min_em` pels: PM's text box is far out
/// there (Word measures its text with a 2048-pel Times New Roman and got
/// about twice the widths).
pub fn big_widths(hdc: u16, min_em: f64) -> Option<[u16; 256]> {
    crate::fpu_quiet("big_widths", || {
        let (f, em, xr, font, _) = dc_face(hdc)?;
        if !gdi::wface_of(f.wface).tt || em < min_em {
            return None;
        }
        let s = font.scale_for(em) * xr;
        let mut w = [0u16; 256];
        for (c, v) in w.iter_mut().enumerate().skip(1) {
            let ch = if gdi::wface_of(f.wface).charset == 2 { 0xf000 | c as u16 } else { crate::kern::byte_to_wide(c as u8) };
            let (_, adv) = font.outline(to_char(ch as u32, true));
            *v = (adv * s + 0.5).clamp(0.0, 65535.0) as u16;
        }
        Some(w)
    })
}

/// `big_widths` for one character beyond the code page (one the face
/// lacks is as wide as its nearest).
pub fn big_width(hdc: u16, c: u16, min_em: f64) -> Option<i32> {
    crate::fpu_quiet("big_width", || {
        let (f, em, xr, font, _) = dc_face(hdc)?;
        if !gdi::wface_of(f.wface).tt || em < min_em {
            return None;
        }
        let ch = to_char(c as u32, true);
        let ch = if font.glyph(ch) != 0 { ch } else { gpi::font::cp850(crate::kern::nearest_glyph(c)) };
        Some((font.outline(ch).1 * font.scale_for(em) * xr + 0.5) as i32)
    })
}

/// The same unrounded (GetCharABCWidthsFloat): an empty glyph's B 0.
pub fn char_abc_float(hdc: u16, c: u32, wide: bool) -> Option<(f32, f32, f32)> {
    crate::fpu_quiet("char_abc_float", || {
        let (s, font) = tt_face(hdc)?;
        let (outline, adv) = font.outline(to_char(c, wide));
        let (a, b) = x_extent(&outline, s).map_or((0.0, 0.0), |(x0, x1)| (x0, x1 - x0));
        Some((a as f32, b as f32, (adv * s - a - b) as f32))
    })
}

/// Glyph advances in pels as text is laid out: PM's (GetCharWidth's) for
/// a glyph of one of the first 256 characters, else the outline's
/// rounded.
struct Advances {
    s: f64,
    font: &'static dyn Outlines,
    /// (glyph, character) for code page 1252's characters, by glyph.
    chars: Vec<(u16, u8)>,
    widths: [u16; 256],
}

impl Advances {
    fn new(hdc: u16) -> Option<Advances> {
        let (s, font) = tt_face(hdc)?;
        let mut chars: Vec<(u16, u8)> = (0x20..=0xffu32).map(|c| (font.glyph(to_char(c, false)), c as u8)).filter(|&(g, _)| g != 0).collect();
        chars.sort_by_key(|&(g, _)| g);
        Some(Advances { s, font, chars, widths: gdi::char_widths(hdc) })
    }

    fn of(&self, g: u16, adv: f64) -> i32 {
        match self.chars.binary_search_by_key(&g, |&(x, _)| x) {
            Ok(i) => self.widths[self.chars[i].1 as usize] as i32,
            Err(_) => floor(adv * self.s + 0.5) as i32,
        }
    }

    fn width(&self, g: u16) -> i32 {
        self.of(g, self.font.glyph_outline(g).1)
    }
}

/// The glyph indices an `I` function takes: `n` from `first`, or those
/// listed.
fn glyph_at(first: u32, gi: usize, i: u32) -> u16 {
    if gi != 0 { unsafe { *(gi as *const u16).add(i as usize) } } else { (first + i) as u16 }
}

/// GetCharABCWidthsI(hdc, first, n, indices, ABC *): by glyph index;
/// TrueType faces only, as on Windows.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCharABCWidthsI(h: u32, first: u32, n: u32, gi: usize, p: usize) -> i32 {
    crate::fpu_quiet("GetCharABCWidthsI", || {
        let Some(adv) = Advances::new((h & 0xffff) as u16) else { return 0 };
        if p == 0 {
            return 0;
        }
        for i in 0..n {
            let g = glyph_at(first, gi, i);
            let (outline, units) = adv.font.glyph_outline(g);
            let (a, b) = ab(&outline, adv.s);
            let o = p + (12 * i) as usize;
            crate::wr32(o, 0, a as u32);
            crate::wr32(o, 4, b as u32);
            crate::wr32(o, 8, (adv.of(g, units) - a - b) as u32);
        }
        1
    })
}

/// GetCharWidthI(hdc, first, n, indices, INT *): glyphs' advances.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCharWidthI(h: u32, first: u32, n: u32, gi: usize, p: usize) -> i32 {
    crate::fpu_quiet("GetCharWidthI", || {
        let Some(adv) = Advances::new((h & 0xffff) as u16) else { return 0 };
        if p == 0 {
            return 0;
        }
        for i in 0..n {
            crate::wr32(p, (4 * i) as usize, adv.width(glyph_at(first, gi, i)) as u32);
        }
        1
    })
}

/// GetTextExtentPointI(hdc, indices, n, SIZE *): a run of glyphs' width
/// and the line's height.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetTextExtentPointI(h: u32, gi: usize, n: i32, p: usize) -> i32 {
    crate::fpu_quiet("GetTextExtentPointI", || {
        let hdc = (h & 0xffff) as u16;
        let Some(adv) = Advances::new(hdc) else { return 0 };
        if p == 0 || (gi == 0 && n > 0) {
            return 0;
        }
        let w: i32 = (0..n.max(0) as u32).map(|i| adv.width(glyph_at(0, gi, i))).sum();
        crate::wr32(p, 0, w as u32);
        crate::wr32(p, 4, gdi::line_height(hdc) as u32);
        1
    })
}

/// GetTextExtentExPointI(hdc, indices, n, max, fit, dx, SIZE *): as
/// GetTextExtentExPoint by glyph index: each glyph's running extent in
/// `dx`, how many fit in `max` in `fit`, the run's width and the line's
/// height.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetTextExtentExPointI(h: u32, gi: usize, n: i32, max: i32, fit: usize, dx: usize, p: usize) -> i32 {
    crate::fpu_quiet("GetTextExtentExPointI", || {
        let hdc = (h & 0xffff) as u16;
        let Some(adv) = Advances::new(hdc) else { return 0 };
        if gi == 0 && n > 0 {
            return 0;
        }
        let (mut x, mut k) = (0, 0);
        for i in 0..n.max(0) as u32 {
            x += adv.width(glyph_at(0, gi, i));
            if dx != 0 {
                crate::wr32(dx, (4 * i) as usize, x as u32);
            }
            if x <= max {
                k = i + 1;
            }
        }
        if fit != 0 {
            crate::wr32(fit, 0, k);
        }
        if p != 0 {
            crate::wr32(p, 0, x as u32);
            crate::wr32(p, 4, gdi::line_height(hdc) as u32);
        }
        1
    })
}

/// GetGlyphIndices(hdc, text, n, indices, flags): each character's glyph
/// in the DC's face (TrueType's, or a Type 1 font's in name order from
/// 1); one it lacks is 0, or 0xffff with GGI_MARK_NONEXISTING_GLYPHS.
fn glyph_indices(h: u32, t: usize, n: i32, out: usize, fl: u32, wide: bool) -> u32 {
    let hdc = (h & 0xffff) as u16;
    let Some((_, _, _, font, _)) = dc_face(hdc) else { return GDI_ERROR };
    if t == 0 || out == 0 || n < 0 {
        return GDI_ERROR;
    }
    for i in 0..n as usize {
        let c = unsafe { if wide { *(t as *const u16).add(i) as u32 } else { *(t as *const u8).add(i) as u32 } };
        let g = font.glyph(to_char(c, wide));
        let g = if g == 0 && fl & 1 != 0 { 0xffff } else { g };
        unsafe { *(out as *mut u16).add(i) = g };
    }
    n as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetGlyphIndicesA(h: u32, t: usize, n: i32, out: usize, fl: u32) -> u32 {
    crate::fpu_quiet("GetGlyphIndicesA", || {
        glyph_indices(h, t, n, out, fl, false)
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetGlyphIndicesW(h: u32, t: usize, n: i32, out: usize, fl: u32) -> u32 {
    crate::fpu_quiet("GetGlyphIndicesW", || {
        glyph_indices(h, t, n, out, fl, true)
    })
}

/// GetCharacterPlacement(hdc, text, n, max, GCP_RESULTS *, flags): text
/// laid out left to right as TextOut draws it (no reordering, ligatures
/// or shaping: each character one glyph). Fills what the GCP_RESULTS
/// asks for, up to its nGlyphs: the string, the order (each in place),
/// the advances (kerned with GCP_USEKERNING), the caret positions, the
/// classes (all GCPCLASS_LATIN) and the glyph indices; with
/// GCP_MAXEXTENT only the characters that fit in `max`, nMaxFit their
/// count. Returns the extent (width, then height in the high word) of
/// what was laid out.
fn character_placement(h: u32, t: usize, n: i32, max: i32, r: usize, flags: u32, wide: bool) -> u32 {
    const GCP_USEKERNING: u32 = 0x0008;
    const GCP_MAXEXTENT: u32 = 0x0010_0000;
    const GCPCLASS_LATIN: u8 = 1;
    let hdc = (h & 0xffff) as u16;
    if dc(hdc).is_none() || n < 0 || (t == 0 && n > 0) {
        return 0;
    }
    let chars: Vec<u32> = (0..n as usize).map(|i| unsafe { if wide { *(t as *const u16).add(i) as u32 } else { *(t as *const u8).add(i) as u32 } }).collect();
    // Each character's advance (gdi::char_width_of).
    let tt = tt_face(hdc);
    let mut dx: Vec<i32> = chars
        .iter()
        .map(|&c| gdi::char_width_of(hdc, c, wide))
        .collect();
    if flags & GCP_USEKERNING != 0
        && let Some((k, s)) = kerning(hdc)
    {
        for i in 0..dx.len().saturating_sub(1) {
            let (a, b) = (to_char(chars[i], wide), to_char(chars[i + 1], wide));
            if let Some(&(_, _, v)) = k.iter().find(|&&(x, y, _)| x == a && y == b) {
                dx[i] += floor(v as f64 * s + 0.5) as i32;
            }
        }
    }
    let mut fit = dx.len();
    if flags & GCP_MAXEXTENT != 0 {
        let mut x = 0;
        fit = dx.iter().take_while(|&&w| {
            x += w;
            x <= max
        }).count();
    }
    let mut set = fit;
    if r != 0 {
        let rd = |i: usize| crate::rdw(r, i * crate::W);
        set = set.min(crate::rd32(r, crate::at(28, 56)) as usize);
        let out = rd(1);
        for i in 0..set {
            unsafe {
                if out != 0 {
                    if wide { *(out as *mut u16).add(i) = chars[i] as u16 } else { *(out as *mut u8).add(i) = chars[i] as u8 }
                }
            }
            if rd(2) != 0 {
                crate::wr32(rd(2), (4 * i as u32) as usize, i as u32);
            }
            if rd(3) != 0 {
                crate::wr32(rd(3), (4 * i as u32) as usize, dx[i] as u32);
            }
            if rd(4) != 0 {
                let pos: i32 = dx[..i].iter().sum();
                crate::wr32(rd(4), (4 * i as u32) as usize, pos as u32);
            }
            if rd(5) != 0 {
                unsafe { *(rd(5) as *mut u8).add(i) = GCPCLASS_LATIN };
            }
            if rd(6) != 0 {
                let g = tt.map_or(chars[i] as u16, |(_, font)| font.glyph(to_char(chars[i], wide)));
                unsafe { *(rd(6) as *mut u16).add(i) = g };
            }
        }
        crate::wr32(r, crate::at(28, 56), set as u32);
        crate::wr32(r, crate::at(32, 60), fit as u32);
    }
    let w: i32 = dx[..set].iter().sum();
    (w as u32 & 0xffff) | (gdi::line_height(hdc) as u32) << 16
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCharacterPlacementA(h: u32, t: usize, n: i32, max: i32, r: usize, flags: u32) -> u32 {
    crate::fpu_quiet("GetCharacterPlacementA", || {
        character_placement(h, t, n, max, r, flags, false)
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCharacterPlacementW(h: u32, t: usize, n: i32, max: i32, r: usize, flags: u32) -> u32 {
    crate::fpu_quiet("GetCharacterPlacementW", || {
        character_placement(h, t, n, max, r, flags, true)
    })
}

/// Each face's Unicode coverage as (first, count) runs and the number of
/// characters, read once.
static RANGES: Slots<&'static (Vec<(u16, u16)>, u32)> = crate::Global::new(Vec::new());

/// Characters as (first, count) runs, and how many.
fn runs(chars: impl Iterator<Item = u16>) -> (Vec<(u16, u16)>, u32) {
    let mut v: Vec<(u16, u16)> = Vec::new();
    let mut n = 0;
    for c in chars {
        n += 1;
        match v.last_mut() {
            Some((lo, k)) if *lo as u32 + *k as u32 == c as u32 => *k += 1,
            _ => v.push((c, 1)),
        }
    }
    (v, n)
}

/// GetFontUnicodeRanges(hdc, GLYPHSET *): the characters the DC's font
/// has, as WCRANGE runs; returns the GLYPHSET's size (all that's done
/// with no buffer), 0 for a bad DC. A TrueType face answers with its
/// file's characters (the BMP's, as the A and W functions reach them); a
/// raster face (System, Fixedsys, Terminal) with code page 1252's that
/// its file has, flAccel GS_8BIT_INDICES.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetFontUnicodeRanges(h: u32, p: usize) -> u32 {
    const GS_8BIT_INDICES: u32 = 1;
    crate::fpu_quiet("GetFontUnicodeRanges", || {
        let Some((f, _, _, font, (family, style))) = dc_face((h & 0xffff) as u16) else { return 0 };
        let tt = gdi::wface_of(f.wface).tt;
        let raster;
        let (v, n): (&[(u16, u16)], u32) = if tt {
            let slot = &mut slots(&RANGES, family)[style];
            let r: &'static (Vec<(u16, u16)>, u32) = match *slot {
                Some(r) => r,
                None => {
                    let r = runs((0x20..=0xffffu32).filter_map(char::from_u32).filter(|&c| font.glyph(c) != 0).map(|c| c as u16));
                    let r = Box::leak(Box::new(r));
                    *slot = Some(r);
                    r
                }
            };
            (&r.0, r.1)
        } else {
            let mut cs: Vec<u16> = (0x20..=0xffu32).map(|c| to_char(c, false)).filter(|&c| c != '\u{fffd}' && font.glyph(c) != 0).map(|c| c as u16).collect();
            cs.sort_unstable();
            cs.dedup();
            raster = runs(cs.into_iter());
            (&raster.0, raster.1)
        };
        let size = 16 + 4 * v.len() as u32;
        if p != 0 {
            crate::wr32(p, 0, size);
            crate::wr32(p, 4, if tt { 0 } else { GS_8BIT_INDICES });
            crate::wr32(p, 8, n);
            crate::wr32(p, 12, v.len() as u32);
            for (i, &(lo, k)) in v.iter().enumerate() {
                crate::wr32(p, (16 + 4 * i as u32) as usize, lo as u32 | (k as u32) << 16);
            }
        }
        size
    })
}

/// Each face's TrueType file, read once (None: not there).
static TT_FILES: Slots<Option<&'static [u8]>> = crate::Global::new(Vec::new());

/// GetFontData(hdc, table, offset, buffer, n): bytes of the DC's
/// TrueType face's file: from `offset` into the table tagged `table` (as
/// a DWORD, 'name' 0x656d616e), or into the whole file for 0; as many as
/// `n` copied (with no buffer, how many there are). The file is rs2's
/// Liberation one for the face's family and style, also where PM draws
/// it with IBM's Type 1 font (they are metric compatible). GDI_ERROR for
/// a raster face, a table it lacks or an offset past the end.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetFontData(h: u32, table: u32, offset: u32, p: usize, n: u32) -> u32 {
    crate::fpu_quiet("GetFontData", || {
        let Some((f, _, _, _, (family, style))) = dc_face((h & 0xffff) as u16) else { return GDI_ERROR };
        if !gdi::wface_of(f.wface).tt {
            return GDI_ERROR;
        }
        let slot = &mut slots(&TT_FILES, family)[style];
        let file = *slot.get_or_insert_with(|| {
            let d = if family >= 3 { added_file(family, style) } else { read_file(FILES[family][style].1) };
            d.map(|d| &*Box::leak(d.into_boxed_slice()))
        });
        let Some(d) = file else { return GDI_ERROR };
        let be = |o: usize, k: usize| d.get(o..o + k).map(|b| b.iter().fold(0usize, |v, &x| v << 8 | x as usize));
        let data: &[u8] = if table == 0 {
            d
        } else {
            let tag = table.to_le_bytes();
            let found = (0..be(4, 2).unwrap_or(0)).map(|i| 12 + 16 * i).find(|&r| d.get(r..r + 4) == Some(&tag[..]));
            let Some(r) = found else { return GDI_ERROR };
            match (be(r + 8, 4), be(r + 12, 4)) {
                (Some(o), Some(l)) if o + l <= d.len() => &d[o..o + l],
                _ => return GDI_ERROR,
            }
        };
        let Some(rest) = data.get(offset as usize..) else { return GDI_ERROR };
        if p == 0 {
            return rest.len() as u32;
        }
        let k = rest.len().min(n as usize);
        unsafe { core::ptr::copy_nonoverlapping(rest.as_ptr(), p as *mut u8, k) };
        k as u32
    })
}

/// GDI32's undecorated names (the A forms).
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetGlyphOutline(h: u32, c: u32, f: u32, gm: usize, cb: u32, buf: usize, mat: usize) -> u32 {
    GetGlyphOutlineA(h, c, f, gm, cb, buf, mat)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetKerningPairs(h: u32, n: u32, p: usize) -> u32 {
    GetKerningPairsA(h, n, p)
}

/// The style (bold 1, italic 2) of the outline file the DC's face is
/// drawn from (None for a face without outlines).
pub fn real_style(hdc: u16) -> Option<u32> {
    dc_face(hdc).map(|(_, _, _, _, (_, style))| style as u32)
}
