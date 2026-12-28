//! SMBSRV: the LAN server (docs/LAN.md, "The server"). Shares this
//! computer's directories and print queues with SMB 2 and 3 clients:
//! Windows, macOS, Linux and rs2's own requester. `NET START SERVER`
//! starts it detached; NET SHARE, NET USER and the Shared Resources and
//! Network Connections notebook say what it does (`lanreq::server`).
//!
//! The protocol is `crates/smbsrv`'s; this is its [`Host`] over OS/2's
//! file calls, a thread for each client, and the pipe others ask it by.
//!
//! Leases: the kernel watches leased files (Rs2FileWatch) and says when
//! anybody, here or on another machine, changed one. A thread waits for that,
//! notes it for the client and wakes its thread with a datagram, which sends
//! the break: so nobody waits for a client that does not read.
#![no_std]
#![no_main]
extern crate alloc;

use alloc::string::{String, ToString};
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering::*};

use lanreq::{cstr, server};
use netapps::{thread, Sock};
use os2::net::*;
use os2::*;
use smb::status as st;
use smbsrv::config::{Accounts, ShareDef};
use smbsrv::*;
use timezone::Zone;
os2::entry!(main);

unsafe extern "C" {
    #[link_name = "DOSCALLS.382"]
    fn DosSetRelMaxFH(change: *mut i32, now: *mut u32) -> u32;
    #[link_name = "PMSPL.301"]
    fn SplQmOpen(tok: *const u8, n: i32, dop: *const u32) -> u32;
    #[link_name = "PMSPL.302"]
    fn SplQmStartDoc(h: u32, name: *const u8) -> u32;
    #[link_name = "PMSPL.304"]
    fn SplQmWrite(h: u32, n: i32, d: *const u8) -> u32;
    #[link_name = "PMSPL.303"]
    fn SplQmEndDoc(h: u32) -> u32;
    #[link_name = "PMSPL.306"]
    fn SplQmClose(h: u32) -> u32;
    #[link_name = "PMSPL.397"]
    fn SplQueryQueue(comp: *const u8, q: *const u8, level: u32, buf: *mut u8, cb: u32, need: *mut u32) -> u32;
    #[link_name = "RS2API.860"]
    fn Rs2FileWatch(hf: u32, id: u32, client: u32) -> u32;
    #[link_name = "RS2API.861"]
    fn Rs2FileWatchWait(ids: *mut [u32; 2], n: u32, got: *mut u32, ms: u32) -> u32;
}

const MAX_CLIENTS: usize = 64;
/// A client that has not logged on after this long is sent away.
const LOGON_TIME: u32 = 30_000;

// ---- What the threads share ----

/// An open file, as NET FILE shows it.
struct FileRec {
    id: u32,
    path: String,
    mode: u32,
    locks: u32,
    /// NET FILE /CLOSE: its thread is to close it.
    close: bool,
}

struct Client {
    sock: u32,
    addr: [u8; 4],
    computer: String,
    user: String,
    /// The SMB session, 0 before the logon.
    session: u64,
    dialect: u16,
    since: u32,
    last: u32,
    /// The shares connected to.
    conns: Vec<String>,
    files: Vec<FileRec>,
    /// The port its thread is woken at (0: there is none, and no leases).
    wake: u16,
    /// Leases whose files changed.
    changed: Vec<u32>,
}

#[derive(Default)]
struct Stats {
    started: u32,
    refused: u32,
    denied: u32,
    files: u32,
    jobs: u32,
    read: u64,
    written: u64,
}

#[derive(Default)]
struct State {
    shares: Vec<ShareDef>,
    accounts: Accounts,
    accounts_seen: (u32, u32),
    accounts_at: u32,
    clients: Vec<Client>,
    /// Deleted while others still had them open.
    doomed: Vec<String>,
    next_file: u32,
    stats: Stats,
}

struct Shared(AtomicBool, UnsafeCell<Option<State>>);
unsafe impl Sync for Shared {}
static STATE: Shared = Shared(AtomicBool::new(false), UnsafeCell::new(None));
static STOP: AtomicBool = AtomicBool::new(false);
static PORT: AtomicU32 = AtomicU32::new(445);

/// With the state to itself: no file or network calls inside.
fn with<R>(f: impl FnOnce(&mut State) -> R) -> R {
    while STATE.0.compare_exchange(false, true, Acquire, Relaxed).is_err() {
        unsafe { DosSleep(1) };
    }
    let r = f(unsafe { &mut *STATE.1.get() }.get_or_insert_with(State::default));
    STATE.0.store(false, Release);
    r
}

/// Read the accounts again when their file changed (looked at no more
/// than once a second).
fn refresh_accounts() {
    let now = ms();
    let (seen, at) = with(|s| (s.accounts_seen, s.accounts_at));
    if at != 0 && now.wrapping_sub(at) < 1000 {
        return;
    }
    let stamp = utils::files::status(&server::accounts_file()).map_or((0, 0), |f| ((f.fdate_write as u32) << 16 | f.ftime_write as u32, f.cb_file));
    let new = (at == 0 || stamp != seen || now.wrapping_sub(at) > 10_000).then(server::accounts);
    with(|s| {
        if let Some(a) = new {
            s.accounts = a;
        }
        (s.accounts_seen, s.accounts_at) = (stamp, now.max(1));
    });
}

// ---- The host ----

struct Handle {
    path: String,
    /// None: only its directory entry was wanted.
    hf: Option<u32>,
    /// How it was opened (to open it again after a rename).
    mode: u32,
    dir: bool,
    delete: bool,
    rec: u32,
    share: usize,
    print: bool,
}

struct Files {
    sock: u32,
    open: Vec<(u64, Handle)>,
    next: u64,
    zone: Zone,
    /// The shares' folders, by `Handle::share`.
    roots: Vec<String>,
}

fn status(rc: u32) -> u32 {
    match rc {
        2 | 18 => st::OBJECT_NAME_NOT_FOUND,
        3 | 15 => st::OBJECT_PATH_NOT_FOUND,
        4 | 8 | 164 => st::INSUFFICIENT_RESOURCES,
        6 => st::INVALID_HANDLE,
        17 => st::NOT_SAME_DEVICE,
        19 => st::MEDIA_WRITE_PROTECTED,
        21 | 27 | 31 | 107 | 108 => 0xC000_00A3, // DEVICE_NOT_READY
        32 | 26 | 36 => st::SHARING_VIOLATION,
        33 => st::FILE_LOCK_CONFLICT,
        50 | 282 | 283 => st::NOT_SUPPORTED,
        80 | 183 => st::OBJECT_NAME_COLLISION,
        110 => st::OBJECT_NAME_NOT_FOUND,
        112 => st::DISK_FULL,
        123 | 206 => st::OBJECT_NAME_INVALID,
        5 | 65 => st::ACCESS_DENIED,
        _ => st::INVALID_PARAMETER,
    }
}

fn ok(rc: u32) -> Result<()> {
    if rc == 0 { Ok(()) } else { Err(status(rc)) }
}

const DAY: i64 = 86_400;

