//! W32DWRIT.DLL: DWRITE.DLL of rs2's Win32 layer (docs/WIN64.md,
//! "ArtCraft"): what fonts there are, their names, files and tables.
//! Programs with text engines of their own (Rust's fontique, which
//! parley and egui use) look for fonts through DirectWrite and then read
//! the files themselves.
//!
//! - fonts.rs: the font files, as families and faces;
//! - com.rs (W32WIC's): objects and vtables.
//!
//! Not here: text formats and layouts, the text analyzer, rendering
//! parameters, glyph runs and their outlines, GDI interoperation, custom
//! collections and loaders (E_NOTIMPL, traced with SET W32WIC=1).

#![no_std]
#![no_main]
#![allow(non_snake_case)]
#![allow(clippy::missing_safety_doc, clippy::too_many_arguments)]

extern crate alloc;
extern crate os2;

#[allow(dead_code)]
#[path = "../../w32wic/src/com.rs"]
pub mod com;
mod fonts;
#[cfg(target_arch = "x86")]
mod thunks;

#[cfg(target_arch = "x86_64")]
include!(concat!(env!("OUT_DIR"), "/w64.rs"));

use alloc::vec::Vec;
use core::ffi::c_void;

use com::*;
use fonts::{Font, Fonts, be16};

const E_FAIL: u32 = 0x8000_4005;
const NO_FONT: u32 = 0x8898_5002; // DWRITE_E_NOFONT
const FILE_FORMAT: u32 = 0x8898_5000; // DWRITE_E_FILEFORMAT
const INSUFFICIENT_BUFFER: u32 = 0x8007_007a;

const IID_FACTORY: Guid = guid(0xb859ee5a, 0xd838, 0x4b5b, [0xa2, 0xe8, 0x1a, 0xdc, 0x7d, 0x93, 0xdb, 0x48]);
const IID_FACTORY1: Guid = guid(0x30572f99, 0xdac6, 0x41db, [0xa1, 0x6e, 0x04, 0x86, 0x30, 0x7e, 0x60, 0x6a]);
const IID_FACTORY2: Guid = guid(0x0439fc60, 0xca44, 0x4994, [0x8d, 0xee, 0x3a, 0x9a, 0xf7, 0xb7, 0x32, 0xec]);
const IID_COLLECTION: Guid = guid(0xa84cee02, 0x3eea, 0x4eee, [0xa8, 0x27, 0x87, 0xc1, 0xa0, 0x2a, 0x0f, 0xcc]);
const IID_LIST: Guid = guid(0x1a0d8438, 0x1d97, 0x4ec1, [0xae, 0xf9, 0xa2, 0xfb, 0x86, 0xed, 0x6a, 0xcb]);
const IID_FAMILY: Guid = guid(0xda20d8ef, 0x812a, 0x4c43, [0x98, 0x02, 0x62, 0xec, 0x4a, 0xbd, 0x7a, 0xdd]);
const IID_FONT: Guid = guid(0xacd16696, 0x8c14, 0x4f5d, [0x87, 0x7e, 0xfe, 0x3f, 0xc1, 0xd3, 0x27, 0x37]);
const IID_FACE: Guid = guid(0x5f49804d, 0x7024, 0x4d43, [0xbf, 0xa9, 0xd2, 0x59, 0x84, 0xf5, 0x38, 0x49]);
const IID_FILE: Guid = guid(0x739d886a, 0xcef5, 0x47dc, [0x87, 0x69, 0x1a, 0x8b, 0x41, 0xbe, 0xbb, 0xb0]);
const IID_LOADER: Guid = guid(0x727cad4e, 0xd6af, 0x4c9e, [0x8a, 0x08, 0xd6, 0x95, 0xb1, 0x1c, 0xaa, 0x49]);
const IID_LOCAL_LOADER: Guid = guid(0xb2d9f3ec, 0xc9fe, 0x4a11, [0xa2, 0xec, 0xd8, 0x62, 0x08, 0xf7, 0xc0, 0xa2]);
const IID_STRINGS: Guid = guid(0x08256209, 0x099a, 0x4b34, [0xb8, 0x6d, 0xc2, 0x2b, 0x11, 0x0e, 0x77, 0x71]);
const IID_FALLBACK: Guid = guid(0xefa008f9, 0xf7a1, 0x48bf, [0xb0, 0x5c, 0xf2, 0x24, 0x71, 0x3c, 0xc0, 0xff]);
const IID_STREAM: Guid = guid(0x6d4865fe, 0x0ab8, 0x4d91, [0x8f, 0x62, 0x5d, 0xd6, 0xbe, 0x34, 0xa3, 0xe0]);

#[unsafe(no_mangle)]
#[cfg_attr(target_arch = "x86", unsafe(link_section = ".text.start"))]
pub extern "C" fn _start(_hmod: u32, _flag: u32) -> u32 {
    1
}

