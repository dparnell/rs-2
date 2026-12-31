//! Collections of fonts, their families and fonts, font sets and
//! references; the small objects around them.
//!
//! The installed fonts are the TrueType files of Windows' Fonts folder
//! (which W32KERN fills with rs2's Liberation fonts under Windows' names)
//! and of PSFONTS, read once.

use alloc::string::{String, ToString};
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering::*};

use crate::com::*;
use crate::face::{self, Data, Face, Metrics, Metrics1};
use crate::{NOFONT, file, text, trace, vtbl};

/// One font of a family.
pub struct Entry {
    file: Ref,
    data: Arc<Data>,
}

pub struct FamilyData {
    name: String,
    fonts: Vec<Arc<Entry>>,
}

pub struct Fonts {
    families: Vec<FamilyData>,
}

pub struct Collection {
    pub fonts: Arc<Fonts>,
}

pub struct Family {
    fonts: Arc<Fonts>,
    index: usize,
}

pub struct List {
    fonts: Arc<Fonts>,
    items: Vec<Item>,
}

pub struct Set {
    fonts: Arc<Fonts>,
    items: Vec<Item>,
}

/// A font of a list: its entry, its family's place and what is simulated.
#[derive(Clone)]
struct Item {
    entry: Arc<Entry>,
    family: usize,
    sim: u32,
}

pub struct Font {
    fonts: Arc<Fonts>,
    item: Item,
}

/// Names programs ask for that no file has: Windows' user interface fonts
/// (MS Sans Serif, a bitmap font there, is what SystemParametersInfo names:
/// Chromium asks for it again and again when it is not here).
const ALIASES: [(&str, &str); 7] = [
    ("MS Sans Serif", "Arial"),
    ("MS Shell Dlg 2", "Arial"),
    ("Segoe UI", "Arial"),
    ("Tahoma", "Arial"),
    ("Microsoft Sans Serif", "Arial"),
    ("MS Shell Dlg", "Arial"),
    ("Consolas", "Courier New"),
];

