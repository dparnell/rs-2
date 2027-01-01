//! GDI: device contexts on PM presentation spaces, objects, text and
//! drawing.
//!
//! An HDC is a handle of this table over the HPS of a window (from
//! BeginPaint or GetDC), in RGB mode, with the window's client height to
//! turn Windows' y-down coordinates into PM's. Colours are COLORREFs
//! (0x00BBGGRR); PM's RGB is 0x00RRGGBB.
//!
//! Fonts are PM logical fonts made when a font is selected (local ID 1 of
//! the PS): the stock fixed fonts are rs2's monospaced face, CreateFont
//! maps Windows' faces to rs2's outline faces (Helvetica, Courier, Times
//! New Roman) at the requested size. The built-in controls draw through
//! the functions here too (`fill`, `text_at`, `draw_text_bytes`, ...).

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crate::pm::*;
use crate::Global;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DcKind {
    /// From BeginPaint: EndPaint releases it.
    Paint,
    /// From GetDC: ReleaseDC.
    Window,
    /// A PS PM lent for a moment (an owner-drawn menu item's): released
    /// by PM.
    Borrowed,
    /// From CreateCompatibleDC (or CreateDC/CreateIC of the display): a
    /// PM memory PS on a memory DC (bitmap.rs); DeleteDC.
    Memory,
    /// A printer's (print.rs): DeleteDC.
    Printer,
}

/// A font: the face (0 system, 1 monospaced, 2 sans, 3 serif, 4 the
/// monospaced outline face, 5 one AddFontResource added, drawn by its
/// name), the cell height in pels (0: the face's own), weight, italic,
/// underline.
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Font {
    pub face: u8,
    /// The Windows face it is (`wface`: an index in `FACES`, then the
    /// added faces).
    pub wface: u8,
    pub height: i32,
    pub width: i32,
    pub weight: u16,
    pub italic: bool,
    pub underline: bool,
}

/// The pattern of a brush that is not solid: a hatch style (HS_*), a
/// monochrome 8 x 8 pattern (rows top-down, the high bit leftmost, 1s in
/// the background colour and 0s in the text colour as Windows draws
/// them) or a colour one (64 COLORREFs, rows top-down).
#[derive(Clone, PartialEq)]
pub enum Pat {
    Hatch(u16),
    Mono([u8; 8]),
    Color(Vec<u32>),
}

#[derive(Clone)]
pub enum Obj {
    /// A brush: its colour (a pattern's average), null (BS_NULL), its
    /// pattern and the bitmap or DIB it was made from (GetObject's
    /// lbHatch).
    Brush { color: u32, null: bool, pat: Option<Pat>, src: u16 },
    Pen { style: u16, width: u16, color: u32 },
    Font(Font),
    /// A PM bitmap: width, height, bits per pixel (1: monochrome).
    Bitmap { hbm: u32, w: i32, h: i32, bpp: u16 },
    /// The COLORREFs of a logical palette.
    Palette(Vec<u32>),
    /// A region: non-overlapping rectangles (region.rs).
    Region(Vec<[i32; 4]>),
}

#[derive(Clone, Copy)]
pub struct State {
    pub text: u32,
    pub bk: u32,
    pub bk_mode: u16,
    pub brush: u16,
    pub pen: u16,
    pub font: u16,
    pub pos: (i32, i32),
    pub rop2: u16,
    pub align: u16,
    pub palette: u16,
    pub stretch: u16,
    pub poly_fill: u16,
    /// The mapping mode, window and viewport origins and extents.
    pub map: u16,
    pub worg: (i32, i32),
    pub wext: (i32, i32),
    pub vorg: (i32, i32),
    pub vext: (i32, i32),
}

pub struct Dc {
    pub hdc: u16,
    pub hps: u32,
    pub height: i32,
    pub kind: DcKind,
    pub s: State,
    /// The PM window (0 for a memory DC).
    pub pmwnd: u32,
    /// A memory DC's PM device context, its selected bitmap (0: the
    /// default 1x1 monochrome one) and that default bitmap.
    pub mem: u32,
    pub bitmap: u16,
    pub def_bm: u32,
    /// The font made current in the PS (0: none yet).
    pub applied: u16,
    /// SaveDC's states: the attributes, whether it was clipped and a copy
    /// of its clip region then (0: none), and a memory DC's bitmap.
    pub saved: Vec<(State, bool, u32, u16)>,
    pub clipped: bool,
    /// A CS_OWNDC window's own DC (`own_dc`): there until the window is
    /// destroyed, with what the program selected into it.
    pub own: bool,
    /// While such a window paints, its DC draws on BeginPaint's PS: its
    /// own one, and the font made current in that.
    pub outer: Option<(u32, u16)>,
}

/// The DCs and objects are boxed: the `&'static mut` that `dc` and
/// `obj_mut` hand out stay valid while a DC or object is made meanwhile
/// (a growing vector moved them, and the old reference wrote into freed
/// heap: the Dialog Editor's DdeConnect then crashed in WIN16's heap).
struct Gdi {
    dcs: Vec<alloc::boxed::Box<Dc>>,
    objs: Vec<Option<alloc::boxed::Box<Obj>>>,
    next_dc: u16,
    /// Character widths of each font (by handle).
    widths: BTreeMap<u16, [u16; 256]>,
    /// And of characters beyond the code page.
    extra_widths: BTreeMap<(u16, u16), i32>,
    /// Outline faces' average character widths by PM face, Windows
    /// face, bold and em.
    averages: BTreeMap<(u8, u8, bool, i32), i32>,
    /// Brushes of the system colours (GetSysColor index -> HBRUSH).
    sys_brushes: [u16; 21],
}

static GDI: Global<Gdi> = Global::new(Gdi { dcs: Vec::new(), objs: Vec::new(), next_dc: 0x8002, widths: BTreeMap::new(), extra_widths: BTreeMap::new(), averages: BTreeMap::new(), sys_brushes: [0; 21] });

/// Object handles: 0x0100 + 2 * index; the stock objects come first
/// (GetStockObject(i) is index i).
pub const OBJ_BASE: u16 = 0x0100;
pub const OPAQUE: u16 = 2;
pub const TRANSPARENT: u16 = 1;
pub const SYSTEM_FONT: u16 = OBJ_BASE + 2 * 13;
/// The stock DEFAULT_PALETTE.
pub const STOCK_PALETTE: u16 = OBJ_BASE + 2 * 15;
pub const STOCK: usize = 17;

pub fn sys_font() -> Font {
    Font { face: 0, wface: 0, height: 0, width: 0, weight: 700, italic: false, underline: false }
}

/// A Windows face: its name, the PM face it is drawn with (`Font::face`),
/// LOGFONT's pitch and family, whether it is TrueType (scalable), its
/// character set, and a raster face's cell heights at 96 dpi.
pub struct WFace {
    pub name: &'static [u8],
    pub pm: u8,
    pub family: u8,
    pub tt: bool,
    pub charset: u8,
    pub sizes: &'static [i32],
}

/// The faces Windows 3.1 has and programs ask for, on rs2's own fonts
/// (docs/WIN16.md "Fonts").
pub const FACES: &[WFace] = &[
    WFace { name: b"System", pm: 0, family: 0x22, tt: false, charset: 0, sizes: &[16] },
    WFace { name: b"Fixedsys", pm: 1, family: 0x31, tt: false, charset: 0, sizes: &[15] },
    WFace { name: b"Terminal", pm: 1, family: 0x31, tt: false, charset: 255, sizes: &[12, 15] },
    WFace { name: b"MS Sans Serif", pm: 2, family: 0x22, tt: false, charset: 0, sizes: &[13, 16, 20, 24, 29, 37] },
    WFace { name: b"MS Serif", pm: 3, family: 0x12, tt: false, charset: 0, sizes: &[13, 16, 19, 21, 27, 35] },
    WFace { name: b"Courier", pm: 4, family: 0x31, tt: false, charset: 0, sizes: &[13, 16, 20] },
    WFace { name: b"Arial", pm: 2, family: 0x22, tt: true, charset: 0, sizes: &[] },
    WFace { name: b"Courier New", pm: 4, family: 0x31, tt: true, charset: 0, sizes: &[] },
    WFace { name: b"Times New Roman", pm: 3, family: 0x12, tt: true, charset: 0, sizes: &[] },
    // Symbol faces, drawn with the PM face's graphic characters (see
    // `symbol_glyph`).
    WFace { name: b"Wingdings", pm: 2, family: 0x02, tt: true, charset: 2, sizes: &[] },
    WFace { name: b"Marlett", pm: 2, family: 0x02, tt: true, charset: 2, sizes: &[] },
    // The console faces of every later Windows (Git Bash's window asks for
    // the first, and says so when there is none).
    WFace { name: b"Lucida Console", pm: 4, family: 0x31, tt: true, charset: 0, sizes: &[] },
    WFace { name: b"Consolas", pm: 4, family: 0x31, tt: true, charset: 0, sizes: &[] },
];

/// A raster font's cell: height, ascent, internal leading, average and
/// widest character (TEXTMETRIC's, of Windows' own fonts at 96 dpi).
type Cell = (i32, i32, i32, i32, i32);

const SANS_CELLS: &[Cell] = &[(13, 11, 2, 5, 11), (16, 13, 3, 7, 14), (20, 16, 4, 8, 16), (24, 19, 6, 9, 19), (29, 23, 5, 12, 24), (37, 29, 5, 16, 32)];
const SERIF_CELLS: &[Cell] = &[(13, 11, 2, 5, 11), (16, 13, 3, 6, 14), (19, 15, 3, 8, 18), (21, 16, 3, 9, 17), (27, 21, 3, 12, 23), (35, 27, 3, 16, 33)];

/// The em heights the sizes are asked for by (a negative lfHeight: 8, 10,
/// 12, 14, 18 and 24 points).
const CELL_EMS: [i32; 6] = [11, 13, 16, 19, 24, 32];

/// The cell of MS Sans Serif or MS Serif at one of its sizes, and the em
/// it is drawn at. They are drawn with outlines like Arial's and Times
/// New Roman's, whose cells are a pel higher at 8 points, and VCL scales
/// a form by its font's height (13 at design time): its controls ran out
/// of its window. Between the sizes the outline's own metrics serve.
fn raster_cell(f: &Font) -> Option<(Cell, i32)> {
    let cells = match f.wface {
        3 => SANS_CELLS,
        4 => SERIF_CELLS,
        _ => return None,
    };
    let i = cells.iter().zip(CELL_EMS).position(|(c, em)| f.height == -em || f.height == c.0)?;
    let mut c = cells[i];
    if f.weight >= 600 {
        // GDI's own bold is a pel wider.
        c.3 += 1;
        c.4 += 1;
    }
    Some((c, CELL_EMS[i]))
}

/// Wingdings' and Marlett's characters as code page 850's graphic ones
/// that PM's fonts draw (its control positions hold arrows, bullets,
/// card suits; GPI draws them for character strings): Delphi's rich edit
/// demo's ruler marks its indents with Wingdings' arrows, programs draw
/// caption buttons and drop-down arrows with Marlett's. A character with
/// no likeness is drawn as a small box.
fn symbol_glyph(face: &[u8], c: u8) -> u8 {
    const BOX: u8 = 0xfe;
    if c == b' ' {
        return c;
    }
    if face == b"Marlett" {
        return match c {
            b'0' => b'_',            // minimise
            b'1' | b'2' => 0x08,     // maximise, restore
            b'3' => 0x11,            // left
            b'4' | b'8' => 0x10,     // right (and the menu's sub-menu mark)
            b'5' => 0x1e,            // up
            b'6' | b'u' => 0x1f,     // down
            b'h' | b'i' => 0x09,     // radio button
            b'a' | b'b' => b'v',     // check mark
            b'r' => 0x9e,            // close (x)
            b'n' | b'l' | b'm' => 0x07,
            _ => BOX,
        };
    }
    match c {
        0x6c | 0x9f | 0xa1 | 0x9e => 0x07, // bullets and circles
        0x6e | 0xa7 | 0x6f | 0x71 | 0x72 => BOX,
        0x75 | 0x76 | 0x77 | 0xa8 => 0x04, // diamonds
        0x4a => 0x01,                      // smiling face
        0x4c => 0x02,
        0xab => b'*',
        0xd7 | 0xdf | 0xe7 | 0xef => 0x1b, // left arrows
        0xd8 | 0xe0 | 0xe8 | 0xf0 => 0x1a, // right
        0xd9 | 0xe1 | 0xe9 | 0xf1 => 0x18, // up
        0xda | 0xe2 | 0xea | 0xf2 => 0x19, // down
        0xf3 | 0xf4 => 0x1d,               // left-right
        0xf5 => 0x12,                      // up-down
        0xfb | 0xfd => 0x9e,               // crosses
        0xfc | 0xfe => b'v',               // check marks
        0xe3..=0xe6 | 0xeb..=0xee => 0x1a,
        0xae => 0x10,
        _ => BOX,
    }
}

