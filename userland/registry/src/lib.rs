//! REGISTRY.DLL: the OS/2 registry, the Win32 registry calls (RegOpenKeyExA
//! and friends) that Open32 (PMWINX.DLL forwards its Reg* calls here) and
//! the Registry Editor (REGEDIT2.EXE) use. IBM's REGISTRY keeps its keys in
//! \OS2\SYSTEM\SYSTEM.DAT and USER.DAT, binary files it maps into shared
//! memory; rs2 keeps them in two profiles (OS/2 INI files, through
//! PMSHAPI, which shares them between processes and writes them through
//! safely): \OS2\SYSTEM\REGSYS.INI for HKEY_LOCAL_MACHINE and REGUSER.INI
//! for HKEY_USERS.
//!
//! A key is a profile application named by its path from the root
//! ("HKLM\SOFTWARE\IBM", upper case: names are case-insensitive) with a
//! key "K" holding the name as it was given; a value is a key "V" + its
//! name in upper case holding the type (ULONG), the length of the name as
//! given (USHORT), that name and the data. The predefined keys are IBM's
//! (Open32's os2win.h): HKEY_CLASSES_ROOT is HKEY_LOCAL_MACHINE\SOFTWARE\
//! Classes, HKEY_CURRENT_USER is HKEY_USERS\.default, HKEY_CURRENT_CONFIG
//! is HKEY_LOCAL_MACHINE\CONFIG\0001, as in IBM's REGISTRY; the Win32
//! values of the handles (0x80000000 on) are taken too. HKEY_DYN_DATA's
//! keys are kept in the system file under DYN. Keys are deleted with their
//! subkeys (as in Windows 95). Names and string data are kept in the
//! process code page; the W calls (wide.rs) convert at the boundary, as
//! IBM's convert their names. A key with OS2_INI_FILE_NAME,
//! OS2_INI_APP_NAME and OS2_INI_ACCESS_METHOD values shows other data as
//! its values (map.rs: an OS/2 profile application, the locale's items).

#![no_std]
#![no_main]
#![allow(non_snake_case)]

extern crate alloc;
extern crate os2;

use alloc::vec::Vec;

mod exports;
mod map;
mod spool;
mod wide;

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.start")]
pub extern "C" fn _start(_hmod: u32, _flag: u32) -> u32 {
    1
}

unsafe extern "C" {
    #[link_name = "PMSHAPI.102"]
    fn PrfOpenProfile(hab: u32, name: *const u8) -> u32;
    #[link_name = "PMSHAPI.101"]
    fn PrfQueryProfileSize(hini: u32, app: *const u8, key: *const u8, size: *mut u32) -> u32;
    #[link_name = "PMSHAPI.117"]
    fn PrfQueryProfileData(hini: u32, app: *const u8, key: *const u8, buf: *mut u8, len: *mut u32) -> u32;
    #[link_name = "PMSHAPI.118"]
    fn PrfWriteProfileData(hini: u32, app: *const u8, key: *const u8, data: *const u8, len: u32) -> u32;
}

const ERROR_SUCCESS: u32 = 0;
const ERROR_FILE_NOT_FOUND: u32 = 2;
const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_GEN_FAILURE: u32 = 31;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INVALID_NAME: u32 = 123;
const ERROR_MORE_DATA: u32 = 234;
const ERROR_NO_MORE_ITEMS: u32 = 259;
const ERROR_BADKEY: u32 = 1010;
const ERROR_CANTOPEN: u32 = 1011;

const REG_SZ: u32 = 1;
const REG_BINARY: u32 = 3;
const REG_CREATED_NEW_KEY: u32 = 1;
const REG_OPENED_EXISTING_KEY: u32 = 2;

/// The two files.
#[derive(Clone, Copy, PartialEq)]
enum Hive {
    System,
    User,
}

/// An open key: its file and path (upper case, from the root: "HKLM",
/// "HKLM\SOFTWARE").
#[derive(Clone)]
struct Key {
    hive: Hive,
    path: Vec<u8>,
}

/// Open keys of this process (the DLL's data are per process): handle
/// = index + KEY_BASE.
static mut OPEN: Vec<Option<Key>> = Vec::new();
static mut FILES: [u32; 2] = [0, 0];
const KEY_BASE: u32 = 0x5245_0000;

fn open_keys() -> &'static mut Vec<Option<Key>> {
    unsafe { &mut *core::ptr::addr_of_mut!(OPEN) }
}

