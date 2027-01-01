//! What CONTAINE.EXE asks of the kernel: Rs2Linux (RS2API 740).
//!
//! `Rs2Linux(op, pIn, cbIn, pOut, cbOut, pcbActual)`. Numbers are
//! little-endian; a configuration is a row of records: a kind (byte), a
//! length (32 bits), the bytes. A result other than 0 is an OS/2 error, or
//! [`ERROR`] plus a Linux one.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU32, Ordering};

use linux_support::disk::AWAY;
use linux_support::errno::*;
use linux_support::fs::{Who, ROOT};
use linux_support::tar::Unpacker;

use super::file::{Fd, Files, Kind, OpenFile, Pipe, O_RDWR, O_WRONLY};
use super::restart::{self, Policy, STARTING};
use super::saved::{self, Keep, Saved, SAVED};
use super::signal::{self, Info};
use super::tty::Tty;
use super::volume::{self, VOLUMES};
use super::vfs::{self, Cred, Dirs, FileSys, Held, Node, View};
use super::{exec, new_proc, new_task, sched, wait_on, Container, NewProc, Notify, Port, Proc, Res, Spec, CONTAINERS};
use crate::api::{err, Ctx};
use crate::sync::{Mutex, SpinLock};

const ERROR: u32 = 0x4c00;
/// Output a container keeps for who reads it later.
const LOG_MAX: usize = 4 << 20;

/// What a container wrote.
pub struct Log {
    st: SpinLock<LogState>,
    pub note: Notify,
}

#[derive(Default)]
struct LogState {
    /// The number of the first record still here.
    first: u64,
    records: VecDeque<(u8, Vec<u8>)>,
    bytes: usize,
}

impl Log {
    fn new() -> Arc<Log> {
        Arc::new(Log { st: SpinLock::new(LogState::default()), note: Notify::new() })
    }

    pub fn put(&self, stream: u8, data: &[u8]) {
        if data.is_empty() {
            return;
        }
        for d in data.chunks(32768) {
            let old = {
                let mut s = self.st.lock();
                s.bytes += d.len();
                s.records.push_back((stream, d.to_vec()));
                let mut old = Vec::new();
                while s.bytes > LOG_MAX {
                    if let Some(r) = s.records.pop_front() {
                        s.bytes -= r.1.len();
                        s.first += 1;
                        old.push(r);
                    }
                }
                old
            };
            drop(old);
        }
        self.note.fire();
    }

    /// The records from number `from` on that fit in `room`, and the next
    /// number.
    fn get(&self, from: u64, room: usize) -> (u64, Vec<u8>) {
        let s = self.st.lock();
        let mut n = from.clamp(s.first, s.first + s.records.len() as u64);
        let mut out = Vec::new();
        while let Some((stream, d)) = s.records.get((n - s.first) as usize) {
            if out.len() + 5 + d.len() > room {
                break;
            }
            out.push(*stream);
            out.extend_from_slice(&(d.len() as u32).to_le_bytes());
            out.extend_from_slice(d);
            n += 1;
        }
        (n, out)
    }
}

impl Log {
    /// The number of the next record.
    pub fn end(&self) -> u64 {
        let s = self.st.lock();
        s.first + s.records.len() as u64
    }

    /// Records from number `from` on, `room` bytes or a little more, and
    /// the next number.
    pub fn from(&self, from: u64, room: usize) -> (u64, Vec<(u8, Vec<u8>)>) {
        let s = self.st.lock();
        let from = from.max(s.first);
        let mut left = room;
        let l: Vec<_> = s.records.iter().skip((from - s.first) as usize).take_while(|r| {
                let more = left > 0;
                left = left.saturating_sub(r.1.len() + 8);
                more
            }).cloned().collect();
        (from + l.len() as u64, l)
    }
}

/// A program's connections to the outside.
pub struct Stdio {
    pub log: Arc<Log>,
    /// The end that is written to.
    stdin: SpinLock<Option<Arc<OpenFile>>>,
    pub tty: Option<Arc<Tty>>,
}

impl Stdio {
    fn new(spec: &Spec, index: u32, c: alloc::sync::Weak<Container>) -> (Stdio, Option<Arc<OpenFile>>) {
        let log = Log::new();
        if spec.tty {
            let tty = Tty::new(index, Some(log.clone()), c);
            return (Stdio { log, stdin: SpinLock::new(None), tty: Some(tty) }, None);
        }
        let (r, w) = if spec.stdin {
            let p = Pipe::new(None);
            (Some(p.end(true, false, 0)), Some(p.end(false, true, 0)))
        } else {
            (None, None)
        };
        (Stdio { log, stdin: SpinLock::new(w), tty: None }, r)
    }

    /// Descriptors 0 to 2.
    fn files(&self, stdin: Option<Arc<OpenFile>>) -> Files {
        let mut f = Files::default();
        let mut put = |n: usize, file| drop(f.put(n, Fd { file, cloexec: false }));
        if let Some(t) = &self.tty {
            t.opened(1);
            let o = OpenFile::new(Kind::Tty(t.clone()), O_RDWR);
            (0..3).for_each(|n| put(n, o.clone()));
        } else {
            put(0, stdin.unwrap_or_else(|| OpenFile::new(Kind::Null, O_RDWR)));
            put(1, OpenFile::new(Kind::Log(self.log.clone(), 1), O_WRONLY));
            put(2, OpenFile::new(Kind::Log(self.log.clone(), 2), O_WRONLY));
        }
        f
    }
}

/// A program started in a running container.
pub struct Exec {
    id: u32,
    io: Stdio,
    pid: AtomicI32,
    ended: SpinLock<Option<i32>>,
}

impl Exec {
    pub fn done(&self, status: i32) {
        *self.ended.lock() = Some(status);
        self.io.log.note.fire();
    }
}

struct Image {
    name: String,
    fs: Arc<FileSys>,
    layer: Mutex<Unpacker>,
    done: AtomicBool,
    /// The OS/2 process that unpacks it.
    by: u32,
}