/// Text in the DC's font as PM draws it: the process code page's bytes
/// (code page 850's), a symbol face's characters as their likenesses.
fn pm_text(d: &Dc, s: &[u8]) -> Vec<u8> {
    if let Some(Obj::Font(f)) = obj(d.s.font) {
        let w = wface_of(f.wface);
        if w.charset == 2 {
            return s.iter().map(|&c| symbol_glyph(w.name, c)).collect();
        }
    }
    crate::kern::to_pm(s)
}

/// A font file added: the name PM loaded it under (its OS/2 path, or
/// AddFontMemResourceEx's "*MEMFONTn"), and its bytes for one from
/// memory.
pub struct FontSrc {
    pub key: Vec<u8>,
    pub data: Option<&'static [u8]>,
}

/// A face AddFontResource added: its family's files by style (regular,
/// bold, italic, bold italic), which PM offers by the face's name
/// (GpiLoadFonts: a TrueType file's outline faces, a .FON's raster
/// fonts). Face FACES.len() + k.
pub struct Added {
    pub face: &'static WFace,
    pub files: [Option<FontSrc>; 4],
    /// Not FR_NOT_ENUM: EnumFonts lists it.
    pub listed: bool,
}

static ADDED: Global<Vec<Added>> = Global::new(Vec::new());

pub fn added() -> &'static mut Vec<Added> {
    ADDED.get()
}

/// Whether an added face still has a file (RemoveFontResource took
/// them all: it is gone).
fn offered(a: &Added) -> bool {
    a.files.iter().any(|f| f.is_some())
}

/// The Windows face `i` (FACES, then the added ones; Arial for one out
/// of range).
pub fn wface_of(i: u8) -> &'static WFace {
    let i = i as usize;
    match FACES.get(i) {
        Some(f) => f,
        None => added().get(i - FACES.len()).map_or(&FACES[6], |a| a.face),
    }
}

/// How many Windows faces there are (with the added ones), and whether
/// face `i` is offered to EnumFonts.
pub fn face_count() -> usize {
    crate::gdi32::load_installed(None);
    FACES.len() + added().len()
}

/// How many Windows faces there are now (installed fonts not asked for
/// yet left out).
pub fn face_count_loaded() -> usize {
    FACES.len() + added().len()
}

pub fn face_listed(i: usize) -> bool {
    i < FACES.len() || added().get(i - FACES.len()).is_some_and(|a| a.listed && offered(a))
}

/// Other names programs use for these faces: Windows 3.0's, PM's and
/// the usual substitutes.
const ALIASES: &[(&[u8], u8)] = &[
    (b"Helv", 3),
    (b"Tms Rmn", 4),
    (b"Helvetica", 6),
    (b"Times", 8),
    (b"Times Roman", 8),
    (b"System Proportional", 0),
    (b"System Monospaced", 1),
    (b"Modern", 7),
    (b"Roman", 8),
    (b"Swiss", 6),
    (b"Small Fonts", 3),
];

/// The face index of a Windows face name (or alias).
pub fn find_face(name: &[u8]) -> Option<u8> {
    let n = trim_nul(name);
    let added_face = || added().iter().position(|a| offered(a) && a.face.name.eq_ignore_ascii_case(n)).map(|k| FACES.len() + k);
    FACES
        .iter()
        .position(|f| f.name.eq_ignore_ascii_case(n))
        .or_else(added_face)
        // A font installed system-wide, added on first use.
        .or_else(|| (!n.is_empty() && crate::gdi32::load_installed(Some(n))).then(added_face).flatten())
        .map(|i| i as u8)
        .or_else(|| ALIASES.iter().find(|a| a.0.eq_ignore_ascii_case(n)).map(|a| a.1))
}

fn trim_nul(s: &[u8]) -> &[u8] {
    &s[..s.iter().position(|&c| c == 0).unwrap_or(s.len())]
}

/// A font of a face at a cell height (raster faces) or em height
/// (TrueType, negative), with a weight and slant (EnumFonts).
pub fn face_font(wface: u8, height: i32, weight: u16, italic: bool) -> Font {
    let f = wface_of(wface);
    // The system font is drawn as PM's at its own size.
    let height = if wface == 0 { 0 } else { height };
    Font { face: f.pm, wface, height, width: 0, weight, italic, underline: false }
}

/// How many GDI objects there are (GetGuiResources).
pub fn object_count() -> usize {
    g().objs.iter().filter(|o| o.is_some()).count()
}

fn g() -> &'static mut Gdi {
    let g = GDI.get();
    if g.objs.is_empty() {
        let b = |c, null| Some(Obj::Brush { color: c, null, pat: None, src: 0 });
        let p = |c, style| Some(Obj::Pen { style, width: 1, color: c });
        let mono = Some(Obj::Font(Font { face: 1, wface: 1, ..sys_font() }));
        let stock: [Option<Obj>; 17] = [
            b(0xffffff, false), // WHITE_BRUSH
            b(0xc0c0c0, false), // LTGRAY_BRUSH
            b(0x808080, false), // GRAY_BRUSH
            b(0x404040, false), // DKGRAY_BRUSH
            b(0x000000, false), // BLACK_BRUSH
            b(0, true),         // NULL_BRUSH
            p(0xffffff, 0),     // WHITE_PEN
            p(0x000000, 0),     // BLACK_PEN
            p(0, 5),            // NULL_PEN
            None,
            mono.clone(),                      // OEM_FIXED_FONT
            mono.clone(),                      // ANSI_FIXED_FONT
            Some(Obj::Font(Font { weight: 400, ..sys_font() })), // ANSI_VAR_FONT
            Some(Obj::Font(sys_font())),       // SYSTEM_FONT
            Some(Obj::Font(sys_font())),       // DEVICE_DEFAULT_FONT
            Some(Obj::Palette(DEFAULT_PALETTE.to_vec())), // DEFAULT_PALETTE
            mono,                              // SYSTEM_FIXED_FONT
        ];
        g.objs = stock.into_iter().map(|o| o.map(alloc::boxed::Box::new)).collect();
    }
    g
}

/// DeleteObject: not the stock objects, nor a bitmap a DC has selected.
pub fn delete_object(o: u16) -> bool {
    crate::gdi2::forget_alias(o);
    let Some(i) = o.checked_sub(OBJ_BASE).map(|i| i as usize / 2) else { return false };
    if i < STOCK || i >= g().objs.len() || g().sys_brushes.contains(&o) {
        return i < STOCK || g().sys_brushes.contains(&o);
    }
    if let Some(Obj::Bitmap { hbm, .. }) = obj(o) {
        // Not while a DC has it selected, nor the memory DCs' default.
        if hbm == 0 || g().dcs.iter().any(|d| d.bitmap == o) {
            return false;
        }
        unsafe { GpiDeleteBitmap(hbm) };
    }
    if let Some(Obj::Palette(_)) = obj(o) {
        crate::bitmap::forget_palette(o);
    }
    // A deleted font's handle comes back for the next object: a DC whose
    // PS has it as its font goes back to the system font.
    if let Some(Obj::Font(_)) = obj(o) {
        for d in g().dcs.iter_mut().filter(|d| d.applied == o) {
            unsafe {
                GpiSetCharSet(d.hps, 0);
                GpiDeleteSetId(d.hps, 1);
            }
            d.applied = SYSTEM_FONT;
        }
    }
    g().objs[i] = None;
    g().widths.remove(&o);
    g().extra_widths.retain(|k, _| k.0 != o);
    true
}

/// Windows' 20 static colours (the default palette).
pub const DEFAULT_PALETTE: [u32; 20] = [
    0x000000, 0x000080, 0x008000, 0x008080, 0x800000, 0x800080, 0x808000, 0xc0c0c0, 0xc0dcc0, 0xf0caa6,
    0xf0fbff, 0xa4a0a0, 0x808080, 0x0000ff, 0x00ff00, 0x00ffff, 0xff0000, 0xff00ff, 0xffff00, 0xffffff,
];

pub fn obj(h: u16) -> Option<Obj> {
    let i = h.checked_sub(OBJ_BASE)? as usize / 2;
    g().objs.get(i).and_then(|o| o.as_deref().cloned())
}

/// The object itself, to change it.
pub fn obj_mut(h: u16) -> Option<&'static mut Obj> {
    let i = h.checked_sub(OBJ_BASE)? as usize / 2;
    g().objs.get_mut(i).and_then(|o| o.as_deref_mut())
}

pub fn new_obj(o: Obj) -> u16 {
    let g = g();
    let i = match g.objs.iter().skip(STOCK).position(|o| o.is_none()) {
        Some(i) => {
            g.objs[STOCK + i] = Some(alloc::boxed::Box::new(o));
            STOCK + i
        }
        None => {
            g.objs.push(Some(alloc::boxed::Box::new(o)));
            g.objs.len() - 1
        }
    };
    let h = OBJ_BASE + 2 * i as u16;
    g.widths.remove(&h);
    g.widths.remove(&(h | 1));
    g.extra_widths.retain(|k, _| k.0 & !1 != h);
    // A new font in a deleted one's slot: the DCs that had that one in
    // their PS make theirs again.
    for d in g.dcs.iter_mut().filter(|d| d.applied == h) {
        d.applied = 0;
    }
    h
}

pub fn dc(h: u16) -> Option<&'static mut Dc> {
    g().dcs.iter_mut().find(|d| d.hdc == h).map(|d| &mut **d)
}

/// The brush of a system colour (cached).
pub fn sys_brush(i: u16) -> u16 {
    let i = (i as usize).min(20);
    let b = g().sys_brushes[i];
    if b != 0 {
        return b;
    }
    let b = new_obj(Obj::Brush { color: sys_color(i as u16), null: false, pat: None, src: 0 });
    g().sys_brushes[i] = b;
    b
}

pub fn is_font(h: u16) -> bool {
    matches!(obj(h), Some(Obj::Font(_)))
}

/// PM's RGB for a COLORREF; PALETTEINDEX(i) (high byte 1) is entry i of
/// the palette last selected.
pub fn rgb(c: u32) -> i32 {
    let c = if c >> 24 == 1 {
        let i = (c & 0xffff) as usize;
        match obj(*CUR_PALETTE.get()) {
            Some(Obj::Palette(p)) => p.get(i).copied().unwrap_or(0),
            _ => DEFAULT_PALETTE.get(i).copied().unwrap_or(0),
        }
    } else {
        c
    };
    ((c & 0xff) << 16 | (c & 0xff00) | (c >> 16) & 0xff) as i32
}

/// The palette last selected into a DC (for PALETTEINDEX colours).
pub static CUR_PALETTE: Global<u16> = Global::new(STOCK_PALETTE);