/// DWriteCreateFactory(type (shared or not: the same here), iid, out).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DWriteCreateFactory(_type: u32, iid: *const Guid, o: *mut usize) -> u32 {
    if o.is_null() || iid.is_null() {
        return E_INVALIDARG;
    }
    let f = make(&FACTORY_VTBL, ());
    let r = unsafe { factory_qi(f, iid, o) };
    drop(Ref::take(f));
    r
}

/// Methods not here, by the number of arguments (`this` included).
macro_rules! not_here {
    ($($f:ident($($a:ident),*);)*) => {
        $(unsafe extern "C" fn $f($($a: usize),*) -> u32 {
            $(let _ = $a;)*
            trace(format_args!("DirectWrite: {} (not implemented)", stringify!($f)));
            E_NOTIMPL
        })*
    };
}

not_here! {
    custom_collection(a, b, c, d, e);
    collection_loader(a, b);
    custom_file(a, b, c, d, e);
    rendering_params(a, b);
    monitor_params(a, b, c);
    custom_params(a, b, c, d, e, f, g);
    text_format(a, b, c, d, e, f, g, h, i);
    typography(a, b);
    gdi_interop(a, b);
    text_layout(a, b, c, d, e, f, g);
    gdi_layout(a, b, c, d, e, f, g, h, i, j);
    trimming_sign(a, b, c);
    text_analyzer(a, b);
    number_substitution(a, b, c, d, e);
    run_analysis(a, b, c, d, e, f, g, h, i);
    eudc_collection(a, b, c);
    custom_params1(a, b, c, d, e, f, g, h);
    fallback_builder(a, b);
    color_run(a, b, c, d, e, f, g, h, i);
    custom_params2(a, b, c, d, e, f, g, h, i);
    run_analysis2(a, b, c, d, e, f, g, h, i, j);
    run_outline(a, b, c, d, e, f, g, h, i, j);
    rendering_mode(a, b, c, d, e, f);
}

// ---- IDWriteFactory, 1 and 2 ----

unsafe extern "C" fn factory_qi(this: usize, iid: *const Guid, o: *mut usize) -> u32 {
    query_self(this, iid, o, &[IID_FACTORY, IID_FACTORY1, IID_FACTORY2], "IDWriteFactory")
}

unsafe extern "C" fn system_collection(_this: usize, o: *mut usize, update: i32) -> u32 {
    out(o, Ok(make(&COLLECTION_VTBL, fonts::system(update != 0))))
}

/// A string argument with its NUL.
fn wstr(p: *const u16) -> Option<Vec<u16>> {
    if p.is_null() {
        return None;
    }
    let n = (0..0x8000).find(|&i| unsafe { p.add(i).read_unaligned() } == 0)?;
    Some((0..=n).map(|i| unsafe { p.add(i).read_unaligned() }).collect())
}

unsafe extern "C" fn file_reference(_this: usize, path: *const u16, _time: usize, o: *mut usize) -> u32 {
    out(o, wstr(path).ok_or(E_INVALIDARG).map(|p| make(&FILE_VTBL, p)))
}

unsafe extern "C" fn create_face(_this: usize, _type: u32, n: u32, files: *const usize, index: u32, _sim: u32, o: *mut usize) -> u32 {
    let file = if n == 0 || files.is_null() { 0 } else { unsafe { files.read_unaligned() } };
    if !is_of(file, &FILE_VTBL) {
        return out(o, Err(E_INVALIDARG));
    }
    let path = unsafe { &(*(file as *const Obj<Vec<u16>>)).v };
    // One of the machine's own, or another file.
    let own = fonts::system(false).families.iter().flat_map(|f| f.fonts.iter().copied()).find(|f| f.index == index && fonts::same(&f.path, path));
    let font = own.or_else(|| fonts::of_file(path).get(index as usize).copied());
    out(o, font.map(|f| make(&FACE_VTBL, f)).ok_or(FILE_FORMAT))
}

unsafe extern "C" fn font_loader(_this: usize, _l: usize) -> u32 {
    trace(format_args!("DirectWrite: a program's own font file loader"));
    S_OK
}

unsafe extern "C" fn system_fallback(_this: usize, o: *mut usize) -> u32 {
    out(o, Ok(make(&FALLBACK_VTBL, ())))
}

