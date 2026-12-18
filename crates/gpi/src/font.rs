//! Fonts. The built-in font is unscii-16 (8x16, public domain) laid out
//! in code page 850, the system's default; OS/2 image fonts (the RT_FONT
//! resources of .FON files) load with `Font::from_os2`; outline fonts
//! (TrueType, `ttf.rs`; Type 1, `type1.rs`) are rendered at a size with
//! `Font::from_outline`, anti-aliased: each glyph a coverage map.
//! PMWIN installs the system font (`set_system`); until then it is
//! unscii.

use alloc::boxed::Box;
use alloc::vec::Vec;

/// Records of 20 bytes: Unicode code point (u32 LE) and 16 rows.
static UNSCII: &[u8] = include_bytes!("../../../kernel/assets/unscii-16.bin");

const CP850_HIGH: &str = "ÇüéâäàåçêëèïîìÄÅÉæÆôöòûùÿÖÜø£Ø×ƒáíóúñÑªº¿®¬½¼¡«»░▒▓│┤ÁÂÀ©╣║╗╝¢¥┐\
└┴┬├─┼ãÃ╚╔╩╦╠═╬¤ðÐÊËÈıÍÎÏ┘┌█▄¦Ì▀ÓßÔÒõÕµþÞÚÛÙýÝ¯´\u{ad}±‗¾¶§÷¸°¨·¹³²■\u{a0}";

/// A bitmap font: the built-in monospaced one, or a loaded image font
/// with a glyph and width per character.
pub struct Font {
    pub name: &'static str,
    /// Character width (the average for a proportional font).
    pub width: i32,
    pub height: i32,
    /// Pixels below the baseline.
    pub descender: i32,
    glyphs: [[u8; 16]; 256],
    loaded: Option<Vec<Glyph>>,
    /// An outline font's glyphs at this size (coverage maps).
    rendered: Option<Box<[core::cell::UnsafeCell<crate::ttf::Rendered>]>>,
    /// The characters drawn by `with_char` so far (code page 850 lacks
    /// them), in order; touched only with PM's lock held.
    extra: core::cell::UnsafeCell<Vec<(char, &'static crate::ttf::Rendered)>>,
    /// The outlines it was rendered from (other sizes come from them).
    pub source: Option<&'static Source>,
    /// Pels to the em (for outline fonts, the size it was made at).
    pub em: i32,
}

unsafe impl Sync for Font {}
unsafe impl Send for Font {}

/// What an outline font file offers: TrueType or Type 1.
pub trait Outlines: Sync {
    /// Pels per font unit for an em of `px` pels.
    fn scale_for(&self, px: f64) -> f64;
    /// A character's glyph at `scale`, emboldened by `bold` pels.
    fn render(&self, ch: char, scale: f64, bold: f64) -> crate::ttf::Rendered;
    /// (ascender, descender, average width) in font units.
    fn metrics(&self) -> (i32, i32, i32);
    /// A character's outline (font units, y up) and advance in units,
    /// for devices that draw outlines themselves (PostScript).
    fn outline(&self, ch: char) -> (crate::ttf::Outline, f64);
    /// The face's design metrics, for programs that lay text out
    /// themselves (Windows' OUTLINETEXTMETRIC).
    fn design(&self) -> Design;
    /// Kerning pairs (first, second, adjustment in font units); a Type 1
    /// font's are in its metrics files, not here.
    fn kerning(&self) -> Vec<(char, char, i32)> {
        Vec::new()
    }
    /// A character's glyph index (0: the font lacks it): TrueType's, or
    /// a Type 1 font's glyph in name order, from 1.
    fn glyph(&self, ch: char) -> u16;
    /// A glyph's outline and advance (font units) by index.
    fn glyph_outline(&self, g: u16) -> (crate::ttf::Outline, f64);
}

/// An outline face's design metrics in font units (y up; descenders and
/// the underline's position negative), from TrueType's head, hhea, OS/2
/// and post tables, or a Type 1 font's FontInfo and glyphs.
#[derive(Clone, Debug, Default)]
pub struct Design {
    pub units: f64,
    /// Typographic ascender, descender and line gap.
    pub ascender: i32,
    pub descender: i32,
    pub line_gap: i32,
    /// hhea's (the Mac's) ascender, descender and line gap.
    pub hhea: (i32, i32, i32),
    pub x_height: i32,
    pub cap_height: i32,
    /// The bounding box of all glyphs (x min, y min, x max, y max).
    pub bbox: (i32, i32, i32, i32),
    /// The caret's slope (rise, run) and the italic angle in degrees
    /// (negative leaning right).
    pub slope: (i32, i32),
    pub italic_angle: f64,
    pub underline: (i32, i32),
    /// The strikeout's thickness and position.
    pub strikeout: (i32, i32),
    /// Subscript and superscript sizes and offsets (x, y).
    pub sub_size: (i32, i32),
    pub sub_offset: (i32, i32),
    pub sup_size: (i32, i32),
    pub sup_offset: (i32, i32),
    pub panose: [u8; 10],
    pub fs_type: u16,
    pub fs_selection: u16,
    pub min_ppem: u16,
    pub fixed: bool,
    pub full_name: Vec<u8>,
}

impl Outlines for crate::ttf::Ttf {
    fn scale_for(&self, px: f64) -> f64 {
        crate::ttf::Ttf::scale_for(self, px)
    }
    fn render(&self, ch: char, scale: f64, bold: f64) -> crate::ttf::Rendered {
        crate::ttf::Ttf::render(self, ch, scale, bold)
    }
    fn metrics(&self) -> (i32, i32, i32) {
        (self.ascender, self.descender, self.avg_width)
    }
    fn outline(&self, ch: char) -> (crate::ttf::Outline, f64) {
        let g = self.glyph_index(ch);
        (crate::ttf::Ttf::outline(self, g), self.advance(g) as f64)
    }
    fn design(&self) -> Design {
        crate::ttf::Ttf::design(self)
    }
    fn kerning(&self) -> Vec<(char, char, i32)> {
        crate::ttf::Ttf::kerning(self)
    }
    fn glyph(&self, ch: char) -> u16 {
        self.glyph_index(ch)
    }
    fn glyph_outline(&self, g: u16) -> (crate::ttf::Outline, f64) {
        if g >= self.glyphs {
            return (Vec::new(), 0.0);
        }
        (crate::ttf::Ttf::outline(self, g), self.advance(g) as f64)
    }
}

/// An outline face as fonts are made from it: the outlines, simulated
/// bold (a fraction of the em), and the sizes made so far (shared by the
/// processes that use them; touched only with PM's lock held).
pub struct Source {
    pub name: &'static str,
    pub outlines: &'static dyn Outlines,
    pub bold: f64,
    sizes: core::cell::UnsafeCell<Vec<(i32, &'static Font)>>,
    /// Bytes of coverage the large sizes hold.
    drawn: core::cell::UnsafeCell<usize>,
}

unsafe impl Sync for Source {}

/// At most this many sizes of a face are kept; others are scaled.
const MAX_SIZES: usize = 32;

/// Above this many pels to the em a character is drawn when it is first
/// used (Access lays reports out with fonts of 200 pels and more, all
/// characters of one taking megabytes of the heap PM's processes share).
const LAZY: i32 = 32;

/// The most coverage the large sizes of a face hold; then all of it is
/// dropped, and drawn again as used.
const MAX_DRAWN: usize = 8 << 20;

impl Source {
    pub fn new(name: &'static str, outlines: &'static dyn Outlines, bold: f64) -> Source {
        Source { name, outlines, bold, sizes: core::cell::UnsafeCell::new(Vec::new()), drawn: core::cell::UnsafeCell::new(0) }
    }

