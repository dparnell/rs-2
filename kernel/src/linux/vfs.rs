//! Paths: what a name stands for in a container, across mounts, links and
//! the files that are not in a file system.

use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use linux_support::errno::*;
use linux_support::fs::{mode, Fs, Stat, Who, ROOT};

use super::file::{Kind, OpenFile};
use super::frame::Frame;
use super::procfs::{self, PNode};
use super::{Container, Notify, Proc, Res};
use crate::sync::SpinLock;

/// A file system that programs can reach.
pub struct FileSys {
    pub id: u64,
    pub fs: SpinLock<Fs<Frame>>,
    pub locks: SpinLock<Vec<super::file::Lock>>,
    pub lock_note: Notify,
    /// "overlay", "tmpfs": what /proc/mounts and statfs say.
    pub kind: &'static str,
    /// Its files on an OS/2 drive, if it is on a disk.
    pub store: Option<super::volume::Store>,
}

impl FileSys {
    pub fn new(fs: Fs<Frame>, kind: &'static str) -> Arc<FileSys> {
        Self::make(fs, kind, None)
    }
    pub fn stored(fs: Fs<Frame>, kind: &'static str, store: super::volume::Store) -> Arc<FileSys> {
        Self::make(fs, kind, Some(store))
    }
    fn make(fs: Fs<Frame>, kind: &'static str, store: Option<super::volume::Store>) -> Arc<FileSys> {
        static NEXT: AtomicU64 = AtomicU64::new(32);
        Arc::new(FileSys { id: NEXT.fetch_add(1, Ordering::Relaxed), fs: SpinLock::new(fs), locks: SpinLock::new(Vec::new()), lock_note: Notify::new(), kind, store })
    }
}

/// An inode in use.
pub struct Held {
    pub fs: Arc<FileSys>,
    pub ino: u64,
}

impl Held {
    pub fn new(fs: &Arc<FileSys>, ino: u64) -> Held {
        fs.fs.lock().hold(ino);
        Held { fs: fs.clone(), ino }
    }
    /// One that has been held already (`Fs::anonymous`).
    pub fn adopt(fs: &Arc<FileSys>, ino: u64) -> Held {
        Held { fs: fs.clone(), ino }
    }
    pub fn is(&self, o: &Held) -> bool {
        self.ino == o.ino && Arc::ptr_eq(&self.fs, &o.fs)
    }
}

impl Clone for Held {
    fn clone(&self) -> Held {
        Held::new(&self.fs, self.ino)
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        self.fs.fs.lock().release(self.ino);
    }
}

/// What a path leads to.
#[derive(Clone)]
pub enum Node {
    Mem(Held),
    Proc(PNode),
    /// /proc/PID/fd/N of something without a place in a file system.
    File(Arc<OpenFile>),
}

pub struct Mount {
    /// The directory it covers.
    pub over: Held,
    pub to: Node,
    pub path: Vec<u8>,
    pub read_only: bool,
}

#[derive(Clone)]
pub struct Dirs {
    pub cwd: Node,
    pub root: Node,
    pub umask: u32,
}

#[derive(Clone, Default)]
pub struct Cred {
    pub uid: u32,
    pub euid: u32,
    pub suid: u32,
    pub gid: u32,
    pub egid: u32,
    pub sgid: u32,
    pub groups: Vec<u32>,
}

impl Cred {
    pub fn who(&self) -> Who {
        Who { uid: self.euid, gid: self.egid, now: super::real_ns() }
    }
    pub fn in_group(&self, g: u32) -> bool {
        self.egid == g || self.groups.contains(&g)
    }
    pub fn may(&self, st: &Stat, want: u32) -> Res<()> {
        if st.allows(self.euid, self.in_group(st.gid), want) { Ok(()) } else { Err(EACCES) }
    }
    pub fn owns(&self, st: &Stat) -> Res<()> {
        if self.euid == 0 || self.euid == st.uid { Ok(()) } else { Err(EPERM) }
    }
}

