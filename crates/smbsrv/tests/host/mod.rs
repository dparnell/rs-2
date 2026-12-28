//! A [`Host`] over std's file system, for testing the server on the
//! machine that builds it: shares DATA (all users), RO (read only), and
//! the print queue LPT; the account rs2 / secret.

use smb::status::*;
use smbsrv::*;
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::os::unix::fs::{FileExt, MetadataExt};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

struct Held {
    id: u64,
    path: PathBuf,
    read: bool,
    write: bool,
    share_read: bool,
    share_write: bool,
    locks: Vec<(u64, u64, bool)>,
    /// Its connection, and that one's number of the lease (0: none).
    lease: (u64, u32),
}

/// What connections share.
#[derive(Default)]
pub struct Global {
    open: Mutex<(u64, Vec<Held>)>,
    sessions: Mutex<HashMap<u64, TcpStream>>,
    eas: Mutex<HashMap<PathBuf, Vec<Ea>>>,
    attrs: Mutex<HashMap<PathBuf, u32>>,
    jobs: Mutex<u32>,
    /// Leases that are over, and the number of the last connection.
    changed: Mutex<Vec<(u64, u32)>>,
    conns: Mutex<u64>,
}

struct Handle {
    path: PathBuf,
    root: PathBuf,
    file: Option<fs::File>,
    delete: bool,
}

pub struct StdHost {
    dir: PathBuf,
    global: Arc<Global>,
    stream: TcpStream,
    files: HashMap<u64, Handle>,
    me: u64,
}

fn status(e: std::io::Error) -> u32 {
    use std::io::ErrorKind::*;
    match e.kind() {
        NotFound => OBJECT_NAME_NOT_FOUND,
        PermissionDenied => ACCESS_DENIED,
        AlreadyExists => OBJECT_NAME_COLLISION,
        DirectoryNotEmpty => DIRECTORY_NOT_EMPTY,
        NotADirectory => OBJECT_PATH_NOT_FOUND,
        _ => INVALID_PARAMETER,
    }
}

fn filetime(t: std::io::Result<SystemTime>) -> u64 {
    t.ok().and_then(|t| t.duration_since(UNIX_EPOCH).ok()).map_or(0, |d| smb::FILETIME_1970 + d.as_nanos() as u64 / 100)
}

/// rs2's strings to the host's, and back.
fn real(s: &str) -> String {
    s.chars().map(|c| char::from_u32(smb::wire::cp_to_unicode(c as u8) as u32).unwrap()).collect()
}
fn ours(s: &str) -> String {
    s.chars().map(|c| smb::wire::unicode_to_cp(c as u32 as u16) as char).collect()
}

impl StdHost {
    fn path(&self, share: &str, path: &str) -> PathBuf {
        let mut p = self.dir.join(share.to_lowercase());
        p.extend(path.split('\\').filter(|s| !s.is_empty()).map(real));
        // Names are the same in any case.
        if !p.exists() {
            if let (Some(d), Some(n)) = (p.parent(), p.file_name()) {
                let n = n.to_string_lossy().to_lowercase();
                if let Some(e) = fs::read_dir(d).into_iter().flatten().flatten().find(|e| e.file_name().to_string_lossy().to_lowercase() == n) {
                    return e.path();
                }
            }
        }
        p
    }
    fn info_of(&self, p: &PathBuf) -> Result<Info> {
        let m = fs::metadata(p).map_err(status)?;
        let a = self.global.attrs.lock().unwrap().get(p).copied().unwrap_or(if m.is_dir() { 0 } else { 0x20 });
        let ea_size = self.global.eas.lock().unwrap().get(p).map_or(0, |v| v.iter().map(|e| 5 + e.0.len() + e.2.len()).sum::<usize>() as u32);
        let size = if m.is_dir() { 0 } else { m.len() };
        Ok(Info { size, alloc: size.next_multiple_of(4096), attrs: a | if m.is_dir() { 0x10 } else { 0 }, created: filetime(m.created()), accessed: filetime(m.accessed()), written: filetime(m.modified()), id: m.ino(), ea_size })
    }
    fn data(&self, h: u64) -> Result<&fs::File> {
        self.files.get(&h).and_then(|f| f.file.as_ref()).ok_or(INVALID_HANDLE)
    }
    /// `h` changed its file.
    fn tell(&self, h: u64) {
        let mut g = self.global.open.lock().unwrap();
        let Some((path, by)) = g.1.iter().find(|x| x.id == h).map(|x| (x.path.clone(), x.lease)) else { return };
        for x in g.1.iter_mut().filter(|x| x.path == path && x.lease.1 != 0 && x.lease != by) {
            self.global.changed.lock().unwrap().push(core::mem::take(&mut x.lease));
        }
    }
    fn at(&self, h: u64) -> Result<PathBuf> {
        self.files.get(&h).map(|f| f.path.clone()).ok_or(INVALID_HANDLE)
    }
}