/// The profile of a hive, opened on first use.
fn file(h: Hive) -> u32 {
    let i = h as usize;
    let files = unsafe { &mut *core::ptr::addr_of_mut!(FILES) };
    if files[i] == 0 {
        let mut drive = 3u32;
        // QSV_BOOT_DRIVE.
        unsafe { os2::DosQuerySysInfo(5, 5, &mut drive, 4) };
        let mut name = Vec::new();
        name.push(b'@' + drive as u8);
        name.extend_from_slice(if h == Hive::System { b":\\OS2\\SYSTEM\\REGSYS.INI\0" } else { b":\\OS2\\SYSTEM\\REGUSER.INI\0" });
        files[i] = unsafe { PrfOpenProfile(0, name.as_ptr()) };
        // The keys other predefined keys stand for (IBM's KRegInit makes
        // them too), and the keys IBM's REGCONV makes when OS/2 is
        // installed: Windows' font list in OS2.INI's PM_Fonts, the
        // international settings from the locale.
        if files[i] != 0 {
            let mut ini = Vec::new();
            ini.push(b'@' + drive as u8);
            ini.extend_from_slice(b":\\OS2\\OS2.INI");
            let fonts: [&[u8]; 3] = [&ini, b"PM_Fonts", b"profile_sz"];
            let uls: [&[u8]; 3] = [b"", b"", b"uls"];
            match h {
                Hive::System => {
                    create(h, b"HKLM", b"SOFTWARE\\Classes");
                    // Windows always has these: COM servers' registration
                    // opens them rather than making them.
                    create(h, b"HKLM", b"SOFTWARE\\Classes\\CLSID");
                    create(h, b"HKLM", b"SOFTWARE\\Classes\\Interface");
                    create(h, b"HKLM", b"SOFTWARE\\Classes\\TypeLib");
                    seed_msxml(h);
                    create(h, b"HKLM", b"CONFIG\\0001");
                    create(h, b"HKLM", b"System\\CurrentControlSet\\Control");
                    create_mapping(h, b"HKLM", b"SOFTWARE\\MICROSOFT\\WINDOWS\\CURRENTVERSION\\FONTS", fonts);
                    create_mapping(h, b"HKLM", b"SOFTWARE\\WIN.INI\\WINI_FONTS", fonts);
                    create_mapping(h, b"HKLM", b"SOFTWARE\\WIN.INI\\WINI_INTL", uls);
                }
                Hive::User => {
                    create(h, b"HKU", b".default\\SOFTWARE\\MICROSOFT\\WINDOWS\\CURRENTVERSION");
                    create_mapping(h, b"HKU", b".default\\CONTROL PANEL\\INTERNATIONAL", uls);
                }
            }
        }
    }
    files[i]
}

/// MSXML 3's classes (W32XML.DLL is msxml3.dll, userland/w32xml):
/// registered from the start, as Windows has them. (CLSID, name, ProgID,
/// version-independent ProgID); W32XML's DllRegisterServer writes the same.
const MSXML: [(&[u8], &[u8], &[u8], &[u8]); 11] = [
    (b"{2933BF90-7B36-11D2-B20E-00C04F983E60}", b"XML DOM Document", b"Microsoft.XMLDOM", b"Microsoft.XMLDOM"),
    (b"{2933BF91-7B36-11D2-B20E-00C04F983E60}", b"Free Threaded XML DOM Document", b"Microsoft.FreeThreadedXMLDOM", b"Microsoft.FreeThreadedXMLDOM"),
    (b"{F5078F1B-C551-11D3-89B9-0000F81FE221}", b"XML DOM Document 2.6", b"Msxml2.DOMDocument.2.6", b"Msxml2.DOMDocument"),
    (b"{F5078F1C-C551-11D3-89B9-0000F81FE221}", b"Free Threaded XML DOM Document 2.6", b"Msxml2.FreeThreadedDOMDocument.2.6", b"Msxml2.FreeThreadedDOMDocument"),
    (b"{F5078F32-C551-11D3-89B9-0000F81FE221}", b"XML DOM Document 3.0", b"Msxml2.DOMDocument.3.0", b"Msxml2.DOMDocument"),
    (b"{F5078F33-C551-11D3-89B9-0000F81FE221}", b"Free Threaded XML DOM Document 3.0", b"Msxml2.FreeThreadedDOMDocument.3.0", b"Msxml2.FreeThreadedDOMDocument"),
    (b"{ED8C108E-4349-11D2-91A4-00C04F7969E8}", b"XML HTTP Request", b"Microsoft.XMLHTTP", b"Microsoft.XMLHTTP"),
    (b"{F5078F1E-C551-11D3-89B9-0000F81FE221}", b"XML HTTP 2.6", b"Msxml2.XMLHTTP.2.6", b"Msxml2.XMLHTTP"),
    (b"{F5078F35-C551-11D3-89B9-0000F81FE221}", b"XML HTTP 3.0", b"Msxml2.XMLHTTP.3.0", b"Msxml2.XMLHTTP"),
    (b"{F5078F1D-C551-11D3-89B9-0000F81FE221}", b"XML Schema Cache 2.6", b"Msxml2.XMLSchemaCache.2.6", b"Msxml2.XMLSchemaCache"),
    (b"{F5078F34-C551-11D3-89B9-0000F81FE221}", b"XML Schema Cache 3.0", b"Msxml2.XMLSchemaCache.3.0", b"Msxml2.XMLSchemaCache"),
];

