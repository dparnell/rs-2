//! What Windows does when a user logs on, done when a program asks to
//! restart Windows or log off (ExitWindowsEx in W32USER calls
//! Rs2RunLogon): rs2 has no Windows logon of its own, so a setup that
//! leaves work for "after the restart" gets it done then.
//!
//! In Windows' order: HKLM's RunOnce commands, each waited for (IE 5's
//! setup leaves "iernonce.dll,RunOnceExProcess" there, which registers the
//! hundred DLLs it lists under RunOnceEx; Outlook Express's among them);
//! then HKCU's RunOnce; then Active Setup's per-user steps, the StubPath
//! of each installed component whose version this user has not had yet
//! (HKCU's Installed Components keeps the versions done). A RunOnce value
//! is deleted before its command runs, or after it with a "!" before its
//! name; one starting "*" runs in safe mode too, which makes no difference
//! here. HKLM's Run commands are left alone: those start with every logon,
//! which rs2 has none of.

use alloc::vec::Vec;

use crate::reg::{RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegEnumKeyExW, RegEnumValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW};

unsafe extern "stdcall" {
    #[link_name = "W32KERN.CreateProcessW"]
    fn CreateProcessW(app: usize, cmd: usize, pa: usize, ta: usize, inherit: i32, flags: u32, env: usize, dir: usize, si: usize, pi: usize) -> i32;
    #[link_name = "W32KERN.WaitForSingleObject"]
    fn WaitForSingleObject(h: u32, ms: u32) -> u32;
    #[link_name = "W32KERN.CloseHandle"]
    fn CloseHandle(h: u32) -> i32;
    #[link_name = "W32KERN.ExpandEnvironmentStringsW"]
    fn ExpandEnvironmentStringsW(src: *const u16, dst: *mut u16, n: u32) -> u32;
}

const HKCU: u32 = 0x8000_0001;
const HKLM: u32 = 0x8000_0002;
const KEY_ALL_ACCESS: u32 = 0xf003f;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_DWORD: u32 = 4;
/// How long one command is waited for: setups that never end (or wait
/// for a window nobody answers) must not hold up the rest for good.
const WAIT_MS: u32 = 10 * 60 * 1000;

const RUN_ONCE: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\RunOnce";
const ACTIVE_SETUP: &str = "Software\\Microsoft\\Active Setup\\Installed Components";