fn overlap(a: (u64, u64), b: (u64, u64)) -> bool {
    a.0 < b.0.saturating_add(b.1) && b.0 < a.0.saturating_add(a.1)
}

impl Host for StdHost {
    fn now(&self) -> u64 {
        filetime(Ok(SystemTime::now()))
    }
    fn random(&self, b: &mut [u8]) {
        fs::File::open("/dev/urandom").unwrap().read_exact(b).unwrap();
    }
    fn name(&self) -> String {
        "RS2SRV".into()
    }
    fn domain(&self) -> String {
        "WORKGROUP".into()
    }
    fn guid(&self) -> [u8; 16] {
        [0x52; 16]
    }
    fn password(&self, user: &str) -> Option<[u8; 16]> {
        (user.to_ascii_lowercase() == "rs2").then(|| password_hash("secret"))
    }
    fn logged_on(&mut self, id: u64, _user: &str, _station: &str, previous: u64) {
        let mut s = self.global.sessions.lock().unwrap();
        if let Some(old) = s.remove(&previous) {
            let _ = old.shutdown(Shutdown::Both);
        }
        s.insert(id, self.stream.try_clone().unwrap());
    }
    fn logged_off(&mut self, id: u64) {
        self.global.sessions.lock().unwrap().remove(&id);
    }
    fn shares(&self) -> Vec<Share> {
        [("DATA", Kind::Disk, "Test data"), ("RO", Kind::Disk, "to read"), ("LPT", Kind::Printer, "a printer"), ("HIDDEN", Kind::Disk, "not for you")]
            .map(|(n, kind, r)| Share { name: n.into(), kind, remark: r.into() })
            .into()
    }
    fn access(&self, share: &str, _user: &str) -> Access {
        match share {
            "HIDDEN" => Access::None,
            "RO" => Access::Read,
            _ => Access::Full,
        }
    }
    fn open(&mut self, o: &Open) -> Result<Opened> {
        let p = self.path(o.share, o.path);
        let old = fs::metadata(&p).ok();
        if old.is_none() && !p.parent().unwrap().is_dir() {
            return Err(OBJECT_PATH_NOT_FOUND);
        }
        let mut g = self.global.open.lock().unwrap();
        let action = match (&old, o.disposition) {
            (None, Disposition::Open | Disposition::Overwrite) => return Err(OBJECT_NAME_NOT_FOUND),
            (Some(_), Disposition::Create) => return Err(OBJECT_NAME_COLLISION),
            (None, _) => 2,
            (Some(m), _) if m.is_dir() && o.dir == Some(false) => return Err(FILE_IS_A_DIRECTORY),
            (Some(m), _) if m.is_file() && o.dir == Some(true) => return Err(NOT_A_DIRECTORY),
            (Some(_), Disposition::Open | Disposition::OpenIf) => 1,
            (Some(_), _) => 3,
        };
        let dir = old.as_ref().map_or(o.dir == Some(true), |m| m.is_dir());
        if dir {
            if old.is_none() {
                fs::create_dir(&p).map_err(status)?;
            }
        } else {
            let a = self.global.attrs.lock().unwrap().get(&p).copied().unwrap_or(0);
            if o.write && a & 1 != 0 {
                return Err(ACCESS_DENIED);
            }
            let clash = |h: &Held| h.path == p && (o.read && !h.share_read || o.write && !h.share_write || h.read && !o.share_read || h.write && !o.share_write);
            if (o.read || o.write) && g.1.iter().any(clash) {
                return Err(SHARING_VIOLATION);
            }
        }
        let file = if dir || !(o.read || o.write || action > 1) {
            None
        } else {
            Some(fs::OpenOptions::new().read(true).write(true).create(true).truncate(action == 3).open(&p).map_err(status)?)
        };
        if action == 2 && !o.eas.is_empty() {
            self.global.eas.lock().unwrap().insert(p.clone(), o.eas.to_vec());
        }
        g.0 += 1;
        let id = g.0;
        if o.read || o.write {
            g.1.push(Held { id, path: p.clone(), read: o.read, write: o.write, share_read: o.share_read, share_write: o.share_write, locks: Vec::new(), lease: (0, 0) });
        }
        drop(g);
        if action == 3 {
            self.tell(id);
        }
        let info = self.info_of(&p)?;
        self.files.insert(id, Handle { path: p, root: self.dir.join(o.share.to_lowercase()), file, delete: false });
        Ok(Opened { handle: id, info, action })
    }
    fn print(&mut self, _share: &str, user: &str) -> Result<u64> {
        let n = {
            let mut j = self.global.jobs.lock().unwrap();
            *j += 1;
            *j
        };
        let p = self.dir.join("lpt").join(format!("job{n}-{user}.prn"));
        let f = fs::File::create(&p).map_err(status)?;
        let id = 1 << 40 | n as u64;
        self.files.insert(id, Handle { path: p.clone(), root: p, file: Some(f), delete: false });
        Ok(id)
    }
    fn close(&mut self, h: u64) {
        self.global.open.lock().unwrap().1.retain(|x| x.id != h);
        if let Some(f) = self.files.remove(&h) {
            if f.delete {
                let _ = if f.path.is_dir() { fs::remove_dir(&f.path) } else { fs::remove_file(&f.path) };
                self.global.attrs.lock().unwrap().remove(&f.path);
                self.global.eas.lock().unwrap().remove(&f.path);
            }
        }
    }
    fn read(&mut self, h: u64, at: u64, len: usize) -> Result<Vec<u8>> {
        let mut v = vec![0; len];
        let n = self.data(h)?.read_at(&mut v, at).map_err(status)?;
        v.truncate(n);
        let g = self.global.open.lock().unwrap();
        let p = &self.files[&h].path;
        if g.1.iter().any(|x| x.path == *p && x.id != h && x.locks.iter().any(|l| !l.2 && overlap((l.0, l.1), (at, len as u64)))) {
            return Err(FILE_LOCK_CONFLICT);
        }
        Ok(v)
    }
    fn write(&mut self, h: u64, at: u64, data: &[u8]) -> Result<()> {
        let r = self.data(h)?.write_all_at(data, at).map_err(status);
        self.tell(h);
        r
    }
    fn flush(&mut self, _h: u64) -> Result<()> {
        Ok(())
    }
    fn info(&mut self, h: u64) -> Result<Info> {
        self.info_of(&self.at(h)?)
    }
    fn set_basic(&mut self, h: u64, b: &Basic) -> Result<()> {
        let p = self.at(h)?;
        if let Some(a) = b.attrs {
            self.global.attrs.lock().unwrap().insert(p.clone(), a);
        }
        if b.written != 0 {
            let t = UNIX_EPOCH + Duration::from_nanos((b.written - smb::FILETIME_1970) * 100);
            fs::File::open(&p).and_then(|f| f.set_times(fs::FileTimes::new().set_modified(t))).map_err(status)?;
        }
        Ok(())
    }
    fn set_size(&mut self, h: u64, size: u64) -> Result<()> {
        let r = self.data(h)?.set_len(size).map_err(status);
        self.tell(h);
        r
    }
    fn rename(&mut self, h: u64, to: &str, replace: bool) -> Result<()> {
        let from = self.at(h)?;
        let mut p = self.files[&h].root.clone();
        p.extend(to.split('\\').map(real));
        // Another file, not this one in another case.
        if fs::metadata(&p).is_ok_and(|m| m.ino() != fs::metadata(&from).unwrap().ino()) && !replace {
            return Err(OBJECT_NAME_COLLISION);
        }
        fs::rename(&from, &p).map_err(status)?;
        for x in self.global.open.lock().unwrap().1.iter_mut().filter(|x| x.id == h) {
            x.path = p.clone();
        }
        self.files.get_mut(&h).unwrap().path = p;
        Ok(())
    }
    fn set_delete(&mut self, h: u64, delete: bool) -> Result<()> {
        let p = self.at(h)?;
        if delete && self.info_of(&p)?.attrs & 1 != 0 {
            return Err(CANNOT_DELETE);
        }
        if delete && p.is_dir() && fs::read_dir(&p).map_err(status)?.next().is_some() {
            return Err(DIRECTORY_NOT_EMPTY);
        }
        self.files.get_mut(&h).unwrap().delete = delete;
        Ok(())
    }
    fn list(&mut self, h: u64) -> Result<Vec<Entry>> {
        let p = self.at(h)?;
        let mut v = Vec::new();
        for e in fs::read_dir(p).map_err(status)?.flatten() {
            v.push(Entry { name: ours(&e.file_name().to_string_lossy()), info: self.info_of(&e.path())? });
        }
        Ok(v)
    }
    fn volume(&mut self, _share: &str) -> Result<Volume> {
        Ok(Volume { label: "TESTVOL".into(), serial: 0x1234_5678, total: 100 << 30, free: 60 << 30, unit: 4096 })
    }
    fn lock(&mut self, h: u64, at: u64, len: u64, shared: bool) -> Result<()> {
        let p = self.at(h)?;
        let mut g = self.global.open.lock().unwrap();
        let clash = |x: &Held| x.path == p && x.locks.iter().any(|l| overlap((l.0, l.1), (at, len)) && !(shared && l.2));
        if g.1.iter().any(clash) {
            return Err(LOCK_NOT_GRANTED);
        }
        g.1.iter_mut().find(|x| x.id == h).ok_or(INVALID_HANDLE)?.locks.push((at, len, shared));
        drop(g);
        self.tell(h);
        Ok(())
    }
    fn unlock(&mut self, h: u64, at: u64, len: u64) -> Result<()> {
        let mut g = self.global.open.lock().unwrap();
        let l = &mut g.1.iter_mut().find(|x| x.id == h).ok_or(INVALID_HANDLE)?.locks;
        let i = l.iter().position(|l| (l.0, l.1) == (at, len)).ok_or(0xC000_007Eu32)?;
        l.remove(i);
        Ok(())
    }
    fn lease(&mut self, h: u64, id: u32) -> bool {
        let mut g = self.global.open.lock().unwrap();
        let Some(path) = g.1.iter().find(|x| x.id == h).map(|x| x.path.clone()) else { return false };
        if g.1.iter().any(|x| x.path == path && x.id != h && !x.locks.is_empty()) {
            return false;
        }
        g.1.iter_mut().find(|x| x.id == h).unwrap().lease = (self.me, id);
        true
    }
    fn changed(&mut self) -> Vec<u32> {
        let mut v = Vec::new();
        self.global.changed.lock().unwrap().retain(|x| {
            if x.0 == self.me {
                v.push(x.1);
            }
            x.0 != self.me
        });
        v
    }
    fn eas(&mut self, h: u64) -> Result<Vec<Ea>> {
        let p = self.at(h)?;
        Ok(self.global.eas.lock().unwrap().get(&p).cloned().unwrap_or_default())
    }
    fn set_eas(&mut self, h: u64, eas: &[Ea]) -> Result<()> {
        let p = self.at(h)?;
        let mut g = self.global.eas.lock().unwrap();
        let v = g.entry(p).or_default();
        for e in eas {
            v.retain(|x| !x.0.eq_ignore_ascii_case(&e.0));
            if !e.2.is_empty() {
                v.push(e.clone());
            }
        }
        Ok(())
    }
}

