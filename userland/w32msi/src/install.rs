//! Installing: MsiInstallProduct and MsiConfigureProduct, sessions
//! (MsiOpenPackage, MsiDoAction, properties, states), custom actions,
//! the UI settings and the products installed.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use msi::actions::{PRODUCTS, QUALIFIED, UPGRADE_CODES};
use msi::db::Value;
use msi::host::*;
use msi::session::{Custom, ERROR_INSTALL_ALREADY_RUNNING};
use msi::summary::Platform;
use msi::{Database, Record, Session, Step};

use crate::api::read_file;
use crate::host::{reg_enum, reg_get, system_props, Win32Host};
use crate::win::*;
use crate::*;

static NEXT_SESSION: AtomicU32 = AtomicU32::new(1);
static TEMP_SEQ: AtomicU32 = AtomicU32::new(1);

/// Custom action DLLs from Binary tables, loaded once: name -> module.
static DLLS: Global<BTreeMap<String, usize>> = Global::new(BTreeMap::new());

// ---- Helpers ----

/// PROPERTY=VALUE pairs of a command line ("" quotes, "" inside them).
pub fn parse_cmdline(s: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let c: Vec<char> = s.chars().collect();
    let mut i = 0;
    while i < c.len() {
        while i < c.len() && c[i].is_whitespace() {
            i += 1;
        }
        let st = i;
        while i < c.len() && c[i] != '=' && !c[i].is_whitespace() {
            i += 1;
        }
        let name: String = c[st..i].iter().collect();
        if i >= c.len() || c[i] != '=' {
            continue;
        }
        i += 1;
        let mut val = String::new();
        let mut quoted = false;
        while i < c.len() {
            let ch = c[i];
            if ch == '"' {
                if quoted && i + 1 < c.len() && c[i + 1] == '"' {
                    val.push('"');
                    i += 2;
                    continue;
                }
                quoted = !quoted;
                i += 1;
                continue;
            }
            if ch.is_whitespace() && !quoted {
                break;
            }
            val.push(ch);
            i += 1;
        }
        if !name.is_empty() {
            out.push((name.to_uppercase_if_public(), val));
        }
    }
    out
}

trait PublicName {
    fn to_uppercase_if_public(&self) -> String;
}
impl PublicName for String {
    /// Public properties are upper case; the rest keep their case.
    fn to_uppercase_if_public(&self) -> String {
        self.clone()
    }
}

pub fn full_path(p: &str) -> String {
    let mut buf = [0u16; 520];
    let n = unsafe { GetFullPathNameW(wz(p).as_ptr(), 520, buf.as_mut_ptr(), core::ptr::null_mut()) };
    if n == 0 || n as usize >= buf.len() { p.to_string() } else { from_wbuf(&buf) }
}

/// A file in the temporary directory for a custom action's program or DLL.
/// Another installer may have files there in use (the JDK's setup starts
/// the JRE's from a custom action), and earlier ones may have left some:
/// the latter are replaced, the former passed over.
fn temp_file(ext: &str) -> String {
    let mut buf = [0u16; 260];
    unsafe { GetTempPathW(260, buf.as_mut_ptr()) };
    let mut d = from_wbuf(&buf);
    if d.is_empty() {
        d = "C:\\TEMP\\".into();
    }
    if !d.ends_with('\\') {
        d.push('\\');
    }
    loop {
        let n = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = format!("{}MSI{:X}{:X}.{}", d, unsafe { GetCurrentThreadId() } & 0xffff, n, ext);
        if !host_exists(&path) || unsafe { DeleteFileW(wz(&path).as_ptr()) } != 0 || n > 0xffff {
            return path;
        }
    }
}

fn checkout(sid: u32) -> Option<Box<Session>> {
    STATE.with(|st| st.sessions.get_mut(&sid).and_then(|s| s.take()))
}

fn checkin(sid: u32, se: Box<Session>) {
    STATE.with(|st| {
        st.sessions.insert(sid, Some(se));
    });
}

fn new_session(se: Session) -> u32 {
    let sid = NEXT_SESSION.fetch_add(1, Ordering::Relaxed);
    STATE.with(|st| {
        st.sessions.insert(sid, Some(Box::new(se)));
        st.add(Obj::Session(sid))
    })
}

/// Run a session until the frames above `base` end.
pub fn drive(sid: u32, base: usize, host: &mut Win32Host) -> u32 {
    let mut pending: Option<u32> = None;
    loop {
        let Some(mut se) = checkout(sid) else { return ERROR_INSTALL_ALREADY_RUNNING };
        let step = match pending.take() {
            Some(r) => match se.resume(host, r) {
                Some(s) => s,
                None => se.run(host, base),
            },
            None => se.run(host, base),
        };
        checkin(sid, se);
        match step {
            Step::Done(r) => return r,
            Step::Custom(c) => {
                let r = custom(sid, &c, host);
                pending = Some(r);
            }
            Step::Dialog(d) => {
                pending = Some(crate::dialog::run(sid, &d, host));
            }
        }
    }
}

/// Run one action of a session (a dialog's DoAction).
pub fn run_action(sid: u32, name: &str, host: &mut Win32Host) -> u32 {
    let base = STATE.with(|st| {
        let se = st.sessions.get_mut(&sid)?.as_deref_mut()?;
        let base = se.depth();
        se.start_action(name);
        Some(base)
    });
    let Some(base) = base else { return ERROR_INSTALL_ALREADY_RUNNING };
    drive(sid, base, host)
}

// ---- Custom actions ----

fn custom(sid: u32, c: &Custom, host: &mut Win32Host) -> u32 {
    host.log(&format!("custom action {} (type {}) {} {}", c.action, c.ty, c.source, c.target));
    let r = match c.kind() {
        1 | 17 => custom_dll(sid, c, host),
        2 | 18 | 34 | 50 => custom_exe(c, host),
        _ => {
            host.log(&format!("custom action {}: scripts are not supported", c.action));
            ERROR_INSTALL_FAILURE
        }
    };
    host.log(&format!("custom action {} returned {}", c.action, r));
    if c.continue_on_error() && r != ERROR_INSTALL_USEREXIT { ERROR_SUCCESS } else { r }
}

fn custom_dll(sid: u32, c: &Custom, host: &mut Win32Host) -> u32 {
    let hmod = if c.kind() == 1 {
        let cached = DLLS.with(|d| d.get(&c.source).copied());
        match cached {
            Some(h) => h,
            None => {
                let path = temp_file("dll");
                if !crate::api::write_file(&path, c.data.as_deref().unwrap_or(&[])) {
                    host.log(&format!("cannot write {}", path));
                    return ERROR_INSTALL_FAILURE;
                }
                let h = unsafe { LoadLibraryW(wz(&path).as_ptr()) };
                if h == 0 {
                    host.log(&format!("cannot load {} (error {})", path, unsafe { GetLastError() }));
                    return ERROR_INSTALL_FAILURE;
                }
                DLLS.with(|d| d.insert(c.source.clone(), h));
                h
            }
        }
    } else {
        let h = unsafe { LoadLibraryW(wz(&c.path).as_ptr()) };
        if h == 0 {
            host.log(&format!("cannot load {}", c.path));
            return ERROR_INSTALL_FAILURE;
        }
        h
    };
    let f = unsafe { GetProcAddress(hmod, az(&c.target).as_ptr()) };
    if f == 0 {
        host.log(&format!("{}: no function {}", c.source, c.target));
        return ERROR_INSTALL_FAILURE;
    }
    let h = STATE.with(|st| st.add(Obj::Session(sid)));
    let r = call_action(f, h, host, &c.action);
    if r != 0 {
        host.log(&format!("custom action {}: {} returned {}", c.action, c.target, r));
    }
    STATE.with(|st| st.handles.remove(&h));
    if c.kind() == 17 {
        unsafe { FreeLibrary(hmod) };
    }
    match r {
        0 | 1626 | 1602 | 259 => r,
        _ => ERROR_INSTALL_FAILURE,
    }
}

fn custom_exe(c: &Custom, host: &mut Win32Host) -> u32 {
    let (cmd, dir) = match c.kind() {
        2 => {
            let path = temp_file("exe");
            if !crate::api::write_file(&path, c.data.as_deref().unwrap_or(&[])) {
                return ERROR_INSTALL_FAILURE;
            }
            (format!("\"{}\" {}", path, c.target), String::new())
        }
        18 | 50 => (format!("\"{}\" {}", c.path, c.target), String::new()),
        _ => (c.target.clone(), c.dir.clone()),
    };
    host.log(&format!("running {}", cmd));
    let mut w = wz(&cmd);
    // STARTUPINFO, its size first; PROCESS_INFORMATION: two handles first.
    let mut si = [0usize; at(68, 104) / PTR];
    si[0] = at(68, 104);
    let mut pi = [0usize; 4];
    let d = wz(dir.trim_end_matches('\\'));
    let dp = if dir.is_empty() || !host_exists(&dir) { core::ptr::null() } else { d.as_ptr() };
    if unsafe { CreateProcessW(core::ptr::null(), w.as_mut_ptr(), 0, 0, 0, 0, 0, dp, si.as_ptr(), &mut pi) } == 0 {
        host.log(&format!("cannot run {} (error {})", cmd, unsafe { GetLastError() }));
        return ERROR_INSTALL_FAILURE;
    }
    let mut code = 0u32;
    // Asynchronous with no wait (0xC0 with the async bit): leave it.
    if c.ty & 0xC0 != 0xC0 {
        crate::dialog::wait_pumping(pi[0] as u32);
        unsafe { GetExitCodeProcess(pi[0] as u32, &mut code) };
    }
    unsafe {
        CloseHandle(pi[0] as u32);
        CloseHandle(pi[1] as u32);
    }
    if code != 0 {
        host.log(&format!("{} exited with {}", cmd, code));
        return ERROR_INSTALL_FAILURE;
    }
    ERROR_SUCCESS
}