fn seed_msxml(h: Hive) {
    let classes = |tail: &[&[u8]]| {
        let mut p = b"SOFTWARE\\Classes".to_vec();
        for t in tail {
            p.push(b'\\');
            p.extend_from_slice(t);
        }
        p
    };
    let last = classes(&[b"CLSID", MSXML[MSXML.len() - 1].0, b"InprocServer32"]);
    if exists(&Key { hive: h, path: join(b"HKLM", &last) }) {
        return;
    }
    let set = |sub: &[u8], name: &[u8], v: &[u8]| {
        if create(h, b"HKLM", sub) {
            put(file(h), &join(b"HKLM", sub), Some(&value_key(name)), Some(&encode(name, REG_SZ, &z(v))));
        }
    };
    for (clsid, name, progid, indep) in MSXML {
        set(&classes(&[b"CLSID", clsid]), b"", name);
        set(&classes(&[b"CLSID", clsid, b"InprocServer32"]), b"", b"msxml3.dll");
        set(&classes(&[b"CLSID", clsid, b"InprocServer32"]), b"ThreadingModel", b"Both");
        set(&classes(&[b"CLSID", clsid, b"ProgID"]), b"", progid);
        set(&classes(&[b"CLSID", clsid, b"VersionIndependentProgID"]), b"", indep);
        for p in [progid, indep] {
            set(&classes(&[p]), b"", name);
            set(&classes(&[p, b"CLSID"]), b"", clsid);
        }
    }
}

fn upper(s: &[u8]) -> Vec<u8> {
    s.iter().map(|c| c.to_ascii_uppercase()).collect()
}

fn cstr(p: *const u8) -> Vec<u8> {
    if p.is_null() {
        return Vec::new();
    }
    (0..).map(|i| unsafe { *p.add(i) }).take_while(|&b| b != 0).collect()
}

fn z(s: &[u8]) -> Vec<u8> {
    let mut v = s.to_vec();
    v.push(0);
    v
}

/// The key a handle stands for: the predefined keys (Open32's and
/// Win32's handles) and the open ones.
fn key_of(h: u32) -> Option<Key> {
    let k = |hive, p: &[u8]| Some(Key { hive, path: p.to_vec() });
    match h {
        0xffff_ffec | 0x8000_0000 => k(Hive::System, b"HKLM\\SOFTWARE\\CLASSES"),
        0xffff_ffed | 0x8000_0003 => k(Hive::User, b"HKU"),
        0xffff_ffee | 0x8000_0001 => k(Hive::User, b"HKU\\.DEFAULT"),
        0xffff_ffef | 0x8000_0002 => k(Hive::System, b"HKLM"),
        0xffff_fff0 | 0x8000_0005 => k(Hive::System, b"HKLM\\CONFIG\\0001"),
        0xffff_fff1 | 0x8000_0006 => k(Hive::System, b"DYN"),
        _ => {
            let i = h.checked_sub(KEY_BASE)? as usize;
            open_keys().get(i)?.clone()
        }
    }
}

fn predefined(h: u32) -> bool {
    (0xffff_ffec..=0xffff_fffb).contains(&h) || (0x8000_0000..=0x8000_0006).contains(&h)
}

/// The paths of the subkeys a relative path names ("a\b", "\a", "").
fn join(base: &[u8], sub: &[u8]) -> Vec<u8> {
    let mut p = base.to_vec();
    for part in sub.split(|&c| c == b'\\').filter(|s| !s.is_empty()) {
        p.push(b'\\');
        p.extend(upper(part));
    }
    p
}

/// Every key name (profile application) in a hive.
fn apps(h: Hive) -> Vec<Vec<u8>> {
    names(file(h), core::ptr::null())
}

/// The NUL-separated list of applications (app NULL) or keys of one.
fn names(hini: u32, app: *const u8) -> Vec<Vec<u8>> {
    let mut cb = 0;
    if hini == 0 || unsafe { PrfQueryProfileSize(hini, app, core::ptr::null(), &mut cb) } == 0 || cb == 0 {
        return Vec::new();
    }
    let mut buf = alloc::vec![0u8; cb as usize];
    let mut n = cb;
    unsafe { PrfQueryProfileData(hini, app, core::ptr::null(), buf.as_mut_ptr(), &mut n) };
    buf.split(|&c| c == 0).filter(|s| !s.is_empty()).map(|s| s.to_vec()).collect()
}

fn get(hini: u32, app: &[u8], key: &[u8]) -> Option<Vec<u8>> {
    let (a, k) = (z(app), z(key));
    let mut cb = 0;
    if unsafe { PrfQueryProfileSize(hini, a.as_ptr(), k.as_ptr(), &mut cb) } == 0 {
        return None;
    }
    let mut buf = alloc::vec![0u8; cb as usize];
    let mut n = cb;
    if cb > 0 && unsafe { PrfQueryProfileData(hini, a.as_ptr(), k.as_ptr(), buf.as_mut_ptr(), &mut n) } == 0 {
        return None;
    }
    buf.truncate(n as usize);
    Some(buf)
}