pub fn new_dc(hps: u32, pm: u32, height: i32, kind: DcKind) -> u16 {
    if hps == 0 {
        return 0;
    }
    unsafe { GpiCreateLogColorTable(hps, 0, LCOLF_RGB, 0, 0, core::ptr::null()) };
    let g = g();
    // (Some are kept for long: a CS_OWNDC window's.)
    while g.dcs.iter().any(|d| d.hdc == g.next_dc) {
        g.next_dc = g.next_dc.wrapping_add(2).max(0x8002);
    }
    let hdc = g.next_dc;
    g.next_dc = g.next_dc.wrapping_add(2).max(0x8002);
    g.dcs.push(alloc::boxed::Box::new(Dc {
        hdc,
        hps,
        height,
        kind,
        s: State {
            text: 0,
            bk: 0xffffff,
            bk_mode: OPAQUE,
            brush: OBJ_BASE,
            pen: OBJ_BASE + 2 * 7,
            font: SYSTEM_FONT,
            pos: (0, 0),
            rop2: 13,
            align: 0,
            palette: STOCK_PALETTE,
            stretch: 1,
            poly_fill: 1,
            map: MM_TEXT,
            worg: (0, 0),
            wext: (1, 1),
            vorg: (0, 0),
            vext: (1, 1),
        },
        pmwnd: pm,
        mem: 0,
        bitmap: 0,
        def_bm: 0,
        applied: 0,
        saved: Vec::new(),
        clipped: false,
        own: false,
        outer: None,
    }));
    hdc
}

/// The DC of a CS_OWNDC window (its PM window `pm`, if it has one yet):
/// every GetDC and BeginPaint gives it, with the attributes it was left
/// with (Word's dialogs select their font once, when they are made, and
/// draw all their labels in it).
pub fn own_dc(pm: u32) -> Option<u16> {
    g().dcs.iter().find(|d| d.own && d.pmwnd == pm).map(|d| d.hdc)
}

/// A new DC becomes its window's own.
pub fn make_own(hdc: u16) {
    if let Some(d) = dc(hdc) {
        d.own = true;
    }
}

/// The window is gone: so is its own DC.
pub fn drop_own(pm: u32) {
    while let Some(h) = own_dc(pm) {
        end_paint(h);
        if let Some(d) = dc(h) {
            d.own = false;
        }
        release_dc(h);
    }
}

/// Put a clip region `region::clip_of` gave back into the DC.
fn put_clip(hdc: u16, clip: Option<crate::region::Rects>) {
    if let Some(rs) = clip {
        let h = crate::region::new(rs);
        crate::region::select_clip(hdc, h);
        delete_object(h);
    }
}

/// BeginPaint on a CS_OWNDC window: its own DC draws on the PS
/// WinBeginPaint gave until `end_paint`. False if it does already.
pub fn begin_own_paint(hdc: u16, hps: u32) -> bool {
    let clip = crate::region::clip_of(hdc);
    let Some(d) = dc(hdc).filter(|d| d.outer.is_none()) else { return false };
    unsafe { GpiCreateLogColorTable(hps, 0, LCOLF_RGB, 0, 0, core::ptr::null()) };
    d.outer = Some((d.hps, d.applied));
    (d.hps, d.applied, d.kind, d.clipped) = (hps, 0, DcKind::Paint, false);
    put_clip(hdc, clip);
    true
}

/// EndPaint: a window's own DC goes back to its PS, any other DC goes.
pub fn end_paint(hdc: u16) -> bool {
    let clip = crate::region::clip_of(hdc);
    let Some(d) = dc(hdc) else { return false };
    if !d.own {
        return release_dc(hdc);
    }
    let Some((hps, applied)) = d.outer.take() else { return true };
    clean_ps(d);
    unsafe { WinEndPaint(d.hps) };
    (d.hps, d.applied, d.kind) = (hps, applied, DcKind::Window);
    // (The PS has the clip region of before.)
    crate::region::select_clip(hdc, 0);
    put_clip(hdc, clip);
    true
}

/// Take the DC's clip region and font out of its PS.
fn clean_ps(d: &Dc) {
    unsafe {
        if d.clipped {
            let mut old = 0;
            GpiSetClipRegion(d.hps, 0, &mut old);
        }
        if d.applied != 0 && d.applied != SYSTEM_FONT {
            GpiSetCharSet(d.hps, 0);
            GpiDeleteSetId(d.hps, 1);
        }
    }
}

/// SetPolyFillMode: ALTERNATE 1, WINDING 2.
pub fn set_poly_fill_mode(hdc: u16, m: u16) -> u16 {
    if m != 1 && m != 2 {
        return 0;
    }
    dc(hdc).map_or(0, |d| core::mem::replace(&mut d.s.poly_fill, m))
}

pub fn poly_fill_mode(hdc: u16) -> u16 {
    dc(hdc).map_or(0, |d| d.s.poly_fill)
}

/// A window's client area is `height` high now: the DCs on it that are
/// still in use (GetDC's, BeginPaint's) count Windows' rows from its new
/// top. A program may keep one for good (CS_OWNDC: Excel draws its
/// sheets with the DC it got when the window was smaller).
pub fn client_resized(pm: u32, height: i32) {
    let moved: Vec<u16> = g().dcs.iter().filter(|d| d.pmwnd == pm && matches!(d.kind, DcKind::Window | DcKind::Paint) && d.height != height).map(|d| d.hdc).collect();
    for h in moved {
        let clip = crate::region::clip_of(h);
        if let Some(d) = dc(h) {
            d.height = height;
        }
        put_clip(h, clip);
    }
}

/// The DC's size in pels: its window's client area, or its bitmap.
pub fn dc_size(hdc: u16) -> (i32, i32) {
    let Some(d) = dc(hdc) else { return (0, 0) };
    if d.kind == DcKind::Memory {
        return match obj(d.bitmap) {
            Some(Obj::Bitmap { w, h, .. }) => (w, h),
            _ => (1, 1),
        };
    }
    let mut r = RectL::default();
    unsafe { WinQueryWindowRect(d.pmwnd, &mut r) };
    (r.r - r.l, d.height)
}

/// The part of a window DC's window that can be seen, in device units
/// (None: not a window's DC, all of it can).
pub fn visible(hdc: u16) -> Option<crate::region::Rects> {
    let d = dc(hdc).filter(|d| matches!(d.kind, DcKind::Window | DcKind::Paint) && d.pmwnd != HWND_DESKTOP)?;
    let hps = crate::bitmap::scratch_ps();
    let rgn = unsafe { GpiCreateRegion(hps, 0, core::ptr::null()) };
    if rgn == 0 {
        return None;
    }
    let got = unsafe { WinQueryVisibleRegion(d.pmwnd, rgn) };
    let v = (got != 0).then(|| crate::region::pm_rects(hps, rgn)).flatten();
    unsafe { GpiDestroyRegion(hps, rgn) };
    // (Desktop coordinates.)
    let mut o = PointL { x: 0, y: 0 };
    unsafe { WinMapWindowPoints(d.pmwnd, HWND_DESKTOP, &mut o, 1) };
    v.map(|v| v.iter().map(|q| [q.l - o.x, d.height - (q.t - o.y), q.r - o.x, d.height - (q.b - o.y)]).collect())
}

/// The part of a window DC's window whose pels are its own: seen, and
/// not waiting to be painted (where a window above has just gone its
/// pels are still there).
pub fn painted(hdc: u16) -> Option<crate::region::Rects> {
    let v = visible(hdc)?;
    let d = dc(hdc)?;
    let hps = crate::bitmap::scratch_ps();
    let rgn = unsafe { GpiCreateRegion(hps, 0, core::ptr::null()) };
    if rgn == 0 {
        return Some(v);
    }
    let got = unsafe { WinQueryUpdateRegion(d.pmwnd, rgn) };
    let u = (got != 0).then(|| crate::region::pm_rects(hps, rgn)).flatten().unwrap_or_default();
    unsafe { GpiDestroyRegion(hps, rgn) };
    let u: crate::region::Rects = u.iter().map(|q| [q.l, d.height - q.t, q.r, d.height - q.b]).collect();
    Some(if u.is_empty() { v } else { crate::region::combine(&v, &u, 4) })
}

/// Fill a device rectangle with a brush.
pub fn fill_rect_dev(hdc: u16, r: [i32; 4], br: u16) {
    let Some(d) = dc(hdc) else { return };
    if r[2] <= r[0] || r[3] <= r[1] {
        return;
    }
    let rc = pm_rect_dev(d, r);
    fill_pm(d, &rc, br);
}

/// The 8 x 8 bits of Windows' hatch styles (rows top-down, the high bit
/// leftmost, 1s are the hatch's lines): HS_HORIZONTAL, HS_VERTICAL,
/// HS_FDIAGONAL, HS_BDIAGONAL, HS_CROSS, HS_DIAGCROSS.
pub fn hatch_bits(style: u16) -> [u8; 8] {
    let h = [0, 0, 0, 0, 0xff, 0, 0, 0];
    let v = [0x08; 8];
    let f: [u8; 8] = core::array::from_fn(|i| 0x80 >> i);
    let b: [u8; 8] = core::array::from_fn(|i| 0x01 << i);
    match style {
        0 => h,
        1 => v,
        2 => f,
        3 => b,
        4 => core::array::from_fn(|i| h[i] | v[i]),
        _ => core::array::from_fn(|i| f[i] | b[i]),
    }
}

/// The lcid WIN16 tags pattern bitmaps with.
const LCID_PATTERN: i32 = 200;

/// Make a brush the PS's area attributes: its colour, and its pattern
/// for one that is not solid (aligned with the DC's origin, as Windows'
/// brush origin is). False for a null brush. A pattern stays set until
/// `end_pattern`.
pub fn set_area(d: &Dc, br: u16) -> bool {
    let Some(c) = brush_color(br) else { return false };
    let pat = match obj(br) {
        Some(Obj::Brush { pat: Some(p), .. }) => p,
        _ => {
            unsafe { GpiSetColor(d.hps, rgb(c)) };
            return true;
        }
    };
    // (PM's patterns: 1 bits in the area colour, 0 bits in its
    // background colour; rows bottom-up.)
    let opaque = d.s.bk_mode == OPAQUE;
    let (bits, fg, bg, mix) = match &pat {
        Pat::Hatch(s) => (Some(hatch_bits(*s)), c, d.s.bk, if opaque { BM_OVERPAINT } else { BM_LEAVEALONE }),
        Pat::Mono(m) => (Some(*m), d.s.bk, d.s.text, BM_OVERPAINT),
        Pat::Color(_) => (None, c, d.s.bk, BM_OVERPAINT),
    };
    let hbm = match (&pat, bits) {
        (_, Some(bits)) => {
            let mut rows = [0u8; 32];
            for (i, b) in bits.iter().enumerate() {
                rows[(7 - i) * 4] = *b;
            }
            crate::bitmap::pm_bitmap_from(8, 8, 1, &rows, &[0, 0xffffff])
        }
        (Pat::Color(px), None) => {
            let mut rows = alloc::vec![0u8; 8 * 24];
            for y in 0..8 {
                for x in 0..8 {
                    let c = px.get(y * 8 + x).copied().unwrap_or(0);
                    let o = (7 - y) * 24 + x * 3;
                    rows[o] = (c >> 16) as u8;
                    rows[o + 1] = (c >> 8) as u8;
                    rows[o + 2] = c as u8;
                }
            }
            crate::bitmap::pm_bitmap_from(8, 8, 24, &rows, &[])
        }
        _ => 0,
    };
    unsafe {
        GpiSetColor(d.hps, rgb(fg));
        GpiSetBackColor(d.hps, rgb(bg));
        GpiSetBackMix(d.hps, mix);
        GpiSetPatternSet(d.hps, 0);
        GpiDeleteSetId(d.hps, LCID_PATTERN);
        if hbm != 0 && GpiSetBitmapId(d.hps, hbm, LCID_PATTERN) != 0 {
            GpiSetPatternSet(d.hps, LCID_PATTERN);
            // Windows' pattern rows start at the top of the DC.
            GpiSetPatternRefPoint(d.hps, &PointL { x: 0, y: d.height });
        }
    }
    if hbm != 0 {
        PATTERN_BM.get().push(hbm);
    }
    true
}

/// The pattern bitmaps of `set_area`, deleted with `end_pattern`.
static PATTERN_BM: Global<Vec<u32>> = Global::new(Vec::new());

/// Back to solid areas after a pattern.
pub fn end_pattern(d: &Dc) {
    unsafe {
        GpiSetPatternSet(d.hps, 0);
        GpiDeleteSetId(d.hps, LCID_PATTERN);
        GpiSetBackMix(d.hps, BM_LEAVEALONE);
        for hbm in core::mem::take(PATTERN_BM.get()) {
            GpiDeleteBitmap(hbm);
        }
    }
}

