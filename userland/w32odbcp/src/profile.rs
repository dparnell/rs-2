//! ODBC.INI and ODBCINST.INI as profile files (the registry's keys of
//! that name), data sources, and file data sources (.dsn files).

use alloc::vec::Vec;

use crate::util::*;
use crate::*;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.GetPrivateProfileStringW"]
    fn GetPrivateProfileStringW(app: *const u16, key: *const u16, def: *const u16, buf: *mut u16, size: u32, file: *const u16) -> u32;
    #[link_name = "W32KERN.WritePrivateProfileStringW"]
    fn WritePrivateProfileStringW(app: *const u16, key: *const u16, value: *const u16, file: *const u16) -> i32;
    #[link_name = "W32KERN.GetFileAttributesW"]
    fn GetFileAttributesW(name: *const u16) -> u32;
    #[link_name = "W32KERN.CreateDirectoryW"]
    fn CreateDirectoryW(name: *const u16, sa: u32) -> i32;
}

/// The file's name in the registry: no directory.
fn file_key(f: Option<W>) -> W {
    let f = f.filter(|f| !f.is_empty()).unwrap_or_else(odbc_ini);
    f.rsplit(|&c| c == b'\\' as u16 || c == b'/' as u16 || c == b':' as u16).next().unwrap_or(&f).to_vec()
}

/// Drivers are the computer's: the mode is for the data sources.
fn scope_of(file: &[u16]) -> u32 {
    if is(file, "ODBCINST.INI") { BOTH } else { mode() }
}

/// What a read gives: a text, or a list of names.
enum Read {
    Text(W),
    List(Vec<W>),
}