com_thunks! {
    t_factory_qi => factory_qi, 12;
    t_addref => addref, 4;
    t_unref_factory => unref::<()>, 4;
    t_system_collection => system_collection, 12;
    t_custom_collection => custom_collection, 20;
    t_collection_loader => collection_loader, 8;
    t_file_reference => file_reference, 16;
    t_custom_file => custom_file, 20;
    t_create_face => create_face, 28;
    t_rendering_params => rendering_params, 8;
    t_monitor_params => monitor_params, 12;
    t_custom_params => custom_params, 28;
    t_font_loader => font_loader, 8;
    t_text_format => text_format, 36;
    t_typography => typography, 8;
    t_gdi_interop => gdi_interop, 8;
    t_text_layout => text_layout, 28;
    t_gdi_layout => gdi_layout, 40;
    t_trimming_sign => trimming_sign, 12;
    t_text_analyzer => text_analyzer, 8;
    t_number_substitution => number_substitution, 20;
    t_run_analysis => run_analysis, 36;
    t_eudc_collection => eudc_collection, 12;
    t_custom_params1 => custom_params1, 32;
    t_system_fallback => system_fallback, 8;
    t_fallback_builder => fallback_builder, 8;
    t_color_run => color_run, 36;
    t_custom_params2 => custom_params2, 36;
    t_run_analysis2 => run_analysis2, 40;
}

static FACTORY_VTBL: Vtbl<31> = Vtbl([
    t_factory_qi,
    t_addref,
    t_unref_factory,
    t_system_collection,
    t_custom_collection,
    t_collection_loader,
    t_collection_loader,
    t_file_reference,
    t_custom_file,
    t_create_face,
    t_rendering_params,
    t_monitor_params,
    t_custom_params,
    t_font_loader,
    t_font_loader,
    t_text_format,
    t_typography,
    t_gdi_interop,
    t_text_layout,
    t_gdi_layout,
    t_trimming_sign,
    t_text_analyzer,
    t_number_substitution,
    t_run_analysis,
    t_eudc_collection,
    t_custom_params1,
    t_system_fallback,
    t_fallback_builder,
    t_color_run,
    t_custom_params2,
    t_run_analysis2,
]);

// ---- IDWriteFontCollection ----

type Collection = Obj<&'static Fonts>;

unsafe extern "C" fn collection_qi(this: usize, iid: *const Guid, o: *mut usize) -> u32 {
    query_self(this, iid, o, &[IID_COLLECTION], "IDWriteFontCollection")
}

unsafe extern "C" fn family_count(this: &Collection) -> u32 {
    this.v.families.len() as u32
}

unsafe extern "C" fn get_family(this: &Collection, i: u32, o: *mut usize) -> u32 {
    let f = this.v.families.get(i as usize).map(|_| make(&FAMILY_VTBL, FamilyAt { fonts: this.v, at: i as usize }));
    out(o, f.ok_or(NO_FONT))
}

unsafe extern "C" fn find_family(this: &Collection, name: *const u16, i: *mut u32, exists: *mut i32) -> u32 {
    let Some(n) = wstr(name) else { return E_INVALIDARG };
    let k = this.v.find(&n[..n.len() - 1]);
    put(i, k.map_or(u32::MAX, |k| k as u32));
    put(exists, k.is_some() as i32);
    S_OK
}

unsafe extern "C" fn font_from_face(this: &Collection, face: usize, o: *mut usize) -> u32 {
    if !is_of(face, &FACE_VTBL) {
        return out(o, Err(E_INVALIDARG));
    }
    let font = unsafe { (*(face as *const Face)).v };
    let at = this.v.families.iter().position(|f| f.fonts.iter().any(|&f| core::ptr::eq(f, font)));
    out(o, at.map(|at| make(&FONT_VTBL, FontAt { family: FamilyAt { fonts: this.v, at }, font })).ok_or(NO_FONT))
}

com_thunks! {
    t_collection_qi => collection_qi, 12;
    t_unref_collection => unref::<&'static Fonts>, 4;
    t_family_count => family_count, 4;
    t_get_family => get_family, 12;
    t_find_family => find_family, 16;
    t_font_from_face => font_from_face, 12;
}

static COLLECTION_VTBL: Vtbl<7> = Vtbl([t_collection_qi, t_addref, t_unref_collection, t_family_count, t_get_family, t_find_family, t_font_from_face]);

// ---- IDWriteFontFamily and IDWriteFontList ----

#[derive(Clone, Copy)]
pub struct FamilyAt {
    fonts: &'static Fonts,
    at: usize,
}

impl FamilyAt {
    fn get(&self) -> &'static fonts::Family {
        &self.fonts.families[self.at]
    }

    /// Its fonts, the best match first: the slant, then the weight.
    fn matching(&self, weight: u32, style: u32) -> Vec<&'static Font> {
        let mut v = self.get().fonts.clone();
        v.sort_by_key(|f| ((f.face.italic != (style != 0)) as i32, (f.face.weight - weight as i32).abs()));
        v
    }
}

type Family = Obj<FamilyAt>;

/// A list of fonts of a family (GetMatchingFonts).
pub struct List {
    family: FamilyAt,
    fonts: Vec<&'static Font>,
}

unsafe extern "C" fn family_qi(this: usize, iid: *const Guid, o: *mut usize) -> u32 {
    query_self(this, iid, o, &[IID_LIST, IID_FAMILY], "IDWriteFontFamily")
}

unsafe extern "C" fn family_collection(this: &Family, o: *mut usize) -> u32 {
    out(o, Ok(make(&COLLECTION_VTBL, this.v.fonts)))
}