fn put(hini: u32, app: &[u8], key: Option<&[u8]>, data: Option<&[u8]>) -> bool {
    let a = z(app);
    let k = key.map(z);
    let kp = k.as_ref().map_or(core::ptr::null(), |k| k.as_ptr());
    let (dp, n) = data.map_or((core::ptr::null(), 0), |d| (if d.is_empty() { b"\0".as_ptr() } else { d.as_ptr() }, d.len() as u32));
    unsafe { PrfWriteProfileData(hini, a.as_ptr(), kp, dp, n) != 0 }
}

/// A root key ("HKLM", "HKU", "DYN") always exists.
fn exists(k: &Key) -> bool {
    !k.path.contains(&b'\\') || get(file(k.hive), &k.path, b"K").is_some()
}

/// Create the key and the keys above it; `names` holds the names as
/// given for the components after `base`.
fn create(hive: Hive, base: &[u8], sub: &[u8]) -> bool {
    let hini = file(hive);
    let mut p = base.to_vec();
    for part in sub.split(|&c| c == b'\\').filter(|s| !s.is_empty()) {
        p.push(b'\\');
        p.extend(upper(part));
        if get(hini, &p, b"K").is_none() && !put(hini, &p, Some(b"K"), Some(part)) {
            return false;
        }
    }
    true
}

/// The subkeys of a key: (path, name as given), sorted by name.
fn children(k: &Key) -> Vec<(Vec<u8>, Vec<u8>)> {
    let hini = file(k.hive);
    let mut prefix = k.path.clone();
    prefix.push(b'\\');
    let mut v: Vec<(Vec<u8>, Vec<u8>)> = apps(k.hive)
        .into_iter()
        .filter(|a| a.starts_with(&prefix) && !a[prefix.len()..].contains(&b'\\') && a.len() > prefix.len())
        .map(|a| {
            let name = get(hini, &a, b"K").unwrap_or_else(|| a[prefix.len()..].to_vec());
            (a, name)
        })
        .collect();
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v
}

/// A value: (name as given, type, data).
fn decode(raw: &[u8]) -> Option<(Vec<u8>, u32, Vec<u8>)> {
    if raw.len() < 6 {
        return None;
    }
    let ty = u32::from_le_bytes(raw[0..4].try_into().ok()?);
    let n = u16::from_le_bytes(raw[4..6].try_into().ok()?) as usize;
    let name = raw.get(6..6 + n)?.to_vec();
    Some((name, ty, raw[6 + n..].to_vec()))
}

fn encode(name: &[u8], ty: u32, data: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(6 + name.len() + data.len());
    v.extend_from_slice(&ty.to_le_bytes());
    v.extend_from_slice(&(name.len() as u16).to_le_bytes());
    v.extend_from_slice(name);
    v.extend_from_slice(data);
    v
}

/// A key that maps its values (IBM's REGCONV makes them when OS/2 is
/// installed), made with its OS2_INI_* values when it is not there yet:
/// [file, application, access method], empty ones left out.
fn create_mapping(hive: Hive, base: &[u8], sub: &[u8], vals: [&[u8]; 3]) {
    let k = Key { hive, path: join(base, sub) };
    if exists(&k) || !create(hive, base, sub) {
        return;
    }
    let hini = file(hive);
    for (name, v) in [map::FILE_NAME, map::APP_NAME, map::ACCESS_METHOD].iter().zip(vals) {
        if !v.is_empty() {
            put(hini, &k.path, Some(&value_key(name)), Some(&encode(name, REG_SZ, &z(v))));
        }
    }
}

/// The values stored with a key, in the order they were made.
fn stored(k: &Key) -> Vec<(Vec<u8>, u32, Vec<u8>)> {
    let hini = file(k.hive);
    let a = z(&k.path);
    names(hini, a.as_ptr()).into_iter().filter(|n| n.first() == Some(&b'V')).filter_map(|n| get(hini, &k.path, &n).and_then(|raw| decode(&raw))).collect()
}

fn value_key(name: &[u8]) -> Vec<u8> {
    let mut v = alloc::vec![b'V'];
    v.extend(upper(name));
    v
}

fn new_handle(k: Key) -> u32 {
    let keys = open_keys();
    let i = match keys.iter().position(|e| e.is_none()) {
        Some(i) => {
            keys[i] = Some(k);
            i
        }
        None => {
            keys.push(Some(k));
            keys.len() - 1
        }
    };
    KEY_BASE + i as u32
}

