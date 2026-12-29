//! Enhanced metafiles (EMF): CreateEnhMetaFile's DC records what is drawn
//! on it as Windows' EMR records, CloseEnhMetaFile makes the metafile (a
//! real EMF: header, records, EOF, which GetEnhMetaFileBits hands out and
//! SetEnhMetaFileBits takes back) and PlayEnhMetaFile draws one on a DC,
//! its frame fitted to a rectangle. Delphi's TMetafile and TMetafileCanvas
//! work so, and QuickReport keeps its pages in them.
//!
//! A metafile DC is a memory DC (the "backing" DC) that gdi32.rs and
//! user32.rs draw on as usual (it is 1 x 1, so that costs nothing); the
//! calls that change its state or draw also come here first, and when the
//! DC is a metafile's they add their records. So everything a program asks
//! of the DC (text extents, the current position, the selected objects)
//! answers as for any DC, with the reference DC's device caps.
//!
//! Records are in the logical units of the recording DC, its mapping mode
//! changes recorded too. Playback keeps the metafile's own mapping state,
//! maps the frame (rclFrame, in .01 mm, to device units by the header's
//! szlDevice / szlMillimeters) onto the target rectangle and calls the
//! target DC's functions with the result: what the target's own mapping
//! mode does applies on top, as on Windows.

use alloc::vec::Vec;

use crate::gdi::{self, Obj, Pat, OBJ_BASE, STOCK};
use crate::gdi32;
use crate::Global;

const EMR_HEADER: u32 = 1;
const EMR_POLYBEZIER: u32 = 2;
const EMR_POLYGON: u32 = 3;
const EMR_POLYLINE: u32 = 4;
const EMR_POLYBEZIERTO: u32 = 5;
const EMR_POLYLINETO: u32 = 6;
const EMR_POLYPOLYLINE: u32 = 7;
const EMR_POLYPOLYGON: u32 = 8;
const EMR_SETWINDOWEXTEX: u32 = 9;
const EMR_SETWINDOWORGEX: u32 = 10;
const EMR_SETVIEWPORTEXTEX: u32 = 11;
const EMR_SETVIEWPORTORGEX: u32 = 12;
const EMR_EOF: u32 = 14;
const EMR_SETPIXELV: u32 = 15;
const EMR_SETMAPMODE: u32 = 17;
const EMR_SETBKMODE: u32 = 18;
const EMR_SETPOLYFILLMODE: u32 = 19;
const EMR_SETROP2: u32 = 20;
const EMR_SETSTRETCHBLTMODE: u32 = 21;
const EMR_SETTEXTALIGN: u32 = 22;
const EMR_SETTEXTCOLOR: u32 = 24;
const EMR_SETBKCOLOR: u32 = 25;
const EMR_MOVETOEX: u32 = 27;
const EMR_EXCLUDECLIPRECT: u32 = 29;
const EMR_INTERSECTCLIPRECT: u32 = 30;
const EMR_SAVEDC: u32 = 33;
const EMR_RESTOREDC: u32 = 34;
const EMR_SELECTOBJECT: u32 = 37;
const EMR_CREATEPEN: u32 = 38;
const EMR_CREATEBRUSHINDIRECT: u32 = 39;
const EMR_DELETEOBJECT: u32 = 40;
const EMR_ELLIPSE: u32 = 42;
const EMR_RECTANGLE: u32 = 43;
const EMR_ROUNDRECT: u32 = 44;
const EMR_ARC: u32 = 45;
const EMR_CHORD: u32 = 46;
const EMR_PIE: u32 = 47;
const EMR_LINETO: u32 = 54;
const EMR_BEGINPATH: u32 = 59;
const EMR_ENDPATH: u32 = 60;
const EMR_CLOSEFIGURE: u32 = 61;
const EMR_FILLPATH: u32 = 62;
const EMR_STROKEANDFILLPATH: u32 = 63;
const EMR_STROKEPATH: u32 = 64;
const EMR_SELECTCLIPPATH: u32 = 67;
const EMR_EXTSELECTCLIPRGN: u32 = 75;
const EMR_BITBLT: u32 = 76;
const EMR_STRETCHBLT: u32 = 77;
const EMR_SETDIBITSTODEVICE: u32 = 80;
const EMR_STRETCHDIBITS: u32 = 81;
const EMR_EXTCREATEFONTINDIRECTW: u32 = 82;
const EMR_EXTTEXTOUTA: u32 = 83;
const EMR_EXTTEXTOUTW: u32 = 84;
const EMR_POLYBEZIER16: u32 = 85;
const EMR_POLYGON16: u32 = 86;
const EMR_POLYLINE16: u32 = 87;
const EMR_POLYBEZIERTO16: u32 = 88;
const EMR_POLYLINETO16: u32 = 89;
const EMR_POLYPOLYLINE16: u32 = 90;
const EMR_POLYPOLYGON16: u32 = 91;
const EMR_CREATEDIBPATTERNBRUSHPT: u32 = 94;
const EMR_EXTCREATEPEN: u32 = 95;

/// " EMF"
const SIGNATURE: u32 = 0x464d_4520;
const HEADER_SIZE: usize = 108;

/// HENHMETAFILE handles: above 0xffff, so that no other GDI call takes
/// one for an object of its own.
const HEMF_BASE: u32 = 0x00e0_0000;
pub const OBJ_ENHMETADC: u32 = 12;
pub const OBJ_ENHMETAFILE: u32 = 13;

/// A metafile being recorded.
pub struct Recorder {
    pub hdc: u16,
    data: Vec<u8>,
    count: u32,
    /// The metafile's object table: slot i + 1 holds our object.
    objs: Vec<u16>,
    /// What was drawn, in device units (inclusive).
    bounds: Option<[i32; 4]>,
    /// The frame CreateEnhMetaFile was given (.01 mm).
    frame: Option<[i32; 4]>,
    /// The reference device: its size in pels and millimetres, its
    /// resolution.
    pub dev: (i32, i32),
    pub mm: (i32, i32),
    pub dpi: (i32, i32),
    desc: Vec<u16>,
    /// The file CreateEnhMetaFile named (written at CloseEnhMetaFile).
    file: Vec<u8>,
}

static RECS: Global<Vec<Recorder>> = Global::new(Vec::new());
static FILES: Global<Vec<Option<Vec<u8>>>> = Global::new(Vec::new());

/// The recorder of a metafile DC.
pub fn rec(hdc: u16) -> Option<&'static mut Recorder> {
    if hdc == 0 {
        return None;
    }
    RECS.get().iter_mut().find(|r| r.hdc == hdc)
}

pub fn is_metafile_dc(hdc: u16) -> bool {
    rec(hdc).is_some()
}

fn put(b: &mut Vec<u8>, v: u32) {
    b.extend_from_slice(&v.to_le_bytes());
}

fn puti(b: &mut Vec<u8>, v: i32) {
    b.extend_from_slice(&v.to_le_bytes());
}

