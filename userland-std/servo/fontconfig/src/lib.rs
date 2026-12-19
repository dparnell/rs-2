//! The functions of fontconfig that Servo's font list calls, over the
//! TrueType fonts in the boot drive's PSFONTS folder (and the folders in
//! RS2_FONTS, separated by semicolons). Their families have their own names
//! and, for the Liberation fonts, also those of the fonts they stand for,
//! unless those are there themselves. Nothing here reads configuration.

#![allow(non_snake_case, clippy::missing_safety_doc)]

use std::ffi::{CStr, CString, c_char, c_int, c_void};
use std::path::PathBuf;
use std::sync::OnceLock;

const MATCH: c_int = 0;
const NO_MATCH: c_int = 1;
const TYPE_MISMATCH: c_int = 2;
const NO_ID: c_int = 3;

enum Value {
    Integer(c_int),
    String(CString),
}

#[derive(Default)]
pub struct Pattern(Vec<(CString, Value)>);

impl Pattern {
    fn set(&mut self, name: &CStr, v: Value) {
        self.0.push((name.into(), v));
    }
    fn get(&self, name: &CStr, n: c_int) -> Result<&Value, c_int> {
        let mut of_name = self.0.iter().filter(|e| *e.0 == *name).peekable();
        if of_name.peek().is_none() {
            return Err(NO_MATCH);
        }
        of_name.nth(n as usize).map(|e| &e.1).ok_or(NO_ID)
    }
    fn families(&self) -> impl Iterator<Item = &CStr> {
        self.0.iter().filter_map(|(n, v)| match v {
            Value::String(s) if **n == *c"family" => Some(&**s),
            _ => None,
        })
    }
    fn has_family(&self, name: &CStr) -> bool {
        self.families().any(|f| f.to_bytes().eq_ignore_ascii_case(name.to_bytes()))
    }
    fn copy(&self) -> Pattern {
        let value = |v: &Value| match v {
            Value::Integer(i) => Value::Integer(*i),
            Value::String(s) => Value::String(s.clone()),
        };
        Pattern(self.0.iter().map(|(n, v)| (n.clone(), value(v))).collect())
    }
}

/// FcFontSet.
#[repr(C)]
pub struct FontSet {
    nfont: c_int,
    sfont: c_int,
    fonts: *mut *mut Pattern,
}

fn font_set(fonts: Vec<*mut Pattern>) -> FontSet {
    let fonts = Box::leak(fonts.into_boxed_slice());
    FontSet { nfont: fonts.len() as c_int, sfont: fonts.len() as c_int, fonts: fonts.as_mut_ptr() }
}

/// The system's fonts. They are never changed or freed.
struct Fonts(FontSet);
unsafe impl Send for Fonts {}
unsafe impl Sync for Fonts {}

const STAND_INS: [(&CStr, &[&CStr]); 3] = [
    (c"Liberation Sans", &[c"Arial", c"Helvetica"]),
    (c"Liberation Serif", &[c"Times New Roman", c"Times"]),
    (c"Liberation Mono", &[c"Courier New", c"Courier"]),
];

fn folders() -> Vec<PathBuf> {
    // QSV_BOOT_DRIVE: 1 is A:.
    let mut drive = 3u32;
    unsafe { rs2libc::sys::DosQuerySysInfo(5, 5, &mut drive, 4) };
    let mut v = vec![PathBuf::from(format!("{}:/PSFONTS", (b'A' + (drive.clamp(1, 26) - 1) as u8) as char))];
    if let Ok(more) = std::env::var("RS2_FONTS") {
        v.extend(more.split(';').filter(|s| !s.is_empty()).map(PathBuf::from));
    }
    v
}