/// A FAT date and time (local) as a FILETIME; 0 stays 0.
fn filetime(z: &Zone, date: u16, time: u16) -> u64 {
    if date == 0 {
        return 0;
    }
    let (y, m, d) = (1980 + (date >> 9) as i64, (date >> 5 & 15).max(1) as i64, (date & 31).max(1) as i64);
    let secs = timezone::days_from_civil(y, m, d) * DAY + (time >> 11) as i64 * 3600 + (time >> 5 & 63) as i64 * 60 + (time & 31) as i64 * 2;
    smb::FILETIME_1970 + z.to_utc(secs) as u64 * 10_000_000
}

fn fat_time(z: &Zone, t: u64) -> (u16, u16) {
    let local = z.to_local((t.saturating_sub(smb::FILETIME_1970) / 10_000_000) as i64).max(315_532_800);
    let (y, m, d) = timezone::civil_from_days(local / DAY);
    let s = local % DAY;
    (((y - 1980).min(127) << 9 | m << 5 | d) as u16, (s / 3600 << 11 | s % 3600 / 60 << 5 | s % 60 / 2) as u16)
}

/// The same number for the same file.
fn file_id(path: &str) -> u64 {
    path.bytes().fold(0xcbf2_9ce4_8422_2325, |h, b| (h ^ b.to_ascii_uppercase() as u64).wrapping_mul(0x100_0000_01b3)) | 1
}