/// Who looks up a path, and where.
pub struct View {
    pub c: Arc<Container>,
    pub cred: Cred,
    pub root: Node,
    /// (None: the container's set-up.)
    pub proc: Option<Arc<Proc>>,
}

pub struct Found {
    /// The directory and the name in it; an empty name: `node` is the
    /// directory itself ("/", "a/..").
    pub dir: Node,
    pub name: Vec<u8>,
    pub node: Option<Node>,
    /// The path ended in a slash.
    pub slash: bool,
}

impl Node {
    pub fn stat(&self, c: &Container) -> Res<Stat> {
        match self {
            Node::Mem(h) => h.fs.fs.lock().stat(h.ino),
            Node::Proc(p) => procfs::stat(c, p),
            Node::File(f) => f.stat(),
        }
    }

    pub fn dev(&self) -> u64 {
        match self {
            Node::Mem(h) => h.fs.id,
            Node::Proc(_) => 5,
            Node::File(f) => match &f.kind {
                Kind::Tty(t) => t.device().map_or(6, |d| d.0),
                _ => 6,
            },
        }
    }

    pub fn same(&self, o: &Node) -> bool {
        match (self, o) {
            (Node::Mem(a), Node::Mem(b)) => a.is(b),
            (Node::Proc(a), Node::Proc(b)) => a == b,
            _ => false,
        }
    }

    pub fn mem(&self) -> Res<&Held> {
        match self {
            Node::Mem(h) => Ok(h),
            // (/proc cannot be changed.)
            _ => Err(EPERM),
        }
    }
}

impl View {
    pub fn of(p: &Arc<Proc>) -> View {
        let root = p.dirs.lock().root.clone();
        let cred = p.cred.lock().clone();
        View { c: p.c.clone(), cred, root, proc: Some(p.clone()) }
    }

    /// What is mounted on `n`, or `n`.
    fn covered(&self, n: Node) -> Node {
        let mut n = n;
        loop {
            let to = {
                let Node::Mem(h) = &n else { return n };
                self.c.mounts.lock().iter().rev().find(|m| m.over.is(h)).map(|m| m.to.clone())
            };
            match to {
                Some(t) => n = t,
                None => return n,
            }
        }
    }

    /// The directory `n` is mounted on, if it is the top of a mount.
    fn under(&self, n: &Node) -> Option<Node> {
        self.c.mounts.lock().iter().find(|m| m.to.same(n)).map(|m| Node::Mem(m.over.clone()))
    }

    fn parent(&self, n: &Node) -> Res<Node> {
        if n.same(&self.root) || n.same(&self.c.root) {
            return Ok(n.clone());
        }
        let n = self.under(n).unwrap_or_else(|| n.clone());
        match &n {
            Node::Mem(h) => {
                let up = h.fs.fs.lock().lookup(h.ino, b"..")?;
                Ok(self.covered(Node::Mem(Held::new(&h.fs, up))))
            }
            Node::Proc(p) => Ok(Node::Proc(p.parent())),
            Node::File(_) => Err(ENOTDIR),
        }
    }

    fn child(&self, dir: &Node, name: &[u8]) -> Res<Node> {
        match dir {
            Node::Mem(h) => {
                let i = h.fs.fs.lock().lookup(h.ino, name)?;
                Ok(self.covered(Node::Mem(Held::new(&h.fs, i))))
            }
            Node::Proc(p) => procfs::lookup(self, p, name).map(Node::Proc),
            Node::File(_) => Err(ENOTDIR),
        }
    }