fn read_face(data: &[u8], index: u32, path: &CStr) -> Option<Pattern> {
    let face = ttf_parser::Face::parse(data, index).ok()?;
    let mut p = Pattern::default();
    use ttf_parser::name_id::{FAMILY, TYPOGRAPHIC_FAMILY};
    for id in [TYPOGRAPHIC_FAMILY, FAMILY] {
        for name in face.names().into_iter().filter(|n| n.name_id == id && n.is_unicode()) {
            if let Some(Ok(s)) = name.to_string().map(CString::new) {
                if !p.has_family(&s) {
                    p.set(c"family", Value::String(s));
                }
            }
        }
    }
    p.families().next()?;
    // fontconfig's scale for OS/2's usWeightClass.
    const WEIGHTS: [(f32, f32); 10] =
        [(0., 0.), (100., 0.), (200., 40.), (300., 50.), (400., 80.), (500., 100.), (600., 180.), (700., 200.), (800., 205.), (900., 210.)];
    let w = (face.weight().to_number() as f32).min(1000.);
    let i = WEIGHTS.iter().rposition(|e| e.0 <= w).unwrap_or(0);
    let weight = match WEIGHTS.get(i + 1) {
        Some(next) => WEIGHTS[i].1 + (w - WEIGHTS[i].0) / (next.0 - WEIGHTS[i].0) * (next.1 - WEIGHTS[i].1),
        None => 210. + (w - 900.) / 20.,
    };
    let width = [50, 63, 75, 87, 100, 113, 125, 150, 200][(face.width().to_number() as usize).clamp(1, 9) - 1];
    let slant = if face.is_italic() { 100 } else if face.is_oblique() { 110 } else { 0 };
    p.set(c"weight", Value::Integer(weight.round() as c_int));
    p.set(c"width", Value::Integer(width));
    p.set(c"slant", Value::Integer(slant));
    p.set(c"index", Value::Integer(index as c_int));
    p.set(c"file", Value::String(path.into()));
    let format = if face.tables().glyf.is_some() { c"TrueType" } else { c"CFF" };
    p.set(c"fontformat", Value::String(format.into()));
    Some(p)
}

fn read_fonts() -> Vec<Pattern> {
    let mut v = Vec::new();
    for folder in folders() {
        let Ok(files) = std::fs::read_dir(&folder) else { continue };
        let mut files: Vec<PathBuf> = files.flatten().map(|e| e.path()).collect();
        files.sort();
        for f in files {
            let ext = f.extension().map(|e| e.to_ascii_lowercase()).unwrap_or_default();
            if !["ttf", "ttc", "otf"].iter().any(|e| ext == *e) {
                continue;
            }
            let (Ok(data), Some(Ok(path))) = (std::fs::read(&f), f.to_str().map(CString::new)) else { continue };
            let n = ttf_parser::fonts_in_collection(&data).unwrap_or(1);
            v.extend((0..n).filter_map(|i| read_face(&data, i, &path)));
        }
    }
    for (font, others) in STAND_INS {
        for other in others {
            if !v.iter().any(|p| p.has_family(other)) {
                v.iter_mut().filter(|p| p.has_family(font)).for_each(|p| p.set(c"family", Value::String((*other).into())));
            }
        }
    }
    v
}

fn fonts() -> &'static FontSet {
    static FONTS: OnceLock<Fonts> = OnceLock::new();
    &FONTS.get_or_init(|| Fonts(font_set(read_fonts().into_iter().map(|p| Box::into_raw(Box::new(p))).collect()))).0
}

fn all(set: &FontSet) -> &[*mut Pattern] {
    unsafe { std::slice::from_raw_parts(set.fonts, set.nfont as usize) }
}

// ---- The C interface ----

#[unsafe(no_mangle)]
pub extern "C" fn FcConfigGetCurrent() -> *mut c_void {
    std::ptr::from_ref(fonts()).cast_mut().cast()
}

#[unsafe(no_mangle)]
pub extern "C" fn FcConfigGetFonts(_config: *mut c_void, _set: c_int) -> *mut FontSet {
    std::ptr::from_ref(fonts()).cast_mut()
}