/// Copy `src` (and a NUL when `nul`) into a caller's buffer of *pcb
/// bytes; *pcb becomes the size needed.
fn copy_out(src: &[u8], nul: bool, buf: *mut u8, pcb: *mut u32) -> u32 {
    let need = src.len() + nul as usize;
    if pcb.is_null() {
        return if buf.is_null() { ERROR_SUCCESS } else { ERROR_INVALID_PARAMETER };
    }
    let have = unsafe { *pcb } as usize;
    unsafe { *pcb = need as u32 };
    if buf.is_null() {
        return ERROR_SUCCESS;
    }
    if have < need {
        return ERROR_MORE_DATA;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(src.as_ptr(), buf, src.len());
        if nul {
            *buf.add(src.len()) = 0;
        }
    }
    ERROR_SUCCESS
}

/// The string data a value of type REG_SZ, REG_EXPAND_SZ or REG_MULTI_SZ
/// is stored with: its NUL is part of the data.
fn is_string(ty: u32) -> bool {
    matches!(ty, 1 | 2 | 7)
}

fn set_out(p: *mut u32, v: u32) {
    if !p.is_null() {
        unsafe { *p = v };
    }
}

// ---- What the A and W calls share: names and data in the code page ----

/// The key a handle and a relative path name, or an error.
fn subkey(h: u32, sub: &[u8]) -> Result<Key, u32> {
    let base = key_of(h).ok_or(ERROR_BADKEY)?;
    if file(base.hive) == 0 {
        return Err(ERROR_CANTOPEN);
    }
    Ok(Key { hive: base.hive, path: join(&base.path, sub) })
}

pub(crate) fn open_key(h: u32, sub: &[u8], out: *mut u32) -> u32 {
    if out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let k = match subkey(h, sub) {
        Ok(k) => k,
        Err(e) => return e,
    };
    if !exists(&k) {
        return ERROR_FILE_NOT_FOUND;
    }
    // A spooler_key key's subkeys are the queues as they are now.
    if mapping_of(&k).is_some_and(|m| m.method == Some(map::Method::SpoolerKey)) {
        spool::refresh(&k);
    }
    unsafe { *out = new_handle(k) };
    ERROR_SUCCESS
}

pub(crate) fn create_key(h: u32, sub: &[u8], out: *mut u32, disp: *mut u32) -> u32 {
    if out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Some(base) = key_of(h) else { return ERROR_BADKEY };
    if file(base.hive) == 0 {
        return ERROR_CANTOPEN;
    }
    if !exists(&base) {
        return ERROR_BADKEY;
    }
    let k = Key { hive: base.hive, path: join(&base.path, sub) };
    let was = exists(&k);
    if !was && !create(base.hive, &base.path, sub) {
        return ERROR_ACCESS_DENIED;
    }
    set_out(disp, if was { REG_OPENED_EXISTING_KEY } else { REG_CREATED_NEW_KEY });
    unsafe { *out = new_handle(k) };
    ERROR_SUCCESS
}

pub(crate) fn delete_key(h: u32, sub: &[u8]) -> u32 {
    let Some(base) = key_of(h) else { return ERROR_BADKEY };
    if sub.iter().all(|&c| c == b'\\') && predefined(h) {
        return ERROR_INVALID_PARAMETER;
    }
    let k = Key { hive: base.hive, path: join(&base.path, sub) };
    if !k.path.contains(&b'\\') {
        return ERROR_ACCESS_DENIED;
    }
    if !exists(&k) {
        return ERROR_FILE_NOT_FOUND;
    }
    let hini = file(k.hive);
    let mut prefix = k.path.clone();
    prefix.push(b'\\');
    for a in apps(k.hive) {
        if a == k.path || a.starts_with(&prefix) {
            put(hini, &a, None, None);
        }
    }
    ERROR_SUCCESS
}

/// A key's name as given.
fn key_name(k: &Key) -> Vec<u8> {
    let last = k.path.rsplit(|&c| c == b'\\').next().unwrap_or(&[]).to_vec();
    get(file(k.hive), &k.path, b"K").unwrap_or(last)
}

/// The mapping of a key (map.rs), from its stored values (a
/// spooler_value key's name too).
fn mapping_of(k: &Key) -> Option<map::Map> {
    let mut m = map::mapping(&stored(k), b"")?;
    if m.method == Some(map::Method::SpoolerValue) {
        m.name = key_name(k);
    }
    Some(m)
}

/// A value's type and data. A key that maps its values reads its own
/// OS2_INI_* values and the unnamed one from the registry, the others
/// from what it maps.
pub(crate) fn query_value(h: u32, name: &[u8]) -> Result<(u32, Vec<u8>), u32> {
    let k = key_of(h).ok_or(ERROR_BADKEY)?;
    if !name.is_empty() && !map::is_map_name(name) {
        if let Some(m) = mapping_of(&k).filter(|m| m.maps_values()) {
            return m.get(name);
        }
    }
    let raw = get(file(k.hive), &k.path, &value_key(name));
    match raw.as_deref().and_then(decode) {
        Some((_, t, d)) => Ok((t, d)),
        None if name.is_empty() => Ok((REG_SZ, alloc::vec![0])),
        None => Err(ERROR_FILE_NOT_FOUND),
    }
}