    pub fn walk(&self, start: &Node, path: &[u8], follow: bool) -> Res<Found> {
        if path.is_empty() {
            return Err(ENOENT);
        }
        if path.len() >= 4096 {
            return Err(ENAMETOOLONG);
        }
        let split = |p: &[u8]| -> Vec<Vec<u8>> { p.split(|&b| b == b'/').filter(|n| !n.is_empty() && *n != b".").map(|n| n.to_vec()).collect() };
        let mut cur = if path[0] == b'/' { self.root.clone() } else { start.clone() };
        let slash = path.ends_with(b"/") || path.ends_with(b"/.") || path == b".";
        let mut todo: VecDeque<Vec<u8>> = split(path).into();
        let mut links = 0;
        loop {
            let Some(name) = todo.pop_front() else {
                return Ok(Found { dir: cur.clone(), name: Vec::new(), node: Some(cur), slash });
            };
            let last = todo.is_empty();
            let st = cur.stat(&self.c)?;
            if !st.is_dir() {
                return Err(ENOTDIR);
            }
            self.cred.may(&st, 1)?;
            if name == b".." {
                cur = self.parent(&cur)?;
                continue;
            }
            let n = match self.child(&cur, &name) {
                Ok(n) => n,
                Err(ENOENT) if last => return Ok(Found { dir: cur, name, node: None, slash }),
                Err(e) => return Err(e),
            };
            let link = n.stat(&self.c)?.is_link();
            if link && (!last || follow || slash) {
                links += 1;
                if links > 40 {
                    return Err(ELOOP);
                }
                let target = match &n {
                    Node::Mem(h) => h.fs.fs.lock().readlink(h.ino)?,
                    Node::Proc(p) => match procfs::follow(self, p)? {
                        Ok(node) => {
                            if last {
                                return Ok(Found { dir: node.clone(), name: Vec::new(), node: Some(node), slash });
                            }
                            cur = node;
                            continue;
                        }
                        Err(text) => text,
                    },
                    Node::File(_) => return Err(ELOOP),
                };
                if target.first() == Some(&b'/') {
                    cur = self.root.clone();
                }
                for p in split(&target).into_iter().rev() {
                    todo.push_front(p);
                }
                continue;
            }
            if last {
                return Ok(Found { dir: cur, name, node: Some(n), slash });
            }
            cur = n;
        }
    }

    /// What is there; ENOENT if nothing.
    pub fn find(&self, start: &Node, path: &[u8], follow: bool) -> Res<Node> {
        let f = self.walk(start, path, follow)?;
        let n = f.node.ok_or(ENOENT)?;
        if f.slash && !n.stat(&self.c)?.is_dir() {
            return Err(ENOTDIR);
        }
        Ok(n)
    }

    /// Where a new name goes: the directory (writable for the user) and
    /// the name. EEXIST if there is something.
    pub fn place(&self, start: &Node, path: &[u8]) -> Res<(Held, Vec<u8>)> {
        let f = self.walk(start, path, false)?;
        if f.node.is_some() {
            return Err(EEXIST);
        }
        let d = self.writable(&f.dir)?;
        Ok((d, f.name))
    }

    /// A directory whose entries the user may change.
    pub fn writable(&self, dir: &Node) -> Res<Held> {
        let h = dir.mem()?;
        self.cred.may(&dir.stat(&self.c)?, 3)?;
        self.not_read_only(h)?;
        Ok(h.clone())
    }

    pub fn not_read_only(&self, h: &Held) -> Res<()> {
        let ro = self.c.mounts.lock().iter().any(|m| m.read_only && matches!(&m.to, Node::Mem(t) if Arc::ptr_eq(&t.fs, &h.fs)));
        if ro { Err(EROFS) } else { Ok(()) }
    }