fn rd(b: &[u8], o: usize) -> u32 {
    b.get(o..o + 4).map_or(0, |s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
}

fn rdi(b: &[u8], o: usize) -> i32 {
    rd(b, o) as i32
}

fn rd16(b: &[u8], o: usize) -> i16 {
    b.get(o..o + 2).map_or(0, |s| i16::from_le_bytes([s[0], s[1]]))
}

impl Recorder {
    fn emit(&mut self, ty: u32, body: &[u8]) {
        let size = (8 + body.len()).next_multiple_of(4);
        put(&mut self.data, ty);
        put(&mut self.data, size as u32);
        self.data.extend_from_slice(body);
        self.data.resize(self.data.len() + size - 8 - body.len(), 0);
        self.count += 1;
    }

    fn emit_words(&mut self, ty: u32, w: &[i32]) {
        let mut b = Vec::with_capacity(w.len() * 4);
        for &v in w {
            puti(&mut b, v);
        }
        self.emit(ty, &b);
    }

    /// A logical rectangle drawn on: into the bounds (device units).
    fn bound(&mut self, r: [i32; 4]) {
        let Some(d) = gdi::dc(self.hdc) else { return };
        let (x0, y0) = gdi::to_dev(d, r[0], r[1]);
        let (x1, y1) = gdi::to_dev(d, r[2], r[3]);
        let n = [x0.min(x1), y0.min(y1), x0.max(x1), y0.max(y1)];
        self.bounds = Some(match self.bounds {
            None => n,
            Some(b) => [b[0].min(n[0]), b[1].min(n[1]), b[2].max(n[2]), b[3].max(n[3])],
        });
    }

    fn bounds_of(pts: &[(i32, i32)]) -> [i32; 4] {
        let mut r = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
        for &(x, y) in pts {
            r = [r[0].min(x), r[1].min(y), r[2].max(x), r[3].max(y)];
        }
        if pts.is_empty() { [0, 0, -1, -1] } else { r }
    }

    /// The metafile's index of object `h`: a stock object's, or one the
    /// table has (its creation recorded the first time).
    fn index(&mut self, h: u16) -> Option<u32> {
        if h >= OBJ_BASE && ((h - OBJ_BASE) / 2) < STOCK as u16 {
            return Some(0x8000_0000 | ((h - OBJ_BASE) / 2) as u32);
        }
        if let Some(i) = self.objs.iter().position(|&o| o == h) {
            return Some(i as u32 + 1);
        }
        let o = gdi::obj(h)?;
        let slot = match self.objs.iter().position(|&o| o == 0) {
            Some(i) => i,
            None => {
                self.objs.push(0);
                self.objs.len() - 1
            }
        };
        let ih = slot as u32 + 1;
        let mut b = Vec::new();
        put(&mut b, ih);
        match o {
            Obj::Pen { style, width, color } => {
                for v in [style as u32, width as u32, 0, color] {
                    put(&mut b, v);
                }
                self.emit(EMR_CREATEPEN, &b);
            }
            Obj::Brush { color, null, pat, .. } => {
                let (style, hatch) = match pat {
                    _ if null => (1, 0),
                    Some(Pat::Hatch(hs)) => (2, hs as u32),
                    _ => (0, 0),
                };
                for v in [style, color, hatch] {
                    put(&mut b, v);
                }
                self.emit(EMR_CREATEBRUSHINDIRECT, &b);
            }
            Obj::Font(f) => {
                let mut lf = gdi32::logfont(&f, true);
                // The face asked for, not the one it is drawn with ("Helv").
                if let Some(face) = crate::gdi2::alias(h) {
                    let face = crate::to_wide(&face);
                    for k in 0..32 {
                        let c = if k < 31 { face.get(k).copied().unwrap_or(0) } else { 0 };
                        lf[28 + 2 * k..30 + 2 * k].copy_from_slice(&c.to_le_bytes());
                    }
                }
                b.extend_from_slice(&lf);
                self.emit(EMR_EXTCREATEFONTINDIRECTW, &b);
            }
            _ => return None,
        }
        self.objs[slot] = h;
        Some(ih)
    }
}

// ---- Recording: what gdi32.rs and user32.rs call ----

/// A record of plain values (state changes, SaveDC, MoveToEx, ...).
pub fn simple(hdc: u16, ty: u32, w: &[i32]) {
    if let Some(r) = rec(hdc) {
        r.emit_words(ty, w);
    }
}

pub fn set_bk_color(hdc: u16, c: u32) {
    simple(hdc, EMR_SETBKCOLOR, &[c as i32]);
}
pub fn set_text_color(hdc: u16, c: u32) {
    simple(hdc, EMR_SETTEXTCOLOR, &[c as i32]);
}
pub fn set_bk_mode(hdc: u16, m: i32) {
    simple(hdc, EMR_SETBKMODE, &[m]);
}
pub fn set_rop2(hdc: u16, m: i32) {
    simple(hdc, EMR_SETROP2, &[m]);
}
pub fn set_text_align(hdc: u16, m: u32) {
    simple(hdc, EMR_SETTEXTALIGN, &[m as i32]);
}
pub fn set_stretch_mode(hdc: u16, m: i32) {
    simple(hdc, EMR_SETSTRETCHBLTMODE, &[m]);
}
pub fn set_poly_fill_mode(hdc: u16, m: i32) {
    simple(hdc, EMR_SETPOLYFILLMODE, &[m]);
}
pub fn set_map_mode(hdc: u16, m: i32) {
    simple(hdc, EMR_SETMAPMODE, &[m]);
}
pub fn set_window_org(hdc: u16, x: i32, y: i32) {
    simple(hdc, EMR_SETWINDOWORGEX, &[x, y]);
}
pub fn set_window_ext(hdc: u16, x: i32, y: i32) {
    simple(hdc, EMR_SETWINDOWEXTEX, &[x, y]);
}
pub fn set_viewport_org(hdc: u16, x: i32, y: i32) {
    simple(hdc, EMR_SETVIEWPORTORGEX, &[x, y]);
}
pub fn set_viewport_ext(hdc: u16, x: i32, y: i32) {
    simple(hdc, EMR_SETVIEWPORTEXTEX, &[x, y]);
}
pub fn save_dc(hdc: u16) {
    simple(hdc, EMR_SAVEDC, &[]);
}
pub fn restore_dc(hdc: u16, lvl: i32) {
    simple(hdc, EMR_RESTOREDC, &[lvl]);
}
pub fn move_to(hdc: u16, x: i32, y: i32) {
    simple(hdc, EMR_MOVETOEX, &[x, y]);
}
pub fn intersect_clip(hdc: u16, r: [i32; 4]) {
    simple(hdc, EMR_INTERSECTCLIPRECT, &r);
}
pub fn exclude_clip(hdc: u16, r: [i32; 4]) {
    simple(hdc, EMR_EXCLUDECLIPRECT, &r);
}
/// BeginPath and the others without arguments.
/// GdiComment: an EMR_GDICOMMENT (its size, then the data).
pub fn comment(hdc: u16, data: &[u8]) {
    let Some(r) = rec(hdc) else { return };
    let mut b = Vec::with_capacity(4 + data.len());
    put(&mut b, data.len() as u32);
    b.extend_from_slice(data);
    r.emit(70, &b);
}

pub fn path(hdc: u16, ty: u32) {
    simple(hdc, ty, &[]);
}
pub const BEGIN_PATH: u32 = EMR_BEGINPATH;
pub const END_PATH: u32 = EMR_ENDPATH;
pub const CLOSE_FIGURE: u32 = EMR_CLOSEFIGURE;
pub const FILL_PATH: u32 = EMR_FILLPATH;
pub const STROKE_AND_FILL_PATH: u32 = EMR_STROKEANDFILLPATH;
pub const STROKE_PATH: u32 = EMR_STROKEPATH;

pub fn select_clip_path(hdc: u16, mode: i32) {
    simple(hdc, EMR_SELECTCLIPPATH, &[mode]);
}

/// SelectClipRgn / ExtSelectClipRgn: the region's rectangles (device
/// units), or none (RGN_COPY with no region: back to no clipping).
pub fn select_clip_rgn(hdc: u16, rects: &[[i32; 4]], mode: i32) {
    let Some(r) = rec(hdc) else { return };
    let mut b = Vec::new();
    if rects.is_empty() {
        put(&mut b, 0);
        puti(&mut b, mode);
    } else {
        let cb = 32 + 16 * rects.len() as u32;
        put(&mut b, cb);
        puti(&mut b, mode);
        let bb = Recorder::bounds_of(&rects.iter().flat_map(|r| [(r[0], r[1]), (r[2], r[3])]).collect::<Vec<_>>());
        for v in [32, 1, rects.len() as u32, 16 * rects.len() as u32] {
            put(&mut b, v);
        }
        for v in bb {
            puti(&mut b, v);
        }
        for rc in rects {
            for v in rc {
                puti(&mut b, *v);
            }
        }
    }
    r.emit(EMR_EXTSELECTCLIPRGN, &b);
}

pub fn select(hdc: u16, h: u16) {
    let Some(r) = rec(hdc) else { return };
    if let Some(i) = r.index(h) {
        r.emit_words(EMR_SELECTOBJECT, &[i as i32]);
    }
}

/// An object is deleted: the metafiles that have it in their table say so.
pub fn deleted(h: u16) {
    for r in RECS.get().iter_mut() {
        if let Some(i) = r.objs.iter().position(|&o| o == h) {
            r.objs[i] = 0;
            r.emit_words(EMR_DELETEOBJECT, &[i as i32 + 1]);
        }
    }
}

/// Rectangle, Ellipse.
pub fn rect(hdc: u16, ty: u32, l: i32, t: i32, rr: i32, b: i32) {
    let Some(r) = rec(hdc) else { return };
    r.bound([l, t, rr, b]);
    r.emit_words(ty, &[l, t, rr, b]);
}
pub const RECTANGLE: u32 = EMR_RECTANGLE;
pub const ELLIPSE: u32 = EMR_ELLIPSE;

pub fn round_rect(hdc: u16, l: i32, t: i32, rr: i32, b: i32, w: i32, h: i32) {
    let Some(r) = rec(hdc) else { return };
    r.bound([l, t, rr, b]);
    r.emit_words(EMR_ROUNDRECT, &[l, t, rr, b, w, h]);
}

/// Arc, Chord, Pie.
pub fn arc(hdc: u16, ty: u32, v: [i32; 8]) {
    let Some(r) = rec(hdc) else { return };
    r.bound([v[0], v[1], v[2], v[3]]);
    r.emit_words(ty, &v);
}
pub const ARC: u32 = EMR_ARC;
pub const CHORD: u32 = EMR_CHORD;
pub const PIE: u32 = EMR_PIE;

pub fn line_to(hdc: u16, x: i32, y: i32) {
    let Some(r) = rec(hdc) else { return };
    let (x0, y0) = gdi::dc(hdc).map_or((x, y), |d| d.s.pos);
    r.bound([x0.min(x), y0.min(y), x0.max(x), y0.max(y)]);
    r.emit_words(EMR_LINETO, &[x, y]);
}

pub fn set_pixel(hdc: u16, x: i32, y: i32, c: u32) {
    let Some(r) = rec(hdc) else { return };
    r.bound([x, y, x, y]);
    r.emit_words(EMR_SETPIXELV, &[x, y, c as i32]);
}

/// Polygon, Polyline, PolyBezier, PolylineTo, PolyBezierTo.
pub fn poly(hdc: u16, ty: u32, pts: &[(i32, i32)]) {
    let Some(r) = rec(hdc) else { return };
    let bb = Recorder::bounds_of(pts);
    r.bound(bb);
    let mut w = Vec::with_capacity(5 + 2 * pts.len());
    w.extend_from_slice(&bb);
    w.push(pts.len() as i32);
    for &(x, y) in pts {
        w.push(x);
        w.push(y);
    }
    r.emit_words(ty, &w);
}
pub const POLYGON: u32 = EMR_POLYGON;
pub const POLYLINE: u32 = EMR_POLYLINE;
pub const POLYBEZIER: u32 = EMR_POLYBEZIER;
pub const POLYLINETO: u32 = EMR_POLYLINETO;
pub const POLYBEZIERTO: u32 = EMR_POLYBEZIERTO;

/// PolyPolygon, PolyPolyline.
pub fn poly_poly(hdc: u16, ty: u32, polys: &[Vec<(i32, i32)>]) {
    let Some(r) = rec(hdc) else { return };
    let all: Vec<(i32, i32)> = polys.iter().flatten().copied().collect();
    let bb = Recorder::bounds_of(&all);
    r.bound(bb);
    let mut w = Vec::new();
    w.extend_from_slice(&bb);
    w.push(polys.len() as i32);
    w.push(all.len() as i32);
    for p in polys {
        w.push(p.len() as i32);
    }
    for (x, y) in all {
        w.push(x);
        w.push(y);
    }
    r.emit_words(ty, &w);
}
pub const POLYPOLYGON: u32 = EMR_POLYPOLYGON;
pub const POLYPOLYLINE: u32 = EMR_POLYPOLYLINE;

/// ExtTextOut (TextOut too): text in the process code page, as an
/// EMR_EXTTEXTOUTW with the characters' advances.
pub fn text(hdc: u16, x: i32, y: i32, opts: u32, rc: Option<[i32; 4]>, t: &[u8], ex: &[gdi::Beyond]) {
    let Some(r) = rec(hdc) else { return };
    let w = gdi::text_width(hdc, t);
    let lh = gdi::line_height(hdc);
    let mut bb = [x, y, x + w, y + lh];
    if let Some(c) = rc {
        if opts & 6 != 0 {
            bb = [bb[0].min(c[0]), bb[1].min(c[1]), bb[2].max(c[2]), bb[3].max(c[3])];
        }
    }
    r.bound(bb);
    let mut wide = crate::to_wide(t);
    for &(i, c) in ex {
        wide[i] = c;
    }
    let n = wide.len();
    let str_bytes = (2 * n).next_multiple_of(4);
    let mut b = Vec::new();
    for v in bb {
        puti(&mut b, v);
    }
    put(&mut b, 1); // iGraphicsMode: GM_COMPATIBLE
    put(&mut b, 0); // exScale
    put(&mut b, 0); // eyScale
    puti(&mut b, x);
    puti(&mut b, y);
    put(&mut b, n as u32);
    put(&mut b, 76); // offString
    put(&mut b, opts);
    for v in rc.unwrap_or([0; 4]) {
        puti(&mut b, v);
    }
    put(&mut b, 76 + str_bytes as u32); // offDx
    for c in &wide {
        b.extend_from_slice(&c.to_le_bytes());
    }
    b.resize(b.len() + str_bytes - 2 * n, 0);
    for &c in t {
        puti(&mut b, gdi::text_width(hdc, &[c]));
    }
    r.emit(EMR_EXTTEXTOUTW, &b);
}

/// A blit with no source (PatBlt, FillRect's): EMR_BITBLT without a
/// bitmap.
pub fn pat_blt(hdc: u16, x: i32, y: i32, w: i32, h: i32, rop: u32) {
    let Some(r) = rec(hdc) else { return };
    let bb = [x.min(x + w), y.min(y + h), x.max(x + w), y.max(y + h)];
    r.bound(bb);
    let mut b = Vec::new();
    for v in bb {
        puti(&mut b, v);
    }
    for v in [x, y, w, h, rop as i32, 0, 0] {
        puti(&mut b, v);
    }
    // xformSrc: the identity.
    for f in [1.0f32, 0.0, 0.0, 1.0, 0.0, 0.0] {
        put(&mut b, f.to_bits());
    }
    for _ in 0..6 {
        put(&mut b, 0); // crBkColorSrc, iUsageSrc, offBmiSrc, cbBmiSrc, offBitsSrc, cbBitsSrc
    }
    r.emit(EMR_BITBLT, &b);
}

/// A DIB drawn (StretchDIBits; blits from a DC, their source rectangle
/// copied out): EMR_STRETCHDIBITS. `bmi` is the BITMAPINFO (header and
/// colours), `bits` the rows bottom-up.
#[allow(clippy::too_many_arguments)]
pub fn dib(hdc: u16, x: i32, y: i32, w: i32, h: i32, src: [i32; 4], bmi: &[u8], bits: &[u8], rop: u32) {
    let Some(r) = rec(hdc) else { return };
    let bb = [x.min(x + w), y.min(y + h), x.max(x + w), y.max(y + h)];
    r.bound(bb);
    let bmi_len = bmi.len().next_multiple_of(4);
    let mut b = Vec::with_capacity(80 + bmi_len + bits.len());
    for v in bb {
        puti(&mut b, v);
    }
    for v in [x, y, src[0], src[1], src[2], src[3]] {
        puti(&mut b, v);
    }
    put(&mut b, 80);
    put(&mut b, bmi.len() as u32);
    put(&mut b, 80 + bmi_len as u32);
    put(&mut b, bits.len() as u32);
    put(&mut b, 0); // DIB_RGB_COLORS
    put(&mut b, rop);
    puti(&mut b, w);
    puti(&mut b, h);
    b.extend_from_slice(bmi);
    b.resize(72 + bmi_len, 0);
    b.extend_from_slice(bits);
    r.emit(EMR_STRETCHDIBITS, &b);
}

/// BitBlt / StretchBlt onto a metafile DC: the source's pels, as a DIB.
#[allow(clippy::too_many_arguments)]
pub fn blt(hdc: u16, x: i32, y: i32, w: i32, h: i32, src: u16, sx: i32, sy: i32, sw: i32, sh: i32, rop: u32) {
    if rec(hdc).is_none() {
        return;
    }
    // A ROP that does not use the source is a pattern blit.
    let code = (rop >> 16) & 0xff;
    if ((code >> 2) ^ code) & 0x33 == 0 {
        pat_blt(hdc, x, y, w, h, rop);
        return;
    }
    let Some(d) = gdi::dc(src) else { return };
    let Some(Obj::Bitmap { w: bw, h: bh, .. }) = gdi::obj(d.bitmap) else { return };
    let (bw, bh) = (bw.max(1), bh.max(1));
    let mut hdr = [0u8; 40];
    hdr[0..4].copy_from_slice(&40u32.to_le_bytes());
    hdr[4..8].copy_from_slice(&bw.to_le_bytes());
    hdr[8..12].copy_from_slice(&bh.to_le_bytes());
    hdr[12..14].copy_from_slice(&1u16.to_le_bytes());
    hdr[14..16].copy_from_slice(&32u16.to_le_bytes());
    let mut all = alloc::vec![0u8; (bw * bh * 4) as usize];
    let mut info = hdr.to_vec();
    info.resize(40 + 1024, 0);
    gdi32::GetDIBits(src as u32, d.bitmap as u32, 0, bh as u32, all.as_mut_ptr(), info.as_mut_ptr(), 0);
    // The source rectangle, cut out (rows bottom-up).
    let (cw, ch) = (sw.unsigned_abs() as i32, sh.unsigned_abs() as i32);
    let (cx, cy) = (sx.min(sx + sw), sy.min(sy + sh));
    if cw == 0 || ch == 0 {
        return;
    }
    let mut out = alloc::vec![0u8; (cw * ch * 4) as usize];
    for j in 0..ch {
        // Row j of the cut, from the bottom: top row cy + ch - 1 - j.
        let top = cy + ch - 1 - j;
        if top < 0 || top >= bh {
            continue;
        }
        let srow = (bh - 1 - top) as usize;
        for i in 0..cw {
            let sxp = cx + i;
            if sxp < 0 || sxp >= bw {
                continue;
            }
            let so = (srow * bw as usize + sxp as usize) * 4;
            let o = (j as usize * cw as usize + i as usize) * 4;
            out[o..o + 4].copy_from_slice(&all[so..so + 4]);
        }
    }
    let mut bmi = hdr.to_vec();
    bmi[4..8].copy_from_slice(&cw.to_le_bytes());
    bmi[8..12].copy_from_slice(&ch.to_le_bytes());
    let (sxm, sym) = (if sw < 0 { -1 } else { 1 }, if sh < 0 { -1 } else { 1 });
    dib(hdc, x, y, w * sxm, h * sym, [0, 0, cw, ch], &bmi, &out, rop);
}

/// FillRect onto a metafile DC: the brush selected, a PATCOPY blit, the
/// DC's brush back.
pub fn fill_rect(hdc: u16, rc: [i32; 4], br: u16) {
    if rec(hdc).is_none() {
        return;
    }
    let old = gdi::brush_of(hdc);
    select(hdc, br);
    pat_blt(hdc, rc[0], rc[1], rc[2] - rc[0], rc[3] - rc[1], 0x00f0_0021);
    select(hdc, old);
}

/// FrameRect: four one-pel fills.
pub fn frame_rect(hdc: u16, rc: [i32; 4], br: u16) {
    let [l, t, r, b] = rc;
    for e in [[l, t, r, t + 1], [l, b - 1, r, b], [l, t, l + 1, b], [r - 1, t, r, b]] {
        fill_rect(hdc, e, br);
    }
}

/// DrawText onto a metafile DC: the lines it lays out, as text records
/// at their places.
pub fn draw_text(hdc: u16, t: &[u8], rc: [i32; 4], fmt: u16) {
    if rec(hdc).is_none() || fmt & gdi::DT_CALCRECT != 0 {
        return;
    }
    *gdi::TEXT_CAPTURE.get() = Some(Vec::new());
    gdi::draw_text_bytes(hdc, t, rc, fmt);
    let lines = gdi::TEXT_CAPTURE.get().take().unwrap_or_default();
    let Some(d) = gdi::dc(hdc) else { return };
    let align = d.s.align;
    if align != 0 {
        set_text_align(hdc, 0);
    }
    for (pr, s, fl) in lines {
        let Some(d) = gdi::dc(hdc) else { return };
        let (l, top) = gdi::to_log(d, pr.l, d.height - pr.t);
        let (r, bottom) = gdi::to_log(d, pr.r, d.height - pr.b);
        // PM's mnemonic marks out.
        let mut vis = Vec::with_capacity(s.len());
        let mut i = 0;
        while i < s.len() {
            if s[i] == b'~' && fl & 0x2000 != 0 {
                if s.get(i + 1) == Some(&b'~') {
                    vis.push(b'~');
                    i += 1;
                }
            } else {
                vis.push(s[i]);
            }
            i += 1;
        }
        let w = gdi::text_width(hdc, &vis);
        let lh = gdi::line_height(hdc);
        let x = match fl & 0x300 {
            0x100 => (l + r - w) / 2,
            0x200 => r - w,
            _ => l,
        };
        let y = match fl & 0xc00 {
            0x400 => (top + bottom - lh) / 2,
            0x800 => bottom - lh,
            _ => top,
        };
        text(hdc, x, y, 0, None, &vis, &[]);
    }
    if align != 0 {
        set_text_align(hdc, align as u32);
    }
}

// ---- The metafile handles ----

fn store(bytes: Vec<u8>) -> u32 {
    let f = FILES.get();
    let i = match f.iter().position(|e| e.is_none()) {
        Some(i) => {
            f[i] = Some(bytes);
            i
        }
        None => {
            f.push(Some(bytes));
            f.len() - 1
        }
    };
    HEMF_BASE + 1 + i as u32
}

fn bytes(h: u32) -> Option<&'static Vec<u8>> {
    let i = h.checked_sub(HEMF_BASE + 1)? as usize;
    FILES.get().get(i)?.as_ref()
}

