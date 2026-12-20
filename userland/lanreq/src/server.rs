//! The server's side as NET.EXE, NETAPI and the Workplace Shell see it:
//! the files of shares, accounts and saved connections
//! (`smbsrv::config`), and the running SMBSRV.EXE through its pipe.
//!
//! The pipe takes one line of tab-separated words and answers with a
//! line `0` or an error number, then lines of tab-separated words:
//!
//! - `STATUS`: name=value lines.
//! - `SHARES`: name, resource, type (0 disk, 1 print), most uses (empty:
//!   any), uses, remark.
//! - `SHARE` with those but the uses; `CHANGE` name, most uses, remark; `UNSHARE` name.
//! - `SESSIONS`: computer, user, opens, connections, seconds active,
//!   seconds idle, address, dialect. `KILL` computer.
//! - `FILES`: number, path, user, mode (1 read, 2 write), locks,
//!   computer. `CLOSE` number.
//! - `STOP`.

use alloc::string::{String, ToString};
use alloc::vec::Vec;

use smbsrv::config::*;

pub const PIPE: &[u8] = b"\\PIPE\\SMBSRV\0";

// ---- Files ----

fn dir() -> String {
    alloc::format!("{}:\\IBMLAN", super::boot_drive())
}

fn load(name: &str) -> File {
    let d = utils::files::read_file(&alloc::format!("{}\\{name}", dir())).unwrap_or_default();
    File::parse(&d.iter().map(|&b| b as char).collect::<String>())
}

/// Written beside the old file first: the server may read at any time.
fn save(name: &str, f: &File, about: &str) -> Result<(), u32> {
    let path = alloc::format!("{}\\{name}", dir());
    // 8.3: FAT volumes too.
    let new = path.replace(".INI", ".NEW");
    let t: Vec<u8> = f.text(about).chars().map(|c| c as u32 as u8).collect();
    utils::files::make_dirs(&path[..path.rfind('\\').unwrap_or(0)]);
    utils::files::write_file(&new, &t)?;
    let (n, p) = (super::cstr(&new), super::cstr(&path));
    unsafe {
        os2::DosDelete(p.as_ptr());
        match os2::DosMove(n.as_ptr(), p.as_ptr()) {
            0 => Ok(()),
            e => Err(e),
        }
    }
}

pub fn shares_file() -> Shares {
    Shares(load("LSSHARE.INI"))
}
pub fn save_shares(s: &Shares) -> Result<(), u32> {
    save("LSSHARE.INI", &s.0, "The shares of this computer (docs/LAN.md). NET SHARE and the Shared Resources\r\n; and Network Connections notebook keep them.")
}
pub fn uses_file() -> Uses {
    Uses(load("LSUSE.INI"))
}
pub fn save_uses(u: &Uses) -> Result<(), u32> {
    save("LSUSE.INI", &u.0, "The saved network connections (docs/LAN.md).")
}
pub fn accounts_file() -> String {
    alloc::format!("{}\\ACCOUNTS\\ACCOUNTS.INI", dir())
}
pub fn accounts() -> Accounts {
    Accounts(load("ACCOUNTS\\ACCOUNTS.INI"))
}
pub fn save_accounts(a: &Accounts) -> Result<(), u32> {
    save("ACCOUNTS\\ACCOUNTS.INI", &a.0, "Users, groups and permissions of the LAN server (docs/LAN.md).\r\n; Keep this file to yourself: a password's hash is as good as the password.")
}

// ---- The running server ----

/// Ask the server; the rows of its answer.
pub fn ask(words: &[&str]) -> Result<Vec<Vec<String>>, u32> {
    let mut q: Vec<u8> = Vec::new();
    for (i, w) in words.iter().enumerate() {
        if i > 0 {
            q.push(b'\t');
        }
        q.extend(w.chars().map(|c| c as u32 as u8).filter(|&c| c >= b' '));
    }
    let mut buf = alloc::vec![0u8; 60_000];
    let mut n = 0;
    // Between two callers the pipe is not there to connect to.
    for i in 0.. {
        match unsafe { os2::DosCallNPipe(PIPE.as_ptr(), q.as_ptr(), q.len() as u32, buf.as_mut_ptr(), buf.len() as u32, &mut n, 5000) } {
            0 => break,
            2 | 3 => return Err(super::NERR_SERVER_NOT_STARTED),
            _ if i == 100 => return Err(super::NERR_SERVER_NOT_STARTED),
            _ => unsafe { os2::DosSleep(20) },
        };
    }
    let t: String = buf[..n as usize].iter().map(|&b| b as char).collect();
    let (code, rest) = t.split_once('\n').unwrap_or((&t, ""));
    match code.trim().parse() {
        Ok(0) => Ok(rest.lines().map(|l| l.split('\t').map(String::from).collect()).collect()),
        Ok(e) => Err(e),
        Err(_) => Err(super::NERR_SERVER_NOT_STARTED),
    }
}