/// The i-th value: (name, type, data); a key that maps its values lists
/// what it maps (not its OS2_INI_* values; a spooler_key key its other
/// values).
pub(crate) fn enum_value(h: u32, i: u32) -> Result<(Vec<u8>, u32, Vec<u8>), u32> {
    let k = key_of(h).ok_or(ERROR_BADKEY)?;
    match mapping_of(&k) {
        Some(m) if m.maps_values() => m.ith(i),
        Some(_) => stored(&k).into_iter().filter(|v| !map::is_map_name(&v.0)).nth(i as usize).ok_or(ERROR_NO_MORE_ITEMS),
        None => stored(&k).into_iter().nth(i as usize).ok_or(ERROR_NO_MORE_ITEMS),
    }
}

/// Every value enum_value lists (for a mapped key, up to the first
/// error, as IBM's RegQueryInfoKey counts them).
fn all_values(k: &Key) -> Vec<(Vec<u8>, u32, Vec<u8>)> {
    match mapping_of(k) {
        Some(m) if m.maps_values() => (0..).map_while(|i| m.ith(i).ok()).collect(),
        Some(_) => stored(k).into_iter().filter(|v| !map::is_map_name(&v.0)).collect(),
        None => stored(k),
    }
}

/// The i-th subkey's name as given.
pub(crate) fn enum_key(h: u32, i: u32) -> Result<Vec<u8>, u32> {
    let k = key_of(h).ok_or(ERROR_BADKEY)?;
    children(&k).into_iter().nth(i as usize).map(|c| c.1).ok_or(ERROR_NO_MORE_ITEMS)
}

/// Store a value. Its OS2_INI_* values (REG_SZ) make a key map its
/// values: only on a key without other values, and only with an access
/// method IBM's REGISTRY knows; a key that maps takes no other values.
/// Strings get their NUL when the data leave it out.
pub(crate) fn set_value(h: u32, name: &[u8], ty: u32, mut d: Vec<u8>) -> u32 {
    let Some(k) = key_of(h) else { return ERROR_BADKEY };
    if !exists(&k) {
        return ERROR_BADKEY;
    }
    if is_string(ty) && d.last() != Some(&0) {
        d.push(0);
    }
    let vals = stored(&k);
    if ty == REG_SZ && map::is_map_name(name) {
        if !vals.iter().all(|v| v.1 == REG_SZ && map::is_map_name(&v.0)) {
            return ERROR_INVALID_NAME;
        }
        if map::same(name, map::ACCESS_METHOD) && map::method(&d).is_none() {
            return ERROR_INVALID_NAME;
        }
    } else if map::mapping(&vals, b"").is_some() {
        return ERROR_INVALID_NAME;
    }
    let hini = file(k.hive);
    // The key of a root's values.
    if get(hini, &k.path, b"K").is_none() && !put(hini, &k.path, Some(b"K"), Some(&k.path)) {
        return ERROR_ACCESS_DENIED;
    }
    if !put(hini, &k.path, Some(&value_key(name)), Some(&encode(name, ty, &d))) {
        return ERROR_ACCESS_DENIED;
    }
    if ty == REG_SZ && map::same(name, map::ACCESS_METHOD) && map::method(&d) == Some(map::Method::SpoolerKey) {
        spool::refresh(&k);
    }
    ERROR_SUCCESS
}

/// Delete a value; of a key that maps its values only the OS2_INI_*
/// values and the unnamed one (what it maps is not written).
pub(crate) fn delete_value(h: u32, name: &[u8]) -> u32 {
    let Some(k) = key_of(h) else { return ERROR_BADKEY };
    if !name.is_empty() && !map::is_map_name(name) && mapping_of(&k).is_some() {
        return ERROR_INVALID_NAME;
    }
    let vk = value_key(name);
    let hini = file(k.hive);
    if get(hini, &k.path, &vk).is_none() {
        return ERROR_FILE_NOT_FOUND;
    }
    if put(hini, &k.path, Some(&vk), None) { ERROR_SUCCESS } else { ERROR_ACCESS_DENIED }
}

/// What RegQueryInfoKey reports: the subkey names and the values.
pub(crate) fn key_info(h: u32) -> Result<(Vec<Vec<u8>>, Vec<(Vec<u8>, u32, Vec<u8>)>), u32> {
    let k = key_of(h).ok_or(ERROR_BADKEY)?;
    Ok((children(&k).into_iter().map(|c| c.1).collect(), all_values(&k)))
}

pub(crate) fn zero_filetime(ft: *mut u32) {
    if !ft.is_null() {
        unsafe {
            *ft = 0;
            *ft.add(1) = 0;
        }
    }
}

// ---- The calls ----