fn u16_of(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}
fn u32_of(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn u64_of(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

/// FILESTATUS4L, 36 bytes: three dates, sizes, attributes, the EAs' size.
fn info_of(z: &Zone, path: &str, b: &[u8]) -> Info {
    let t = |o: usize| filetime(z, u16_of(b, o), u16_of(b, o + 2));
    let written = t(8);
    let or = |t: u64| if t == 0 { written } else { t };
    let attrs = u32_of(b, 28) & 0x37;
    let (size, alloc, ea) = (u64_of(b, 12), u64_of(b, 20), u32_of(b, 32));
    Info { size: if attrs & 0x10 != 0 { 0 } else { size }, alloc: if attrs & 0x10 != 0 { 0 } else { alloc.max(size.next_multiple_of(512)) }, attrs, created: or(t(0)), accessed: or(t(4)), written, id: file_id(path), ea_size: if ea > 4 { ea } else { 0 } }
}

/// Names that are devices in any directory.
fn device(name: &str) -> bool {
    let n = name.split('.').next().unwrap_or("").trim_end_matches(' ').to_ascii_uppercase();
    matches!(n.as_str(), "CON" | "NUL" | "PRN" | "AUX" | "KBD$" | "SCREEN$" | "CLOCK$" | "MOUSE$" | "POINTER$" | "RANDOM$") || n.len() == 4 && (n.starts_with("COM") || n.starts_with("LPT")) && n.as_bytes()[3].is_ascii_digit()
}

/// The accounts' directory, or something in it: nobody gets that from a
/// share, whatever it says (a password's hash is as good as the
/// password). `above`: or a directory it is in, which may not be moved.
fn secret(path: &str, above: bool) -> bool {
    let norm = |p: &str| -> Vec<String> { utils::files::full_path(p).split('\\').map(|c| c.trim_end_matches(['.', ' ']).to_ascii_uppercase()).filter(|c| !c.is_empty()).collect() };
    let (p, a) = (norm(path), norm(parent(&server::accounts_file())));
    p.starts_with(&a) || above && a.starts_with(&p)
}

fn parent(p: &str) -> &str {
    &p[..p.rfind('\\').unwrap_or(0)]
}

impl Files {
    fn at(&mut self, h: u64) -> Result<&mut Handle> {
        self.open.iter_mut().find(|x| x.0 == h).map(|x| &mut x.1).ok_or(st::FILE_CLOSED)
    }
    fn data(&mut self, h: u64) -> Result<u32> {
        self.at(h)?.hf.ok_or(st::INVALID_HANDLE)
    }
    fn stat(&self, path: &str) -> Result<Info> {
        // The root of a drive has no entry on every file system.
        let p = if path.len() == 2 { alloc::format!("{path}\\") } else { path.to_string() };
        let c = cstr(&p);
        let mut b = [0u8; 40];
        let rc = unsafe { DosQueryPathInfo(c.as_ptr(), 12, b.as_mut_ptr(), 40) };
        if rc != 0 {
            if path.len() == 2 && rc != 21 {
                return Ok(Info { attrs: 0x10, id: file_id(path), ..Info::default() });
            }
            return Err(status(rc));
        }
        Ok(info_of(&self.zone, path, &b))
    }
    fn me<R>(&self, f: impl FnOnce(&mut Client, &mut Stats) -> R) -> Option<R> {
        with(|s| s.clients.iter_mut().find(|c| c.sock == self.sock).map(|c| f(c, &mut s.stats)))
    }
    fn add(&mut self, h: Handle) -> u64 {
        self.next += 1;
        self.open.push((self.next, h));
        self.next
    }
    fn record(&self, path: &str, mode: u32) -> u32 {
        let id = with(|s| {
            s.next_file += 1;
            s.stats.files += 1;
            s.next_file
        });
        self.me(|c, _| c.files.push(FileRec { id, path: path.to_string(), mode, locks: 0, close: false }));
        id
    }
    /// The folder of a share, and its place in `roots`.
    fn root(&mut self, share: &str) -> Result<(usize, String)> {
        let d = with(|s| s.shares.iter().find(|x| x.name.eq_ignore_ascii_case(share)).map(|x| x.resource.clone())).ok_or(st::BAD_NETWORK_NAME)?;
        let d = String::from(d.trim_end_matches('\\'));
        let i = match self.roots.iter().position(|r| *r == d) {
            Some(i) => i,
            None => {
                self.roots.push(d.clone());
                self.roots.len() - 1
            }
        };
        Ok((i, d))
    }
    /// Close what an administrator told it to.
    fn sweep(&mut self) {
        let ids: Vec<u32> = self.me(|c, _| c.files.iter().filter(|f| f.close).map(|f| f.id).collect()).unwrap_or_default();
        while let Some(i) = self.open.iter().position(|x| x.1.rec != 0 && ids.contains(&x.1.rec)) {
            let h = self.open[i].0;
            self.close(h);
        }
    }
    /// The seven-argument DosOpen, for a path that is not a directory.
    fn dos_open(&self, path: &str, mode: u32, flags: u32, attrs: u32) -> core::result::Result<(u32, u32), u32> {
        let c = cstr(path);
        let (mut hf, mut action) = (0, 0);
        for _ in 0..2 {
            let rc = unsafe { DosOpenL(c.as_ptr(), &mut hf, &mut action, 0, attrs, flags, mode, core::ptr::null_mut()) };
            match rc {
                0 => return Ok((hf, action)),
                // Too many open files: ask for more.
                4 => {
                    let (mut more, mut now) = (64i32, 0);
                    unsafe { DosSetRelMaxFH(&mut more, &mut now) };
                }
                e => return Err(e),
            }
        }
        Err(4)
    }
}

/// Delete a file or directory; one others have open goes when they
/// close it.
fn remove(path: &str, dir: bool) {
    let c = cstr(path);
    let rc = unsafe { if dir { DosDeleteDir(c.as_ptr()) } else { DosDelete(c.as_ptr()) } };
    if rc == 32 {
        with(|s| s.doomed.push(path.to_string()));
    }
}

impl Host for Files {
    fn now(&self) -> u64 {
        let d = utils::files::now();
        let secs = timezone::days_from_civil(d.year as i64, d.month as i64, d.day as i64) * DAY + d.hours as i64 * 3600 + d.minutes as i64 * 60 + d.seconds as i64;
        smb::FILETIME_1970 + self.zone.to_utc(secs) as u64 * 10_000_000 + d.hundredths as u64 * 100_000
    }
    fn random(&self, b: &mut [u8]) {
        random(b);
    }
    fn name(&self) -> String {
        names().0
    }
    fn domain(&self) -> String {
        names().1
    }
    fn guid(&self) -> [u8; 16] {
        rs2crypto::md5(alloc::format!("rs2 LAN server {}", names().0).as_bytes())
    }
    fn password(&self, user: &str) -> Option<[u8; 16]> {
        refresh_accounts();
        with(|s| s.accounts.user(user)).filter(|u| u.logon)?.hash
    }
    fn refused(&self, _user: &str) {
        with(|s| s.stats.refused += 1);
        // Guessing takes time.
        unsafe { DosSleep(1000) };
    }
    fn logged_on(&mut self, id: u64, user: &str, station: &str, previous: u64) {
        let old = with(|s| {
            s.stats.started += 1;
            let old: Vec<u32> = s.clients.iter().filter(|c| previous != 0 && c.session == previous && c.sock != self.sock).map(|c| c.sock).collect();
            if let Some(c) = s.clients.iter_mut().find(|c| c.sock == self.sock) {
                (c.user, c.session) = (user.to_string(), id);
                c.computer = if station.is_empty() { ip(c.addr) } else { smb::wire::upper(station) };
            }
            old
        });
        for o in old {
            unsafe { Rs2SockShutdown(o, 2) };
        }
    }
    fn logged_off(&mut self, id: u64) {
        self.me(|c, _| {
            if c.session == id {
                (c.session, c.last) = (0, ms());
            }
        });
    }

    fn shares(&self) -> Vec<Share> {
        with(|s| s.shares.iter().map(|x| Share { name: x.name.clone(), kind: if x.printer { Kind::Printer } else { Kind::Disk }, remark: x.remark.clone() }).collect())
    }
    fn access(&self, share: &str, user: &str) -> Access {
        refresh_accounts();
        with(|s| {
            let Some(x) = s.shares.iter().find(|x| x.name.eq_ignore_ascii_case(share)) else { return Access::None };
            let r = if x.printer { alloc::format!("\\PRINT\\{}", x.resource) } else { x.resource.clone() };
            let a = s.accounts.access(user, &r);
            s.stats.denied += (a == Access::None) as u32;
            a
        })
    }
    fn connected(&mut self, share: &str) -> Result<()> {
        with(|s| {
            let uses = s.clients.iter().flat_map(|c| &c.conns).filter(|n| n.eq_ignore_ascii_case(share)).count();
            if s.shares.iter().find(|x| x.name.eq_ignore_ascii_case(share)).and_then(|x| x.max_uses).is_some_and(|m| uses >= m as usize) {
                return Err(st::REQUEST_NOT_ACCEPTED);
            }
            if let Some(c) = s.clients.iter_mut().find(|c| c.sock == self.sock) {
                c.conns.push(share.to_string());
            }
            Ok(())
        })
    }
    fn disconnected(&mut self, share: &str) {
        self.me(|c, _| {
            if let Some(i) = c.conns.iter().position(|n| n.eq_ignore_ascii_case(share)) {
                c.conns.remove(i);
            }
        });
    }

    fn open(&mut self, o: &Open) -> Result<Opened> {
        let (share, root) = self.root(o.share)?;
        if o.path.split('\\').any(device) {
            return Err(st::ACCESS_DENIED);
        }
        let path = if o.path.is_empty() { root } else { alloc::format!("{root}\\{}", o.path) };
        if path.len() > 259 {
            return Err(st::OBJECT_NAME_INVALID);
        }
        if secret(&path, false) {
            return Err(st::ACCESS_DENIED);
        }
        let old = match self.stat(&path) {
            Ok(i) => Some(i),
            Err(st::OBJECT_NAME_NOT_FOUND | st::OBJECT_PATH_NOT_FOUND) => {
                // Which of the two: is its directory there?
                if !self.stat(parent(&path)).is_ok_and(|i| i.is_dir()) {
                    return Err(st::OBJECT_PATH_NOT_FOUND);
                }
                None
            }
            Err(e) => return Err(e),
        };
        if with(|s| s.doomed.iter().any(|d| d.eq_ignore_ascii_case(&path))) {
            return Err(0xC000_0056); // DELETE_PENDING
        }
        use Disposition::*;
        let action = match (&old, o.disposition) {
            (None, Disposition::Open | Overwrite) => return Err(st::OBJECT_NAME_NOT_FOUND),
            (Some(_), Create) => return Err(st::OBJECT_NAME_COLLISION),
            (Some(i), _) if i.is_dir() && o.dir == Some(false) => return Err(st::FILE_IS_A_DIRECTORY),
            (Some(i), _) if !i.is_dir() && o.dir == Some(true) => return Err(st::NOT_A_DIRECTORY),
            (None, _) => 2,
            (Some(_), Disposition::Open | OpenIf) => 1,
            (Some(i), _) if i.is_dir() => return Err(st::INVALID_PARAMETER),
            (Some(_), Supersede) => 0,
            (Some(_), _) => 3,
        };
        let dir = old.map_or(o.dir == Some(true), |i| i.is_dir());
        // Access, the others' access, and errors come back to us.
        let mode = match (o.read, o.write) {
            (_, false) => OPEN_ACCESS_READONLY,
            (false, true) => OPEN_ACCESS_WRITEONLY,
            (true, true) => OPEN_ACCESS_READWRITE,
        } | match (o.share_read, o.share_write) {
            (true, true) => 0x40,
            (false, true) => 0x30,
            (true, false) => 0x20,
            (false, false) => 0x10,
        } | 0x2000
            | 0x80;
        let mut hf = None;
        if dir {
            if action == 2 {
                let c = cstr(&path);
                ok(unsafe { DosCreateDir(c.as_ptr(), core::ptr::null_mut()) })?;
            }
        } else if o.read || o.write || action != 1 {
            let data = o.read || o.write;
            // Making or emptying a file takes write access.
            let mode = if action == 1 || o.write { mode } else { mode & !7 | OPEN_ACCESS_READWRITE };
            // Fail if it is there, or open, or replace it; make a new one.
            let flags = match action {
                1 => 0x01,
                2 => 0x10,
                _ => 0x02,
            };
            let (f, _) = self.dos_open(&path, mode, flags, o.attrs).map_err(status)?;
            if data {
                hf = Some(f);
            } else {
                unsafe { DosClose(f) };
            }
        }
        if action != 1 && !o.eas.is_empty() {
            let eas: Vec<os2_backup::Ea> = o.eas.iter().map(to_ea).collect();
            let rc = utils::files::write_eas(&path, &eas);
            if rc != 0 {
                if let Some(f) = hf {
                    unsafe { DosClose(f) };
                }
                return Err(status(rc));
            }
        }
        let info = match self.stat(&path) {
            Ok(i) => i,
            Err(e) => {
                if let Some(f) = hf {
                    unsafe { DosClose(f) };
                }
                return Err(e);
            }
        };
        let rec = if hf.is_some() { self.record(&path, o.read as u32 | (o.write as u32) << 1) } else { 0 };
        let handle = self.add(Handle { path, hf, mode, dir, delete: false, rec, share, print: false });
        Ok(Opened { handle, info, action })
    }

    fn print(&mut self, share: &str, user: &str) -> Result<u64> {
        let queue = with(|s| s.shares.iter().find(|x| x.name.eq_ignore_ascii_case(share)).map(|x| x.resource.clone())).ok_or(st::BAD_NETWORK_NAME)?;
        let computer = self.me(|c, _| c.computer.clone()).unwrap_or_default();
        let (q, comment) = (cstr(&queue), cstr(&alloc::format!("{user}@{computer}")));
        let dop = [q.as_ptr() as u32, 0, 0, b"PM_Q_RAW\0".as_ptr() as u32, comment.as_ptr() as u32];
        let h = unsafe { SplQmOpen(b"*\0".as_ptr(), 5, dop.as_ptr()) };
        if h == 0 {
            return Err(st::OBJECT_NAME_NOT_FOUND);
        }
        if unsafe { SplQmStartDoc(h, comment.as_ptr()) } == 0 {
            unsafe { SplQmClose(h) };
            return Err(st::ACCESS_DENIED);
        }
        with(|s| s.stats.jobs += 1);
        let path = alloc::format!("\\PRINT\\{queue}");
        let rec = self.record(&path, 2);
        Ok(self.add(Handle { path, hf: Some(h), mode: 0, dir: false, delete: false, rec, share: 0, print: true }))
    }

    fn close(&mut self, h: u64) {
        let Some(i) = self.open.iter().position(|x| x.0 == h) else { return };
        let f = self.open.remove(i).1;
        if f.print {
            if let Some(q) = f.hf {
                unsafe {
                    SplQmEndDoc(q);
                    SplQmClose(q);
                }
            }
        } else {
            if let Some(hf) = f.hf {
                unsafe { DosClose(hf) };
            }
            if f.delete {
                remove(&f.path, f.dir);
            } else if f.hf.is_some() {
                let again = with(|s| {
                    let i = s.doomed.iter().position(|d| d.eq_ignore_ascii_case(&f.path))?;
                    Some(s.doomed.remove(i))
                });
                if let Some(p) = again {
                    remove(&p, false);
                }
            }
        }
        self.me(|c, _| c.files.retain(|r| r.id != f.rec || f.rec == 0));
    }

    fn read(&mut self, h: u64, at: u64, len: usize) -> Result<Vec<u8>> {
        let hf = self.data(h)?;
        let mut v = alloc::vec![0u8; len];
        let mut got = 0;
        ok(unsafe { DosSetFilePtrL(hf, at as i64, 0, &mut 0) })?;
        ok(unsafe { DosRead(hf, v.as_mut_ptr(), len as u32, &mut got) })?;
        v.truncate(got as usize);
        with(|s| s.stats.read += got as u64);
        Ok(v)
    }
    fn write(&mut self, h: u64, at: u64, data: &[u8]) -> Result<()> {
        let f = self.at(h)?;
        let (hf, print) = (f.hf.ok_or(st::INVALID_HANDLE)?, f.print);
        with(|s| s.stats.written += data.len() as u64);
        if print {
            return if data.chunks(32768).all(|c| unsafe { SplQmWrite(hf, c.len() as i32, c.as_ptr()) } != 0) { Ok(()) } else { Err(st::DISK_FULL) };
        }
        if at as i64 == -1 {
            ok(unsafe { DosSetFilePtrL(hf, 0, 2, &mut 0) })?;
        } else {
            ok(unsafe { DosSetFilePtrL(hf, at as i64, 0, &mut 0) })?;
        }
        let mut done = 0;
        ok(unsafe { DosWrite(hf, data.as_ptr(), data.len() as u32, &mut done) })?;
        if done as usize == data.len() { Ok(()) } else { Err(st::DISK_FULL) }
    }
    fn flush(&mut self, h: u64) -> Result<()> {
        match self.at(h)? {
            Handle { hf: Some(hf), print: false, .. } => {
                let hf = *hf;
                ok(unsafe { DosResetBuffer(hf) })
            }
            _ => Ok(()),
        }
    }
    fn info(&mut self, h: u64) -> Result<Info> {
        let p = self.at(h)?.path.clone();
        self.stat(&p)
    }
    fn set_basic(&mut self, h: u64, b: &Basic) -> Result<()> {
        let path = self.at(h)?.path.clone();
        let mut i = [0u8; 32];
        let c = cstr(&path);
        ok(unsafe { DosQueryPathInfo(c.as_ptr(), 11, i.as_mut_ptr(), 32) })?;
        // A date of zero leaves it as it is.
        for (o, t) in [(0, b.created), (4, b.accessed), (8, b.written)] {
            let (d, t) = if t == 0 { (0, 0) } else { fat_time(&self.zone, t) };
            i[o..o + 2].copy_from_slice(&d.to_le_bytes());
            i[o + 2..o + 4].copy_from_slice(&t.to_le_bytes());
        }
        let now = u32_of(&i, 28);
        let a = b.attrs.map_or(now, |a| a & 0x27) & !0x10;
        i[28..32].copy_from_slice(&a.to_le_bytes());
        ok(unsafe { DosSetPathInfo(c.as_ptr(), 11, i.as_ptr(), 32, 0) })
    }
    fn set_size(&mut self, h: u64, size: u64) -> Result<()> {
        let hf = self.data(h)?;
        ok(unsafe { DosSetFileSizeL(hf, size as i64) })
    }

    fn rename(&mut self, h: u64, to: &str, replace: bool) -> Result<()> {
        if to.split('\\').any(device) {
            return Err(st::ACCESS_DENIED);
        }
        let (root, f) = {
            let i = self.at(h)?.share;
            (self.roots[i].clone(), self.at(h)?)
        };
        let (from, hf, mode, dir) = (f.path.clone(), f.hf, f.mode, f.dir);
        let new = alloc::format!("{root}\\{to}");
        if new.len() > 259 {
            return Err(st::OBJECT_NAME_INVALID);
        }
        if from.eq_ignore_ascii_case(&root) || secret(&from, true) || secret(&new, false) {
            return Err(st::ACCESS_DENIED);
        }
        // There is another of that name?
        let same = from.eq_ignore_ascii_case(&new);
        let there = if same { None } else { self.stat(&new).ok() };
        if let Some(i) = there {
            if !replace {
                return Err(st::OBJECT_NAME_COLLISION);
            }
            if i.is_dir() || dir {
                return Err(st::ACCESS_DENIED);
            }
        }
        // OS/2 does not move open files: close it, move, open it again.
        if let Some(hf) = hf {
            unsafe { DosClose(hf) };
        }
        let (a, b) = (cstr(&from), cstr(&new));
        let mut rc = 0;
        if there.is_some() {
            rc = unsafe { DosDelete(b.as_ptr()) };
        }
        if rc == 0 {
            rc = unsafe { DosMove(a.as_ptr(), b.as_ptr()) };
        }
        let now = if rc == 0 { new } else { from };
        let again = if hf.is_some() { self.dos_open(&now, mode, 0x01, 0).map(|x| Some(x.0)) } else { Ok(None) };
        let f = self.at(h)?;
        f.path = now.clone();
        f.hf = again.unwrap_or(None);
        let rec = f.rec;
        self.me(|c, _| {
            if let Some(r) = c.files.iter_mut().find(|r| r.id == rec) {
                r.path = now;
            }
        });
        ok(rc)
    }

    fn set_delete(&mut self, h: u64, delete: bool) -> Result<()> {
        let (path, dir) = {
            let f = self.at(h)?;
            (f.path.clone(), f.dir)
        };
        if delete {
            if self.roots.iter().any(|r| r.eq_ignore_ascii_case(&path)) || dir && secret(&path, true) {
                return Err(st::ACCESS_DENIED);
            }
            if self.stat(&path)?.attrs & 1 != 0 {
                return Err(st::CANNOT_DELETE);
            }
            if dir && utils::find(&alloc::format!("{path}\\*"), 0x37).iter().any(|e| e.name != "." && e.name != "..") {
                return Err(st::DIRECTORY_NOT_EMPTY);
            }
        }
        self.at(h)?.delete = delete;
        Ok(())
    }

    fn list(&mut self, h: u64) -> Result<Vec<Entry>> {
        let path = self.at(h)?.path.clone();
        let spec = cstr(&alloc::format!("{path}\\*"));
        let mut buf = alloc::vec![0u8; 32768];
        let (mut hdir, mut n) = (0xffff_ffffu32, 10_000u32);
        let mut v = Vec::new();
        let mut rc = unsafe { DosFindFirst(spec.as_ptr(), &mut hdir, 0x37, buf.as_mut_ptr(), buf.len() as u32, &mut n, 12) };
        while rc == 0 {
            let mut at = 0;
            for _ in 0..n {
                // oNextEntryOffset, then FILESTATUS4L, the name's length and
                // the name.
                let len = buf[at + 40] as usize;
                let name: String = buf[at + 41..at + 41 + len].iter().map(|&b| b as char).collect();
                if name != "." && name != ".." {
                    let info = info_of(&self.zone, &alloc::format!("{path}\\{name}"), &buf[at + 4..at + 40]);
                    v.push(Entry { name, info });
                }
                match u32_of(&buf, at) as usize {
                    0 => break,
                    x => at += x,
                }
            }
            n = 10_000;
            rc = unsafe { DosFindNext(hdir, buf.as_mut_ptr(), buf.len() as u32, &mut n) };
        }
        if hdir != 0xffff_ffff {
            unsafe { DosFindClose(hdir) };
        }
        // No (more) files.
        if matches!(rc, 18 | 2) || !v.is_empty() { Ok(v) } else { Err(status(rc)) }
    }

    fn volume(&mut self, share: &str) -> Result<Volume> {
        let root = self.root(share)?.1;
        let drive = root.bytes().next().unwrap_or(b'C').to_ascii_uppercase() - b'A' + 1;
        // FSALLOCATE.
        let mut b = [0u8; 18];
        ok(unsafe { DosQueryFSInfo(drive as u32, 1, b.as_mut_ptr(), 18) })?;
        let unit = (u32_of(&b, 4) * u16_of(&b, 16) as u32).max(512);
        let (label, serial) = utils::volume_label(drive - 1).unwrap_or_default();
        Ok(Volume { label, serial, total: u32_of(&b, 8) as u64 * unit as u64, free: u32_of(&b, 12) as u64 * unit as u64, unit })
    }

    fn lock(&mut self, h: u64, at: u64, len: u64, shared: bool) -> Result<()> {
        let (hf, rec) = (self.data(h)?, self.at(h)?.rec);
        let r = range(at, len);
        match unsafe { DosSetFileLocksL(hf, core::ptr::null(), &r, 0, shared as u32) } {
            0 => {
                self.me(|c, _| c.files.iter_mut().filter(|f| f.id == rec).for_each(|f| f.locks += 1));
                Ok(())
            }
            33 | 232 | 95 => Err(st::LOCK_NOT_GRANTED),
            e => Err(status(e)),
        }
    }
    fn unlock(&mut self, h: u64, at: u64, len: u64) -> Result<()> {
        let (hf, rec) = (self.data(h)?, self.at(h)?.rec);
        let r = range(at, len);
        match unsafe { DosSetFileLocksL(hf, &r, core::ptr::null(), 0, 0) } {
            0 => {
                self.me(|c, _| c.files.iter_mut().filter(|f| f.id == rec).for_each(|f| f.locks = f.locks.saturating_sub(1)));
                Ok(())
            }
            33 => Err(0xC000_007E), // RANGE_NOT_LOCKED
            e => Err(status(e)),
        }
    }

    fn lease(&mut self, h: u64, id: u32) -> bool {
        // A client's socket is its number to the kernel: when it is used
        // again the watches are gone, and one late word ends a lease early.
        match self.data(h) {
            Ok(hf) if self.me(|c, _| c.wake != 0) == Some(true) => unsafe { Rs2FileWatch(hf, id, self.sock) == 0 },
            _ => false,
        }
    }
    fn changed(&mut self) -> Vec<u32> {
        self.me(|c, _| core::mem::take(&mut c.changed)).unwrap_or_default()
    }

    fn eas(&mut self, h: u64) -> Result<Vec<Ea>> {
        let p = self.at(h)?.path.clone();
        match utils::files::read_eas(&p) {
            Ok(v) => Ok(v.into_iter().map(|e| (e.name.iter().map(|&b| b as char).collect(), e.flags, e.value)).collect()),
            // A file system without them.
            Err(282 | 50 | 1) => Ok(Vec::new()),
            Err(e) => Err(status(e)),
        }
    }
    fn set_eas(&mut self, h: u64, eas: &[Ea]) -> Result<()> {
        let p = self.at(h)?.path.clone();
        ok(utils::files::write_eas(&p, &eas.iter().map(to_ea).collect::<Vec<_>>()))
    }
}

/// OS/2's ranges end below 2^63.
fn range(at: u64, len: u64) -> [i64; 2] {
    let max = i64::MAX as u64;
    let at = at.min(max);
    [at as i64, len.min(max - at) as i64]
}

fn to_ea(e: &Ea) -> os2_backup::Ea {
    os2_backup::Ea { flags: e.1, name: e.0.chars().map(|c| c as u32 as u8).collect(), value: e.2.clone() }
}

fn random(b: &mut [u8]) {
    let (mut hf, mut action, mut got) = (0, 0, 0);
    if unsafe { DosOpen(b"RANDOM$\0".as_ptr(), &mut hf, &mut action, 0, 0, 1, 0x40, core::ptr::null_mut()) } == 0 {
        unsafe {
            DosRead(hf, b.as_mut_ptr(), b.len() as u32, &mut got);
            DosClose(hf);
        }
    }
    if (got as usize) < b.len() {
        // Without it no challenge is safe to send.
        unsafe { DosExit(1, 3) };
    }
}

/// This computer's name and workgroup: the requester's, or IBMLAN.INI's.
fn names() -> (String, String) {
    let s = lanreq::status();
    let i = lanreq::ini::Ini::load(&lanreq::ini::path());
    let get = |k: &str, d: String| i.get("requester", k).filter(|v| !v.is_empty()).map_or(d, String::from);
    let n = if s.started { (s.computer, s.workgroup) } else { (get("computername", lanreq::env("HOSTNAME").unwrap_or_else(|| "RS2".into())), get("domain", "WORKGROUP".into())) };
    (smb::wire::upper(&n.0), smb::wire::upper(&n.1))
}

// ---- Clients ----

/// Tell clients' threads which leases are over.
unsafe extern "C" fn watch(_: u32) {
    let out = Sock::udp();
    let mut ids = [[0u32; 2]; 64];
    while !STOP.load(Relaxed) {
        let mut n = 0;
        if unsafe { Rs2FileWatchWait(ids.as_mut_ptr(), 64, &mut n, 1000) } != 0 {
            unsafe { DosSleep(100) };
            continue;
        }
        let ports: Vec<u16> = with(|s| {
            let mut v = Vec::new();
            for [id, sock] in &ids[..n as usize] {
                if let Some(c) = s.clients.iter_mut().find(|c| c.sock == *sock) {
                    if c.changed.is_empty() {
                        v.push(c.wake);
                    }
                    c.changed.push(*id);
                }
            }
            v
        });
        for p in ports {
            if let Ok(s) = &out {
                let _ = s.send_to(b"!", SockAddrIn::new([127, 0, 0, 1], p));
            }
        }
    }
}

/// The socket a client's thread is woken with.
fn waker(c: &mut Conn<Files>) -> Option<Sock> {
    let s = Sock::udp().ok()?;
    s.bind([127, 0, 0, 1], 0).ok()?;
    let port = s.local().port();
    c.host().me(|x, _| x.wake = port)?;
    Some(s)
}

/// Wait up to `ms` for the client or a waker's word (then false).
fn ready(s: &Sock, wake: &Option<Sock>, ms: i32) -> bool {
    let mut v = [s.0, wake.as_ref().map_or(0, |w| w.0)];
    let mut n = 0;
    let all = 1 + wake.is_some() as u32;
    if unsafe { Rs2SockSelect(v.as_mut_ptr(), all, 0, 0, ms, &mut n) } != 0 || n == 0 {
        return false;
    }
    if let Some(w) = wake.as_ref().filter(|w| w.readable(0)) {
        let mut b = [0u8; 16];
        let _ = w.recv_from(&mut b);
    }
    s.readable(0)
}

unsafe extern "C" fn client(param: u32) {
    let s = Sock(param);
    serve(&s);
    with(|x| x.clients.retain(|c| c.sock != s.0));
    drop(s);
}

fn serve(s: &Sock) {
    let on = 1u32;
    unsafe {
        // SO_KEEPALIVE; TCP_NODELAY.
        Rs2SockSetOpt(s.0, SOL_SOCKET, 8, &on as *const u32 as *const u8, 4);
        Rs2SockSetOpt(s.0, 6, 1, &on as *const u32 as *const u8, 4);
    }
    let host = Files { sock: s.0, open: Vec::new(), next: 0, zone: os2::zone::query().zone(), roots: Vec::new() };
    let mut c = Conn::new(host, options());
    let mut inp: Vec<u8> = Vec::new();
    let mut buf = alloc::vec![0u8; 65536];
    let start = ms();
    let wake = waker(&mut c);
    'all: while !STOP.load(Relaxed) {
        while inp.len() >= 4 {
            let n = u32::from_be_bytes([0, inp[1], inp[2], inp[3]]) as usize;
            if inp[0] != 0 || n > c.max_frame() {
                break 'all;
            }
            if inp.len() < 4 + n {
                inp.reserve(4 + n - inp.len());
                break;
            }
            let rest = inp.split_off(4 + n);
            let m = core::mem::replace(&mut inp, rest).split_off(4);
            let Ok(v) = c.input(m) else { break 'all };
            let dialect = c.dialect();
            c.host().me(|x, _| (x.last, x.dialect) = (ms(), dialect));
            for m in v {
                if s.send(&frame(&m)).is_err() {
                    break 'all;
                }
            }
        }
        for m in c.breaks() {
            if s.send(&frame(&m)).is_err() {
                break 'all;
            }
        }
        if ready(s, &wake, if c.waiting() { 50 } else { 1000 }) {
            match s.recv(&mut buf) {
                Ok(n) if n > 0 => inp.extend_from_slice(&buf[..n]),
                _ => break,
            }
        } else {
            for m in c.poll() {
                if s.send(&frame(&m)).is_err() {
                    break 'all;
                }
            }
            c.host().sweep();
            if ms().wrapping_sub(start) > LOGON_TIME && c.host().me(|x, _| x.session == 0 && ms().wrapping_sub(x.last) > LOGON_TIME).unwrap_or(true) {
                break;
            }
        }
    }
    c.end();
}

fn options() -> Options {
    let i = lanreq::ini::Ini::load(&lanreq::ini::path());
    let is = |k: &str, v: &str| i.get("server", k).is_some_and(|x| x.eq_ignore_ascii_case(v));
    let mut o = Options { guest: is("guest", "yes"), leases: i.yes("server", "leases", true), require_signing: is("signing", "required"), require_encryption: is("encrypt", "yes"), ..Options::default() };
    if o.require_encryption {
        o.min_dialect = 0x0300;
    }
    o
}

// ---- Being found ----

/// The interfaces' addresses, masks and adapter numbers.
fn interfaces() -> Vec<IfInfo> {
    (1..8)
        .filter_map(|i| {
            let mut f = IfInfo::default();
            (unsafe { Rs2NetQueryIface(i, &mut f, core::mem::size_of::<IfInfo>() as u32) } == 0 && f.addr != [0; 4] && f.flags & 1 != 0).then_some(f)
        })
        .collect()
}

/// Which of our addresses is on `peer`'s network. Nobody else is
/// answered: these protocols are for neighbours.
fn facing(v: &[IfInfo], peer: [u8; 4]) -> Option<[u8; 4]> {
    v.iter().find(|f| (0..4).all(|i| f.addr[i] & f.mask[i] == peer[i] & f.mask[i])).map(|f| f.addr)
}

fn new_uuid() -> String {
    let mut r = [0; 16];
    random(&mut r);
    smb::discover::uuid(r)
}

/// Answer those who look for servers (smb::announce): mDNS, WS-Discovery
/// and NetBIOS names. A port another program has is left to it.
unsafe extern "C" fn announce(_: u32) {
    use smb::announce as an;
    use smb::discover::{MDNS_GROUP, WSD_GROUP};
    let mut ifs = interfaces();
    // DHCP may take a while after the start.
    while ifs.is_empty() && !STOP.load(Relaxed) {
        unsafe { DosSleep(1000) };
        ifs = interfaces();
    }
    let Some(first) = ifs.first() else { return };
    let i = lanreq::ini::Ini::load(&lanreq::ini::path());
    let (name, workgroup) = names();
    let mut id = name.clone().into_bytes();
    id.extend_from_slice(&first.mac);
    let d = utils::files::now();
    let me = an::Me {
        uuid: smb::discover::uuid(rs2crypto::md5(&id)),
        name,
        workgroup,
        comment: i.get("server", "srvcomment").unwrap_or("").into(),
        smb_port: PORT.load(Relaxed) as u16,
        instance: (timezone::days_from_civil(d.year as i64, d.month as i64, d.day as i64) * DAY) as u32 + d.hours as u32 * 3600 + d.minutes as u32 * 60 + d.seconds as u32,
    };
    let udp = |port: u16| -> Option<Sock> {
        let s = Sock::udp().ok()?;
        s.reuse();
        s.bind([0; 4], port).ok()?;
        Some(s)
    };
    let web = Sock::tcp().ok().and_then(|s| {
        s.reuse();
        s.bind([0; 4], an::WSD_PORT).and_then(|_| s.listen(4)).ok().map(|_| s)
    });
    let (dns, wsd, nb) = (udp(MDNS_GROUP.1), web.as_ref().and_then(|_| udp(WSD_GROUP.1)), udp(137));
    let mut buf = alloc::vec![0u8; 9000];
    let (mut joined, mut told, mut looked): (Vec<[u8; 4]>, u32, u32) = (Vec::new(), 0, ms());
    let tell = |gone: bool, addr: [u8; 4]| {
        if let Some(s) = &dns {
            let _ = s.send_to(&an::mdns_hello(&me, addr, gone), SockAddrIn::new(MDNS_GROUP.0, MDNS_GROUP.1));
        }
        if let Some(s) = &wsd {
            let _ = s.send_to(an::wsd_hello(&me, addr, &new_uuid(), gone).as_bytes(), SockAddrIn::new(WSD_GROUP.0, WSD_GROUP.1));
        }
    };
    while !STOP.load(Relaxed) {
        // New addresses: join there and say hello, twice.
        if joined.len() < ifs.len() || told < 2 || ms().wrapping_sub(looked) > 30_000 {
            looked = ms();
            ifs = interfaces();
            for f in &ifs {
                if joined.contains(&f.addr) {
                    continue;
                }
                for (s, g) in [(&dns, MDNS_GROUP.0), (&wsd, WSD_GROUP.0)] {
                    if let Some(s) = s {
                        let mut m = [0u8; 8];
                        m[..4].copy_from_slice(&g);
                        m[4..].copy_from_slice(&f.addr);
                        // IP_ADD_MEMBERSHIP.
                        unsafe { Rs2SockSetOpt(s.0, 0, 5, m.as_ptr(), 8) };
                    }
                }
                joined.push(f.addr);
                told = 0;
            }
            joined.retain(|a| ifs.iter().any(|f| f.addr == *a));
            if told < 2 {
                told += 1;
                for f in &ifs {
                    tell(false, f.addr);
                }
            }
        }
        let mut v: Vec<u32> = [&dns, &wsd, &nb, &web].into_iter().flatten().map(|s| s.0).collect();
        let (n, mut ready) = (v.len() as u32, 0);
        if n == 0 {
            return;
        }
        if unsafe { Rs2SockSelect(v.as_mut_ptr(), n, 0, 0, 1000, &mut ready) } != 0 {
            unsafe { DosSleep(1000) };
            continue;
        }
        for s in [&dns, &wsd, &nb].into_iter().flatten().filter(|s| s.readable(0)) {
            let Ok((n, from)) = s.recv_from(&mut buf) else { continue };
            let Some(addr) = facing(&ifs, from.addr) else { continue };
            let q = &buf[..n];
            let is = |x: &Option<Sock>| x.as_ref().is_some_and(|x| x.0 == s.0);
            if is(&dns) {
                if let Some((a, alone)) = an::mdns(q, from.port(), &me, addr) {
                    let _ = s.send_to(&a, if alone { from } else { SockAddrIn::new(MDNS_GROUP.0, MDNS_GROUP.1) });
                }
            } else if is(&wsd) {
                if let Some(a) = an::wsd(&String::from_utf8_lossy(q), &me, addr, &new_uuid()) {
                    let _ = s.send_to(a.as_bytes(), from);
                }
            } else if let Some(a) = an::nbns(q, &me, addr) {
                let _ = s.send_to(&a, from);
            }
        }
        if let Some((c, peer)) = web.as_ref().filter(|w| w.readable(0)).and_then(|w| w.accept().ok()) {
            if facing(&ifs, peer.addr).is_none() {
                continue;
            }
            let (mut r, start) = (Vec::new(), ms());
            while ms().wrapping_sub(start) < 2000 && an::http_whole(&r) == Some(false) && c.readable(500) {
                match c.recv(&mut buf) {
                    Ok(n) if n > 0 => r.extend_from_slice(&buf[..n]),
                    _ => break,
                }
            }
            if an::http_whole(&r) == Some(true) {
                let _ = c.send(&an::wsd_http(&r, &me, &new_uuid()));
                c.shutdown_write();
            }
        }
    }
    for f in &ifs {
        tell(true, f.addr);
    }
    TOLD.store(true, Relaxed);
}

/// The goodbyes are said (or nothing was announced).
static TOLD: AtomicBool = AtomicBool::new(true);

// ---- The pipe ----

fn answer(q: &str) -> core::result::Result<String, u32> {
    use core::fmt::Write;
    let w: Vec<&str> = q.split('\t').collect();
    let arg = |i: usize| w.get(i).copied().unwrap_or("");
    let now = ms();
    let mut t = String::new();
    match w[0] {
        "STATUS" => with(|s| {
            let x = &s.stats;
            let (n, d) = names();
            let _ = write!(t, "name={n}\ndomain={d}\nport={}\nsessions={}\nstarted={}\nrefused={}\ndenied={}\nfiles={}\njobs={}\nread={}\nwritten={}\n", PORT.load(Relaxed), s.clients.iter().filter(|c| c.session != 0).count(), x.started, x.refused, x.denied, x.files, x.jobs, x.read, x.written);
        }),
        "SHARES" => with(|s| {
            for x in &s.shares {
                let uses = s.clients.iter().flat_map(|c| &c.conns).filter(|n| n.eq_ignore_ascii_case(&x.name)).count();
                let _ = write!(t, "{}\t{}\t{}\t{}\t{uses}\t{}\n", x.name, x.resource, x.printer as u32, x.max_uses.map_or(String::new(), |m| m.to_string()), x.remark);
            }
        }),
        "SHARE" => {
            let d = ShareDef { name: smb::wire::upper(arg(1)), resource: arg(2).into(), printer: arg(3) == "1", max_uses: arg(4).parse().ok(), remark: arg(5).into(), auto: false };
            add_share(d)?;
        }
        "CHANGE" => with(|s| {
            let x = s.shares.iter_mut().find(|x| x.name.eq_ignore_ascii_case(arg(1))).ok_or(2310u32)?;
            (x.max_uses, x.remark) = (arg(2).parse().ok(), arg(3).into());
            Ok::<(), u32>(())
        })?,
        "UNSHARE" => with(|s| {
            let n = s.shares.len();
            s.shares.retain(|x| !x.name.eq_ignore_ascii_case(arg(1)));
            if s.shares.len() == n { Err(2310u32) } else { Ok(()) }
        })?,
        "SESSIONS" => with(|s| {
            for c in s.clients.iter().filter(|c| c.session != 0) {
                let d = match c.dialect {
                    0x0202 => "2.0.2",
                    0x0210 => "2.1",
                    0x0300 => "3.0",
                    0x0302 => "3.0.2",
                    _ => "3.1.1",
                };
                let _ = write!(t, "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{d}\n", c.computer, c.user, c.files.len(), c.conns.len(), now.wrapping_sub(c.since) / 1000, now.wrapping_sub(c.last) / 1000, ip(c.addr));
            }
        }),
        "KILL" => {
            let v: Vec<u32> = with(|s| s.clients.iter().filter(|c| c.session != 0 && c.computer.eq_ignore_ascii_case(arg(1))).map(|c| c.sock).collect());
            if v.is_empty() {
                return Err(2312);
            }
            for x in v {
                unsafe { Rs2SockShutdown(x, 2) };
            }
        }
        "FILES" => with(|s| {
            for c in &s.clients {
                for f in &c.files {
                    let _ = write!(t, "{}\t{}\t{}\t{}\t{}\t{}\n", f.id, f.path, c.user, f.mode, f.locks, c.computer);
                }
            }
        }),
        "CLOSE" => {
            let id = arg(1).parse().unwrap_or(0);
            let found = with(|s| s.clients.iter_mut().flat_map(|c| &mut c.files).find(|f| f.id == id).map(|f| f.close = true)).is_some();
            if !found {
                return Err(2314);
            }
        }
        "STOP" => {
            STOP.store(true, Relaxed);
            for x in with(|s| s.clients.iter().map(|c| c.sock).collect::<Vec<_>>()) {
                unsafe { Rs2SockShutdown(x, 2) };
            }
        }
        _ => return Err(1),
    }
    Ok(t)
}

fn add_share(mut d: ShareDef) -> core::result::Result<(), u32> {
    if !smbsrv::config::share_name_ok(&d.name) {
        return Err(123);
    }
    if d.printer {
        d.resource.make_ascii_uppercase();
        let (q, mut need) = (cstr(&d.resource), 0);
        let mut b = alloc::vec![0u8; 4096];
        if unsafe { SplQueryQueue(core::ptr::null(), q.as_ptr(), 3, b.as_mut_ptr(), b.len() as u32, &mut need) } != 0 {
            return Err(2150); // NERR_QNotFound
        }
    } else {
        // A drive's directory, not one of another server.
        let b = d.resource.as_bytes();
        if b.len() < 2 || !b[0].is_ascii_alphabetic() || b[1] != b':' || d.resource.split('\\').any(|c| c == ".." || c == ".") {
            return Err(3);
        }
        while d.resource.ends_with('\\') {
            d.resource.pop();
        }
        if d.resource.len() > 2 && !utils::is_dir(&d.resource) {
            return Err(3);
        }
    }
    with(|s| {
        if s.shares.iter().any(|x| x.name.eq_ignore_ascii_case(&d.name)) {
            return Err(2118);
        }
        s.shares.push(d);
        Ok(())
    })
}

unsafe extern "C" fn pipe(_: u32) {
    let mut h = 0;
    // Duplex, not inherited; messages, waiting, one at a time.
    if unsafe { DosCreateNPipe(server::PIPE.as_ptr(), &mut h, 2 | 0x80, NP_TYPE_MESSAGE | NP_READMODE_MESSAGE | 1, 60_000, 4096, 5000) } != 0 {
        unsafe { DosExit(1, 2) };
    }
    let mut b = alloc::vec![0u8; 4096];
    loop {
        if unsafe { DosConnectNPipe(h) } != 0 {
            unsafe { DosSleep(100) };
            continue;
        }
        let mut n = 0;
        if unsafe { DosRead(h, b.as_mut_ptr(), b.len() as u32, &mut n) } == 0 && n > 0 {
            let q: String = b[..n as usize].iter().map(|&c| c as char).collect();
            let a = match answer(&q) {
                Ok(t) => {
                    // Whole lines, as many as go into a message.
                    let end = if t.len() > 59_000 { t[..59_000].rfind('\n').unwrap_or(0) + 1 } else { t.len() };
                    alloc::format!("0\n{}", &t[..end])
                }
                Err(e) => alloc::format!("{e}\n"),
            };
            let a: Vec<u8> = a.chars().map(|c| c as u32 as u8).collect();
            unsafe {
                DosWrite(h, a.as_ptr(), a.len() as u32, &mut n);
                // Until the other side has read it.
                DosResetBuffer(h);
            }
        }
        unsafe { DosDisConnectNPipe(h) };
        if STOP.load(Relaxed) {
            // Let the clients' threads close their files.
            for _ in 0..50 {
                if with(|s| s.clients.is_empty()) && TOLD.load(Relaxed) {
                    break;
                }
                unsafe { DosSleep(100) };
            }
            unsafe { DosExit(1, 0) };
        }
    }
}

fn main(_: &os2::Startup) -> u32 {
    // An empty drive is the client's error, not a question to nobody.
    unsafe { DosError(0) };
    if server::running() {
        utils::eprint("SMBSRV: the server runs already.\r\n");
        return 1;
    }
    let i = lanreq::ini::Ini::load(&lanreq::ini::path());
    let port: u16 = i.get("server", "port").and_then(|p| p.parse().ok()).unwrap_or(445);
    PORT.store(port as u32, Relaxed);
    let l = match Sock::tcp() {
        Ok(l) => l,
        Err(e) => {
            utils::eprint(&alloc::format!("SMBSRV: {}\r\n", strerror(e)));
            return 2;
        }
    };
    l.reuse();
    if let Err(e) = l.bind([0; 4], port).and_then(|_| l.listen(8)) {
        utils::eprint(&alloc::format!("SMBSRV: port {port}: {}\r\n", strerror(e)));
        return 2;
    }
    refresh_accounts();
    for s in server::shares_file().all().into_iter().filter(|s| s.auto) {
        if let Err(e) = add_share(s.clone()) {
            utils::eprint(&alloc::format!("SMBSRV: {} was not shared (error {e}).\r\n", s.name));
        }
    }
    if thread(pipe, 0).is_err() || thread(watch, 0).is_err() {
        return 2;
    }
    if !i.get("server", "announce").is_some_and(|v| v.eq_ignore_ascii_case("no")) {
        TOLD.store(thread(announce, 0).is_err(), Relaxed);
    }
    utils::outln(&alloc::format!("SMBSRV: {} on port {port}", names().0));
    while !STOP.load(Relaxed) {
        let Ok((c, peer)) = l.accept() else {
            unsafe { DosSleep(1000) };
            continue;
        };
        let now = ms();
        let addr = peer.addr;
        let sock = c.0;
        let room = with(|s| {
            // One address does not take every place.
            let room = s.clients.len() < MAX_CLIENTS && s.clients.iter().filter(|x| x.addr == addr && x.session == 0).count() < 16;
            if room {
                s.clients.push(Client { sock, addr, computer: ip(addr), user: String::new(), session: 0, dialect: 0, since: now, last: now, conns: Vec::new(), files: Vec::new(), wake: 0, changed: Vec::new() });
            }
            room
        });
        if !room {
            continue;
        }
        let raw = c.into_raw();
        let mut tid = 0;
        if unsafe { DosCreateThread(&mut tid, client, raw, 2, 128 * 1024) } != 0 {
            with(|s| s.clients.retain(|c| c.sock != raw));
            drop(Sock(raw));
        }
    }
    // The pipe's thread ends the process.
    loop {
        unsafe { DosSleep(1000) };
    }
}