fn group(entries: Vec<Arc<Entry>>) -> Vec<FamilyData> {
    let mut v: Vec<FamilyData> = Vec::new();
    for e in entries {
        let name = e.data.family();
        match v.iter_mut().find(|f| f.name.eq_ignore_ascii_case(&name)) {
            Some(f) => f.fonts.push(e),
            None => v.push(FamilyData { name, fonts: alloc::vec![e] }),
        }
    }
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

fn entries(files: Vec<Ref>) -> Vec<Arc<Entry>> {
    files
        .into_iter()
        .filter_map(|f| {
            let data = known(&f).or_else(|| Data::read(file::bytes(&f).ok()?))?;
            Some(Arc::new(Entry { file: f, data }))
        })
        .collect()
}

pub fn collection(files: Vec<Ref>) -> usize {
    make(&vtbl::COLLECTION, Collection { fonts: Arc::new(Fonts { families: group(entries(files)) }) })
}

// ---- The installed fonts ----

unsafe extern "stdcall" {
    #[link_name = "W32KERN.GetWindowsDirectoryW"]
    fn GetWindowsDirectoryW(buf: *mut u16, n: u32) -> u32;
    #[link_name = "W32KERN.FindFirstFileW"]
    fn FindFirstFileW(name: *const u16, data: *mut u16) -> usize;
    #[link_name = "W32KERN.FindNextFileW"]
    fn FindNextFileW(h: usize, data: *mut u16) -> i32;
    #[link_name = "W32KERN.FindClose"]
    fn FindClose(h: usize) -> i32;
    #[link_name = "W32KERN.Sleep"]
    fn Sleep(ms: u32);
}

/// The TrueType files of a folder.
fn files_in(dir: &str, skip: &str) -> Vec<Ref> {
    let mut v = Vec::new();
    let pattern: Vec<u16> = alloc::format!("{dir}\\*.TTF\0").encode_utf16().collect();
    // WIN32_FIND_DATAW: the name is at byte 44.
    let mut d = [0u16; 296];
    let h = unsafe { FindFirstFileW(pattern.as_ptr(), d.as_mut_ptr()) };
    if h as u32 == u32::MAX {
        return v;
    }
    loop {
        let name: Vec<u16> = d[22..282].iter().copied().take_while(|&c| c != 0).collect();
        let name = String::from_utf16_lossy(&name);
        if skip.is_empty() || !name.to_ascii_uppercase().starts_with(skip) {
            let path: Vec<u16> = alloc::format!("{dir}\\{name}").encode_utf16().collect();
            v.extend(Ref::take(file::local(&path)));
        }
        if unsafe { FindNextFileW(h, d.as_mut_ptr()) } == 0 {
            break;
        }
    }
    unsafe { FindClose(h) };
    v
}

fn installed() -> Fonts {
    let mut w = [0u16; 260];
    let n = unsafe { GetWindowsDirectoryW(w.as_mut_ptr(), 260) } as usize;
    let windows = String::from_utf16_lossy(&w[..n.min(260)]);
    let mut v = [0u32; 1];
    // QSV_BOOT_DRIVE
    unsafe { os2::DosQuerySysInfo(5, 5, v.as_mut_ptr(), 4) };
    let boot = (b'A' + (v[0].clamp(1, 26) - 1) as u8) as char;
    let mut files = files_in(&alloc::format!("{windows}\\Fonts"), "");
    // The Liberation fonts are there already, as Windows' names.
    files.extend(files_in(&alloc::format!("{boot}:\\PSFONTS"), "LIB"));
    let mut families = group(entries(files));
    for (name, of) in ALIASES {
        if !families.iter().any(|f| f.name.eq_ignore_ascii_case(name))
            && let Some(f) = families.iter().find(|f| f.name == of)
        {
            let fonts = f.fonts.clone();
            families.push(FamilyData { name: name.to_string(), fonts });
        }
    }
    trace(format_args!("{} families are installed", families.len()));
    Fonts { families }
}

/// The installed fonts: 0 not read, 1 being read, else an Arc's pointer.
static SYSTEM: AtomicUsize = AtomicUsize::new(0);

fn system_fonts() -> Arc<Fonts> {
    loop {
        match SYSTEM.compare_exchange(0, 1, Acquire, Acquire) {
            Ok(_) => SYSTEM.store(Arc::into_raw(Arc::new(installed())) as usize, Release),
            Err(1) => unsafe { Sleep(1) },
            Err(p) => {
                let p = p as *const Fonts;
                unsafe {
                    Arc::increment_strong_count(p);
                    return Arc::from_raw(p);
                }
            }
        }
    }
}

pub fn system() -> usize {
    make(&vtbl::COLLECTION, Collection { fonts: system_fonts() })
}

/// What an installed font's file holds, if it was read already.
pub fn known(f: &Ref) -> Option<Arc<Data>> {
    let p = SYSTEM.load(Acquire);
    if p < 2 || !is_of(f.get(), &vtbl::FILE) {
        return None;
    }
    let key = |r: &Ref| unsafe { &(*(r.get() as *const Obj<file::File>)).v };
    let me = key(f);
    if !me.is_local() {
        return None;
    }
    let fonts = unsafe { &*(p as *const Fonts) };
    fonts.families.iter().flat_map(|x| &x.fonts).find(|e| key(&e.file).key == me.key).map(|e| e.data.clone())
}

// ---- Weights and matching ----

pub fn weight(d: &Data, sim: u32) -> u32 {
    if sim & 1 != 0 { d.weight.max(700) } else { d.weight }
}
pub fn style(d: &Data, sim: u32) -> u32 {
    if sim & 2 != 0 { 1 } else { d.style }
}

/// How far a font is from what is asked for: the stretch counts most,
/// then the style, then the weight.
fn distance(d: &Data, w: u32, stretch: u32, st: u32) -> u32 {
    let slanted = |s: u32| (s != 0) as u32;
    let s = if d.style == st { 0 } else if slanted(d.style) == slanted(st) { 1 } else { 2 };
    d.stretch.abs_diff(stretch) * 100_000 + s * 10_000 + d.weight.abs_diff(w)
}

/// What has to be simulated to give what is asked for.
fn simulate(d: &Data, w: u32, st: u32) -> u32 {
    (w >= 600 && d.weight < 550) as u32 | if st != 0 && d.style == 0 { 2 } else { 0 }
}

fn matching(f: &FamilyData, family: usize, w: u32, stretch: u32, st: u32) -> Vec<Item> {
    let mut v: Vec<Item> = f.fonts.iter().map(|e| Item { entry: e.clone(), family, sim: simulate(&e.data, w, st) }).collect();
    v.sort_by_key(|i| distance(&i.entry.data, w, stretch, st));
    v
}

fn font(fonts: &Arc<Fonts>, item: Item) -> usize {
    make(&vtbl::FONT, Font { fonts: fonts.clone(), item })
}

fn face_of(i: &Item, sim: u32) -> usize {
    face::new(i.entry.data.clone(), i.entry.file.clone(), 0, sim)
}

// ---- IDWriteFontCollection, IDWriteFontCollection1 ----

type C<'a> = &'a Obj<Collection>;

pub(crate) unsafe extern "C" fn collection_GetFontFamilyCount(this: C) -> u32 {
    this.v.fonts.families.len() as u32
}

pub(crate) unsafe extern "C" fn collection_GetFontFamily(this: C, i: u32, o: *mut usize) -> u32 {
    let f = &this.v.fonts;
    out(o, if (i as usize) < f.families.len() { Ok(make(&vtbl::FAMILY, Family { fonts: f.clone(), index: i as usize })) } else { Err(E_INVALIDARG) })
}
pub(crate) unsafe extern "C" fn collection_GetFontFamily1(this: C, i: u32, o: *mut usize) -> u32 {
    unsafe { collection_GetFontFamily(this, i, o) }
}

pub(crate) unsafe extern "C" fn collection_FindFamilyName(this: C, name: *const u16, i: *mut u32, exists: *mut i32) -> u32 {
    if name.is_null() {
        return E_INVALIDARG;
    }
    let n = text(name);
    let at = this.v.fonts.families.iter().position(|f| f.name.eq_ignore_ascii_case(&n));
    trace(format_args!("family \"{n}\": {at:?}"));
    put(i, at.map_or(u32::MAX, |a| a as u32));
    put(exists, at.is_some() as i32);
    S_OK
}

pub(crate) unsafe extern "C" fn collection_GetFontFromFontFace(this: C, f: usize, o: *mut usize) -> u32 {
    let Some(x) = face::of(f) else { return out(o, Err(E_INVALIDARG)) };
    let fonts = &this.v.fonts;
    for (family, d) in fonts.families.iter().enumerate() {
        if let Some(e) = d.fonts.iter().find(|e| Arc::ptr_eq(&e.data, &x.data)) {
            return out(o, Ok(font(fonts, Item { entry: e.clone(), family, sim: x.sim })));
        }
    }
    out(o, Err(NOFONT))
}

pub(crate) unsafe extern "C" fn collection_GetFontSet(this: usize, o: *mut usize) -> u32 {
    out(o, Ok(set_of(this)))
}

// ---- IDWriteFontFamily, IDWriteFontFamily1 ----

type F<'a> = &'a Obj<Family>;

fn members(f: &Family) -> &FamilyData {
    &f.fonts.families[f.index]
}

pub(crate) unsafe extern "C" fn family_GetFontCollection(this: F, o: *mut usize) -> u32 {
    out(o, Ok(make(&vtbl::COLLECTION, Collection { fonts: this.v.fonts.clone() })))
}
pub(crate) unsafe extern "C" fn family_GetFontCount(this: F) -> u32 {
    members(&this.v).fonts.len() as u32
}
pub(crate) unsafe extern "C" fn family_GetFont(this: F, i: u32, o: *mut usize) -> u32 {
    out(o, match members(&this.v).fonts.get(i as usize) {
        Some(e) => Ok(font(&this.v.fonts, Item { entry: e.clone(), family: this.v.index, sim: 0 })),
        None => Err(E_INVALIDARG),
    })
}
pub(crate) unsafe extern "C" fn family_GetFont1(this: F, i: u32, o: *mut usize) -> u32 {
    unsafe { family_GetFont(this, i, o) }
}
pub(crate) unsafe extern "C" fn family_GetFamilyNames(this: F, o: *mut usize) -> u32 {
    out(o, Ok(names(members(&this.v).name.clone())))
}
pub(crate) unsafe extern "C" fn family_GetFirstMatchingFont(this: F, w: u32, stretch: u32, st: u32, o: *mut usize) -> u32 {
    out(o, match matching(members(&this.v), this.v.index, w, stretch, st).into_iter().next() {
        Some(i) => Ok(font(&this.v.fonts, i)),
        None => Err(NOFONT),
    })
}
pub(crate) unsafe extern "C" fn family_GetMatchingFonts(this: F, w: u32, stretch: u32, st: u32, o: *mut usize) -> u32 {
    out(o, Ok(make(&vtbl::LIST, List { fonts: this.v.fonts.clone(), items: matching(members(&this.v), this.v.index, w, stretch, st) })))
}
/// DWRITE_LOCALITY_LOCAL.
pub(crate) unsafe extern "C" fn family_GetFontLocality(_this: usize, _i: u32) -> u32 {
    3
}
pub(crate) unsafe extern "C" fn family_GetFontFaceReference(this: F, i: u32, o: *mut usize) -> u32 {
    out(o, match members(&this.v).fonts.get(i as usize) {
        Some(e) => Ok(make(&vtbl::FACEREF, Font { fonts: this.v.fonts.clone(), item: Item { entry: e.clone(), family: this.v.index, sim: 0 } })),
        None => Err(E_INVALIDARG),
    })
}

// ---- IDWriteFontList, IDWriteFontList1 ----

type L<'a> = &'a Obj<List>;

pub(crate) unsafe extern "C" fn list_GetFontCollection(this: L, o: *mut usize) -> u32 {
    out(o, Ok(make(&vtbl::COLLECTION, Collection { fonts: this.v.fonts.clone() })))
}
pub(crate) unsafe extern "C" fn list_GetFontCount(this: L) -> u32 {
    this.v.items.len() as u32
}
pub(crate) unsafe extern "C" fn list_GetFont(this: L, i: u32, o: *mut usize) -> u32 {
    out(o, this.v.items.get(i as usize).map(|i| font(&this.v.fonts, i.clone())).ok_or(E_INVALIDARG))
}
pub(crate) unsafe extern "C" fn list_GetFont1(this: L, i: u32, o: *mut usize) -> u32 {
    unsafe { list_GetFont(this, i, o) }
}
pub(crate) unsafe extern "C" fn list_GetFontLocality(_this: usize, _i: u32) -> u32 {
    3
}
pub(crate) unsafe extern "C" fn list_GetFontFaceReference(this: L, i: u32, o: *mut usize) -> u32 {
    out(o, this.v.items.get(i as usize).map(|i| make(&vtbl::FACEREF, Font { fonts: this.v.fonts.clone(), item: i.clone() })).ok_or(E_INVALIDARG))
}

// ---- IDWriteFont to IDWriteFont3 ----

type T<'a> = &'a Obj<Font>;

fn data<'a>(t: &'a Obj<Font>) -> &'a Data {
    &t.v.item.entry.data
}