/// Is the brush a pattern (not solid)?
pub fn is_pattern(br: u16) -> bool {
    matches!(obj(br), Some(Obj::Brush { pat: Some(_), null: false, .. }))
}

/// Fill a PM rectangle (right and top exclusive) with a brush.
pub fn fill_pm(d: &Dc, rc: &RectL, br: u16) {
    if rc.r <= rc.l || rc.t <= rc.b {
        return;
    }
    if !is_pattern(br) {
        if let Some(c) = brush_color(br) {
            unsafe { WinFillRect(d.hps, rc, rgb(c)) };
        }
        return;
    }
    if set_area(d, br) {
        unsafe {
            GpiMove(d.hps, &PointL { x: rc.l, y: rc.b });
            GpiBox(d.hps, DRO_FILL, &PointL { x: rc.r - 1, y: rc.t - 1 }, 0, 0);
        }
        end_pattern(d);
    }
}

/// Polygons (logical points): the brush inside (the DC's fill mode),
/// the pen along each (closed).
pub fn poly_poly(hdc: u16, polys: &[Vec<(i32, i32)>]) -> bool {
    let Some(d) = dc(hdc) else { return false };
    let pm: Vec<Vec<PointL>> = polys.iter().filter(|p| p.len() >= 2).map(|p| p.iter().map(|&(x, y)| pm_pt(d, x, y)).collect()).collect();
    unsafe {
        if d.kind == DcKind::Printer {
            if set_area(d, d.s.brush) {
                // BA_BOUNDARY | BA_ALTERNATE or BA_WINDING
                GpiBeginArea(d.hps, if d.s.poly_fill == 2 { 2 } else { 0 });
                for p in &pm {
                    GpiMove(d.hps, &p[0]);
                    GpiPolyLine(d.hps, p.len() as i32 - 1, p[1..].as_ptr());
                }
                GpiEndArea(d.hps);
                end_pattern(d);
            }
        } else if set_area(d, d.s.brush) {
            // Windows leaves the right and bottom edges to the pen; PM's
            // areas have their boundary. (PowerPoint's outlines are the
            // ring between two boxes one pel apart, with no pen.)
            let dev: Vec<Vec<(i32, i32)>> = polys.iter().map(|p| p.iter().map(|&(x, y)| to_dev(d, x, y)).collect()).collect();
            for q in crate::region::polygons_in(&dev, d.s.poly_fill, -0x1000, d.height + 0x1000) {
                let rc = pm_rect_dev(d, q);
                GpiMove(d.hps, &PointL { x: rc.l, y: rc.b });
                GpiBox(d.hps, DRO_FILL, &PointL { x: rc.r - 1, y: rc.t - 1 }, 0, 0);
            }
            end_pattern(d);
        }
        if let Some((c, w)) = pen_color(d) {
            GpiSetColor(d.hps, rgb(c));
            GpiSetLineWidth(d.hps, w << 16);
            for p in &pm {
                GpiMove(d.hps, &p[0]);
                GpiPolyLine(d.hps, p.len() as i32 - 1, p[1..].as_ptr());
                GpiLine(d.hps, &p[0]);
            }
        }
    }
    true
}

/// A polyline (the pen) or polygon (`fill`: the brush inside, the pen
/// around; `close` joins the last point to the first).
pub fn poly(hdc: u16, pts: &[(i32, i32)], fill: bool, close: bool) -> bool {
    if fill {
        return poly_poly(hdc, &[pts.to_vec()]);
    }
    let Some(d) = dc(hdc) else { return false };
    if pts.len() < 2 {
        return false;
    }
    let pm: Vec<PointL> = pts.iter().map(|&(x, y)| pm_pt(d, x, y)).collect();
    if let Some((c, w)) = pen_color(d) {
        unsafe {
            GpiSetColor(d.hps, rgb(c));
            GpiSetLineWidth(d.hps, w << 16);
            GpiMove(d.hps, &pm[0]);
            GpiPolyLine(d.hps, pm.len() as i32 - 1, pm[1..].as_ptr());
            if close {
                GpiLine(d.hps, &pm[0]);
            }
        }
    }
    true
}

/// The PS of the memory DC that has the bitmap `h` selected.
pub fn dc_with_bitmap(h: u16) -> Option<u32> {
    g().dcs.iter().find(|d| d.bitmap == h).map(|d| d.hps)
}

/// The memory DC that has the bitmap selected.
pub fn hdc_with_bitmap(h: u16) -> Option<u16> {
    g().dcs.iter().find(|d| d.kind == DcKind::Memory && d.bitmap == h).map(|d| d.hdc)
}

/// The DC's brush.
pub fn brush_of(hdc: u16) -> u16 {
    dc(hdc).map_or(0, |d| d.s.brush)
}

pub fn set_stretch_mode(hdc: u16, m: u16) -> u16 {
    dc(hdc).map_or(0, |d| core::mem::replace(&mut d.s.stretch, m))
}

pub fn stretch_mode(hdc: u16) -> u16 {
    dc(hdc).map_or(0, |d| d.s.stretch)
}

/// SelectPalette: the previous palette.
pub fn select_palette(hdc: u16, p: u16) -> u16 {
    if !matches!(obj(p), Some(Obj::Palette(_))) {
        return 0;
    }
    *CUR_PALETTE.get() = p;
    dc(hdc).map_or(0, |d| core::mem::replace(&mut d.s.palette, p))
}

/// The palette selected into a DC.
pub fn dc_palette(hdc: u16) -> u16 {
    dc(hdc).map_or(STOCK_PALETTE, |d| d.s.palette)
}

/// The colours of the DC's palette.
pub fn palette_colors(hdc: u16) -> Vec<u32> {
    match dc(hdc).and_then(|d| obj(d.s.palette)) {
        Some(Obj::Palette(p)) => p,
        _ => DEFAULT_PALETTE.to_vec(),
    }
}

/// A DC a built-in control paints on that belongs to its caller
/// (`wnd::begin_paint_rs`): release_dc does not release it.
pub static BORROWED_DC: crate::Global<u16> = crate::Global::new(0);

pub fn release_dc(hdc: u16) -> bool {
    // A window's own DC stays as it is.
    if *BORROWED_DC.get() != hdc && dc(hdc).is_some_and(|d| d.own) {
        return true;
    }
    crate::path::forget(hdc);
    crate::gdi2::forget(hdc);
    if hdc != 0 && *BORROWED_DC.get() == hdc {
        *BORROWED_DC.get() = 0;
        unclip(hdc);
        return true;
    }
    let g = g();
    let Some(i) = g.dcs.iter().position(|d| d.hdc == hdc) else { return false };
    let d = g.dcs.remove(i);
    clean_ps(&d);
    unsafe {
        match d.kind {
            DcKind::Paint => WinEndPaint(d.hps),
            DcKind::Window => WinReleasePS(d.hps),
            DcKind::Borrowed => 1,
            DcKind::Memory => {
                crate::bitmap::delete_memory(&d);
                1
            }
            DcKind::Printer => 1,
        }
    };
    true
}

/// A printer's page is done (NEWFRAME): the PS's font and colours are
/// set again on the next page.
pub fn page_done(hdc: u16) {
    if let Some(d) = dc(hdc) {
        d.applied = 0;
        unsafe { GpiCreateLogColorTable(d.hps, 0, LCOLF_RGB, 0, 0, core::ptr::null()) };
    }
}

pub const MM_TEXT: u16 = 1;
pub const MM_ISOTROPIC: u16 = 7;
pub const MM_ANISOTROPIC: u16 = 8;

/// A logical point in device units (Windows' y down): the window origin
/// and extent map to the viewport's.
pub fn to_dev(d: &Dc, x: i32, y: i32) -> (i32, i32) {
    let s = &d.s;
    if s.map == MM_TEXT {
        return (x - s.worg.0 + s.vorg.0, y - s.worg.1 + s.vorg.1);
    }
    let we = |e: i32| if e == 0 { 1 } else { e };
    (
        ((x - s.worg.0) as i64 * s.vext.0 as i64 / we(s.wext.0) as i64) as i32 + s.vorg.0,
        ((y - s.worg.1) as i64 * s.vext.1 as i64 / we(s.wext.1) as i64) as i32 + s.vorg.1,
    )
}

/// A device point in logical units.
pub fn to_log(d: &Dc, x: i32, y: i32) -> (i32, i32) {
    let s = &d.s;
    if s.map == MM_TEXT {
        return (x - s.vorg.0 + s.worg.0, y - s.vorg.1 + s.worg.1);
    }
    let ve = |e: i32| if e == 0 { 1 } else { e };
    (
        ((x - s.vorg.0) as i64 * s.wext.0 as i64 / ve(s.vext.0) as i64) as i32 + s.worg.0,
        ((y - s.vorg.1) as i64 * s.wext.1 as i64 / ve(s.vext.1) as i64) as i32 + s.worg.1,
    )
}

/// A logical rectangle in device units (normalised).
pub fn dev_rect(d: &Dc, r: [i32; 4]) -> [i32; 4] {
    let (a, b) = (to_dev(d, r[0], r[1]), to_dev(d, r[2], r[3]));
    [a.0.min(b.0), a.1.min(b.1), a.0.max(b.0), a.1.max(b.1)]
}

/// A logical point as a PM device point.
pub fn pm_pt(d: &Dc, x: i32, y: i32) -> PointL {
    let (x, y) = to_dev(d, x, y);
    PointL { x, y: d.height - 1 - y }
}

/// A Windows rectangle (logical, y down) as a PM one.
pub fn pm_rect(d: &Dc, r: [i32; 4]) -> RectL {
    pm_rect_dev(d, dev_rect(d, r))
}

/// A Windows device rectangle as a PM one.
pub fn pm_rect_dev(d: &Dc, r: [i32; 4]) -> RectL {
    RectL { l: r[0], b: d.height - r[3], r: r[2], t: d.height - r[1] }
}

/// The extents of the fixed mapping modes (window, viewport) at `dpi`
/// pels per inch (96, a printer's 300): y goes up.
pub fn fixed_extents(map: u16, dpi: i32) -> Option<((i32, i32), (i32, i32))> {
    let per_inch = match map {
        2 => 254,  // MM_LOMETRIC
        3 => 2540, // MM_HIMETRIC
        4 => 100,  // MM_LOENGLISH
        5 => 1000, // MM_HIENGLISH
        6 => 1440, // MM_TWIPS
        _ => return None,
    };
    Some(((per_inch, per_inch), (dpi, -dpi)))
}

/// MM_ISOTROPIC: the viewport extent shrinks so that a logical unit is
/// as wide as it is high.
pub fn isotropic(d: &mut Dc) {
    let (wx, wy) = (d.s.wext.0.max(1) as i64, d.s.wext.1.abs().max(1) as i64);
    let (vx, vy) = (d.s.vext.0 as i64, d.s.vext.1 as i64);
    let (sx, sy) = (vx.abs() * 1000 / wx, vy.abs() * 1000 / wy);
    if sx > sy {
        d.s.vext.0 = (vx.signum() * wx * sy / 1000) as i32;
    } else {
        d.s.vext.1 = (vy.signum() * wy * sx / 1000) as i32;
    }
}

/// The screen position of a DC's top-left corner (window DCs).
pub fn dc_origin(h: u16) -> Option<(i32, i32)> {
    let d = dc(h)?;
    let hwnd = d.pmwnd;
    if hwnd == 0 {
        return Some((0, 0));
    }
    let mut p = PointL { x: 0, y: d.height };
    unsafe { WinMapWindowPoints(hwnd, HWND_DESKTOP, &mut p, 1) };
    let sh = unsafe { WinQuerySysValue(HWND_DESKTOP, SV_CYSCREEN) };
    Some((p.x, sh - p.y))
}