    /// An entry to remove or rename: the directory, the name, what it is.
    pub fn entry(&self, start: &Node, path: &[u8]) -> Res<(Held, Vec<u8>, Held)> {
        let f = self.walk(start, path, false)?;
        let n = f.node.ok_or(ENOENT)?;
        if f.name.is_empty() {
            return Err(EBUSY);
        }
        let d = self.writable(&f.dir)?;
        let h = n.mem()?.clone();
        // (A mount point.)
        if !Arc::ptr_eq(&h.fs, &d.fs) {
            return Err(EBUSY);
        }
        let ds = d.fs.fs.lock().stat(d.ino)?;
        let st = h.fs.fs.lock().stat(h.ino)?;
        if ds.mode & mode::STICKY != 0 && self.cred.euid != 0 && self.cred.euid != ds.uid && self.cred.euid != st.uid {
            return Err(EPERM);
        }
        Ok((d, f.name, h))
    }

    /// The path of a directory from the container's root.
    pub fn path_of(&self, n: &Node) -> Vec<u8> {
        match n {
            Node::Mem(h) => {
                let mut v = self.c.mounts.lock().iter().find(|m| matches!(&m.to, Node::Mem(t) if Arc::ptr_eq(&t.fs, &h.fs))).map(|m| m.path.clone()).unwrap_or_default();
                let p = h.fs.fs.lock().dir_path(h.ino);
                if v.is_empty() || p != b"/" {
                    v.extend_from_slice(&p);
                }
                v
            }
            Node::Proc(p) => p.path(),
            Node::File(f) => f.describe(self),
        }
    }

    /// The path of an entry.
    pub fn path_in(&self, dir: &Node, name: &[u8]) -> Vec<u8> {
        let mut v = self.path_of(dir);
        if !name.is_empty() {
            if v != b"/" {
                v.push(b'/');
            }
            v.extend_from_slice(name);
        }
        v
    }
}

/// The file systems and devices of a new container, on top of its image.
pub fn furnish(root: &Arc<FileSys>, hostname: &[u8], volumes: Vec<(Vec<u8>, Arc<FileSys>, bool)>) -> Res<(Vec<Mount>, Arc<FileSys>)> {
    let who = Who { uid: 0, gid: 0, now: super::real_ns() };
    let mut mounts = Vec::new();
    let dir = |fs: &Arc<FileSys>, path: &[u8]| -> Res<Held> {
        let i = fs.fs.lock().make_dirs(path, 0o755, who)?;
        Ok(Held::new(fs, i))
    };
    let mut dev = Fs::new();
    for (name, major, minor, perm) in [("null", 1, 3, 0o666), ("zero", 1, 5, 0o666), ("full", 1, 7, 0o666), ("random", 1, 8, 0o666), ("urandom", 1, 9, 0o666), ("tty", 5, 0, 0o666), ("console", 5, 1, 0o620), ("ptmx", 5, 2, 0o666)] {
        dev.create(ROOT, name.as_bytes(), mode::CHR | perm, major << 8 | minor, who)?;
    }
    for (name, to) in [("fd", "/proc/self/fd"), ("stdin", "/proc/self/fd/0"), ("stdout", "/proc/self/fd/1"), ("stderr", "/proc/self/fd/2")] {
        dev.symlink(ROOT, name.as_bytes(), to.as_bytes(), who)?;
    }
    dev.mkdir(ROOT, b"pts", 0o755, who)?;
    let shm = dev.mkdir(ROOT, b"shm", 0o1777, who)?;
    dev.chmod(shm, 0o1777, who.now)?;
    dev.mkdir(ROOT, b"mqueue", 0o1777, who)?;
    let dev = FileSys::new(dev, "tmpfs");
    let mut sys = Fs::new();
    sys.make_dirs(b"/fs/cgroup", 0o555, who)?;
    sys.make_dirs(b"/kernel/mm/transparent_hugepage", 0o555, who)?;
    let cpu = sys.make_dirs(b"/devices/system/cpu", 0o555, who)?;
    let n = crate::smp::online_count();
    let online = if n > 1 { alloc::format!("0-{}\n", n - 1) } else { "0\n".into() };
    for name in ["online", "possible", "present"] {
        let i = sys.create(cpu, name.as_bytes(), mode::REG | 0o444, 0, who)?;
        sys.write(i, 0, online.as_bytes(), who.now)?;
    }
    let sys = FileSys::new(sys, "sysfs");
    let top = |fs: &Arc<FileSys>| Node::Mem(Held::new(fs, ROOT));
    mounts.push(Mount { over: dir(root, b"/proc")?, to: Node::Proc(PNode::Root), path: b"/proc".to_vec(), read_only: false });
    mounts.push(Mount { over: dir(root, b"/dev")?, to: top(&dev), path: b"/dev".to_vec(), read_only: false });
    mounts.push(Mount { over: dir(root, b"/sys")?, to: top(&sys), path: b"/sys".to_vec(), read_only: true });
    for (path, fs, read_only) in volumes {
        mounts.push(Mount { over: dir(root, &path)?, to: top(&fs), path, read_only });
    }
    // What Docker writes into every container.
    let mut dns = alloc::string::String::new();
    for i in 0..4 {
        if let Some(f) = crate::net::iface_info(i) {
            for d in f.dns {
                dns += &alloc::format!("nameserver {}.{}.{}.{}\n", d.0[0], d.0[1], d.0[2], d.0[3]);
            }
        }
    }
    let mut hosts = b"127.0.0.1\tlocalhost\n127.0.0.1\t".to_vec();
    hosts.extend_from_slice(hostname);
    hosts.push(b'\n');
    let mut name = hostname.to_vec();
    name.push(b'\n');
    let mut g = root.fs.lock();
    let etc = g.make_dirs(b"/etc", 0o755, who)?;
    for (n, text) in [(&b"resolv.conf"[..], dns.as_bytes()), (b"hosts", &hosts), (b"hostname", &name)] {
        if g.lookup(etc, n).is_ok() {
            g.unlink(etc, n, who.now)?;
        }
        let i = g.create(etc, n, mode::REG | 0o644, 0, who)?;
        g.write(i, 0, text, who.now)?;
    }
    drop(g);
    Ok((mounts, dev))
}