fn read(sec: Option<W>, ent: Option<W>, def: Option<W>, file: Option<W>) -> Read {
    let f = file_key(file);
    let s = scope_of(&f);
    match (sec, ent) {
        (None, _) => Read::List(sections(s, &f)),
        (Some(a), None) => Read::List(entries(s, &f, &a)),
        (Some(a), Some(e)) => Read::Text(get(s, &f, &a, &e).or(def).unwrap_or_default()),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLGetPrivateProfileString(sec: *const u8, ent: *const u8, def: *const u8, buf: *mut u8, cap: i32, file: *const u8) -> i32 {
    begin("SQLGetPrivateProfileString");
    let none = |s: Option<W>| s.filter(|s| !s.is_empty());
    let cap = cap.max(0) as usize;
    let v = match read(none(from_a(sec)), none(from_a(ent)), from_a(def), from_a(file)) {
        Read::Text(t) => w2a(&t),
        Read::List(l) => w2a(&fit(&l, cap, |s| w2a(s).len()).0),
    };
    if cap == 0 || buf.is_null() {
        return 0;
    }
    if !put_a(&v, buf, cap) {
        fail(OUTPUT_STRING_TRUNCATED);
    }
    v.len().min(cap - 1) as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLGetPrivateProfileStringW(sec: *const u16, ent: *const u16, def: *const u16, buf: *mut u16, cap: i32, file: *const u16) -> i32 {
    begin("SQLGetPrivateProfileStringW");
    let none = |s: Option<W>| s.filter(|s| !s.is_empty());
    let cap = cap.max(0) as usize;
    let v = match read(none(from_w(sec)), none(from_w(ent)), from_w(def), from_w(file)) {
        Read::Text(t) => t,
        Read::List(l) => fit(&l, cap, |s| s.len()).0,
    };
    if cap == 0 || buf.is_null() {
        return 0;
    }
    if !put_w(&v, buf, cap) {
        fail(OUTPUT_STRING_TRUNCATED);
    }
    v.len().min(cap - 1) as i32
}

/// Where a write goes: the computer's for drivers and in system mode,
/// else the user's.
fn write_root(file: &[u16]) -> u32 {
    if is(file, "ODBCINST.INI") || mode() == SYSTEM { HKLM } else { HKCU }
}

fn write(sec: Option<W>, ent: Option<W>, val: Option<W>, file: Option<W>) -> i32 {
    let f = file_key(file);
    let Some(s) = sec.filter(|s| !s.is_empty()) else { return fail(GENERAL_ERR) };
    let r = write_root(&f);
    let ok = match (ent, val) {
        (Some(e), Some(v)) => set(r, &f, &s, &e, &v),
        // Gone already is as good.
        (e, _) => {
            remove(r, &f, &s, e.as_deref());
            true
        }
    };
    if ok { 1 } else { fail(WRITING_SYSINFO_FAILED) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLWritePrivateProfileString(sec: *const u8, ent: *const u8, val: *const u8, file: *const u8) -> i32 {
    begin("SQLWritePrivateProfileString");
    write(from_a(sec), from_a(ent), from_a(val), from_a(file))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLWritePrivateProfileStringW(sec: *const u16, ent: *const u16, val: *const u16, file: *const u16) -> i32 {
    begin("SQLWritePrivateProfileStringW");
    write(from_w(sec), from_w(ent), from_w(val), from_w(file))
}

// ---- Data sources ----

/// 1 to 32 characters, none of []{}(),;?*=!@ or a backslash.
pub fn valid(dsn: &[u16]) -> bool {
    !dsn.is_empty() && dsn.len() <= 32 && !dsn.iter().any(|&c| c < 0x80 && b"[]{}(),;?*=!@\\".contains(&(c as u8)))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLValidDSN(dsn: *const u8) -> i32 {
    begin("SQLValidDSN");
    from_a(dsn).is_some_and(|d| valid(&d)) as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLValidDSNW(dsn: *const u16) -> i32 {
    begin("SQLValidDSNW");
    from_w(dsn).is_some_and(|d| valid(&d)) as i32
}

/// A new data source: in the list, and its section with its driver's DLL.
fn add(dsn: Option<W>, driver: Option<W>) -> i32 {
    let Some(dsn) = dsn.filter(|d| valid(d)) else { return fail(INVALID_DSN) };
    let Some(driver) = driver.filter(|d| !d.is_empty()) else { return fail(INVALID_NAME) };
    let Some(dll) = get(BOTH, &odbcinst_ini(), &driver, &w("Driver")) else { return fail(COMPONENT_NOT_FOUND) };
    let (f, r) = (odbc_ini(), write_root(&odbc_ini()));
    remove(r, &f, &dsn, None);
    let listed = is(&dsn, "Default") || set(r, &f, &w("ODBC Data Sources"), &dsn, &driver);
    if listed && set(r, &f, &dsn, &w("Driver"), &dll) { 1 } else { fail(WRITING_SYSINFO_FAILED) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLWriteDSNToIni(dsn: *const u8, driver: *const u8) -> i32 {
    begin("SQLWriteDSNToIni");
    add(from_a(dsn), from_a(driver))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLWriteDSNToIniW(dsn: *const u16, driver: *const u16) -> i32 {
    begin("SQLWriteDSNToIniW");
    add(from_w(dsn), from_w(driver))
}

/// Take a data source out, from the first place in the mode that has it.
pub fn drop_dsn(dsn: &[u16]) -> i32 {
    let f = odbc_ini();
    let list = w("ODBC Data Sources");
    let root = roots(mode()).iter().copied().find(|&r| {
        let s = if r == HKCU { USER } else { SYSTEM };
        find(s, &f, dsn).is_some() || get(s, &f, &list, dsn).is_some()
    });
    if let Some(r) = root {
        remove(r, &f, dsn, None);
        remove(r, &f, &list, Some(dsn));
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLRemoveDSNFromIni(dsn: *const u8) -> i32 {
    begin("SQLRemoveDSNFromIni");
    from_a(dsn).filter(|d| valid(d)).map_or_else(|| fail(INVALID_DSN), |d| drop_dsn(&d))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLRemoveDSNFromIniW(dsn: *const u16) -> i32 {
    begin("SQLRemoveDSNFromIniW");
    from_w(dsn).filter(|d| valid(d)).map_or_else(|| fail(INVALID_DSN), |d| drop_dsn(&d))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLRemoveDefaultDataSource() -> i32 {
    begin("SQLRemoveDefaultDataSource");
    drop_dsn(&w("Default"))
}

// ---- File data sources ----

/// Where .dsn files are when no directory is given: the registry's
/// (ODBC.INI\ODBC File DSN, DefaultDSNDir), else Windows' default.
fn dsn_dir() -> W {
    get(BOTH, &odbc_ini(), &w("ODBC File DSN"), &w("DefaultDSNDir"))
        .map(|d| expand(&d))
        .filter(|d| !d.is_empty())
        .unwrap_or_else(|| {
            let d = expand(&w("%CommonProgramFiles%\\ODBC\\Data Sources"));
            if d[0] == b'%' as u16 { w("C:\\Program Files\\Common Files\\ODBC\\Data Sources") } else { d }
        })
}

/// A file data source's path: ".dsn" and the directory when left out.
fn dsn_path(name: &[u16]) -> W {
    let bs = |c: &u16| *c == b'\\' as u16 || *c == b'/' as u16 || *c == b':' as u16;
    let mut p = if name.iter().any(bs) {
        name.to_vec()
    } else {
        let mut d = dsn_dir();
        d.push(b'\\' as u16);
        d.extend_from_slice(name);
        d
    };
    if !p.rsplit(bs).next().unwrap_or(&p).contains(&(b'.' as u16)) {
        p.extend(w(".dsn"));
    }
    p
}

/// Part of a .dsn file: an entry, a section's entries ("KEY=value" each)
/// or the sections' names. None: no such file.
fn read_dsn(file: Option<W>, app: Option<W>, key: Option<W>) -> Option<W> {
    let p = z(&dsn_path(&file?));
    if unsafe { GetFileAttributesW(p.as_ptr()) } == u32::MAX {
        return None;
    }
    let ptr = |s: &Option<W>| s.as_ref().map_or(core::ptr::null(), |s| s.as_ptr());
    let (a, k) = (app.map(|s| z(&s)), key.map(|s| z(&s)));
    let ask = |k: *const u16| {
        let mut b = alloc::vec![0u16; 0x4000];
        let n = unsafe { GetPrivateProfileStringW(ptr(&a), k, [0u16].as_ptr(), b.as_mut_ptr(), 0x4000, p.as_ptr()) };
        b.truncate(n as usize);
        b
    };
    let v = ask(ptr(&k));
    if a.is_none() || k.is_some() {
        return Some(v);
    }
    let mut out = Vec::new();
    for e in v.split(|&c| c == 0).filter(|e| !e.is_empty()) {
        out.extend_from_slice(e);
        out.push(b'=' as u16);
        out.extend(ask(z(e).as_ptr()));
        out.push(0);
    }
    Some(out)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLReadFileDSN(file: *const u8, app: *const u8, key: *const u8, buf: *mut u8, cap: u16, len: *mut u16) -> i32 {
    begin("SQLReadFileDSN");
    let Some(v) = read_dsn(from_a(file), from_a(app), from_a(key)) else { return fail(INVALID_PATH) };
    let v = w2a(&v);
    put(len, v.len() as u16);
    if put_a(&v, buf, cap as usize) { 1 } else { fail(OUTPUT_STRING_TRUNCATED) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLReadFileDSNW(file: *const u16, app: *const u16, key: *const u16, buf: *mut u16, cap: u16, len: *mut u16) -> i32 {
    begin("SQLReadFileDSNW");
    let Some(v) = read_dsn(from_w(file), from_w(app), from_w(key)) else { return fail(INVALID_PATH) };
    put(len, v.len() as u16);
    if put_w(&v, buf, cap as usize) { 1 } else { fail(OUTPUT_STRING_TRUNCATED) }
}

fn write_dsn(file: Option<W>, app: Option<W>, key: Option<W>, val: Option<W>) -> i32 {
    let (Some(f), Some(a)) = (file, app) else { return fail(INVALID_PATH) };
    let p = z(&dsn_path(&f));
    // The directory may not be there yet.
    for (i, &c) in p.iter().enumerate().skip(3) {
        if c == b'\\' as u16 {
            unsafe { CreateDirectoryW(z(&p[..i]).as_ptr(), 0) };
        }
    }
    let (k, v) = (key.map(|s| z(&s)), val.map(|s| z(&s)));
    let ptr = |s: &Option<W>| s.as_ref().map_or(core::ptr::null(), |s| s.as_ptr());
    if unsafe { WritePrivateProfileStringW(z(&a).as_ptr(), ptr(&k), ptr(&v), p.as_ptr()) } != 0 { 1 } else { fail(REQUEST_FAILED) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLWriteFileDSN(file: *const u8, app: *const u8, key: *const u8, val: *const u8) -> i32 {
    begin("SQLWriteFileDSN");
    write_dsn(from_a(file), from_a(app), from_a(key), from_a(val))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLWriteFileDSNW(file: *const u16, app: *const u16, key: *const u16, val: *const u16) -> i32 {
    begin("SQLWriteFileDSNW");
    write_dsn(from_w(file), from_w(app), from_w(key), from_w(val))
}