pub(crate) unsafe extern "C" fn font_GetFontFamily(this: T, o: *mut usize) -> u32 {
    out(o, Ok(make(&vtbl::FAMILY, Family { fonts: this.v.fonts.clone(), index: this.v.item.family })))
}
pub(crate) unsafe extern "C" fn font_GetWeight(this: T) -> u32 {
    weight(data(this), this.v.item.sim)
}
pub(crate) unsafe extern "C" fn font_GetStretch(this: T) -> u32 {
    data(this).stretch
}
pub(crate) unsafe extern "C" fn font_GetStyle(this: T) -> u32 {
    style(data(this), this.v.item.sim)
}
pub(crate) unsafe extern "C" fn font_IsSymbolFont(this: T) -> i32 {
    data(this).symbol as i32
}
pub(crate) unsafe extern "C" fn font_GetFaceNames(this: T, o: *mut usize) -> u32 {
    out(o, Ok(names(data(this).face())))
}
pub(crate) unsafe extern "C" fn font_GetInformationalStrings(this: T, id: u32, o: *mut usize, exists: *mut i32) -> u32 {
    informational(data(this), id, o, exists)
}
pub(crate) unsafe extern "C" fn font_GetSimulations(this: T) -> u32 {
    this.v.item.sim
}
pub(crate) unsafe extern "C" fn font_GetMetrics(this: T, o: *mut Metrics) {
    put(o, data(this).m);
}
pub(crate) unsafe extern "C" fn font_HasCharacter(this: T, c: u32, o: *mut i32) -> u32 {
    put(o, data(this).has(c) as i32);
    S_OK
}
pub(crate) unsafe extern "C" fn font_CreateFontFace(this: T, o: *mut usize) -> u32 {
    out(o, Ok(face_of(&this.v.item, this.v.item.sim)))
}
pub(crate) unsafe extern "C" fn font_GetMetrics1(this: T, o: *mut Metrics1) {
    put(o, face::metrics1(data(this)));
}
pub(crate) unsafe extern "C" fn font_GetPanose(this: T, o: *mut [u8; 10]) {
    put(o, data(this).panose);
}
pub(crate) unsafe extern "C" fn font_GetUnicodeRanges(this: T, max: u32, o: *mut [u32; 2], n: *mut u32) -> u32 {
    face::put_ranges(data(this), max, o, n)
}
pub(crate) unsafe extern "C" fn font_IsMonospacedFont(this: T) -> i32 {
    data(this).mono as i32
}
pub(crate) unsafe extern "C" fn font_IsColorFont(_this: usize) -> i32 {
    0
}
pub(crate) unsafe extern "C" fn font_CreateFontFace3(this: T, o: *mut usize) -> u32 {
    unsafe { font_CreateFontFace(this, o) }
}
pub(crate) unsafe extern "C" fn font_Equals(this: T, other: usize) -> i32 {
    if !is_of(other, &vtbl::FONT) {
        return 0;
    }
    same(&this.v, unsafe { &(*(other as *const Obj<Font>)).v })
}
pub(crate) unsafe extern "C" fn font_GetFontFaceReference(this: T, o: *mut usize) -> u32 {
    out(o, Ok(make(&vtbl::FACEREF, Font { fonts: this.v.fonts.clone(), item: this.v.item.clone() })))
}
pub(crate) unsafe extern "C" fn font_HasCharacter3(this: T, c: u32) -> i32 {
    data(this).has(c) as i32
}
pub(crate) unsafe extern "C" fn font_GetLocality(_this: usize) -> u32 {
    3
}

