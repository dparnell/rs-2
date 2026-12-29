//! The service control manager. Services are what Windows keeps of them,
//! keys of `HKLM\System\CurrentControlSet\Services` (Type, Start,
//! ErrorControl, ImagePath, DisplayName, Group, DependOnService,
//! ObjectName): CreateService writes one, OpenService finds it,
//! QueryServiceConfig and ChangeServiceConfig read and change it,
//! DeleteService removes it, EnumServicesStatus lists the Win32 ones.
//!
//! StartService runs the service's program with `RS2_SERVICE=<name>` in
//! its environment. There StartServiceCtrlDispatcher runs the service's
//! ServiceMain on a thread of its own and returns when the service says
//! it has stopped; without that variable it fails with
//! ERROR_FAILED_SERVICE_CONTROLLER_CONNECT, as for a program started from
//! a command line. A service's status (SetServiceStatus) and the
//! controls asked of it (ControlService) go between the two processes as
//! values of its key (Rs2State, Rs2Accept, Rs2Exit, Rs2Pid, Rs2Control);
//! a service whose process has ended is stopped. (IntraWeb's stand-alone
//! servers ask the manager at their start; IE 5's Task Scheduler,
//! MSTask, creates and starts its service.)

use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::{Global, PTR, at, fail, from_wide, to_wide, wstr, FALSE, TRUE};

/// The handle of the service control manager.
const MANAGER: u32 = 0x5c4d_0004;
/// A service handle: this plus 4 × its slot.
const SERVICE: u32 = 0x5c4d_1000;
/// The handle RegisterServiceCtrlHandler gives.
const STATUS: u32 = 0x5c4d_2000;

const HKLM: u32 = 0x8000_0002;
const KEY_ALL_ACCESS: u32 = 0xf003f;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_DWORD: u32 = 4;
const REG_MULTI_SZ: u32 = 7;
const NO_CHANGE: u32 = 0xffff_ffff;

const ERROR_INVALID_HANDLE: u32 = 6;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
const ERROR_MORE_DATA: u32 = 234;
const ERROR_SERVICE_ALREADY_RUNNING: u32 = 1056;
const ERROR_SERVICE_DISABLED: u32 = 1058;
const ERROR_SERVICE_DOES_NOT_EXIST: u32 = 1060;
const ERROR_SERVICE_NOT_ACTIVE: u32 = 1062;
const ERROR_FAILED_SERVICE_CONTROLLER_CONNECT: u32 = 1063;
const ERROR_SERVICE_EXISTS: u32 = 1073;

// SERVICE_* states and controls
const STOPPED: u32 = 1;
const START_PENDING: u32 = 2;
const STOP_PENDING: u32 = 3;
const CONTROL_STOP: u32 = 1;
const CONTROL_INTERROGATE: u32 = 4;
const SERVICE_DISABLED: u32 = 4;
const SERVICE_WIN32: u32 = 0x30;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.CreateProcessW"]
    fn CreateProcessW(app: usize, cmd: usize, pa: usize, ta: usize, inherit: i32, flags: u32, env: usize, dir: usize, si: usize, pi: usize) -> i32;
    #[link_name = "W32KERN.CloseHandle"]
    fn CloseHandle(h: u32) -> i32;
    #[link_name = "W32KERN.OpenProcess"]
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> u32;
    #[link_name = "W32KERN.GetExitCodeProcess"]
    fn GetExitCodeProcess(h: u32, code: *mut u32) -> i32;
    #[link_name = "W32KERN.GetCurrentProcessId"]
    fn GetCurrentProcessId() -> u32;
    #[link_name = "W32KERN.GetEnvironmentVariableW"]
    fn GetEnvironmentVariableW(name: *const u16, buf: *mut u16, n: u32) -> u32;
    #[link_name = "W32KERN.SetEnvironmentVariableW"]
    fn SetEnvironmentVariableW(name: *const u16, value: *const u16) -> i32;
    #[link_name = "W32KERN.ExpandEnvironmentStringsW"]
    fn ExpandEnvironmentStringsW(src: *const u16, dst: *mut u16, n: u32) -> u32;
    #[link_name = "W32KERN.CreateThread"]
    fn CreateThread(sa: usize, stack: usize, start: usize, param: usize, flags: u32, id: *mut u32) -> u32;
    #[link_name = "W32KERN.Sleep"]
    fn Sleep(ms: u32);
}

fn wz(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn z(w: &[u16]) -> Vec<u16> {
    let mut v = w.to_vec();
    v.push(0);
    v
}

// ---- The registry ----

/// The service's key, opened (or created).
fn key(name: &[u16], create: bool) -> Option<u32> {
    if name.is_empty() || name.contains(&(b'\\' as u16)) {
        return None;
    }
    let mut path: Vec<u16> = "System\\CurrentControlSet\\Services\\".encode_utf16().collect();
    path.extend_from_slice(name);
    path.push(0);
    let mut k = 0usize;
    let r = unsafe {
        if create {
            let mut disp = 0u32;
            crate::reg::RegCreateKeyExW(HKLM, path.as_ptr() as usize, 0, 0, 0, KEY_ALL_ACCESS, 0, &mut k as *mut usize as usize, &mut disp as *mut u32 as usize)
        } else {
            crate::reg::RegOpenKeyExW(HKLM, path.as_ptr() as usize, 0, KEY_ALL_ACCESS, &mut k as *mut usize as usize)
        }
    };
    (r == 0).then_some(k as u32)
}

fn close(k: u32) {
    unsafe { crate::reg::RegCloseKey(k) };
}

fn get(k: u32, name: &str) -> Option<(u32, Vec<u8>)> {
    let n = wz(name);
    let mut ty = 0u32;
    let mut size = 0u32;
    if unsafe { crate::reg::RegQueryValueExW(k, n.as_ptr() as usize, 0, &mut ty as *mut u32 as usize, 0, &mut size as *mut u32 as usize) } != 0 {
        return None;
    }
    let mut v = alloc::vec![0u8; size as usize];
    if unsafe { crate::reg::RegQueryValueExW(k, n.as_ptr() as usize, 0, &mut ty as *mut u32 as usize, v.as_mut_ptr() as usize, &mut size as *mut u32 as usize) } != 0 {
        return None;
    }
    v.truncate(size as usize);
    Some((ty, v))
}

fn get_dword(k: u32, name: &str) -> Option<u32> {
    get(k, name).and_then(|(_, v)| v.get(..4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])))
}

