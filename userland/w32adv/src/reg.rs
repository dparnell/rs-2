//! The registry: REGISTRY.DLL's calls as stdcall, and those it lacks.

use crate::{cstr, err, wstr};
use registry::*;

pub mod registry;

const HKEY_CURRENT_USER: u32 = 0x8000_0001;

/// Whether registry calls are logged (SET W32REG=1): opens and value
/// reads with their results.
fn tracing() -> bool {
    static ON: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(2);
    match ON.load(core::sync::atomic::Ordering::Relaxed) {
        2 => {
            let mut p: *const u8 = core::ptr::null();
            let on = unsafe { os2::DosScanEnv(b"W32REG\0".as_ptr(), &mut p) } == 0;
            ON.store(on as u32, core::sync::atomic::Ordering::Relaxed);
            on
        }
        v => v == 1,
    }
}

fn name_a(p: usize) -> alloc::string::String {
    if p == 0 { "(default)".into() } else { alloc::string::String::from_utf8_lossy(unsafe { cstr(p as *const u8) }).into_owned() }
}

fn name_w(p: usize) -> alloc::string::String {
    if p == 0 { "(default)".into() } else { alloc::string::String::from_utf16_lossy(&unsafe { wstr(p as *const u16) }) }
}

fn log(what: &str, key: u32, name: &str, r: u32) {
    if !tracing() {
        return;
    }
    let mut line = alloc::format!("W32REG {what} {key:#x} {name}: {r} from");
    callers(&mut line);
    crate::trace(line.as_bytes());
}

#[cfg(target_arch = "x86_64")]
fn callers(line: &mut alloc::string::String) {
    unsafe extern "stdcall" {
        #[link_name = "W32KERN.RtlCaptureStackBackTrace"]
        fn RtlCaptureStackBackTrace(skip: u32, n: u32, out: *mut usize, hash: *mut u32) -> u16;
    }
    let mut rets = [0usize; 6];
    let n = unsafe { RtlCaptureStackBackTrace(2, 6, rets.as_mut_ptr(), core::ptr::null_mut()) } as usize;
    for r in &rets[..n] {
        line.push_str(&alloc::format!(" {r:x}"));
    }
}

/// The return addresses up the EBP chain: who asked.
#[cfg(target_arch = "x86")]
fn callers(line: &mut alloc::string::String) {
    let mut ebp: u32;
    let esp: u32;
    unsafe { core::arch::asm!("mov {}, ebp", "mov {}, esp", out(reg) ebp, out(reg) esp) };
    for _ in 0..4 {
        if !(ebp > esp && ebp < esp + 0x100000 && ebp & 3 == 0) {
            break;
        }
        line.push_str(&alloc::format!(" {:08x}", unsafe { *((ebp + 4) as *const u32) }));
        let next = unsafe { *(ebp as *const u32) };
        if next <= ebp {
            break;
        }
        ebp = next;
    }
}
const KEY_READ: u32 = 0x2_0019;

/// RegConnectRegistry: the local machine's keys; no remote registry.
unsafe fn connect(machine_empty: bool, key: u32, out: *mut usize) -> u32 {
    if out.is_null() {
        return err::INVALID_PARAMETER;
    }
    if !machine_empty {
        return err::BAD_NETPATH;
    }
    unsafe { *out = crate::handle(key) };
    err::SUCCESS
}