/// The brush's colour: an HBRUSH, or a system colour index + 1.
pub fn brush_color(br: u16) -> Option<u32> {
    if (1..=21).contains(&br) {
        return Some(sys_color(br - 1));
    }
    match obj(br) {
        Some(Obj::Brush { null: true, .. }) => None,
        Some(Obj::Brush { color, .. }) => Some(color),
        _ => None,
    }
}

pub fn fill_rect(hdc: u16, r: [i32; 4], br: u16) {
    if !is_pattern(br) {
        let Some(c) = brush_color(br) else { return };
        fill(hdc, r, c);
        return;
    }
    let Some(d) = dc(hdc) else { return };
    if r[2] <= r[0] || r[3] <= r[1] {
        return;
    }
    let rc = pm_rect(d, r);
    fill_pm(d, &rc, br);
}

/// Fill a rectangle with a colour.
pub fn fill(hdc: u16, r: [i32; 4], c: u32) {
    let Some(d) = dc(hdc) else { return };
    if r[2] <= r[0] || r[3] <= r[1] {
        return;
    }
    let rc = pm_rect(d, r);
    unsafe { WinFillRect(d.hps, &rc, rgb(c)) };
}

/// A one-pel outline.
pub fn frame(hdc: u16, r: [i32; 4], c: u32) {
    let [l, t, rr, b] = r;
    fill(hdc, [l, t, rr, t + 1], c);
    fill(hdc, [l, b - 1, rr, b], c);
    fill(hdc, [l, t, l + 1, b], c);
    fill(hdc, [rr - 1, t, rr, b], c);
}

/// Invert a rectangle (DSTINVERT: every bit of the pels, in bitmaps
/// too).
pub fn invert(hdc: u16, r: [i32; 4]) {
    let Some(d) = dc(hdc) else { return };
    if r[2] <= r[0] || r[3] <= r[1] {
        return;
    }
    let rc = pm_rect(d, r);
    let pts = [PointL { x: rc.l, y: rc.b }, PointL { x: rc.r, y: rc.t }];
    unsafe { GpiBitBlt(d.hps, 0, 2, pts.as_ptr(), 0x55, 0) };
}

/// A check mark in a check box `r` (its frame included): Windows' tick,
/// 7 x 7 in a 13-pel box, each column 3 pels tall, scaled up for bigger
/// boxes and centred.
pub fn tick(hdc: u16, r: [i32; 4], c: u32) {
    const TOP: [i32; 7] = [2, 3, 4, 3, 2, 1, 0];
    let s = (r[2] - r[0]).min(r[3] - r[1]);
    let u = ((s - 6) / 7).max(1);
    let x0 = r[0] + (r[2] - r[0] - 7 * u) / 2;
    let y0 = r[1] + (r[3] - r[1] - 7 * u) / 2;
    for (i, t) in TOP.iter().enumerate() {
        let x = x0 + i as i32 * u;
        fill(hdc, [x, y0 + t * u, x + u, y0 + (t + 3) * u], c);
    }
}

/// DrawFocusRect: a dotted outline, inverted (drawing it twice removes
/// it).
pub fn focus_rect(hdc: u16, r: [i32; 4]) {
    let [l, t, rr, b] = r;
    if rr <= l || b <= t {
        return;
    }
    let mut x = l;
    while x < rr {
        invert(hdc, [x, t, x + 1, t + 1]);
        if b - 1 > t {
            invert(hdc, [x, b - 1, x + 1, b]);
        }
        x += 2;
    }
    let mut y = t + 2;
    while y < b - 1 {
        invert(hdc, [l, y, l + 1, y + 1]);
        invert(hdc, [rr - 1, y, rr, y + 1]);
        y += 2;
    }
}

/// Clip the DC's drawing to a rectangle (until `unclip`).
pub fn clip(hdc: u16, r: [i32; 4]) {
    let Some(d) = dc(hdc) else { return };
    let rc = pm_rect(d, r);
    unsafe { GpiIntersectClipRectangle(d.hps, &rc) };
    d.clipped = true;
}

pub fn unclip(hdc: u16) {
    let Some(d) = dc(hdc) else { return };
    if d.clipped {
        let mut old = 0;
        unsafe { GpiSetClipRegion(d.hps, 0, &mut old) };
        d.clipped = false;
    }
}

/// Make the DC's font the PS's current one.
pub fn apply_font(d: &mut Dc) {
    if d.applied == d.s.font {
        return;
    }
    let f = match obj(d.s.font) {
        Some(Obj::Font(f)) => f,
        _ => sys_font(),
    };
    // A printer has no system font: Helvetica (Courier for the fixed
    // fonts) at 10 points.
    let f = if d.kind == DcKind::Printer && f.face <= 1 { Font { face: if f.face == 1 { 4 } else { 2 }, height: if f.height == 0 { -42 } else { f.height }, ..f } } else { f };
    unsafe {
        GpiSetCharSet(d.hps, 0);
        if d.applied != 0 && d.applied != SYSTEM_FONT {
            GpiDeleteSetId(d.hps, 1);
        }
    }
    d.applied = d.s.font;
    if f.face == 0 && !f.italic && !f.underline {
        return;
    }
    let mut fat = [0u8; 56];
    fat[0..2].copy_from_slice(&56u16.to_le_bytes());
    let mut sel = 0u16;
    if f.italic {
        sel |= 1;
    }
    if f.underline {
        sel |= 2;
    }
    if f.weight >= 600 && f.face != 0 {
        sel |= 0x20;
    }
    fat[2..4].copy_from_slice(&sel.to_le_bytes());
    let face: &[u8] = match f.face {
        0 => b"System Proportional",
        1 => b"System Monospaced",
        3 => b"Times New Roman",
        4 => b"Courier",
        5 => wface_of(f.wface).name,
        _ => b"Helvetica",
    };
    let n = face.len().min(31);
    fat[8..8 + n].copy_from_slice(&face[..n]);
    // An added face: a TrueType one's outlines, a .FON's raster fonts
    // at the nearest cell height (lMaxBaselineExt).
    let wf = wface_of(f.wface);
    let outline = f.face >= 2 && (f.face != 5 || wf.tt);
    if f.face == 5 && !wf.tt {
        let want = if f.height > 0 { f.height } else if f.height < 0 { -f.height * 6 / 5 } else { wf.sizes.first().copied().unwrap_or(16) };
        let cell = wf.sizes.iter().copied().min_by_key(|s| (s - want).abs()).unwrap_or(want);
        fat[44..48].copy_from_slice(&cell.to_le_bytes());
    }
    if outline {
        // FATTR_FONTUSE_OUTLINE
        fat[54..56].copy_from_slice(&0x0004u16.to_le_bytes());
    } else if f.face == 1 {
        fat[44..48].copy_from_slice(&16i32.to_le_bytes());
    }
    unsafe {
        if GpiCreateLogFont(d.hps, core::ptr::null(), 1, fat.as_ptr()) == 0 {
            return;
        }
        GpiSetCharSet(d.hps, 1);
        if outline {
            GpiSetCharBox(d.hps, char_box(d, &f).as_ptr());
        }
    }
}

/// An outline font's character box (16.16) for its LOGFONT's sizes as
/// pels. The em height: a cell height (positive) is about 1.2 em. A
/// width is an average character width: the em is as much wider than high
/// as it is wider than the face's own (programs give the one
/// GetTextMetrics told them, for the same font). The DC has the font.
pub fn char_box(d: &Dc, f: &Font) -> [i32; 2] {
    let h = if let Some((_, em)) = raster_cell(f) { em } else if f.height < 0 { -f.height } else if f.height > 0 { f.height * 5 / 6 } else { 13 };
    let w = if f.width > 0 { (f.width as i64 * h as i64 / average(d, f, h) as i64) as i32 } else { h };
    [w.max(1) << 16, h.max(1) << 16]
}

/// Added faces may take the place of others.
pub fn forget_averages() {
    g().averages.clear();
}

/// The average character width of the DC's outline font `f` at an em of
/// `h`, in its own proportions.
fn average(d: &Dc, f: &Font, h: i32) -> i32 {
    if let Some((c, _)) = raster_cell(f) {
        return c.3;
    }
    let key = (f.face as u8, f.wface as u8, f.weight >= 600, h);
    if let Some(&w) = g().averages.get(&key) {
        return w;
    }
    // (PM makes no font of the biggest sizes.)
    let em = h.clamp(1, 255);
    let mut old = [0i32; 2];
    let mut fm = [0u8; 256];
    unsafe {
        GpiQueryCharBox(d.hps, old.as_mut_ptr());
        GpiSetCharBox(d.hps, [em << 16, em << 16].as_ptr());
        GpiQueryFontMetrics(d.hps, 208, fm.as_mut_ptr());
        GpiSetCharBox(d.hps, old.as_ptr());
    }
    let w = (i32::from_le_bytes(fm[100..104].try_into().unwrap()) * h / em).max(1);
    g().averages.insert(key, w);
    w
}

/// How many device pels a logical unit is, across and down, when the
/// DC's mapping scales at all.
fn map_scale(d: &Dc) -> Option<(f64, f64)> {
    let s = &d.s;
    if s.map == MM_TEXT || s.wext.0 == 0 || s.wext.1 == 0 {
        return None;
    }
    let abs = |v: f64| if v < 0.0 { -v } else { v };
    let (x, y) = (abs(s.vext.0 as f64 / s.wext.0 as f64), abs(s.vext.1 as f64 / s.wext.1 as f64));
    let one = |v: f64| v > 0.9999 && v < 1.0001;
    (!(one(x) && one(y)) && x > 0.0 && y > 0.0).then_some((x, y))
}

/// Draw text with the DC's font at its size on the device, `f` given the
/// ascent there. A font's size is in logical units, and so are the
/// widths and metrics asked of it; where the mapping scales, its
/// character box does only while drawing. (The raster fonts stay.)
fn at_device_size(d: &mut Dc, f: impl FnOnce(&mut Dc, i32)) {
    let (asc, _, _, _) = metrics(d);
    let font = match obj(d.s.font) {
        Some(Obj::Font(f)) => f,
        _ => sys_font(),
    };
    let outline = font.face >= 2 && (font.face != 5 || wface_of(font.wface).tt);
    let Some((sx, sy)) = map_scale(d).filter(|_| outline) else { return f(d, asc) };
    let full = char_box(d, &font);
    let bx = [((full[0] as f64 * sx) as i32).max(1 << 16), ((full[1] as f64 * sy) as i32).max(1 << 16)];
    unsafe { GpiSetCharBox(d.hps, bx.as_ptr()) };
    let mut fm = [0u8; 256];
    unsafe { GpiQueryFontMetrics(d.hps, 208, fm.as_mut_ptr()) };
    f(d, cell_of(&fm).0);
    unsafe { GpiSetCharBox(d.hps, full.as_ptr()) };
}

/// The font's ascender, descender, average width and widest character.
pub fn metrics(d: &mut Dc) -> (i32, i32, i32, i32) {
    let fm = font_metrics(d);
    cell_of(&fm)
}

/// The DC's font's FONTMETRICS. PM makes no font of the biggest sizes
/// and answers for those with the em alone: theirs are a smaller one's,
/// scaled.
fn font_metrics(d: &mut Dc) -> [u8; 256] {
    apply_font(d);
    let mut fm = [0u8; 256];
    let font = match obj(d.s.font) {
        Some(Obj::Font(f)) => f,
        _ => sys_font(),
    };
    let outline = font.face >= 2 && (font.face != 5 || wface_of(font.wface).tt);
    let full = char_box(d, &font);
    let n = ((full[1] >> 16) + 255) / 256;
    if !outline || n < 2 {
        unsafe { GpiQueryFontMetrics(d.hps, 208, fm.as_mut_ptr()) };
        if let Some(((high, asc, lead, ave, max), _)) = raster_cell(&font) {
            // lEmHeight, lMaxAscender, lMaxDescender, lInternalLeading,
            // lExternalLeading, lAveCharWidth, lMaxCharInc.
            for (o, v) in [(68, high - lead), (76, asc), (80, high - asc), (92, lead), (96, 0), (100, ave), (104, max)] {
                // (A width asked for is the outline's matter.)
                if o < 100 || font.width <= 0 || font.width == ave {
                    fm[o..o + 4].copy_from_slice(&i32::to_le_bytes(v));
                }
            }
        }
        return fm;
    }
    unsafe {
        GpiSetCharBox(d.hps, [(full[0] / n).max(1 << 16), full[1] / n].as_ptr());
        GpiQueryFontMetrics(d.hps, 208, fm.as_mut_ptr());
        GpiSetCharBox(d.hps, full.as_ptr());
    }
    // lEmHeight .. lMaxCharInc.
    for o in (68..108).step_by(4) {
        let v = i32::from_le_bytes(fm[o..o + 4].try_into().unwrap());
        fm[o..o + 4].copy_from_slice(&(v.saturating_mul(n)).to_le_bytes());
    }
    fm
}