/// RegOpenKeyExA(hKey, lpSubKey, ulOptions, samDesired, phkResult).
#[unsafe(no_mangle)]
pub extern "C" fn RegOpenKeyExA(h: u32, sub: *const u8, _opt: u32, _sam: u32, out: *mut u32) -> u32 {
    open_key(h, &cstr(sub), out)
}

/// RegOpenKeyA(hKey, lpSubKey, phkResult).
#[unsafe(no_mangle)]
pub extern "C" fn RegOpenKeyA(h: u32, sub: *const u8, out: *mut u32) -> u32 {
    RegOpenKeyExA(h, sub, 0, 0, out)
}

/// RegCreateKeyExA(hKey, lpSubKey, Reserved, lpClass, dwOptions,
/// samDesired, lpSecurityAttributes, phkResult, lpdwDisposition).
#[unsafe(no_mangle)]
pub extern "C" fn RegCreateKeyExA(h: u32, sub: *const u8, _r: u32, _class: *const u8, _opt: u32, _sam: u32, _sec: u32, out: *mut u32, disp: *mut u32) -> u32 {
    create_key(h, &cstr(sub), out, disp)
}

/// RegCreateKeyA(hKey, lpSubKey, phkResult).
#[unsafe(no_mangle)]
pub extern "C" fn RegCreateKeyA(h: u32, sub: *const u8, out: *mut u32) -> u32 {
    RegCreateKeyExA(h, sub, 0, core::ptr::null(), 0, 0, 0, out, core::ptr::null_mut())
}

/// RegCloseKey(hKey).
#[unsafe(no_mangle)]
pub extern "C" fn RegCloseKey(h: u32) -> u32 {
    if predefined(h) {
        return ERROR_SUCCESS;
    }
    let Some(i) = h.checked_sub(KEY_BASE) else { return ERROR_BADKEY };
    match open_keys().get_mut(i as usize) {
        Some(e @ Some(_)) => {
            *e = None;
            ERROR_SUCCESS
        }
        _ => ERROR_BADKEY,
    }
}

/// RegFlushKey(hKey): the profiles are written through already.
#[unsafe(no_mangle)]
pub extern "C" fn RegFlushKey(h: u32) -> u32 {
    if key_of(h).is_some() { ERROR_SUCCESS } else { ERROR_BADKEY }
}

/// RegDeleteKeyA(hKey, lpSubKey): with its subkeys and values. A
/// predefined key itself cannot be deleted.
#[unsafe(no_mangle)]
pub extern "C" fn RegDeleteKeyA(h: u32, sub: *const u8) -> u32 {
    delete_key(h, &cstr(sub))
}

/// RegDeleteValueA(hKey, lpValueName).
#[unsafe(no_mangle)]
pub extern "C" fn RegDeleteValueA(h: u32, name: *const u8) -> u32 {
    delete_value(h, &cstr(name))
}

/// RegEnumKeyExA(hKey, dwIndex, lpName, lpcName, lpReserved, lpClass,
/// lpcClass, lpftLastWriteTime): *lpcName counts characters without the
/// NUL on return.
#[unsafe(no_mangle)]
pub extern "C" fn RegEnumKeyExA(h: u32, i: u32, name: *mut u8, pcch: *mut u32, _r: u32, class: *mut u8, pcclass: *mut u32, ft: *mut u32) -> u32 {
    if key_of(h).is_none() {
        return ERROR_BADKEY;
    }
    if name.is_null() || pcch.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let n = match enum_key(h, i) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let mut cb = unsafe { *pcch };
    let r = copy_out(&n, true, name, &mut cb);
    if r != ERROR_SUCCESS {
        return r;
    }
    unsafe { *pcch = n.len() as u32 };
    if !class.is_null() && !pcclass.is_null() && unsafe { *pcclass } > 0 {
        unsafe {
            *class = 0;
            *pcclass = 0;
        }
    }
    zero_filetime(ft);
    ERROR_SUCCESS
}

/// RegEnumKeyA(hKey, dwIndex, lpName, cchName).
#[unsafe(no_mangle)]
pub extern "C" fn RegEnumKeyA(h: u32, i: u32, name: *mut u8, cch: u32) -> u32 {
    let mut n = cch;
    RegEnumKeyExA(h, i, name, &mut n, 0, core::ptr::null_mut(), core::ptr::null_mut(), core::ptr::null_mut())
}

/// RegEnumValueA(hKey, dwIndex, lpValueName, lpcValueName, lpReserved,
/// lpType, lpData, lpcbData).
#[unsafe(no_mangle)]
pub extern "C" fn RegEnumValueA(h: u32, i: u32, name: *mut u8, pcch: *mut u32, _r: u32, ty: *mut u32, data: *mut u8, pcb: *mut u32) -> u32 {
    if key_of(h).is_none() {
        return ERROR_BADKEY;
    }
    if name.is_null() || pcch.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let (n, t, d) = match enum_value(h, i) {
        Ok(v) => v,
        Err(e) => return e,
    };
    let mut cb = unsafe { *pcch };
    let r = copy_out(&n, true, name, &mut cb);
    if r != ERROR_SUCCESS {
        return r;
    }
    unsafe { *pcch = n.len() as u32 };
    set_out(ty, t);
    if !pcb.is_null() {
        return copy_out(&d, false, data, pcb);
    }
    ERROR_SUCCESS
}