    /// The face at an em of `px` pels (made once, then kept).
    pub fn at(&'static self, px: i32) -> Option<&'static Font> {
        if !(4..=400).contains(&px) {
            return None;
        }
        let sizes = unsafe { &mut *self.sizes.get() };
        if let Some(&(_, f)) = sizes.iter().find(|(p, _)| *p == px) {
            return Some(f);
        }
        if sizes.len() >= MAX_SIZES {
            return None;
        }
        let f: &'static Font = Box::leak(Box::new(self.make(px)));
        sizes.push((px, f));
        Some(f)
    }

    fn make(&'static self, px: i32) -> Font {
        let s = self.outlines.scale_for(px as f64);
        let (a, d, w) = self.outlines.metrics();
        let up = |v: i32| crate::math::ceil(v as f64 * s) as i32;
        let bold = self.bold * px as f64;
        let mut f = Font::from_outline(self.name, up(a), up(d), crate::math::round(w as f64 * s + bold), &|c| if px > LAZY { self.measure(c, s, bold) } else { self.outlines.render(c, s, bold) });
        f.source = Some(self);
        f.em = px;
        f
    }

    /// The pen's move for a character at `scale`.
    fn measure(&self, c: char, scale: f64, bold: f64) -> crate::ttf::Rendered {
        let (o, adv) = self.outlines.outline(c);
        crate::ttf::measure(&o, scale, crate::math::floor(adv * scale + bold + 0.5) as i32, bold)
    }

    /// Draw a measured glyph of the size `px`, dropping the others' when
    /// there is too much of them. (PM's lock is held.)
    fn draw(&self, c: char, px: i32, g: &core::cell::UnsafeCell<crate::ttf::Rendered>) {
        let drawn = unsafe { &mut *self.drawn.get() };
        let need = unsafe { ((*g.get()).w * (*g.get()).h) as usize };
        if *drawn + need > MAX_DRAWN {
            for (_, f) in unsafe { &*self.sizes.get() }.iter().filter(|(p, _)| *p > LAZY) {
                for g in f.rendered.iter().flat_map(|v| v.iter()) {
                    unsafe { (*g.get()).cov = Vec::new() };
                }
            }
            *drawn = 0;
        }
        *drawn += need;
        let em = px as f64;
        crate::ttf::draw(&self.outlines.outline(c).0, self.outlines.scale_for(em), self.bold * em, unsafe { &mut *g.get() });
    }
}

/// A loaded font's glyph: its width (also its advance) and rows of
/// `(width + 7) / 8` bytes from the top, bit 7 leftmost.
#[derive(Clone, Default)]
struct Glyph {
    width: i32,
    rows: Vec<u8>,
}

/// What a loaded OS/2 font says about itself (FOCAMETRICS).
#[derive(Clone)]
pub struct Os2FontInfo {
    pub family: Vec<u8>,
    pub face: Vec<u8>,
    /// The FOCAMETRICS fields from usRegistryId on (SHORTs, as stored).
    pub fields: Vec<i16>,
}

fn lookup(c: char) -> Option<[u8; 16]> {
    let n = UNSCII.len() / 20;
    let (mut lo, mut hi) = (0, n);
    while lo < hi {
        let mid = (lo + hi) / 2;
        let rec = &UNSCII[mid * 20..mid * 20 + 20];
        let cp = u32::from_le_bytes([rec[0], rec[1], rec[2], rec[3]]);
        match cp.cmp(&(c as u32)) {
            core::cmp::Ordering::Equal => return rec[4..20].try_into().ok(),
            core::cmp::Ordering::Less => lo = mid + 1,
            core::cmp::Ordering::Greater => hi = mid,
        }
    }
    None
}

/// The graphic characters of code page 850's control positions
/// (0x01-0x1F, as OS/2's fonts have them; Klondike draws its suits with
/// them). BEL to CR draw only for GPI's character strings (`with_control_glyphs`).
const CP850_LOW: &str = "\u{263a}\u{263b}\u{2665}\u{2666}\u{2663}\u{2660}\u{2022}\u{25d8}\u{25cb}\u{25d9}\u{2642}\u{2640}\u{266a}\u{266b}\u{263c}\u{25ba}\u{25c4}\u{2195}\u{203c}\u{b6}\u{a7}\u{25ac}\u{21a8}\u{2191}\u{2193}\u{2192}\u{2190}\u{221f}\u{2194}\u{25b2}\u{25bc}";

pub fn cp850(b: u8) -> char {
    match b {
        0x01..=0x1f => CP850_LOW.chars().nth((b - 1) as usize).unwrap_or(' '),
        0x20..=0x7e => b as char,
        0x7f => '\u{2302}',
        0x80..=0xff => CP850_HIGH.chars().nth((b - 0x80) as usize).unwrap_or('?'),
        _ => ' ',
    }
}

/// Whether BEL..CR (0x07-0x0D) draw their glyphs now. GpiCharString and
/// its kin draw every byte's glyph, as OS/2's GPI and Windows' TextOut do
/// (WinASCII's character tables); PM's own text (controls, WinDrawText)
/// leaves them blank, its strings holding tabs and line ends. Set only
/// with PM's lock held.
static CONTROL_GLYPHS: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

/// `f` with BEL..CR drawn as glyphs.
pub fn with_control_glyphs<T>(f: impl FnOnce() -> T) -> T {
    use core::sync::atomic::Ordering;
    let was = CONTROL_GLYPHS.swap(true, Ordering::Relaxed);
    let r = f();
    CONTROL_GLYPHS.store(was, Ordering::Relaxed);
    r
}

/// The byte `with_char` gives another character, in the top 8 bits, and
/// the character; 0: none.
static CHAR: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

/// `f` with byte `b` standing for the character `ch`, one code page 850
/// lacks, in the outline fonts that have it (the others draw `b`, its
/// nearest). Called only with PM's lock held.
pub fn with_char<T>(b: u8, ch: char, f: impl FnOnce() -> T) -> T {
    use core::sync::atomic::Ordering;
    let was = CHAR.swap((b as u32) << 24 | ch as u32, Ordering::Relaxed);
    let r = f();
    CHAR.store(was, Ordering::Relaxed);
    r
}

/// The code page text is drawn in (0: 850, the fonts' own layout), and
/// the characters of its bytes 0x80-0xFF that differ from 850's (0: the
/// same). Set by PMWIN, with its lock held, to the code page of the
/// thread's message queue (WinSetCp).
static CODEPAGE: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
static CP_HIGH: [core::sync::atomic::AtomicU32; 128] = [const { core::sync::atomic::AtomicU32::new(0) }; 128];

/// Draw text in code page `cp`, given as its table (Unicode of bytes
/// 0-255); None or code page 850: 850.
pub fn set_codepage(cp: u16, table: Option<&[u16; 256]>) {
    use core::sync::atomic::Ordering;
    let cp = if table.is_none() { 850 } else { cp };
    if CODEPAGE.swap(cp as u32, Ordering::Relaxed) == cp as u32 {
        return;
    }
    for (i, e) in CP_HIGH.iter().enumerate() {
        let b = 0x80 + i as u8;
        let c = table.map_or(0, |t| t[b as usize] as u32);
        e.store(if c == cp850(b) as u32 || c == 0xfffd { 0 } else { c }, Ordering::Relaxed);
    }
}

/// The code page text is drawn in.
pub fn codepage() -> u16 {
    match CODEPAGE.load(core::sync::atomic::Ordering::Relaxed) {
        0 => 850,
        cp => cp as u16,
    }
}

/// The character `with_char` has byte `b` stand for now, or the one it
/// is in the code page text is drawn in, when that is not 850's.
pub(crate) fn instead(b: u8) -> Option<char> {
    let v = CHAR.load(core::sync::atomic::Ordering::Relaxed);
    if v != 0 && (v >> 24) as u8 == b {
        return char::from_u32(v & 0xff_ffff);
    }
    if b >= 0x80 {
        let c = CP_HIGH[(b - 0x80) as usize].load(core::sync::atomic::Ordering::Relaxed);
        if c != 0 {
            return char::from_u32(c);
        }
    }
    None
}

/// The character byte `b` draws in a face: code page 850's, or the one
/// `with_char` gives it if the face has that.
pub fn char_of(b: u8, outlines: &dyn Outlines) -> char {
    instead(b).filter(|&c| outlines.glyph(c) != 0).unwrap_or_else(|| cp850(b))
}

/// A control character drawn blank now.
fn blank(b: u8) -> bool {
    (0x07..=0x0d).contains(&b) && !CONTROL_GLYPHS.load(core::sync::atomic::Ordering::Relaxed)
}

impl Font {
    fn build() -> Font {
        let mut glyphs = [[0u8; 16]; 256];
        for (b, g) in glyphs.iter_mut().enumerate() {
            *g = lookup(cp850(b as u8)).or_else(|| lookup('?')).unwrap_or([0; 16]);
        }
        Font { name: "System VIO", width: 8, height: 16, descender: 4, glyphs, loaded: None, rendered: None, extra: Default::default(), source: None, em: 16 }
    }