/// FONTMETRICS' ascender, descender, average width, widest character.
fn cell_of(fm: &[u8; 256]) -> (i32, i32, i32, i32) {
    let l = |o: usize| i32::from_le_bytes(fm[o..o + 4].try_into().unwrap());
    // lMaxAscender, lMaxDescender, lAveCharWidth, lMaxCharInc.
    let (asc, desc) = (l(76), l(80));
    (asc.max(1), desc.max(0), l(100).max(1), l(104).max(1))
}

/// The width of text already in PM's code page (`pm_text`).
fn text_width_ps(hps: u32, s: &[u8]) -> i32 {
    if s.is_empty() {
        return 0;
    }
    let mut pts = [PointL::default(); 5];
    unsafe { GpiQueryTextBox(hps, s.len() as i32, s.as_ptr(), TXTBOX_COUNT, pts.as_mut_ptr()) };
    pts[TXTBOX_CONCAT].x
}

/// A character of a W function's text that the code page lacks: its
/// place in the text's bytes (which hold its nearest) and itself.
pub type Beyond = (usize, u16);

/// From this em on widths come from the outlines (PM makes no font of
/// the size).
const BIG_EM: f64 = 256.0;

/// What a text byte draws that PM's code page lacks, and its nearest
/// byte: the W text's own character `ex`, a Windows 3.x task's quotes
/// and the like, or a character of an added symbol font (0xF000 + its
/// code; Wingdings' likenesses are for where there is no such font).
fn beyond(d: &Dc, b: u8, ex: Option<u16>) -> Option<(u16, u8)> {
    if let Some(Obj::Font(f)) = obj(d.s.font) {
        let w = wface_of(f.wface);
        if w.charset == 2 {
            return (f.face == 5 && b >= 0x20).then(|| (0xf000 | b as u16, symbol_glyph(w.name, b)));
        }
    }
    ex.or_else(|| crate::kern::not_pm(b)).map(|c| (c, crate::kern::nearest_glyph(c)))
}

/// A UTF-16 character as the DC's text: its byte, and whether that is
/// only the nearest. A symbol font's characters are its codes, alone or
/// at 0xF000.
pub fn wide_char(hdc: u16, c: u16) -> (u8, bool) {
    if let Some(d) = dc(hdc)
        && let Some(Obj::Font(f)) = obj(d.s.font)
        && wface_of(f.wface).charset == 2
        && (c < 0x100 || c & 0xff00 == 0xf000)
    {
        return (c as u8, false);
    }
    match crate::kern::exact_byte(c) {
        Some(b) => (b, false),
        None => (crate::kern::wide_to_byte(c), true),
    }
}

/// The width of a character the code page lacks.
fn beyond_width(hdc: u16, c: u16) -> i32 {
    let Some(d) = dc(hdc) else { return 8 };
    let key = (d.s.font | (d.kind == DcKind::Printer) as u16, c);
    if let Some(&w) = g().extra_widths.get(&key) {
        return w;
    }
    let w = crate::glyph::big_width(hdc, c, BIG_EM).unwrap_or_else(|| {
        apply_font(d);
        unsafe { Rs2GpiCharWidthU(d.hps, c as u32, crate::kern::nearest_glyph(c) as u32) }
    });
    g().extra_widths.insert(key, w);
    w
}

/// Each character's width in the DC's font; `ex` as `wide_char` found.
pub fn widths_of(hdc: u16, s: &[u8], ex: &[Beyond]) -> Vec<i32> {
    let w = char_widths(hdc);
    let mut v: Vec<i32> = s.iter().map(|&c| w[c as usize] as i32).collect();
    for &(i, c) in ex {
        if let Some(x) = v.get_mut(i) {
            *x = beyond_width(hdc, c);
        }
    }
    v
}

/// The width of each character of the DC's font (code page 1252).
pub fn char_widths(hdc: u16) -> [u16; 256] {
    let Some(d) = dc(hdc) else { return [8; 256] };
    // (Printers' widths are kept apart: font | 1.)
    let key = d.s.font | (d.kind == DcKind::Printer) as u16;
    if let Some(w) = g().widths.get(&key) {
        return *w;
    }
    if let Some(w) = crate::glyph::big_widths(hdc, BIG_EM) {
        g().widths.insert(key, w);
        return w;
    }
    let Some(d) = dc(hdc) else { return [8; 256] };
    apply_font(d);
    let mut w = [0u16; 256];
    for (c, v) in w.iter_mut().enumerate() {
        *v = match beyond(d, c as u8, None) {
            Some((ch, near)) => unsafe { Rs2GpiCharWidthU(d.hps, ch as u32, near as u32) },
            None => text_width_ps(d.hps, &pm_text(d, &[c as u8])),
        }
        .clamp(0, 0xffff) as u16;
    }
    w[0] = 0;
    g().widths.insert(key, w);
    w
}

/// A character's width in the DC's font as text is drawn: an A
/// function's byte, or a W function's UTF-16 code as the W text
/// functions draw it, so that it agrees with GetTextExtentPoint32W. An A
/// code past 255: the average.
pub fn char_width_of(hdc: u16, c: u32, wide: bool) -> i32 {
    let w = char_widths(hdc);
    match (wide, c) {
        (false, 0..=0xff) => w[c as usize] as i32,
        (true, 0..=0xffff) => match wide_char(hdc, c as u16) {
            (b, false) => w[b as usize] as i32,
            _ => beyond_width(hdc, c as u16),
        },
        (true, _) => w[b'?' as usize] as i32,
        _ => ave_width(hdc),
    }
}

/// The width of a string in the DC's font.
pub fn text_width(hdc: u16, s: &[u8]) -> i32 {
    let w = char_widths(hdc);
    s.iter().map(|&c| w[c as usize] as i32).sum()
}

/// The height of a line of text (ascender + descender).
pub fn line_height(hdc: u16) -> i32 {
    let Some(d) = dc(hdc) else { return 16 };
    let (a, de, _, _) = metrics(d);
    a + de
}

/// The average character width of the DC's font.
pub fn ave_width(hdc: u16) -> i32 {
    let Some(d) = dc(hdc) else { return 8 };
    metrics(d).2
}

pub fn set_text_color(hdc: u16, c: u32) -> u32 {
    dc(hdc).map_or(0, |d| core::mem::replace(&mut d.s.text, c & 0xffffff))
}

pub fn set_bk_color(hdc: u16, c: u32) -> u32 {
    dc(hdc).map_or(0, |d| core::mem::replace(&mut d.s.bk, c & 0xffffff))
}

pub fn set_bk_mode(hdc: u16, m: u16) -> u16 {
    dc(hdc).map_or(0, |d| core::mem::replace(&mut d.s.bk_mode, m))
}

pub fn text_color(hdc: u16) -> u32 {
    dc(hdc).map_or(0, |d| d.s.text)
}

pub fn bk_color(hdc: u16) -> u32 {
    dc(hdc).map_or(0xffffff, |d| d.s.bk)
}

/// Select a font (0: the system font): the previous one.
pub fn select_font(hdc: u16, f: u16) -> u16 {
    let f = if f == 0 || !is_font(f) { SYSTEM_FONT } else { f };
    dc(hdc).map_or(0, |d| core::mem::replace(&mut d.s.font, f))
}

/// Text with its top-left corner at (x, y), in the DC's colours and
/// background mode.
pub fn text_at(hdc: u16, x: i32, y: i32, s: &[u8]) {
    text_at_u(hdc, x, y, s, &[]);
}

/// The same for W text: `ex` the characters the code page lacks.
fn text_at_u(hdc: u16, x: i32, y: i32, s: &[u8], ex: &[Beyond]) {
    let Some(d) = dc(hdc) else { return };
    if s.is_empty() {
        return;
    }
    let own = |i: usize| ex.iter().find(|e| e.0 == i).map(|e| e.1);
    if !(0..s.len()).any(|i| beyond(d, s[i], own(i)).is_some()) {
        return bytes_at(hdc, x, y, s);
    }
    let w = widths_of(hdc, s, ex);
    let (mut x, mut from) = (x, 0);
    for i in 0..s.len() {
        let Some((c, near)) = beyond(d, s[i], own(i)) else { continue };
        bytes_at(hdc, x, y, &s[from..i]);
        x += w[from..i].iter().sum::<i32>();
        set_text_attrs(d);
        let (px, py) = to_dev(d, x, y);
        at_device_size(d, |d, asc| unsafe {
            Rs2GpiCharAtU(d.hps, &PointL { x: px, y: d.height - py - asc }, c as u32, near as u32);
        });
        x += w[i];
        from = i + 1;
    }
    bytes_at(hdc, x, y, &s[from..]);
}

fn bytes_at(hdc: u16, x: i32, y: i32, s: &[u8]) {
    let Some(d) = dc(hdc) else { return };
    if s.is_empty() {
        return;
    }
    if map_scale(d).is_some() {
        return words_at(hdc, x, y, s);
    }
    let (asc, _, _, _) = metrics(d);
    set_text_attrs(d);
    let (x, y) = to_dev(d, x, y);
    let p = PointL { x, y: d.height - y - asc };
    let s = pm_text(d, s);
    // A raster face's background is its cell, not its outline's.
    let cell = match obj(d.s.font) {
        Some(Obj::Font(f)) if d.s.bk_mode == OPAQUE => raster_cell(&f).map(|c| c.0),
        _ => None,
    };
    if let Some((high, ..)) = cell {
        let rc = RectL { l: x, r: x + text_width_ps(d.hps, &s), b: d.height - y - high, t: d.height - y };
        unsafe {
            WinFillRect(d.hps, &rc, rgb(d.s.bk));
            GpiSetBackMix(d.hps, BM_LEAVEALONE);
        }
    }
    unsafe { GpiCharStringAt(d.hps, &p, s.len() as i32, s.as_ptr()) };
}

/// Text under a mapping that scales: each word where the logical widths
/// before it put it, so that the text is as long as it was measured
/// (the small font's own widths are whole pels); a word too wide for its
/// place letter by letter.
fn words_at(hdc: u16, x: i32, y: i32, s: &[u8]) {
    let w = char_widths(hdc);
    let Some(d) = dc(hdc) else { return };
    set_text_attrs(d);
    let width = |t: &[u8]| t.iter().map(|&c| w[c as usize] as i32).sum::<i32>();
    at_device_size(d, |d, asc| {
        let py = d.height - to_dev(d, x, y).1 - asc;
        if d.s.bk_mode == OPAQUE {
            // Behind all of it: the words do not quite meet.
            let mut fm = [0u8; 256];
            unsafe { GpiQueryFontMetrics(d.hps, 208, fm.as_mut_ptr()) };
            let desc = cell_of(&fm).1;
            let (a, b) = (to_dev(d, x, y).0, to_dev(d, x + width(s), y).0);
            let rc = RectL { l: a.min(b), r: a.max(b), b: py - desc, t: py + asc };
            unsafe { WinFillRect(d.hps, &rc, rgb(d.s.bk)) };
        }
        let draw = |d: &Dc, at: i32, t: &[u8]| {
            let p = PointL { x: to_dev(d, at, y).0, y: py };
            let t = pm_text(d, t);
            unsafe { GpiCharStringAt(d.hps, &p, t.len() as i32, t.as_ptr()) };
        };
        let (mut at, mut i) = (x, 0);
        while i < s.len() {
            let letters = s[i..].iter().position(|&c| c == b' ').unwrap_or(s.len() - i);
            let spaces = s[i + letters..].iter().position(|&c| c != b' ').unwrap_or(s.len() - i - letters);
            let word = &s[i..i + letters + spaces];
            let room = (to_dev(d, at + width(&word[..letters]), y).0 - to_dev(d, at, y).0).abs();
            if text_width_ps(d.hps, &pm_text(d, &word[..letters])) <= room + 1 {
                draw(d, at, word);
            } else {
                let mut cx = at;
                for k in 0..word.len() {
                    draw(d, cx, &word[k..k + 1]);
                    cx += width(&word[k..k + 1]);
                }
            }
            at += width(word);
            i += word.len();
        }
    });
}