fn same(a: &Font, b: &Font) -> i32 {
    (Arc::ptr_eq(&a.item.entry.data, &b.item.entry.data) && a.item.sim == b.item.sim) as i32
}

// ---- IDWriteFontFaceReference ----

/// A reference to a face's font.
pub fn reference(f: &Face) -> usize {
    let entry = Arc::new(Entry { file: f.file.clone(), data: f.data.clone() });
    let fonts = Arc::new(Fonts { families: alloc::vec![FamilyData { name: f.data.family(), fonts: alloc::vec![entry.clone()] }] });
    make(&vtbl::FACEREF, Font { fonts, item: Item { entry, family: 0, sim: f.sim } })
}

pub(crate) unsafe extern "C" fn faceref_CreateFontFace(this: T, o: *mut usize) -> u32 {
    out(o, Ok(face_of(&this.v.item, this.v.item.sim)))
}
pub(crate) unsafe extern "C" fn faceref_CreateFontFaceWithSimulations(this: T, sim: u32, o: *mut usize) -> u32 {
    out(o, Ok(face_of(&this.v.item, sim)))
}
pub(crate) unsafe extern "C" fn faceref_Equals(this: T, other: usize) -> i32 {
    if !is_of(other, &vtbl::FACEREF) {
        return 0;
    }
    same(&this.v, unsafe { &(*(other as *const Obj<Font>)).v })
}
pub(crate) unsafe extern "C" fn faceref_GetFontFaceIndex(_this: usize) -> u32 {
    0
}
pub(crate) unsafe extern "C" fn faceref_GetSimulations(this: T) -> u32 {
    this.v.item.sim
}
pub(crate) unsafe extern "C" fn faceref_GetFontFile(this: T, o: *mut usize) -> u32 {
    out(o, Ok(this.v.item.entry.file.clone().give()))
}
pub(crate) unsafe extern "C" fn faceref_GetLocalFileSize(this: T) -> u64 {
    data(this).size() as u64
}
pub(crate) unsafe extern "C" fn faceref_GetFileSize(this: T) -> u64 {
    data(this).size() as u64
}
pub(crate) unsafe extern "C" fn faceref_GetLocality(_this: usize) -> u32 {
    3
}