    /// An OS/2 image font resource (FONTSIGNATURE "OS/2 FONT",
    /// FOCAMETRICS, FONTDEFINITIONHEADER, the character definitions and
    /// the glyphs: per glyph, columns of 8 pels, each `yCellHeight`
    /// bytes from the top).
    pub fn from_os2(b: &[u8]) -> Option<(Font, Os2FontInfo)> {
        let u32_at = |o: usize| b.get(o..o + 4).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]));
        let i16_at = |o: usize| b.get(o..o + 2).map(|x| i16::from_le_bytes([x[0], x[1]]));
        if u32_at(0)? != 0xffff_fffe || b.get(8..17)? != b"OS/2 FONT" {
            return None;
        }
        let m = u32_at(4)? as usize;
        if u32_at(m)? != 1 {
            return None;
        }
        let msize = u32_at(m + 4)? as usize;
        let cstr = |o: usize| -> Option<Vec<u8>> {
            let x = b.get(o..o + 32)?;
            Some(x[..x.iter().position(|&c| c == 0).unwrap_or(32)].to_vec())
        };
        let (family, face) = (cstr(m + 8)?, cstr(m + 40)?);
        let fields: Vec<i16> = (0..46).map(|i| i16_at(m + 72 + 2 * i).unwrap_or(0)).collect();
        let (first, last) = (fields[21].max(0) as usize, fields[22].max(0) as usize);
        let d = m + msize;
        if u32_at(d)? != 2 {
            return None;
        }
        let chardef = i16_at(d + 10)? as u16;
        let cell = i16_at(d + 12)?.max(6) as usize;
        let (cw, ch, inc) = (i16_at(d + 14)? as i32, i16_at(d + 16)? as i32, i16_at(d + 18)? as i32);
        let base = i16_at(d + 26)? as i32;
        if !(1..=256).contains(&ch) {
            return None;
        }
        // The character definitions follow the 28-byte header (ulSize
        // counts them and the glyphs too).
        let defs = d + 28;
        let mut glyphs = alloc::vec![Glyph::default(); 256];
        for i in 0..=last {
            let c = first + i;
            if c > 255 {
                break;
            }
            let o = defs + i * cell;
            let off = u32_at(o)? as usize;
            // FONTDEFCHAR3 has A, B and C spaces; the others the width.
            let w = if chardef & 0x0038 != 0 { i16_at(o + 6)? as i32 } else { i16_at(o + 4)? as i32 };
            let w = if w <= 0 { cw.max(inc) } else { w };
            let stride = ((w + 7) / 8) as usize;
            let mut rows = alloc::vec![0u8; stride * ch as usize];
            for col in 0..stride {
                for r in 0..ch as usize {
                    rows[r * stride + col] = *b.get(off + col * ch as usize + r).unwrap_or(&0);
                }
            }
            glyphs[c] = Glyph { width: w, rows };
        }
        // Characters the font lacks are its default character.
        let def = (first + fields[23].max(0) as usize).min(255);
        let dflt = glyphs[def].clone();
        for g in glyphs.iter_mut().filter(|g| g.width == 0) {
            *g = dflt.clone();
        }
        let avg = if fields[10] > 0 { fields[10] as i32 } else { cw.max(1) };
        let name: &'static str = alloc::boxed::Box::leak(alloc::string::String::from_utf8_lossy(&face).into_owned().into_boxed_str());
        let font = Font { name, width: avg, height: ch, descender: (ch - base).max(0), glyphs: [[0; 16]; 256], loaded: Some(glyphs), rendered: None, extra: Default::default(), source: None, em: ch };
        Some((font, Os2FontInfo { family, face, fields }))
    }

