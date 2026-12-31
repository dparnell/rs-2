//! Resources of PE modules: the resource directory (data directory 2), a
//! tree of type, name and language. An HRSRC is the address of the
//! leaf's IMAGE_RESOURCE_DATA_ENTRY (RVA, size, code page); an HGLOBAL
//! from LoadResource is the data's address (the image is mapped, so
//! LockResource has nothing to do).
//!
//! A name or type is an integer (MAKEINTRESOURCE: below 0x10000) or a
//! string, "#123" meaning 123; strings compare without case.

use alloc::vec::Vec;

use crate::process::exe_base;
use crate::text::{to_wide, wupper};
use crate::{cstr, err, fail, pe, wstr, FALSE, TRUE};

/// A resource name: an ID or an upper-cased UTF-16 string.
#[derive(Clone, PartialEq)]
pub enum Name {
    Id(u16),
    Str(Vec<u16>),
}

impl Name {
    fn from_wide(s: &[u16]) -> Name {
        if s.first() == Some(&(b'#' as u16)) {
            let mut v: u32 = 0;
            for &c in &s[1..] {
                if !(b'0' as u16..=b'9' as u16).contains(&c) {
                    break;
                }
                v = v * 10 + (c - b'0' as u16) as u32;
            }
            return Name::Id(v as u16);
        }
        Name::Str(s.iter().map(|&c| wupper(c)).collect())
    }

    pub unsafe fn a(p: *const u8) -> Name {
        if (p as usize) < 0x10000 {
            return Name::Id(p as u16);
        }
        Name::from_wide(&to_wide(unsafe { cstr(p) }))
    }

    pub unsafe fn w(p: *const u16) -> Name {
        if (p as usize) < 0x10000 {
            return Name::Id(p as u16);
        }
        Name::from_wide(unsafe { wstr(p) })
    }
}

fn rd32(a: u32) -> u32 {
    unsafe { (a as *const u32).read_unaligned() }
}

fn rd16(a: u32) -> u16 {
    unsafe { (a as *const u16).read_unaligned() }
}

/// The image base of a module handle (0: the program).
fn base_of(h: u32) -> u32 {
    if h == 0 {
        exe_base()
    } else if h < 0x10000 {
        unsafe { crate::Rs2W32BaseOfHmte(h) }
    } else {
        h
    }
}

/// The entries of a directory: (name, offset in the resource section
/// with the subdirectory bit).
fn entries(root: u32, dir: u32) -> Vec<(Name, u32)> {
    let d = root + dir;
    let n = rd16(d + 12) as u32 + rd16(d + 14) as u32;
    (0..n.min(4096))
        .map(|i| {
            let e = d + 16 + i * 8;
            let (nm, off) = (rd32(e), rd32(e + 4));
            let name = if nm & 0x8000_0000 != 0 {
                let s = root + (nm & 0x7fff_ffff);
                let len = rd16(s) as u32;
                Name::Str((0..len).map(|k| wupper(rd16(s + 2 + 2 * k))).collect())
            } else {
                Name::Id(nm as u16)
            };
            (name, off)
        })
        .collect()
}

/// Whether directory entry `e`'s name is `want`, read in place.
fn is_named(root: u32, e: u32, want: &Name) -> bool {
    let nm = rd32(e);
    match want {
        Name::Id(id) => nm & 0x8000_0000 == 0 && nm as u16 == *id,
        Name::Str(w) => {
            if nm & 0x8000_0000 == 0 {
                return false;
            }
            let s = root + (nm & 0x7fff_ffff);
            rd16(s) as usize == w.len() && w.iter().enumerate().all(|(k, &c)| wupper(rd16(s + 2 + 2 * k as u32)) == c)
        }
    }
}

/// The entry of directory `dir` named `want` (offset with the
/// subdirectory bit), without building the list: FindResource is called
/// a great deal (Delphi looks up every form and string table so).
fn lookup(root: u32, dir: u32, want: &Name) -> Option<u32> {
    let d = root + dir;
    let n = (rd16(d + 12) as u32 + rd16(d + 14) as u32).min(4096);
    (0..n).map(|i| d + 16 + i * 8).find(|&e| is_named(root, e, want)).map(|e| rd32(e + 4))
}

