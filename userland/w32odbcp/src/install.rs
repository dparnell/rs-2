//! Drivers and translators: ODBCINST.INI's sections and usage counts,
//! and the calls of their setup DLLs (ConfigDSN, ConfigDriver).

use alloc::vec::Vec;

use crate::util::*;
use crate::*;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.GetSystemDirectoryW"]
    fn GetSystemDirectoryW(buf: *mut u16, n: u32) -> u32;
    #[link_name = "W32KERN.LoadLibraryW"]
    fn LoadLibraryW(name: *const u16) -> usize;
    #[link_name = "W32KERN.GetProcAddress"]
    fn GetProcAddress(h: usize, name: *const u8) -> usize;
    #[link_name = "W32KERN.FreeLibrary"]
    fn FreeLibrary(h: usize) -> i32;
}

/// What is installed: its list in ODBCINST.INI and the DLL's entry.
#[derive(Clone, Copy)]
struct Kind {
    list: &'static str,
    dll: &'static str,
}

const DRIVER: Kind = Kind { list: "ODBC Drivers", dll: "Driver" };
const TRANSLATOR: Kind = Kind { list: "ODBC Translators", dll: "Translator" };

fn system_dir() -> W {
    let mut b = [0u16; 260];
    let n = unsafe { GetSystemDirectoryW(b.as_mut_ptr(), 260) } as usize;
    b[..n.min(259)].to_vec()
}

/// The section's usage count, changed by `by` (not below 0).
fn usage(section: &[u16], by: i32) -> u32 {
    let f = odbcinst_ini();
    let n = get(SYSTEM, &f, section, &w("UsageCount"))
        .and_then(|v| show(&v).parse::<i32>().ok())
        .unwrap_or(0);
    let n = (n + by).max(0) as u32;
    if by != 0 {
        set_num(HKLM, &f, section, "UsageCount", n);
    }
    n
}

/// The text goes out as the caller wants it: its length, and whether it
/// fitted.
type Give<'a> = &'a dyn Fn(&[u16]) -> bool;

fn give_a(p: *mut u8, cap: u16, len: *mut u16) -> impl Fn(&[u16]) -> bool {
    move |t| {
        let t = w2a(t);
        put(len, t.len() as u16);
        p.is_null() || put_a(&t, p, cap as usize)
    }
}

fn give_w(p: *mut u16, cap: u16, len: *mut u16) -> impl Fn(&[u16]) -> bool {
    move |t| {
        put(len, t.len() as u16);
        p.is_null() || put_w(t, p, cap as usize)
    }
}