/// Line from (x0, y0) to (x1, y1), the last pel excluded, in a colour.
pub fn line(hdc: u16, x0: i32, y0: i32, x1: i32, y1: i32, c: u32) {
    if x0 == x1 {
        fill(hdc, [x0, y0.min(y1), x0 + 1, y0.max(y1)], c);
    } else if y0 == y1 {
        fill(hdc, [x0.min(x1), y0, x0.max(x1), y0 + 1], c);
    } else {
        let Some(d) = dc(hdc) else { return };
        unsafe {
            GpiSetColor(d.hps, rgb(c));
            GpiSetLineWidth(d.hps, 1 << 16);
            GpiSetLineType(d.hps, 7);
            GpiMove(d.hps, &pm_pt(d, x0, y0));
            GpiLine(d.hps, &pm_pt(d, x1, y1));
        }
    }
}

pub fn set_text_attrs(d: &Dc) {
    unsafe {
        GpiSetColor(d.hps, rgb(d.s.text));
        GpiSetBackColor(d.hps, rgb(d.s.bk));
        GpiSetBackMix(d.hps, if d.s.bk_mode == OPAQUE { BM_OVERPAINT } else { BM_LEAVEALONE });
    }
}

/// Windows' & prefixes as PM's ~ mnemonics ("&&" is an ampersand).
pub fn mnemonics(s: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        match s[i] {
            b'&' if s.get(i + 1) == Some(&b'&') => {
                v.push(b'&');
                i += 1;
            }
            b'&' => v.push(b'~'),
            b'~' => v.extend_from_slice(b"~~"),
            c => v.push(c),
        }
        i += 1;
    }
    v
}

pub const DT_CENTER: u16 = 0x01;
pub const DT_RIGHT: u16 = 0x02;
pub const DT_VCENTER: u16 = 0x04;
pub const DT_BOTTOM: u16 = 0x08;
pub const DT_WORDBREAK: u16 = 0x10;
pub const DT_SINGLELINE: u16 = 0x20;
pub const DT_EXPANDTABS: u16 = 0x40;
pub const DT_CALCRECT: u16 = 0x400;
pub const DT_NOPREFIX: u16 = 0x800;

/// While set, `draw_text_bytes` draws nothing and collects its lines
/// instead: each line's PM rectangle, its text (PM's `~` mnemonic marks
/// in it) and WinDrawText's flags (emf.rs records them so).
pub static TEXT_CAPTURE: Global<Option<Vec<(RectL, Vec<u8>, u32)>>> = Global::new(None);

/// DrawText on bytes: the height and (DT_CALCRECT) the rectangle.
pub fn draw_text_bytes(hdc: u16, text: &[u8], rect: [i32; 4], fmt: u16) -> (i32, [i32; 4]) {
    let Some(d) = dc(hdc) else { return (0, rect) };
    let text = if fmt & DT_NOPREFIX == 0 { mnemonics(text) } else { text.to_vec() };
    let (asc, desc, _, _) = metrics(d);
    let lh = asc + desc;
    let mut fl = 0u32;
    if fmt & DT_NOPREFIX == 0 {
        fl |= 0x2000; // DT_MNEMONIC
    }
    if fmt & DT_CENTER != 0 {
        fl |= 0x0100;
    } else if fmt & DT_RIGHT != 0 {
        fl |= 0x0200;
    }
    if fmt & DT_WORDBREAK != 0 {
        fl |= 0x4000;
    }
    // The lines: one, or each line of the text (broken at words).
    let mut lines: Vec<&[u8]> = Vec::new();
    if fmt & DT_SINGLELINE != 0 {
        lines.push(&text);
    } else {
        // CR LF, LF CR, a CR alone or an LF alone ends a line, as
        // Windows' DrawText (the InterBase 6.5 setup's labels break with
        // LF CR).
        let mut rest: &[u8] = &text;
        loop {
            let Some(i) = rest.iter().position(|&c| c == b'\r' || c == b'\n') else {
                lines.push(rest);
                break;
            };
            lines.push(&rest[..i]);
            let pair = matches!((rest[i], rest.get(i + 1)), (b'\r', Some(b'\n')) | (b'\n', Some(b'\r')));
            let skip = if pair { 2 } else { 1 };
            rest = &rest[i + skip..];
        }
    }
    let pr = pm_rect(d, rect);
    let (fg, bg, opaque) = (rgb(d.s.text), rgb(d.s.bk), d.s.bk_mode == OPAQUE);
    let hps = d.hps;
    let mut top = pr.t;
    let mut widest = 0;
    let mut count = 0;
    for line in lines {
        // One line with control characters: drawn as glyphs, as Windows'
        // DrawText draws them (WinASCII's table of a font: CR, LF, TAB...);
        // PM's WinDrawText ends its line at CR or LF.
        if fmt & DT_SINGLELINE != 0 && line.iter().any(|&c| c != 0 && c < 0x20) && !line.contains(&b'~') {
            let w = text_width_ps(hps, &pm_text(d, line));
            let x = if fmt & DT_CENTER != 0 {
                pr.l + (pr.r - pr.l - w) / 2
            } else if fmt & DT_RIGHT != 0 {
                pr.r - w
            } else {
                pr.l
            };
            let base = if fmt & DT_VCENTER != 0 {
                pr.b + (pr.t - pr.b - lh) / 2 + desc
            } else if fmt & DT_BOTTOM != 0 {
                pr.b + desc
            } else {
                pr.t - asc
            };
            if fmt & DT_CALCRECT == 0 && let Some(c) = TEXT_CAPTURE.get().as_mut() {
                c.push((RectL { l: x, b: base - desc, r: x + w, t: base + asc }, line.to_vec(), 0));
            } else if fmt & DT_CALCRECT == 0 {
                if opaque {
                    unsafe { WinFillRect(hps, &RectL { l: x, b: base - desc, r: x + w, t: base + asc }, bg) };
                }
                unsafe {
                    GpiSetColor(hps, fg);
                    GpiSetBackMix(hps, BM_LEAVEALONE);
                    let pm = pm_text(d, line);
                    GpiCharStringAt(hps, &PointL { x, y: base }, pm.len() as i32, pm.as_ptr());
                }
            }
            widest = widest.max(w);
            count += 1;
            top -= lh;
            continue;
        }
        let mut rest: &[u8] = line;
        loop {
            let mut lr = RectL { l: pr.l, b: top - lh, r: pr.r, t: top };
            if fmt & DT_SINGLELINE != 0 {
                lr.b = pr.b;
                if fmt & DT_VCENTER != 0 {
                    fl |= 0x0400;
                } else if fmt & DT_BOTTOM != 0 {
                    fl |= 0x0800;
                }
            }
            if fmt & DT_CALCRECT != 0 && fmt & DT_WORDBREAK == 0 {
                lr.r = lr.l + 0x7fff;
            }
            // DT_CALCRECT measures in whatever rectangle it is given, even
            // one with no height (Delphi's MessageDlg sizes its buttons
            // from Rect(0, 0, 0, 0)); PM's WinDrawText measures nothing in
            // an empty one.
            if fmt & DT_CALCRECT != 0 && lr.t - lr.b < lh {
                lr.b = lr.t - lh;
            }
            // The extent: for DT_CALCRECT and the opaque background.
            let mut ext = lr;
            let pm = pm_text(d, rest);
            let used = if rest.is_empty() { 0 } else { unsafe { WinDrawText(hps, pm.len() as i32, pm.as_ptr(), &mut ext, fg, bg, fl | 0x0002) } };
            if rest.is_empty() {
                ext.r = ext.l;
            }
            widest = widest.max(ext.r - ext.l);
            if fmt & DT_CALCRECT == 0 && !rest.is_empty() && let Some(c) = TEXT_CAPTURE.get().as_mut() {
                let n = (used.max(1) as usize).min(rest.len());
                c.push((lr, rest[..n].to_vec(), fl));
            } else if fmt & DT_CALCRECT == 0 && !rest.is_empty() {
                if opaque {
                    unsafe { WinFillRect(hps, &ext, bg) };
                }
                let mut dr = lr;
                unsafe { WinDrawText(hps, pm.len() as i32, pm.as_ptr(), &mut dr, fg, bg, fl) };
            }
            count += 1;
            top -= lh;
            let used = (used.max(1) as usize).min(rest.len());
            rest = &rest[used..];
            if fmt & DT_WORDBREAK != 0 {
                while rest.first() == Some(&b' ') {
                    rest = &rest[1..];
                }
            }
            if rest.is_empty() || fmt & DT_WORDBREAK == 0 {
                break;
            }
        }
    }
    let height = count * lh;
    (height, [rect[0], rect[1], rect[0] + widest, rect[1] + height])
}

/// A pen's colour, unless it is the null pen.
/// The DC's pen: its colour and width (None for PS_NULL). The PS's line
/// type becomes the pen's style (every caller draws with it next):
/// PS_DASH, PS_DOT, PS_DASHDOT and PS_DASHDOTDOT are PM's long dashes,
/// dots, dash-dot and dash-double-dot (thin pens only, as on Windows).
pub fn pen_color(d: &Dc) -> Option<(u32, i32)> {
    match obj(d.s.pen) {
        Some(Obj::Pen { style, color, width }) if style != 5 => {
            let lt = match style {
                1 if width <= 1 => 5,
                2 if width <= 1 => 1,
                3 if width <= 1 => 3,
                4 if width <= 1 => 6,
                _ => 7,
            };
            unsafe { GpiSetLineType(d.hps, lt) };
            set_line_mix(d);
            // (Its width is in logical units.)
            let width = width as i32;
            let width = map_scale(d).map_or(width, |(x, _)| (width as f64 * x + 0.5) as i32);
            Some((color, width.max(1)))
        }
        _ => None,
    }
}

/// The DC's ROP2 (SetROP2) as the line mix: PM's FM_* codes combine
/// pen and screen as Windows' R2_* do. (Delphi's form designer draws a
/// selected control's outline with R2_XORPEN twice: drawn and erased.)
fn set_line_mix(d: &Dc) {
    let fm: u16 = match d.s.rop2 {
        1 => 9,   // R2_BLACK: FM_ZERO
        2 => 10,  // R2_NOTMERGEPEN: FM_NOTMERGESRC
        3 => 7,   // R2_MASKNOTPEN: FM_SUBTRACT
        4 => 14,  // R2_NOTCOPYPEN: FM_NOTCOPYSRC
        5 => 8,   // R2_MASKPENNOT: FM_MASKSRCNOT
        6 => 12,  // R2_NOT: FM_INVERT
        7 => 4,   // R2_XORPEN: FM_XOR
        8 => 16,  // R2_NOTMASKPEN: FM_NOTMASKSRC
        9 => 6,   // R2_MASKPEN: FM_AND
        10 => 11, // R2_NOTXORPEN: FM_NOTXORSRC
        11 => 5,  // R2_NOP: FM_LEAVEALONE
        12 => 15, // R2_MERGENOTPEN: FM_MERGENOTSRC
        14 => 13, // R2_MERGEPENNOT: FM_MERGESRCNOT
        15 => 1,  // R2_MERGEPEN: FM_OR
        16 => 17, // R2_WHITE: FM_ONE
        _ => 2,   // R2_COPYPEN: FM_OVERPAINT
    };
    // LINEBUNDLE: lColor, lBackColor, usMixMode...; LBB_MIX_ATTR.
    let mut b = [0u8; 32];
    b[8..10].copy_from_slice(&fm.to_le_bytes());
    unsafe { GpiSetAttrs(d.hps, 1, 4, 0, b.as_ptr()) };
}