/// The resource directory of a module: (its address, the image base).
fn root(h: u32) -> Option<(u32, u32)> {
    let base = base_of(h);
    let (rva, _) = unsafe { pe::dir(base, 2) }?;
    Some((base + rva, base))
}

/// Find a resource: its data entry's address. `lang` None takes the
/// first language.
pub fn find(h: u32, ty: &Name, name: &Name, lang: Option<u16>) -> Option<u32> {
    let (r, _) = root(h)?;
    let t = lookup(r, 0, ty)?;
    if t & 0x8000_0000 == 0 {
        return None;
    }
    let n = lookup(r, t & 0x7fff_ffff, name)?;
    if n & 0x8000_0000 == 0 {
        return Some(r + n);
    }
    let ld = n & 0x7fff_ffff;
    let pick = lang
        .and_then(|l| lookup(r, ld, &Name::Id(l)))
        .or_else(|| lookup(r, ld, &Name::Id(0)))
        .or_else(|| {
            let d = r + ld;
            (rd16(d + 12) as u32 + rd16(d + 14) as u32 > 0).then(|| rd32(d + 16 + 4))
        })?;
    (pick & 0x8000_0000 == 0).then_some(r + pick)
}

/// A resource's data and size from its HRSRC.
pub fn data(h: u32, hrsrc: u32) -> Option<(u32, u32)> {
    if hrsrc == 0 {
        return None;
    }
    let base = base_of(h);
    Some((base + rd32(hrsrc), rd32(hrsrc + 4)))
}