/// A string value (a REG_MULTI_SZ whole, its NULs kept but the last).
fn get_str(k: u32, name: &str) -> Vec<u16> {
    let Some((_, v)) = get(k, name) else { return Vec::new() };
    let mut w: Vec<u16> = v.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    while w.last() == Some(&0) {
        w.pop();
    }
    w
}

fn set(k: u32, name: &str, ty: u32, data: &[u8]) {
    let n = wz(name);
    unsafe { crate::reg::RegSetValueExW(k, n.as_ptr() as usize, 0, ty, data.as_ptr() as usize, data.len() as u32) };
}

fn set_dword(k: u32, name: &str, v: u32) {
    set(k, name, REG_DWORD, &v.to_le_bytes());
}

fn set_str(k: u32, name: &str, ty: u32, s: &[u16]) {
    let mut b: Vec<u8> = s.iter().flat_map(|c| c.to_le_bytes()).collect();
    b.extend_from_slice(&[0, 0]);
    if ty == REG_MULTI_SZ {
        b.extend_from_slice(&[0, 0]);
    }
    set(k, name, ty, &b);
}

/// A double-NUL-terminated list's characters (its inner NULs kept).
unsafe fn multi(p: *const u16) -> Vec<u16> {
    let mut v = Vec::new();
    if p.is_null() {
        return v;
    }
    let mut i = 0;
    loop {
        let c = unsafe { *p.add(i) };
        if c == 0 && (i == 0 || unsafe { *p.add(i - 1) } == 0) {
            break;
        }
        v.push(c);
        i += 1;
    }
    while v.last() == Some(&0) {
        v.pop();
    }
    v
}

// ---- Handles ----

static SLOTS: Global<Vec<Option<Vec<u16>>>> = Global::new(Vec::new());

fn new_handle(name: &[u16]) -> u32 {
    SLOTS.with(|s| {
        let i = match s.iter().position(|x| x.is_none()) {
            Some(i) => i,
            None => {
                s.push(None);
                s.len() - 1
            }
        };
        s[i] = Some(name.to_vec());
        SERVICE + 4 * i as u32
    })
}

/// The service a handle is of.
fn service(h: u32) -> Option<Vec<u16>> {
    if h < SERVICE || h >= STATUS || (h - SERVICE) % 4 != 0 {
        return None;
    }
    SLOTS.with(|s| s.get(((h - SERVICE) / 4) as usize).cloned().flatten())
}

fn alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    // PROCESS_QUERY_INFORMATION
    let h = unsafe { OpenProcess(0x400, 0, pid) };
    if h == 0 {
        return false;
    }
    let mut code = 0u32;
    let ok = unsafe { GetExitCodeProcess(h, &mut code) } != 0 && code == 259; // STILL_ACTIVE
    unsafe { CloseHandle(h) };
    ok
}

/// SERVICE_STATUS: type, state, controls accepted, Win32 exit code,
/// service exit code, check point, wait hint.
fn status_of(k: u32) -> [u32; 7] {
    let ty = get_dword(k, "Type").unwrap_or(0x10);
    let pid = get_dword(k, "Rs2Pid").unwrap_or(0);
    let state = get_dword(k, "Rs2State").unwrap_or(STOPPED);
    if state == STOPPED || !alive(pid) {
        let exit = if state == STOPPED { get_dword(k, "Rs2Exit").unwrap_or(0) } else { 0 };
        return [ty, STOPPED, 0, exit, 0, 0, 0];
    }
    [ty, state, get_dword(k, "Rs2Accept").unwrap_or(0), 0, 0, 0, 0]
}