unsafe extern "C" fn font_count(this: &Family) -> u32 {
    this.v.get().fonts.len() as u32
}

unsafe extern "C" fn get_font(this: &Family, i: u32, o: *mut usize) -> u32 {
    let f = this.v.get().fonts.get(i as usize);
    out(o, f.map(|&font| make(&FONT_VTBL, FontAt { family: this.v, font })).ok_or(E_INVALIDARG))
}

unsafe extern "C" fn family_names(this: &Family, o: *mut usize) -> u32 {
    out(o, Ok(make(&STRINGS_VTBL, this.v.get().name.clone())))
}

unsafe extern "C" fn first_matching(this: &Family, weight: u32, _stretch: u32, style: u32, o: *mut usize) -> u32 {
    let f = this.v.matching(weight, style).first().copied();
    out(o, f.map(|font| make(&FONT_VTBL, FontAt { family: this.v, font })).ok_or(NO_FONT))
}

unsafe extern "C" fn matching(this: &Family, weight: u32, _stretch: u32, style: u32, o: *mut usize) -> u32 {
    out(o, Ok(make(&LIST_VTBL, List { family: this.v, fonts: this.v.matching(weight, style) })))
}

unsafe extern "C" fn list_qi(this: usize, iid: *const Guid, o: *mut usize) -> u32 {
    query_self(this, iid, o, &[IID_LIST], "IDWriteFontList")
}

unsafe extern "C" fn list_collection(this: &Obj<List>, o: *mut usize) -> u32 {
    out(o, Ok(make(&COLLECTION_VTBL, this.v.family.fonts)))
}

unsafe extern "C" fn list_count(this: &Obj<List>) -> u32 {
    this.v.fonts.len() as u32
}

unsafe extern "C" fn list_font(this: &Obj<List>, i: u32, o: *mut usize) -> u32 {
    let f = this.v.fonts.get(i as usize);
    out(o, f.map(|&font| make(&FONT_VTBL, FontAt { family: this.v.family, font })).ok_or(E_INVALIDARG))
}

com_thunks! {
    t_family_qi => family_qi, 12;
    t_unref_family => unref::<FamilyAt>, 4;
    t_family_collection => family_collection, 8;
    t_font_count => font_count, 4;
    t_get_font => get_font, 12;
    t_family_names => family_names, 8;
    t_first_matching => first_matching, 20;
    t_matching => matching, 20;
    t_list_qi => list_qi, 12;
    t_unref_list => unref::<List>, 4;
    t_list_collection => list_collection, 8;
    t_list_count => list_count, 4;
    t_list_font => list_font, 12;
}

static FAMILY_VTBL: Vtbl<9> = Vtbl([t_family_qi, t_addref, t_unref_family, t_family_collection, t_font_count, t_get_font, t_family_names, t_first_matching, t_matching]);
static LIST_VTBL: Vtbl<6> = Vtbl([t_list_qi, t_addref, t_unref_list, t_list_collection, t_list_count, t_list_font]);

// ---- IDWriteFont ----

pub struct FontAt {
    family: FamilyAt,
    font: &'static Font,
}

type FontObj = Obj<FontAt>;

unsafe extern "C" fn font_qi(this: usize, iid: *const Guid, o: *mut usize) -> u32 {
    query_self(this, iid, o, &[IID_FONT], "IDWriteFont")
}

unsafe extern "C" fn font_family(this: &FontObj, o: *mut usize) -> u32 {
    out(o, Ok(make(&FAMILY_VTBL, this.v.family)))
}

unsafe extern "C" fn font_weight(this: &FontObj) -> u32 {
    this.v.font.face.weight as u32
}

/// DWRITE_FONT_STRETCH_NORMAL.
unsafe extern "C" fn font_stretch(_this: usize) -> u32 {
    5
}

/// DWRITE_FONT_STYLE_NORMAL or _ITALIC.
unsafe extern "C" fn font_style(this: &FontObj) -> u32 {
    if this.v.font.face.italic { 2 } else { 0 }
}

unsafe extern "C" fn font_symbol(this: &FontObj) -> i32 {
    (this.v.font.face.charset == 2) as i32
}

/// "Regular", "Bold", "Italic", "Bold Italic".
fn face_name(f: &Font) -> Vec<u16> {
    let s = match (f.face.weight >= 600, f.face.italic) {
        (false, false) => "Regular",
        (true, false) => "Bold",
        (false, true) => "Italic",
        (true, true) => "Bold Italic",
    };
    s.encode_utf16().collect()
}

unsafe extern "C" fn face_names(this: &FontObj, o: *mut usize) -> u32 {
    out(o, Ok(make(&STRINGS_VTBL, face_name(this.v.font))))
}

