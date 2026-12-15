//! Host folders: a directory of the machine rs2 runs on, served by the
//! hypervisor and mounted as a drive letter. Two transports carry them,
//! virtio-9p (9P2000.L, QEMU's `-virtfs`; `drivers/virtio/p9.rs`) and
//! virtio-fs (FUSE, virtiofsd; `drivers/virtio/vfs.rs`); each is a
//! [`Host`], and [`HostFs`] is the file system on top.
//!
//! Paths are resolved one component at a time from the root. A component
//! is looked up as it is first, then case-insensitively in a listing of
//! its directory, as OS/2 programs expect (a Linux host's names are
//! case-sensitive). Names are UTF-8 on the host, code page 850 here
//! (`fs::unicode`). Times are the host's UTC seconds, shown as they are.
//! Names starting with `.` are hidden, a file without owner write
//! permission is read-only. No extended attributes. Nothing is cached:
//! the host changes the folder behind our back.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::unicode::{from_uni, to_uni};
use super::{attr, FileInfo, FileSystem, FsFile, SetInfo, Stamp, VolumeInfo};
use crate::api::err;
use crate::sync::Mutex;

/// A host node: a 9P fid or a FUSE node ID.
pub type Node = u64;

/// Linux errno values the transports report.
pub mod errno {
    pub const EPERM: u32 = 1;
    pub const ENOENT: u32 = 2;
    pub const EIO: u32 = 5;
    pub const EACCES: u32 = 13;
    pub const EBUSY: u32 = 16;
    pub const EEXIST: u32 = 17;
    pub const EXDEV: u32 = 18;
    pub const ENOTDIR: u32 = 20;
    pub const EISDIR: u32 = 21;
    pub const EINVAL: u32 = 22;
    pub const EFBIG: u32 = 27;
    pub const ENOSPC: u32 = 28;
    pub const EROFS: u32 = 30;
    pub const ENAMETOOLONG: u32 = 36;
    pub const ENOSYS: u32 = 38;
    pub const ENOTEMPTY: u32 = 39;
    pub const EDQUOT: u32 = 122;
}

#[derive(Clone, Copy, Debug, Default)]
pub struct HAttr {
    pub mode: u32,
    pub size: u64,
    pub blocks: u64,
    pub atime: u64,
    pub mtime: u64,
    pub ctime: u64,
}