// ---- The manager ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn OpenSCManagerA(_machine: usize, _db: usize, _access: u32) -> usize {
    crate::set_error(0);
    crate::handle(MANAGER)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OpenSCManagerW(_machine: usize, _db: usize, _access: u32) -> usize {
    crate::set_error(0);
    crate::handle(MANAGER)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CloseServiceHandle(h: u32) -> i32 {
    if h == MANAGER {
        return TRUE;
    }
    if service(h).is_some() {
        SLOTS.with(|s| s[((h - SERVICE) / 4) as usize] = None);
        return TRUE;
    }
    fail(ERROR_INVALID_HANDLE, FALSE)
}

fn open(manager: u32, name: &[u16]) -> u32 {
    if manager != MANAGER {
        return fail(ERROR_INVALID_HANDLE, 0);
    }
    match key(name, false) {
        Some(k) => {
            close(k);
            crate::set_error(0);
            new_handle(name)
        }
        None => fail(ERROR_SERVICE_DOES_NOT_EXIST, 0),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OpenServiceA(manager: u32, name: *const u8, _access: u32) -> usize {
    crate::handle(open(manager, &to_wide(unsafe { crate::cstr(name) })))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OpenServiceW(manager: u32, name: *const u16, _access: u32) -> usize {
    crate::handle(open(manager, unsafe { wstr(name) }))
}

/// A service's configuration, as CreateService and ChangeServiceConfig
/// take it (None: leave it).
struct Config {
    ty: u32,
    start: u32,
    error: u32,
    path: Option<Vec<u16>>,
    group: Option<Vec<u16>>,
    deps: Option<Vec<u16>>,
    user: Option<Vec<u16>>,
    display: Option<Vec<u16>>,
}

fn write_config(k: u32, c: &Config) {
    for (name, v) in [("Type", c.ty), ("Start", c.start), ("ErrorControl", c.error)] {
        if v != NO_CHANGE {
            set_dword(k, name, v);
        }
    }
    if let Some(p) = &c.path {
        set_str(k, "ImagePath", REG_EXPAND_SZ, p);
    }
    if let Some(g) = &c.group {
        set_str(k, "Group", REG_SZ, g);
    }
    if let Some(d) = &c.deps {
        set_str(k, "DependOnService", REG_MULTI_SZ, d);
    }
    if let Some(u) = &c.user {
        set_str(k, "ObjectName", REG_SZ, u);
    }
    if let Some(d) = &c.display {
        set_str(k, "DisplayName", REG_SZ, d);
    }
}

fn create(manager: u32, name: &[u16], mut c: Config) -> u32 {
    if manager != MANAGER {
        return fail(ERROR_INVALID_HANDLE, 0);
    }
    if name.is_empty() || c.path.as_ref().is_none_or(|p| p.is_empty()) {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    if let Some(k) = key(name, false) {
        close(k);
        return fail(ERROR_SERVICE_EXISTS, 0);
    }
    let Some(k) = key(name, true) else { return fail(ERROR_INVALID_PARAMETER, 0) };
    if c.display.as_ref().is_none_or(|d| d.is_empty()) {
        c.display = Some(name.to_vec());
    }
    if c.user.is_none() && c.ty & SERVICE_WIN32 != 0 {
        c.user = Some("LocalSystem".encode_utf16().collect());
    }
    write_config(k, &c);
    close(k);
    crate::set_error(0);
    new_handle(name)
}

fn opt_a(p: *const u8) -> Option<Vec<u16>> {
    (!p.is_null()).then(|| to_wide(unsafe { crate::cstr(p) }))
}

fn opt_w(p: *const u16) -> Option<Vec<u16>> {
    (!p.is_null()).then(|| unsafe { wstr(p) }.to_vec())
}

/// A narrow double-NUL-terminated list, widened.
fn multi_a(p: *const u8) -> Option<Vec<u16>> {
    if p.is_null() {
        return None;
    }
    let mut out = Vec::new();
    let mut q = p;
    loop {
        let s = unsafe { crate::cstr(q) };
        if s.is_empty() {
            break;
        }
        if !out.is_empty() {
            out.push(0);
        }
        out.extend(to_wide(s));
        q = unsafe { q.add(s.len() + 1) };
    }
    Some(out)
}

#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "stdcall" fn CreateServiceA(manager: u32, name: *const u8, display: *const u8, _access: u32, ty: u32, start: u32, error: u32, path: *const u8, group: *const u8, tag: *mut u32, deps: *const u8, user: *const u8, _password: *const u8) -> usize {
    if !tag.is_null() {
        unsafe { *tag = 0 };
    }
    let c = Config { ty, start, error, path: opt_a(path), group: opt_a(group), deps: multi_a(deps), user: opt_a(user), display: opt_a(display) };
    crate::handle(create(manager, &to_wide(unsafe { crate::cstr(name) }), c))
}

#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "stdcall" fn CreateServiceW(manager: u32, name: *const u16, display: *const u16, _access: u32, ty: u32, start: u32, error: u32, path: *const u16, group: *const u16, tag: *mut u32, deps: *const u16, user: *const u16, _password: *const u16) -> usize {
    if !tag.is_null() {
        unsafe { *tag = 0 };
    }
    let c = Config { ty, start, error, path: opt_w(path), group: opt_w(group), deps: (!deps.is_null()).then(|| unsafe { multi(deps) }), user: opt_w(user), display: opt_w(display) };
    crate::handle(create(manager, unsafe { wstr(name) }, c))
}

fn change(h: u32, c: Config) -> i32 {
    let Some(name) = service(h) else { return fail(ERROR_INVALID_HANDLE, FALSE) };
    let Some(k) = key(&name, false) else { return fail(ERROR_SERVICE_DOES_NOT_EXIST, FALSE) };
    write_config(k, &c);
    close(k);
    crate::set_error(0);
    TRUE
}

#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "stdcall" fn ChangeServiceConfigA(h: u32, ty: u32, start: u32, error: u32, path: *const u8, group: *const u8, tag: *mut u32, deps: *const u8, user: *const u8, _password: *const u8, display: *const u8) -> i32 {
    if !tag.is_null() {
        unsafe { *tag = 0 };
    }
    change(h, Config { ty, start, error, path: opt_a(path), group: opt_a(group), deps: multi_a(deps), user: opt_a(user), display: opt_a(display) })
}

#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "stdcall" fn ChangeServiceConfigW(h: u32, ty: u32, start: u32, error: u32, path: *const u16, group: *const u16, tag: *mut u32, deps: *const u16, user: *const u16, _password: *const u16, display: *const u16) -> i32 {
    if !tag.is_null() {
        unsafe { *tag = 0 };
    }
    change(h, Config { ty, start, error, path: opt_w(path), group: opt_w(group), deps: (!deps.is_null()).then(|| unsafe { multi(deps) }), user: opt_w(user), display: opt_w(display) })
}

/// Strings laid out after a fixed part, narrowed for the A forms; their
/// addresses go in `ptrs`.
fn pack(fixed: usize, strings: &[Vec<u16>], multi_last: &[bool], wide: bool, buf: *mut u8, size: u32, needed: *mut u32, ptrs: &mut [usize]) -> Result<(), ()> {
    let enc: Vec<Vec<u8>> = strings
        .iter()
        .zip(multi_last)
        .map(|(s, &m)| {
            let mut b: Vec<u8> = if wide { s.iter().flat_map(|c| c.to_le_bytes()).collect() } else { from_wide(s) };
            let unit = if wide { 2 } else { 1 };
            b.extend(core::iter::repeat_n(0u8, unit * if m { 2 } else { 1 }));
            b
        })
        .collect();
    let need = fixed + enc.iter().map(|b| (b.len() + 1) & !1).sum::<usize>();
    if !needed.is_null() {
        unsafe { *needed = need as u32 };
    }
    if buf.is_null() || (size as usize) < need {
        return Err(());
    }
    let mut end = fixed;
    for (i, b) in enc.iter().enumerate() {
        unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), buf.add(end), b.len()) };
        ptrs[i] = buf as usize + end;
        end += (b.len() + 1) & !1;
    }
    Ok(())
}