/// GetInformationalStrings(id, strings, exists): the family (11), the
/// style (12) and the full name (16).
unsafe extern "C" fn informational(this: &FontObj, id: u32, o: *mut usize, exists: *mut i32) -> u32 {
    let s = match id {
        11 => Some(this.v.font.face.family.clone()),
        12 => Some(face_name(this.v.font)),
        16 => Some(this.v.font.face.full_name.clone()),
        _ => None,
    };
    put(exists, s.is_some() as i32);
    put(o, s.map_or(0, |s| make(&STRINGS_VTBL, s)));
    S_OK
}

unsafe extern "C" fn no_simulations(_this: usize) -> u32 {
    0
}

unsafe extern "C" fn font_metrics(this: &FontObj, m: *mut [u16; 10]) {
    put(m, metrics(this.v.font));
}

unsafe extern "C" fn has_character(this: &FontObj, c: u32, exists: *mut i32) -> u32 {
    put(exists, (this.v.font.glyph(c) != 0) as i32);
    S_OK
}

unsafe extern "C" fn font_face(this: &FontObj, o: *mut usize) -> u32 {
    out(o, Ok(make(&FACE_VTBL, this.v.font)))
}

com_thunks! {
    t_font_qi => font_qi, 12;
    t_unref_font => unref::<FontAt>, 4;
    t_font_family => font_family, 8;
    t_font_weight => font_weight, 4;
    t_font_stretch => font_stretch, 4;
    t_font_style => font_style, 4;
    t_font_symbol => font_symbol, 4;
    t_face_names => face_names, 8;
    t_informational => informational, 16;
    t_no_simulations => no_simulations, 4;
    t_font_metrics => font_metrics, 8;
    t_has_character => has_character, 12;
    t_font_face => font_face, 8;
}

static FONT_VTBL: Vtbl<14> = Vtbl([
    t_font_qi,
    t_addref,
    t_unref_font,
    t_font_family,
    t_font_weight,
    t_font_stretch,
    t_font_style,
    t_font_symbol,
    t_face_names,
    t_informational,
    t_no_simulations,
    t_font_metrics,
    t_has_character,
    t_font_face,
]);

// ---- IDWriteFontFace ----

type Face = Obj<&'static Font>;

/// DWRITE_FONT_METRICS (16-bit numbers all).
fn metrics(f: &Font) -> [u16; 10] {
    let g = |tag: &[u8; 4], o: usize| f.table(tag).and_then(|t| be16(t, o)).unwrap_or(0);
    let units = g(b"head", 18).max(1);
    let or = |v: u16, d: u32| if v != 0 { v } else { (units as u32 * d / 100) as u16 };
    [
        units,
        g(b"hhea", 4),
        (g(b"hhea", 6) as i16).unsigned_abs(),
        g(b"hhea", 8),
        or(g(b"OS/2", 88), 70),
        or(g(b"OS/2", 86), 50),
        g(b"post", 8),
        or(g(b"post", 10), 5),
        g(b"OS/2", 28),
        or(g(b"OS/2", 26), 5),
    ]
}

/// DWRITE_GLYPH_METRICS of a glyph (its box is not looked at: no side
/// bearings but the left).
fn glyph_metrics(f: &Font, g: u16) -> [i32; 7] {
    let n = f.table(b"hhea").and_then(|t| be16(t, 34)).unwrap_or(1).max(1) as usize;
    let (g, last) = (g as usize, n - 1);
    let t = f.table(b"hmtx").unwrap_or(&[]);
    let advance = be16(t, 4 * g.min(last)).unwrap_or(0) as i32;
    let left = if g < n { be16(t, 4 * g + 2) } else { be16(t, 4 * n + 2 * (g - n)) }.unwrap_or(0) as i16 as i32;
    let m = metrics(f);
    let (up, down) = (m[1] as i32, m[2] as i32);
    [left, advance, 0, 0, up + down, 0, up]
}

unsafe extern "C" fn face_qi(this: usize, iid: *const Guid, o: *mut usize) -> u32 {
    query_self(this, iid, o, &[IID_FACE], "IDWriteFontFace")
}

/// DWRITE_FONT_FACE_TYPE: CFF 0, TRUETYPE 1.
unsafe extern "C" fn face_type(this: &Face) -> u32 {
    !this.v.is_cff() as u32
}

unsafe extern "C" fn face_files(this: &Face, n: *mut u32, o: *mut usize) -> u32 {
    if n.is_null() {
        return E_INVALIDARG;
    }
    if !o.is_null() {
        if unsafe { n.read_unaligned() } == 0 {
            return E_INVALIDARG;
        }
        put(o, make(&FILE_VTBL, this.v.path.clone()));
    }
    put(n, 1);
    S_OK
}

unsafe extern "C" fn face_index(this: &Face) -> u32 {
    this.v.index
}

unsafe extern "C" fn face_symbol(this: &Face) -> i32 {
    (this.v.face.charset == 2) as i32
}