static IMAGES: SpinLock<BTreeMap<u32, Arc<Image>>> = SpinLock::new(BTreeMap::new());
/// Programs started with "exec", by container and their own number.
static EXECS: SpinLock<BTreeMap<(u32, u32), Arc<Exec>>> = SpinLock::new(BTreeMap::new());

static NEXT: AtomicU32 = AtomicU32::new(1);

fn new_id() -> u32 {
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Numbers below this one are taken.
pub fn not_before(n: u32) {
    NEXT.fetch_max(n, Ordering::Relaxed);
}

/// Whether a container has never been started.
pub fn fresh(id: u32) -> bool {
    FIRST.lock().contains_key(&id)
}

fn u32_at(b: &[u8], o: usize) -> Res<u32> {
    Ok(u32::from_le_bytes(b.get(o..o + 4).ok_or(EINVAL)?.try_into().unwrap()))
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

/// A configuration's records.
#[derive(Default)]
struct Config {
    spec: Spec,
    hostname: Vec<u8>,
    name: String,
    image: u32,
    image_name: String,
    ports: Vec<Port>,
    stop_signal: i32,
    /// (volume, path, read-only, its file)
    volumes: Vec<(String, Vec<u8>, bool, String)>,
    /// The directory for files of a container that is not to stay.
    scratch: String,
    /// The one for a container's that is.
    lasting: String,
    /// The image's name for the kernel, and its file.
    image_file: (String, String),
    policy: Policy,
}

/// What a configuration says of starting again.
pub fn policy(b: &[u8]) -> Policy {
    Config::parse(b).map_or(Policy::No, |k| k.policy)
}

/// Whether a configuration can be read.
pub fn valid(b: &[u8]) -> bool {
    Config::parse(b).is_ok_and(|k| !k.spec.args.is_empty())
}

impl Config {
    fn parse(b: &[u8]) -> Res<Config> {
        let mut c = Config { stop_signal: 15, ..Default::default() };
        let mut o = 0;
        while o < b.len() {
            let kind = b[o];
            let n = u32_at(b, o + 1)? as usize;
            let d = b.get(o + 5..(o + 5).checked_add(n).ok_or(EINVAL)?).ok_or(EINVAL)?;
            o += 5 + n;
            match kind {
                1 => c.spec.args.push(d.to_vec()),
                2 => c.spec.env.push(d.to_vec()),
                3 => c.spec.cwd = d.to_vec(),
                4 => c.spec.user = d.to_vec(),
                5 => c.spec.tty = true,
                6 => c.spec.stdin = true,
                7 => c.hostname = d.iter().take(63).copied().collect(),
                8 => c.name = text(d),
                9 => {
                    let p = |o: usize| d.get(o..o + 2).map(|b| u16::from_le_bytes([b[0], b[1]])).ok_or(EINVAL);
                    c.ports.push(Port { udp: p(0)? != 0, inside: p(2)?, outside: p(4)? });
                }
                10 => c.stop_signal = u32_at(d, 0)? as i32,
                11 => c.image = u32_at(d, 0)?,
                12 => c.image_name = text(d),
                13 => {
                    let mut f = d.split(|&b| b == 0);
                    let (n, p) = (f.next().ok_or(EINVAL)?, f.next().ok_or(EINVAL)?);
                    if p.first() != Some(&b'/') || p.len() < 2 {
                        return Err(EINVAL);
                    }
                    c.volumes.push((text(n), p.to_vec(), f.next() == Some(b"ro"), text(f.next().unwrap_or(b""))));
                }
                14 => c.scratch = text(d),
                15 => c.lasting = text(d),
                16 => c.image_file = named(d)?,
                17 => c.policy = Policy::new(u32_at(d, 0)?, u32_at(d, 4)?)?,
                _ => return Err(EINVAL),
            }
        }
        Ok(c)
    }
}

/// A container; one from before the last start is made ready.
pub fn container(id: u32) -> Res<Arc<Container>> {
    if let Some(c) = CONTAINERS.lock().get(&id) {
        return Ok(c.clone());
    }
    let _g = volume::OPENING.lock();
    if let Some(c) = CONTAINERS.lock().get(&id) {
        return Ok(c.clone());
    }
    let s = SAVED.lock().get(&id).cloned().ok_or(ESRCH)?;
    let c = reopen(id, &s)?;
    let (mut all, mut old) = (CONTAINERS.lock(), SAVED.lock());
    all.insert(id, c.clone());
    old.remove(&id);
    Ok(c)
}

/// The number and the files of the unpacked image `name`, if it is there.
/// (OPENING is held.)
fn image(name: String, file: &str) -> Res<Option<(u32, Arc<Image>)>> {
    let known = IMAGES.lock().iter().find(|(_, i)| i.name == name).map(|(&n, i)| (n, i.clone()));
    if let Some((n, i)) = known {
        return Ok(i.done.load(Ordering::Acquire).then_some((n, i)));
    }
    let Some(fs) = volume::open(&name, file, true, None)? else { return Ok(None) };
    let i = Arc::new(Image { name, fs, layer: Mutex::new(Unpacker::new()), done: AtomicBool::new(true), by: 0 });
    let id = new_id();
    IMAGES.lock().insert(id, i.clone());
    Ok(Some((id, i)))
}

/// Whether a container from before the last start has the image or volume.
fn wanted(f: impl Fn(&Config) -> bool) -> bool {
    let l: Vec<Arc<Saved>> = SAVED.lock().values().cloned().collect();
    l.iter().any(|s| Config::parse(&s.config).is_ok_and(|k| f(&k)))
}

fn create(b: &[u8]) -> Res<u32> {
    let mut k = Config::parse(b)?;
    if k.spec.args.is_empty() {
        return Err(EINVAL);
    }
    if !k.lasting.is_empty() {
        saved::restore(&k.lasting)?;
    }
    let image = IMAGES.lock().get(&k.image).cloned().filter(|i| i.done.load(Ordering::Acquire)).ok_or(ENOENT)?;
    let opening = volume::OPENING.lock();
    let id = new_id();
    let auto = k.name.is_empty();
    if auto {
        k.name = format!("c{id}");
    }
    let name = k.name.clone();
    if CONTAINERS.lock().values().any(|c| c.name == name) || wanted(|k| k.name == name) {
        return Err(EEXIST);
    }
    // What is kept has the names that were chosen here.
    let mut config = b.to_vec();
    let mut add = |kind: u8, d: &[u8]| {
        config.push(kind);
        config.extend_from_slice(&(d.len() as u32).to_le_bytes());
        config.extend_from_slice(d);
    };
    if auto {
        add(8, k.name.as_bytes());
    }
    if k.hostname.is_empty() {
        k.hostname = format!("rs2-{id}").into_bytes();
        add(7, &k.hostname);
    }
    let dir = k.lasting.clone();
    let mut made = Vec::new();
    let r = (|| {
        let root = if dir.is_empty() {
            volume::scratch(&k.scratch, Some(image.fs.clone()))?
        } else {
            let (n, f) = saved::layer(&dir, id, None);
            volume::create(&n, &f, false, Some(image.fs.clone()))?
        };
        made.push(root.clone());
        let volumes = volumes(id, &k, &root, false, &mut made)?;
        let mark = image.fs.store.as_ref().map_or(0, |s| s.mark);
        let c = furnished(id, k, root, volumes, super::real_ns(), |created, _| {
            if dir.is_empty() {
                return Ok(None);
            }
            made.iter().try_for_each(|f| f.complete())?;
            Keep::new(&dir, id, created, mark, &config).map(Some)
        })?;
        CONTAINERS.lock().insert(id, c);
        Ok(id)
    })();
    if r.is_err() {
        FIRST.lock().remove(&id);
        doom(&made);
    }
    drop(made);
    drop(opening);
    volume::empty_trash();
    r
}

/// The files of these go when nobody has them any more.
fn doom(l: &[Arc<FileSys>]) {
    l.iter().filter_map(|f| f.store.as_ref()).for_each(|s| s.doomed.store(true, Ordering::Relaxed));
}

/// A container from before the last start. (OPENING is held.)
fn reopen(id: u32, s: &Saved) -> Res<Arc<Container>> {
    if !super::frame::init() {
        return Err(ENOMEM);
    }
    let k = Config::parse(&s.config)?;
    let (key, file) = &k.image_file;
    let (_, image) = image(key.clone(), file)?.ok_or(ESTALE)?;
    if image.fs.store.as_ref().map_or(0, |x| x.mark) != s.mark {
        return Err(ESTALE);
    }
    let (n, f) = saved::layer(&s.dir, id, None);
    let root = volume::open(&n, &f, false, Some(image.fs.clone()))?.ok_or(ESTALE)?;
    let volumes = volumes(id, &k, &root, true, &mut Vec::new())?;
    let c = furnished(id, k, root, volumes, s.created, |_, log| Ok(Some(Keep::old(&s.dir, id, log))));
    if s.ended.is_some() || c.is_err() {
        // (Started again, it gets a new one.)
        let first = FIRST.lock().remove(&id);
        drop(first);
    }
    let c = c?;
    *c.ended.lock() = s.ended;
    c.again.lock().by_hand = s.by_hand;
    *c.policy.lock() = s.policy;
    Ok(c)
}

/// The volumes a configuration names, opened or made. (OPENING is held.)
fn volumes(id: u32, k: &Config, root: &Arc<FileSys>, old: bool, made: &mut Vec<Arc<FileSys>>) -> Res<Vec<(Vec<u8>, Arc<FileSys>, bool)>> {
    let mut volumes = Vec::new();
    for (i, (name, path, ro, file)) in k.volumes.iter().enumerate() {
        let own = name.is_empty();
        let known = VOLUMES.lock().get(name).cloned().filter(|_| !own);
        let (n, f) = match own {
            true if k.lasting.is_empty() => Default::default(),
            true => saved::layer(&k.lasting, id, Some(i)),
            false => (name.clone(), file.clone()),
        };
        let v = match known {
            Some(v) => v,
            None => {
                let there = if own && !old { None } else { volume::open(&n, &f, false, None)? };
                let v = match there {
                    Some(v) => v,
                    None if own && old => return Err(ESTALE),
                    None => {
                        let v = if n.is_empty() { volume::scratch(&k.scratch, None)? } else { volume::create(&n, &f, false, None)? };
                        if own {
                            made.push(v.clone());
                        }
                        // A new volume starts with what the image has there.
                        copy_tree(root, path, &v)?;
                        if !own {
                            v.complete()?;
                        }
                        v
                    }
                };
                if !own {
                    VOLUMES.lock().insert(name.clone(), v.clone());
                }
                v
            }
        };
        volumes.push((path.clone(), v, *ro));
    }
    Ok(volumes)
}

/// A container of its files. `keep` gets when it was made, and its log.
fn furnished(id: u32, k: Config, root: Arc<FileSys>, volumes: Vec<(Vec<u8>, Arc<FileSys>, bool)>, created: i64, keep: impl FnOnce(i64, &Log) -> Res<Option<Keep>>) -> Res<Arc<Container>> {
    let (mounts, dev) = vfs::furnish(&root, &k.hostname, volumes)?;
    let mut failed = None;
    let c = Arc::new_cyclic(|me| {
        let (io, stdin) = Stdio::new(&k.spec, 0, me.clone());
        FIRST.lock().insert(id, stdin);
        let keep = keep(created, &io.log).unwrap_or_else(|e| {
            failed = Some(e);
            None
        });
        Container {
            id,
            name: k.name,
            image: k.image_name,
            hostname: SpinLock::new(k.hostname),
            root: Node::Mem(Held::new(&root, ROOT)),
            mounts: SpinLock::new(mounts),
            dev,
            procs: SpinLock::new(BTreeMap::new()),
            next_pid: AtomicI32::new(1),
            io,
            keep,
            policy: SpinLock::new(k.policy),
            again: SpinLock::new(Default::default()),
            spec: k.spec,
            stop_signal: k.stop_signal,
            ports: k.ports,
            volumes: k.volumes.into_iter().map(|(n, p, ro, _)| (n, p, ro)).collect(),
            ended: SpinLock::new(None),
            note: Notify::new(),
            started: created,
            stopped_at: AtomicI64::new(0),
            unix: SpinLock::new(BTreeMap::new()),
            fifos: SpinLock::new(BTreeMap::new()),
            shm: SpinLock::new(Default::default()),
            ptys: SpinLock::new(BTreeMap::new()),
        }
    });
    if let Some(e) = failed {
        return Err(e);
    }
    if let Some(t) = &c.io.tty {
        t.enter(&c)?;
    }
    Ok(c)
}

/// The reading ends of containers' standard input, until they are started.
static FIRST: SpinLock<BTreeMap<u32, Option<Arc<OpenFile>>>> = SpinLock::new(BTreeMap::new());

/// Copy the directory `path` of `from`, with all below it, to the root of
/// the empty `to`.
fn copy_tree(from: &Arc<FileSys>, path: &[u8], to: &Arc<FileSys>) -> Res<()> {
    use linux_support::fs::mode;
    let top = match from.fs.lock().find(path) {
        Ok(i) => i,
        Err(_) => return Ok(()),
    };
    let mut todo = alloc::vec![(top, ROOT)];
    let mut b = super::buffer(65536)?;
    while let Some((a, z)) = todo.pop() {
        let st = from.fs.lock().stat(a)?;
        if !st.is_dir() {
            continue;
        }
        {
            let mut g = to.fs.lock();
            g.chown(z, Some(st.uid), Some(st.gid), st.ctime)?;
            g.chmod(z, st.mode, st.ctime)?;
        }
        let l = from.fs.lock().list(a, None, usize::MAX)?;
        for (name, i, _) in l {
            let s = from.fs.lock().stat(i)?;
            let who = Who { uid: s.uid, gid: s.gid, now: s.mtime };
            if s.is_dir() {
                let d = to.fs.lock().mkdir(z, &name, s.mode, who)?;
                todo.push((i, d));
            } else if s.is_link() {
                let t = from.fs.lock().readlink(i)?;
                to.fs.lock().symlink(z, &name, &t, who)?;
            } else {
                let f = to.fs.lock().create(z, &name, s.mode, s.rdev, who)?;
                let mut o = 0;
                while s.mode & mode::FMT == mode::REG && o < s.size {
                    let n = from.read(i, o, &mut b)?;
                    if n == 0 {
                        break;
                    }
                    to.write(f, o, &b[..n], s.mtime)?;
                    o += n as u64;
                }
            }
        }
    }
    Ok(())
}

/// Who a "user[:group]" is: the credentials and the home directory.
fn user(root: &Arc<FileSys>, who: &[u8]) -> Res<(Cred, Vec<u8>)> {
    let mut f = who.splitn(2, |&b| b == b':');
    let (u, g) = (f.next().unwrap_or(b""), f.next());
    let u = if u.is_empty() { &b"0"[..] } else { u };
    let num = |b: &[u8]| core::str::from_utf8(b).ok().and_then(|s| s.parse::<u32>().ok());
    let known = vfs::account(root, b"/etc/passwd", u);
    let (uid, mut gid) = known.or_else(|| num(u).map(|n| (n, 0))).ok_or(ENOENT)?;
    let passwd = vfs::small_file(root, b"/etc/passwd").unwrap_or_default();
    let line = passwd.split(|&b| b == b'\n').map(|l| l.split(|&b| b == b':').collect::<Vec<_>>()).find(|l| l.get(2).and_then(|n| num(n)) == Some(uid));
    let home = line.as_ref().and_then(|l| l.get(5)).map_or(b"/".to_vec(), |h| h.to_vec());
    let mut groups = match (&line, g) {
        (Some(l), None) => vfs::groups_of(root, l[0]),
        _ => Vec::new(),
    };
    if let Some(g) = g {
        gid = vfs::account(root, b"/etc/group", g).map(|a| a.0).or_else(|| num(g)).ok_or(ENOENT)?;
    }
    groups.push(gid);
    groups.sort_unstable();
    groups.dedup();
    Ok((Cred { uid, euid: uid, suid: uid, gid, egid: gid, sgid: gid, groups }, home))
}

/// Start a program in a container: its first, or one from outside.
fn launch(c: &Arc<Container>, spec: &Spec, io: &Stdio, stdin: Option<Arc<OpenFile>>, outside: Option<Arc<Exec>>) -> Res<Arc<Proc>> {
    if !super::frame::init() {
        return Err(ENOMEM);
    }
    let Node::Mem(root) = &c.root else { return Err(EINVAL) };
    let (cred, home) = user(&root.fs, &spec.user)?;
    let mut env = spec.env.clone();
    let has = |env: &[Vec<u8>], n: &[u8]| env.iter().any(|e| e.starts_with(n));
    let mut add = |n: &[u8], v: &[u8]| {
        if !has(&env, n) {
            env.push([n, v].concat());
        }
    };
    add(b"PATH=", b"/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin");
    add(b"HOSTNAME=", &c.hostname.lock());
    add(b"HOME=", &home);
    if spec.tty {
        add(b"TERM=", b"xterm");
    }
    // The working directory is made if it is not there.
    let cwd: &[u8] = if spec.cwd.is_empty() { b"/" } else { &spec.cwd };
    let v = View { c: c.clone(), cred: cred.clone(), root: c.root.clone(), proc: None };
    let admin = View { c: c.clone(), cred: Cred::default(), root: c.root.clone(), proc: None };
    let cwd = match admin.find(&c.root, cwd, true) {
        Ok(n) => n,
        Err(ENOENT) => {
            let i = root.fs.fs.lock().make_dirs(cwd, 0o755, Who { uid: 0, gid: 0, now: super::real_ns() })?;
            Node::Mem(Held::new(&root.fs, i))
        }
        Err(e) => return Err(e),
    };
    let arg0 = spec.args[0].clone();
    let path = if arg0.contains(&b'/') {
        arg0
    } else {
        let dirs = env.iter().find_map(|e| e.strip_prefix(b"PATH=")).unwrap_or(b"");
        dirs.split(|&b| b == b':')
            .map(|d| [d, b"/", &arg0].concat())
            .find(|p| v.find(&cwd, p, true).is_ok_and(|n| n.stat(c).is_ok_and(|s| s.is_file() && v.cred.may(&s, 1).is_ok())))
            .ok_or(ENOENT)?
    };
    let node = v.find(&cwd, &path, true)?;
    let pid = c.new_pid();
    let new = NewProc {
        pid,
        ppid: 0,
        pgid: pid,
        sid: pid,
        files: io.files(stdin),
        dirs: Dirs { cwd, root: c.root.clone(), umask: 0o022 },
        cred,
        actions: [Default::default(); 64],
        exe: path.clone(),
        comm: Vec::new(),
        limits: super::sys::limits(),
        exit_signal: signal::SIGCHLD,
        outside,
    };
    let p = new_proc(c, new, None)?;
    if let Some(t) = &io.tty {
        t.adopt(&p);
    }
    let v = View { proc: Some(p.clone()), ..v };
    let made = exec::exec(&p, None, &v, node, spec.args.clone(), env, path).and_then(|f| new_task(&p, pid, f, None));
    match made {
        Ok((_, th)) => {
            sched::start(th);
            Ok(p)
        }
        Err(e) => {
            super::drop_proc(&p);
            Err(e)
        }
    }
}

fn start(id: u32) -> Res<()> {
    let c = container(id)?;
    let _g = STARTING.lock();
    run(&c, true)
}

/// For restart.rs: if it is still to be started.
pub fn start_again(c: &Arc<Container>) -> Res<()> {
    let _g = STARTING.lock();
    if !restart::pending(c) || !CONTAINERS.lock().contains_key(&c.id) {
        return Ok(());
    }
    run(c, false)
}

/// (STARTING is held.)
fn run(c: &Arc<Container>, by_hand: bool) -> Res<()> {
    let id = c.id;
    let first = FIRST.lock().remove(&id);
    let stdin = match first {
        Some(s) => s,
        // Once more: with its files as it left them.
        None => {
            if c.running() || !c.procs.lock().is_empty() {
                return Err(EBUSY);
            }
            let (r, w) = if c.spec.stdin && !c.spec.tty {
                let p = Pipe::new(None);
                (Some(p.end(true, false, 0)), Some(p.end(false, true, 0)))
            } else {
                (None, None)
            };
            let old = core::mem::replace(&mut *c.io.stdin.lock(), w);
            drop(old);
            c.unix.lock().clear();
            c.next_pid.store(1, Ordering::Relaxed);
            // Shared memory was the programs', too.
            let old = core::mem::take(&mut *c.shm.lock());
            drop(old);
            empty_shm(c);
            *c.ended.lock() = None;
            r
        }
    };
    restart::began(c, by_hand);
    let r = launch(c, &c.spec, &c.io, stdin, None);
    if let Err(e) = r {
        let status = if e == ENOENT { 127 << 8 } else { 126 << 8 };
        // (Who starts it is told; a later attempt may do better.)
        if !by_hand {
            restart::ended(c, status);
        }
        c.ended.lock().get_or_insert(status);
        c.io.log.note.fire();
        return Err(e);
    }
    // (That it ran is known after a power failure.)
    let _ = saved::save(c);
    Ok(())
}

/// Delete what the last programs left in /dev/shm.
fn empty_shm(c: &Container) {
    let mut g = c.dev.fs.lock();
    let Ok(d) = g.find(b"/shm") else { return };
    for (name, ino, _) in g.list(d, None, usize::MAX).unwrap_or_default() {
        if g.stat(ino).is_ok_and(|s| !s.is_dir()) {
            let _ = g.unlink(d, &name, super::real_ns());
        }
    }
}

fn start_exec(b: &[u8]) -> Res<u32> {
    let c = container(u32_at(b, 0)?)?;
    let mut k = Config::parse(&b[4..])?;
    // What is not said is as for the container's first program.
    let key = |e: &[u8]| e.split(|&b| b == b'=').next().unwrap_or(b"").to_vec();
    let mut env: Vec<Vec<u8>> = c.spec.env.iter().filter(|e| !k.spec.env.iter().any(|x| key(x) == key(e))).cloned().collect();
    env.append(&mut k.spec.env);
    k.spec.env = env;
    if k.spec.cwd.is_empty() {
        k.spec.cwd = c.spec.cwd.clone();
    }
    if k.spec.user.is_empty() {
        k.spec.user = c.spec.user.clone();
    }
    if k.spec.args.is_empty() || c.proc(1).is_none_or(|p| p.dead()) {
        return Err(ESRCH);
    }
    let id = new_id();
    let (io, stdin) = Stdio::new(&k.spec, 0x8000 + id, Arc::downgrade(&c));
    if let Some(t) = &io.tty {
        t.enter(&c)?;
        c.ptys.lock().insert(t.index, Arc::downgrade(t));
    }
    let x = Arc::new(Exec { id, io, pid: AtomicI32::new(0), ended: SpinLock::new(None) });
    let p = launch(&c, &k.spec, &x.io, stdin, Some(x.clone()))?;
    x.pid.store(p.pid, Ordering::Relaxed);
    EXECS.lock().insert((c.id, id), x);
    Ok(id)
}

/// The connections of a container (exec 0) or a program in it.
fn with_io<T>(c: u32, x: u32, f: impl FnOnce(&Arc<Container>, &Stdio, Option<i32>) -> T) -> Res<T> {
    let c = container(c)?;
    if x == 0 {
        // (While it is about to start again it is not over.)
        let e = c.ended.lock().filter(|_| !restart::pending(&c));
        return Ok(f(&c, &c.io, e));
    }
    let x = EXECS.lock().get(&(c.id, x)).cloned().ok_or(ESRCH)?;
    let e = *x.ended.lock();
    Ok(f(&c, &x.io, e))
}

fn read_log(b: &[u8], room: usize) -> Res<Vec<u8>> {
    let (c, x) = (u32_at(b, 0)?, u32_at(b, 4)?);
    let from = u32_at(b, 8)? as u64 | (u32_at(b, 12)? as u64) << 32;
    let ms = u32_at(b, 16)?;
    let log = with_io(c, x, |_, io, _| io.log.clone())?;
    let mut last = None;
    let r = wait_on(&log.note, Some(super::ticks_in(ms as u64 * 1_000_000)), || {
        // (The end first: what was written before it is then there.)
        let ended = with_io(c, x, |_, _, e| e)?;
        let (next, d) = log.get(from, room.saturating_sub(16).min(256 << 10));
        let quiet = d.is_empty() && ended.is_none();
        last = Some((next, ended, d));
        if quiet { Err(EAGAIN) } else { Ok(()) }
    });
    match r {
        Ok(()) | Err(EAGAIN) => {}
        Err(_) => return Err(EINTR),
    }
    let (next, ended, d) = last.ok_or(EINTR)?;
    let mut out = next.to_le_bytes().to_vec();
    // (Ended, and nothing more to read.)
    out.extend_from_slice(&((ended.is_some() && d.is_empty()) as u32).to_le_bytes());
    out.extend_from_slice(&ended.unwrap_or(0).to_le_bytes());
    out.extend_from_slice(&d);
    Ok(out)
}

fn input(b: &[u8]) -> Res<Vec<u8>> {
    let (c, x, eof) = (u32_at(b, 0)?, u32_at(b, 4)?, u32_at(b, 8)? != 0);
    let d = &b[12..];
    let n = with_io(c, x, |c, io, _| {
        if let Some(t) = &io.tty {
            t.input(c, d);
            return d.len();
        }
        let w = io.stdin.lock().clone();
        let n = match w.as_ref().map(|w| &w.kind) {
            Some(Kind::Pipe { p, .. }) => p.feed(d),
            _ => d.len(),
        };
        drop(w);
        if eof && n == d.len() {
            let w = io.stdin.lock().take();
            drop(w);
        }
        n
    })?;
    Ok((n as u32).to_le_bytes().to_vec())
}

fn list() -> Vec<u8> {
    // (None is missing while it goes from one to the other.)
    let (l, old) = {
        let (a, b) = (CONTAINERS.lock(), SAVED.lock());
        (a.values().cloned().collect::<Vec<_>>(), b.iter().map(|(&n, s)| (n, s.clone())).collect::<Vec<_>>())
    };
    let mut all = BTreeMap::new();
    let mut line = |id: u32, name: &str, image: &str, args: &[Vec<u8>], ports: &[Port], ended: Option<i32>, created: bool, again: bool, made: i64, procs: usize| {
        let cmd: Vec<String> = args.iter().map(|a| text(a)).collect();
        let ports: Vec<String> = ports.iter().map(|p| format!("{}->{}/{}", p.outside, p.inside, if p.udp { "udp" } else { "tcp" })).collect();
        let state = match ended {
            Some(_) if again => "restarting".into(),
            Some(e) => format!("exited {}", if e & 0x7f != 0 { 128 + (e & 0x7f) } else { e >> 8 & 0xff }),
            None if created => "created".into(),
            None => "running".into(),
        };
        all.insert(id, format!("{id}\t{name}\t{image}\t{state}\t{}\t{procs}\t{}\t{}\n", made / 1_000_000_000, ports.join(","), cmd.join(" ")));
    };
    for c in l {
        let (ended, procs) = (*c.ended.lock(), c.procs.lock().len());
        let again = ended.is_some() && restart::pending(&c);
        line(c.id, &c.name, &c.image, &c.spec.args, &c.ports, ended, fresh(c.id), again, c.started, procs);
    }
    for (id, s) in old {
        if let Ok(k) = Config::parse(&s.config) {
            line(id, &k.name, &k.image_name, &k.spec.args, &k.ports, s.ended, true, false, s.created, 0);
        }
    }
    all.into_values().collect::<String>().into_bytes()
}

/// For each container: its number, restart policy (kind, times) and volumes
/// (`name:path` or `name:path:ro`; no name: its own).
fn settings() -> Vec<u8> {
    let (l, old) = {
        let (a, b) = (CONTAINERS.lock(), SAVED.lock());
        (a.values().cloned().collect::<Vec<_>>(), b.iter().map(|(&n, s)| (n, s.clone())).collect::<Vec<_>>())
    };
    let mut all = BTreeMap::new();
    let mut line = |id: u32, p: Policy, v: &[(String, Vec<u8>, bool)]| {
        let (kind, most) = p.numbers();
        let v: String = v.iter().map(|(n, p, ro)| format!("\t{n}:{}{}", text(p), if *ro { ":ro" } else { "" })).collect();
        all.insert(id, format!("{id}\t{kind}\t{most}{v}\n"));
    };
    for c in l {
        line(c.id, *c.policy.lock(), &c.volumes);
    }
    for (id, s) in old {
        if let Ok(k) = Config::parse(&s.config) {
            let v: Vec<_> = k.volumes.into_iter().map(|(n, p, ro, _)| (n, p, ro)).collect();
            line(id, s.policy, &v);
        }
    }
    all.into_values().collect::<String>().into_bytes()
}

/// Read or write a file of a container (container cp).
fn file(c: u32, path: &[u8]) -> Res<(Arc<Container>, View, Vec<u8>)> {
    let c = container(c)?;
    let v = View { c: c.clone(), cred: Cred::default(), root: c.root.clone(), proc: None };
    Ok((c, v, path.to_vec()))
}

/// The OS/2 process that calls.
fn caller() -> u32 {
    sched::current_opt().and_then(|t| t.process()).map_or(0, |p| p.pid)
}

impl Image {
    /// Another process is unpacking it.
    fn busy(&self) -> bool {
        !self.done.load(Ordering::Acquire) && self.by != caller() && crate::task::process::by_pid(self.by).is_some()
    }

    /// No longer in IMAGES, and in no container.
    fn close(self: Arc<Self>) {
        let mut i = self;
        loop {
            // (Another call may be looking at it.)
            match Arc::try_unwrap(i) {
                Ok(i) => return volume::close(i.fs),
                Err(k) => i = k,
            }
            sched::sleep_ms(2);
        }
    }
}

/// A name and a file, with a zero between them.
fn named(b: &[u8]) -> Res<(String, String)> {
    let z = b.iter().position(|&c| c == 0).ok_or(EINVAL)?;
    Ok((text(&b[..z]), text(&b[z + 1..])))
}

fn control(op: u32, b: &[u8], room: usize) -> Res<Vec<u8>> {
    let word = |v: u32| v.to_le_bytes().to_vec();
    match op {
        // An image: made empty, filled layer by layer, ready.
        1 => {
            if !super::frame::init() {
                return Err(ENOMEM);
            }
            let (name, file) = named(b)?;
            let _g = volume::OPENING.lock();
            let known = IMAGES.lock().iter().find(|(_, i)| i.name == name).map(|(&n, i)| (n, i.clone()));
            if known.is_none() && wanted(|k| k.image_file.0 == name) {
                return Err(ESTALE);
            }
            if let Some((n, i)) = known {
                if i.busy() {
                    return Err(EBUSY);
                }
                IMAGES.lock().remove(&n);
                i.close();
            }
            let id = new_id();
            let i = Image { fs: volume::create(&name, &file, true, None)?, name, layer: Mutex::new(Unpacker::new()), done: AtomicBool::new(false), by: caller() };
            IMAGES.lock().insert(id, Arc::new(i));
            Ok(word(id))
        }
        2 => {
            let i = IMAGES.lock().get(&u32_at(b, 0)?).cloned().ok_or(ENOENT)?;
            let mut u = i.layer.lock();
            for d in b[4..].chunks(65536) {
                i.fs.ease()?;
                match u.place() {
                    Some((f, at)) => i.fs.change(f, &[at], |g| if g.edges(f, &[at]).is_empty() { u.feed(g, d) } else { Err(AWAY) })?,
                    None => u.feed(&mut i.fs.fs.lock(), d)?,
                }
            }
            Ok(Vec::new())
        }
        3 => {
            let i = IMAGES.lock().get(&u32_at(b, 0)?).cloned().ok_or(ENOENT)?;
            let old = core::mem::replace(&mut *i.layer.lock(), Unpacker::new());
            if old.complete() { Ok(Vec::new()) } else { Err(EPROTO) }
        }
        4 => {
            if !super::frame::init() {
                return Err(ENOMEM);
            }
            let (name, file) = named(b)?;
            let _g = volume::OPENING.lock();
            Ok(word(image(name, &file)?.map_or(0, |i| i.0)))
        }
        5 => {
            let i = IMAGES.lock().get(&u32_at(b, 0)?).cloned().ok_or(ENOENT)?;
            i.fs.complete()?;
            i.done.store(true, Ordering::Release);
            Ok(Vec::new())
        }
        6 => {
            let _g = volume::OPENING.lock();
            if wanted(|k| k.image_file.0.as_bytes() == b) {
                return Err(EBUSY);
            }
            let (n, i) = IMAGES.lock().iter().find(|(_, i)| i.name.as_bytes() == b).map(|(&n, i)| (n, i.clone())).ok_or(ENOENT)?;
            // (A container has pages of its image.)
            if volume::in_use(&i.fs) || i.busy() {
                return Err(EBUSY);
            }
            IMAGES.lock().remove(&n);
            i.close();
            Ok(Vec::new())
        }
        7 => create(b).map(word),
        8 => start(u32_at(b, 0)?).map(|_| Vec::new()),
        9 => Ok(list()),
        10 => read_log(b, room),
        11 => input(b),
        // Signals (0: the one it asks to be stopped with).
        12 => {
            let c = container(u32_at(b, 0)?)?;
            let sig = match u32_at(b, 4)? as i32 {
                0 => c.stop_signal,
                s if (1..=64).contains(&s) => s,
                _ => return Err(EINVAL),
            };
            let g = STARTING.lock();
            if sig == c.stop_signal || sig == signal::SIGKILL {
                restart::stopped(&c);
                let _ = saved::save(&c);
                c.io.log.note.fire();
            }
            let p = c.proc(1).ok_or(ESRCH)?;
            drop(g);
            // (Not for a first process without a handler, as in Linux;
            // SIGKILL always.)
            signal::send(&p, Info::kernel(sig), sig == signal::SIGKILL);
            Ok(Vec::new())
        }
        13 => {
            let id = u32_at(b, 0)?;
            {
                // (One that nobody asked for need not be made ready.)
                let _g = volume::OPENING.lock();
                let s = SAVED.lock().get(&id).cloned();
                if let Some(s) = s {
                    saved::delete(&s.dir, id, true)?;
                    SAVED.lock().remove(&id);
                    return Ok(Vec::new());
                }
            }
            let c = container(id)?;
            let starting = STARTING.lock();
            if c.running() && !fresh(id) {
                return Err(EBUSY);
            }
            if let Some(k) = &c.keep {
                k.delete()?;
                let mut l: Vec<Arc<FileSys>> = Vec::new();
                let mut own = |n: &Node| {
                    if let Node::Mem(h) = n {
                        if h.fs.store.as_ref().is_some_and(|s| k.owns(s)) {
                            l.push(h.fs.clone());
                        }
                    }
                };
                own(&c.root);
                c.mounts.lock().iter().for_each(|m| own(&m.to));
                doom(&l);
            }
            let gone = (CONTAINERS.lock().remove(&id), FIRST.lock().remove(&id));
            drop(gone);
            let x: Vec<Arc<Exec>> = {
                let mut g = EXECS.lock();
                let k: Vec<_> = g.keys().filter(|k| k.0 == id).copied().collect();
                k.iter().filter_map(|k| g.remove(k)).collect()
            };
            drop((x, starting));
            // Threads that go through all containers may have this one, and
            // with it its volumes: those are free when this returns.
            for _ in 0..1000 {
                if Arc::strong_count(&c) == 1 {
                    break;
                }
                sched::sleep_ms(5);
            }
            drop(c);
            volume::trim();
            Ok(Vec::new())
        }
        14 => start_exec(b).map(word),
        15 => {
            let (rows, cols) = (u32_at(b, 8)? as u16, u32_at(b, 12)? as u16);
            with_io(u32_at(b, 0)?, u32_at(b, 4)?, |c, io, _| {
                if let Some(t) = &io.tty {
                    t.set_size(c, [rows, cols, 0, 0]);
                }
            })?;
            Ok(Vec::new())
        }
        16 => {
            super::TRACE.store(u32_at(b, 0)?, Ordering::Relaxed);
            Ok(Vec::new())
        }
        // A piece of a file: container, offset (64 bits), path.
        17 => {
            let (c, v, path) = file(u32_at(b, 0)?, b.get(12..).ok_or(EINVAL)?)?;
            let n = v.find(&c.root, &path, true)?;
            let h = n.mem()?;
            let mut out = super::buffer(room.min(65536))?;
            let k = h.fs.read(h.ino, u32_at(b, 4)? as u64 | (u32_at(b, 8)? as u64) << 32, &mut out)?;
            out.truncate(k);
            Ok(out)
        }
        // Write one: container, offset, the path's length, path, data.
        18 => {
            let n = u32_at(b, 12)? as usize;
            let (c, v, path) = file(u32_at(b, 0)?, b.get(16..16 + n).ok_or(EINVAL)?)?;
            let off = u32_at(b, 4)? as u64 | (u32_at(b, 8)? as u64) << 32;
            let f = v.walk(&c.root, &path, true)?;
            let who = v.cred.who();
            let h = match f.node {
                Some(n) => n.mem()?.clone(),
                None => {
                    let d = v.writable(&f.dir)?;
                    let i = d.fs.fs.lock().create(d.ino, &f.name, linux_support::fs::mode::REG | 0o644, 0, who)?;
                    Held::new(&d.fs, i)
                }
            };
            if off == 0 {
                h.fs.truncate(h.ino, 0)?;
            }
            h.fs.write(h.ino, off, &b[16 + n..], who.now)?;
            Ok(Vec::new())
        }
        // Images in memory: number, name, pages, files.
        19 => {
            let l: Vec<(u32, Arc<Image>)> = IMAGES.lock().iter().map(|(&n, i)| (n, i.clone())).collect();
            let mut s = String::new();
            for (n, i) in l {
                let (p, f) = i.fs.fs.lock().usage();
                s += &format!("{n}\t{}\t{p}\t{f}\n", i.name);
            }
            Ok(s.into_bytes())
        }
        // The processes of a container.
        20 => {
            let c = container(u32_at(b, 0)?)?;
            let mut s = String::new();
            for p in c.all() {
                let cmd = {
                    let mut mm = p.mm.lock();
                    let (lo, hi) = mm.args;
                    let mut b = super::buffer((hi - lo).min(4096) as usize)?;
                    let _ = mm.read(lo, &mut b);
                    b.iter_mut().for_each(|c| if *c == 0 { *c = b' ' });
                    text(&b)
                };
                let kb = p.mm.lock().resident() * 4;
                s += &format!("{}\t{}\t{}\t{}\t{}\t{}\n", p.pid, p.ppid.load(Ordering::Relaxed), p.cred.lock().euid, p.cpu_ns() / 1_000_000, kb, cmd.trim_end());
            }
            Ok(s.into_bytes())
        }
        // A volume goes, if no container has it.
        21 => {
            volume::trim();
            let _g = volume::OPENING.lock();
            let n = text(b);
            if wanted(|k| k.volumes.iter().any(|v| v.0 == n)) {
                return Err(EBUSY);
            }
            let v = VOLUMES.lock().get(&n).cloned().ok_or(ENOENT)?;
            VOLUMES.lock().remove(&n);
            if volume::in_use(&v) {
                VOLUMES.lock().insert(n, v);
                return Err(EBUSY);
            }
            volume::close(v);
            Ok(Vec::new())
        }
        // The containers in a directory, from before the last start.
        23 => saved::restore(&text(b)).map(|_| Vec::new()),
        // Another restart policy: container, kind, times.
        24 => {
            let p = Policy::new(u32_at(b, 4)?, u32_at(b, 8)?)?;
            let c = container(u32_at(b, 0)?)?;
            let _g = STARTING.lock();
            // (One that goes when it ends has none.)
            if c.keep.is_none() {
                return Err(EOPNOTSUPP);
            }
            let old = *c.policy.lock();
            restart::change(&c, p);
            if let Err(e) = saved::save(&c) {
                restart::change(&c, old);
                return Err(e);
            }
            c.io.log.note.fire();
            Ok(Vec::new())
        }
        22 => Ok(VOLUMES.lock().keys().map(|n| format!("{n}\n")).collect::<String>().into_bytes()),
        25 => Ok(settings()),
        _ => Err(ENOSYS),
    }
}

/// Rs2Linux(op, pIn, cbIn, pOut, cbOut, pcbActual).
pub fn rs2_linux(c: &mut Ctx) -> u32 {
    let (op, pin, cin, pout, cout, pact) = (c.arg(0), c.uptr(1), c.arg(2), c.uptr(3), c.arg(4), c.uptr(5));
    if cin > 1 << 20 {
        return err::INVALID_PARAMETER;
    }
    let b = if cin == 0 { Some(Vec::new()) } else { c.uread_vec(pin, cin) };
    let Some(b) = b else { return err::INVALID_ADDRESS };
    let out = match control(op, &b, cout as usize) {
        Ok(o) => o,
        Err(e) => return ERROR + e as u32,
    };
    if pact != 0 && !c.uwrite_u32(pact, out.len() as u32) {
        return err::INVALID_ADDRESS;
    }
    if out.len() > cout as usize {
        return err::BUFFER_OVERFLOW;
    }
    if !out.is_empty() && !c.uwrite(pout, &out) {
        return err::INVALID_ADDRESS;
    }
    0
}