pub fn reset_line_mix(d: &Dc) {
    let mut b = [0u8; 32];
    b[8..10].copy_from_slice(&2u16.to_le_bytes());
    unsafe { GpiSetAttrs(d.hps, 1, 4, 0, b.as_ptr()) };
}

/// An ellipse in the rectangle: the brush inside, the pen around.
pub fn ellipse(d: &Dc, l: i32, t: i32, r: i32, b: i32) {
    let rc = pm_rect(d, [l, t, r, b]);
    let (rx, ry) = ((rc.r - rc.l) / 2, (rc.t - rc.b) / 2);
    let c = PointL { x: rc.l + rx, y: rc.b + ry };
    unsafe {
        GpiSetArcParams(d.hps, &[rx.max(1), ry.max(1), 0, 0]);
        GpiMove(d.hps, &c);
        if set_area(d, d.s.brush) {
            GpiFullArc(d.hps, DRO_FILL, 1 << 16);
            end_pattern(d);
        }
        if let Some((col, w)) = pen_color(d) {
            GpiSetColor(d.hps, rgb(col));
            GpiSetLineWidth(d.hps, w << 16);
            GpiFullArc(d.hps, DRO_OUTLINE, 1 << 16);
        }
    }
}

/// LOGFONT -> Font: lfHeight, lfWidth, lfEscapement, lfOrientation,
/// lfWeight, lfItalic, lfUnderline, ..., lfPitchAndFamily, lfFaceName.
pub fn font_of(height: i32, width: i32, weight: u16, italic: bool, underline: bool, family: u8, face: &[u8]) -> Font {
    let f = face.to_ascii_lowercase();
    let has = |s: &[u8]| f.windows(s.len()).any(|w| w == s);
    let pm = if has(b"courier") || has(b"fixed") || has(b"terminal") || (family & 3 == 1 && (f.is_empty() || find_face(face).is_none())) {
        4
    } else if has(b"times") || has(b"tms") || has(b"roman") || has(b"serif") && !has(b"sans") || (f.is_empty() && family & 0xf0 == 0x10) {
        3
    } else if has(b"system") && height == 0 {
        0
    } else {
        2
    };
    // The Windows face it becomes: the one named, else the TrueType face
    // of its family (the system font for no name, family and size).
    let wface = find_face(face).unwrap_or(match pm {
        0 => 0,
        3 => 8,
        4 => 7,
        _ if f.is_empty() && family == 0 && height == 0 => 0,
        _ => 6,
    });
    // A named face is drawn with its own PM face (Fixedsys and Terminal
    // with the monospaced outline one, System at a size with Helvetica).
    let pm = match wface_of(wface).pm {
        0 if height != 0 => 2,
        1 => 4,
        p => p,
    };
    Font { face: pm, wface, height, width, weight, italic, underline }
}

/// TEXTMETRIC (31 bytes) of the DC's font.
pub fn text_metrics(hdc: u16) -> [u8; 31] {
    let mut b = [0u8; 31];
    let Some(d) = dc(hdc) else { return b };
    let fm = font_metrics(d);
    let l = |o: usize| i32::from_le_bytes(fm[o..o + 4].try_into().unwrap());
    // lMaxAscender, lMaxDescender, lInternalLeading, lExternalLeading,
    // lAveCharWidth, lMaxCharInc.
    let (asc, desc) = (l(76).max(1), l(80).max(0));
    let (ave, max) = (l(100).max(1), l(104).max(1));
    // (The em: lEmHeight; what is above it in the cell is the internal
    // leading.)
    let internal = if l(92) > 0 { l(92) } else { asc + desc - l(68) }.clamp(0, asc);
    let external = l(96).max(0);
    let f = match obj(d.s.font) {
        Some(Obj::Font(f)) => f,
        _ => sys_font(),
    };
    let wf = wface_of(f.wface);
    let fixed = wf.family & 3 == 1 || f.face == 1 || f.face == 4;
    // Fixed-pitch fonts' widest character is their width.
    let max = if fixed { ave } else { max };
    for (i, v) in [asc + desc, asc, desc, internal, external, ave, max, f.weight.max(100) as i32].iter().enumerate() {
        b[i * 2..i * 2 + 2].copy_from_slice(&(*v as i16).to_le_bytes());
    }
    // tmPitchAndFamily: the family; TMPF_FIXED_PITCH (1) set for a
    // variable pitch, TMPF_VECTOR 2 and TMPF_TRUETYPE 4 for TrueType.
    let pitch = (wf.family & 0xf0) | if fixed { 0 } else { 1 } | if wf.tt { 6 } else { 0 };
    b[16..25].copy_from_slice(&[f.italic as u8, f.underline as u8, 0, 0x20, 0xff, b'?', b' ', pitch, wf.charset]);
    for (i, v) in [0i16, 96, 96].iter().enumerate() {
        b[25 + i * 2..27 + i * 2].copy_from_slice(&v.to_le_bytes());
    }
    b
}

/// TextOut: the alignment (TA_*) of the DC; TA_UPDATECP moves the
/// current position.
/// ExtTextOut's lpDx: each character drawn at its own advance (logical
/// units; ETO_PDY pairs give x and y), the run aligned by their sum.
pub fn text_out_dx(h: u16, x: i32, y: i32, text: &[u8], ex: &[Beyond], dx: &[(i32, i32)]) {
    let Some(d) = dc(h) else { return };
    let (asc, desc, _, _) = metrics(d);
    // (Up is more in the modes whose y goes up.)
    let up = d.s.map != MM_TEXT && (d.s.vext.1 < 0) != (d.s.wext.1 < 0);
    let (asc, desc) = if up { (-asc, -desc) } else { (asc, desc) };
    let align = d.s.align;
    let (x, y) = if align & 1 != 0 { d.s.pos } else { (x, y) };
    let w: i32 = dx.iter().map(|a| a.0).sum();
    let x0 = match align & 6 {
        2 => x - w,
        6 => x - w / 2,
        _ => x,
    };
    let y0 = match align & 24 {
        8 => y - asc - desc,
        24 => y - asc,
        _ => y,
    };
    // Characters whose advances are the font's own go in one call (a
    // terminal's line is all of that kind; one call a character took ten
    // times as long).
    // (Under a mapping that scales each has its own place.)
    let own = if map_scale(d).is_none() { widths_of(h, text, ex) } else { Vec::new() };
    let (mut cx, mut cy) = (x0, y0);
    let mut i = 0;
    while i < text.len() {
        let from = i;
        let (sx, sy) = (cx, cy);
        loop {
            let (ax, ay) = dx.get(i).copied().unwrap_or((0, 0));
            cx += ax;
            cy -= ay;
            i += 1;
            if i == text.len() || ay != 0 || own.get(i - 1) != Some(&ax) {
                break;
            }
        }
        let part: Vec<Beyond> = ex.iter().filter(|e| (from..i).contains(&e.0)).map(|e| (e.0 - from, e.1)).collect();
        if part.is_empty() {
            text_at(h, sx, sy, &text[from..i]);
        } else {
            text_at_u(h, sx, sy, &text[from..i], &part);
        }
    }
    if align & 1 != 0 {
        if let Some(d) = dc(h) {
            d.s.pos = (x + w, y);
        }
    }
}

pub fn text_out(h: u16, x: i32, y: i32, text: &[u8], ex: &[Beyond]) {
    let Some(d) = dc(h) else { return };
    let (asc, desc, _, _) = metrics(d);
    // (Up is more in the modes whose y goes up.)
    let up = d.s.map != MM_TEXT && (d.s.vext.1 < 0) != (d.s.wext.1 < 0);
    let (asc, desc) = if up { (-asc, -desc) } else { (asc, desc) };
    let align = d.s.align;
    let (x, y) = if align & 1 != 0 { d.s.pos } else { (x, y) };
    let w: i32 = widths_of(h, text, ex).iter().sum();
    let x0 = match align & 6 {
        2 => x - w,
        6 => x - w / 2,
        _ => x,
    };
    let y0 = match align & 24 {
        8 => y - asc - desc,
        24 => y - asc,
        _ => y,
    };
    text_at_u(h, x0, y0, text, ex);
    if align & 1 != 0 {
        if let Some(d) = dc(h) {
            d.s.pos = (x + w, y);
        }
    }
}

pub fn round_rect(h: u16, l: i32, t: i32, r: i32, b: i32, w: i32, hh: i32) -> u32 {
    let Some(d) = dc(h) else { return 0 };
    let rc = pm_rect(d, [l, t, r, b]);
    // The corner ellipse's size in device units.
    let (dw, dh) = {
        let (x0, y0) = to_dev(d, 0, 0);
        let (x1, y1) = to_dev(d, w, hh);
        ((x1 - x0).abs(), (y1 - y0).abs())
    };
    unsafe {
        if set_area(d, d.s.brush) {
            GpiMove(d.hps, &PointL { x: rc.l, y: rc.b });
            GpiBox(d.hps, DRO_FILL, &PointL { x: rc.r - 1, y: rc.t - 1 }, dw, dh);
            end_pattern(d);
        }
        if let Some((color, pw)) = pen_color(d) {
            GpiSetColor(d.hps, rgb(color));
            GpiSetLineWidth(d.hps, pw << 16);
            GpiMove(d.hps, &PointL { x: rc.l, y: rc.b });
            GpiBox(d.hps, DRO_OUTLINE, &PointL { x: rc.r - 1, y: rc.t - 1 }, dw, dh);
        }
    }
    1
}

pub fn rectangle(h: u16, l: i32, t: i32, r: i32, b: i32) -> u32 {
    let Some(d) = dc(h) else { return 0 };
    let rc = pm_rect(d, [l, t, r, b]);
    fill_pm(d, &rc, d.s.brush);
    if let Some((color, w)) = pen_color(d) {
        unsafe {
            GpiSetColor(d.hps, rgb(color));
            GpiSetLineWidth(d.hps, w << 16);
            GpiMove(d.hps, &PointL { x: rc.l, y: rc.b });
            GpiBox(d.hps, DRO_OUTLINE, &PointL { x: rc.r - 1, y: rc.t - 1 }, 0, 0);
        }
    }
    1
}

/// Windows 3.1's default system colours (COLORREF).
pub fn sys_color(i: u16) -> u32 {
    const COLORS: [u32; 21] = [
        0xc0c0c0, // SCROLLBAR
        0xc0c0c0, // BACKGROUND
        0x800000, // ACTIVECAPTION
        0xffffff, // INACTIVECAPTION
        0xffffff, // MENU
        0xffffff, // WINDOW
        0x000000, // WINDOWFRAME
        0x000000, // MENUTEXT
        0x000000, // WINDOWTEXT
        0xffffff, // CAPTIONTEXT
        0xc0c0c0, // ACTIVEBORDER
        0xc0c0c0, // INACTIVEBORDER
        0xffffff, // APPWORKSPACE
        0x800000, // HIGHLIGHT
        0xffffff, // HIGHLIGHTTEXT
        0xc0c0c0, // BTNFACE
        0x808080, // BTNSHADOW
        0x808080, // GRAYTEXT
        0x000000, // BTNTEXT
        0x000000, // INACTIVECAPTIONTEXT
        0xffffff, // BTNHIGHLIGHT
    ];
    COLORS.get(i as usize).copied().unwrap_or(0)
}

pub const COLOR_SCROLLBAR: u16 = 0;
pub const COLOR_WINDOW: u16 = 5;
pub const COLOR_WINDOWFRAME: u16 = 6;
pub const COLOR_WINDOWTEXT: u16 = 8;
pub const COLOR_HIGHLIGHT: u16 = 13;
pub const COLOR_HIGHLIGHTTEXT: u16 = 14;
pub const COLOR_BTNFACE: u16 = 15;
pub const COLOR_BTNSHADOW: u16 = 16;
pub const COLOR_GRAYTEXT: u16 = 17;
pub const COLOR_BTNTEXT: u16 = 18;
pub const COLOR_BTNHIGHLIGHT: u16 = 20;