/// The folders of a fresh test directory.
pub fn prepare(dir: &PathBuf) {
    for d in ["data", "ro", "lpt", "hidden"] {
        fs::create_dir_all(dir.join(d)).unwrap();
    }
    fs::write(dir.join("ro/readme.txt"), "read only\n").unwrap();
    fs::write(dir.join("data/hello.txt"), "Hello\n").unwrap();
    // Not to be reached through a share.
    fs::write(dir.join("outside.txt"), "outside\n").unwrap();
}

/// DUMP=1 shows the messages.
fn dump(what: &str, m: &[u8]) {
    if std::env::var_os("DUMP").is_some() {
        let h: String = m.iter().take(700).map(|b| format!("{b:02x}")).collect();
        eprintln!("{what} cmd={} status={:08x} {h}", m.get(12).unwrap_or(&0), m.get(8..12).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap())));
    }
}

fn serve(mut s: TcpStream, dir: PathBuf, global: Arc<Global>, opt: Options) {
    let me = {
        let mut n = global.conns.lock().unwrap();
        *n += 1;
        *n
    };
    let host = StdHost { dir, global, stream: s.try_clone().unwrap(), files: HashMap::new(), me };
    let _ = s.set_nodelay(true);
    let mut c = Conn::new(host, opt);
    let mut inp = Vec::new();
    let mut buf = vec![0u8; 256 << 10];
    'all: loop {
        while inp.len() >= 4 {
            let n = u32::from_be_bytes([0, inp[1], inp[2], inp[3]]) as usize;
            if inp[0] != 0 || n > c.max_frame() {
                eprintln!("server: a frame of {n} bytes");
                break 'all;
            }
            if inp.len() < 4 + n {
                break;
            }
            let rest = inp.split_off(4 + n);
            let m = std::mem::replace(&mut inp, rest).split_off(4);
            dump("in ", &m);
            match c.input(m) {
                Ok(v) => {
                    for m in v {
                        dump("out", &m);
                        if s.write_all(&frame(&m)).is_err() {
                            break 'all;
                        }
                    }
                }
                Err(_) => {
                    eprintln!("server: broken connection");
                    break 'all;
                }
            }
        }
        for m in c.breaks() {
            dump("brk", &m);
            if s.write_all(&frame(&m)).is_err() {
                break 'all;
            }
        }
        let _ = s.set_read_timeout(Some(Duration::from_millis(5)));
        match s.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => inp.extend_from_slice(&buf[..n]),
            Err(e) if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {
                for m in c.poll() {
                    if s.write_all(&frame(&m)).is_err() {
                        break 'all;
                    }
                }
            }
            Err(_) => break,
        }
    }
    c.end();
    let _ = s.shutdown(Shutdown::Both);
}

/// Serve `dir` on `addr`; the port.
pub fn start(dir: PathBuf, addr: &str, opt: Options) -> u16 {
    prepare(&dir);
    let l = TcpListener::bind(addr).unwrap();
    let port = l.local_addr().unwrap().port();
    let global = Arc::new(Global::default());
    std::thread::spawn(move || {
        for s in l.incoming().flatten() {
            let (d, g) = (dir.clone(), global.clone());
            std::thread::spawn(move || serve(s, d, g, opt));
        }
    });
    port
}