/// The server runs.
pub fn running() -> bool {
    ask(&["STATUS"]).is_ok()
}

/// A name=value of STATUS.
pub fn status() -> Vec<(String, String)> {
    ask(&["STATUS"]).unwrap_or_default().iter().filter_map(|r| r.first()?.split_once('=').map(|(a, b)| (a.to_string(), b.to_string()))).collect()
}

/// Start SMBSRV.EXE detached and wait until it answers.
pub fn start() -> Result<(), u32> {
    if running() {
        return Err(super::NERR_SERVICE_INSTALLED);
    }
    let path = alloc::format!("{}:\\OS2\\SMBSRV.EXE", super::boot_drive());
    let p = super::cstr(&path);
    let mut args = super::cstr(&path);
    args.extend_from_slice(b"\0\0");
    let mut res = os2::ResultCodes { code_terminate: 0, code_result: 0 };
    let mut bad = [0u8; 64];
    // EXEC_BACKGROUND: detached.
    let rc = unsafe { os2::DosExecPgm(bad.as_mut_ptr(), 64, 4, args.as_ptr(), core::ptr::null(), &mut res, p.as_ptr()) };
    if rc != 0 {
        return Err(rc);
    }
    for _ in 0..100 {
        if running() {
            return Ok(());
        }
        unsafe { os2::DosSleep(100) };
    }
    Err(super::NERR_SERVER_NOT_STARTED)
}

pub fn stop() -> Result<(), u32> {
    ask(&["STOP"])?;
    for _ in 0..50 {
        unsafe { os2::DosSleep(100) };
        if !running() {
            return Ok(());
        }
    }
    Ok(())
}

/// Share it now (the server runs).
pub fn share(s: &ShareDef) -> Result<(), u32> {
    ask(&["SHARE", &s.name, &s.resource, if s.printer { "1" } else { "0" }, &s.max_uses.map_or(String::new(), |n| n.to_string()), &s.remark]).map(|_| ())
}

pub fn unshare(name: &str) -> Result<(), u32> {
    ask(&["UNSHARE", name]).map(|_| ())
}

/// A share that is on, and its uses now.
pub fn active() -> Result<Vec<(ShareDef, u32)>, u32> {
    Ok(ask(&["SHARES"])?
        .into_iter()
        .filter(|r| r.len() >= 6)
        .map(|r| (ShareDef { name: r[0].clone(), resource: r[1].clone(), printer: r[2] == "1", max_uses: r[3].parse().ok(), remark: r[5].clone(), auto: false }, r[4].parse().unwrap_or(0)))
        .collect())
}

pub struct SessionInfo {
    pub computer: String,
    pub user: String,
    pub opens: u32,
    pub conns: u32,
    pub active: u32,
    pub idle: u32,
    pub address: String,
    pub dialect: String,
}

pub fn sessions() -> Result<Vec<SessionInfo>, u32> {
    Ok(ask(&["SESSIONS"])?
        .into_iter()
        .filter(|r| r.len() >= 8)
        .map(|r| {
            let n = |i: usize| r[i].parse().unwrap_or(0);
            SessionInfo { computer: r[0].clone(), user: r[1].clone(), opens: n(2), conns: n(3), active: n(4), idle: n(5), address: r[6].clone(), dialect: r[7].clone() }
        })
        .collect())
}

pub struct FileInfo {
    pub id: u32,
    pub path: String,
    pub user: String,
    pub mode: u32,
    pub locks: u32,
    pub computer: String,
}

pub fn files() -> Result<Vec<FileInfo>, u32> {
    Ok(ask(&["FILES"])?
        .into_iter()
        .filter(|r| r.len() >= 6)
        .map(|r| {
            let n = |i: usize| r[i].parse().unwrap_or(0);
            FileInfo { id: n(0), path: r[1].clone(), user: r[2].clone(), mode: n(3), locks: n(4), computer: r[5].clone() }
        })
        .collect())
}