fn host_exists(p: &str) -> bool {
    unsafe { GetFileAttributesW(wz(p.trim_end_matches('\\')).as_ptr()) != 0xFFFF_FFFF }
}

// ---- Installing ----

fn product_registered(pc: &str) -> bool {
    !pc.is_empty() && reg_get(HKLM, &format!("{}\\{}", PRODUCTS, pc), "VersionString").is_some()
}

fn product_value(pc: &str, name: &str) -> Option<String> {
    reg_get(HKLM, &format!("{}\\{}", PRODUCTS, pc), name).map(|v| v.text())
}

/// Whether this build installs a package: x64 ones only the 64-bit one.
fn check_platform(db: &Database) -> Result<(), u32> {
    match db.summary.platform() {
        Platform::Intel => Ok(()),
        Platform::X64 if cfg!(target_arch = "x86_64") => Ok(()),
        _ => Err(ERROR_INSTALL_PLATFORM_UNSUPPORTED),
    }
}

/// Open a package into a new session (not running anything).
fn open_package(path: &str, cmd: &[(String, String)]) -> Result<u32, u32> {
    let path = full_path(path);
    let bytes = read_file(&path).ok_or(ERROR_INSTALL_PACKAGE_OPEN_FAILED)?;
    let db = Database::open(&bytes).ok_or(ERROR_INSTALL_PACKAGE_INVALID)?;
    check_platform(&db)?;
    Ok(session_for(db, &path, cmd))
}

fn session_for(db: Database, path: &str, cmd: &[(String, String)]) -> u32 {
    let pc = db.rows("Property").find(|r| r.s("Property") == "ProductCode").map(|r| r.s("Value").to_string()).unwrap_or_default();
    let mut props: Vec<(String, String)> = Vec::new();
    if product_registered(&pc) {
        props.push(("Installed".into(), product_value(&pc, "InstallDate").filter(|s| !s.is_empty()).unwrap_or_else(|| "1".into())));
        props.push(("ProductState".into(), "5".into()));
    } else {
        props.push(("ProductState".into(), "-1".into()));
    }
    props.extend(cmd.iter().cloned());
    let sys = system_props(db.summary.platform() == Platform::X64);
    let mut se = Session::new(db, path, &sys, &props);
    se.ui_level = STATE.with(|st| st.ui_level) & 0x0f;
    new_session(se)
}

/// The cached copy of a package (for repair and removal later).
fn cache_package(path: &str, pc: &str) -> String {
    if pc.is_empty() {
        return path.to_string();
    }
    let mut buf = [0u16; 260];
    unsafe { GetWindowsDirectoryW(buf.as_mut_ptr(), 260) };
    let dir = format!("{}\\Installer", from_wbuf(&buf));
    unsafe { CreateDirectoryW(wz(&dir).as_ptr(), 0) };
    let name: String = pc.chars().filter(|c| c.is_ascii_alphanumeric()).collect();
    let local = format!("{}\\{}.msi", dir, name);
    if local.to_lowercase() != path.to_lowercase() {
        unsafe { CopyFileA(az(path).as_ptr(), az(&local).as_ptr(), 0) };
    }
    local
}