// ---- IDWriteFontSet ----

/// The fonts of a collection as a set, each once.
pub fn set_of(c: usize) -> usize {
    let fonts = unsafe { &(*(c as *const Obj<Collection>)).v.fonts };
    let mut items: Vec<Item> = Vec::new();
    for (family, d) in fonts.families.iter().enumerate() {
        for e in &d.fonts {
            if !items.iter().any(|i| Arc::ptr_eq(&i.entry, e)) {
                items.push(Item { entry: e.clone(), family, sim: 0 });
            }
        }
    }
    make(&vtbl::SET, Set { fonts: fonts.clone(), items })
}

type S<'a> = &'a Obj<Set>;

pub(crate) unsafe extern "C" fn set_GetFontCount(this: S) -> u32 {
    this.v.items.len() as u32
}
pub(crate) unsafe extern "C" fn set_GetFontFaceReference(this: S, i: u32, o: *mut usize) -> u32 {
    out(o, this.v.items.get(i as usize).map(|i| make(&vtbl::FACEREF, Font { fonts: this.v.fonts.clone(), item: i.clone() })).ok_or(E_INVALIDARG))
}

/// DWRITE_FONT_PROPERTY: which one, its value, its locale.
#[repr(C)]
pub struct Property {
    id: u32,
    value: *const u16,
    locale: *const u16,
}