/// The names of a module's resources of a type.
pub fn names(h: u32, ty: &Name) -> Vec<Name> {
    let Some((r, _)) = root(h) else { return Vec::new() };
    let Some(t) = lookup(r, 0, ty) else { return Vec::new() };
    if t & 0x8000_0000 == 0 {
        return Vec::new();
    }
    entries(r, t & 0x7fff_ffff).into_iter().map(|e| e.0).collect()
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn FindResourceA(h: usize, name: *const u8, ty: *const u8) -> usize {
    let (n, t) = unsafe { (Name::a(name), Name::a(ty)) };
    (find(h as u32, &t, &n, None).unwrap_or_else(|| fail(err::RESOURCE_NAME_NOT_FOUND, 0))) as usize
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn FindResourceW(h: usize, name: *const u16, ty: *const u16) -> usize {
    let (n, t) = unsafe { (Name::w(name), Name::w(ty)) };
    (find(h as u32, &t, &n, None).unwrap_or_else(|| fail(err::RESOURCE_NAME_NOT_FOUND, 0))) as usize
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn FindResourceExA(h: usize, ty: *const u8, name: *const u8, lang: u16) -> usize {
    let (n, t) = unsafe { (Name::a(name), Name::a(ty)) };
    (find(h as u32, &t, &n, Some(lang)).unwrap_or_else(|| fail(err::RESOURCE_NAME_NOT_FOUND, 0))) as usize
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn FindResourceExW(h: usize, ty: *const u16, name: *const u16, lang: u16) -> usize {
    let (n, t) = unsafe { (Name::w(name), Name::w(ty)) };
    (find(h as u32, &t, &n, Some(lang)).unwrap_or_else(|| fail(err::RESOURCE_NAME_NOT_FOUND, 0))) as usize
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LoadResource(h: usize, hrsrc: usize) -> usize {
    (data(h as u32, hrsrc as u32).map_or_else(|| fail(err::INVALID_HANDLE, 0), |d| d.0)) as usize
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LockResource(hg: usize) -> usize {
    hg
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FreeResource(_hg: usize) -> i32 {
    FALSE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SizeofResource(h: usize, hrsrc: usize) -> u32 {
    data(h as u32, hrsrc as u32).map_or(0, |d| d.1)
}

/// EnumResourceNamesA/W(h, type, proc, lparam): proc(h, type, name,
/// lparam) for each name until it returns FALSE.
fn enum_names(h: u32, ty: &Name, ty_arg: usize, f: usize, lp: usize, wide: bool) -> i32 {
    let list = names(h, ty);
    if list.is_empty() {
        return fail(err::RESOURCE_TYPE_NOT_FOUND, FALSE);
    }
    for n in list {
        let mut buf: Vec<u8> = Vec::new();
        let arg = match &n {
            Name::Id(i) => *i as usize,
            Name::Str(s) => {
                if wide {
                    for &c in s.iter().chain([0u16].iter()) {
                        buf.extend_from_slice(&c.to_le_bytes());
                    }
                } else {
                    buf = crate::text::from_wide(s);
                    buf.push(0);
                }
                buf.as_ptr() as usize
            }
        };
        let r = unsafe {
            let p: extern "stdcall" fn(usize, usize, usize, usize) -> i32 = core::mem::transmute(f);
            p(h as usize, ty_arg, arg, lp)
        };
        if r == 0 {
            break;
        }
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn EnumResourceNamesA(h: usize, ty: *const u8, f: usize, lp: usize) -> i32 {
    enum_names(h as u32, &unsafe { Name::a(ty) }, ty as usize, f, lp, false)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn EnumResourceNamesW(h: usize, ty: *const u16, f: usize, lp: usize) -> i32 {
    enum_names(h as u32, &unsafe { Name::w(ty) }, ty as usize, f, lp, true)
}

/// EnumResourceLanguagesA/W(h, type, name, proc, lparam): proc(h, type,
/// name, language, lparam) for each language of the resource until it
/// returns FALSE.
fn enum_langs(h: u32, ty: &Name, name: &Name, ty_arg: usize, name_arg: usize, f: usize, lp: usize) -> i32 {
    let Some((r, _)) = root(h) else { return fail(err::RESOURCE_DATA_NOT_FOUND, FALSE) };
    let Some(t) = lookup(r, 0, ty).filter(|t| t & 0x8000_0000 != 0) else {
        return fail(err::RESOURCE_TYPE_NOT_FOUND, FALSE);
    };
    let Some(n) = lookup(r, t & 0x7fff_ffff, name).filter(|n| n & 0x8000_0000 != 0) else {
        return fail(err::RESOURCE_NAME_NOT_FOUND, FALSE);
    };
    for (lang, _) in entries(r, n & 0x7fff_ffff) {
        let Name::Id(lang) = lang else { continue };
        let r = unsafe {
            let p: extern "stdcall" fn(usize, usize, usize, u16, usize) -> i32 = core::mem::transmute(f);
            p(h as usize, ty_arg, name_arg, lang, lp)
        };
        if r == 0 {
            break;
        }
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn EnumResourceLanguagesA(h: usize, ty: *const u8, name: *const u8, f: usize, lp: usize) -> i32 {
    enum_langs(h as u32, &unsafe { Name::a(ty) }, &unsafe { Name::a(name) }, ty as usize, name as usize, f, lp)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn EnumResourceLanguagesW(h: usize, ty: *const u16, name: *const u16, f: usize, lp: usize) -> i32 {
    enum_langs(h as u32, &unsafe { Name::w(ty) }, &unsafe { Name::w(name) }, ty as usize, name as usize, f, lp)
}

/// EnumResourceTypesA/W(h, proc, lparam): proc(h, type, lparam) for each
/// type until it returns FALSE; a named type is passed as a string.
fn enum_types(h: u32, f: usize, lp: usize, wide: bool) -> i32 {
    let Some((r, _)) = root(h) else { return fail(err::RESOURCE_DATA_NOT_FOUND, FALSE) };
    for (ty, _) in entries(r, 0) {
        let mut buf: Vec<u8> = Vec::new();
        let arg = match &ty {
            Name::Id(i) => *i as usize,
            Name::Str(s) => {
                if wide {
                    for &c in s.iter().chain([0u16].iter()) {
                        buf.extend_from_slice(&c.to_le_bytes());
                    }
                } else {
                    buf = crate::text::from_wide(s);
                    buf.push(0);
                }
                buf.as_ptr() as usize
            }
        };
        let r = unsafe {
            let p: extern "stdcall" fn(usize, usize, usize) -> i32 = core::mem::transmute(f);
            p(h as usize, arg, lp)
        };
        if r == 0 {
            break;
        }
    }
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumResourceTypesA(h: usize, f: usize, lp: usize) -> i32 {
    enum_types(h as u32, f, lp, false)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn EnumResourceTypesW(h: usize, f: usize, lp: usize) -> i32 {
    enum_types(h as u32, f, lp, true)
}

// ---- Updating a file's resources (peres does the work) ----

struct Update {
    path: Vec<u8>,
    file: Vec<u8>,
    list: Vec<peres::Resource>,
}

static UPDATES: crate::Global<Vec<Option<Update>>> = crate::Global::new(Vec::new());

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn BeginUpdateResourceA(file: *const u8, delete: i32) -> usize {
    let path = crate::file::full_path(unsafe { cstr(file) });
    let Some(b) = whole_file(&path) else { return 0 };
    let Some(list) = peres::read(&b) else { return fail(193, 0) };
    let u = Update { path, file: b, list: if delete != 0 { Vec::new() } else { list } };
    crate::handle(UPDATES.with(|l| {
        l.push(Some(u));
        0x5500_0000 + l.len() as u32
    }))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn BeginUpdateResourceW(file: *const u16, delete: i32) -> usize {
    let mut f = crate::text::from_wide(unsafe { wstr(file) });
    f.push(0);
    unsafe { BeginUpdateResourceA(f.as_ptr(), delete) }
}

fn whole_file(path: &[u8]) -> Option<Vec<u8>> {
    let mut p = path.to_vec();
    p.push(0);
    let h = unsafe { crate::file::CreateFileA(p.as_ptr(), 0x8000_0000, 3, core::ptr::null(), 3, 0, 0) };
    if h as u32 == crate::handles::INVALID_HANDLE_VALUE {
        return None;
    }
    let n = unsafe { crate::file::GetFileSize(h as u32, core::ptr::null_mut()) };
    let mut b = alloc::vec![0u8; n as usize];
    let mut got = 0;
    let ok = unsafe { crate::file::ReadFile(h as u32, b.as_mut_ptr(), n, &mut got, 0) };
    crate::handles::CloseHandle(h as u32);
    (ok != 0 && got == n).then_some(b)
}

fn update(h: u32, ty: Name, name: Name, lang: u16, data: usize, size: u32) -> i32 {
    let id = |n: Name| match n {
        Name::Id(i) => peres::Id::Number(i),
        Name::Str(s) => peres::Id::Name(s),
    };
    let (ty, name) = (id(ty), id(name));
    let done = UPDATES.with(|l| {
        let Some(Some(u)) = l.get_mut(h.wrapping_sub(0x5500_0001) as usize) else { return false };
        // No data: the resource goes.
        u.list.retain(|r| !(r.ty == ty && r.name == name && r.lang == lang));
        if data != 0 && size != 0 {
            let data = unsafe { core::slice::from_raw_parts(data as *const u8, size as usize) }.to_vec();
            u.list.push(peres::Resource { ty, name, lang, codepage: 0, data });
        }
        true
    });
    if done { TRUE } else { fail(err::INVALID_HANDLE, FALSE) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn UpdateResourceA(h: u32, ty: *const u8, name: *const u8, lang: u16, data: usize, size: u32) -> i32 {
    unsafe { update(h, Name::a(ty), Name::a(name), lang, data as usize, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn UpdateResourceW(h: u32, ty: *const u16, name: *const u16, lang: u16, data: usize, size: u32) -> i32 {
    unsafe { update(h, Name::w(ty), Name::w(name), lang, data as usize, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn EndUpdateResourceA(h: u32, discard: i32) -> i32 {
    let Some(u) = UPDATES.with(|l| l.get_mut(h.wrapping_sub(0x5500_0001) as usize).and_then(Option::take)) else {
        return fail(err::INVALID_HANDLE, FALSE);
    };
    if discard != 0 {
        return TRUE;
    }
    let Some(b) = peres::write(&u.file, &u.list) else { return fail(193, FALSE) };
    let mut p = u.path;
    p.push(0);
    unsafe {
        // (TRUNCATE_EXISTING keeps the file's attributes.)
        let f = crate::file::CreateFileA(p.as_ptr(), 0x4000_0000, 0, core::ptr::null(), 5, 0, 0);
        if f as u32 == crate::handles::INVALID_HANDLE_VALUE {
            return FALSE;
        }
        let mut done = 0;
        let ok = crate::file::WriteFile(f as u32, b.as_ptr(), b.len() as u32, &mut done, 0);
        crate::handles::CloseHandle(f as u32);
        if ok != 0 && done == b.len() as u32 { TRUE } else { fail(112, FALSE) }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn EndUpdateResourceW(h: u32, discard: i32) -> i32 {
    unsafe { EndUpdateResourceA(h, discard) }
}