/// MsiInstallProduct and friends: open, run INSTALL, close.
pub fn install_package(path: &str, cmdline: &str) -> u32 {
    trace(&format!("install {} [{}]", path, cmdline));
    // A log that is not appended to starts empty.
    if let Some((p, _, false)) = STATE.with(|st| st.log.clone()) {
        crate::api::write_file(&p, &[]);
    }
    let mut cmd = parse_cmdline(cmdline);
    let path = full_path(path);
    let bytes = match read_file(&path) {
        Some(b) => b,
        None => return ERROR_INSTALL_PACKAGE_OPEN_FAILED,
    };
    let Some(db) = Database::open(&bytes) else { return ERROR_INSTALL_PACKAGE_INVALID };
    drop(bytes);
    if let Err(e) = check_platform(&db) {
        return e;
    }
    let pc = db.rows("Property").find(|r| r.s("Property") == "ProductCode").map(|r| r.s("Value").to_string()).unwrap_or_default();
    let removing = cmd.iter().any(|(k, v)| k == "REMOVE" && v.eq_ignore_ascii_case("ALL"));
    let local = if removing { path.clone() } else { cache_package(&path, &pc) };
    cmd.push(("RS2LOCALPACKAGE".into(), local));
    let h = session_for(db, &path, &cmd);
    let sid = STATE.with(|st| st.session_of(h)).unwrap_or(0);
    let mut host = Win32Host::new();
    STATE.with(|st| {
        if let Some(se) = st.session(h) {
            se.start_action("INSTALL");
        }
    });
    let mut init = Record::new(3);
    init.fields[1] = Value::Int(0);
    host.message(MSG_INITIALIZE, &init);
    let r = drive(sid, 0, &mut host);
    crate::dialog::close_all();
    host.message(MSG_TERMINATE, &Record::new(0));
    let r = match r {
        ERROR_SUCCESS | 1626 => ERROR_SUCCESS,
        x => x,
    };
    host.log(&format!("install of {} ended: {}", path, r));
    drop(host);
    MsiCloseHandle(h);
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiInstallProductW(path: *const u16, cmd: *const u16) -> u32 {
    crate::api("MsiInstallProductW", format_args!("{:x} {:x}", path as usize, cmd as usize));
    let Some(p) = (unsafe { from_w(path) }) else { return ERROR_INVALID_PARAMETER };
    install_package(&p, &unsafe { from_w(cmd) }.unwrap_or_default())
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiInstallProductA(path: *const u8, cmd: *const u8) -> u32 {
    crate::api("MsiInstallProductA", format_args!("{:x} {:x}", path as usize, cmd as usize));
    let Some(p) = (unsafe { from_a(path) }) else { return ERROR_INVALID_PARAMETER };
    install_package(&p, &unsafe { from_a(cmd) }.unwrap_or_default())
}

fn configure(pc: Option<String>, _level: i32, state: i32, cmd: Option<String>) -> u32 {
    let Some(pc) = pc else { return ERROR_INVALID_PARAMETER };
    if !product_registered(&pc) {
        return ERROR_UNKNOWN_PRODUCT;
    }
    let local = product_value(&pc, "LocalPackage").filter(|p| host_exists(p)).or_else(|| {
        let src = product_value(&pc, "InstallSource")?;
        let name = product_value(&pc, "PackageName")?;
        Some(format!("{}{}", src, name))
    });
    let Some(local) = local else { return ERROR_INSTALL_SOURCE_ABSENT };
    let mut c = cmd.unwrap_or_default();
    match state {
        2 => c.push_str(" REMOVE=ALL"),
        3 | 5 => c.push_str(" REINSTALL=ALL"),
        _ => {}
    }
    install_package(&local, &c)
}

pub const ERROR_INSTALL_SOURCE_ABSENT: u32 = 1612;

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiConfigureProductExW(pc: *const u16, level: i32, state: i32, cmd: *const u16) -> u32 {
    crate::api("MsiConfigureProductExW", format_args!("{:x} {:x} {:x} {:x}", pc as usize, level as usize, state as usize, cmd as usize));
    configure(unsafe { from_w(pc) }, level, state, unsafe { from_w(cmd) })
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiConfigureProductExA(pc: *const u8, level: i32, state: i32, cmd: *const u8) -> u32 {
    crate::api("MsiConfigureProductExA", format_args!("{:x} {:x} {:x} {:x}", pc as usize, level as usize, state as usize, cmd as usize));
    configure(unsafe { from_a(pc) }, level, state, unsafe { from_a(cmd) })
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiConfigureProductW(pc: *const u16, level: i32, state: i32) -> u32 {
    crate::api("MsiConfigureProductW", format_args!("{:x} {:x} {:x}", pc as usize, level as usize, state as usize));
    configure(unsafe { from_w(pc) }, level, state, None)
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiConfigureProductA(pc: *const u8, level: i32, state: i32) -> u32 {
    crate::api("MsiConfigureProductA", format_args!("{:x} {:x} {:x}", pc as usize, level as usize, state as usize));
    configure(unsafe { from_a(pc) }, level, state, None)
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiReinstallProductW(pc: *const u16, _mode: u32) -> u32 {
    crate::api("MsiReinstallProductW", format_args!("{:x} {:x}", pc as usize, _mode as usize));
    configure(unsafe { from_w(pc) }, 0, 5, None)
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiReinstallProductA(pc: *const u8, _mode: u32) -> u32 {
    crate::api("MsiReinstallProductA", format_args!("{:x} {:x}", pc as usize, _mode as usize));
    configure(unsafe { from_a(pc) }, 0, 5, None)
}

// ---- Sessions ----

fn open_package_handle(p: Option<String>, out: *mut u32) -> u32 {
    crate::clear(out);
    let Some(p) = p else { return ERROR_INVALID_PARAMETER };
    if out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    // "#123": a database handle's package.
    if let Some(n) = p.strip_prefix('#').and_then(|n| n.parse::<u32>().ok()) {
        let db = STATE.with(|st| {
            let r = st.db_of(n)?;
            match r {
                DbRef::Own(i) => st.dbs.get(&i).map(|d| (d.db.clone(), d.path.clone())),
                DbRef::Session(_) => None,
            }
        });
        let Some((db, path)) = db else { return ERROR_INVALID_HANDLE };
        if let Err(e) = check_platform(&db) {
            return e;
        }
        unsafe { *out = session_for(db, &path, &[]) };
        return ERROR_SUCCESS;
    }
    match open_package(&p, &[]) {
        Ok(h) => {
            unsafe { *out = h };
            ERROR_SUCCESS
        }
        Err(e) => e,
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiOpenPackageW(p: *const u16, out: *mut u32) -> u32 {
    crate::api("MsiOpenPackageW", format_args!("{:x} {:x}", p as usize, out as usize));
    open_package_handle(unsafe { from_w(p) }, out)
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiOpenPackageA(p: *const u8, out: *mut u32) -> u32 {
    crate::api("MsiOpenPackageA", format_args!("{:x} {:x}", p as usize, out as usize));
    open_package_handle(unsafe { from_a(p) }, out)
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiOpenPackageExW(p: *const u16, _opt: u32, out: *mut u32) -> u32 {
    crate::api("MsiOpenPackageExW", format_args!("{:x} {:x} {:x}", p as usize, _opt as usize, out as usize));
    open_package_handle(unsafe { from_w(p) }, out)
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiOpenPackageExA(p: *const u8, _opt: u32, out: *mut u32) -> u32 {
    crate::api("MsiOpenPackageExA", format_args!("{:x} {:x} {:x}", p as usize, _opt as usize, out as usize));
    open_package_handle(unsafe { from_a(p) }, out)
}

fn open_product(pc: Option<String>, out: *mut u32) -> u32 {
    crate::clear(out);
    let Some(pc) = pc else { return ERROR_INVALID_PARAMETER };
    if !product_registered(&pc) {
        return ERROR_UNKNOWN_PRODUCT;
    }
    let Some(p) = product_value(&pc, "LocalPackage") else { return ERROR_INSTALL_SOURCE_ABSENT };
    open_package_handle(Some(p), out)
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiOpenProductW(pc: *const u16, out: *mut u32) -> u32 {
    crate::api("MsiOpenProductW", format_args!("{:x} {:x}", pc as usize, out as usize));
    open_product(unsafe { from_w(pc) }, out)
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiOpenProductA(pc: *const u8, out: *mut u32) -> u32 {
    crate::api("MsiOpenProductA", format_args!("{:x} {:x}", pc as usize, out as usize));
    open_product(unsafe { from_a(pc) }, out)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn MsiGetActiveDatabase(h: u32) -> u32 {
    crate::api("MsiGetActiveDatabase", format_args!("{:x}", h as usize));
    STATE.with(|st| match st.session_of(h) {
        Some(s) => st.add(Obj::Db(DbRef::Session(s))),
        None => 0,
    })
}

fn do_action(h: u32, action: Option<String>, sequence: bool) -> u32 {
    let Some(a) = action else { return ERROR_INVALID_PARAMETER };
    let Some(sid) = STATE.with(|st| st.session_of(h)) else { return ERROR_INVALID_HANDLE };
    let base = STATE.with(|st| {
        let se = st.session(h)?;
        let base = se.depth();
        if sequence {
            se.start_sequence(&a);
        } else {
            se.start_action(&a);
        }
        Some(base)
    });
    let Some(base) = base else { return ERROR_INSTALL_ALREADY_RUNNING };
    let mut host = Win32Host::new();
    drive(sid, base, &mut host)
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiDoActionW(h: u32, a: *const u16) -> u32 {
    crate::api("MsiDoActionW", format_args!("{:x} {:x}", h as usize, a as usize));
    do_action(h, unsafe { from_w(a) }, false)
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiDoActionA(h: u32, a: *const u8) -> u32 {
    crate::api("MsiDoActionA", format_args!("{:x} {:x}", h as usize, a as usize));
    do_action(h, unsafe { from_a(a) }, false)
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiSequenceW(h: u32, t: *const u16, _mode: i32) -> u32 {
    crate::api("MsiSequenceW", format_args!("{:x} {:x} {:x}", h as usize, t as usize, _mode as usize));
    do_action(h, unsafe { from_w(t) }, true)
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiSequenceA(h: u32, t: *const u8, _mode: i32) -> u32 {
    crate::api("MsiSequenceA", format_args!("{:x} {:x} {:x}", h as usize, t as usize, _mode as usize));
    do_action(h, unsafe { from_a(t) }, true)
}

fn get_property(h: u32, name: Option<String>) -> Result<String, u32> {
    let name = name.ok_or(ERROR_INVALID_PARAMETER)?;
    crate::api("  property", format_args!("{}", name));
    STATE.with(|st| match st.session(h) {
        Some(se) => Ok(se.get(&name)),
        None => Err(ERROR_INVALID_HANDLE),
    })
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiGetPropertyW(h: u32, n: *const u16, buf: *mut u16, pcch: *mut u32) -> u32 {
    crate::api("MsiGetPropertyW", format_args!("{:x} {:x} {:x} {:x}", h as usize, n as usize, buf as usize, pcch as usize));
    match get_property(h, unsafe { from_w(n) }) {
        Ok(s) => unsafe { out_w(&s, buf, pcch) },
        Err(e) => e,
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiGetPropertyA(h: u32, n: *const u8, buf: *mut u8, pcch: *mut u32) -> u32 {
    crate::api("MsiGetPropertyA", format_args!("{:x} {:x} {:x} {:x}", h as usize, n as usize, buf as usize, pcch as usize));
    match get_property(h, unsafe { from_a(n) }) {
        Ok(s) => unsafe { out_a(&s, buf, pcch) },
        Err(e) => e,
    }
}

fn set_property(h: u32, name: Option<String>, v: Option<String>) -> u32 {
    let Some(name) = name.filter(|n| !n.is_empty()) else { return ERROR_INVALID_PARAMETER };
    crate::api("  set property", format_args!("{} = {:?}", name, v));
    STATE.with(|st| match st.session(h) {
        Some(se) => {
            se.set(&name, &v.unwrap_or_default());
            ERROR_SUCCESS
        }
        None => ERROR_INVALID_HANDLE,
    })
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiSetPropertyW(h: u32, n: *const u16, v: *const u16) -> u32 {
    crate::api("MsiSetPropertyW", format_args!("{:x} {:x} {:x}", h as usize, n as usize, v as usize));
    set_property(h, unsafe { from_w(n) }, unsafe { from_w(v) })
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiSetPropertyA(h: u32, n: *const u8, v: *const u8) -> u32 {
    crate::api("MsiSetPropertyA", format_args!("{:x} {:x} {:x}", h as usize, n as usize, v as usize));
    set_property(h, unsafe { from_a(n) }, unsafe { from_a(v) })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn MsiGetMode(h: u32, mode: i32) -> i32 {
    crate::api("MsiGetMode", format_args!("{:x} {:x}", h as usize, mode as usize));
    STATE.with(|st| st.session(h).map(|se| se.mode(mode) as i32).unwrap_or(0))
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn MsiSetMode(h: u32, mode: i32, on: i32) -> u32 {
    crate::api("MsiSetMode", format_args!("{:x} {:x} {:x}", h as usize, mode as usize, on as usize));
    STATE.with(|st| match st.session(h) {
        Some(se) => {
            se.modes.insert(mode, on != 0);
            ERROR_SUCCESS
        }
        None => ERROR_INVALID_HANDLE,
    })
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn MsiGetLanguage(h: u32) -> u16 {
    crate::api("MsiGetLanguage", format_args!("{:x}", h as usize));
    STATE.with(|st| st.session(h).and_then(|se| se.get("ProductLanguage").parse().ok()).unwrap_or(0))
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn MsiSetInstallLevel(h: u32, level: i32) -> u32 {
    crate::api("MsiSetInstallLevel", format_args!("{:x} {:x}", h as usize, level as usize));
    STATE.with(|st| match st.session(h) {
        Some(se) => {
            se.set("INSTALLLEVEL", &level.to_string());
            ERROR_SUCCESS
        }
        None => ERROR_INVALID_HANDLE,
    })
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn MsiVerifyDiskSpace(h: u32) -> u32 {
    crate::api("MsiVerifyDiskSpace", format_args!("{:x}", h as usize));
    if STATE.with(|st| st.session_of(h).is_some()) { ERROR_SUCCESS } else { ERROR_INVALID_HANDLE }
}

fn evaluate(h: u32, c: Option<String>) -> i32 {
    let Some(c) = c else { return 3 };
    STATE.with(|st| match st.session(h) {
        Some(se) => se.condition(None, &c) as i32,
        None => msi::cond::evaluate(&msi::cond::NoEnv, &c) as i32,
    })
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiEvaluateConditionW(h: u32, c: *const u16) -> i32 {
    crate::api("MsiEvaluateConditionW", format_args!("{:x} {:x}", h as usize, c as usize));
    evaluate(h, unsafe { from_w(c) })
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiEvaluateConditionA(h: u32, c: *const u8) -> i32 {
    crate::api("MsiEvaluateConditionA", format_args!("{:x} {:x}", h as usize, c as usize));
    evaluate(h, unsafe { from_a(c) })
}

/// MsiProcessMessage: a custom action's message to the UI.
#[unsafe(no_mangle)]
pub extern "stdcall" fn MsiProcessMessage(h: u32, kind: u32, hrec: u32) -> i32 {
    crate::api("MsiProcessMessage", format_args!("{:x} {:x} {:x}", h as usize, kind as usize, hrec as usize));
    let rec = STATE.with(|st| {
        let mut rec = st.record(hrec)?.clone();
        let k = kind & 0xff00_0000;
        let texty = matches!(k, MSG_FATALEXIT | MSG_ERROR | MSG_WARNING | MSG_USER | MSG_INFO | MSG_ACTIONDATA);
        if let Some(se) = st.session(h) {
            if texty {
                if rec.get(0).is_null() {
                    if let Some(n) = rec.get(1).as_int() {
                        let t = se.error_text(&n.to_string());
                        if t != n.to_string() {
                            rec.fields[0] = Value::Str(t);
                        }
                    }
                }
                if !rec.get(0).is_null() {
                    let t = msi::format::format_record(&se.ctx(None), &rec);
                    rec.fields[0] = Value::Str(t);
                }
            }
        }
        Some(rec)
    });
    let Some(rec) = rec else { return -1 };
    let mut host = Win32Host::new();
    if kind & 0xff00_0000 == MSG_INFO {
        host.log(&crate::host::message_text(kind, &rec));
    }
    host.message(kind, &rec)
}

fn target_path(h: u32, f: Option<String>, source: bool) -> Result<String, u32> {
    let f = f.ok_or(ERROR_INVALID_PARAMETER)?;
    STATE.with(|st| {
        let se = st.session(h).ok_or(ERROR_INVALID_HANDLE)?;
        if se.dirs.is_empty() {
            se.resolve_dirs();
        }
        se.dirs.get(&f).map(|d| if source { d.1.clone() } else { d.0.clone() }).ok_or(ERROR_DIRECTORY)
    })
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiGetTargetPathW(h: u32, f: *const u16, buf: *mut u16, pcch: *mut u32) -> u32 {
    crate::api("MsiGetTargetPathW", format_args!("{:x} {:x} {:x} {:x}", h as usize, f as usize, buf as usize, pcch as usize));
    match target_path(h, unsafe { from_w(f) }, false) {
        Ok(s) => unsafe { out_w(&s, buf, pcch) },
        Err(e) => e,
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiGetTargetPathA(h: u32, f: *const u8, buf: *mut u8, pcch: *mut u32) -> u32 {
    crate::api("MsiGetTargetPathA", format_args!("{:x} {:x} {:x} {:x}", h as usize, f as usize, buf as usize, pcch as usize));
    match target_path(h, unsafe { from_a(f) }, false) {
        Ok(s) => unsafe { out_a(&s, buf, pcch) },
        Err(e) => e,
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiGetSourcePathW(h: u32, f: *const u16, buf: *mut u16, pcch: *mut u32) -> u32 {
    crate::api("MsiGetSourcePathW", format_args!("{:x} {:x} {:x} {:x}", h as usize, f as usize, buf as usize, pcch as usize));
    match target_path(h, unsafe { from_w(f) }, true) {
        Ok(s) => unsafe { out_w(&s, buf, pcch) },
        Err(e) => e,
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiGetSourcePathA(h: u32, f: *const u8, buf: *mut u8, pcch: *mut u32) -> u32 {
    crate::api("MsiGetSourcePathA", format_args!("{:x} {:x} {:x} {:x}", h as usize, f as usize, buf as usize, pcch as usize));
    match target_path(h, unsafe { from_a(f) }, true) {
        Ok(s) => unsafe { out_a(&s, buf, pcch) },
        Err(e) => e,
    }
}

fn set_target_path(h: u32, f: Option<String>, p: Option<String>) -> u32 {
    let (Some(f), Some(p)) = (f, p) else { return ERROR_INVALID_PARAMETER };
    STATE.with(|st| {
        let Some(se) = st.session(h) else { return ERROR_INVALID_HANDLE };
        if se.dirs.is_empty() {
            se.resolve_dirs();
        }
        if !se.dirs.contains_key(&f) {
            return ERROR_DIRECTORY;
        }
        se.set(&f, &msi::session::dir_path(&p));
        se.resolve_dirs();
        ERROR_SUCCESS
    })
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiSetTargetPathW(h: u32, f: *const u16, p: *const u16) -> u32 {
    crate::api("MsiSetTargetPathW", format_args!("{:x} {:x} {:x}", h as usize, f as usize, p as usize));
    set_target_path(h, unsafe { from_w(f) }, unsafe { from_w(p) })
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiSetTargetPathA(h: u32, f: *const u8, p: *const u8) -> u32 {
    crate::api("MsiSetTargetPathA", format_args!("{:x} {:x} {:x}", h as usize, f as usize, p as usize));
    set_target_path(h, unsafe { from_a(f) }, unsafe { from_a(p) })
}

fn feature_state(h: u32, f: Option<String>, inst: *mut i32, act: *mut i32, component: bool) -> u32 {
    let Some(f) = f else { return ERROR_INVALID_PARAMETER };
    STATE.with(|st| {
        let Some(se) = st.session(h) else { return ERROR_INVALID_HANDLE };
        let s = if component { se.components.get(&f).map(|c| (c.installed, c.action)) } else { se.features.get(&f).map(|x| (x.installed, x.action)) };
        let Some((i, a)) = s else { return if component { ERROR_UNKNOWN_COMPONENT } else { ERROR_UNKNOWN_FEATURE } };
        unsafe {
            if !inst.is_null() {
                *inst = i;
            }
            if !act.is_null() {
                *act = a;
            }
        }
        ERROR_SUCCESS
    })
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiGetFeatureStateW(h: u32, f: *const u16, i: *mut i32, a: *mut i32) -> u32 {
    crate::api("MsiGetFeatureStateW", format_args!("{:x} {:x} {:x} {:x}", h as usize, f as usize, i as usize, a as usize));
    feature_state(h, unsafe { from_w(f) }, i, a, false)
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiGetFeatureStateA(h: u32, f: *const u8, i: *mut i32, a: *mut i32) -> u32 {
    crate::api("MsiGetFeatureStateA", format_args!("{:x} {:x} {:x} {:x}", h as usize, f as usize, i as usize, a as usize));
    feature_state(h, unsafe { from_a(f) }, i, a, false)
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiGetComponentStateW(h: u32, f: *const u16, i: *mut i32, a: *mut i32) -> u32 {
    crate::api("MsiGetComponentStateW", format_args!("{:x} {:x} {:x} {:x}", h as usize, f as usize, i as usize, a as usize));
    feature_state(h, unsafe { from_w(f) }, i, a, true)
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiGetComponentStateA(h: u32, f: *const u8, i: *mut i32, a: *mut i32) -> u32 {
    crate::api("MsiGetComponentStateA", format_args!("{:x} {:x} {:x} {:x}", h as usize, f as usize, i as usize, a as usize));
    feature_state(h, unsafe { from_a(f) }, i, a, true)
}

fn set_state(h: u32, f: Option<String>, state: i32, component: bool) -> u32 {
    let Some(f) = f else { return ERROR_INVALID_PARAMETER };
    STATE.with(|st| {
        let Some(se) = st.session(h) else { return ERROR_INVALID_HANDLE };
        if component {
            match se.components.get_mut(&f) {
                Some(c) => c.action = state,
                None => return ERROR_UNKNOWN_COMPONENT,
            }
        } else {
            match se.features.get_mut(&f) {
                Some(x) => x.action = state,
                None => return ERROR_UNKNOWN_FEATURE,
            }
        }
        ERROR_SUCCESS
    })
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiSetFeatureStateW(h: u32, f: *const u16, s: i32) -> u32 {
    crate::api("MsiSetFeatureStateW", format_args!("{:x} {:x} {:x}", h as usize, f as usize, s as usize));
    set_state(h, unsafe { from_w(f) }, s, false)
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiSetFeatureStateA(h: u32, f: *const u8, s: i32) -> u32 {
    crate::api("MsiSetFeatureStateA", format_args!("{:x} {:x} {:x}", h as usize, f as usize, s as usize));
    set_state(h, unsafe { from_a(f) }, s, false)
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiSetComponentStateW(h: u32, f: *const u16, s: i32) -> u32 {
    crate::api("MsiSetComponentStateW", format_args!("{:x} {:x} {:x}", h as usize, f as usize, s as usize));
    set_state(h, unsafe { from_w(f) }, s, true)
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiSetComponentStateA(h: u32, f: *const u8, s: i32) -> u32 {
    crate::api("MsiSetComponentStateA", format_args!("{:x} {:x} {:x}", h as usize, f as usize, s as usize));
    set_state(h, unsafe { from_a(f) }, s, true)
}
fn feature_cost(h: u32, f: Option<String>, tree: i32, state: i32, cost: *mut i32) -> u32 {
    let Some(f) = f else { return ERROR_INVALID_PARAMETER };
    let r = STATE.with(|st| {
        let Some(se) = st.session(h) else { return Err(ERROR_INVALID_HANDLE) };
        if !se.features.contains_key(&f) { Err(ERROR_UNKNOWN_FEATURE) } else { Ok(se.feature_cost(&f, tree, state)) }
    });
    match r {
        Ok(_) if cost.is_null() => ERROR_INVALID_PARAMETER,
        Ok(n) => {
            unsafe { *cost = n };
            ERROR_SUCCESS
        }
        Err(e) => e,
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiGetFeatureCostW(h: u32, f: *const u16, t: i32, s: i32, cost: *mut i32) -> u32 {
    crate::api("MsiGetFeatureCostW", format_args!("{:x} {:x} {:x} {:x} {:x}", h, f as usize, t, s, cost as usize));
    feature_cost(h, unsafe { from_w(f) }, t, s, cost)
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiGetFeatureCostA(h: u32, f: *const u8, t: i32, s: i32, cost: *mut i32) -> u32 {
    crate::api("MsiGetFeatureCostA", format_args!("{:x} {:x} {:x} {:x} {:x}", h, f as usize, t, s, cost as usize));
    feature_cost(h, unsafe { from_a(f) }, t, s, cost)
}

fn valid_states(h: u32, f: Option<String>, out: *mut u32) -> u32 {
    let Some(f) = f else { return ERROR_INVALID_PARAMETER };
    if out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    STATE.with(|st| {
        let Some(se) = st.session(h) else { return ERROR_INVALID_HANDLE };
        let Some(v) = se.valid_states(&f) else { return ERROR_UNKNOWN_FEATURE };
        unsafe { *out = v };
        ERROR_SUCCESS
    })
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiGetFeatureValidStatesW(h: u32, f: *const u16, out: *mut u32) -> u32 {
    crate::api("MsiGetFeatureValidStatesW", format_args!("{:x} {:x} {:x}", h, f as usize, out as usize));
    valid_states(h, unsafe { from_w(f) }, out)
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiGetFeatureValidStatesA(h: u32, f: *const u8, out: *mut u32) -> u32 {
    crate::api("MsiGetFeatureValidStatesA", format_args!("{:x} {:x} {:x}", h, f as usize, out as usize));
    valid_states(h, unsafe { from_a(f) }, out)
}

/// What component `c` in `state` costs on its drive (the only one it has
/// costs on): the drive and 512-byte units. Without a component, the
/// installer's own costs, on the system drive: its copy of the package.
fn component_costs(h: u32, c: Option<String>, i: u32, state: i32) -> Result<(String, i32), u32> {
    STATE.with(|st| {
        let Some(se) = st.session(h) else { return Err(ERROR_INVALID_HANDLE) };
        if i > 0 {
            return Err(ERROR_NO_MORE_ITEMS);
        }
        let Some(c) = c.filter(|c| !c.is_empty()) else {
            return Ok((se.get("WindowsVolume").chars().take(2).collect(), 0x4000));
        };
        let Some(dir) = se.components.get(&c).map(|x| x.directory.clone()) else { return Err(ERROR_UNKNOWN_COMPONENT) };
        let drive = se.dirs.get(&dir).map_or(String::new(), |d| d.0.chars().take(2).collect());
        Ok((drive, se.component_cost(&c, state)))
    })
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiEnumComponentCostsW(h: u32, c: *const u16, i: u32, s: i32, drive: *mut u16, pcch: *mut u32, cost: *mut i32, temp: *mut i32) -> u32 {
    crate::api("MsiEnumComponentCostsW", format_args!("{:x} {:x} {} {}", h, c as usize, i, s));
    match component_costs(h, unsafe { from_w(c) }, i, s) {
        Ok((d, n)) => unsafe {
            (*cost, *temp) = (n, 0);
            out_w(&d, drive, pcch)
        },
        Err(e) => e,
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiEnumComponentCostsA(h: u32, c: *const u8, i: u32, s: i32, drive: *mut u8, pcch: *mut u32, cost: *mut i32, temp: *mut i32) -> u32 {
    crate::api("MsiEnumComponentCostsA", format_args!("{:x} {:x} {} {}", h, c as usize, i, s));
    match component_costs(h, unsafe { from_a(c) }, i, s) {
        Ok((d, n)) => unsafe {
            (*cost, *temp) = (n, 0);
            out_a(&d, drive, pcch)
        },
        Err(e) => e,
    }
}

/// The products a component was installed by, one at a time.
fn client(id: Option<String>, i: u32) -> Result<String, u32> {
    let Some(id) = id else { return Err(ERROR_INVALID_PARAMETER) };
    let mut l = products().into_iter().filter(|p| reg_get(HKLM, &format!("{}\\{}\\ComponentIds", PRODUCTS, p), &id).is_some());
    match l.nth(i as usize) {
        Some(p) => Ok(p),
        None if i == 0 => Err(ERROR_UNKNOWN_COMPONENT),
        None => Err(ERROR_NO_MORE_ITEMS),
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiEnumClientsW(id: *const u16, i: u32, buf: *mut u16) -> u32 {
    crate::api("MsiEnumClientsW", format_args!("{:x} {}", id as usize, i));
    match client(unsafe { from_w(id) }, i) {
        Ok(p) => unsafe { guid_out_w(&p, buf) },
        Err(e) => e,
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiEnumClientsA(id: *const u8, i: u32, buf: *mut u8) -> u32 {
    crate::api("MsiEnumClientsA", format_args!("{:x} {}", id as usize, i));
    match client(unsafe { from_a(id) }, i) {
        Ok(p) => unsafe { guid_out_a(&p, buf) },
        Err(e) => e,
    }
}

// ---- Transactions (4.5) ----
//
// Several packages installed as one. Each package here is installed, or
// undone, by itself, so a transaction only says yes: ending one with a
// rollback leaves the packages that had succeeded.

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiBeginTransactionW(_name: *const u16, _attributes: u32, trans: *mut u32, event: *mut usize) -> u32 {
    unsafe extern "stdcall" {
        #[link_name = "W32KERN.CreateEventW"]
        fn CreateEventW(sa: usize, manual: i32, set: i32, name: *const u16) -> u32;
    }
    if trans.is_null() || event.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    unsafe {
        *trans = crate::api::MsiCreateRecord(0);
        *event = handle(CreateEventW(0, 1, 0, core::ptr::null()));
    }
    ERROR_SUCCESS
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiBeginTransactionA(_name: *const u8, attributes: u32, trans: *mut u32, event: *mut usize) -> u32 {
    unsafe { MsiBeginTransactionW(core::ptr::null(), attributes, trans, event) }
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn MsiJoinTransaction(_trans: u32, _attributes: u32, _event: *mut usize) -> u32 {
    ERROR_SUCCESS
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn MsiEndTransaction(_state: u32) -> u32 {
    ERROR_SUCCESS
}

// ---- The UI ----

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiSetInternalUI(level: u32, _hwnd: *mut usize) -> u32 {
    crate::api("MsiSetInternalUI", format_args!("{:x} {:x}", level as usize, _hwnd as usize));
    STATE.with(|st| {
        let old = st.ui_level;
        if level & 0x0f != 0 {
            st.ui_level = level;
        }
        old
    })
}

fn set_external(handler: usize, filter: u32, ctx: usize, wide: bool) -> usize {
    STATE.with(|st| {
        let old = st.ext_ui.handler;
        st.ext_ui = ExtUi { handler, filter, ctx, wide, record: false };
        old
    })
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn MsiSetExternalUIW(handler: usize, filter: u32, ctx: usize) -> usize {
    crate::api("MsiSetExternalUIW", format_args!("{:x} {:x} {:x}", handler as usize, filter as usize, ctx as usize));
    set_external(handler, filter, ctx, true)
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn MsiSetExternalUIA(handler: usize, filter: u32, ctx: usize) -> usize {
    crate::api("MsiSetExternalUIA", format_args!("{:x} {:x} {:x}", handler as usize, filter as usize, ctx as usize));
    set_external(handler, filter, ctx, false)
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiSetExternalUIRecord(handler: usize, filter: u32, ctx: usize, prev: *mut usize) -> u32 {
    crate::api("MsiSetExternalUIRecord", format_args!("{:x} {:x} {:x} {:x}", handler as usize, filter as usize, ctx as usize, prev as usize));
    STATE.with(|st| {
        if !prev.is_null() {
            unsafe { *prev = st.ext_ui_record.handler };
        }
        st.ext_ui_record = ExtUi { handler, filter, ctx, wide: true, record: true };
    });
    ERROR_SUCCESS
}

fn enable_log(mode: u32, path: Option<String>, attrs: u32) -> u32 {
    STATE.with(|st| {
        st.log = match path {
            Some(p) if mode != 0 && !p.is_empty() => Some((full_path(&p), mode, attrs & 1 != 0)),
            _ => None,
        };
    });
    ERROR_SUCCESS
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiEnableLogW(mode: u32, p: *const u16, attrs: u32) -> u32 {
    crate::api("MsiEnableLogW", format_args!("{:x} {:x} {:x}", mode as usize, p as usize, attrs as usize));
    enable_log(mode, unsafe { from_w(p) }, attrs)
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiEnableLogA(mode: u32, p: *const u8, attrs: u32) -> u32 {
    crate::api("MsiEnableLogA", format_args!("{:x} {:x} {:x}", mode as usize, p as usize, attrs as usize));
    enable_log(mode, unsafe { from_a(p) }, attrs)
}

// ---- Products installed ----

fn products() -> Vec<String> {
    reg_enum(HKLM, PRODUCTS, true).into_iter().filter(|p| product_registered(p)).collect()
}

/// A product code to a fixed 39-character buffer.
unsafe fn guid_out_w(s: &str, buf: *mut u16) -> u32 {
    if buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut n = 39u32;
    unsafe { out_w(s, buf, &mut n) }
}
unsafe fn guid_out_a(s: &str, buf: *mut u8) -> u32 {
    if buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut n = 39u32;
    unsafe { out_a(s, buf, &mut n) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiEnumProductsW(i: u32, buf: *mut u16) -> u32 {
    crate::api("MsiEnumProductsW", format_args!("{:x} {:x}", i as usize, buf as usize));
    match products().get(i as usize) {
        Some(p) => unsafe { guid_out_w(p, buf) },
        None => ERROR_NO_MORE_ITEMS,
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiEnumProductsA(i: u32, buf: *mut u8) -> u32 {
    crate::api("MsiEnumProductsA", format_args!("{:x} {:x}", i as usize, buf as usize));
    match products().get(i as usize) {
        Some(p) => unsafe { guid_out_a(p, buf) },
        None => ERROR_NO_MORE_ITEMS,
    }
}

fn related(up: Option<String>, i: u32) -> Result<String, u32> {
    let up = up.ok_or(ERROR_INVALID_PARAMETER)?;
    let list: Vec<String> = reg_enum(HKLM, &format!("{}\\{}", UPGRADE_CODES, up), false).into_iter().filter(|p| product_registered(p)).collect();
    list.get(i as usize).cloned().ok_or(ERROR_NO_MORE_ITEMS)
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiEnumRelatedProductsW(up: *const u16, _r: u32, i: u32, buf: *mut u16) -> u32 {
    crate::api("MsiEnumRelatedProductsW", format_args!("{:x} {:x} {:x} {:x}", up as usize, _r as usize, i as usize, buf as usize));
    match related(unsafe { from_w(up) }, i) {
        Ok(p) => unsafe { guid_out_w(&p, buf) },
        Err(e) => e,
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiEnumRelatedProductsA(up: *const u8, _r: u32, i: u32, buf: *mut u8) -> u32 {
    crate::api("MsiEnumRelatedProductsA", format_args!("{:x} {:x} {:x} {:x}", up as usize, _r as usize, i as usize, buf as usize));
    match related(unsafe { from_a(up) }, i) {
        Ok(p) => unsafe { guid_out_a(&p, buf) },
        Err(e) => e,
    }
}

fn version_dword(v: &str) -> u32 {
    let p: Vec<u32> = v.split('.').map(|x| x.trim().parse().unwrap_or(0)).collect();
    (p.first().copied().unwrap_or(0) << 24) | ((p.get(1).copied().unwrap_or(0) & 0xff) << 16) | (p.get(2).copied().unwrap_or(0) & 0xffff)
}

fn product_info(pc: Option<String>, prop: Option<String>) -> Result<String, u32> {
    let (pc, prop) = (pc.ok_or(ERROR_INVALID_PARAMETER)?, prop.ok_or(ERROR_INVALID_PARAMETER)?);
    if !product_registered(&pc) {
        return Err(ERROR_UNKNOWN_PRODUCT);
    }
    let v = |n: &str| product_value(&pc, n).unwrap_or_default();
    Ok(match prop.as_str() {
        "InstalledProductName" | "ProductName" => v("ProductName"),
        "Version" => version_dword(&v("VersionString")).to_string(),
        "VersionMajor" => (version_dword(&v("VersionString")) >> 24).to_string(),
        "VersionMinor" => ((version_dword(&v("VersionString")) >> 16) & 0xff).to_string(),
        "InstanceType" => "0".into(),
        "ProductState" => "5".into(),
        "VersionString" | "Publisher" | "InstallLocation" | "InstallSource" | "LocalPackage" | "PackageName" | "InstallDate" | "Language" | "PackageCode" | "AssignmentType" | "ProductID" | "RegOwner" | "RegCompany" | "HelpLink" | "URLInfoAbout" | "URLUpdateInfo" | "Transforms" | "ProductIcon" | "HelpTelephone" | "LastUsedSource" => v(&prop),
        _ => return Err(ERROR_UNKNOWN_PROPERTY),
    })
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiGetProductInfoW(pc: *const u16, p: *const u16, buf: *mut u16, pcch: *mut u32) -> u32 {
    crate::api("MsiGetProductInfoW", format_args!("{:x} {:x} {:x} {:x}", pc as usize, p as usize, buf as usize, pcch as usize));
    match product_info(unsafe { from_w(pc) }, unsafe { from_w(p) }) {
        Ok(s) => unsafe { out_w(&s, buf, pcch) },
        Err(e) => e,
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiGetProductInfoA(pc: *const u8, p: *const u8, buf: *mut u8, pcch: *mut u32) -> u32 {
    crate::api("MsiGetProductInfoA", format_args!("{:x} {:x} {:x} {:x}", pc as usize, p as usize, buf as usize, pcch as usize));
    match product_info(unsafe { from_a(pc) }, unsafe { from_a(p) }) {
        Ok(s) => unsafe { out_a(&s, buf, pcch) },
        Err(e) => e,
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiGetProductInfoExW(pc: *const u16, _user: *const u16, _ctx: u32, p: *const u16, buf: *mut u16, pcch: *mut u32) -> u32 {
    crate::api("MsiGetProductInfoExW", format_args!("{:x} {:x} {:x} {:x} {:x} {:x}", pc as usize, _user as usize, _ctx as usize, p as usize, buf as usize, pcch as usize));
    unsafe { MsiGetProductInfoW(pc, p, buf, pcch) }
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiGetProductInfoExA(pc: *const u8, _user: *const u8, _ctx: u32, p: *const u8, buf: *mut u8, pcch: *mut u32) -> u32 {
    crate::api("MsiGetProductInfoExA", format_args!("{:x} {:x} {:x} {:x} {:x} {:x}", pc as usize, _user as usize, _ctx as usize, p as usize, buf as usize, pcch as usize));
    unsafe { MsiGetProductInfoA(pc, p, buf, pcch) }
}

fn query_product(pc: Option<String>) -> i32 {
    match pc {
        Some(p) if product_registered(&p) => 5,
        _ => -1,
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiQueryProductStateW(pc: *const u16) -> i32 {
    crate::api("MsiQueryProductStateW", format_args!("{:x}", pc as usize));
    query_product(unsafe { from_w(pc) })
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiQueryProductStateA(pc: *const u8) -> i32 {
    crate::api("MsiQueryProductStateA", format_args!("{:x}", pc as usize));
    query_product(unsafe { from_a(pc) })
}

fn query_feature(pc: Option<String>, f: Option<String>) -> i32 {
    let (Some(pc), Some(f)) = (pc, f) else { return -2 };
    if !product_registered(&pc) {
        return -1;
    }
    match reg_get(HKLM, &format!("{}\\{}\\Features", PRODUCTS, pc), &f).map(|v| v.text()) {
        Some(s) => s.parse().unwrap_or(2),
        None => -1,
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiQueryFeatureStateW(pc: *const u16, f: *const u16) -> i32 {
    crate::api("MsiQueryFeatureStateW", format_args!("{:x} {:x}", pc as usize, f as usize));
    query_feature(unsafe { from_w(pc) }, unsafe { from_w(f) })
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiQueryFeatureStateA(pc: *const u8, f: *const u8) -> i32 {
    crate::api("MsiQueryFeatureStateA", format_args!("{:x} {:x}", pc as usize, f as usize));
    query_feature(unsafe { from_a(pc) }, unsafe { from_a(f) })
}

/// A component's path and the product that installed it.
fn component(pc: Option<&str>, id: &str) -> Option<(String, String)> {
    let list = match pc {
        Some(p) => alloc::vec![p.to_string()],
        None => products(),
    };
    list.into_iter().find_map(|p| reg_get(HKLM, &format!("{}\\{}\\ComponentIds", PRODUCTS, p), id).map(|v| (p, v.text())))
}

fn component_path(pc: Option<String>, id: Option<String>) -> (i32, String) {
    let Some(id) = id else { return (-2, String::new()) };
    match component(pc.as_deref(), &id) {
        Some((_, path)) => (if path.is_empty() || host_exists(&path) { 3 } else { -1 }, path),
        None => (-1, String::new()),
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiGetComponentPathW(pc: *const u16, id: *const u16, buf: *mut u16, pcch: *mut u32) -> i32 {
    crate::api("MsiGetComponentPathW", format_args!("{:x} {:x} {:x} {:x}", pc as usize, id as usize, buf as usize, pcch as usize));
    let (st, p) = component_path(unsafe { from_w(pc) }, unsafe { from_w(id) });
    if st != -1 && st != -2 && unsafe { out_w(&p, buf, pcch) } == ERROR_MORE_DATA {
        return -5; // INSTALLSTATE_MOREDATA
    }
    st
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiGetComponentPathA(pc: *const u8, id: *const u8, buf: *mut u8, pcch: *mut u32) -> i32 {
    crate::api("MsiGetComponentPathA", format_args!("{:x} {:x} {:x} {:x}", pc as usize, id as usize, buf as usize, pcch as usize));
    let (st, p) = component_path(unsafe { from_a(pc) }, unsafe { from_a(id) });
    if st != -1 && st != -2 && unsafe { out_a(&p, buf, pcch) } == ERROR_MORE_DATA {
        return -5;
    }
    st
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiLocateComponentW(id: *const u16, buf: *mut u16, pcch: *mut u32) -> i32 {
    crate::api("MsiLocateComponentW", format_args!("{:x} {:x} {:x}", id as usize, buf as usize, pcch as usize));
    unsafe { MsiGetComponentPathW(core::ptr::null(), id, buf, pcch) }
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiLocateComponentA(id: *const u8, buf: *mut u8, pcch: *mut u32) -> i32 {
    crate::api("MsiLocateComponentA", format_args!("{:x} {:x} {:x}", id as usize, buf as usize, pcch as usize));
    unsafe { MsiGetComponentPathA(core::ptr::null(), id, buf, pcch) }
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiGetProductCodeW(id: *const u16, buf: *mut u16) -> u32 {
    crate::api("MsiGetProductCodeW", format_args!("{:x} {:x}", id as usize, buf as usize));
    let Some(id) = (unsafe { from_w(id) }) else { return ERROR_INVALID_PARAMETER };
    match component(None, &id) {
        Some((p, _)) => unsafe { guid_out_w(&p, buf) },
        None => ERROR_UNKNOWN_COMPONENT,
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiGetProductCodeA(id: *const u8, buf: *mut u8) -> u32 {
    crate::api("MsiGetProductCodeA", format_args!("{:x} {:x}", id as usize, buf as usize));
    let Some(id) = (unsafe { from_a(id) }) else { return ERROR_INVALID_PARAMETER };
    match component(None, &id) {
        Some((p, _)) => unsafe { guid_out_a(&p, buf) },
        None => ERROR_UNKNOWN_COMPONENT,
    }
}

fn enum_features(pc: Option<String>, i: u32) -> Result<(String, String), u32> {
    let pc = pc.ok_or(ERROR_INVALID_PARAMETER)?;
    if !product_registered(&pc) {
        return Err(ERROR_UNKNOWN_PRODUCT);
    }
    let l = reg_enum(HKLM, &format!("{}\\{}\\Features", PRODUCTS, pc), false);
    l.get(i as usize).map(|f| (f.clone(), String::new())).ok_or(ERROR_NO_MORE_ITEMS)
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiEnumFeaturesW(pc: *const u16, i: u32, f: *mut u16, parent: *mut u16) -> u32 {
    crate::api("MsiEnumFeaturesW", format_args!("{:x} {:x} {:x} {:x}", pc as usize, i as usize, f as usize, parent as usize));
    match enum_features(unsafe { from_w(pc) }, i) {
        Ok((n, p)) => {
            let mut c = 39u32;
            unsafe { out_w(&n, f, &mut c) };
            if !parent.is_null() {
                let mut c = 39u32;
                unsafe { out_w(&p, parent, &mut c) };
            }
            ERROR_SUCCESS
        }
        Err(e) => e,
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiEnumFeaturesA(pc: *const u8, i: u32, f: *mut u8, parent: *mut u8) -> u32 {
    crate::api("MsiEnumFeaturesA", format_args!("{:x} {:x} {:x} {:x}", pc as usize, i as usize, f as usize, parent as usize));
    match enum_features(unsafe { from_a(pc) }, i) {
        Ok((n, p)) => {
            let mut c = 39u32;
            unsafe { out_a(&n, f, &mut c) };
            if !parent.is_null() {
                let mut c = 39u32;
                unsafe { out_a(&p, parent, &mut c) };
            }
            ERROR_SUCCESS
        }
        Err(e) => e,
    }
}

fn file_version(p: Option<String>) -> Result<(String, String), u32> {
    let p = p.ok_or(ERROR_INVALID_PARAMETER)?;
    if !host_exists(&p) {
        return Err(2);
    }
    let (v, lang) = crate::host::file_version(&p).ok_or(1006u32)?;
    Ok((format!("{}.{}.{}.{}", v >> 48, (v >> 32) & 0xffff, (v >> 16) & 0xffff, v & 0xffff), lang.to_string()))
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiGetFileVersionW(p: *const u16, vb: *mut u16, vn: *mut u32, lb: *mut u16, ln: *mut u32) -> u32 {
    crate::api("MsiGetFileVersionW", format_args!("{:x} {:x} {:x} {:x} {:x}", p as usize, vb as usize, vn as usize, lb as usize, ln as usize));
    match file_version(unsafe { from_w(p) }) {
        Ok((v, l)) => {
            let a = unsafe { out_w(&v, vb, vn) };
            let b = unsafe { out_w(&l, lb, ln) };
            if a != 0 { a } else { b }
        }
        Err(e) => e,
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiGetFileVersionA(p: *const u8, vb: *mut u8, vn: *mut u32, lb: *mut u8, ln: *mut u32) -> u32 {
    crate::api("MsiGetFileVersionA", format_args!("{:x} {:x} {:x} {:x} {:x}", p as usize, vb as usize, vn as usize, lb as usize, ln as usize));
    match file_version(unsafe { from_a(p) }) {
        Ok((v, l)) => {
            let a = unsafe { out_a(&v, vb, vn) };
            let b = unsafe { out_a(&l, lb, ln) };
            if a != 0 { a } else { b }
        }
        Err(e) => e,
    }
}

// A custom action runs through this: it records the stack pointer and the
// registers a stdcall function must keep as the DLL returns them, then puts
// back the right ones. Actions declared without __stdcall are common (the
// JDK's MSIunziptools returns with a plain `ret`, leaving its argument), and
// Windows, which runs them in another process, copes with them. `out` gets esp, the esp expected, ebx, esi,
// edi and ebp. The saved stack pointers are kept by depth: an action can
// start another (MsiDoAction).
#[cfg(target_arch = "x86")]
core::arch::global_asm!(
    ".bss",
    ".balign 4",
    "rs2_ca_depth: .long 0",
    "rs2_ca_esp: .space 64",
    ".text",
    ".globl rs2_call_action",
    "rs2_call_action:",
    "push ebp",
    "push ebx",
    "push esi",
    "push edi",
    "mov eax, [esp+20]",
    "mov ecx, [esp+24]",
    "mov edx, [rs2_ca_depth]",
    "mov [rs2_ca_esp+edx*4], esp",
    "inc dword ptr [rs2_ca_depth]",
    "push ecx",
    "call eax",
    "dec dword ptr [rs2_ca_depth]",
    "mov edx, [rs2_ca_depth]",
    "mov ecx, [rs2_ca_esp+edx*4]",
    "mov edx, [ecx+28]",
    "mov [edx], esp",
    "mov [edx+4], ecx",
    "mov [edx+8], ebx",
    "mov [edx+12], esi",
    "mov [edx+16], edi",
    "mov [edx+20], ebp",
    "mov esp, ecx",
    "pop edi",
    "pop esi",
    "pop ebx",
    "pop ebp",
    "ret",
);

#[cfg(target_arch = "x86")]
unsafe extern "C" {
    fn rs2_call_action(f: usize, h: u32, out: *mut [u32; 6]) -> u32;
}

/// Calls a DLL custom action, `f(hInstall)`, and logs what it disturbed.
#[cfg(target_arch = "x86")]
fn call_action(f: usize, h: u32, host: &mut Win32Host, name: &str) -> u32 {
    let mut out = [0u32; 6];
    let r = unsafe { rs2_call_action(f, h, &mut out) };
    // What it pushed (edi, esi, ebx, ebp), read before anything reuses it.
    let saved = unsafe { core::ptr::read_volatile(out[1] as *const [u32; 4]) };
    let want = [saved[2], saved[1], saved[0], saved[3]];
    let got = [out[2], out[3], out[4], out[5]];
    if out[0] != out[1] {
        // A cdecl function leaves its argument: not worth a word.
        if out[0].wrapping_add(4) != out[1] {
            host.log(&format!("custom action {}: the stack pointer came back {:08x}, not {:08x}", name, out[0], out[1]));
        }
    }
    if want != got {
        host.log(&format!("custom action {}: ebx esi edi ebp came back {:08x?}, not {:08x?}", name, got, want));
    }
    r
}

/// x64 has one calling convention: nothing to put right.
#[cfg(target_arch = "x86_64")]
fn call_action(f: usize, h: u32, _host: &mut Win32Host, _name: &str) -> u32 {
    let f: unsafe extern "stdcall" fn(u32) -> u32 = unsafe { core::mem::transmute(f) };
    unsafe { f(h) }
}

// ---- Qualified components (PublishComponents) ----

const ERROR_INDEX_ABSENT: u32 = 1611;

/// A category's qualifier: (product code, component GUID, data).
fn qualified(cat: &str, qual: &str) -> Result<(String, String, String), u32> {
    let key = format!("{}\\{}", QUALIFIED, cat);
    match reg_get(HKLM, &key, qual) {
        Some(RegVal::MultiSz(v)) if v.len() >= 2 => Ok((v[0].clone(), v[1].clone(), v.get(2).cloned().unwrap_or_default())),
        _ if reg_enum(HKLM, &key, false).is_empty() => Err(ERROR_UNKNOWN_COMPONENT),
        _ => Err(ERROR_INDEX_ABSENT),
    }
}

/// The path of a qualified component (of `product` when given).
fn provide_qualified(cat: Option<String>, qual: Option<String>, product: Option<String>) -> Result<String, u32> {
    let (Some(cat), Some(qual)) = (cat, qual) else { return Err(ERROR_INVALID_PARAMETER) };
    let (pc, id, _) = qualified(&cat, &qual)?;
    if product.as_ref().is_some_and(|p| !p.is_empty() && !p.eq_ignore_ascii_case(&pc)) {
        return Err(ERROR_UNKNOWN_PRODUCT);
    }
    match component(Some(&pc), &id) {
        Some((_, path)) if path.is_empty() || host_exists(&path) => Ok(path),
        Some(_) => Err(2), // ERROR_FILE_NOT_FOUND
        None => Err(ERROR_UNKNOWN_COMPONENT),
    }
}

/// MsiProvideQualifiedComponent(category, qualifier, mode, path, pcch):
/// the component's key path (nothing is installed on demand).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiProvideQualifiedComponentW(cat: *const u16, q: *const u16, _mode: u32, buf: *mut u16, pcch: *mut u32) -> u32 {
    crate::api("MsiProvideQualifiedComponentW", format_args!("{:?} {:?}", unsafe { from_w(cat) }, unsafe { from_w(q) }));
    match provide_qualified(unsafe { from_w(cat) }, unsafe { from_w(q) }, None) {
        Ok(p) => unsafe { out_w(&p, buf, pcch) },
        Err(e) => e,
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiProvideQualifiedComponentA(cat: *const u8, q: *const u8, _mode: u32, buf: *mut u8, pcch: *mut u32) -> u32 {
    crate::api("MsiProvideQualifiedComponentA", format_args!("{:?} {:?}", unsafe { from_a(cat) }, unsafe { from_a(q) }));
    match provide_qualified(unsafe { from_a(cat) }, unsafe { from_a(q) }, None) {
        Ok(p) => unsafe { out_a(&p, buf, pcch) },
        Err(e) => e,
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiProvideQualifiedComponentExW(cat: *const u16, q: *const u16, _mode: u32, pc: *const u16, _u1: u32, _u2: u32, buf: *mut u16, pcch: *mut u32) -> u32 {
    crate::api("MsiProvideQualifiedComponentExW", format_args!("{:?} {:?}", unsafe { from_w(cat) }, unsafe { from_w(q) }));
    match provide_qualified(unsafe { from_w(cat) }, unsafe { from_w(q) }, unsafe { from_w(pc) }) {
        Ok(p) => unsafe { out_w(&p, buf, pcch) },
        Err(e) => e,
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiProvideQualifiedComponentExA(cat: *const u8, q: *const u8, _mode: u32, pc: *const u8, _u1: u32, _u2: u32, buf: *mut u8, pcch: *mut u32) -> u32 {
    crate::api("MsiProvideQualifiedComponentExA", format_args!("{:?} {:?}", unsafe { from_a(cat) }, unsafe { from_a(q) }));
    match provide_qualified(unsafe { from_a(cat) }, unsafe { from_a(q) }, unsafe { from_a(pc) }) {
        Ok(p) => unsafe { out_a(&p, buf, pcch) },
        Err(e) => e,
    }
}

/// The `i`th qualifier of a category and its data.
fn enum_qualifier(cat: Option<String>, i: u32) -> Result<(String, String), u32> {
    let Some(cat) = cat else { return Err(ERROR_INVALID_PARAMETER) };
    let names = reg_enum(HKLM, &format!("{}\\{}", QUALIFIED, cat), false);
    if names.is_empty() {
        return Err(ERROR_UNKNOWN_COMPONENT);
    }
    let q = names.get(i as usize).ok_or(ERROR_NO_MORE_ITEMS)?;
    let (_, _, data) = qualified(&cat, q)?;
    Ok((q.clone(), data))
}

/// MsiEnumComponentQualifiers(category, index, qualifier, pcch, data,
/// pcch): the category's qualifiers one at a time.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiEnumComponentQualifiersW(cat: *const u16, i: u32, q: *mut u16, qn: *mut u32, d: *mut u16, dn: *mut u32) -> u32 {
    crate::api("MsiEnumComponentQualifiersW", format_args!("{:?} {}", unsafe { from_w(cat) }, i));
    match enum_qualifier(unsafe { from_w(cat) }, i) {
        Ok((qual, data)) => {
            let r = unsafe { out_w(&qual, q, qn) };
            let r2 = if d.is_null() && dn.is_null() { ERROR_SUCCESS } else { unsafe { out_w(&data, d, dn) } };
            if r != ERROR_SUCCESS { r } else { r2 }
        }
        Err(e) => e,
    }
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiEnumComponentQualifiersA(cat: *const u8, i: u32, q: *mut u8, qn: *mut u32, d: *mut u8, dn: *mut u32) -> u32 {
    crate::api("MsiEnumComponentQualifiersA", format_args!("{:?} {}", unsafe { from_a(cat) }, i));
    match enum_qualifier(unsafe { from_a(cat) }, i) {
        Ok((qual, data)) => {
            let r = unsafe { out_a(&qual, q, qn) };
            let r2 = if d.is_null() && dn.is_null() { ERROR_SUCCESS } else { unsafe { out_a(&data, d, dn) } };
            if r != ERROR_SUCCESS { r } else { r2 }
        }
        Err(e) => e,
    }
}

// ---- User information, feature use ----

/// MsiGetUserInfo's answer: USERINFOSTATE_PRESENT (1) with the name,
/// organisation and product ID setup recorded; UNKNOWN (-1) for a
/// product not installed; MOREDATA (-3) for a buffer too small.
fn user_info(pc: Option<String>, mut out: impl FnMut(usize, &str) -> u32) -> i32 {
    let Some(pc) = pc else { return -2 };
    if !product_registered(&pc) {
        return -1;
    }
    let mut more = false;
    for (k, prop) in ["RegOwner", "RegCompany", "ProductID"].iter().enumerate() {
        let v = product_info(Some(pc.clone()), Some(prop.to_string())).unwrap_or_default();
        more |= out(k, &v) == ERROR_MORE_DATA;
    }
    if more { -3 } else { 1 }
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiGetUserInfoW(pc: *const u16, u: *mut u16, un: *mut u32, o: *mut u16, on: *mut u32, s: *mut u16, sn: *mut u32) -> i32 {
    crate::api("MsiGetUserInfoW", format_args!("{:?}", unsafe { from_w(pc) }));
    let bufs = [(u, un), (o, on), (s, sn)];
    user_info(unsafe { from_w(pc) }, |k, v| if bufs[k].0.is_null() && bufs[k].1.is_null() { ERROR_SUCCESS } else { unsafe { out_w(v, bufs[k].0, bufs[k].1) } })
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiGetUserInfoA(pc: *const u8, u: *mut u8, un: *mut u32, o: *mut u8, on: *mut u32, s: *mut u8, sn: *mut u32) -> i32 {
    crate::api("MsiGetUserInfoA", format_args!("{:?}", unsafe { from_a(pc) }));
    let bufs = [(u, un), (o, on), (s, sn)];
    user_info(unsafe { from_a(pc) }, |k, v| if bufs[k].0.is_null() && bufs[k].1.is_null() { ERROR_SUCCESS } else { unsafe { out_a(v, bufs[k].0, bufs[k].1) } })
}

/// MsiUseFeature(Ex): the feature's state (programs call it before using
/// one; Windows also counts the uses).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiUseFeatureW(pc: *const u16, f: *const u16) -> i32 {
    crate::api("MsiUseFeatureW", format_args!("{:?} {:?}", unsafe { from_w(pc) }, unsafe { from_w(f) }));
    query_feature(unsafe { from_w(pc) }, unsafe { from_w(f) })
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiUseFeatureA(pc: *const u8, f: *const u8) -> i32 {
    crate::api("MsiUseFeatureA", format_args!("{:?} {:?}", unsafe { from_a(pc) }, unsafe { from_a(f) }));
    query_feature(unsafe { from_a(pc) }, unsafe { from_a(f) })
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiUseFeatureExW(pc: *const u16, f: *const u16, _mode: u32, _r: u32) -> i32 {
    unsafe { MsiUseFeatureW(pc, f) }
}
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MsiUseFeatureExA(pc: *const u8, f: *const u8, _mode: u32, _r: u32) -> i32 {
    unsafe { MsiUseFeatureA(pc, f) }
}