/// The fonts that have all of `n` properties.
pub(crate) unsafe extern "C" fn set_GetMatchingFonts(this: S, p: *const Property, n: u32, o: *mut usize) -> u32 {
    if p.is_null() && n != 0 {
        return out(o, Err(E_INVALIDARG));
    }
    let want: Vec<(u32, String)> = (0..n as usize)
        .map(|i| unsafe { &*p.add(i) })
        .map(|p| (p.id, text(p.value)))
        .collect();
    let has = |i: &Item, id: u32, v: &str| {
        let d = &i.entry.data;
        let name = |a: u16| d.name(a).unwrap_or_default();
        let n = match id {
            1 | 2 => d.family(),
            3 => d.face(),
            4 => name(4),
            5 => name(1),
            6 => name(6),
            7 => String::from("en-us"),
            10 => d.weight.to_string(),
            11 => d.stretch.to_string(),
            12 => d.style.to_string(),
            _ => return false,
        };
        n.eq_ignore_ascii_case(v)
    };
    let items: Vec<Item> = this.v.items.iter().filter(|i| want.iter().all(|(id, v)| has(i, *id, v))).cloned().collect();
    trace(format_args!("fonts with {want:?}: {}", items.len()));
    out(o, Ok(make(&vtbl::SET, Set { fonts: this.v.fonts.clone(), items })))
}

// ---- IDWriteLocalizedStrings ----

/// A name, in English.
pub struct Strings(Vec<u16>);

const LOCALE: &str = "en-us";

pub fn names(s: String) -> usize {
    make(&vtbl::STRINGS, Strings(s.encode_utf16().collect()))
}

/// DWRITE_INFORMATIONAL_STRING_ID to the name table's numbers.
pub fn informational(d: &Data, id: u32, o: *mut usize, exists: *mut i32) -> u32 {
    const IDS: [u16; 18] = [0xffff, 0, 5, 7, 8, 9, 11, 12, 10, 13, 14, 1, 2, 16, 17, 19, 4, 6];
    let s = IDS.get(id as usize).and_then(|&n| match n {
        16 => Some(d.family()),
        17 => Some(d.face()),
        n => d.name(n),
    });
    put(exists, s.is_some() as i32);
    put(o, s.map_or(0, names));
    S_OK
}

fn copy(s: impl Iterator<Item = u16>, buf: *mut u16, n: u32) -> u32 {
    let v: Vec<u16> = s.chain([0]).collect();
    if buf.is_null() || v.len() > n as usize {
        return crate::INSUFFICIENT_BUFFER;
    }
    unsafe { core::ptr::copy_nonoverlapping(v.as_ptr(), buf, v.len()) };
    S_OK
}