// ---- Saved connections ----

/// Make the saved connections marked for it (at logon). `password` asks
/// for the password of one that wants its own (None: leave it out). What
/// failed, with the error.
pub fn reconnect(mut password: impl FnMut(&Saved) -> Option<String>) -> Vec<(Saved, u32)> {
    let now = super::uses().unwrap_or_default();
    let mut bad = Vec::new();
    for s in uses_file().all().into_iter().filter(|s| s.auto) {
        if now.iter().any(|u| u.local.trim_end_matches(':').eq_ignore_ascii_case(s.local.trim_end_matches(':'))) {
            continue;
        }
        let pw = if s.prompt {
            match password(&s) {
                Some(p) => Some(p),
                None => continue,
            }
        } else {
            None
        };
        if let Err(e) = connect(&s, pw.as_deref()) {
            bad.push((s, e));
        }
    }
    bad
}

/// Make one saved connection.
pub fn connect(s: &Saved, password: Option<&str>) -> Result<(), u32> {
    super::use_add(s.local.trim_end_matches(':'), &s.remote, password, if s.user.is_empty() || password.is_none() { None } else { Some(&s.user) })
}

// ---- Changes that NET and the notebook make ----

/// What access a disk share's or queue's permissions are kept under.
pub fn access_name(s: &ShareDef) -> String {
    if s.printer { alloc::format!("\\PRINT\\{}", s.resource) } else { s.resource.clone() }
}

/// `c:\data\` as `C:\DATA`, `c:` as `C:\`; a queue's name as it is.
pub fn resource(r: &str) -> (String, bool) {
    let b = r.as_bytes();
    if b.len() >= 2 && b[1] == b':' || r.contains('\\') {
        let f = if b.len() == 2 { String::from(r) } else { utils::files::full_path(r) };
        let t = f.trim_end_matches('\\');
        (if t.len() == 2 { alloc::format!("{t}\\") } else { t.to_string() }.to_ascii_uppercase(), false)
    } else {
        (r.to_ascii_uppercase(), true)
    }
}

/// Share something: now if the server runs, and whenever it starts if
/// `keep`.
pub fn add(s: &ShareDef, keep: bool) -> Result<(), u32> {
    let up = running();
    if up {
        share(s)?;
    } else if !keep {
        return Err(super::NERR_SERVER_NOT_STARTED);
    } else if shares_file().get(&s.name).is_some() {
        return Err(2118);
    }
    if keep {
        let mut f = shares_file();
        f.set(&ShareDef { auto: true, ..s.clone() });
        save_shares(&f)?;
    }
    Ok(())
}

/// Stop sharing, for good.
pub fn remove(name: &str) -> Result<(), u32> {
    let now = unshare(name).is_ok();
    let mut f = shares_file();
    if f.remove(name) {
        save_shares(&f)?;
    } else if !now {
        return Err(super::NERR_NET_NAME_NOT_FOUND);
    }
    Ok(())
}

/// Every share: those on now (with their uses) and the saved ones that
/// are not (None).
pub fn all() -> Vec<(ShareDef, Option<u32>)> {
    let saved = shares_file();
    let on = active().unwrap_or_default();
    let mut v: Vec<(ShareDef, Option<u32>)> = on.into_iter().map(|(d, n)| (ShareDef { auto: saved.get(&d.name).is_some_and(|s| s.auto), ..d }, Some(n))).collect();
    for s in saved.all() {
        if !v.iter().any(|x| x.0.name.eq_ignore_ascii_case(&s.name)) {
            v.push((s, None));
        }
    }
    v.sort_by(|a, b| a.0.name.cmp(&b.0.name));
    v
}

/// Change a share's remark or most users.
pub fn change(s: &ShareDef) -> Result<(), u32> {
    let up = active().unwrap_or_default().iter().any(|x| x.0.name.eq_ignore_ascii_case(&s.name));
    if up {
        ask(&["CHANGE", &s.name, &s.max_uses.map_or(String::new(), |n| n.to_string()), &s.remark])?;
    }
    let mut f = shares_file();
    if s.auto || f.get(&s.name).is_some() {
        f.set(s);
        save_shares(&f)?;
    }
    Ok(())
}