unsafe extern "C" fn face_metrics(this: &Face, m: *mut [u16; 10]) {
    put(m, metrics(this.v));
}

unsafe extern "C" fn glyph_count(this: &Face) -> u32 {
    this.v.table(b"maxp").and_then(|t| be16(t, 4)).unwrap_or(0) as u32
}

unsafe extern "C" fn design_metrics(this: &Face, g: *const u16, n: u32, m: *mut [i32; 7], _sideways: i32) -> u32 {
    if n > 0 && (g.is_null() || m.is_null()) {
        return E_INVALIDARG;
    }
    for i in 0..n as usize {
        put(unsafe { m.add(i) }, glyph_metrics(this.v, unsafe { g.add(i).read_unaligned() }));
    }
    S_OK
}

unsafe extern "C" fn glyph_indices(this: &Face, c: *const u32, n: u32, g: *mut u16) -> u32 {
    if n > 0 && (c.is_null() || g.is_null()) {
        return E_INVALIDARG;
    }
    for i in 0..n as usize {
        put(unsafe { g.add(i) }, this.v.glyph(unsafe { c.add(i).read_unaligned() }));
    }
    S_OK
}

/// TryGetFontTable(tag, data, size, context, exists).
unsafe extern "C" fn font_table(this: &Face, tag: u32, data: *mut *const u8, n: *mut u32, ctx: *mut *mut c_void, exists: *mut i32) -> u32 {
    let t = this.v.table(&tag.to_le_bytes());
    put(data, t.map_or(core::ptr::null(), |t| t.as_ptr()));
    put(n, t.map_or(0, |t| t.len() as u32));
    put(ctx, core::ptr::null_mut());
    put(exists, t.is_some() as i32);
    S_OK
}

/// (The tables stay in memory.)
unsafe extern "C" fn release_table(_this: usize, _ctx: usize) {}

unsafe extern "C" fn gdi_metrics(this: &Face, _em: u32, _ppd: u32, _m: usize, m: *mut [u16; 10]) -> u32 {
    put(m, metrics(this.v));
    S_OK
}

unsafe extern "C" fn gdi_glyph_metrics(this: &Face, _em: u32, _ppd: u32, _x: usize, _natural: i32, g: *const u16, n: u32, m: *mut [i32; 7], sideways: i32) -> u32 {
    unsafe { design_metrics(this, g, n, m, sideways) }
}

com_thunks! {
    t_face_qi => face_qi, 12;
    t_unref_face => unref::<&'static Font>, 4;
    t_face_type => face_type, 4;
    t_face_files => face_files, 12;
    t_face_index => face_index, 4;
    t_face_symbol => face_symbol, 4;
    t_face_metrics => face_metrics, 8;
    t_glyph_count => glyph_count, 4;
    t_design_metrics => design_metrics, 20;
    t_glyph_indices => glyph_indices, 16;
    t_font_table => font_table, 24;
    t_release_table => release_table, 8;
    t_run_outline => run_outline, 40;
    t_rendering_mode => rendering_mode, 24;
    t_gdi_metrics => gdi_metrics, 20;
    t_gdi_glyph_metrics => gdi_glyph_metrics, 36;
}

static FACE_VTBL: Vtbl<18> = Vtbl([
    t_face_qi,
    t_addref,
    t_unref_face,
    t_face_type,
    t_face_files,
    t_face_index,
    t_no_simulations,
    t_face_symbol,
    t_face_metrics,
    t_glyph_count,
    t_design_metrics,
    t_glyph_indices,
    t_font_table,
    t_release_table,
    t_run_outline,
    t_rendering_mode,
    t_gdi_metrics,
    t_gdi_glyph_metrics,
]);

// ---- IDWriteFontFile (its name with a NUL, which is its key too), the
// local files' loader and their streams ----

type FileObj = Obj<Vec<u16>>;

unsafe extern "C" fn file_qi(this: usize, iid: *const Guid, o: *mut usize) -> u32 {
    query_self(this, iid, o, &[IID_FILE], "IDWriteFontFile")
}

unsafe extern "C" fn file_key(this: &FileObj, key: *mut *const u16, n: *mut u32) -> u32 {
    put(key, this.v.as_ptr());
    put(n, 2 * this.v.len() as u32);
    S_OK
}

unsafe extern "C" fn file_loader(_this: usize, o: *mut usize) -> u32 {
    out(o, Ok(make(&LOADER_VTBL, ())))
}

/// Analyze(supported, file type, face type, faces).
unsafe extern "C" fn analyze(this: &FileObj, ok: *mut i32, file: *mut u32, face: *mut u32, n: *mut u32) -> u32 {
    let f = fonts::of_file(&this.v);
    let cff = f.first().is_some_and(|f| f.is_cff());
    // Unknown (0, 6), a collection (3, 2), CFF (1, 0) or TrueType (2, 1).
    let (a, b) = match f.len() {
        0 => (0, 6),
        1 if cff => (1, 0),
        1 => (2, 1),
        _ => (3, 2),
    };
    put(ok, !f.is_empty() as i32);
    put(file, a);
    put(face, b);
    put(n, f.len() as u32);
    S_OK
}