/// RegQueryValueExA(hKey, lpValueName, lpReserved, lpType, lpData,
/// lpcbData): a missing unnamed value reads as an empty REG_SZ.
#[unsafe(no_mangle)]
pub extern "C" fn RegQueryValueExA(h: u32, name: *const u8, _r: u32, ty: *mut u32, data: *mut u8, pcb: *mut u32) -> u32 {
    if pcb.is_null() && !data.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let (t, d) = match query_value(h, &cstr(name)) {
        Ok(v) => v,
        Err(e) => return e,
    };
    set_out(ty, t);
    copy_out(&d, false, data, pcb)
}

/// RegQueryValueA(hKey, lpSubKey, lpValue, lpcbValue): the unnamed value
/// of a subkey, a string.
#[unsafe(no_mangle)]
pub extern "C" fn RegQueryValueA(h: u32, sub: *const u8, data: *mut u8, pcb: *mut u32) -> u32 {
    let mut k = 0;
    let r = RegOpenKeyExA(h, sub, 0, 0, &mut k);
    if r != ERROR_SUCCESS {
        return r;
    }
    let r = RegQueryValueExA(k, b"\0".as_ptr(), 0, core::ptr::null_mut(), data, pcb);
    RegCloseKey(k);
    r
}

/// RegSetValueExA(hKey, lpValueName, Reserved, dwType, lpData, cbData):
/// as in IBM's, Reserved must be 0, a string needs its data and the data
/// stay below 16365 bytes (IBM keeps strings in Unicode, 32K at most).
#[unsafe(no_mangle)]
pub extern "C" fn RegSetValueExA(h: u32, name: *const u8, r: u32, ty: u32, data: *const u8, cb: u32) -> u32 {
    if r != 0 || cb >= 0x3fed || (is_string(ty) && data.is_null()) {
        return ERROR_INVALID_PARAMETER;
    }
    let d = if data.is_null() { Vec::new() } else { unsafe { core::slice::from_raw_parts(data, cb as usize) }.to_vec() };
    set_value(h, &cstr(name), ty, d)
}

/// RegSetValueA(hKey, lpSubKey, dwType, lpData, cbData): the unnamed
/// value of a subkey (made if need be), a REG_SZ.
#[unsafe(no_mangle)]
pub extern "C" fn RegSetValueA(h: u32, sub: *const u8, ty: u32, data: *const u8, _cb: u32) -> u32 {
    if ty != REG_SZ || data.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut k = 0;
    let r = RegCreateKeyA(h, sub, &mut k);
    if r != ERROR_SUCCESS {
        return r;
    }
    let r = set_value(k, b"", REG_SZ, cstr(data));
    RegCloseKey(k);
    r
}

/// RegQueryInfoKeyA(hKey, lpClass, lpcClass, lpReserved, lpcSubKeys,
/// lpcMaxSubKeyLen, lpcMaxClassLen, lpcValues, lpcMaxValueNameLen,
/// lpcMaxValueLen, lpcbSecurityDescriptor, lpftLastWriteTime).
#[unsafe(no_mangle)]
pub extern "C" fn RegQueryInfoKeyA(
    h: u32,
    class: *mut u8,
    pcclass: *mut u32,
    _r: u32,
    subkeys: *mut u32,
    max_sub: *mut u32,
    max_class: *mut u32,
    nvalues: *mut u32,
    max_name: *mut u32,
    max_data: *mut u32,
    sec: *mut u32,
    ft: *mut u32,
) -> u32 {
    let (kids, vals) = match key_info(h) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if !class.is_null() && !pcclass.is_null() && unsafe { *pcclass } > 0 {
        unsafe { *class = 0 };
    }
    set_out(pcclass, 0);
    set_out(subkeys, kids.len() as u32);
    set_out(max_sub, kids.iter().map(|k| k.len()).max().unwrap_or(0) as u32);
    set_out(max_class, 0);
    set_out(nvalues, vals.len() as u32);
    set_out(max_name, vals.iter().map(|v| v.0.len()).max().unwrap_or(0) as u32);
    set_out(max_data, vals.iter().map(|v| v.2.len()).max().unwrap_or(0) as u32);
    set_out(sec, 0);
    zero_filetime(ft);
    ERROR_SUCCESS
}

/// KRegInit/KRegTerm (IBM's REGISTRY server and converter call them):
/// nothing to set up.
#[unsafe(no_mangle)]
pub extern "C" fn KRegInit() -> u32 {
    ERROR_SUCCESS
}

#[unsafe(no_mangle)]
pub extern "C" fn KRegTerm() -> u32 {
    ERROR_SUCCESS
}