/// The number of a user or group by name in a file like /etc/passwd:
/// (number, the fourth field as a number).
pub fn account(root: &Arc<FileSys>, file: &[u8], name: &[u8]) -> Option<(u32, u32)> {
    let text = small_file(root, file)?;
    let num = |b: &[u8]| core::str::from_utf8(b).ok()?.parse::<u32>().ok();
    let wanted = num(name);
    text.split(|&b| b == b'\n').find_map(|l| {
        let f: Vec<&[u8]> = l.split(|&b| b == b':').collect();
        let id = num(f.get(2)?)?;
        (f[0] == name || wanted == Some(id)).then(|| (id, f.get(3).and_then(|g| num(g)).unwrap_or(0)))
    })
}

/// The groups of /etc/group that list `user`.
pub fn groups_of(root: &Arc<FileSys>, user: &[u8]) -> Vec<u32> {
    let text = small_file(root, b"/etc/group").unwrap_or_default();
    text.split(|&b| b == b'\n')
        .filter_map(|l| {
            let f: Vec<&[u8]> = l.split(|&b| b == b':').collect();
            let id = core::str::from_utf8(f.get(2)?).ok()?.parse().ok()?;
            f.get(3)?.split(|&b| b == b',').any(|u| u == user).then_some(id)
        })
        .collect()
}

/// A file of an image, in full.
pub fn small_file(root: &Arc<FileSys>, path: &[u8]) -> Option<Vec<u8>> {
    let (i, n) = {
        let g = root.fs.lock();
        let mut i = g.find(path).ok()?;
        if g.stat(i).ok()?.is_link() {
            let t = g.readlink(i).ok()?;
            i = g.find(&t).ok()?;
        }
        (i, g.stat(i).ok()?.size.min(1 << 20) as usize)
    };
    let mut v = super::buffer(n).ok()?;
    let k = root.read(i, 0, &mut v).ok()?;
    v.truncate(k);
    Some(v)
}