fn wz(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn z(w: &[u16]) -> Vec<u16> {
    let mut v = w.to_vec();
    v.push(0);
    v
}

fn log(s: &[u16]) {
    let mut line = b"logon: ".to_vec();
    line.extend(alloc::string::String::from_utf16_lossy(s).bytes());
    crate::trace(&line);
}

fn open(root: u32, path: &[u16]) -> Option<u32> {
    let p = z(path);
    let mut k = 0usize;
    (unsafe { RegOpenKeyExW(root, p.as_ptr() as usize, 0, KEY_ALL_ACCESS, &raw mut k as usize) } == 0).then_some(k as u32)
}

/// A string value (REG_SZ or REG_EXPAND_SZ, as written) or a DWORD's
/// number as text.
fn query(k: u32, name: &str) -> Option<(u32, Vec<u16>)> {
    let n = wz(name);
    let mut buf = [0u16; 1024];
    let mut size = (buf.len() * 2) as u32;
    let mut ty = 0u32;
    if unsafe { RegQueryValueExW(k, (n.as_ptr() as u32) as usize, 0, (&mut ty as *mut u32 as u32) as usize, (buf.as_mut_ptr() as u32) as usize, (&mut size as *mut u32 as u32) as usize) } != 0 {
        return None;
    }
    if ty == REG_DWORD {
        return Some((ty, alloc::format!("{}", buf[0] as u32 | (buf[1] as u32) << 16).encode_utf16().collect()));
    }
    let len = (size as usize / 2).min(buf.len());
    let s = &buf[..len];
    let end = s.iter().position(|&c| c == 0).unwrap_or(len);
    Some((ty, s[..end].to_vec()))
}

/// Run a command line, its environment strings expanded; wait for it
/// when asked to.
fn run(cmd: &[u16], wait: bool) -> bool {
    let src = z(cmd);
    let mut line = [0u16; 2048];
    let n = unsafe { ExpandEnvironmentStringsW(src.as_ptr(), line.as_mut_ptr(), line.len() as u32) } as usize;
    if n == 0 || n > line.len() {
        return false;
    }
    log(&line[..n - 1]);
    // STARTUPINFO, PROCESS_INFORMATION.
    let mut si = [0usize; if size_of::<usize>() == 8 { 13 } else { 17 }];
    si[0] = size_of_val(&si);
    let mut pi = [0usize; 4];
    if unsafe { CreateProcessW(0, (line.as_mut_ptr() as u32) as usize, 0, 0, 0, 0, 0, 0, si.as_ptr() as usize, pi.as_mut_ptr() as usize) } == 0 {
        return false;
    }
    unsafe {
        if wait {
            WaitForSingleObject(pi[0] as u32, WAIT_MS);
        }
        CloseHandle(pi[0] as u32);
        CloseHandle(pi[1] as u32);
    }
    true
}

/// One RunOnce key's commands, in its values' order.
fn run_once(root: u32, wait: bool) -> u32 {
    let path: Vec<u16> = RUN_ONCE.encode_utf16().collect();
    let Some(k) = open(root, &path) else { return 0 };
    // Read them all first: each is deleted as it goes.
    let mut cmds: Vec<(Vec<u16>, Vec<u16>)> = Vec::new();
    for i in 0.. {
        let mut name = [0u16; 260];
        let mut nn = name.len() as u32;
        let mut data = [0u16; 1024];
        let mut dn = (data.len() * 2) as u32;
        let mut ty = 0u32;
        if unsafe { RegEnumValueW(k, i, (name.as_mut_ptr() as u32) as usize, (&mut nn as *mut u32 as u32) as usize, 0, (&mut ty as *mut u32 as u32) as usize, (data.as_mut_ptr() as u32) as usize, (&mut dn as *mut u32 as u32) as usize) } != 0 {
            break;
        }
        if ty != REG_SZ && ty != REG_EXPAND_SZ {
            continue;
        }
        let d = &data[..(dn as usize / 2).min(data.len())];
        let end = d.iter().position(|&c| c == 0).unwrap_or(d.len());
        cmds.push((name[..nn as usize].to_vec(), d[..end].to_vec()));
    }
    let mut ran = 0;
    for (name, cmd) in cmds {
        let after = name.first() == Some(&(b'!' as u16));
        let n = z(&name);
        if !after {
            unsafe { RegDeleteValueW(k, (n.as_ptr() as u32) as usize) };
        }
        if !cmd.is_empty() && run(&cmd, wait) {
            ran += 1;
        }
        if after {
            unsafe { RegDeleteValueW(k, (n.as_ptr() as u32) as usize) };
        }
    }
    unsafe { RegCloseKey(k) };
    ran
}

/// "5,00,2314,1300" as numbers, to compare.
fn version(v: &[u16]) -> Vec<u32> {
    alloc::string::String::from_utf16_lossy(v).split([',', '.']).map(|p| p.trim().parse().unwrap_or(0)).collect()
}

/// Active Setup: each installed component's per-user step this user has
/// not had at its version.
fn active_setup() -> u32 {
    let base: Vec<u16> = ACTIVE_SETUP.encode_utf16().collect();
    let Some(lm) = open(HKLM, &base) else { return 0 };
    let mut ran = 0;
    for i in 0.. {
        let mut name = [0u16; 260];
        let mut nn = name.len() as u32;
        if unsafe { RegEnumKeyExW(lm, i, (name.as_mut_ptr() as u32) as usize, (&mut nn as *mut u32 as u32) as usize, 0, 0, 0, 0) } != 0 {
            break;
        }
        let guid = name[..nn as usize].to_vec();
        let mut path = base.clone();
        path.push(b'\\' as u16);
        path.extend(&guid);
        let Some(k) = open(HKLM, &path) else { continue };
        let installed = query(k, "IsInstalled").is_none_or(|(_, v)| v != [b'0' as u16]);
        let stub = query(k, "StubPath").map(|(_, v)| v).unwrap_or_default();
        let ver = query(k, "Version").map(|(_, v)| v).unwrap_or_default();
        let locale = query(k, "Locale").map(|(_, v)| v);
        unsafe { RegCloseKey(k) };
        if !installed || stub.is_empty() {
            continue;
        }
        let done = open(HKCU, &path).map(|u| {
            let v = query(u, "Version").map(|(_, v)| v);
            unsafe { RegCloseKey(u) };
            v
        });
        if let Some(Some(v)) = &done {
            if version(v) >= version(&ver) {
                continue;
            }
        }
        // Marked done first, as Windows does: a step that fails is not
        // run again at every logon.
        let p = z(&path);
        let mut u = 0usize;
        if unsafe { RegCreateKeyExW(HKCU, (p.as_ptr() as u32) as usize, 0, 0, 0, KEY_ALL_ACCESS, 0, &raw mut u as usize, 0) } == 0 {
            let u = u as u32;
            let set = |name: &str, v: &[u16]| {
                let n = wz(name);
                let d = z(v);
                unsafe { RegSetValueExW(u, (n.as_ptr() as u32) as usize, 0, REG_SZ, (d.as_ptr() as u32) as usize, (d.len() * 2) as u32) };
            };
            set("Version", &ver);
            if let Some(l) = &locale {
                set("Locale", l);
            }
            unsafe { RegCloseKey(u) };
        }
        if run(&stub, true) {
            ran += 1;
        }
    }
    unsafe { RegCloseKey(lm) };
    ran
}

/// Rs2RunLogon: what a logon runs (see above); the number of commands
/// started.
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2RunLogon() -> u32 {
    crate::trace(b"logon: running what a restart leaves for the next logon");
    let n = run_once(HKLM, true) + run_once(HKCU, true) + active_setup();
    crate::trace(alloc::format!("logon: {n} command(s) run").as_bytes());
    n
}