/// An enhanced metafile's bytes (wmf.rs converts them).
pub fn emf_bytes(h: u32) -> Option<&'static Vec<u8>> {
    bytes(h)
}

pub fn is_metafile(h: u32) -> bool {
    bytes(h).is_some()
}

/// A metafile's bytes, if they look like one (the header's signature and
/// sizes).
fn valid(b: &[u8]) -> bool {
    b.len() >= 88 && rd(b, 0) == EMR_HEADER && rd(b, 40) == SIGNATURE && (rd(b, 48) as usize) <= b.len() && rd(b, 4) as usize >= 88
}

pub fn read_path(name: &[u8]) -> Option<Vec<u8>> {
    let path = crate::z(name);
    let (mut f, mut action) = (0u32, 0u32);
    if unsafe { os2::DosOpen(path.as_ptr(), &mut f, &mut action, 0, 0, 0x0001, 0x0040, core::ptr::null_mut()) } != 0 {
        return None;
    }
    // Its size up front; a file there is not room for is not read (a
    // 15 MB CJK font in a process short of memory).
    let mut data = Vec::new();
    let mut size = 0u32;
    if unsafe { os2::DosSetFilePtr(f, 0, 2, &mut size) } == 0 {
        let mut at = 0u32;
        unsafe { os2::DosSetFilePtr(f, 0, 0, &mut at) };
        if data.try_reserve_exact(size as usize).is_err() {
            unsafe { os2::DosClose(f) };
            return None;
        }
    }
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

/// What `f` makes of a file, given a way to read pieces of it (offset,
/// length).
pub fn read_parts<T>(name: &[u8], f: impl Fn(&mut dyn FnMut(usize, usize) -> Option<Vec<u8>>) -> Option<T>) -> Option<T> {
    let path = crate::z(name);
    let (mut h, mut action) = (0u32, 0u32);
    if unsafe { os2::DosOpen(path.as_ptr(), &mut h, &mut action, 0, 0, 0x0001, 0x0040, core::ptr::null_mut()) } != 0 {
        return None;
    }
    let r = f(&mut |at, len| {
        let (mut pos, mut n) = (0u32, 0u32);
        let mut v = Vec::new();
        // (A length from a damaged file.)
        if len > 1 << 20 || v.try_reserve_exact(len).is_err() {
            return None;
        }
        v.resize(len, 0u8);
        let ok = unsafe { os2::DosSetFilePtr(h, at as i32, 0, &mut pos) == 0 && os2::DosRead(h, v.as_mut_ptr(), len as u32, &mut n) == 0 };
        (ok && n as usize == len).then_some(v)
    });
    unsafe { os2::DosClose(h) };
    r
}

pub fn write_path(name: &[u8], data: &[u8]) -> bool {
    let path = crate::z(name);
    let (mut f, mut action) = (0u32, 0u32);
    // Created or replaced; write-only, deny write.
    if unsafe { os2::DosOpen(path.as_ptr(), &mut f, &mut action, 0, 0, 0x0012, 0x0021, core::ptr::null_mut()) } != 0 {
        return false;
    }
    let mut n = 0;
    let ok = unsafe { os2::DosWrite(f, data.as_ptr(), data.len() as u32, &mut n) } == 0 && n as usize == data.len();
    unsafe { os2::DosClose(f) };
    ok
}

/// A file name argument (A or W).
fn name_arg(p: usize, wide: bool) -> Vec<u8> {
    if p == 0 {
        return Vec::new();
    }
    if wide { crate::wide_str(p).unwrap_or_default() } else { unsafe { crate::cstr(p as *const u8) }.to_vec() }
}

fn create(href: u32, file: Vec<u8>, frame: usize, desc: Vec<u16>) -> u32 {
    let hdc = crate::bitmap::create_memory_dc();
    if hdc == 0 {
        return 0;
    }
    let caps = |i: i32| gdi32::GetDeviceCaps(href, i);
    let (dev, mm, dpi) = if href != 0 && gdi::dc(href as u16).is_some() {
        ((caps(8), caps(10)), (caps(4), caps(6)), (caps(88), caps(90)))
    } else {
        ((gdi32::GetDeviceCaps(0, 8), gdi32::GetDeviceCaps(0, 10)), (gdi32::GetDeviceCaps(0, 4), gdi32::GetDeviceCaps(0, 6)), (gdi32::GetDeviceCaps(0, 88), gdi32::GetDeviceCaps(0, 90)))
    };
    let frame = crate::read_rect(frame);
    RECS.get().push(Recorder { hdc, data: Vec::new(), count: 0, objs: Vec::new(), bounds: None, frame, dev, mm: (mm.0.max(1), mm.1.max(1)), dpi, desc, file });
    hdc as u32
}

/// A description: "app\0title\0\0", UTF-16.
fn desc_w(p: usize) -> Vec<u16> {
    if p == 0 {
        return Vec::new();
    }
    let mut v = Vec::new();
    let q = p as *const u16;
    let mut i = 0;
    loop {
        let c = unsafe { q.add(i).read_unaligned() };
        v.push(c);
        i += 1;
        if c == 0 && (i >= 2 && v[i - 2] == 0 || i > 4096) {
            break;
        }
    }
    v
}

fn desc_a(p: usize) -> Vec<u16> {
    if p == 0 {
        return Vec::new();
    }
    let mut v = Vec::new();
    let q = p as *const u8;
    let mut i = 0;
    loop {
        let c = unsafe { *q.add(i) };
        v.push(crate::to_wide(&[c])[0]);
        i += 1;
        if c == 0 && (i >= 2 && v[i - 2] == 0 || i > 4096) {
            break;
        }
    }
    v
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateEnhMetaFileA(href: u32, file: usize, frame: usize, desc: usize) -> usize {
    crate::handle(create(href, name_arg(file, false), frame, desc_a(desc)))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateEnhMetaFileW(href: u32, file: usize, frame: usize, desc: usize) -> usize {
    crate::handle(create(href, name_arg(file, true), frame, desc_w(desc)))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CloseEnhMetaFile(h: u32) -> usize {
    if crate::tracing() {
        crate::trace(format_args!("W32 CloseEnhMetaFile {h:#x}"));
    }
    let hdc = if h > 0xffff { 0 } else { h as u16 };
    let recs = RECS.get();
    let Some(i) = recs.iter().position(|r| r.hdc == hdc) else { return 0 };
    let mut r = recs.remove(i);
    gdi::release_dc(hdc);
    // EOF: no palette.
    r.emit_words(EMR_EOF, &[0, 16, 20]);
    let bounds = r.bounds.unwrap_or([0, 0, -1, -1]);
    // The frame: as given, or the bounds in .01 mm.
    let frame = r.frame.unwrap_or_else(|| {
        let fx = |v: i32| (v as i64 * r.mm.0 as i64 * 100 / r.dev.0.max(1) as i64) as i32;
        let fy = |v: i32| (v as i64 * r.mm.1 as i64 * 100 / r.dev.1.max(1) as i64) as i32;
        [fx(bounds[0]), fy(bounds[1]), fx(bounds[2]), fy(bounds[3])]
    });
    let desc_bytes = (r.desc.len() * 2).next_multiple_of(4);
    let hsize = HEADER_SIZE + desc_bytes;
    let total = hsize + r.data.len();
    let mut b = Vec::with_capacity(total);
    put(&mut b, EMR_HEADER);
    put(&mut b, hsize as u32);
    for v in bounds {
        puti(&mut b, v);
    }
    for v in frame {
        puti(&mut b, v);
    }
    put(&mut b, SIGNATURE);
    put(&mut b, 0x10000);
    put(&mut b, total as u32);
    put(&mut b, r.count + 1);
    b.extend_from_slice(&(r.objs.len() as u16 + 1).to_le_bytes());
    b.extend_from_slice(&0u16.to_le_bytes());
    put(&mut b, r.desc.len() as u32);
    put(&mut b, if r.desc.is_empty() { 0 } else { HEADER_SIZE as u32 });
    put(&mut b, 0); // nPalEntries
    puti(&mut b, r.dev.0);
    puti(&mut b, r.dev.1);
    puti(&mut b, r.mm.0);
    puti(&mut b, r.mm.1);
    put(&mut b, 0); // cbPixelFormat
    put(&mut b, 0); // offPixelFormat
    put(&mut b, 0); // bOpenGL
    puti(&mut b, r.mm.0 * 1000);
    puti(&mut b, r.mm.1 * 1000);
    for c in &r.desc {
        b.extend_from_slice(&c.to_le_bytes());
    }
    b.resize(hsize, 0);
    b.extend_from_slice(&r.data);
    if !r.file.is_empty() && !write_path(&r.file, &b) {
        return 0;
    }
    crate::handle(store(b))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeleteEnhMetaFile(h: u32) -> i32 {
    let Some(i) = h.checked_sub(HEMF_BASE + 1) else { return 0 };
    match FILES.get().get_mut(i as usize) {
        Some(e @ Some(_)) => {
            *e = None;
            1
        }
        _ => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetEnhMetaFileBits(h: u32, cb: u32, buf: *mut u8) -> u32 {
    let Some(b) = bytes(h) else { return 0 };
    if buf.is_null() {
        return b.len() as u32;
    }
    let n = b.len().min(cb as usize);
    unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), buf, n) };
    n as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetEnhMetaFileBits(cb: u32, p: *const u8) -> usize {
    if p.is_null() || cb < 88 {
        return 0;
    }
    let b = unsafe { core::slice::from_raw_parts(p, cb as usize) }.to_vec();
    if !valid(&b) {
        return 0;
    }
    crate::handle(store(b))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetEnhMetaFileHeader(h: u32, cb: u32, p: *mut u8) -> u32 {
    let Some(b) = bytes(h) else { return 0 };
    let size = (rd(b, 4) as usize).min(b.len()).min(HEADER_SIZE);
    if p.is_null() {
        return size as u32;
    }
    let n = size.min(cb as usize);
    unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), p, n) };
    n as u32
}

/// CopyEnhMetaFile: a copy in memory, or written to a file (the handle
/// then the file's).
fn copy(h: u32, file: Vec<u8>) -> u32 {
    let Some(b) = bytes(h) else { return 0 };
    if !file.is_empty() && !write_path(&file, b) {
        return 0;
    }
    store(b.clone())
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CopyEnhMetaFileA(h: u32, file: usize) -> usize {
    crate::handle(copy(h, name_arg(file, false)))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CopyEnhMetaFileW(h: u32, file: usize) -> usize {
    crate::handle(copy(h, name_arg(file, true)))
}

/// GetEnhMetaFile: a metafile from a file.
fn load(file: Vec<u8>) -> u32 {
    match read_path(&file) {
        Some(b) if valid(&b) => store(b),
        _ => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetEnhMetaFileA(file: usize) -> usize {
    crate::handle(load(name_arg(file, false)))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetEnhMetaFileW(file: usize) -> usize {
    crate::handle(load(name_arg(file, true)))
}

/// GetEnhMetaFileDescription: the description's characters (with its
/// NULs).
fn description(h: u32, cch: u32, buf: *mut u8, wide: bool) -> u32 {
    let Some(b) = bytes(h) else { return 0xffff_ffff };
    let (n, off) = (rd(b, 64) as usize, rd(b, 68) as usize);
    if n == 0 || off == 0 {
        return 0;
    }
    if buf.is_null() {
        return n as u32;
    }
    let m = n.min(cch as usize);
    for i in 0..m {
        let c = u16::from_le_bytes([b[off + 2 * i], b[off + 2 * i + 1]]);
        unsafe {
            if wide {
                (buf as *mut u16).add(i).write_unaligned(c);
            } else {
                *buf.add(i) = crate::narrow(&[c])[0];
            }
        }
    }
    m as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetEnhMetaFileDescriptionA(h: u32, cch: u32, buf: *mut u8) -> u32 {
    description(h, cch, buf, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetEnhMetaFileDescriptionW(h: u32, cch: u32, buf: *mut u8) -> u32 {
    description(h, cch, buf, true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetEnhMetaFilePaletteEntries(h: u32, _n: u32, _p: usize) -> u32 {
    if bytes(h).is_some() { 0 } else { 0xffff_ffff }
}

// ---- Playback ----

/// Rounded to the nearest integer (no_std has no f64::round).
fn rnd(v: f64) -> i32 {
    if v >= 0.0 { (v + 0.5) as i32 } else { (v - 0.5) as i32 }
}

#[derive(Clone, Copy)]
struct Map {
    mode: i32,
    worg: (i32, i32),
    wext: (i32, i32),
    vorg: (i32, i32),
    vext: (i32, i32),
}

struct Play {
    target: u32,
    /// The metafile's device units to the target's logical ones.
    ax: f64,
    bx: f64,
    ay: f64,
    by: f64,
    map: Map,
    stack: Vec<Map>,
    /// Pels per millimetre of the reference device.
    ppmm: (f64, f64),
    objs: Vec<u32>,
    /// The target's mapping as the play began.
    base: Map,
    /// EnumEnhMetaFile's: the target has the metafile's own mapping,
    /// scaled, and is drawn on in the metafile's units, as in Windows,
    /// where the records change the DC itself: what the program does to
    /// the DC between the records fits in (Access's reports: it tests
    /// rectangles and selects its own fonts).
    live: bool,
}

/// A DC's mapping.
fn mapping_of(hdc: u32) -> Map {
    gdi::dc(hdc as u16).map_or(Map { mode: 1, worg: (0, 0), wext: (1, 1), vorg: (0, 0), vext: (1, 1) }, |d| Map {
        mode: d.s.map as i32,
        worg: d.s.worg,
        wext: d.s.wext,
        vorg: d.s.vorg,
        vext: d.s.vext,
    })
}

fn set_mapping(hdc: u32, m: Map) {
    if let Some(d) = gdi::dc(hdc as u16) {
        d.s.map = m.mode as u16;
        (d.s.worg, d.s.wext, d.s.vorg, d.s.vext) = (m.worg, m.wext, m.vorg, m.vext);
    }
}

impl Play {
    /// One record on the target.
    fn step(&mut self, ty: u32, rec: &[u8]) {
        self.record(ty, rec);
        let mapping = matches!(
            ty,
            EMR_SETMAPMODE | EMR_SETWINDOWORGEX | EMR_SETWINDOWEXTEX | EMR_SETVIEWPORTORGEX | EMR_SETVIEWPORTEXTEX | EMR_RESTOREDC
        );
        if self.live && mapping {
            set_mapping(self.target, self.scaled());
        }
    }

    /// The metafile's mapping and its scaling in one.
    fn scaled(&self) -> Map {
        const K: i32 = 1_000_000;
        let b = &self.base;
        let (x0, y0) = self.dev(self.map.worg.0, self.map.worg.1);
        let (x1, y1) = self.dev(self.map.worg.0 + K, self.map.worg.1 + K);
        let kx = b.vext.0 as f64 / if b.wext.0 == 0 { 1.0 } else { b.wext.0 as f64 };
        let ky = b.vext.1 as f64 / if b.wext.1 == 0 { 1.0 } else { b.wext.1 as f64 };
        Map {
            mode: 8,
            worg: self.map.worg,
            wext: (K, K),
            vorg: (
                rnd((self.ax * x0 + self.bx - b.worg.0 as f64) * kx + b.vorg.0 as f64),
                rnd((self.ay * y0 + self.by - b.worg.1 as f64) * ky + b.vorg.1 as f64),
            ),
            vext: (rnd((x1 - x0) * self.ax * kx), rnd((y1 - y0) * self.ay * ky)),
        }
    }

    /// Logical units of the metafile to its device units.
    fn dev(&self, x: i32, y: i32) -> (f64, f64) {
        let m = &self.map;
        let (x, y) = ((x - m.worg.0) as f64, (y - m.worg.1) as f64);
        let (dx, dy) = match m.mode {
            7 | 8 => (x * m.vext.0 as f64 / m.wext.0.max(1) as f64, y * m.vext.1 as f64 / if m.wext.1 == 0 { 1.0 } else { m.wext.1 as f64 }),
            2..=6 => {
                // Millimetres per unit: LOMETRIC, HIMETRIC, LOENGLISH,
                // HIENGLISH, TWIPS; y goes up.
                let k = [0.1, 0.01, 0.254, 0.0254, 25.4 / 1440.0][(m.mode - 2) as usize];
                (x * k * self.ppmm.0, -y * k * self.ppmm.1)
            }
            _ => (x, y),
        };
        (dx + m.vorg.0 as f64, dy + m.vorg.1 as f64)
    }

    fn pt(&self, x: i32, y: i32) -> (i32, i32) {
        if self.live {
            return (x, y);
        }
        let (dx, dy) = self.dev(x, y);
        (rnd(self.ax * dx + self.bx), rnd(self.ay * dy + self.by))
    }

    /// A device-unit point of the metafile (regions).
    fn pt_dev(&self, x: i32, y: i32) -> (i32, i32) {
        (rnd(self.ax * x as f64 + self.bx), rnd(self.ay * y as f64 + self.by))
    }

    /// A length along x (or y) in logical units, scaled.
    fn len(&self, v: i32, along_y: bool) -> i32 {
        if self.live {
            return v.abs();
        }
        let (x1, y1) = self.dev(v, v);
        let (x0, y0) = self.dev(0, 0);
        let d = if along_y { (y1 - y0) * self.ay } else { (x1 - x0) * self.ax };
        rnd(if d < 0.0 { -d } else { d })
    }

    fn rect(&self, b: &[u8], o: usize) -> [i32; 4] {
        let (l, t) = self.pt(rdi(b, o), rdi(b, o + 4));
        let (r, bb) = self.pt(rdi(b, o + 8), rdi(b, o + 12));
        [l, t, r, bb]
    }

    fn obj(&self, ih: u32) -> u32 {
        if ih & 0x8000_0000 != 0 {
            return (gdi32::GetStockObject((ih & 0x7fff_ffff) as i32)) as u32;
        }
        self.objs.get(ih as usize).copied().unwrap_or(0)
    }

    fn set_obj(&mut self, ih: u32, h: u32) {
        let i = ih as usize;
        if i >= 0x10000 {
            return;
        }
        if self.objs.len() <= i {
            self.objs.resize(i + 1, 0);
        }
        self.objs[i] = h;
    }

    fn points(&self, rec: &[u8], o: usize, n: usize, short: bool) -> Vec<i32> {
        let mut v = Vec::with_capacity(2 * n);
        for i in 0..n {
            let (x, y) = if short {
                (rd16(rec, o + 4 * i) as i32, rd16(rec, o + 4 * i + 2) as i32)
            } else {
                (rdi(rec, o + 8 * i), rdi(rec, o + 8 * i + 4))
            };
            let (x, y) = self.pt(x, y);
            v.push(x);
            v.push(y);
        }
        v
    }

    fn record(&mut self, ty: u32, rec: &[u8]) {
        let t = self.target;
        // The body starts at 8.
        let a = |i: usize| rdi(rec, 8 + 4 * i);
        match ty {
            EMR_SETBKCOLOR => {
                gdi32::SetBkColor(t, a(0) as u32);
            }
            EMR_SETTEXTCOLOR => {
                gdi32::SetTextColor(t, a(0) as u32);
            }
            EMR_SETBKMODE => {
                gdi32::SetBkMode(t, a(0) as u32);
            }
            EMR_SETROP2 => {
                gdi32::SetROP2(t, a(0) as u32);
            }
            EMR_SETTEXTALIGN => {
                gdi32::SetTextAlign(t, a(0) as u32);
            }
            EMR_SETSTRETCHBLTMODE => {
                gdi32::SetStretchBltMode(t, a(0) as u32);
            }
            EMR_SETPOLYFILLMODE => {
                gdi32::SetPolyFillMode(t, a(0) as u32);
            }
            EMR_SETMAPMODE => self.map.mode = a(0),
            EMR_SETWINDOWORGEX => self.map.worg = (a(0), a(1)),
            EMR_SETWINDOWEXTEX => self.map.wext = (a(0), a(1)),
            EMR_SETVIEWPORTORGEX => self.map.vorg = (a(0), a(1)),
            EMR_SETVIEWPORTEXTEX => self.map.vext = (a(0), a(1)),
            EMR_SAVEDC => {
                gdi32::SaveDC(t);
                self.stack.push(self.map);
            }
            EMR_RESTOREDC => {
                let n = a(0);
                gdi32::RestoreDC(t, n);
                let k = if n < 0 { (-n) as usize } else { self.stack.len().saturating_sub(n as usize - 1) };
                for _ in 0..k {
                    if let Some(m) = self.stack.pop() {
                        self.map = m;
                    }
                }
            }
            EMR_MOVETOEX => {
                let (x, y) = self.pt(a(0), a(1));
                gdi32::MoveToEx(t, x, y, 0);
            }
            EMR_LINETO => {
                let (x, y) = self.pt(a(0), a(1));
                gdi32::LineTo(t, x, y);
            }
            EMR_SETPIXELV => {
                let (x, y) = self.pt(a(0), a(1));
                gdi32::SetPixelV(t, x, y, a(2) as u32);
            }
            EMR_RECTANGLE | EMR_ELLIPSE => {
                let r = self.rect(rec, 8);
                if ty == EMR_RECTANGLE {
                    gdi32::Rectangle(t, r[0], r[1], r[2], r[3]);
                } else {
                    gdi32::Ellipse(t, r[0], r[1], r[2], r[3]);
                }
            }
            EMR_ROUNDRECT => {
                let r = self.rect(rec, 8);
                gdi32::RoundRect(t, r[0], r[1], r[2], r[3], self.len(a(4), false), self.len(a(5), true));
            }
            EMR_ARC | EMR_CHORD | EMR_PIE => {
                let r = self.rect(rec, 8);
                let (x1, y1) = self.pt(a(4), a(5));
                let (x2, y2) = self.pt(a(6), a(7));
                let f = match ty {
                    EMR_ARC => gdi32::Arc,
                    EMR_CHORD => gdi32::Chord,
                    _ => gdi32::Pie,
                };
                f(t, r[0], r[1], r[2], r[3], x1, y1, x2, y2);
            }
            EMR_POLYGON | EMR_POLYLINE | EMR_POLYBEZIER | EMR_POLYLINETO | EMR_POLYBEZIERTO | EMR_POLYGON16 | EMR_POLYLINE16 | EMR_POLYBEZIER16 | EMR_POLYLINETO16 | EMR_POLYBEZIERTO16 => {
                let short = ty >= EMR_POLYBEZIER16;
                let n = rd(rec, 24) as usize;
                if 28 + n * if short { 4 } else { 8 } > rec.len() {
                    return;
                }
                let p = self.points(rec, 28, n, short);
                let pp = p.as_ptr() as usize;
                match ty {
                    EMR_POLYGON | EMR_POLYGON16 => {
                        gdi32::Polygon(t, pp, n as i32);
                    }
                    EMR_POLYLINE | EMR_POLYLINE16 => {
                        gdi32::Polyline(t, pp, n as i32);
                    }
                    EMR_POLYBEZIER | EMR_POLYBEZIER16 => {
                        gdi32::PolyBezier(t, pp, n as u32);
                    }
                    EMR_POLYLINETO | EMR_POLYLINETO16 => {
                        gdi32::PolylineTo(t, pp, n as u32);
                    }
                    _ => {
                        // PolyBezierTo: the curve's points as a polyline.
                        gdi32::PolylineTo(t, pp, n as u32);
                    }
                }
            }
            EMR_POLYPOLYGON | EMR_POLYPOLYLINE | EMR_POLYPOLYGON16 | EMR_POLYPOLYLINE16 => {
                let short = ty >= EMR_POLYPOLYLINE16;
                let (np, n) = (rd(rec, 24) as usize, rd(rec, 28) as usize);
                let off = 32 + 4 * np;
                if np > 0x10000 || off + n * if short { 4 } else { 8 } > rec.len() {
                    return;
                }
                let counts: Vec<u32> = (0..np).map(|i| rd(rec, 32 + 4 * i)).collect();
                let p = self.points(rec, off, n, short);
                if ty == EMR_POLYPOLYGON || ty == EMR_POLYPOLYGON16 {
                    gdi32::PolyPolygon(t, p.as_ptr() as usize, counts.as_ptr() as usize, np as i32);
                } else {
                    gdi32::PolyPolyline(t, p.as_ptr() as usize, counts.as_ptr() as usize, np as u32);
                }
            }
            EMR_SELECTOBJECT => {
                let h = self.obj(a(0) as u32);
                if h != 0 {
                    gdi32::SelectObject(t, h);
                }
            }
            EMR_DELETEOBJECT => {
                let ih = a(0) as u32;
                let h = self.obj(ih);
                if h != 0 {
                    gdi32::DeleteObject(h);
                }
                self.set_obj(ih, 0);
            }
            EMR_CREATEPEN => {
                let w = self.len(a(2), false);
                let h = gdi32::CreatePen(a(1), w, a(4) as u32);
                self.set_obj(a(0) as u32, h as u32);
            }
            EMR_EXTCREATEPEN => {
                // ihPen, offBmi, cbBmi, offBits, cbBits, then EXTLOGPEN:
                // style, width, brush style, colour, hatch, entries.
                let w = self.len(a(6), false);
                let style = a(5) & 0xf;
                let h = gdi32::CreatePen(if a(7) == 1 { 5 } else { style }, w, a(8) as u32);
                self.set_obj(a(0) as u32, h as u32);
            }
            EMR_CREATEBRUSHINDIRECT => {
                let lb = [a(1), a(2), a(3)];
                let h = gdi32::CreateBrushIndirect(lb.as_ptr() as usize);
                self.set_obj(a(0) as u32, h as u32);
            }
            EMR_CREATEDIBPATTERNBRUSHPT => {
                // ihBrush, iUsage, offBmi, cbBmi, offBits, cbBits: a packed
                // DIB made of the two.
                let (off_bmi, cb_bmi, off_bits, cb_bits) = (a(2) as usize, a(3) as usize, a(4) as usize, a(5) as usize);
                let mut packed = Vec::new();
                if let (Some(m), Some(b)) = (rec.get(off_bmi..off_bmi + cb_bmi), rec.get(off_bits..off_bits + cb_bits)) {
                    packed.extend_from_slice(m);
                    packed.extend_from_slice(b);
                }
                let h = if packed.is_empty() { gdi32::CreateSolidBrush(0x808080) } else { gdi32::CreateDIBPatternBrushPt(packed.as_ptr(), a(1) as u32) };
                self.set_obj(a(0) as u32, h as u32);
            }
            EMR_EXTCREATEFONTINDIRECTW => {
                let mut lf = [0u8; 92];
                let n = rec.len().saturating_sub(12).min(92);
                lf[..n].copy_from_slice(&rec[12..12 + n]);
                let h0 = i32::from_le_bytes([lf[0], lf[1], lf[2], lf[3]]);
                let w0 = i32::from_le_bytes([lf[4], lf[5], lf[6], lf[7]]);
                let h1 = self.len(h0.abs(), true).max(1) * if h0 < 0 { -1 } else { 1 };
                let w1 = if w0 == 0 { 0 } else { self.len(w0.abs(), false).max(1) };
                lf[0..4].copy_from_slice(&h1.to_le_bytes());
                lf[4..8].copy_from_slice(&w1.to_le_bytes());
                let h = gdi32::CreateFontIndirectW(lf.as_ptr() as usize);
                self.set_obj(a(0) as u32, h as u32);
            }
            EMR_EXTTEXTOUTW | EMR_EXTTEXTOUTA => {
                // bounds, iGraphicsMode, exScale, eyScale, then EMRTEXT.
                let o = 36;
                let (x, y) = self.pt(rdi(rec, o), rdi(rec, o + 4));
                let n = rd(rec, o + 8) as usize;
                let off = rd(rec, o + 12) as usize;
                let opts = rd(rec, o + 16);
                let rc = self.rect(rec, o + 20);
                let wide = ty == EMR_EXTTEXTOUTW;
                let bytes = n * if wide { 2 } else { 1 };
                let Some(s) = rec.get(off..off + bytes) else { return };
                let rp = if opts & 6 != 0 { rc.as_ptr() as usize } else { 0 };
                if wide {
                    let w: Vec<u16> = s.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                    gdi32::ExtTextOutW(t, x, y, opts, rp, w.as_ptr() as usize, n as u32, 0);
                } else {
                    gdi32::ExtTextOutA(t, x, y, opts, rp, s.as_ptr() as usize, n as u32, 0);
                }
            }
            EMR_BITBLT | EMR_STRETCHBLT => {
                // bounds, x, y, cx, cy, rop, xSrc, ySrc, xform (6), bk,
                // usage, offBmi, cbBmi, offBits, cbBits (, cxSrc, cySrc).
                let (x0, y0) = self.pt(a(4), a(5));
                let (x1, y1) = self.pt(a(4) + a(6), a(5) + a(7));
                let rop = a(8) as u32;
                let (usage, off_bmi, cb_bmi, off_bits) = (a(18) as u32, a(19) as usize, a(20) as usize, a(21) as usize);
                if cb_bmi == 0 {
                    gdi32::PatBlt(t, x0, y0, x1 - x0, y1 - y0, rop);
                    return;
                }
                let (sw, sh) = if ty == EMR_STRETCHBLT { (a(23), a(24)) } else { (a(6), a(7)) };
                let (Some(bmi), Some(bits)) = (rec.get(off_bmi..), rec.get(off_bits..)) else { return };
                gdi32::StretchDIBits(t, x0, y0, x1 - x0, y1 - y0, a(9), dib_src_y(bmi, a(10), sh), sw, sh, bits.as_ptr(), bmi.as_ptr(), usage, rop);
            }
            EMR_STRETCHDIBITS => {
                // bounds, x, y, xSrc, ySrc, cxSrc, cySrc, offBmi, cbBmi,
                // offBits, cbBits, usage, rop, cxDest, cyDest.
                let (x0, y0) = self.pt(a(4), a(5));
                let (x1, y1) = self.pt(a(4) + a(16), a(5) + a(17));
                let (off_bmi, cb_bmi, off_bits) = (a(10) as usize, a(11) as usize, a(12) as usize);
                if cb_bmi == 0 {
                    return;
                }
                let (Some(bmi), Some(bits)) = (rec.get(off_bmi..), rec.get(off_bits..)) else { return };
                gdi32::StretchDIBits(t, x0, y0, x1 - x0, y1 - y0, a(6), a(7), a(8), a(9), bits.as_ptr(), bmi.as_ptr(), a(14) as u32, a(15) as u32);
            }
            EMR_SETDIBITSTODEVICE => {
                // bounds, x, y, xSrc, ySrc, cxSrc, cySrc, offBmi, cbBmi,
                // offBits, cbBits, usage, iStartScan, cScans.
                let (x0, y0) = self.pt(a(4), a(5));
                let (x1, y1) = self.pt(a(4) + a(8), a(5) + a(9));
                let (off_bmi, cb_bmi, off_bits) = (a(10) as usize, a(11) as usize, a(12) as usize);
                if cb_bmi == 0 {
                    return;
                }
                let (Some(bmi), Some(bits)) = (rec.get(off_bmi..), rec.get(off_bits..)) else { return };
                gdi32::StretchDIBits(t, x0, y0, x1 - x0, y1 - y0, a(6), a(7), a(8), a(9), bits.as_ptr(), bmi.as_ptr(), a(14) as u32, 0x00cc_0020);
            }
            EMR_INTERSECTCLIPRECT | EMR_EXCLUDECLIPRECT => {
                let r = self.rect(rec, 8);
                let (l, tp, rr, b) = (r[0].min(r[2]), r[1].min(r[3]), r[0].max(r[2]), r[1].max(r[3]));
                if ty == EMR_INTERSECTCLIPRECT {
                    gdi32::IntersectClipRect(t, l, tp, rr, b);
                } else {
                    gdi32::ExcludeClipRect(t, l, tp, rr, b);
                }
            }
            EMR_EXTSELECTCLIPRGN => {
                let (cb, mode) = (a(0) as usize, a(1));
                if cb == 0 {
                    // Back to the clipping the target had: it keeps it
                    // (a reset would take the selected objects too).
                    let _ = mode;
                    return;
                }
                let n = rd(rec, 16 + 8) as usize;
                let mut rgn = 0;
                for i in 0..n.min(4096) {
                    let o = 16 + 32 + 16 * i;
                    let (l, tp) = self.pt_dev(rdi(rec, o), rdi(rec, o + 4));
                    let (r, b) = self.pt_dev(rdi(rec, o + 8), rdi(rec, o + 12));
                    let mut p = [l, tp, r, b];
                    gdi32::LPtoDP(t, p.as_mut_ptr() as usize, 2);
                    let one = gdi32::CreateRectRgn(p[0].min(p[2]), p[1].min(p[3]), p[0].max(p[2]), p[1].max(p[3]));
                    if rgn == 0 {
                        rgn = one;
                    } else {
                        gdi32::CombineRgn(rgn as u32, rgn as u32, one as u32, 2);
                        gdi32::DeleteObject(one as u32);
                    }
                }
                if rgn != 0 {
                    gdi32::ExtSelectClipRgn(t, rgn as u32, if mode == 5 { 1 } else { mode });
                    gdi32::DeleteObject(rgn as u32);
                }
            }
            EMR_BEGINPATH => {
                crate::gdi2::BeginPath(t);
            }
            EMR_ENDPATH => {
                crate::gdi2::EndPath(t);
            }
            EMR_CLOSEFIGURE => {
                crate::gdi2::CloseFigure(t);
            }
            EMR_FILLPATH => {
                crate::gdi2::FillPath(t);
            }
            EMR_STROKEANDFILLPATH => {
                crate::gdi2::StrokeAndFillPath(t);
            }
            EMR_STROKEPATH => {
                crate::gdi2::StrokePath(t);
            }
            EMR_SELECTCLIPPATH => {
                crate::gdi2::SelectClipPath(t, a(0));
            }
            _ => {}
        }
    }
}

/// StretchDIBits counts a bottom-up DIB's source y from the bottom, as
/// the EMF's BitBlt records count it from the top.
pub fn dib_src_y(bmi: &[u8], ys: i32, sh: i32) -> i32 {
    let h = rdi(bmi, 8);
    if rd(bmi, 0) >= 40 && h > 0 { h - ys - sh } else { ys }
}

/// A player of the metafile `b` onto `hdc`, its frame mapped onto the
/// rectangle `r` (None: nothing to draw).
fn new_play(hdc: u32, b: &[u8], r: [i32; 4]) -> Option<Play> {
    if !valid(b) {
        return None;
    }
    let frame = [rdi(b, 24), rdi(b, 28), rdi(b, 32), rdi(b, 36)];
    let dev = (rdi(b, 72).max(1) as f64, rdi(b, 76).max(1) as f64);
    let mm = (rdi(b, 80).max(1) as f64, rdi(b, 84).max(1) as f64);
    let ppmm = (dev.0 / mm.0, dev.1 / mm.1);
    // The frame in the metafile's device units.
    let (mut fl, mut ft) = (frame[0] as f64 * ppmm.0 / 100.0, frame[1] as f64 * ppmm.1 / 100.0);
    let (mut fr, mut fb) = (frame[2] as f64 * ppmm.0 / 100.0, frame[3] as f64 * ppmm.1 / 100.0);
    if fr - fl < 0.5 || fb - ft < 0.5 {
        // No frame: the bounds.
        (fl, ft, fr, fb) = (rdi(b, 8) as f64, rdi(b, 12) as f64, rdi(b, 16) as f64 + 1.0, rdi(b, 20) as f64 + 1.0);
    }
    if fr - fl < 0.5 || fb - ft < 0.5 {
        return None;
    }
    let ax = (r[2] - r[0]) as f64 / (fr - fl);
    let ay = (r[3] - r[1]) as f64 / (fb - ft);
    Some(Play {
        target: hdc,
        ax,
        bx: r[0] as f64 - fl * ax,
        ay,
        by: r[1] as f64 - ft * ay,
        map: Map { mode: 1, worg: (0, 0), wext: (1, 1), vorg: (0, 0), vext: (1, 1) },
        stack: Vec::new(),
        ppmm,
        objs: Vec::new(),
        base: mapping_of(hdc),
        live: false,
    })
}

/// A player with no scaling (a record played on its own).
fn plain_play(hdc: u32) -> Play {
    Play {
        target: hdc,
        ax: 1.0,
        bx: 0.0,
        ay: 1.0,
        by: 0.0,
        map: Map { mode: 1, worg: (0, 0), wext: (1, 1), vorg: (0, 0), vext: (1, 1) },
        stack: Vec::new(),
        ppmm: (96.0 / 25.4, 96.0 / 25.4),
        objs: Vec::new(),
        base: mapping_of(hdc),
        live: false,
    }
}

/// The DC set up as a metafile starts (as on a new DC); the level to
/// restore.
fn start_play(hdc: u32) -> i32 {
    let level = gdi32::SaveDC(hdc);
    gdi32::SelectObject(hdc, gdi32::GetStockObject(0) as u32); // WHITE_BRUSH
    gdi32::SelectObject(hdc, gdi32::GetStockObject(7) as u32); // BLACK_PEN
    gdi32::SetTextAlign(hdc, 0);
    gdi32::SaveDC(hdc);
    level
}

/// The DC back as it was, the objects the metafile made deleted (not
/// slot 0: the metafile itself).
fn end_play(hdc: u32, level: i32, objs: &[u32]) {
    gdi32::RestoreDC(hdc, level);
    for &h in objs.iter().skip(1) {
        if h != 0 {
            gdi32::DeleteObject(h);
        }
    }
}

/// The records of `b`: (type, bytes), the header and EOF too.
fn records(b: &[u8]) -> Vec<(u32, core::ops::Range<usize>)> {
    let mut out = Vec::new();
    let mut o = 0;
    let end = (rd(b, 48) as usize).min(b.len());
    while o + 8 <= end {
        let (ty, size) = (rd(b, o), rd(b, o + 4) as usize);
        if size < 8 || o + size > end {
            break;
        }
        out.push((ty, o..o + size));
        o += size;
        if ty == EMR_EOF {
            break;
        }
    }
    out
}

/// PlayEnhMetaFile(hdc, hemf, rect).
fn play(hdc: u32, b: &[u8], r: [i32; 4]) -> i32 {
    if !valid(b) {
        return 0;
    }
    let Some(mut p) = new_play(hdc, b, r) else { return 1 };
    let level = start_play(hdc);
    for (ty, at) in records(b) {
        if ty != EMR_HEADER && ty != EMR_EOF {
            p.record(ty, &b[at]);
        }
    }
    end_play(hdc, level, &p.objs);
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PlayEnhMetaFile(hdc: u32, h: u32, r: usize) -> i32 {
    if crate::tracing() {
        crate::trace(format_args!("W32 PlayEnhMetaFile {hdc:#x}"));
    }
    let Some(b) = bytes(h) else { return 0 };
    let Some(r) = crate::read_rect(r) else { return 0 };
    // A copy: what plays may make or delete metafiles.
    let b = b.clone();
    play(hdc, &b, r)
}

/// The players of EnumEnhMetaFile calls under way (innermost last).
static PLAYS: Global<Vec<Play>> = Global::new(Vec::new());

/// EnumEnhMetaFile(hdc, hemf, proc, data, rect): proc(hdc, HANDLETABLE,
/// ENHMETARECORD, nHandles, data) for each record, header to EOF, until
/// it returns 0; PlayEnhMetaFileRecord in it plays one onto hdc (the
/// frame on `rect`). The table's first entry is the metafile.
#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumEnhMetaFile(hdc: u32, h: u32, f: usize, lp: usize, r: usize) -> i32 {
    if crate::tracing() {
        crate::trace(format_args!("W32 EnumEnhMetaFile {hdc:#x}"));
    }
    let Some(b) = bytes(h) else { return 0 };
    if f == 0 {
        return 0;
    }
    let b = b.clone();
    let n = (rd16(&b, 56) as u16).max(1) as usize;
    let play = if hdc != 0 { crate::read_rect(r).and_then(|r| new_play(hdc, &b, r)) } else { None };
    let mut play = play.unwrap_or_else(|| plain_play(hdc));
    play.objs = alloc::vec![0; n];
    play.objs[0] = h;
    let level = if hdc != 0 { start_play(hdc) } else { 0 };
    if hdc != 0 && play.ax != 0.0 && play.ay != 0.0 {
        play.live = true;
        set_mapping(hdc, play.scaled());
    }
    PLAYS.get().push(play);
    let mut ret = 1;
    for (_, at) in records(&b) {
        let Some(p) = PLAYS.get().last_mut() else { break };
        if p.objs.len() < n {
            p.objs.resize(n, 0);
        }
        let table: Vec<usize> = p.objs.iter().map(|&h| crate::handle(h)).collect();
        if crate::call4_5(f, crate::handle(hdc), table.as_ptr() as usize, b[at].as_ptr() as usize, n as usize, lp) == 0 {
            ret = 0;
            break;
        }
    }
    let p = PLAYS.get().pop();
    if hdc != 0 {
        end_play(hdc, level, p.as_ref().map_or(&[][..], |p| &p.objs));
    }
    ret
}

/// PlayEnhMetaFileRecord(hdc, HANDLETABLE, record, nHandles): one record
/// onto hdc, in the EnumEnhMetaFile under way there (else unscaled, its
/// objects in the table).
#[unsafe(no_mangle)]
pub extern "stdcall" fn PlayEnhMetaFileRecord(hdc: u32, ht: *mut usize, rec: *const u8, n: u32) -> i32 {
    if rec.is_null() {
        return 0;
    }
    let size = unsafe { (rec.add(4) as *const u32).read_unaligned() } as usize;
    let ty = unsafe { (rec as *const u32).read_unaligned() };
    if size < 8 {
        return 0;
    }
    let data = unsafe { core::slice::from_raw_parts(rec, size) }.to_vec();
    if ty == EMR_HEADER || ty == EMR_EOF {
        return 1;
    }
    if let Some(p) = PLAYS.get().iter_mut().rev().find(|p| p.target == hdc) {
        p.step(ty, &data);
        return 1;
    }
    let mut p = plain_play(hdc);
    if !ht.is_null() {
        p.objs = (0..n as usize).map(|i| unsafe { *ht.add(i) } as u32).collect();
    }
    p.record(ty, &data);
    if !ht.is_null() {
        for (i, &h) in p.objs.iter().take(n as usize).enumerate() {
            unsafe { *ht.add(i) = crate::handle(h) };
        }
    }
    1
}

/// GetEnhMetaFilePixelFormat: the metafiles made here have none (0).
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetEnhMetaFilePixelFormat(h: u32, _cb: u32, _p: usize) -> u32 {
    if bytes(h).is_some() { 0 } else { 0xffff_ffff }
}

/// GetDeviceCaps of a metafile DC: its reference device's size and
/// resolution.
pub fn caps(hdc: u16, i: i32) -> Option<i32> {
    let r = rec(hdc)?;
    match i {
        4 => Some(r.mm.0),
        6 => Some(r.mm.1),
        8 => Some(r.dev.0),
        10 => Some(r.dev.1),
        88 => Some(r.dpi.0),
        90 => Some(r.dpi.1),
        110 => Some(r.dev.0),
        111 => Some(r.dev.1),
        112 | 113 => Some(0),
        2 => Some(1),
        _ => None,
    }
}