pub(crate) unsafe extern "C" fn strings_GetCount(_this: usize) -> u32 {
    1
}
pub(crate) unsafe extern "C" fn strings_FindLocaleName(_this: usize, name: *const u16, i: *mut u32, exists: *mut i32) -> u32 {
    let has = text(name).eq_ignore_ascii_case(LOCALE);
    put(i, if has { 0 } else { u32::MAX });
    put(exists, has as i32);
    S_OK
}
pub(crate) unsafe extern "C" fn strings_GetLocaleNameLength(_this: usize, i: u32, n: *mut u32) -> u32 {
    put(n, LOCALE.len() as u32);
    if i == 0 { S_OK } else { E_INVALIDARG }
}
pub(crate) unsafe extern "C" fn strings_GetLocaleName(_this: usize, i: u32, buf: *mut u16, n: u32) -> u32 {
    if i == 0 { copy(LOCALE.encode_utf16(), buf, n) } else { E_INVALIDARG }
}
pub(crate) unsafe extern "C" fn strings_GetStringLength(this: &Obj<Strings>, i: u32, n: *mut u32) -> u32 {
    put(n, this.v.0.len() as u32);
    if i == 0 { S_OK } else { E_INVALIDARG }
}
pub(crate) unsafe extern "C" fn strings_GetString(this: &Obj<Strings>, i: u32, buf: *mut u16, n: u32) -> u32 {
    if i == 0 { copy(this.v.0.iter().copied(), buf, n) } else { E_INVALIDARG }
}

// ---- IDWriteRenderingParams to IDWriteRenderingParams3 ----

pub struct Params {
    pub gamma: f32,
    pub contrast: f32,
    pub gray: f32,
    pub level: f32,
    pub geometry: u32,
    pub mode: u32,
    pub grid: u32,
}

impl Default for Params {
    /// Windows' on an LCD (red, green, blue).
    fn default() -> Self {
        Params { gamma: 1.8, contrast: 0.5, gray: 1.0, level: 1.0, geometry: 1, mode: 0, grid: 0 }
    }
}

type P<'a> = &'a Obj<Params>;

pub(crate) unsafe extern "C" fn params_GetGamma(this: P) -> f32 {
    this.v.gamma
}
pub(crate) unsafe extern "C" fn params_GetEnhancedContrast(this: P) -> f32 {
    this.v.contrast
}
pub(crate) unsafe extern "C" fn params_GetClearTypeLevel(this: P) -> f32 {
    this.v.level
}
pub(crate) unsafe extern "C" fn params_GetPixelGeometry(this: P) -> u32 {
    this.v.geometry
}
pub(crate) unsafe extern "C" fn params_GetRenderingMode(this: P) -> u32 {
    this.v.mode
}
pub(crate) unsafe extern "C" fn params_GetGrayscaleEnhancedContrast(this: P) -> f32 {
    this.v.gray
}
pub(crate) unsafe extern "C" fn params_GetGridFitMode(this: P) -> u32 {
    this.v.grid
}
pub(crate) unsafe extern "C" fn params_GetRenderingMode1(this: P) -> u32 {
    this.v.mode
}

// ---- IDWriteFontFallback ----