#[unsafe(no_mangle)]
pub extern "C" fn FcConfigSubstitute(_config: *mut c_void, _p: *mut Pattern, _kind: c_int) -> c_int {
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn FcDefaultSubstitute(_p: *mut Pattern) {}

#[unsafe(no_mangle)]
pub extern "C" fn FcPatternCreate() -> *mut Pattern {
    Box::into_raw(Box::default())
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FcPatternDestroy(p: *mut Pattern) {
    if !p.is_null() {
        drop(unsafe { Box::from_raw(p) });
    }
}

/// Only a family name, no ":property=value".
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FcNameParse(name: *const u8) -> *mut Pattern {
    let mut p = Pattern::default();
    p.set(c"family", Value::String(unsafe { CStr::from_ptr(name.cast()) }.into()));
    Box::into_raw(Box::new(p))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FcPatternAddString(p: *mut Pattern, object: *const c_char, s: *const u8) -> c_int {
    unsafe { (*p).set(CStr::from_ptr(object), Value::String(CStr::from_ptr(s.cast()).into())) };
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FcPatternGetString(p: *const Pattern, object: *const c_char, n: c_int, s: *mut *const u8) -> c_int {
    unsafe {
        match (*p).get(CStr::from_ptr(object), n) {
            Ok(Value::String(v)) => {
                *s = v.as_ptr().cast();
                MATCH
            }
            Ok(_) => TYPE_MISMATCH,
            Err(e) => e,
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FcPatternGetInteger(p: *const Pattern, object: *const c_char, n: c_int, i: *mut c_int) -> c_int {
    unsafe {
        match (*p).get(CStr::from_ptr(object), n) {
            Ok(Value::Integer(v)) => {
                *i = *v;
                MATCH
            }
            Ok(_) => TYPE_MISMATCH,
            Err(e) => e,
        }
    }
}

/// Object sets say which properties FcFontSetList copies: we copy all.
#[unsafe(no_mangle)]
pub extern "C" fn FcObjectSetCreate() -> *mut c_void {
    std::ptr::NonNull::<c_void>::dangling().as_ptr()
}

#[unsafe(no_mangle)]
pub extern "C" fn FcObjectSetAdd(_set: *mut c_void, _object: *const c_char) -> c_int {
    1
}

#[unsafe(no_mangle)]
pub extern "C" fn FcObjectSetDestroy(_set: *mut c_void) {}

/// The fonts of the pattern's family.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FcFontSetList(
    _config: *mut c_void,
    sets: *mut *mut FontSet,
    nsets: c_int,
    p: *mut Pattern,
    _objects: *mut c_void,
) -> *mut FontSet {
    let (p, sets) = unsafe { (&*p, std::slice::from_raw_parts(sets, nsets as usize)) };
    let mut found = Vec::new();
    for set in sets {
        for &f in all(unsafe { &**set }) {
            let f = unsafe { &*f };
            if p.families().all(|n| f.has_family(n)) {
                found.push(Box::into_raw(Box::new(f.copy())));
            }
        }
    }
    Box::into_raw(Box::new(font_set(found)))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FcFontSetDestroy(set: *mut FontSet) {
    unsafe {
        let set = Box::from_raw(set);
        let fonts = Box::from_raw(std::ptr::slice_from_raw_parts_mut(set.fonts, set.nfont as usize));
        fonts.iter().for_each(|&p| FcPatternDestroy(p));
    }
}

/// The font for the first of the pattern's families that is there; for
/// others, "serif" and so on, the Liberation font of that kind.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FcFontMatch(_config: *mut c_void, p: *mut Pattern, result: *mut c_int) -> *mut Pattern {
    let p = unsafe { &*p };
    let find = |name: &CStr| all(fonts()).iter().map(|&f| unsafe { &*f }).find(|f| f.has_family(name));
    let found = p.families().find_map(find).or_else(|| {
        find(match p.families().next().map(CStr::to_bytes) {
            Some(b"serif") => c"Liberation Serif",
            Some(b"monospace") => c"Liberation Mono",
            _ => c"Liberation Sans",
        })
    });
    let found = found.or_else(|| all(fonts()).first().map(|&f| unsafe { &*f }));
    unsafe { *result = if found.is_some() { MATCH } else { NO_MATCH } };
    found.map_or(std::ptr::null_mut(), |f| Box::into_raw(Box::new(f.copy())))
}