/// QUERY_SERVICE_CONFIG: type, start, error control, path, group, tag,
/// dependencies, account, display name.
unsafe fn query_config(h: u32, buf: *mut u32, size: u32, needed: *mut u32, wide: bool) -> i32 {
    let Some(name) = service(h) else { return fail(ERROR_INVALID_HANDLE, FALSE) };
    let Some(k) = key(&name, false) else { return fail(ERROR_SERVICE_DOES_NOT_EXIST, FALSE) };
    let strings = [get_str(k, "ImagePath"), get_str(k, "Group"), get_str(k, "DependOnService"), get_str(k, "ObjectName"), get_str(k, "DisplayName")];
    let nums = [get_dword(k, "Type").unwrap_or(0x10), get_dword(k, "Start").unwrap_or(3), get_dword(k, "ErrorControl").unwrap_or(1)];
    close(k);
    let mut ptrs = [0usize; 5];
    if pack(at(36, 64), &strings, &[false, false, true, false, false], wide, buf as *mut u8, size, needed, &mut ptrs).is_err() {
        return fail(ERROR_INSUFFICIENT_BUFFER, FALSE);
    }
    unsafe {
        core::ptr::copy_nonoverlapping(nums.as_ptr(), buf, 3);
        let p = (buf as *mut u8).add(at(12, 16)) as *mut usize;
        for (i, v) in [ptrs[0], ptrs[1], 0, ptrs[2], ptrs[3], ptrs[4]].into_iter().enumerate() {
            p.add(i).write_unaligned(v);
        }
    }
    crate::set_error(0);
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn QueryServiceConfigA(h: u32, config: *mut u32, size: u32, needed: *mut u32) -> i32 {
    unsafe { query_config(h, config, size, needed, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn QueryServiceConfigW(h: u32, config: *mut u32, size: u32, needed: *mut u32) -> i32 {
    unsafe { query_config(h, config, size, needed, true) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeleteService(h: u32) -> i32 {
    let Some(name) = service(h) else { return fail(ERROR_INVALID_HANDLE, FALSE) };
    let mut path: Vec<u16> = "System\\CurrentControlSet\\Services\\".encode_utf16().collect();
    path.extend_from_slice(&name);
    path.push(0);
    if unsafe { crate::reg::RegDeleteKeyW(HKLM, path.as_ptr() as usize) } != 0 {
        return fail(ERROR_SERVICE_DOES_NOT_EXIST, FALSE);
    }
    crate::set_error(0);
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn QueryServiceStatus(h: u32, status: *mut u32) -> i32 {
    let Some(name) = service(h) else { return fail(ERROR_INVALID_HANDLE, FALSE) };
    if status.is_null() {
        return fail(ERROR_INVALID_PARAMETER, FALSE);
    }
    let Some(k) = key(&name, false) else { return fail(ERROR_SERVICE_DOES_NOT_EXIST, FALSE) };
    let s = status_of(k);
    close(k);
    unsafe { core::ptr::copy_nonoverlapping(s.as_ptr(), status, 7) };
    crate::set_error(0);
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn QueryServiceStatusEx(h: u32, level: u32, buf: *mut u32, size: u32, needed: *mut u32) -> i32 {
    // SC_STATUS_PROCESS_INFO: SERVICE_STATUS, process id, flags.
    if level != 0 {
        return fail(124, FALSE); // ERROR_INVALID_LEVEL
    }
    if !needed.is_null() {
        unsafe { *needed = 36 };
    }
    if buf.is_null() || size < 36 {
        return fail(ERROR_INSUFFICIENT_BUFFER, FALSE);
    }
    if unsafe { QueryServiceStatus(h, buf) } == FALSE {
        return FALSE;
    }
    let name = service(h).unwrap_or_default();
    let pid = key(&name, false).map_or(0, |k| {
        let p = get_dword(k, "Rs2Pid").unwrap_or(0);
        close(k);
        p
    });
    unsafe {
        *buf.add(7) = if *buf.add(1) == STOPPED { 0 } else { pid };
        *buf.add(8) = 0;
    }
    TRUE
}

/// StartService: the service's program, run with RS2_SERVICE set.
fn start(h: u32) -> i32 {
    let Some(name) = service(h) else { return fail(ERROR_INVALID_HANDLE, FALSE) };
    let Some(k) = key(&name, false) else { return fail(ERROR_SERVICE_DOES_NOT_EXIST, FALSE) };
    let r = (|| {
        if status_of(k)[1] != STOPPED {
            return fail(ERROR_SERVICE_ALREADY_RUNNING, FALSE);
        }
        if get_dword(k, "Start") == Some(SERVICE_DISABLED) {
            return fail(ERROR_SERVICE_DISABLED, FALSE);
        }
        let path = z(&get_str(k, "ImagePath"));
        let mut cmd = alloc::vec![0u16; 1024];
        let n = unsafe { ExpandEnvironmentStringsW(path.as_ptr(), cmd.as_mut_ptr(), cmd.len() as u32) } as usize;
        if n == 0 || n > cmd.len() {
            return fail(ERROR_INVALID_PARAMETER, FALSE);
        }
        set_dword(k, "Rs2State", START_PENDING);
        set_dword(k, "Rs2Control", 0);
        let var = wz("RS2_SERVICE");
        let val = z(&name);
        // STARTUPINFO (its size first); PROCESS_INFORMATION: two handles,
        // the process's and the thread's number.
        let mut si = [0usize; at(68, 104) / PTR];
        si[0] = at(68, 104);
        let mut pi = [0usize; 4];
        unsafe { SetEnvironmentVariableW(var.as_ptr(), val.as_ptr()) };
        let ok = unsafe { CreateProcessW(0, cmd.as_mut_ptr() as usize, 0, 0, 0, 0, 0, 0, si.as_ptr() as usize, pi.as_mut_ptr() as usize) };
        unsafe { SetEnvironmentVariableW(var.as_ptr(), core::ptr::null()) };
        if ok == 0 {
            set_dword(k, "Rs2State", STOPPED);
            return FALSE;
        }
        set_dword(k, "Rs2Pid", unsafe { *(pi.as_ptr().add(2) as *const u32) });
        unsafe {
            CloseHandle(pi[0] as u32);
            CloseHandle(pi[1] as u32);
        }
        crate::set_error(0);
        TRUE
    })();
    close(k);
    r
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn StartServiceA(h: u32, _n: u32, _args: usize) -> i32 {
    start(h)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn StartServiceW(h: u32, _n: u32, _args: usize) -> i32 {
    start(h)
}

/// ControlService: the control left for the service's dispatcher.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ControlService(h: u32, control: u32, status: *mut u32) -> i32 {
    let Some(name) = service(h) else { return fail(ERROR_INVALID_HANDLE, FALSE) };
    let Some(k) = key(&name, false) else { return fail(ERROR_SERVICE_DOES_NOT_EXIST, FALSE) };
    let mut s = status_of(k);
    if s[1] == STOPPED {
        close(k);
        return fail(ERROR_SERVICE_NOT_ACTIVE, FALSE);
    }
    if control != CONTROL_INTERROGATE {
        set_dword(k, "Rs2Control", control);
        if control == CONTROL_STOP {
            s[1] = STOP_PENDING;
        }
    }
    close(k);
    if !status.is_null() {
        unsafe { core::ptr::copy_nonoverlapping(s.as_ptr(), status, 7) };
    }
    crate::set_error(0);
    TRUE
}

/// ENUM_SERVICE_STATUS: name, display name, SERVICE_STATUS.
unsafe fn enum_status(manager: u32, ty: u32, state: u32, buf: *mut u8, size: u32, needed: *mut u32, returned: *mut u32, resume: *mut u32, wide: bool) -> i32 {
    if manager != MANAGER {
        return fail(ERROR_INVALID_HANDLE, FALSE);
    }
    let mut found: Vec<(Vec<u16>, Vec<u16>, [u32; 7])> = Vec::new();
    let path = wz("System\\CurrentControlSet\\Services");
    let mut root = 0usize;
    if unsafe { crate::reg::RegOpenKeyExW(HKLM, path.as_ptr() as usize, 0, KEY_ALL_ACCESS, &mut root as *mut usize as usize) } == 0 {
        let mut i = 0;
        loop {
            let mut n = [0u16; 260];
            let mut len = 260u32;
            if unsafe { crate::reg::RegEnumKeyExW(root as u32, i, n.as_mut_ptr() as usize, &mut len as *mut u32 as usize, 0, 0, 0, 0) } != 0 {
                break;
            }
            i += 1;
            let name = n[..len as usize].to_vec();
            let Some(k) = key(&name, false) else { continue };
            let s = status_of(k);
            let display = get_str(k, "DisplayName");
            let has_image = get(k, "ImagePath").is_some();
            close(k);
            let active = s[1] != STOPPED;
            // SERVICE_ACTIVE 1, SERVICE_INACTIVE 2, SERVICE_STATE_ALL 3.
            if has_image && s[0] & ty != 0 && ((state & 1 != 0 && active) || (state & 2 != 0 && !active)) {
                found.push((name, display, s));
            }
        }
        unsafe { crate::reg::RegCloseKey(root as u32) };
    }
    let start = if resume.is_null() { 0 } else { (unsafe { *resume }) as usize };
    let rest = found.get(start..).unwrap_or(&[]);
    // As many as fit, each ENTRY bytes and its strings at the end.
    const ENTRY: usize = at(36, 48);
    let unit = if wide { 2 } else { 1 };
    let mut fit = 0;
    let mut total = 0usize;
    for (n, d, _) in rest {
        let need = ENTRY + (n.len() + 1 + d.len() + 1) * unit * 3;
        if total + need > size as usize {
            break;
        }
        total += need;
        fit += 1;
    }
    let all: usize = rest.iter().map(|(n, d, _)| ENTRY + (n.len() + 1 + d.len() + 1) * unit * 3).sum();
    let mut tail = size as usize;
    for (j, (n, d, s)) in rest[..fit].iter().enumerate() {
        let mut ptrs = [0usize; 2];
        for (m, text) in [n, d].iter().enumerate() {
            let b: Vec<u8> = if wide { text.iter().flat_map(|c| c.to_le_bytes()).chain([0, 0]).collect() } else { from_wide(text).into_iter().chain([0]).collect() };
            tail = (tail - b.len()) & !1;
            unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), buf.add(tail), b.len()) };
            ptrs[m] = buf as usize + tail;
        }
        let e = unsafe { buf.add(j * ENTRY) } as *mut usize;
        unsafe {
            *e = ptrs[0];
            *e.add(1) = ptrs[1];
            core::ptr::copy_nonoverlapping(s.as_ptr(), e.add(2) as *mut u32, 7);
        }
    }
    unsafe {
        if !returned.is_null() {
            *returned = fit as u32;
        }
        if !needed.is_null() {
            *needed = if fit == rest.len() { 0 } else { (all - total) as u32 };
        }
        if !resume.is_null() {
            *resume = if fit == rest.len() { 0 } else { (start + fit) as u32 };
        }
    }
    if fit < rest.len() {
        return fail(ERROR_MORE_DATA, FALSE);
    }
    crate::set_error(0);
    TRUE
}

#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "stdcall" fn EnumServicesStatusA(manager: u32, ty: u32, state: u32, buf: *mut u8, size: u32, needed: *mut u32, returned: *mut u32, resume: *mut u32) -> i32 {
    unsafe { enum_status(manager, ty, state, buf, size, needed, returned, resume, false) }
}

#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "stdcall" fn EnumServicesStatusW(manager: u32, ty: u32, state: u32, buf: *mut u8, size: u32, needed: *mut u32, returned: *mut u32, resume: *mut u32) -> i32 {
    unsafe { enum_status(manager, ty, state, buf, size, needed, returned, resume, true) }
}

/// No service depends on another here.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn EnumDependentServicesA(h: u32, _state: u32, _buf: usize, _size: u32, needed: *mut u32, returned: *mut u32) -> i32 {
    unsafe { EnumDependentServicesW(h, 0, 0, 0, needed, returned) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn EnumDependentServicesW(h: u32, _state: u32, _buf: usize, _size: u32, needed: *mut u32, returned: *mut u32) -> i32 {
    if service(h).is_none() {
        return fail(ERROR_INVALID_HANDLE, FALSE);
    }
    unsafe {
        if !needed.is_null() {
            *needed = 0;
        }
        if !returned.is_null() {
            *returned = 0;
        }
    }
    crate::set_error(0);
    TRUE
}

/// QUERY_SERVICE_LOCK_STATUS: the database is not locked.
unsafe fn lock_status(manager: u32, status: *mut u32, size: u32, needed: *mut u32) -> i32 {
    if manager != MANAGER {
        return fail(ERROR_INVALID_HANDLE, FALSE);
    }
    // fIsLocked, lpLockOwner (an empty string after the struct), dwLockDuration.
    const SIZE: usize = at(12, 24);
    let need = SIZE as u32 + 4;
    unsafe {
        if !needed.is_null() {
            *needed = need;
        }
        if status.is_null() || size < need {
            return fail(ERROR_INSUFFICIENT_BUFFER, FALSE);
        }
        core::ptr::write_bytes(status as *mut u8, 0, need as usize);
        (status as *mut usize).add(1).write_unaligned(status as usize + SIZE);
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn QueryServiceLockStatusA(manager: u32, status: *mut u32, size: u32, needed: *mut u32) -> i32 {
    unsafe { lock_status(manager, status, size, needed) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn QueryServiceLockStatusW(manager: u32, status: *mut u32, size: u32, needed: *mut u32) -> i32 {
    unsafe { lock_status(manager, status, size, needed) }
}

/// A service's display name (`by_display`: its key name from that).
fn lookup_name(manager: u32, what: &[u16], by_display: bool) -> Result<Vec<u16>, u32> {
    if manager != MANAGER {
        return Err(ERROR_INVALID_HANDLE);
    }
    if !by_display {
        let k = key(what, false).ok_or(ERROR_SERVICE_DOES_NOT_EXIST)?;
        let d = get_str(k, "DisplayName");
        close(k);
        return Ok(if d.is_empty() { what.to_vec() } else { d });
    }
    let path = wz("System\\CurrentControlSet\\Services");
    let mut root = 0usize;
    if unsafe { crate::reg::RegOpenKeyExW(HKLM, path.as_ptr() as usize, 0, KEY_ALL_ACCESS, &mut root as *mut usize as usize) } != 0 {
        return Err(ERROR_SERVICE_DOES_NOT_EXIST);
    }
    let mut i = 0;
    let mut out = Err(ERROR_SERVICE_DOES_NOT_EXIST);
    loop {
        let mut n = [0u16; 260];
        let mut len = 260u32;
        if unsafe { crate::reg::RegEnumKeyExW(root as u32, i, n.as_mut_ptr() as usize, &mut len as *mut u32 as usize, 0, 0, 0, 0) } != 0 {
            break;
        }
        i += 1;
        let name = n[..len as usize].to_vec();
        if let Some(k) = key(&name, false) {
            let d = get_str(k, "DisplayName");
            close(k);
            if from_wide(&d).eq_ignore_ascii_case(&from_wide(what)) {
                out = Ok(name);
                break;
            }
        }
    }
    unsafe { crate::reg::RegCloseKey(root as u32) };
    out
}

/// The name out, as Get*Name give it: the length without the NUL, or the
/// size needed (ERROR_INSUFFICIENT_BUFFER).
unsafe fn name_out<T: Copy + Default>(s: &[T], buf: *mut T, cch: *mut u32) -> i32 {
    if cch.is_null() {
        return fail(ERROR_INVALID_PARAMETER, FALSE);
    }
    if buf.is_null() || unsafe { *cch } as usize <= s.len() {
        unsafe { *cch = s.len() as u32 };
        return fail(ERROR_INSUFFICIENT_BUFFER, FALSE);
    }
    unsafe {
        core::ptr::copy_nonoverlapping(s.as_ptr(), buf, s.len());
        *buf.add(s.len()) = T::default();
        *cch = s.len() as u32;
    }
    crate::set_error(0);
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetServiceKeyNameA(manager: u32, display: *const u8, buf: *mut u8, cch: *mut u32) -> i32 {
    match lookup_name(manager, &to_wide(unsafe { crate::cstr(display) }), true) {
        Ok(n) => unsafe { name_out(&from_wide(&n), buf, cch) },
        Err(e) => fail(e, FALSE),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetServiceKeyNameW(manager: u32, display: *const u16, buf: *mut u16, cch: *mut u32) -> i32 {
    match lookup_name(manager, unsafe { wstr(display) }, true) {
        Ok(n) => unsafe { name_out(&n, buf, cch) },
        Err(e) => fail(e, FALSE),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetServiceDisplayNameA(manager: u32, name: *const u8, buf: *mut u8, cch: *mut u32) -> i32 {
    match lookup_name(manager, &to_wide(unsafe { crate::cstr(name) }), false) {
        Ok(n) => unsafe { name_out(&from_wide(&n), buf, cch) },
        Err(e) => fail(e, FALSE),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetServiceDisplayNameW(manager: u32, name: *const u16, buf: *mut u16, cch: *mut u32) -> i32 {
    match lookup_name(manager, unsafe { wstr(name) }, false) {
        Ok(n) => unsafe { name_out(&n, buf, cch) },
        Err(e) => fail(e, FALSE),
    }
}

// ---- In the service's own process ----

/// The service this process was started as (RS2_SERVICE), its control
/// handler (and whether it is the Ex kind, with its context).
static HANDLER: AtomicUsize = AtomicUsize::new(0);
static HANDLER_EX: AtomicUsize = AtomicUsize::new(0);
static HANDLER_CTX: AtomicUsize = AtomicUsize::new(0);
static MAIN: AtomicUsize = AtomicUsize::new(0);
static NAME: Global<Vec<u16>> = Global::new(Vec::new());

fn own_name() -> Option<Vec<u16>> {
    let var = wz("RS2_SERVICE");
    let mut b = [0u16; 260];
    let n = unsafe { GetEnvironmentVariableW(var.as_ptr(), b.as_mut_ptr(), 260) } as usize;
    (n > 0 && n < 260).then(|| b[..n].to_vec())
}

/// ServiceMain's thread: argv is the service's name alone.
extern "stdcall" fn service_thread(_p: usize) -> u32 {
    let name = NAME.with(|n| z(n));
    let argv = [name.as_ptr() as usize, 0];
    let f: extern "stdcall" fn(u32, *const usize) = unsafe { core::mem::transmute(MAIN.load(Ordering::Relaxed)) };
    f(1, argv.as_ptr());
    0
}

/// StartServiceCtrlDispatcher: the table's first service (this process's
/// own) runs on a thread; controls asked of it are passed to its handler
/// until it reports SERVICE_STOPPED.
fn dispatcher(entry_name: Vec<u16>, main: usize) -> i32 {
    let Some(name) = own_name() else { return fail(ERROR_FAILED_SERVICE_CONTROLLER_CONNECT, FALSE) };
    let _ = entry_name;
    NAME.with(|n| *n = name.clone());
    MAIN.store(main, Ordering::Relaxed);
    let Some(k) = key(&name, false) else { return fail(ERROR_SERVICE_DOES_NOT_EXIST, FALSE) };
    set_dword(k, "Rs2Pid", unsafe { GetCurrentProcessId() });
    let mut id = 0u32;
    if unsafe { CreateThread(0, 0, service_thread as *const () as usize, 0, 0, &mut id) } == 0 {
        close(k);
        return FALSE;
    }
    loop {
        unsafe { Sleep(200) };
        if get_dword(k, "Rs2State") == Some(STOPPED) {
            break;
        }
        let c = get_dword(k, "Rs2Control").unwrap_or(0);
        if c != 0 {
            set_dword(k, "Rs2Control", 0);
            let ex = HANDLER_EX.load(Ordering::Relaxed);
            let h = HANDLER.load(Ordering::Relaxed);
            if ex != 0 {
                let f: extern "stdcall" fn(u32, u32, usize, usize) -> u32 = unsafe { core::mem::transmute(ex) };
                f(c, 0, 0, HANDLER_CTX.load(Ordering::Relaxed));
            } else if h != 0 {
                let f: extern "stdcall" fn(u32) = unsafe { core::mem::transmute(h) };
                f(c);
            }
        }
    }
    close(k);
    crate::set_error(0);
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn StartServiceCtrlDispatcherA(table: *const usize) -> i32 {
    if own_name().is_none() {
        return fail(ERROR_FAILED_SERVICE_CONTROLLER_CONNECT, FALSE);
    }
    if table.is_null() || unsafe { *table } == 0 {
        return fail(ERROR_INVALID_PARAMETER, FALSE);
    }
    unsafe { dispatcher(to_wide(crate::cstr(*table as *const u8)), *table.add(1)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn StartServiceCtrlDispatcherW(table: *const usize) -> i32 {
    if own_name().is_none() {
        return fail(ERROR_FAILED_SERVICE_CONTROLLER_CONNECT, FALSE);
    }
    if table.is_null() || unsafe { *table } == 0 {
        return fail(ERROR_INVALID_PARAMETER, FALSE);
    }
    unsafe { dispatcher(wstr(*table as *const u16).to_vec(), *table.add(1)) }
}

fn register(handler: usize, ex: bool, ctx: usize) -> u32 {
    if own_name().is_none() {
        return fail(ERROR_SERVICE_DOES_NOT_EXIST, 0);
    }
    if ex {
        HANDLER_EX.store(handler, Ordering::Relaxed);
        HANDLER_CTX.store(ctx, Ordering::Relaxed);
    } else {
        HANDLER.store(handler, Ordering::Relaxed);
    }
    crate::set_error(0);
    STATUS
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegisterServiceCtrlHandlerA(_name: usize, handler: usize) -> usize {
    crate::handle(register(handler, false, 0))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegisterServiceCtrlHandlerW(_name: usize, handler: usize) -> usize {
    crate::handle(register(handler, false, 0))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegisterServiceCtrlHandlerExA(_name: usize, handler: usize, ctx: usize) -> usize {
    crate::handle(register(handler, true, ctx))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RegisterServiceCtrlHandlerExW(_name: usize, handler: usize, ctx: usize) -> usize {
    crate::handle(register(handler, true, ctx))
}

/// SetServiceStatus: the state, controls accepted and exit code, for
/// QueryServiceStatus in any process.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetServiceStatus(h: u32, status: *const u32) -> i32 {
    if h != STATUS || status.is_null() {
        return fail(ERROR_INVALID_HANDLE, FALSE);
    }
    let Some(name) = own_name() else { return fail(ERROR_INVALID_HANDLE, FALSE) };
    let Some(k) = key(&name, false) else { return fail(ERROR_SERVICE_DOES_NOT_EXIST, FALSE) };
    let s = unsafe { core::slice::from_raw_parts(status, 7) };
    set_dword(k, "Rs2Accept", s[2]);
    set_dword(k, "Rs2Exit", s[3]);
    set_dword(k, "Rs2State", s[1]);
    close(k);
    crate::set_error(0);
    TRUE
}

/// ChangeServiceConfig2: the description (level 1) kept, the failure
/// actions accepted.
unsafe fn config2(h: u32, level: u32, info: *const usize, wide: bool) -> i32 {
    let Some(name) = service(h) else { return fail(ERROR_INVALID_HANDLE, FALSE) };
    if level == 1 && !info.is_null() && unsafe { *info } != 0 {
        let p = unsafe { *info };
        let mut w = if wide { unsafe { crate::wstr(p as *const u16) }.to_vec() } else { to_wide(unsafe { crate::cstr(p as *const u8) }) };
        w.push(0);
        if let Some(k) = key(&name, true) {
            let b: Vec<u8> = w.iter().flat_map(|c| c.to_le_bytes()).collect();
            set(k, "Description", 1, &b);
            close(k);
        }
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ChangeServiceConfig2W(h: u32, level: u32, info: *const usize) -> i32 {
    unsafe { config2(h, level, info, true) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ChangeServiceConfig2A(h: u32, level: u32, info: *const usize) -> i32 {
    unsafe { config2(h, level, info, false) }
}

/// QueryServiceConfig2: no description, no failure actions.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn QueryServiceConfig2W(h: u32, level: u32, buf: *mut u8, size: u32, needed: *mut u32) -> i32 {
    if service(h).is_none() {
        return fail(ERROR_INVALID_HANDLE, FALSE);
    }
    // SERVICE_FAILURE_ACTIONS, SERVICE_DESCRIPTION
    let n = if level == 2 { at(20, 40) } else { PTR } as u32;
    unsafe { *needed = n };
    if size < n || buf.is_null() {
        return fail(crate::err::INSUFFICIENT_BUFFER, FALSE);
    }
    unsafe { core::ptr::write_bytes(buf, 0, n as usize) };
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn QueryServiceConfig2A(h: u32, level: u32, buf: *mut u8, size: u32, needed: *mut u32) -> i32 {
    unsafe { QueryServiceConfig2W(h, level, buf, size, needed) }
}