/// The first font that has the text's first character (of the asked-for
/// family, else of any), and how much of the text it can show.
pub(crate) unsafe extern "C" fn fallback_MapCharacters(
    _this: usize,
    source: usize,
    at: u32,
    len: u32,
    base: usize,
    family: *const u16,
    w: u32,
    st: u32,
    stretch: u32,
    mapped: *mut u32,
    o: *mut usize,
    scale: *mut f32,
) -> u32 {
    put(mapped, 0);
    put(o, 0);
    put(scale, 1.0);
    if source == 0 {
        return E_INVALIDARG;
    }
    // IDWriteTextAnalysisSource::GetTextAtPosition
    let mut t: Vec<u16> = Vec::new();
    while (t.len() as u32) < len {
        let (mut p, mut n) = (0usize, 0u32);
        let r = call(source, 3, &[at as usize + t.len(), addr(&mut p), addr(&mut n)]);
        if failed(r) || p == 0 || n == 0 {
            break;
        }
        let n = n.min(len - t.len() as u32);
        t.extend_from_slice(unsafe { core::slice::from_raw_parts(p as *const u16, n as usize) });
    }
    let chars: Vec<char> = char::decode_utf16(t.iter().copied()).map(|c| c.unwrap_or('\u{fffd}')).collect();
    let Some(&first) = chars.first() else { return S_OK };
    let fonts = if is_of(base, &vtbl::COLLECTION) { unsafe { (*(base as *const Obj<Collection>)).v.fonts.clone() } } else { system_fonts() };
    let name = text(family);
    let mut order: Vec<usize> = (0..fonts.families.len()).collect();
    order.sort_by_key(|&i| !fonts.families[i].name.eq_ignore_ascii_case(&name));
    // Marks that show nothing go with any font.
    let shows = |d: &Data, c: char| d.has(c as u32) || matches!(c, '\u{200b}'..='\u{200f}' | '\u{fe00}'..='\u{fe0f}' | '\n' | '\r' | '\t');
    for i in order {
        let Some(item) = matching(&fonts.families[i], i, w, stretch, st).into_iter().next() else { continue };
        if !item.entry.data.has(first as u32) {
            continue;
        }
        let n: usize = chars.iter().take_while(|&&c| shows(&item.entry.data, c)).map(|c| c.len_utf16()).sum();
        put(mapped, n as u32);
        put(o, font(&fonts, item));
        return S_OK;
    }
    // No font has it: as far as that goes on.
    let n: usize = chars.iter().take_while(|&&c| !fonts.families.iter().any(|f| f.fonts.iter().any(|e| e.data.has(c as u32)))).map(|c| c.len_utf16()).sum();
    put(mapped, n.max(1) as u32);
    S_OK
}

// ---- IDWriteGdiInterop ----

/// LOGFONTW.
#[repr(C)]
pub struct LogFont {
    height: i32,
    width: i32,
    escapement: i32,
    orientation: i32,
    weight: i32,
    italic: u8,
    underline: u8,
    strike: u8,
    charset: u8,
    precision: [u8; 4],
    face: [u16; 32],
}

pub(crate) unsafe extern "C" fn interop_CreateFontFromLOGFONT(_this: usize, lf: *const LogFont, o: *mut usize) -> u32 {
    if lf.is_null() {
        return out(o, Err(E_INVALIDARG));
    }
    let lf = unsafe { &*lf };
    let n: Vec<u16> = lf.face.iter().copied().take_while(|&c| c != 0).collect();
    let n = String::from_utf16_lossy(&n);
    let fonts = system_fonts();
    let w = if lf.weight == 0 { 400 } else { lf.weight.clamp(1, 999) as u32 };
    let found = fonts.families.iter().position(|f| f.name.eq_ignore_ascii_case(&n)).and_then(|i| matching(&fonts.families[i], i, w, 5, if lf.italic != 0 { 2 } else { 0 }).into_iter().next());
    out(o, found.map(|i| font(&fonts, i)).ok_or(NOFONT))
}

fn log_font(d: &Data, sim: u32) -> LogFont {
    let mut face = [0; 32];
    for (a, c) in face.iter_mut().take(31).zip(d.name(1).unwrap_or_default().encode_utf16()) {
        *a = c;
    }
    LogFont {
        height: 0,
        width: 0,
        escapement: 0,
        orientation: 0,
        weight: weight(d, sim) as i32,
        italic: (style(d, sim) != 0) as u8,
        underline: 0,
        strike: 0,
        charset: 1,
        precision: [0; 4],
        face,
    }
}

pub(crate) unsafe extern "C" fn interop_ConvertFontToLOGFONT(_this: usize, f: usize, o: *mut LogFont, system: *mut i32) -> u32 {
    if !is_of(f, &vtbl::FONT) {
        return E_INVALIDARG;
    }
    let f = unsafe { &(*(f as *const Obj<Font>)).v };
    put(o, log_font(&f.item.entry.data, f.item.sim));
    put(system, Arc::ptr_eq(&f.fonts, &system_fonts()) as i32);
    S_OK
}

pub(crate) unsafe extern "C" fn interop_ConvertFontFaceToLOGFONT(_this: usize, f: usize, o: *mut LogFont) -> u32 {
    let Some(f) = face::of(f) else { return E_INVALIDARG };
    put(o, log_font(&f.data, f.sim));
    S_OK
}