    /// A Windows raster font resource (FNT version 2 or 3, as a .FON
    /// holds them), its glyphs placed by code page 850 as PM draws text:
    /// an ANSI (code page 1252) font's characters where 850 has them,
    /// another character set's as they are. With what it says as OS/2's
    /// FOCAMETRICS would.
    pub fn from_fnt(b: &[u8]) -> Option<(Font, Os2FontInfo)> {
        let u8_at = |o: usize| b.get(o).copied();
        let u16_at = |o: usize| b.get(o..o + 2).map(|x| u16::from_le_bytes([x[0], x[1]]));
        let u32_at = |o: usize| b.get(o..o + 4).map(|x| u32::from_le_bytes([x[0], x[1], x[2], x[3]]));
        let version = u16_at(0)?;
        // dfType: bit 0 a vector font.
        if !(version == 0x200 || version == 0x300) || u16_at(66)? & 1 != 0 {
            return None;
        }
        let (points, vres, hres, ascent) = (u16_at(68)? as i32, u16_at(70)? as i32, u16_at(72)? as i32, u16_at(74)? as i32);
        let (internal, external) = (u16_at(76)? as i32, u16_at(78)? as i32);
        let (italic, underline, strikeout, weight, charset) = (u8_at(80)? != 0, u8_at(81)? != 0, u8_at(82)? != 0, u16_at(83)? as i32, u8_at(85)?);
        let (pix_width, height) = (u16_at(86)? as i32, u16_at(88)? as i32);
        let pitch_family = u8_at(90)?;
        let (avg, max) = (u16_at(91)? as i32, u16_at(93)? as i32);
        let (first, last, default, brk) = (u8_at(95)?, u8_at(96)?, u8_at(97)?, u8_at(98)?);
        let face_at = u32_at(105)? as usize;
        if !(1..=256).contains(&height) || last < first {
            return None;
        }
        let rest = b.get(face_at..)?;
        let face = rest[..rest.iter().position(|&c| c == 0).unwrap_or(rest.len()).min(31)].to_vec();
        // The character table: (width, offset) from 118 (version 2,
        // 16-bit offsets) or 148 (version 3, 32-bit).
        let (table, entry) = if version == 0x200 { (118, 4) } else { (148, 6) };
        let glyph = |c: u8| -> Option<Glyph> {
            if c < first || c > last {
                return None;
            }
            let o = table + entry * (c - first) as usize;
            let w = u16_at(o)? as i32;
            let off = if version == 0x200 { u16_at(o + 2)? as usize } else { u32_at(o + 2)? as usize };
            let stride = ((w + 7) / 8) as usize;
            let mut rows = alloc::vec![0u8; stride * height as usize];
            for col in 0..stride {
                for r in 0..height as usize {
                    rows[r * stride + col] = *b.get(off + col * height as usize + r).unwrap_or(&0);
                }
            }
            Some(Glyph { width: w, rows })
        };
        let dflt = glyph(first.saturating_add(default)).or_else(|| glyph(b'?')).unwrap_or(Glyph { width: avg.max(1), rows: alloc::vec![0; ((avg.max(1) + 7) / 8 * height) as usize] });
        let ansi = charset == 0;
        let glyphs: Vec<Glyph> = (0..=255u8)
            .map(|p| {
                let c = if ansi && p >= 0x80 {
                    let u = cp850(p);
                    (0x80..=0xffu8).find(|&c| crate::fontfile::cp1252(c) == u)
                } else {
                    Some(p)
                };
                c.and_then(glyph).unwrap_or_else(|| dflt.clone())
            })
            .collect();
        let name: &'static str = alloc::boxed::Box::leak(alloc::string::String::from_utf8_lossy(&face).into_owned().into_boxed_str());
        let descender = (height - ascent).max(0);
        let font = Font { name, width: avg.max(1), height, descender, glyphs: [[0; 16]; 256], loaded: Some(glyphs), rendered: None, extra: Default::default(), source: None, em: (height - internal).max(1) };
        // FOCAMETRICS from usRegistryId: code page 850, the heights and
        // widths, the weight and width class, the resolution, the
        // characters (all of 850's), the point size, fixed pitch
        // (FM_TYPE_FIXED) and the selection flags.
        let mut f = alloc::vec![0i16; 46];
        f[1] = 850;
        f[2] = (height - internal) as i16;
        f[3] = ((height - internal) / 2) as i16;
        f[4] = ascent as i16;
        f[5] = descender as i16;
        f[6] = (ascent - internal) as i16;
        f[7] = descender as i16;
        f[8] = internal as i16;
        f[9] = external as i16;
        f[10] = avg as i16;
        f[11] = max.max(avg) as i16;
        f[12] = max.max(avg) as i16;
        f[13] = height as i16;
        f[17] = (weight / 100).clamp(1, 9) as i16;
        f[18] = 5;
        f[19] = hres as i16;
        f[20] = vres as i16;
        f[21] = 0;
        f[22] = 255;
        f[23] = b'?' as i16;
        f[24] = brk.saturating_add(first) as i16;
        f[25] = (points * 10) as i16;
        f[26] = f[25];
        f[27] = f[25];
        f[28] = (pix_width != 0 || pitch_family & 1 == 0) as i16;
        f[30] = italic as i16 | (underline as i16) << 1 | (strikeout as i16) << 4 | ((weight >= 600) as i16) << 5;
        Some((font, Os2FontInfo { family: face.clone(), face, fields: f }))
    }