/// The name in a key of file_key's.
fn key_path(key: *const u16, n: u32) -> Option<Vec<u16>> {
    let v = wstr(key)?;
    (2 * v.len() == n as usize).then_some(v)
}

unsafe extern "C" fn loader_qi(this: usize, iid: *const Guid, o: *mut usize) -> u32 {
    query_self(this, iid, o, &[IID_LOADER, IID_LOCAL_LOADER], "IDWriteLocalFontFileLoader")
}

unsafe extern "C" fn stream_from_key(_this: usize, key: *const u16, n: u32, o: *mut usize) -> u32 {
    let f = key_path(key, n).ok_or(E_INVALIDARG).and_then(|p| fonts::of_file(&p).first().copied().ok_or(FILE_FORMAT));
    out(o, f.map(|f| make(&STREAM_VTBL, f)))
}

unsafe extern "C" fn path_length(_this: usize, key: *const u16, n: u32, len: *mut u32) -> u32 {
    let Some(p) = key_path(key, n) else { return E_INVALIDARG };
    put(len, p.len() as u32 - 1);
    S_OK
}

unsafe extern "C" fn path_from_key(_this: usize, key: *const u16, n: u32, buf: *mut u16, size: u32) -> u32 {
    key_path(key, n).map_or(E_INVALIDARG, |p| copy(&p, buf, size))
}

unsafe extern "C" fn time_from_key(_this: usize, key: *const u16, n: u32, t: *mut u64) -> u32 {
    let Some(p) = key_path(key, n) else { return E_INVALIDARG };
    put(t, fonts::written(&p));
    S_OK
}

unsafe extern "C" fn stream_qi(this: usize, iid: *const Guid, o: *mut usize) -> u32 {
    query_self(this, iid, o, &[IID_STREAM], "IDWriteFontFileStream")
}

unsafe extern "C" fn fragment(this: &Face, p: *mut *const u8, at: u64, n: u64, ctx: *mut *mut c_void) -> u32 {
    let d = this.v.data().map_or(&[][..], |d| d.bytes);
    let part = at.checked_add(n).filter(|&e| e <= d.len() as u64).map(|e| &d[at as usize..e as usize]);
    put(p, part.map_or(core::ptr::null(), |b| b.as_ptr()));
    put(ctx, core::ptr::null_mut());
    if part.is_some() { S_OK } else { E_FAIL }
}

unsafe extern "C" fn stream_size(this: &Face, n: *mut u64) -> u32 {
    let Some(d) = this.v.data() else { return E_FAIL };
    put(n, d.bytes.len() as u64);
    S_OK
}

unsafe extern "C" fn stream_time(this: &Face, t: *mut u64) -> u32 {
    put(t, fonts::written(&this.v.path));
    S_OK
}

com_thunks! {
    t_file_qi => file_qi, 12;
    t_unref_file => unref::<Vec<u16>>, 4;
    t_file_key => file_key, 12;
    t_file_loader => file_loader, 8;
    t_analyze => analyze, 20;
    t_loader_qi => loader_qi, 12;
    t_stream_from_key => stream_from_key, 16;
    t_path_length => path_length, 16;
    t_path_from_key => path_from_key, 20;
    t_time_from_key => time_from_key, 16;
    t_stream_qi => stream_qi, 12;
    t_fragment => fragment, 28;
    t_stream_size => stream_size, 8;
    t_stream_time => stream_time, 8;
}

static FILE_VTBL: Vtbl<6> = Vtbl([t_file_qi, t_addref, t_unref_file, t_file_key, t_file_loader, t_analyze]);
static LOADER_VTBL: Vtbl<7> = Vtbl([t_loader_qi, t_addref, t_unref_factory, t_stream_from_key, t_path_length, t_path_from_key, t_time_from_key]);
static STREAM_VTBL: Vtbl<7> = Vtbl([t_stream_qi, t_addref, t_unref_face, t_fragment, t_release_table, t_stream_size, t_stream_time]);

// ---- IDWriteLocalizedStrings: one string, in US English ----

type Strings = Obj<Vec<u16>>;
const LOCALE: &str = "en-us";

/// A string with its NUL into a caller's buffer.
fn copy(s: &[u16], buf: *mut u16, size: u32) -> u32 {
    if buf.is_null() {
        return E_INVALIDARG;
    }
    if (size as usize) < s.len() {
        if size > 0 {
            put(buf, 0);
        }
        return INSUFFICIENT_BUFFER;
    }
    s.iter().enumerate().for_each(|(i, &c)| put(unsafe { buf.add(i) }, c));
    S_OK
}

unsafe extern "C" fn strings_qi(this: usize, iid: *const Guid, o: *mut usize) -> u32 {
    query_self(this, iid, o, &[IID_STRINGS], "IDWriteLocalizedStrings")
}

