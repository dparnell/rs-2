//! Font families, fonts, string formats, and text: laid out by the
//! faces' design widths (so that it takes the same room at any size),
//! its glyphs drawn as the shapes they are.
//!
//! The faces are GDI's TrueType ones: their metrics and outlines are
//! asked for at an em of 2048 and kept.

use alloc::collections::BTreeMap;
use alloc::rc::Rc;

use gdip::geom::{Figure, Path};
use gdip::region::Region;

use crate::brush::Brush;
use crate::graphics::Graphics;
use crate::win::*;
use crate::*;

const EM: f64 = 2048.0;

/// What is asked of a GDI face once.
struct Face {
    name: Vec<u16>,
    style: u32,
    ascent: f64,
    descent: f64,
    spacing: f64,
    /// Where lines go and how thick they are (y down).
    under: (f64, f64),
    strike: (f64, f64),
    glyphs: BTreeMap<u16, Rc<Glyph>>,
}

/// In 2048ths of the em, y down from the base line.
struct Glyph {
    advance: f64,
    path: Path,
}

struct Global<T>(core::cell::UnsafeCell<T>, core::sync::atomic::AtomicBool);
unsafe impl<T> Sync for Global<T> {}
impl<T> Global<T> {
    const fn new(v: T) -> Global<T> {
        Global(core::cell::UnsafeCell::new(v), core::sync::atomic::AtomicBool::new(false))
    }
    fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        use core::sync::atomic::Ordering::*;
        while self.1.compare_exchange_weak(false, true, Acquire, Relaxed).is_err() {
            unsafe { os2::DosSleep(0) };
        }
        let r = f(unsafe { &mut *self.0.get() });
        self.1.store(false, Release);
        r
    }
}

static FACES: Global<Vec<Face>> = Global::new(Vec::new());
/// Family names, sorted (empty: not listed yet).
static NAMES: Global<Vec<Vec<u16>>> = Global::new(Vec::new());