impl HAttr {
    pub fn is_dir(&self) -> bool {
        self.mode & 0o170000 == 0o040000
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct HStatFs {
    pub bsize: u32,
    pub blocks: u64,
    pub bavail: u64,
}

/// Changes for [`Host::setattr`].
#[derive(Clone, Copy, Debug, Default)]
pub struct HSet {
    pub mode: Option<u32>,
    pub size: Option<u64>,
    pub atime: Option<u64>,
    pub mtime: Option<u64>,
}

/// A transport's operations, errors as Linux errno values. Nodes from
/// `lookup` and `create` belong to the caller, who gives them back with
/// `forget`.
pub trait Host: Send {
    fn root(&self) -> Node;
    /// One name in directory `dir`; its attributes if they came along.
    fn lookup(&mut self, dir: Node, name: &str) -> Result<(Node, Option<HAttr>), u32>;
    fn forget(&mut self, n: Node);
    fn getattr(&mut self, n: Node) -> Result<HAttr, u32>;
    /// Names in a directory ("." and ".." left out), with attributes if
    /// they came along.
    fn readdir(&mut self, dir: Node) -> Result<Vec<(String, Option<HAttr>)>, u32>;
    /// Open a file (Linux open flags); a handle for read/write/release.
    fn open(&mut self, n: Node, flags: u32) -> Result<u64, u32>;
    /// Create and open `name` (O_EXCL): its node and handle.
    fn create(&mut self, dir: Node, name: &str, mode: u32) -> Result<(Node, u64), u32>;
    fn read(&mut self, n: Node, fh: u64, off: u64, buf: &mut [u8]) -> Result<usize, u32>;
    fn write(&mut self, n: Node, fh: u64, off: u64, data: &[u8]) -> Result<usize, u32>;
    fn fsync(&mut self, n: Node, fh: u64) -> Result<(), u32>;
    fn release(&mut self, n: Node, fh: u64);
    fn mkdir(&mut self, dir: Node, name: &str) -> Result<(), u32>;
    fn remove(&mut self, dir: Node, name: &str, is_dir: bool) -> Result<(), u32>;
    fn rename(&mut self, odir: Node, oname: &str, ndir: Node, nname: &str) -> Result<(), u32>;
    fn setattr(&mut self, n: Node, fh: Option<u64>, set: &HSet) -> Result<(), u32>;
    fn statfs(&mut self) -> Result<HStatFs, u32>;
}

/// OS/2 error for a Linux errno.
pub fn map(e: u32) -> u32 {
    match e {
        errno::ENOENT => err::FILE_NOT_FOUND,
        errno::ENOTDIR => err::PATH_NOT_FOUND,
        errno::EPERM | errno::EACCES | errno::EISDIR | errno::ENOTEMPTY | errno::EBUSY => err::ACCESS_DENIED,
        errno::EEXIST => err::FILE_EXISTS,
        errno::ENOSPC | errno::EDQUOT | errno::EFBIG => err::DISK_FULL,
        errno::EROFS => err::WRITE_PROTECT,
        errno::ENAMETOOLONG => err::FILENAME_EXCED_RANGE,
        errno::EINVAL => err::INVALID_NAME,
        errno::EXDEV | errno::ENOSYS => err::NOT_SUPPORTED,
        _ => err::NOT_READY,
    }
}

const O_RDONLY: u32 = 0;
const O_RDWR: u32 = 2;
pub const O_DIRECTORY: u32 = 0o200000;

struct Inner {
    host: alloc::boxed::Box<dyn Host>,
    /// The host's block size, once asked.
    unit: u64,
}

pub struct HostFs {
    name: &'static str,
    tag: String,
    inner: Arc<Mutex<Inner>>,
}

fn stamp(secs: u64) -> Stamp {
    let (date, time) = hpfs::time::to_dos(secs.min(u32::MAX as u64) as u32);
    Stamp { date, time }
}

fn info_of(name: &str, a: &HAttr, unit: u64) -> FileInfo {
    let mut at = if a.is_dir() { attr::DIRECTORY } else { attr::ARCHIVED };
    if a.mode & 0o200 == 0 && !a.is_dir() {
        at |= attr::READONLY;
    }
    if name.starts_with('.') {
        at |= attr::HIDDEN;
    }
    let size = if a.is_dir() { 0 } else { a.size };
    FileInfo {
        name: from_uni(name),
        attr: at,
        size,
        alloc: if a.blocks != 0 { a.blocks * 512 } else { size.next_multiple_of(unit) },
        created: stamp(a.ctime),
        accessed: stamp(a.atime),
        modified: stamp(a.mtime),
        ea_size: 0,
    }
}

/// Split an OS/2 path into host (UTF-8) names.
fn parts(path: &str) -> Result<Vec<String>, u32> {
    path.split('\\').filter(|s| !s.is_empty()).map(to_uni).collect()
}

fn same(a: &str, b: &str) -> bool {
    a == b || a.chars().flat_map(char::to_lowercase).eq(b.chars().flat_map(char::to_lowercase))
}

impl Inner {
    /// The node of `name` in `dir`, matching case-insensitively if it is
    /// not there as given; the host's spelling of the name.
    fn lookup_ci(&mut self, dir: Node, name: &str) -> Result<(Node, Option<HAttr>, String), u32> {
        match self.host.lookup(dir, name) {
            Ok((n, a)) => return Ok((n, a, String::from(name))),
            Err(errno::ENOENT) => {}
            Err(e) => return Err(e),
        }
        let list = self.host.readdir(dir)?;
        let Some((real, _)) = list.into_iter().find(|(n, _)| same(n, name)) else { return Err(errno::ENOENT) };
        let (n, a) = self.host.lookup(dir, &real)?;
        Ok((n, a, real))
    }

    /// Walk to the directory holding the last of `names` (the root for
    /// none): its node (the caller's to forget unless it is the root).
    fn walk_dir(&mut self, names: &[String]) -> Result<Node, u32> {
        let root = self.host.root();
        let mut cur = root;
        for n in names {
            let r = self.lookup_ci(cur, n);
            if cur != root {
                self.host.forget(cur);
            }
            match r {
                Ok((next, _, _)) => cur = next,
                Err(errno::ENOENT) => return Err(errno::ENOTDIR),
                Err(e) => return Err(e),
            }
        }
        Ok(cur)
    }

    fn drop_node(&mut self, n: Node) {
        if n != self.host.root() {
            self.host.forget(n);
        }
    }

    /// Resolve `path` to its parent directory and the host's spelling
    /// of its last name (None: the path is the root). The parent node
    /// is the caller's.
    fn parent(&mut self, path: &str) -> Result<(Node, Option<String>), u32> {
        let mut p = parts(path)?;
        let last = p.pop();
        let dir = self.walk_dir(&p)?;
        Ok((dir, last))
    }

    /// Resolve `path`: its node, attributes and host name.
    fn resolve(&mut self, path: &str) -> Result<(Node, HAttr, String), u32> {
        let (dir, last) = self.parent(path)?;
        let Some(last) = last else {
            let a = self.host.getattr(dir)?;
            return Ok((dir, a, String::new()));
        };
        let r = self.lookup_ci(dir, &last);
        self.drop_node(dir);
        let (n, a, real) = r?;
        let a = match a {
            Some(a) => a,
            None => match self.host.getattr(n) {
                Ok(a) => a,
                Err(e) => {
                    self.host.forget(n);
                    return Err(e);
                }
            },
        };
        Ok((n, a, real))
    }

    /// The host's spelling of an existing `name` in `dir`, or `name`.
    fn real_name(&mut self, dir: Node, name: &str) -> String {
        match self.lookup_ci(dir, name) {
            Ok((n, _, real)) => {
                self.host.forget(n);
                real
            }
            Err(_) => String::from(name),
        }
    }

    fn unit(&mut self) -> u64 {
        if self.unit == 0 {
            self.unit = self.host.statfs().map_or(4096, |s| s.bsize.clamp(512, 1 << 20) as u64);
        }
        self.unit
    }
}

impl HostFs {
    /// `name` is the file system name (DosQueryFSAttach), `tag` the
    /// mount tag (the volume label).
    pub fn new(name: &'static str, tag: &str, host: alloc::boxed::Box<dyn Host>) -> Arc<dyn FileSystem> {
        Arc::new(HostFs { name, tag: String::from(tag), inner: Arc::new(Mutex::new(Inner { host, unit: 0 })) })
    }

    fn open_file(&self, path: &str, create: bool) -> Result<Arc<dyn FsFile>, u32> {
        let mut g = self.inner.lock();
        let unit = g.unit();
        if create {
            let (dir, last) = g.parent(path).map_err(map)?;
            let Some(last) = last else {
                return Err(err::ACCESS_DENIED);
            };
            // An existing name in another case is the same file.
            let exists = g.lookup_ci(dir, &last);
            if let Ok((n, _, _)) = exists {
                g.host.forget(n);
                g.drop_node(dir);
                return Err(err::FILE_EXISTS);
            }
            let r = g.host.create(dir, &last, 0o644);
            g.drop_node(dir);
            let (n, fh) = r.map_err(map)?;
            let a = g.host.getattr(n).unwrap_or(HAttr { mode: 0o100644, ..Default::default() });
            return Ok(Arc::new(HostFile { inner: self.inner.clone(), node: n, fh, name: last, unit, attr: Mutex::new(a) }));
        }
        let (n, a, real) = g.resolve(path).map_err(map)?;
        if a.is_dir() {
            g.drop_node(n);
            return Err(err::ACCESS_DENIED);
        }
        let fh = match g.host.open(n, O_RDWR) {
            Ok(fh) => fh,
            Err(errno::EACCES | errno::EPERM | errno::EROFS) => match g.host.open(n, O_RDONLY) {
                Ok(fh) => fh,
                Err(e) => {
                    g.drop_node(n);
                    return Err(map(e));
                }
            },
            Err(e) => {
                g.drop_node(n);
                return Err(map(e));
            }
        };
        Ok(Arc::new(HostFile { inner: self.inner.clone(), node: n, fh, name: real, unit, attr: Mutex::new(a) }))
    }
}

impl FileSystem for HostFs {
    fn name(&self) -> &'static str {
        self.name
    }

    fn stat(&self, path: &str) -> Result<FileInfo, u32> {
        let mut g = self.inner.lock();
        let (n, a, real) = g.resolve(path).map_err(map)?;
        g.drop_node(n);
        let unit = g.unit();
        Ok(info_of(&real, &a, unit))
    }

    fn list(&self, dir: &str) -> Result<Vec<FileInfo>, u32> {
        let mut g = self.inner.lock();
        let (d, a, _) = g.resolve(dir).map_err(|e| if e == errno::ENOENT { err::PATH_NOT_FOUND } else { map(e) })?;
        if !a.is_dir() {
            g.drop_node(d);
            return Err(err::PATH_NOT_FOUND);
        }
        let unit = g.unit();
        let r = g.host.readdir(d);
        let mut out = Vec::new();
        if let Ok(list) = &r {
            for (name, a) in list {
                let a = match a {
                    Some(a) => *a,
                    None => match g.host.lookup(d, name) {
                        Ok((n, a)) => {
                            let a = a.map_or_else(|| g.host.getattr(n), Ok);
                            g.host.forget(n);
                            match a {
                                Ok(a) => a,
                                Err(_) => continue,
                            }
                        }
                        // Vanished meanwhile, or a dangling link.
                        Err(_) => continue,
                    },
                };
                out.push(info_of(name, &a, unit));
            }
        }
        g.drop_node(d);
        r.map_err(map)?;
        Ok(out)
    }

    fn open(&self, path: &str) -> Result<Arc<dyn FsFile>, u32> {
        self.open_file(path, false)
    }

    fn create(&self, path: &str, _attr: u32) -> Result<Arc<dyn FsFile>, u32> {
        self.open_file(path, true)
    }

    fn delete(&self, path: &str) -> Result<(), u32> {
        let mut g = self.inner.lock();
        let (dir, last) = g.parent(path).map_err(map)?;
        let Some(last) = last else { return Err(err::ACCESS_DENIED) };
        let r = g.lookup_ci(dir, &last).and_then(|(n, a, real)| {
            let a = a.map_or_else(|| g.host.getattr(n), Ok);
            g.host.forget(n);
            if a?.is_dir() {
                return Err(errno::EISDIR);
            }
            g.host.remove(dir, &real, false)
        });
        g.drop_node(dir);
        r.map_err(map)
    }

    fn mkdir(&self, path: &str) -> Result<(), u32> {
        let mut g = self.inner.lock();
        let (dir, last) = g.parent(path).map_err(map)?;
        let Some(last) = last else { return Err(err::ACCESS_DENIED) };
        let r = match g.lookup_ci(dir, &last) {
            Ok((n, _, _)) => {
                g.host.forget(n);
                Err(errno::EACCES)
            }
            Err(_) => g.host.mkdir(dir, &last),
        };
        g.drop_node(dir);
        r.map_err(map)
    }

    fn rmdir(&self, path: &str) -> Result<(), u32> {
        let mut g = self.inner.lock();
        let (dir, last) = g.parent(path).map_err(map)?;
        let Some(last) = last else { return Err(err::CURRENT_DIRECTORY) };
        let real = g.real_name(dir, &last);
        let r = g.host.remove(dir, &real, true);
        g.drop_node(dir);
        r.map_err(|e| if e == errno::ENOENT { err::PATH_NOT_FOUND } else { map(e) })
    }

    fn rename(&self, from: &str, to: &str) -> Result<(), u32> {
        let mut g = self.inner.lock();
        let (od, oname) = g.parent(from).map_err(map)?;
        let nd = match g.parent(to) {
            Ok(x) => x,
            Err(e) => {
                g.drop_node(od);
                return Err(map(e));
            }
        };
        let (nd, nname) = nd;
        let r = (|| {
            let (Some(oname), Some(nname)) = (oname, nname) else { return Err(errno::EACCES) };
            let real = g.real_name(od, &oname);
            // A target already there (other than the file itself, being
            // renamed to another case) is an error, as on OS/2 volumes.
            if let Ok((n, _, tr)) = g.lookup_ci(nd, &nname) {
                g.host.forget(n);
                if !(same(&tr, &real) && same(from, to)) {
                    return Err(errno::EEXIST);
                }
            }
            g.host.rename(od, &real, nd, &nname)
        })();
        g.drop_node(od);
        g.drop_node(nd);
        r.map_err(|e| if e == errno::EEXIST { err::ACCESS_DENIED } else { map(e) })
    }

    fn set_info(&self, path: &str, info: &SetInfo) -> Result<(), u32> {
        let mut g = self.inner.lock();
        let (n, a, _) = g.resolve(path).map_err(map)?;
        let r = set(&mut g, n, None, &a, info);
        g.drop_node(n);
        r
    }

    fn volume(&self) -> Result<VolumeInfo, u32> {
        let s = self.inner.lock().host.statfs().map_err(map)?;
        let bsize = (s.bsize.max(512) as u64).next_power_of_two();
        // Units of at least `bsize` bytes, few enough for 32 bits.
        let mut unit = bsize;
        while s.blocks * bsize / unit > u32::MAX as u64 {
            unit *= 2;
        }
        let serial = self.tag.bytes().fold(0x9b2c_4e51u32, |h, b| h.rotate_left(5) ^ b as u32);
        Ok(VolumeInfo {
            serial,
            label: from_uni(&self.tag),
            sectors_per_unit: (unit / 512) as u32,
            units: (s.blocks * bsize / unit) as u32,
            free_units: (s.bavail * bsize / unit) as u32,
            bytes_per_sector: 512,
        })
    }
}

/// Apply attribute and time changes to node `n`.
fn set(g: &mut Inner, n: Node, fh: Option<u64>, a: &HAttr, info: &SetInfo) -> Result<(), u32> {
    let mut s = HSet::default();
    if let Some(at) = info.attr {
        let mode = if at & attr::READONLY != 0 { a.mode & !0o222 } else { a.mode | 0o200 };
        if mode != a.mode {
            s.mode = Some(mode & 0o7777);
        }
    }
    let secs = |st: &Stamp| hpfs::time::from_dos(st.date, st.time) as u64;
    s.mtime = info.modified.as_ref().filter(|s| s.date != 0).map(secs);
    s.atime = info.accessed.as_ref().filter(|s| s.date != 0).map(secs);
    if s.mode.is_none() && s.mtime.is_none() && s.atime.is_none() {
        return Ok(());
    }
    g.host.setattr(n, fh, &s).map_err(map)
}

pub struct HostFile {
    inner: Arc<Mutex<Inner>>,
    node: Node,
    fh: u64,
    name: String,
    unit: u64,
    /// Attributes as last seen; `size` kept current by writes.
    attr: Mutex<HAttr>,
}

impl FsFile for HostFile {
    fn read(&self, off: u64, buf: &mut [u8]) -> Result<usize, u32> {
        let mut g = self.inner.lock();
        let mut done = 0;
        while done < buf.len() {
            let n = g.host.read(self.node, self.fh, off + done as u64, &mut buf[done..]).map_err(map)?;
            if n == 0 {
                break;
            }
            done += n;
        }
        Ok(done)
    }