    /// An outline font at `px` pels to the em: the characters of code
    /// page 850 rendered by `render` (character, scale) at the scale
    /// `scale`; `ascender` and `descender` (positive) in pels give the
    /// cell; `avg` is the average character width in pels.
    pub fn from_outline(name: &'static str, ascender: i32, descender: i32, avg: i32, render: &dyn Fn(char) -> crate::ttf::Rendered) -> Font {
        let mut v = Vec::with_capacity(256);
        for b in 0..=255u8 {
            // (BEL..CR draw blank but for GPI's character strings: `blank`.)
            v.push(if b == 0 { crate::ttf::Rendered::default() } else { render(cp850(b)) });
        }
        Font { name, width: avg.max(1), height: ascender + descender, descender, glyphs: [[0; 16]; 256], loaded: None, rendered: Some(v.into_iter().map(core::cell::UnsafeCell::new).collect()), extra: Default::default(), source: None, em: 0 }
    }

    /// An outline font's glyph for byte `b`.
    fn glyph(&self, b: u8) -> Option<&crate::ttf::Rendered> {
        let g = self.rendered.as_ref()?;
        Some(instead(b).and_then(|c| self.other(c)).unwrap_or_else(|| unsafe { &*g[b as usize].get() }))
    }

    /// A character that has no byte, rendered on first use; None if the
    /// face lacks it.
    fn other(&self, c: char) -> Option<&'static crate::ttf::Rendered> {
        let v = unsafe { &mut *self.extra.get() };
        match v.binary_search_by_key(&c, |e| e.0) {
            Ok(i) => Some(v[i].1),
            Err(i) => {
                let src = self.source.filter(|s| s.outlines.glyph(c) != 0)?;
                let px = self.em as f64;
                let g = src.outlines.render(c, src.outlines.scale_for(px), src.bold * px);
                let g: &'static crate::ttf::Rendered = Box::leak(Box::new(g));
                v.insert(i, (c, g));
                Some(g)
            }
        }
    }

    /// Whether glyphs have partial coverage (draw with `coverage`).
    pub fn smooth(&self) -> bool {
        self.rendered.is_some()
    }

    /// The columns (relative to the pen) a glyph may ink: (first, count).
    pub fn ink(&self, b: u8) -> (i32, i32) {
        match self.glyph(b) {
            Some(g) => (g.left, g.w),
            None => (0, self.char_width(b)),
        }
    }

    /// Coverage 0..=255 of pel (`col`, `r`) of character `b` (`col`
    /// relative to the pen, `r` from the top of the cell).
    pub fn coverage(&self, b: u8, r: i32, col: i32) -> u8 {
        if blank(b) {
            return 0;
        }
        match self.glyph(b) {
            Some(g) => {
                if g.cov.is_empty() && g.w > 0 {
                    if let (Some(s), Some(v)) = (self.source, &self.rendered) {
                        s.draw(cp850(b), self.em, &v[b as usize]);
                    }
                }
                // The glyph's top row in cell rows.
                let x = col - g.left;
                let y = r - (self.height - self.descender - g.top);
                if x < 0 || y < 0 || x >= g.w || y >= g.h {
                    0
                } else {
                    g.cov[(y * g.w + x) as usize]
                }
            }
            None => {
                if self.pixel(b, r, col) {
                    255
                } else {
                    0
                }
            }
        }
    }

    /// Row `r` (0 = top) of the glyph for byte `b`; bit 7 is the leftmost
    /// pixel (the first 8 columns of a loaded font's glyph).
    pub fn row(&self, b: u8, r: usize) -> u8 {
        if blank(b) {
            return 0;
        }
        if self.rendered.is_some() {
            return (0..8).fold(0, |a, c| a | if self.pixel(b, r as i32, c) { 0x80 >> c } else { 0 });
        }
        match &self.loaded {
            Some(g) => g[b as usize].rows.get(r * ((g[b as usize].width + 7) / 8) as usize).copied().unwrap_or(0),
            None => self.builtin_row(b, r),
        }
    }

    /// Width (and advance) of character `b`.
    pub fn char_width(&self, b: u8) -> i32 {
        if let Some(g) = self.glyph(b) {
            return g.advance;
        }
        match &self.loaded {
            Some(g) => g[b as usize].width,
            None => self.width,
        }
    }

    /// Whether pel (`col`, `r`) of character `b`'s glyph is set (0, 0 is
    /// its top left).
    pub fn pixel(&self, b: u8, r: i32, col: i32) -> bool {
        if r < 0 || r >= self.height || blank(b) {
            return false;
        }
        if self.rendered.is_some() {
            return self.coverage(b, r, col) >= 128;
        }
        if col < 0 {
            return false;
        }
        match &self.loaded {
            Some(g) => {
                let g = &g[b as usize];
                let stride = (g.width + 7) / 8;
                col < g.width && g.rows.get((r * stride + col / 8) as usize).is_some_and(|&x| x & (0x80 >> (col % 8)) != 0)
            }
            None => col < 8 && self.builtin_row(b, r as usize) & (0x80 >> col) != 0,
        }
    }

    /// Row `r` of the built-in font's glyph for byte `b`, in the code
    /// page text is drawn in.
    fn builtin_row(&self, b: u8, r: usize) -> u8 {
        if b >= 0x80 {
            if let Some(g) = instead(b).and_then(lookup) {
                return g[r];
            }
        }
        self.glyphs[b as usize][r]
    }

    pub fn text_width(&self, s: &[u8]) -> i32 {
        if self.loaded.is_some() || self.rendered.is_some() {
            s.iter().map(|&b| self.char_width(b)).sum()
        } else {
            self.width * s.len() as i32
        }
    }
}