unsafe extern "C" fn strings_count(_this: usize) -> u32 {
    1
}

unsafe extern "C" fn find_locale(_this: usize, name: *const u16, i: *mut u32, exists: *mut i32) -> u32 {
    let Some(n) = wstr(name) else { return E_INVALIDARG };
    let en = fonts::same(&n[..n.len() - 1], &LOCALE.encode_utf16().collect::<Vec<_>>());
    put(i, if en { 0 } else { u32::MAX });
    put(exists, en as i32);
    S_OK
}

unsafe extern "C" fn locale_length(_this: usize, i: u32, n: *mut u32) -> u32 {
    put(n, if i == 0 { LOCALE.len() as u32 } else { u32::MAX });
    if i == 0 { S_OK } else { E_INVALIDARG }
}

unsafe extern "C" fn locale_name(_this: usize, i: u32, buf: *mut u16, size: u32) -> u32 {
    if i != 0 {
        return E_INVALIDARG;
    }
    copy(&LOCALE.encode_utf16().chain([0]).collect::<Vec<_>>(), buf, size)
}

unsafe extern "C" fn string_length(this: &Strings, i: u32, n: *mut u32) -> u32 {
    put(n, if i == 0 { this.v.len() as u32 } else { u32::MAX });
    if i == 0 { S_OK } else { E_INVALIDARG }
}

unsafe extern "C" fn get_string(this: &Strings, i: u32, buf: *mut u16, size: u32) -> u32 {
    if i != 0 {
        return E_INVALIDARG;
    }
    copy(&this.v.iter().copied().chain([0]).collect::<Vec<_>>(), buf, size)
}

com_thunks! {
    t_strings_qi => strings_qi, 12;
    t_strings_count => strings_count, 4;
    t_find_locale => find_locale, 16;
    t_locale_length => locale_length, 12;
    t_locale_name => locale_name, 16;
    t_string_length => string_length, 12;
    t_get_string => get_string, 16;
}

static STRINGS_VTBL: Vtbl<9> = Vtbl([t_strings_qi, t_addref, t_unref_file, t_strings_count, t_find_locale, t_locale_length, t_locale_name, t_string_length, t_get_string]);

// ---- IDWriteFontFallback ----

unsafe extern "C" fn fallback_qi(this: usize, iid: *const Guid, o: *mut usize) -> u32 {
    query_self(this, iid, o, &[IID_FALLBACK], "IDWriteFontFallback")
}

/// MapCharacters(source, position, length, collection, family, weight,
/// style, stretch, mapped length, font, scale): the font for the text's
/// start and how much of it that font has. The family asked for comes
/// first, then the sans serif one, then whatever has the character.
unsafe extern "C" fn map_characters(_this: usize, source: usize, at: u32, n: u32, _collection: usize, family: *const u16, weight: u32, style: u32, _stretch: u32, mapped: *mut u32, o: *mut usize, scale: *mut f32) -> u32 {
    put(o, 0);
    put(mapped, 0);
    put(scale, 1.0);
    if source == 0 || o.is_null() || mapped.is_null() {
        return E_INVALIDARG;
    }
    let (mut p, mut have) = (0usize, 0u32);
    // GetTextAtPosition
    let r = call(source, 3, &[at as usize, addr(&mut p), addr(&mut have)]);
    if failed(r) {
        return r;
    }
    let len = n.min(have) as usize;
    if p == 0 || len == 0 {
        return S_OK;
    }
    let text: Vec<u16> = (0..len).map(|i| unsafe { (p as *const u16).add(i).read_unaligned() }).collect();
    let chars: Vec<(u32, u32)> = char::decode_utf16(text.iter().copied()).map(|c| c.map_or((0xfffd, 1), |c| (c as u32, c.len_utf16() as u32))).collect();
    let fonts = fonts::system(false);
    let first = [wstr(family).map(|mut f| (f.pop(), f).1), Some("Arial".encode_utf16().collect())];
    let order = first.iter().flatten().filter_map(|f| fonts.find(f)).chain(0..fonts.families.len());
    for k in order {
        let fam = FamilyAt { fonts, at: k };
        let Some(&font) = fam.matching(weight, style).first() else { continue };
        let run: u32 = chars.iter().take_while(|c| font.glyph(c.0) != 0).map(|c| c.1).sum();
        if run > 0 {
            put(mapped, run);
            return out(o, Ok(make(&FONT_VTBL, FontAt { family: fam, font })));
        }
    }
    // Nothing has it.
    put(mapped, chars[0].1);
    S_OK
}

com_thunks! {
    t_fallback_qi => fallback_qi, 12;
    t_map_characters => map_characters, 48;
}

static FALLBACK_VTBL: Vtbl<4> = Vtbl([t_fallback_qi, t_addref, t_unref_factory, t_map_characters]);