    fn write(&self, off: u64, data: &[u8]) -> Result<usize, u32> {
        let mut g = self.inner.lock();
        let mut done = 0;
        while done < data.len() {
            let n = g.host.write(self.node, self.fh, off + done as u64, &data[done..]).map_err(map)?;
            if n == 0 {
                return Err(err::DISK_FULL);
            }
            done += n;
        }
        let mut a = self.attr.lock();
        a.size = a.size.max(off + done as u64);
        Ok(done)
    }

    fn size(&self) -> u64 {
        self.attr.lock().size
    }

    fn set_size(&self, size: u64) -> Result<(), u32> {
        let mut g = self.inner.lock();
        g.host.setattr(self.node, Some(self.fh), &HSet { size: Some(size), ..Default::default() }).map_err(map)?;
        self.attr.lock().size = size;
        Ok(())
    }

    fn info(&self) -> FileInfo {
        let mut g = self.inner.lock();
        if let Ok(a) = g.host.getattr(self.node) {
            *self.attr.lock() = a;
        }
        info_of(&self.name, &self.attr.lock(), self.unit)
    }

    fn set_info(&self, info: &SetInfo) -> Result<(), u32> {
        let mut g = self.inner.lock();
        let a = *self.attr.lock();
        set(&mut g, self.node, Some(self.fh), &a, info)
    }

    fn flush(&self) -> Result<(), u32> {
        let mut g = self.inner.lock();
        match g.host.fsync(self.node, self.fh) {
            Ok(()) | Err(errno::ENOSYS) | Err(errno::EINVAL) => Ok(()),
            Err(e) => Err(map(e)),
        }
    }
}

impl Drop for HostFile {
    fn drop(&mut self) {
        let mut g = self.inner.lock();
        g.host.release(self.node, self.fh);
        g.drop_node(self.node);
    }
}