/// A machine name that is this computer: none, "." or its own, with or
/// without the two backslashes (Oracle's installer reads \\\\RS2's PATH).
fn this_computer(m: &[u8]) -> bool {
    let m = m.strip_prefix(b"\\\\").unwrap_or(m);
    if m.is_empty() || m == b"." || m.eq_ignore_ascii_case(b"localhost") || m == b"127.0.0.1" {
        return true;
    }
    let mut b = [0u8; 64];
    let mut n = 64u32;
    unsafe { GetComputerNameA(b.as_mut_ptr(), &mut n) != 0 && m.eq_ignore_ascii_case(&b[..(n as usize).min(64)]) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegConnectRegistryA(machine: *const u8, key: u32, out: *mut usize) -> u32 {
    let m = unsafe { cstr(machine) };
    let r = unsafe { connect(this_computer(m), key, out) };
    log("connect", key, &name_a(machine as usize), r);
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegConnectRegistryW(machine: *const u16, key: u32, out: *mut usize) -> u32 {
    let m = unsafe { wstr(machine) };
    let r = unsafe { connect(this_computer(&crate::from_wide(m)), key, out) };
    log("connect", key, &name_w(machine as usize), r);
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegOpenCurrentUser(_sam: u32, out: *mut usize) -> u32 {
    if out.is_null() {
        return err::INVALID_PARAMETER;
    }
    unsafe { *out = crate::handle(HKEY_CURRENT_USER) };
    err::SUCCESS
}

/// RegNotifyChangeKeyValue: accepted; the change never comes.
#[unsafe(no_mangle)]
pub extern "stdcall" fn RegNotifyChangeKeyValue(_key: u32, _subtree: i32, _filter: u32, _event: u32, _async: i32) -> u32 {
    err::SUCCESS
}

/// RegOpenUserClassesRoot: the one user's view is HKEY_CLASSES_ROOT.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegOpenUserClassesRoot(_token: u32, _options: u32, _sam: u32, out: *mut usize) -> u32 {
    unsafe { *out = crate::handle(0x8000_0000) };
    err::SUCCESS
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegDisablePredefinedCache() -> u32 {
    err::SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegDeleteKeyExA(key: u32, sub: *const u8, sam: u32, _res: u32) -> u32 {
    unsafe { r_RegDeleteKeyExA(key, sub as usize, sam, 0) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegDeleteKeyExW(key: u32, sub: *const u16, sam: u32, _res: u32) -> u32 {
    unsafe { r_RegDeleteKeyExW(key, sub as usize, sam, 0) }
}

// RegGetValue's RRF_RT_* flags: the types wanted, by bit (1 << type).
const RRF_RT_ANY: u32 = 0xffff;
const RRF_ZEROONFAILURE: u32 = 0x2000_0000;
const ERROR_UNSUPPORTED_TYPE: u32 = 1630;

/// (RRF_SUBKEY_WOW6464KEY and _WOW6432KEY are the KEY_WOW64 flags << 8.)
/// RegGetValue: RegQueryValueEx of a subkey's value with a check of its
/// type (REG_EXPAND_SZ strings come back unexpanded, as with RRF_NOEXPAND).
unsafe fn get_value(key: u32, ty: *mut u32, data: *mut u8, len: *mut u32, flags: u32, query: impl Fn(u32, *mut u32, *mut u8, *mut u32) -> u32, open: Option<u32>) -> u32 {
    let k = open.unwrap_or(key);
    let mut t = 0;
    let size = if len.is_null() { 0 } else { unsafe { *len } };
    let r = query(k, &mut t, data, len);
    if open.is_some() {
        unsafe { r_RegCloseKey(k) };
    }
    let want = if flags & RRF_RT_ANY == 0 { RRF_RT_ANY } else { flags & RRF_RT_ANY };
    let r = if r == err::SUCCESS && t < 16 && want & (1 << t) == 0 { ERROR_UNSUPPORTED_TYPE } else { r };
    if r != err::SUCCESS && r != err::MORE_DATA && flags & RRF_ZEROONFAILURE != 0 && !data.is_null() {
        unsafe { core::ptr::write_bytes(data, 0, size as usize) };
    }
    if !ty.is_null() {
        unsafe { *ty = t };
    }
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegGetValueA(key: u32, sub: *const u8, name: *const u8, flags: u32, ty: *mut u32, data: *mut u8, len: *mut u32) -> u32 {
    let mut open = None;
    if !sub.is_null() && unsafe { *sub } != 0 {
        let mut k = 0;
        let r = unsafe { r_RegOpenKeyExA(key, sub as usize, 0, KEY_READ | flags >> 8 & 0x300, &mut k as *mut u32 as usize) };
        if r != err::SUCCESS {
            return r;
        }
        open = Some(k);
    }
    unsafe { get_value(key, ty, data, len, flags, |k, t, d, l| r_RegQueryValueExA(k, name as usize, 0, t as usize, d as usize, l as usize), open) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegGetValueW(key: u32, sub: *const u16, name: *const u16, flags: u32, ty: *mut u32, data: *mut u8, len: *mut u32) -> u32 {
    let mut open = None;
    if !sub.is_null() && unsafe { *sub } != 0 {
        let mut k = 0;
        let r = unsafe { r_RegOpenKeyExW(key, sub as usize, 0, KEY_READ | flags >> 8 & 0x300, &mut k as *mut u32 as usize) };
        if r != err::SUCCESS {
            return r;
        }
        open = Some(k);
    }
    unsafe { get_value(key, ty, data, len, flags, |k, t, d, l| r_RegQueryValueExW(k, name as usize, 0, t as usize, d as usize, l as usize), open) }
}

/// Control Panel\International's sShortDate, sLongDate and sTimeFormat are
/// in OS/2's form in REGISTRY ("%m/%d/%y"); .NET reads them there and
/// takes pictures ("M/d/yyyy"): those, unless a Windows program has set
/// one.
unsafe fn picture<C: Copy + PartialEq + From<u8> + Into<u32>>(key: u32, name: usize, ty: usize, data: usize, len: usize) -> Option<u32> {
    if name < 0x10000 || len == 0 {
        return None;
    }
    let is = |t: &[u8]| t.iter().chain(&[0]).enumerate().all(|(i, &c)| unsafe { (name as *const C).add(i).read_unaligned() } == C::from(c));
    let text: &[u8] = if is(b"sShortDate") {
        b"M/d/yyyy\0"
    } else if is(b"sLongDate") {
        b"dddd, MMMM dd, yyyy\0"
    } else if is(b"sTimeFormat") {
        b"h:mm:ss tt\0"
    } else {
        return None;
    };
    let (mut b, mut n) = ([0u8; 128], 128u32);
    let name: alloc::vec::Vec<u8> = (0..16).map(|i| unsafe { (name as *const C).add(i).read_unaligned() }.into() as u8).take_while(|&c| c != 0).chain([0]).collect();
    if unsafe { r_RegQueryValueExA(key, name.as_ptr() as usize, 0, 0, b.as_mut_ptr() as usize, &mut n as *mut u32 as usize) } != err::SUCCESS || !b.contains(&b'%') {
        return None;
    }
    let need = (text.len() * size_of::<C>()) as u32;
    unsafe {
        let room = *(len as *const u32);
        *(len as *mut u32) = need;
        if ty != 0 {
            *(ty as *mut u32) = 1;
        }
        if data == 0 {
            return Some(err::SUCCESS);
        }
        if room < need {
            return Some(err::MORE_DATA);
        }
        text.iter().enumerate().for_each(|(i, &c)| (data as *mut C).add(i).write_unaligned(C::from(c)));
    }
    Some(err::SUCCESS)
}

/// REGISTRY wrote 32 bits of an HKEY at `p`: the rest of it.
unsafe fn key_out(r: u32, p: usize) -> u32 {
    if size_of::<usize>() == 8 && r == 0 && p != 0 {
        unsafe { *(p as *mut usize) = crate::handle(*(p as *const u32)) };
    }
    r
}

// ---- Explorer's Shell Folders ----
//
// Windows' shell keeps the special folders' paths in HKCU and HKLM
// ...\Explorer\Shell Folders (and User Shell Folders), and programs read
// them there: Office 97's setup looks for "Common Programs" and the like.
// rs2 writes them (W32SHELL's paths, SHGetFolderPathA) the first time a
// process opens such a key.

const HKEY_LOCAL_MACHINE: u32 = 0x8000_0002;
const EXPLORER: &[u8] = b"Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\";

/// (value name, CSIDL) of the user's folders and of All Users'.
const USER_FOLDERS: [(&[u8], u32); 18] = [
    (b"AppData", 0x1a), (b"Cookies", 0x21), (b"Desktop", 0x10), (b"Favorites", 0x06), (b"Fonts", 0x14), (b"History", 0x22),
    (b"Cache", 0x20), (b"Local AppData", 0x1c), (b"NetHood", 0x13), (b"Personal", 0x05), (b"PrintHood", 0x1b), (b"Programs", 0x02),
    (b"Recent", 0x08), (b"SendTo", 0x09), (b"Start Menu", 0x0b), (b"Startup", 0x07), (b"Templates", 0x15), (b"My Pictures", 0x27),
];
const COMMON_FOLDERS: [(&[u8], u32); 8] = [
    (b"Common AppData", 0x23), (b"Common Desktop", 0x19), (b"Common Documents", 0x2e), (b"Common Favorites", 0x1f),
    (b"Common Programs", 0x17), (b"Common Start Menu", 0x16), (b"Common Startup", 0x18), (b"Common Templates", 0x2d),
];

/// A key name that is Explorer's (User) Shell Folders, or one above it.
fn shell_folders_key(sub: &[u8]) -> bool {
    let l: alloc::vec::Vec<u8> = sub.iter().map(|c| c.to_ascii_lowercase()).collect();
    l.ends_with(b"shell folders") || l.ends_with(b"shell folders\\")
}

fn write_shell_folders() {
    static DONE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    if DONE.swap(true, core::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let mut hmod = 0u32;
    let mut f = 0usize;
    let mut fail = [0u8; 16];
    if unsafe { os2::DosLoadModule(fail.as_mut_ptr(), 16, b"W32SHELL\0".as_ptr(), &mut hmod) } != 0
        || unsafe { os2::DosQueryProcAddr(hmod, 0, b"SHGetFolderPathA\0".as_ptr(), &mut f) } != 0
    {
        return;
    }
    let get = unsafe { core::mem::transmute::<usize, unsafe extern "stdcall" fn(usize, u32, usize, u32, *mut u8) -> u32>(f) };
    // Once for all processes since the system started, if they have the same
    // directories: a hundred calls, which took a minute of the time the
    // helpers of a browser need to start.
    let mut stamp = alloc::format!("{:x}", boot_id()).into_bytes();
    for csidl in [0x1a, 0x1c, 0x05, 0x23] {
        let mut buf = [0u8; 260];
        unsafe { get(0, csidl, 0, 0, buf.as_mut_ptr()) };
        stamp.push(b';');
        stamp.extend(buf.iter().take_while(|&&c| c != 0));
    }
    let mut own = EXPLORER.to_vec();
    own.extend_from_slice(b"Rs2 Folders\0");
    let mut k = 0u32;
    unsafe {
        if r_RegCreateKeyExA(HKEY_CURRENT_USER, own.as_ptr() as usize, 0, 0, 0, 0xf003f, 0, &mut k as *mut u32 as usize, 0) != err::SUCCESS {
            return;
        }
        let (mut old, mut n) = ([0u8; 1100], 1100u32);
        if r_RegQueryValueExA(k, b"\0".as_ptr() as usize, 0, 0, old.as_mut_ptr() as usize, &mut n as *mut u32 as usize) == err::SUCCESS && old[..n as usize] == stamp[..] {
            r_RegCloseKey(k);
            return;
        }
    }
    // The directories first (finding them may write too), then the values
    // as one transaction: a commit for each took most of the time.
    use alloc::vec::Vec;
    let dirs = |list: &[(&[u8], u32)]| -> Vec<(Vec<u8>, Vec<u8>)> {
        let mut v = Vec::new();
        for &(value, csidl) in list {
            let mut buf = [0u8; 260];
            if unsafe { get(0, csidl, 0, 0, buf.as_mut_ptr()) } == 0 {
                let n = buf.iter().position(|&c| c == 0).unwrap_or(259);
                buf[259] = 0;
                v.push(([value, b"\0"].concat(), buf[..=n].to_vec()));
            }
        }
        v
    };
    let all = [(HKEY_CURRENT_USER, dirs(&USER_FOLDERS)), (HKEY_LOCAL_MACHINE, dirs(&COMMON_FOLDERS))];
    unsafe { r_Rs2RegBatch(1) };
    for (root, list) in &all {
        for key in [&b"Shell Folders\0"[..], b"User Shell Folders\0"] {
            let name = [&EXPLORER[..], key].concat();
            let mut k = 0u32;
            unsafe {
                if r_RegCreateKeyExA(*root, name.as_ptr() as usize, 0, 0, 0, 0xf003f, 0, &mut k as *mut u32 as usize, 0) != err::SUCCESS {
                    continue;
                }
                for (value, dir) in list {
                    r_RegSetValueExA(k, value.as_ptr() as usize, 0, 1, dir.as_ptr() as usize, dir.len() as u32);
                }
                r_RegCloseKey(k);
            }
        }
    }
    unsafe {
        r_RegSetValueExA(k, b"\0".as_ptr() as usize, 0, 3, stamp.as_ptr() as usize, stamp.len() as u32);
        r_Rs2RegBatch(0);
        r_RegCloseKey(k);
    }
}

// ---- The system's environment ----
//
// Windows keeps the environment of all users in HKLM\...\Session
// Manager\Environment; installers read its Path and add to it (Oracle's
// refuses to go on without one). rs2 writes the values from the process'
// environment the first time a process opens the key, those not there.

const ENVIRONMENT: &[u8] = b"SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Environment";

unsafe extern "stdcall" {
    #[link_name = "W32KERN.GetComputerNameA"]
    fn GetComputerNameA(buf: *mut u8, size: *mut u32) -> i32;
    #[link_name = "W32KERN.GetEnvironmentVariableA"]
    fn GetEnvironmentVariableA(name: *const u8, buf: *mut u8, size: u32) -> u32;
}

fn environment_key(sub: &[u8]) -> bool {
    let tail = b"\\session manager\\environment";
    let s = sub.strip_suffix(b"\\").unwrap_or(sub);
    s.len() > tail.len() && s[s.len() - tail.len()..].eq_ignore_ascii_case(tail)
}

fn write_environment() {
    static DONE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    if DONE.swap(true, core::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let mut k = 0u32;
    let name = [ENVIRONMENT, b"\0"].concat();
    if unsafe { r_RegCreateKeyExA(HKEY_LOCAL_MACHINE, name.as_ptr() as usize, 0, 0, 0, 0xf003f, 0, &mut k as *mut u32 as usize, 0) } != err::SUCCESS {
        return;
    }
    // (value, its variable's value if there is none)
    let list: [(&[u8], &[u8]); 8] = [
        (b"Path\0", b""), (b"ComSpec\0", b""), (b"TEMP\0", b""), (b"TMP\0", b""), (b"windir\0", b""),
        (b"OS\0", b"Windows_NT"), (b"PATHEXT\0", b".COM;.EXE;.BAT;.CMD"), (b"PROCESSOR_ARCHITECTURE\0", b"x86"),
    ];
    for (value, default) in list {
        if unsafe { r_RegQueryValueExA(k, value.as_ptr() as usize, 0, 0, 0, 0) } == err::SUCCESS {
            continue;
        }
        let mut buf = alloc::vec![0u8; 8192];
        let n = unsafe { GetEnvironmentVariableA(value.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) } as usize;
        let mut v = if n == 0 || n >= buf.len() { default.to_vec() } else { buf[..n].to_vec() };
        if v.is_empty() {
            continue;
        }
        v.push(0);
        // REG_EXPAND_SZ
        unsafe { r_RegSetValueExA(k, value.as_ptr() as usize, 0, 2, v.as_ptr() as usize, v.len() as u32) };
    }
    unsafe { r_RegCloseKey(k) };
}

// ---- The Windows Runtime's version ----

/// Which level of the "universal" programming interfaces Windows has:
/// Chromium's user agent tells it to pages that ask. 10.0 is Windows 10 of
/// 2020 and later (what W32KERN's version.rs tells it).
fn write_contracts() {
    static DONE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    if DONE.swap(true, core::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let name = b"SOFTWARE\\Microsoft\\WindowsRuntime\\WellKnownContracts\0";
    let mut k = 0u32;
    if unsafe { r_RegCreateKeyExA(HKEY_LOCAL_MACHINE, name.as_ptr() as usize, 0, 0, 0, 0xf003f, 0, &mut k as *mut u32 as usize, 0) } != err::SUCCESS {
        return;
    }
    for (value, v) in [(&b"Windows.Foundation.UniversalApiContract\0"[..], 0xa_0000u32), (b"Windows.Foundation.FoundationContract\0", 0x4_0000)] {
        unsafe { r_RegSetValueExA(k, value.as_ptr() as usize, 0, 4, &v as *const u32 as usize, 4) };
    }
    unsafe { r_RegCloseKey(k) };
}

/// When the system's first process started, in seconds since 1970.
fn boot_id() -> u32 {
    unsafe extern "stdcall" {
        #[link_name = "W32KERN.OpenProcess"]
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> usize;
        #[link_name = "W32KERN.GetProcessTimes"]
        fn GetProcessTimes(h: usize, start: *mut u64, end: *mut u64, kernel: *mut u64, user: *mut u64) -> i32;
        #[link_name = "W32KERN.CloseHandle"]
        fn CloseHandle(h: usize) -> i32;
    }
    let mut t = [0u64; 4];
    unsafe {
        let h = OpenProcess(0x1000, 0, 1);
        GetProcessTimes(h, &mut t[0], &mut t[1], &mut t[2], &mut t[3]);
        CloseHandle(h);
    }
    (t[0] / 10_000_000).saturating_sub(11_644_473_600) as u32
}

/// BootId, which every start of Windows raises: boost::interprocess tells
/// its shared memory's files of before the last start by it. Here: when the
/// system's first process started, in seconds since 1970.
fn write_boot_id() {
    static DONE: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
    if DONE.swap(true, core::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let id = boot_id();
    let name = b"SYSTEM\\CurrentControlSet\\Control\\Session Manager\\Memory Management\\PrefetchParameters\0";
    let mut k = 0u32;
    unsafe {
        if r_RegCreateKeyExA(HKEY_LOCAL_MACHINE, name.as_ptr() as usize, 0, 0, 0, 0xf003f, 0, &mut k as *mut u32 as usize, 0) == err::SUCCESS {
            r_RegSetValueExA(k, b"BootId\0".as_ptr() as usize, 0, 4, &id as *const u32 as usize, 4);
            r_RegCloseKey(k);
        }
    }
}

fn before_open(sub: &[u8]) {
    let ends = |tail: &[u8]| sub.len() > tail.len() && sub[sub.len() - tail.len()..].eq_ignore_ascii_case(tail);
    if ends(b"\\PrefetchParameters") {
        write_boot_id();
    }
    let tail = b"\\WellKnownContracts";
    if sub.len() > tail.len() && sub[sub.len() - tail.len()..].eq_ignore_ascii_case(tail) {
        write_contracts();
    }
    if shell_folders_key(sub) {
        write_shell_folders();
    }
    if environment_key(sub) {
        write_environment();
    }
}

fn before_open_w(sub: usize) {
    if sub != 0 {
        let w = unsafe { wstr(sub as *const u16) };
        let a: alloc::vec::Vec<u8> = w.iter().map(|&c| if c < 0x80 { c as u8 } else { b'?' }).collect();
        before_open(&a);
    }
}

fn before_open_a(sub: usize) {
    if sub != 0 {
        before_open(unsafe { cstr(sub as *const u8) });
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegOpenKeyExA(a0: u32, a1: usize, a2: u32, a3: u32, a4: usize) -> u32 {
    before_open_a(a1);
    let r = unsafe { key_out(r_RegOpenKeyExA(a0, a1, a2, a3, a4), a4) };
    let h = if r == 0 && a4 != 0 { unsafe { *(a4 as *const u32) } } else { 0 };
    log("open", a0, &alloc::format!("{} -> {h:#x}", name_a(a1)), r);
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegOpenKeyA(a0: u32, a1: usize, a2: usize) -> u32 {
    before_open_a(a1);
    unsafe { key_out(r_RegOpenKeyA(a0, a1, a2), a2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegCreateKeyExA(a0: u32, a1: usize, a2: u32, a3: usize, a4: u32, a5: u32, a6: usize, a7: usize, a8: usize) -> u32 {
    before_open_a(a1);
    unsafe { key_out(r_RegCreateKeyExA(a0, a1, a2, a3, a4, a5, a6, a7, a8), a7) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegCreateKeyA(a0: u32, a1: usize, a2: usize) -> u32 {
    unsafe { key_out(r_RegCreateKeyA(a0, a1, a2), a2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegCloseKey(a0: u32) -> u32 {
    unsafe { r_RegCloseKey(a0) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegFlushKey(a0: u32) -> u32 {
    unsafe { r_RegFlushKey(a0) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegDeleteKeyA(a0: u32, a1: usize) -> u32 {
    unsafe { r_RegDeleteKeyA(a0, a1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegDeleteValueA(a0: u32, a1: usize) -> u32 {
    unsafe { r_RegDeleteValueA(a0, a1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegEnumKeyExA(a0: u32, a1: u32, a2: usize, a3: usize, a4: usize, a5: usize, a6: usize, a7: usize) -> u32 {
    unsafe { r_RegEnumKeyExA(a0, a1, a2, a3, a4, a5, a6, a7) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegEnumKeyA(a0: u32, a1: u32, a2: usize, a3: u32) -> u32 {
    unsafe { r_RegEnumKeyA(a0, a1, a2, a3) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegEnumValueA(a0: u32, a1: u32, a2: usize, a3: usize, a4: usize, a5: usize, a6: usize, a7: usize) -> u32 {
    unsafe { r_RegEnumValueA(a0, a1, a2, a3, a4, a5, a6, a7) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegQueryValueExA(a0: u32, a1: usize, a2: usize, a3: usize, a4: usize, a5: usize) -> u32 {
    if let Some(r) = unsafe { picture::<u8>(a0, a1, a3, a4, a5) } {
        return r;
    }
    let r = unsafe { r_RegQueryValueExA(a0, a1, a2, a3, a4, a5) };
    log("query", a0, &name_a(a1), r);
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegQueryValueA(a0: u32, a1: usize, a2: usize, a3: usize) -> u32 {
    unsafe { r_RegQueryValueA(a0, a1, a2, a3) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegSetValueExA(a0: u32, a1: usize, a2: u32, a3: u32, a4: usize, a5: u32) -> u32 {
    unsafe { r_RegSetValueExA(a0, a1, a2, a3, a4, a5) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegSetValueA(a0: u32, a1: usize, a2: u32, a3: usize, a4: u32) -> u32 {
    unsafe { r_RegSetValueA(a0, a1, a2, a3, a4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegQueryInfoKeyA(a0: u32, a1: usize, a2: usize, a3: usize, a4: usize, a5: usize, a6: usize, a7: usize, a8: usize, a9: usize, a10: usize, a11: usize) -> u32 {
    unsafe { r_RegQueryInfoKeyA(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegOpenKeyExW(a0: u32, a1: usize, a2: u32, a3: u32, a4: usize) -> u32 {
    before_open_w(a1);
    let r = unsafe { key_out(r_RegOpenKeyExW(a0, a1, a2, a3, a4), a4) };
    let h = if r == 0 && a4 != 0 { unsafe { *(a4 as *const u32) } } else { 0 };
    log("open", a0, &alloc::format!("{} -> {h:#x}", name_w(a1)), r);
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegOpenKeyW(a0: u32, a1: usize, a2: usize) -> u32 {
    before_open_w(a1);
    unsafe { key_out(r_RegOpenKeyW(a0, a1, a2), a2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegCreateKeyExW(a0: u32, a1: usize, a2: u32, a3: usize, a4: u32, a5: u32, a6: usize, a7: usize, a8: usize) -> u32 {
    before_open_w(a1);
    unsafe { key_out(r_RegCreateKeyExW(a0, a1, a2, a3, a4, a5, a6, a7, a8), a7) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegCreateKeyW(a0: u32, a1: usize, a2: usize) -> u32 {
    unsafe { key_out(r_RegCreateKeyW(a0, a1, a2), a2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegDeleteKeyW(a0: u32, a1: usize) -> u32 {
    unsafe { r_RegDeleteKeyW(a0, a1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegDeleteValueW(a0: u32, a1: usize) -> u32 {
    unsafe { r_RegDeleteValueW(a0, a1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegEnumKeyExW(a0: u32, a1: u32, a2: usize, a3: usize, a4: usize, a5: usize, a6: usize, a7: usize) -> u32 {
    unsafe { r_RegEnumKeyExW(a0, a1, a2, a3, a4, a5, a6, a7) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegEnumKeyW(a0: u32, a1: u32, a2: usize, a3: u32) -> u32 {
    unsafe { r_RegEnumKeyW(a0, a1, a2, a3) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegEnumValueW(a0: u32, a1: u32, a2: usize, a3: usize, a4: usize, a5: usize, a6: usize, a7: usize) -> u32 {
    unsafe { r_RegEnumValueW(a0, a1, a2, a3, a4, a5, a6, a7) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegQueryValueExW(a0: u32, a1: usize, a2: usize, a3: usize, a4: usize, a5: usize) -> u32 {
    if let Some(r) = unsafe { picture::<u16>(a0, a1, a3, a4, a5) } {
        return r;
    }
    let r = unsafe { r_RegQueryValueExW(a0, a1, a2, a3, a4, a5) };
    log("query", a0, &name_w(a1), r);
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegQueryValueW(a0: u32, a1: usize, a2: usize, a3: usize) -> u32 {
    unsafe { r_RegQueryValueW(a0, a1, a2, a3) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegSetValueExW(a0: u32, a1: usize, a2: u32, a3: u32, a4: usize, a5: u32) -> u32 {
    unsafe { r_RegSetValueExW(a0, a1, a2, a3, a4, a5) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegSetValueW(a0: u32, a1: usize, a2: u32, a3: usize, a4: u32) -> u32 {
    unsafe { r_RegSetValueW(a0, a1, a2, a3, a4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegQueryInfoKeyW(a0: u32, a1: usize, a2: usize, a3: usize, a4: usize, a5: usize, a6: usize, a7: usize, a8: usize, a9: usize, a10: usize, a11: usize) -> u32 {
    unsafe { r_RegQueryInfoKeyW(a0, a1, a2, a3, a4, a5, a6, a7, a8, a9, a10, a11) }
}

// ---- Hive files: rs2's registry is one store with no hive files to
// load, save or replace; Windows refuses these without
// SeBackupPrivilege/SeRestorePrivilege, so they fail as it does then
// (ERROR_PRIVILEGE_NOT_HELD) ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegLoadKeyA(_key: u32, _sub: usize, _file: usize) -> u32 {
    1314
}

/// RegLoadAppKey(file, out, sam, options, reserved): a hive of the
/// program's own. Its keys are kept in the registry, below HKCU by the
/// file's name, and the file is made empty if there is none.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegLoadAppKeyW(file: *const u16, out: *mut usize, sam: u32, _options: u32, _reserved: u32) -> u32 {
    unsafe extern "stdcall" {
        #[link_name = "W32KERN.CreateFileW"]
        fn CreateFileW(name: *const u16, access: u32, share: u32, sa: usize, how: u32, attrs: u32, template: u32) -> u32;
        #[link_name = "W32KERN.CloseHandle"]
        fn CloseHandle(h: u32) -> i32;
    }
    if file.is_null() || out.is_null() {
        return err::INVALID_PARAMETER;
    }
    // GENERIC_READ, all sharing, OPEN_ALWAYS.
    let h = unsafe { CreateFileW(file, 0x8000_0000, 7, 0, 4, 0x80, 0) };
    if h == u32::MAX {
        return 3; // ERROR_PATH_NOT_FOUND
    }
    unsafe { CloseHandle(h) };
    let mut key: alloc::vec::Vec<u16> = "Software\\rs2\\AppHives\\".encode_utf16().collect();
    key.extend(unsafe { wstr(file) }.iter().map(|&c| if c == b'\\' as u16 { b'/' as u16 } else { c }));
    key.push(0);
    unsafe { RegCreateKeyExW(HKEY_CURRENT_USER, key.as_ptr() as usize, 0, 0, 0, sam, 0, out as usize, 0) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegLoadAppKeyA(file: *const u8, out: *mut usize, sam: u32, options: u32, reserved: u32) -> u32 {
    if file.is_null() {
        return err::INVALID_PARAMETER;
    }
    let mut w: alloc::vec::Vec<u16> = crate::to_wide(unsafe { cstr(file) });
    w.push(0);
    unsafe { RegLoadAppKeyW(w.as_ptr(), out, sam, options, reserved) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegLoadKeyW(_key: u32, _sub: usize, _file: usize) -> u32 {
    1314
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegUnLoadKeyA(_key: u32, _sub: usize) -> u32 {
    1314
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegUnLoadKeyW(_key: u32, _sub: usize) -> u32 {
    1314
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegSaveKeyA(_key: u32, _file: usize, _sa: usize) -> u32 {
    1314
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegSaveKeyW(_key: u32, _file: usize, _sa: usize) -> u32 {
    1314
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegRestoreKeyA(_key: u32, _file: usize, _flags: u32) -> u32 {
    1314
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegRestoreKeyW(_key: u32, _file: usize, _flags: u32) -> u32 {
    1314
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegReplaceKeyA(_key: u32, _sub: usize, _new: usize, _old: usize) -> u32 {
    1314
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegReplaceKeyW(_key: u32, _sub: usize, _new: usize, _old: usize) -> u32 {
    1314
}

/// RegQueryMultipleValues: each VALENT's (name, length, pointer, type)
/// filled from RegQueryValueEx, the data one after another in `buf`;
/// ERROR_MORE_DATA with the size needed when it does not fit.
unsafe fn query_multiple(key: u32, list: *mut usize, n: u32, buf: *mut u8, total: *mut u32, wide: bool) -> u32 {
    if total.is_null() || (list.is_null() && n != 0) {
        return 87;
    }
    let q = |name: usize, ty: *mut u32, data: *mut u8, size: *mut u32| unsafe {
        if wide {
            RegQueryValueExW(key, name, 0, ty as usize, data as usize, size as usize)
        } else {
            RegQueryValueExA(key, name, 0, ty as usize, data as usize, size as usize)
        }
    };
    // The sizes first.
    let mut need = 0u32;
    for i in 0..n as usize {
        let e = unsafe { list.add(i * 4) };
        let mut size = 0u32;
        let mut ty = 0u32;
        let r = q(unsafe { *e }, &mut ty, core::ptr::null_mut(), &mut size);
        if r != 0 {
            return r;
        }
        need += size;
    }
    let room = unsafe { *total };
    unsafe { *total = need };
    if buf.is_null() || room < need {
        return 234; // ERROR_MORE_DATA
    }
    let mut at = 0u32;
    for i in 0..n as usize {
        let e = unsafe { list.add(i * 4) };
        let mut size = need - at;
        let mut ty = 0u32;
        let r = q(unsafe { *e }, &mut ty, unsafe { buf.add(at as usize) }, &mut size);
        if r != 0 {
            return r;
        }
        unsafe {
            *e.add(1) = size as usize;
            *e.add(2) = buf.add(at as usize) as usize;
            *e.add(3) = ty as usize;
        }
        at += size;
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegQueryMultipleValuesA(key: u32, list: *mut usize, n: u32, buf: *mut u8, total: *mut u32) -> u32 {
    unsafe { query_multiple(key, list, n, buf, total, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegQueryMultipleValuesW(key: u32, list: *mut usize, n: u32, buf: *mut u8, total: *mut u32) -> u32 {
    unsafe { query_multiple(key, list, n, buf, total, true) }
}