fn lower(s: &[u16]) -> Vec<u16> {
    s.iter().map(|&c| if (65..91).contains(&c) { c + 32 } else { c }).collect()
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

/// A DC with a face at the em of 2048.
fn with_face<T>(name: &[u16], style: u32, f: impl FnOnce(u32) -> T) -> T {
    unsafe {
        let dc = CreateCompatibleDC(0);
        let font = CreateFontIndirectW(&LogFont::new(name, -(EM as i32), style & 3));
        let old = SelectObject(dc, font);
        let r = f(dc);
        SelectObject(dc, old);
        DeleteObject(font);
        DeleteDC(dc);
        r
    }
}

impl Face {
    fn load(name: &[u16], style: u32) -> Option<Face> {
        with_face(name, style, |dc| {
            let n = unsafe { GetOutlineTextMetricsW(dc, 0, core::ptr::null_mut()) };
            if n < 216 {
                return None;
            }
            let mut m = alloc::vec![0u32; n as usize / 4 + 1];
            unsafe { GetOutlineTextMetricsW(dc, n, m.as_mut_ptr()) };
            let v = |at: usize| m[at / 4] as i32 as f64;
            let (ascent, descent) = (v(8), v(12));
            let spacing = (v(136) + libm::fabs(v(140)) + v(144)).max(ascent + descent);
            let or = |v: f64, d: f64| if v > 0.0 { v } else { d };
            Some(Face {
                name: name.to_vec(),
                style: style & 3,
                ascent,
                descent,
                spacing,
                under: (-v(196), or(v(192), 100.0)),
                strike: (-v(188), or(v(184), 100.0)),
                glyphs: BTreeMap::new(),
            })
        })
    }

    fn glyph(&mut self, c: u16) -> Rc<Glyph> {
        if let Some(g) = self.glyphs.get(&c) {
            return g.clone();
        }
        let g = Rc::new(with_face(&self.name, self.style, |dc| load_glyph(dc, c)));
        self.glyphs.insert(c, g.clone());
        g
    }
}

fn load_glyph(dc: u32, c: u16) -> Glyph {
    let one = [0x1_0000, 0, 0, 0x1_0000];
    let mut gm = [0u32; 5];
    let mut path = Path { winding: true, ..Path::default() };
    let n = unsafe { GetGlyphOutlineW(dc, c as u32, 3, &mut gm, 0, core::ptr::null_mut(), &one) };
    if n != u32::MAX && n >= 16 {
        let mut b = alloc::vec![0u32; n as usize / 4 + 1];
        unsafe { GetGlyphOutlineW(dc, c as u32, 3, &mut gm, n, b.as_mut_ptr() as _, &one) };
        outline(&b[..n as usize / 4], &mut path);
    } else {
        unsafe { GetGlyphOutlineW(dc, c as u32, 0, &mut gm, 0, core::ptr::null_mut(), &one) };
    }
    Glyph { advance: (gm[4] as u16 as i16) as f64, path }
}

/// GGO_BEZIER's curves: polygons of lines, quadratic and cubic splines.
fn outline(b: &[u32], path: &mut Path) {
    let p = |at: usize| (b[at] as i32 as f64 / 65536.0, -(b[at + 1] as i32 as f64) / 65536.0);
    let mut at = 0;
    while at + 4 <= b.len() {
        let end = (at + (b[at] as usize / 4).max(4)).min(b.len());
        let mut last = p(at + 2);
        path.fresh = true;
        let mut lines = alloc::vec![last];
        at += 4;
        while at < end {
            let (kind, n) = (b[at] & 0xffff, (b[at] >> 16) as usize);
            at += 1;
            if at + 2 * n > end || n == 0 {
                return;
            }
            let q: Vec<P> = (0..n).map(|i| p(at + 2 * i)).collect();
            at += 2 * n;
            if kind == 1 {
                lines.extend(&q);
                last = q[n - 1];
                continue;
            }
            path.lines(&lines);
            let mut curve = alloc::vec![last];
            if kind == 3 {
                curve.extend(&q[..n / 3 * 3]);
            } else {
                // Points on the curve are between the controls.
                for i in 0..n - 1 {
                    let c = q[i];
                    let e = if i + 2 == n { q[n - 1] } else { ((c.0 + q[i + 1].0) / 2.0, (c.1 + q[i + 1].1) / 2.0) };
                    let third = |a: P| (a.0 + (c.0 - a.0) * 2.0 / 3.0, a.1 + (c.1 - a.1) * 2.0 / 3.0);
                    curve.extend([third(last), third(e), e]);
                    last = e;
                }
            }
            last = *curve.last().unwrap_or(&last);
            path.beziers(&curve);
            lines = alloc::vec![last];
        }
        if lines.len() > 1 {
            path.lines(&lines);
        }
        path.close();
    }
}

/// Use a face (Err: there is none by that name).
fn face<T>(name: &[u16], style: u32, f: impl FnOnce(&mut Face) -> T) -> Option<T> {
    FACES.with(|v| {
        let i = match v.iter().position(|f| f.name == name && f.style == style & 3) {
            Some(i) => i,
            None => {
                v.push(Face::load(name, style)?);
                v.len() - 1
            }
        };
        Some(f(&mut v[i]))
    })
}

// ---- Families ----

#[derive(Clone)]
pub struct Family {
    name: Vec<u16>,
}

#[cfg(target_arch = "x86")]
core::arch::global_asm!(
    "__rs2_gdip_family:",
    "push ebp",
    "mov ebp, esp",
    "and esp, -16",
    "sub esp, 16",
    "mov eax, [ebp+8]",
    "mov [esp], eax",
    "mov eax, [ebp+16]",
    "mov [esp+4], eax",
    "mov eax, [ebp+20]",
    "mov [esp+8], eax",
    "call {f}",
    "mov esp, ebp",
    "pop ebp",
    "ret 16",
    f = sym family_found,
);
#[cfg(target_arch = "x86")]
unsafe extern "C" {
    fn __rs2_gdip_family();
}
#[cfg(target_arch = "x86_64")]
extern "C" fn __rs2_gdip_family(lf: *const LogFont, _tm: usize, kind: u32, v: *mut Vec<Vec<u16>>) -> u32 {
    family_found(lf, kind, v)
}

/// EnumFontFamiliesEx's: an ENUMLOGFONTEX, the kind of font, our list.
extern "C" fn family_found(lf: *const LogFont, kind: u32, v: *mut Vec<Vec<u16>>) -> u32 {
    let name = text(unsafe { (*lf).face.as_ptr() }, 32);
    // TrueType, and not the ones for vertical writing.
    if kind & 4 != 0 && name.first().is_some_and(|&c| c != b'@' as u16) {
        let v = unsafe { &mut *v };
        if !v.contains(&name) {
            v.push(name);
        }
    }
    1
}

fn list() -> Vec<Vec<u16>> {
    let had = NAMES.with(|n| n.clone());
    if !had.is_empty() {
        return had;
    }
    let mut v: Vec<Vec<u16>> = Vec::new();
    unsafe {
        let dc = GetDC(0);
        EnumFontFamiliesExW(dc, &LogFont::new(&[], 0, 0), __rs2_gdip_family as *const () as usize, &mut v as *mut _ as usize, 0);
        ReleaseDC(0, dc);
    }
    v.sort_by_key(|n| lower(n));
    NAMES.with(|n| *n = v.clone());
    v
}

/// The family of that name, as it is spelled. GDI's other names for its
/// faces (Tahoma, MS Shell Dlg 2) count too where they lead to TrueType.
fn family(name: &[u16]) -> Option<Family> {
    let l = lower(name);
    if let Some(n) = list().into_iter().find(|n| lower(n) == l) {
        return Some(Family { name: n });
    }
    const ALSO: &[&str] = &["tahoma", "microsoft sans serif", "verdana", "segoe ui", "trebuchet ms", "georgia", "lucida console", "lucida sans unicode", "comic sans ms", "palatino linotype", "impact", "ms shell dlg", "ms shell dlg 2"];
    if !ALSO.iter().any(|a| wide(a) == l) {
        return None;
    }
    face(name, 0, |_| Family { name: name.to_vec() })
}

fn generic(names: &[&str]) -> Option<Family> {
    names.iter().find_map(|n| family(&wide(n))).or_else(|| list().into_iter().next().map(|name| Family { name }))
}

/// A FontCollection.
pub struct Collection {
    families: Vec<Family>,
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateFontFamilyFromName(name: *const u16, c: *mut Collection, o: *mut *mut Family) -> Status {
    if name.is_null() || o.is_null() {
        return INVALID;
    }
    let name = text(name, 32);
    let f = match unsafe { c.as_ref() } {
        Some(c) => c.families.iter().find(|f| lower(&f.name) == lower(&name)).cloned(),
        None => family(&name),
    };
    match f {
        Some(f) => give(o, f),
        None => {
            trace(format_args!("no font family {}", alloc::string::String::from_utf16_lossy(&name)));
            unsafe { *o = core::ptr::null_mut() };
            NO_FAMILY
        }
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCloneFontFamily(f: *mut Family, o: *mut *mut Family) -> Status {
    give(o, get!(f).clone())
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDeleteFontFamily(f: *mut Family) -> Status {
    free(f)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetFamilyName(f: *mut Family, o: *mut u16, _lang: u32) -> Status {
    let f = get!(f);
    let Some(o) = many_mut(o, f.name.len().min(31) as i32 + 1) else { return INVALID };
    let n = o.len() - 1;
    o[..n].copy_from_slice(&f.name[..n]);
    o[n] = 0;
    OK
}

fn give_generic(o: *mut *mut Family, names: &[&str]) -> Status {
    match generic(names) {
        Some(f) => give(o, f),
        None => NO_FAMILY,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetGenericFontFamilySansSerif(o: *mut *mut Family) -> Status {
    give_generic(o, &["Microsoft Sans Serif", "Arial", "Helvetica"])
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetGenericFontFamilySerif(o: *mut *mut Family) -> Status {
    give_generic(o, &["Times New Roman", "Times"])
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetGenericFontFamilyMonospace(o: *mut *mut Family) -> Status {
    give_generic(o, &["Courier New", "Lucida Console", "Courier"])
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetEmHeight(f: *mut Family, _style: u32, o: *mut u16) -> Status {
    let _ = get!(f);
    put(o, EM as u16)
}

fn metric(f: *mut Family, style: u32, o: *mut u16, get: fn(&Face) -> f64) -> Status {
    match face(&get!(f).name, style, |f| get(f)) {
        Some(v) => put(o, libm::rint(v) as u16),
        None => NO_FAMILY,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetCellAscent(f: *mut Family, style: u32, o: *mut u16) -> Status {
    metric(f, style, o, |f| f.ascent)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetCellDescent(f: *mut Family, style: u32, o: *mut u16) -> Status {
    metric(f, style, o, |f| f.descent)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetLineSpacing(f: *mut Family, style: u32, o: *mut u16) -> Status {
    metric(f, style, o, |f| f.spacing)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipIsStyleAvailable(f: *mut Family, _style: u32, o: *mut i32) -> Status {
    let _ = get!(f);
    put(o, 1)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipNewInstalledFontCollection(o: *mut *mut Collection) -> Status {
    give(o, Collection { families: list().into_iter().map(|name| Family { name }).collect() })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipNewPrivateFontCollection(o: *mut *mut Collection) -> Status {
    give(o, Collection { families: Vec::new() })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDeletePrivateFontCollection(o: *mut *mut Collection) -> Status {
    let p = *get!(o);
    let e = free(p);
    unsafe { *o = core::ptr::null_mut() };
    e
}

impl Collection {
    /// The fonts GDI now has that it did not.
    fn new_ones(&mut self, add: impl FnOnce() -> bool) -> Status {
        let was = list();
        if !add() {
            return NO_FILE;
        }
        NAMES.with(|n| n.clear());
        self.families.extend(list().into_iter().filter(|n| !was.contains(n)).map(|name| Family { name }));
        OK
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipPrivateAddFontFile(c: *mut Collection, name: *const u16) -> Status {
    let Some(b) = read_file(&text(name, -1)) else { return NO_FILE };
    GdipPrivateAddMemoryFont(c, b.as_ptr(), b.len() as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipPrivateAddMemoryFont(c: *mut Collection, p: *const u8, n: i32) -> Status {
    get!(c).new_ones(|| {
        let mut count = 0;
        unsafe { AddFontMemResourceEx(p, n as u32, 0, &mut count) != 0 }
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetFontCollectionFamilyCount(c: *mut Collection, o: *mut i32) -> Status {
    put(o, get!(c).families.len() as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetFontCollectionFamilyList(c: *mut Collection, n: i32, o: *mut *mut Family, found: *mut i32) -> Status {
    let c = get!(c);
    let Some(o) = many_mut(o, n) else { return INVALID };
    let n = c.families.len().min(o.len());
    (0..n).for_each(|i| o[i] = Box::into_raw(Box::new(c.families[i].clone())));
    put(found, n as i32)
}

// ---- Fonts ----

#[derive(Clone)]
pub struct Font {
    family: Family,
    size: f32,
    style: u32,
    unit: u32,
}

impl Font {
    /// Its em in the world of a graphics.
    fn em(&self, g: Option<&Graphics>) -> f64 {
        match self.unit {
            0 => self.size as f64,
            u => {
                let (dpi, k) = g.map_or((screen_dpi(), 1.0), |g| (g.dpi, g.page_scale()));
                self.size as f64 * unit(u, dpi) / k
            }
        }
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateFont(f: *mut Family, size: f32, style: u32, u: u32, o: *mut *mut Font) -> Status {
    let f = get!(f);
    if size <= 0.0 || u == 1 || u > 6 {
        return INVALID;
    }
    give(o, Font { family: f.clone(), size, style: style & 15, unit: u })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCloneFont(f: *mut Font, o: *mut *mut Font) -> Status {
    give(o, get!(f).clone())
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDeleteFont(f: *mut Font) -> Status {
    free(f)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateFontFromLogfontW(hdc: u32, lf: *const LogFont, o: *mut *mut Font) -> Status {
    if lf.is_null() || hdc == 0 {
        return INVALID;
    }
    let lf = unsafe { lf.read_unaligned() };
    let name = text(lf.face.as_ptr(), 32);
    let style = (lf.weight >= 600) as u32 | (lf.italic != 0) as u32 * 2 | (lf.underline != 0) as u32 * 4 | (lf.strikeout != 0) as u32 * 8;
    // The face GDI has for it, as long as that is a TrueType one.
    let Some((cell, known)) = face(&name, style, |f| (f.ascent + f.descent, name.clone())) else {
        o_null(o);
        return NOT_TRUETYPE;
    };
    let size = match lf.height {
        0 => 12.0,
        h if h < 0 => -h as f32,
        h => (h as f64 * EM / cell) as f32,
    };
    give(o, Font { family: family(&known).unwrap_or(Family { name: known }), size, style, unit: 0 })
}

fn o_null<T>(o: *mut *mut T) {
    if !o.is_null() {
        unsafe { *o = core::ptr::null_mut() };
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateFontFromLogfontA(hdc: u32, lf: *const u8, o: *mut *mut Font) -> Status {
    if lf.is_null() {
        return INVALID;
    }
    let mut w = LogFont::new(&[], 0, 0);
    unsafe {
        core::ptr::copy_nonoverlapping(lf, &mut w as *mut LogFont as *mut u8, 28);
        (0..31).take_while(|&i| *lf.add(28 + i) != 0).for_each(|i| w.face[i] = *lf.add(28 + i) as u16);
    }
    GdipCreateFontFromLogfontW(hdc, &w, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateFontFromDC(hdc: u32, o: *mut *mut Font) -> Status {
    let mut lf = LogFont::new(&[], 0, 0);
    unsafe { GetObjectW(GetCurrentObject(hdc, 6), 92, &mut lf as *mut LogFont as _) };
    GdipCreateFontFromLogfontW(hdc, &lf, o)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetLogFontW(f: *mut Font, g: *mut Graphics, o: *mut LogFont) -> Status {
    let (f, g) = (get!(f), get!(g));
    let h = f.em(Some(g)) * g.device().scale();
    put(o, LogFont::new(&f.family.name, -(libm::rint(h) as i32), f.style))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetLogFontA(f: *mut Font, g: *mut Graphics, o: *mut u8) -> Status {
    let mut w = LogFont::new(&[], 0, 0);
    let e = GdipGetLogFontW(f, g, &mut w);
    if e == OK {
        unsafe {
            core::ptr::copy_nonoverlapping(&w as *const LogFont as *const u8, o, 28);
            (0..32).for_each(|i| *o.add(28 + i) = w.face[i] as u8);
        }
    }
    e
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetFamily(f: *mut Font, o: *mut *mut Family) -> Status {
    give(o, get!(f).family.clone())
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetFontSize(f: *mut Font, o: *mut f32) -> Status {
    put(o, get!(f).size)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetFontStyle(f: *mut Font, o: *mut u32) -> Status {
    put(o, get!(f).style)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetFontUnit(f: *mut Font, o: *mut u32) -> Status {
    put(o, get!(f).unit)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetFontHeight(f: *mut Font, g: *mut Graphics, o: *mut f32) -> Status {
    let f = get!(f);
    let em = f.em(unsafe { g.as_ref() });
    match face(&f.family.name, f.style, |f| f.spacing) {
        Some(s) => put(o, (s * em / EM) as f32),
        None => NO_FAMILY,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetFontHeightGivenDPI(f: *mut Font, dpi: f32, o: *mut f32) -> Status {
    let f = get!(f);
    let em = f.size as f64 * unit(f.unit, dpi as f64);
    match face(&f.family.name, f.style, |f| f.spacing) {
        Some(s) => put(o, (s * em / EM) as f32),
        None => NO_FAMILY,
    }
}

// ---- Formats ----

const RIGHT_TO_LEFT: u32 = 1;
const VERTICAL: u32 = 2;
const TRAILING: u32 = 0x800;
const NO_WRAP: u32 = 0x1000;
const LINE_LIMIT: u32 = 0x2000;
const NO_CLIP: u32 = 0x4000;

#[derive(Clone)]
pub struct Format {
    flags: u32,
    lang: u16,
    align: u32,
    line_align: u32,
    hotkey: u32,
    trim: u32,
    digits: (u16, u32),
    first_tab: f32,
    tabs: Vec<f32>,
    ranges: Vec<(i32, i32)>,
    /// Without room at the ends of lines.
    typographic: bool,
}

impl Format {
    fn new(flags: u32, lang: u16) -> Format {
        Format { flags, lang, align: 0, line_align: 0, hotkey: 0, trim: 1, digits: (0, 0), first_tab: 0.0, tabs: Vec::new(), ranges: Vec::new(), typographic: false }
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCreateStringFormat(flags: u32, lang: u32, o: *mut *mut Format) -> Status {
    give(o, Format::new(flags, lang as u16))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipStringFormatGetGenericDefault(o: *mut *mut Format) -> Status {
    give(o, Format::new(0, 0))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipStringFormatGetGenericTypographic(o: *mut *mut Format) -> Status {
    // NoFitBlackBox, LineLimit, NoClip; nothing cut short.
    give(o, Format { trim: 0, typographic: true, ..Format::new(4 | LINE_LIMIT | NO_CLIP, 0) })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipCloneStringFormat(f: *mut Format, o: *mut *mut Format) -> Status {
    give(o, get!(f).clone())
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDeleteStringFormat(f: *mut Format) -> Status {
    free(f)
}

macro_rules! format {
    ($($set:ident $get:ident $f:ident, $max:expr;)*) => {$(
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $set(f: *mut Format, v: u32) -> Status {
            if v > $max {
                return INVALID;
            }
            get!(f).$f = v;
            OK
        }
        #[unsafe(no_mangle)]
        pub extern "stdcall" fn $get(f: *mut Format, o: *mut u32) -> Status {
            put(o, get!(f).$f)
        }
    )*};
}

format! {
    GdipSetStringFormatFlags GdipGetStringFormatFlags flags, u32::MAX;
    GdipSetStringFormatAlign GdipGetStringFormatAlign align, 2;
    GdipSetStringFormatLineAlign GdipGetStringFormatLineAlign line_align, 2;
    GdipSetStringFormatHotkeyPrefix GdipGetStringFormatHotkeyPrefix hotkey, 2;
    GdipSetStringFormatTrimming GdipGetStringFormatTrimming trim, 5;
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetStringFormatDigitSubstitution(f: *mut Format, lang: u32, how: u32) -> Status {
    get!(f).digits = (lang as u16, how);
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetStringFormatDigitSubstitution(f: *mut Format, lang: *mut u16, how: *mut u32) -> Status {
    let d = get!(f).digits;
    if !lang.is_null() {
        put(lang, d.0);
    }
    if !how.is_null() {
        put(how, d.1);
    }
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetStringFormatTabStops(f: *mut Format, first: f32, n: i32, t: *const f32) -> Status {
    let f = get!(f);
    let Some(t) = many(t, n) else { return INVALID };
    (f.first_tab, f.tabs) = (first, t.to_vec());
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetStringFormatTabStopCount(f: *mut Format, o: *mut i32) -> Status {
    put(o, get!(f).tabs.len() as i32)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetStringFormatTabStops(f: *mut Format, n: i32, first: *mut f32, t: *mut f32) -> Status {
    let f = get!(f);
    let Some(t) = many_mut(t, n) else { return INVALID };
    t.iter_mut().zip(&f.tabs).for_each(|(o, v)| *o = *v);
    put(first, f.first_tab)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipSetStringFormatMeasurableCharacterRanges(f: *mut Format, n: i32, r: *const (i32, i32)) -> Status {
    let Some(r) = many(r, n) else { return INVALID };
    if n > 32 {
        return OVERFLOW;
    }
    get!(f).ranges = r.to_vec();
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipGetStringFormatMeasurableCharacterRangeCount(f: *mut Format, o: *mut i32) -> Status {
    put(o, get!(f).ranges.len() as i32)
}

// ---- Laying out ----

struct Char {
    g: Rc<Glyph>,
    /// Which of the string's it is.
    at: usize,
    x: f64,
    w: f64,
    under: bool,
}

struct Line {
    chars: Vec<Char>,
    /// Where it starts, and its width with and without the spaces at its
    /// end.
    x: f64,
    y: f64,
    width: f64,
    trimmed: f64,
}

struct Layout {
    lines: Vec<Line>,
    em: f64,
    ascent: f64,
    height: f64,
    under: (f64, f64),
    strike: (f64, f64),
    /// What the text takes.
    w: f64,
    h: f64,
    fitted: usize,
    vertical: bool,
}

fn lay_out(s: &[u16], name: &[u16], style: u32, em: f64, r: &RectF, f: &Format) -> Option<Layout> {
    let k = em / EM;
    let vertical = f.flags & VERTICAL != 0;
    let (rw, rh) = if vertical { (r.h as f64, r.w as f64) } else { (r.w as f64, r.h as f64) };
    let pad = if f.typographic { 0.0 } else { em / 6.0 };
    let room = if rw > 0.0 { (rw - 2.0 * pad).max(0.0) } else { f64::MAX };
    face(name, style, |face| {
        let height = face.spacing * k;
        let (dots, dots_w) = {
            let g = face.glyph(0x2026);
            let w = g.advance * k;
            (g, w)
        };
        // Characters with their widths; new lines as they are.
        let mut all: Vec<(Option<Rc<Glyph>>, usize, f64, u16, bool)> = Vec::new();
        let (mut i, mut under) = (0, false);
        while i < s.len() {
            let c = s[i];
            if c == b'&' as u16 && f.hotkey != 0 {
                if s.get(i + 1) == Some(&c) {
                    i += 1;
                } else {
                    under = f.hotkey == 1;
                    i += 1;
                    continue;
                }
            }
            if c == 13 && s.get(i + 1) == Some(&10) {
                i += 1;
                continue;
            }
            if c == 10 || c == 13 {
                all.push((None, i, 0.0, 10, false));
            } else if c == 9 {
                all.push((Some(face.glyph(32)), i, 0.0, 9, false));
            } else if c >= 32 {
                let g = face.glyph(c);
                let w = g.advance * k;
                all.push((Some(g), i, w, c, under));
            }
            under = false;
            i += 1;
        }
        let space = face.glyph(32).advance * k;
        let mut lines: Vec<Line> = Vec::new();
        let max_lines = if rh > 0.0 {
            let n = rh / height;
            (if f.flags & LINE_LIMIT != 0 { libm::floor(n + 0.01) } else { libm::ceil(n - 0.01) }).max(if f.flags & LINE_LIMIT != 0 { 0.0 } else { 1.0 }) as usize
        } else {
            usize::MAX
        };
        let (mut at, mut fitted) = (0, 0);
        while at < all.len() && lines.len() < max_lines {
            let last_line = lines.len() + 1 == max_lines;
            let (mut x, mut end, mut brk, mut over) = (0.0, at, None, false);
            let mut chars: Vec<Char> = Vec::new();
            while end < all.len() {
                let (g, i, w, c, u) = &all[end];
                let Some(g) = g else { break };
                let mut w = *w;
                if *c == 9 {
                    // To the next stop: the format's, then each four ems.
                    let (mut p, mut stops) = (f.first_tab as f64, f.tabs.iter());
                    while p <= x + 1e-6 {
                        p += stops.next().map_or(if f.tabs.is_empty() { em * 4.0 } else { *f.tabs.last().unwrap_or(&48.0) as f64 }, |&t| t as f64).max(1.0);
                    }
                    w = p - x;
                }
                let blank = *c == 32 || *c == 9;
                if x + w > room * 1.0001 + 1e-3 && !blank && !chars.is_empty() {
                    over = true;
                    break;
                }
                chars.push(Char { g: g.clone(), at: *i, x, w, under: *u });
                x += w;
                end += 1;
                if blank || *c == b'-' as u16 || *c >= 0x2e80 {
                    brk = Some(end);
                }
            }
            let wraps = f.flags & NO_WRAP == 0;
            let mut next = end;
            if over && wraps && !(last_line && f.trim != 0) {
                // Broken at the last space, or within a long word.
                let b = brk.unwrap_or(end);
                chars.truncate(b - at);
                next = b;
                while next < all.len() && all[next].3 == 32 {
                    next += 1;
                }
            } else if over {
                // Cut short.
                let ellipsis = f.trim >= 3;
                if matches!(f.trim, 2 | 4)
                    && let Some(b) = brk
                {
                    chars.truncate(b - at);
                }
                if ellipsis {
                    while chars.last().is_some_and(|c| c.x + c.w + dots_w > room || s[c.at] == 32) {
                        chars.pop();
                    }
                    let x = chars.last().map_or(0.0, |c| c.x + c.w);
                    let i = chars.last().map_or(all[at].1, |c| c.at);
                    chars.push(Char { g: dots.clone(), at: i, x, w: dots_w, under: false });
                }
                // The rest of its line is not shown.
                while next < all.len() && all[next].0.is_some() {
                    next += 1;
                }
                if f.trim == 0 && !wraps {
                    // (Nothing cut: it goes on, clipped.)
                    for (g, i, w, _, u) in &all[end..next] {
                        if let Some(g) = g {
                            chars.push(Char { g: g.clone(), at: *i, x, w: *w, under: *u });
                            x += w;
                        }
                    }
                }
            }
            fitted = if next < all.len() { all[next].1 } else { s.len() };
            let width = chars.last().map_or(0.0, |c| c.x + c.w);
            let trimmed = chars.iter().rposition(|c| !matches!(s[c.at], 32 | 9)).map_or(0.0, |i| chars[i].x + chars[i].w);
            lines.push(Line { chars, x: 0.0, y: lines.len() as f64 * height, width, trimmed });
            if next < all.len() && all[next].0.is_none() {
                next += 1;
            }
            at = next;
        }
        let _ = space;
        let keep = f.flags & TRAILING != 0;
        let w = lines.iter().map(|l| if keep { l.width } else { l.trimmed }).fold(0.0, f64::max);
        let h = lines.len() as f64 * height;
        // Placed in the rectangle.
        let align = match (f.align, f.flags & RIGHT_TO_LEFT != 0) {
            (0, true) => 2,
            (2, true) => 0,
            (a, _) => a,
        };
        let top = match f.line_align {
            1 => (rh - h) / 2.0,
            2 => rh - h,
            _ => 0.0,
        };
        for l in &mut lines {
            let lw = if keep { l.width } else { l.trimmed };
            l.x = match align {
                1 => (rw - lw) / 2.0,
                2 => rw - pad - lw,
                _ => pad,
            };
            l.y += top;
        }
        Layout {
            lines,
            em,
            ascent: face.ascent * k,
            height,
            under: (face.under.0 * k, face.under.1 * k),
            strike: (face.strike.0 * k, face.strike.1 * k),
            w: if w > 0.0 || !f.typographic { w + 2.0 * pad } else { 0.0 },
            h,
            fitted,
            vertical,
        }
    })
}

impl Layout {
    /// From its own space (from the rectangle's corner) to the world.
    fn to(&self, r: &RectF) -> Matrix {
        if self.vertical {
            // Turned clockwise: lines go from right to left.
            return Matrix([0.0, 1.0, -1.0, 0.0, r.x as f64 + r.w as f64, r.y as f64]);
        }
        Matrix::translation(r.x as f64, r.y as f64)
    }

    /// Where it is in the world.
    fn bounds(&self, r: &RectF, f: &Format) -> R {
        let (rw, rh) = if self.vertical { (r.h as f64, r.w as f64) } else { (r.w as f64, r.h as f64) };
        let align = if f.flags & RIGHT_TO_LEFT != 0 { 2 - f.align.min(2) } else { f.align };
        let at = |a: u32, room: f64, n: f64| match a {
            1 => (room - n) / 2.0,
            2 => room - n,
            _ => 0.0,
        };
        let (w, h) = (if rw > 0.0 { self.w.min(rw) } else { self.w }, if rh > 0.0 { self.h.min(rh) } else { self.h });
        let b = R::new(at(align, rw, w), at(f.line_align, rh, h), w, h);
        let m = self.to(r);
        R::around(b.corners().iter().map(|&p| m.at(p))).unwrap_or(b)
    }

    /// Each glyph's path and what takes it (from 2048ths of its em) to
    /// the layout's space; the lines under and through it.
    fn each(&self, style: u32, mut f: impl FnMut(&Path, &Matrix)) {
        let k = self.em / EM;
        for l in &self.lines {
            let base = l.y + self.ascent;
            for c in &l.chars {
                if !c.g.path.pts.is_empty() {
                    f(&c.g.path, &Matrix([k, 0.0, 0.0, k, l.x + c.x, base]));
                }
            }
            let mut bar = |x: f64, w: f64, b: (f64, f64)| {
                let mut p = Path::default();
                p.rect(R::new(x, base + b.0, w, b.1));
                f(&p, &gdip::geom::IDENTITY);
            };
            if style & 4 != 0 && l.trimmed > 0.0 {
                bar(l.x, l.trimmed, self.under);
            } else {
                l.chars.iter().filter(|c| c.under).for_each(|c| bar(l.x + c.x, c.w, self.under));
            }
            if style & 8 != 0 && l.trimmed > 0.0 {
                bar(l.x, l.trimmed, self.strike);
            }
        }
    }
}

impl Graphics {
    /// The page's units in pixels.
    pub fn page_scale(&self) -> f64 {
        let (mut x, mut p) = (0u32, 1f32);
        GdipPage(self, &mut x, &mut p);
        p as f64 * unit(x, self.dpi)
    }

    fn glyphs(&mut self, figures: &mut Vec<Figure>, p: &Path, m: &Matrix, raster: &Matrix) {
        let mut m = m.then(raster);
        if raster.upright() && raster.0[3] > 0.0 {
            // The base line on a pixel's edge: sharper.
            m.0[5] = libm::rint(m.0[5]);
        }
        figures.extend(p.flatten(&m, 0.1));
    }

    fn text(&mut self, l: &Layout, style: u32, to: &Matrix, b: &Brush) -> Status {
        let Some(paint) = self.paint(b) else { return OK };
        // (Glyphs' pixels are where the device's are, whatever the
        // PixelOffsetMode.)
        let raster = to.then(&self.raster());
        let mut figures = Vec::new();
        l.each(style, |p, m| self.glyphs(&mut figures, p, m, &raster));
        self.shape(&figures, true, self.hint() != 2 && self.hint() != 1 || l.em * raster.scale() < 30.0, &paint)
    }
}

/// (Graphics' state is its own module's.)
#[allow(non_snake_case)]
fn GdipPage(g: &Graphics, u: &mut u32, k: &mut f32) {
    let g = g as *const Graphics as *mut Graphics;
    crate::graphics::GdipGetPageUnit(g, u);
    crate::graphics::GdipGetPageScale(g, k);
}

/// With the clip cut to the layout rectangle, where the format says so.
fn clipped(g: &mut Graphics, r: &RectF, f: &Format, l: &Layout, draw: impl FnOnce(&mut Graphics) -> Status) -> Status {
    let (rw, rh) = if l.vertical { (r.h as f64, r.w as f64) } else { (r.w as f64, r.h as f64) };
    let over = (rw > 0.0 && l.lines.iter().any(|l| l.x < -0.5 || l.x + l.trimmed > rw + 0.5)) || (rh > 0.0 && l.lines.len() as f64 * l.height > rh + 0.5);
    if f.flags & NO_CLIP != 0 || !over {
        return draw(g);
    }
    let mut id = 0;
    crate::graphics::GdipSaveGraphics(g, &mut id);
    let (w, h) = (if r.w > 0.0 { r.w } else { 1e6 }, if r.h > 0.0 { r.h } else { 1e6 });
    crate::graphics::GdipSetClipRect(g, r.x, r.y, w, h, 1);
    let e = draw(g);
    crate::graphics::GdipRestoreGraphics(g, id);
    e
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawString(g: *mut Graphics, s: *const u16, n: i32, font: *mut Font, r: *const RectF, f: *mut Format, b: *mut Brush) -> Status {
    let (g, font, b) = (get!(g), get!(font), get!(b));
    let Some(r) = (unsafe { r.as_ref() }) else { return INVALID };
    let plain = Format::new(0, 0);
    let f = unsafe { f.as_ref() }.unwrap_or(&plain);
    let s = text(s, n);
    let Some(l) = lay_out(&s, &font.family.name, font.style, font.em(Some(g)), r, f) else { return NO_FAMILY };
    let to = l.to(r);
    clipped(g, r, f, &l, |g| g.text(&l, font.style, &to, b))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipMeasureString(g: *mut Graphics, s: *const u16, n: i32, font: *mut Font, r: *const RectF, f: *mut Format, o: *mut RectF, fitted: *mut i32, lines: *mut i32) -> Status {
    let (g, font) = (get!(g), get!(font));
    let Some(r) = (unsafe { r.as_ref() }) else { return INVALID };
    let plain = Format::new(0, 0);
    let f = unsafe { f.as_ref() }.unwrap_or(&plain);
    let s = text(s, n);
    let Some(l) = lay_out(&s, &font.family.name, font.style, font.em(Some(g)), r, f) else { return NO_FAMILY };
    if !fitted.is_null() {
        put(fitted, l.fitted as i32);
    }
    if !lines.is_null() {
        put(lines, l.lines.len() as i32);
    }
    if s.is_empty() {
        return put(o, RectF { x: r.x, y: r.y, w: 0.0, h: 0.0 });
    }
    put(o, to_rectf(l.bounds(r, f)))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipMeasureCharacterRanges(g: *mut Graphics, s: *const u16, n: i32, font: *mut Font, r: *const RectF, f: *mut Format, count: i32, o: *const *mut Region) -> Status {
    let (g, font, f) = (get!(g), get!(font), get!(f));
    let (Some(r), Some(o)) = (unsafe { r.as_ref() }, many(o, count)) else { return INVALID };
    if o.len() < f.ranges.len() {
        return INVALID;
    }
    let s = text(s, n);
    let Some(l) = lay_out(&s, &font.family.name, font.style, font.em(Some(g)), r, f) else { return NO_FAMILY };
    let m = l.to(r);
    for (&(from, n), &o) in f.ranges.iter().zip(o) {
        let (a, b) = if n < 0 { (from + n, from) } else { (from, from + n) };
        let mut region = Region::Empty;
        for line in &l.lines {
            let mut part = line.chars.iter().filter(|c| (a..b).contains(&(c.at as i32)));
            let Some(first) = part.next() else { continue };
            let last = part.last().unwrap_or(first);
            let mut p = Region::Rect(R::new(line.x + first.x, line.y, last.x + last.w - first.x, l.height));
            p.transform(&m);
            region.combine(p, gdip::region::UNION);
        }
        *get!(o) = region;
    }
    OK
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipAddPathString(p: *mut Path, s: *const u16, n: i32, family: *mut Family, style: u32, em: f32, r: *const RectF, f: *mut Format) -> Status {
    let (p, family) = (get!(p), get!(family));
    let Some(r) = (unsafe { r.as_ref() }) else { return INVALID };
    let plain = Format::new(0, 0);
    let f = unsafe { f.as_ref() }.unwrap_or(&plain);
    let Some(l) = lay_out(&text(s, n), &family.name, style, em as f64, r, f) else { return NO_FAMILY };
    let to = l.to(r);
    l.each(style, |g, m| {
        let mut g = g.clone();
        g.transform(&m.then(&to));
        p.append(&g, false);
    });
    OK
}

/// Characters at places of the program's: each one's path, and where.
fn driver(s: &[u16], font: &Font, em: f64, at: &[PointF], flags: u32, m: &Matrix, mut f: impl FnMut(&Path, &Matrix, f64)) -> Option<(f64, f64)> {
    let k = em / EM;
    face(&font.family.name, font.style, |face| {
        let mut x = at.first().map_or((0.0, 0.0), pt);
        for (i, &c) in s.iter().enumerate() {
            let g = face.glyph(c);
            if flags & 4 == 0 {
                x = at.get(i).map_or(x, pt);
            }
            let mut to = Matrix([k, 0.0, 0.0, k, 0.0, 0.0]).then(&Matrix([m.0[0], m.0[1], m.0[2], m.0[3], 0.0, 0.0]));
            to = to.then(&Matrix::translation(x.0 + m.0[4], x.1 + m.0[5]));
            f(&g.path, &to, g.advance * k);
            x.0 += g.advance * k;
        }
        (face.ascent * k, face.descent * k)
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipDrawDriverString(g: *mut Graphics, s: *const u16, n: i32, font: *mut Font, b: *mut Brush, at: *const PointF, flags: u32, m: *mut Matrix) -> Status {
    let (g, font, b) = (get!(g), get!(font), get!(b));
    let s = text(s, n);
    let Some(at) = many(at, if flags & 4 != 0 { 1 } else { s.len() as i32 }) else { return INVALID };
    let m = unsafe { m.as_ref() }.copied().unwrap_or(gdip::geom::IDENTITY);
    let Some(paint) = g.paint(b) else { return OK };
    let raster = g.raster();
    let mut figures = Vec::new();
    let em = font.em(Some(g));
    driver(&s, font, em, at, flags, &m, |p, to, _| g.glyphs(&mut figures, p, to, &raster));
    g.shape(&figures, true, true, &paint)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GdipMeasureDriverString(g: *mut Graphics, s: *const u16, n: i32, font: *mut Font, at: *const PointF, flags: u32, m: *mut Matrix, o: *mut RectF) -> Status {
    let (g, font) = (get!(g), get!(font));
    let s = text(s, n);
    let Some(at) = many(at, if flags & 4 != 0 { 1 } else { s.len() as i32 }) else { return INVALID };
    let m = unsafe { m.as_ref() }.copied().unwrap_or(gdip::geom::IDENTITY);
    let mut all: Vec<(P, f64)> = Vec::new();
    let em = font.em(Some(g));
    let Some((up, down)) = driver(&s, font, em, at, flags, &m, |_, to, w| all.push(((to.0[4], to.0[5]), w))) else { return NO_FAMILY };
    let r = R::around(all.iter().flat_map(|(p, w)| [(p.0, p.1 - up), (p.0 + w, p.1 + down)])).unwrap_or_default();
    put(o, to_rectf(r))
}