static mut VIO: Option<Font> = None;
static SYSTEM: core::sync::atomic::AtomicPtr<Font> = core::sync::atomic::AtomicPtr::new(core::ptr::null_mut());

/// The built-in monospaced font, unscii (built on first use; not thread
/// safe on the very first call, which PMGPI makes during
/// initialisation).
pub fn vio() -> &'static Font {
    unsafe {
        let slot = &mut *core::ptr::addr_of_mut!(VIO);
        slot.get_or_insert_with(Font::build)
    }
}

/// The system font: the one installed with `set_system`, else unscii.
pub fn system() -> &'static Font {
    let p = SYSTEM.load(core::sync::atomic::Ordering::Acquire);
    if p.is_null() { vio() } else { unsafe { &*p } }
}

/// Make `f` the system font (fonts already handed out stay valid).
pub fn set_system(f: &'static Font) {
    SYSTEM.store(f as *const Font as *mut Font, core::sync::atomic::Ordering::Release);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An OS/2 font with characters 'A' (10 pels wide, a vertical bar at
    /// column 9) and 'B' (missing: the default), 4 pels high, baseline
    /// 3 pels from the top.
    fn sample() -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&0xffff_fffeu32.to_le_bytes());
        b.extend_from_slice(&20u32.to_le_bytes());
        b.extend_from_slice(b"OS/2 FONT\0\0\0");
        let m = b.len();
        b.extend_from_slice(&1u32.to_le_bytes());
        b.extend_from_slice(&168u32.to_le_bytes());
        let mut name = [0u8; 32];
        name[..4].copy_from_slice(b"Test");
        b.extend_from_slice(&name);
        b.extend_from_slice(&name);
        let mut f = [0i16; 46];
        f[10] = 10; // xAveCharWidth
        f[21] = b'A' as i16; // usFirstChar
        f[22] = 1; // usLastChar (relative)
        f[23] = 0; // usDefaultChar (relative)
        for v in f {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b.resize(m + 168, 0);
        let d = b.len();
        b.extend_from_slice(&2u32.to_le_bytes());
        b.extend_from_slice(&48u32.to_le_bytes());
        for v in [0x47i16, 0x81, 6, 10, 4, 10, 0, 0, 0, 3] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        assert_eq!(b.len(), d + 28);
        let glyph = b.len() + 12;
        b.extend_from_slice(&(glyph as u32).to_le_bytes());
        b.extend_from_slice(&10u16.to_le_bytes());
        b.extend_from_slice(&(glyph as u32).to_le_bytes());
        b.extend_from_slice(&0u16.to_le_bytes());
        // Column bytes 0-7 (empty), then 8-15 (bit 6 = column 9).
        b.extend_from_slice(&[0, 0, 0, 0, 0x40, 0x40, 0x40, 0x40]);
        b
    }

    #[test]
    fn large_sizes_are_drawn_as_used() {
        extern crate std;
        let p = concat!(env!("CARGO_MANIFEST_DIR"), "/../../dist/fonts/LIBSANS.TTF");
        let Ok(data) = std::fs::read(p) else { return };
        let t = crate::ttf::Ttf::parse(Box::leak(data.into_boxed_slice())).expect("parses");
        let t: &'static crate::ttf::Ttf = Box::leak(Box::new(t));
        let s: &'static Source = Box::leak(Box::new(Source::new("Sans", t, 0.0)));
        let drawn = |f: &Font| f.rendered.as_ref().unwrap().iter().filter(|g| unsafe { !(*g.get()).cov.is_empty() }).count();
        let f = s.at(200).unwrap();
        let all = t.render('H', t.scale_for(200.0), 0.0);
        assert_eq!((f.char_width(b'H'), f.ink(b'H')), (all.advance, (all.left, all.w)));
        assert_eq!(drawn(f), 0);
        let y = f.height - f.descender - all.top;
        for k in 0..all.w * all.h {
            assert_eq!(f.coverage(b'H', y + k / all.w, all.left + k % all.w), all.cov[k as usize]);
        }
        assert_eq!(drawn(f), 1);
        // No more than a limit in all.
        for px in (380..400).step_by(2) {
            let f = s.at(px).unwrap();
            for b in b'A'..=b'z' {
                f.coverage(b, 100, 20);
            }
            assert!(unsafe { *s.drawn.get() } <= MAX_DRAWN);
        }
        assert_eq!(f.coverage(b'H', y + all.h / 2, all.left + all.w / 2), all.cov[(all.h / 2 * all.w + all.w / 2) as usize]);
        assert_eq!(s.at(20).map(drawn), Some(s.at(20).unwrap().rendered.as_ref().unwrap().iter().filter(|g| unsafe { (*g.get()).w } > 0).count()));
    }

    #[test]
    fn os2_font() {
        let (f, info) = Font::from_os2(&sample()).expect("parses");
        assert_eq!(info.face, b"Test");
        assert_eq!((f.height, f.descender, f.width), (4, 1, 10));
        assert_eq!(f.char_width(b'A'), 10);
        assert!(f.pixel(b'A', 0, 9) && f.pixel(b'A', 3, 9) && !f.pixel(b'A', 0, 8));
        // 'B' has width 0 in the table: the font's cell width.
        assert_eq!(f.char_width(b'B'), 10);
        assert_eq!(f.text_width(b"AA"), 20);
        assert!(Font::from_os2(b"not a font").is_none());
    }
}

impl core::fmt::Debug for Font {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "Font({} {}x{})", self.name, self.width, self.height)
    }
}