/// Install a driver or translator: `spec` is its description, then
/// "Keyword=value" strings (Driver=, Setup=: files, in `dir` unless a
/// path). Request 1 only asks for the directory.
fn install(k: Kind, spec: Vec<W>, dir: Option<W>, out: Give, req: u16, count: *mut u32) -> i32 {
    if !(1..=2).contains(&req) {
        return fail(INVALID_REQUEST_TYPE);
    }
    let Some(name) = spec.first() else { return fail(INVALID_NAME) };
    let mut dir = dir.filter(|d| !d.is_empty()).unwrap_or_else(system_dir);
    if dir.last() == Some(&(b'\\' as u16)) && dir.len() > 3 {
        dir.pop();
    }
    let mut vals = Vec::new();
    for s in &spec[1..] {
        let Some(e) = s.iter().position(|&c| c == b'=' as u16) else { return fail(INVALID_KEYWORD_VALUE) };
        let (key, mut val) = (trim(&s[..e]).to_vec(), trim(&s[e + 1..]).to_vec());
        let file = is(&key, k.dll) || is(&key, "Setup");
        if file && !val.iter().any(|&c| c == b'\\' as u16 || c == b':' as u16) {
            let mut p = dir.clone();
            if p.last() != Some(&(b'\\' as u16)) {
                p.push(b'\\' as u16);
            }
            p.append(&mut val);
            val = p;
        }
        vals.push((key, val));
    }
    if !vals.iter().any(|(key, _)| is(key, k.dll)) {
        return fail(INVALID_KEYWORD_VALUE);
    }
    let fitted = out(&dir);
    put(count, usage(name, 0));
    if req == 2 {
        let f = odbcinst_ini();
        for (key, val) in &vals {
            if !set(HKLM, &f, name, key, val) {
                return fail(WRITING_SYSINFO_FAILED);
            }
        }
        set(HKLM, &f, &w(k.list), name, &w("Installed"));
        put(count, usage(name, 1));
    }
    if !fitted {
        fail(OUTPUT_STRING_TRUNCATED);
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLInstallDriverEx(driver: *const u8, dir: *const u8, out: *mut u8, cap: u16, len: *mut u16, req: u16, count: *mut u32) -> i32 {
    begin("SQLInstallDriverEx");
    install(DRIVER, list_a(driver), from_a(dir), &give_a(out, cap, len), req, count)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLInstallDriverExW(driver: *const u16, dir: *const u16, out: *mut u16, cap: u16, len: *mut u16, req: u16, count: *mut u32) -> i32 {
    begin("SQLInstallDriverExW");
    install(DRIVER, list_w(driver), from_w(dir), &give_w(out, cap, len), req, count)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLInstallTranslatorEx(tr: *const u8, dir: *const u8, out: *mut u8, cap: u16, len: *mut u16, req: u16, count: *mut u32) -> i32 {
    begin("SQLInstallTranslatorEx");
    install(TRANSLATOR, list_a(tr), from_a(dir), &give_a(out, cap, len), req, count)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLInstallTranslatorExW(tr: *const u16, dir: *const u16, out: *mut u16, cap: u16, len: *mut u16, req: u16, count: *mut u32) -> i32 {
    begin("SQLInstallTranslatorExW");
    install(TRANSLATOR, list_w(tr), from_w(dir), &give_w(out, cap, len), req, count)
}

// The calls before ODBC 3: an ODBC.INF (not read: the keywords are the
// caller's) and the system directory.

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLInstallDriver(_inf: *const u8, driver: *const u8, out: *mut u8, cap: u16, len: *mut u16) -> i32 {
    begin("SQLInstallDriver");
    install(DRIVER, list_a(driver), None, &give_a(out, cap, len), 2, core::ptr::null_mut())
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLInstallDriverW(_inf: *const u16, driver: *const u16, out: *mut u16, cap: u16, len: *mut u16) -> i32 {
    begin("SQLInstallDriverW");
    install(DRIVER, list_w(driver), None, &give_w(out, cap, len), 2, core::ptr::null_mut())
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLInstallTranslator(_inf: *const u8, tr: *const u8, dir: *const u8, out: *mut u8, cap: u16, len: *mut u16, req: u16, count: *mut u32) -> i32 {
    begin("SQLInstallTranslator");
    install(TRANSLATOR, list_a(tr), from_a(dir), &give_a(out, cap, len), req, count)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLInstallTranslatorW(_inf: *const u16, tr: *const u16, dir: *const u16, out: *mut u16, cap: u16, len: *mut u16, req: u16, count: *mut u32) -> i32 {
    begin("SQLInstallTranslatorW");
    install(TRANSLATOR, list_w(tr), from_w(dir), &give_w(out, cap, len), req, count)
}

/// One use fewer; the last one's end takes it out of ODBCINST.INI, and
/// the driver's data sources with it if asked.
fn uninstall(k: Kind, name: Option<W>, dsns: bool, count: *mut u32) -> i32 {
    let Some(name) = name.filter(|n| !n.is_empty()) else { return fail(INVALID_NAME) };
    let f = odbcinst_ini();
    if find(SYSTEM, &f, &name).is_none() {
        return fail(COMPONENT_NOT_FOUND);
    }
    let n = usage(&name, -1);
    put(count, n);
    if n == 0 {
        remove(HKLM, &f, &name, None);
        remove(HKLM, &f, &w(k.list), Some(&name));
        if dsns {
            let ini = odbc_ini();
            for (scope, root) in [(USER, HKCU), (SYSTEM, HKLM)] {
                for (d, _) in data_sources(scope).iter().filter(|(_, drv)| same(drv, &name)) {
                    remove(root, &ini, d, None);
                    remove(root, &ini, &w("ODBC Data Sources"), Some(d));
                }
            }
        }
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLRemoveDriver(driver: *const u8, dsns: i32, count: *mut u32) -> i32 {
    begin("SQLRemoveDriver");
    uninstall(DRIVER, from_a(driver), dsns != 0, count)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLRemoveDriverW(driver: *const u16, dsns: i32, count: *mut u32) -> i32 {
    begin("SQLRemoveDriverW");
    uninstall(DRIVER, from_w(driver), dsns != 0, count)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLRemoveTranslator(tr: *const u8, count: *mut u32) -> i32 {
    begin("SQLRemoveTranslator");
    uninstall(TRANSLATOR, from_a(tr), false, count)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLRemoveTranslatorW(tr: *const u16, count: *mut u32) -> i32 {
    begin("SQLRemoveTranslatorW");
    uninstall(TRANSLATOR, from_w(tr), false, count)
}

/// The driver manager is rs2's, in the system already: its users are
/// counted.
fn install_manager(out: Give) -> i32 {
    usage(&w("ODBC Core"), 1);
    if !out(&system_dir()) {
        fail(OUTPUT_STRING_TRUNCATED);
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLInstallDriverManager(out: *mut u8, cap: u16, len: *mut u16) -> i32 {
    begin("SQLInstallDriverManager");
    install_manager(&give_a(out, cap, len))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLInstallDriverManagerW(out: *mut u16, cap: u16, len: *mut u16) -> i32 {
    begin("SQLInstallDriverManagerW");
    install_manager(&give_w(out, cap, len))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLRemoveDriverManager(count: *mut u32) -> i32 {
    begin("SQLRemoveDriverManager");
    put(count, usage(&w("ODBC Core"), -1));
    1
}

/// (Installs from an ODBC.INF with a dialog, ODBC 1's way.)
#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLInstallODBC(_hwnd: u32, _inf: usize, _src: usize, _drivers: usize) -> i32 {
    begin("SQLInstallODBC");
    fail(GENERAL_ERR)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLInstallODBCW(_hwnd: u32, _inf: usize, _src: usize, _drivers: usize) -> i32 {
    begin("SQLInstallODBCW");
    fail(GENERAL_ERR)
}

// ---- What is installed ----

fn installed_a(buf: *mut u8, cap: u16, len: *mut u16) -> i32 {
    if buf.is_null() || cap == 0 {
        return fail(INVALID_BUFF_LEN);
    }
    let (l, all) = fit(&drivers(), cap as usize, |s| w2a(s).len());
    let t = w2a(&l);
    put_a(&t, buf, cap as usize);
    put(len, t.len() as u16);
    if !all {
        fail(OUTPUT_STRING_TRUNCATED);
    }
    1
}

fn installed_w(buf: *mut u16, cap: u16, len: *mut u16) -> i32 {
    if buf.is_null() || cap == 0 {
        return fail(INVALID_BUFF_LEN);
    }
    let (l, all) = fit(&drivers(), cap as usize, |s| s.len());
    put_w(&l, buf, cap as usize);
    put(len, l.len() as u16);
    if !all {
        fail(OUTPUT_STRING_TRUNCATED);
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLGetInstalledDrivers(buf: *mut u8, cap: u16, len: *mut u16) -> i32 {
    begin("SQLGetInstalledDrivers");
    installed_a(buf, cap, len)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLGetInstalledDriversW(buf: *mut u16, cap: u16, len: *mut u16) -> i32 {
    begin("SQLGetInstalledDriversW");
    installed_w(buf, cap, len)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLGetAvailableDrivers(_inf: *const u8, buf: *mut u8, cap: u16, len: *mut u16) -> i32 {
    begin("SQLGetAvailableDrivers");
    installed_a(buf, cap, len)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLGetAvailableDriversW(_inf: *const u16, buf: *mut u16, cap: u16, len: *mut u16) -> i32 {
    begin("SQLGetAvailableDriversW");
    installed_w(buf, cap, len)
}

/// (No translators to choose from.)
#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLGetTranslator(_hwnd: u32, _name: usize, _cap: u16, _len: usize, _path: usize, _pcap: u16, _plen: usize, _opt: usize) -> i32 {
    begin("SQLGetTranslator");
    fail(COMPONENT_NOT_FOUND)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SQLGetTranslatorW(_hwnd: u32, _name: usize, _cap: u16, _len: usize, _path: usize, _pcap: u16, _plen: usize, _opt: usize) -> i32 {
    begin("SQLGetTranslatorW");
    fail(COMPONENT_NOT_FOUND)
}

// ---- Setup DLLs ----

// Calls of the setup DLL's functions: ConfigDSN's arguments end at the
// fourth; whatever the DLL pops, ESP is put back.
#[cfg(target_arch = "x86")]
core::arch::global_asm!(
    ".globl odbcp_call",
    "odbcp_call:",
    "push ebp",
    "mov ebp, esp",
    "push ebx",
    "push esi",
    "push edi",
    "mov ecx, [ebp+16]",
    "mov esi, [ebp+12]",
    "lea eax, [ecx*4]",
    "sub esp, eax",
    "and esp, -16",
    "mov edi, esp",
    "cld",
    "rep movsd",
    "call dword ptr [ebp+8]",
    "lea esp, [ebp-12]",
    "pop edi",
    "pop esi",
    "pop ebx",
    "pop ebp",
    "ret",
);

#[cfg(target_arch = "x86")]
unsafe extern "C" {
    fn odbcp_call(f: usize, args: *const usize, n: usize) -> usize;
}

#[cfg(target_arch = "x86_64")]
use crate::util::rs2_odbc_call64 as odbcp_call;

/// The setup DLL of a driver, and its function `name`: (address, whether
/// the W one).
fn setup(driver: &[u16], name: &str) -> Result<(usize, usize, bool), i32> {
    let f = odbcinst_ini();
    if find(BOTH, &f, driver).is_none() {
        return Err(fail(COMPONENT_NOT_FOUND));
    }
    // A driver may have its setup in its own DLL.
    let dll = get(BOTH, &f, driver, &w("Setup")).filter(|s| !s.is_empty()).or_else(|| get(BOTH, &f, driver, &w("Driver")));
    let Some(dll) = dll else { return Err(fail(COMPONENT_NOT_FOUND)) };
    let h = unsafe { LoadLibraryW(z(&expand(&dll)).as_ptr()) };
    if h == 0 {
        log(format_args!("odbccp32: setup DLL {} does not load", show(&dll)));
        return Err(fail(LOAD_LIB_FAILED));
    }
    for (suffix, wide) in [("W", true), ("", false), ("A", false)] {
        let n = alloc::format!("{name}{suffix}\0");
        let p = unsafe { GetProcAddress(h, n.as_ptr()) };
        if p != 0 {
            return Ok((h, p, wide));
        }
    }
    unsafe { FreeLibrary(h) };
    Err(fail(LOAD_LIB_FAILED))
}

/// ConfigDSN of the driver's setup DLL. Requests 1-3 are for the user's
/// data sources, 4-6 for the computer's.
pub fn config_dsn(hwnd: usize, req: u16, driver: Option<W>, attrs: Vec<W>) -> i32 {
    if req == 7 {
        return crate::profile::drop_dsn(&w("Default"));
    }
    if !(1..=6).contains(&req) {
        return fail(INVALID_REQUEST_TYPE);
    }
    let Some(driver) = driver.filter(|d| !d.is_empty()) else { return fail(INVALID_NAME) };
    let (h, p, wide) = match setup(&driver, "ConfigDSN") {
        Ok(v) => v,
        Err(r) => return r,
    };
    let was = mode();
    set_mode(if req > 3 { SYSTEM } else { USER });
    let list = join(&attrs);
    let (dw, lw) = (z(&driver), z(&z(&list)));
    let (mut da, mut la) = (w2a(&driver), w2a(&list));
    da.push(0);
    la.extend_from_slice(&[0, 0]);
    let (d, l) = if wide { (dw.as_ptr() as usize, lw.as_ptr() as usize) } else { (da.as_ptr() as usize, la.as_ptr() as usize) };
    // Never NULL: Oracle's SQORAS32 reads the list without looking.
    let args = [hwnd, (req as usize - 1) % 3 + 1, d, l];
    // (A BOOL.)
    let r = unsafe { odbcp_call(p, args.as_ptr(), 4) } as i32;
    set_mode(was);
    unsafe { FreeLibrary(h) };
    if r == 0 && ERRORS.with(|e| e.is_empty()) {
        fail(REQUEST_FAILED);
    }
    (r != 0) as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLConfigDataSource(hwnd: usize, req: u16, driver: *const u8, attrs: *const u8) -> i32 {
    begin("SQLConfigDataSource");
    config_dsn(hwnd, req, from_a(driver), list_a(attrs))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLConfigDataSourceW(hwnd: usize, req: u16, driver: *const u16, attrs: *const u16) -> i32 {
    begin("SQLConfigDataSourceW");
    config_dsn(hwnd, req, from_w(driver), list_w(attrs))
}

/// Request 3 sets the driver's CPTimeout here; the others are the setup
/// DLL's ConfigDriver.
fn config_driver(hwnd: usize, req: u16, driver: Option<W>, args: Option<W>, out: Give) -> i32 {
    let Some(driver) = driver.filter(|d| !d.is_empty()) else { return fail(INVALID_NAME) };
    if req == 0 {
        return fail(INVALID_REQUEST_TYPE);
    }
    if req == 3 {
        let args = args.unwrap_or_default();
        let Some(e) = args.iter().position(|&c| c == b'=' as u16) else { return fail(INVALID_KEYWORD_VALUE) };
        return if set(HKLM, &odbcinst_ini(), &driver, &args[..e], &args[e + 1..]) { 1 } else { fail(WRITING_SYSINFO_FAILED) };
    }
    let (h, p, wide) = match setup(&driver, "ConfigDriver") {
        Ok(v) => v,
        Err(r) => return r,
    };
    let mut msg = alloc::vec![0u16; 1024];
    let mut n = 0u16;
    let arg = args.clone().unwrap_or_default();
    let (dw, aw) = (z(&driver), z(&arg));
    let (mut da, mut aa) = (w2a(&driver), w2a(&arg));
    da.push(0);
    aa.push(0);
    let (d, a) = if wide { (dw.as_ptr() as usize, aw.as_ptr() as usize) } else { (da.as_ptr() as usize, aa.as_ptr() as usize) };
    let v = [hwnd, req as usize, d, if args.is_some() { a } else { 0 }, msg.as_mut_ptr() as usize, 1024, &mut n as *mut u16 as usize];
    let r = unsafe { odbcp_call(p, v.as_ptr(), 7) } as i32;
    unsafe { FreeLibrary(h) };
    let text = if wide { from_w(msg.as_ptr()) } else { from_a(msg.as_ptr() as *const u8) };
    out(&text.unwrap_or_default());
    if r == 0 && ERRORS.with(|e| e.is_empty()) {
        fail(REQUEST_FAILED);
    }
    (r != 0) as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLConfigDriver(hwnd: usize, req: u16, driver: *const u8, args: *const u8, msg: *mut u8, cap: u16, len: *mut u16) -> i32 {
    begin("SQLConfigDriver");
    config_driver(hwnd, req, from_a(driver), from_a(args), &give_a(msg, cap, len))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SQLConfigDriverW(hwnd: usize, req: u16, driver: *const u16, args: *const u16, msg: *mut u16, cap: u16, len: *mut u16) -> i32 {
    begin("SQLConfigDriverW");
    config_driver(hwnd, req, from_w(driver), from_w(args), &give_w(msg, cap, len))
}
