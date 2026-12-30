//! A Unix file system: what a container's files are. What it knows of them
//! is in memory, their data there or on a disk (disk.rs).
//!
//! File data is in pages of a type the user gives ([`Page`]): in the kernel
//! counted page frames, which programs map, so that `MAP_SHARED` memory and
//! `write` see the same bytes. [`Fs::snapshot`] makes a second file system
//! that shares all pages until one of the two writes: a container from an
//! image.
//!
//! Names are looked up one directory at a time ([`Fs::lookup`]); walking a
//! path (links, mounts, permissions) is the caller's.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crate::disk::{AWAY, BASE, BLOCKS, Disk, NONE};
use crate::errno::*;
use crate::log::{Rec, sum};

pub const PAGE: u64 = 4096;
pub const ROOT: Ino = 1;
pub type Ino = u64;

/// Longest name of a directory entry.
pub const NAME_MAX: usize = 255;
/// Largest file (offsets stay far from overflow).
pub const SIZE_MAX: u64 = 1 << 43;

/// A page of file data. A clone is the same page.
pub trait Page: Clone {
    fn zeroed() -> Option<Self>;
    fn copy(&self) -> Option<Self>;
    fn read(&self, off: usize, out: &mut [u8]);
    /// Seen through every clone.
    fn write(&self, off: usize, data: &[u8]);
    /// How many have it.
    fn users(&self) -> u32;
}

pub mod mode {
    pub const FMT: u32 = 0o170000;
    pub const SOCK: u32 = 0o140000;
    pub const LNK: u32 = 0o120000;
    pub const REG: u32 = 0o100000;
    pub const BLK: u32 = 0o060000;
    pub const DIR: u32 = 0o040000;
    pub const CHR: u32 = 0o020000;
    pub const FIFO: u32 = 0o010000;
    pub const SUID: u32 = 0o4000;
    pub const SGID: u32 = 0o2000;
    pub const STICKY: u32 = 0o1000;
}

#[derive(Clone)]
pub(crate) struct Slot<P> {
    /// None: only on the disk.
    pub page: Option<P>,
    /// Its block there, or NONE.
    pub at: u32,
    /// Shared with a snapshot: copied before it is written.
    pub cow: bool,
    /// Lately.
    pub used: bool,
}

type Pages<P> = BTreeMap<u64, Slot<P>>;

#[derive(Clone)]
pub(crate) enum Data<P> {
    File(Pages<P>),
    Dir { entries: BTreeMap<Vec<u8>, Ino>, parent: Ino },
    Link(Vec<u8>),
    /// Pipes, sockets and devices: only a name here.
    Special,
}

#[derive(Clone)]
pub(crate) struct Inode<P> {
    st: Stat,
    /// References besides names: open files, mappings, working directories.
    held: u32,
    data: Data<P>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stat {
    pub ino: Ino,
    pub mode: u32,
    pub nlink: u32,
    pub uid: u32,
    pub gid: u32,
    /// The device a device node is for.
    pub rdev: u32,
    pub size: u64,
    /// 512-byte blocks in use.
    pub blocks: u64,
    /// Nanoseconds since 1970.
    pub atime: i64,
    pub mtime: i64,
    pub ctime: i64,
}

impl Stat {
    pub fn is_dir(&self) -> bool {
        self.mode & mode::FMT == mode::DIR
    }
    pub fn is_file(&self) -> bool {
        self.mode & mode::FMT == mode::REG
    }
    pub fn is_link(&self) -> bool {
        self.mode & mode::FMT == mode::LNK
    }

    /// Whether a user may do `want` (4 read, 2 write, 1 execute or search).
    pub fn allows(&self, uid: u32, in_group: bool, want: u32) -> bool {
        if uid == 0 {
            // Root executes what somebody may execute.
            return want & 1 == 0 || self.is_dir() || self.mode & 0o111 != 0;
        }
        let bits = if uid == self.uid {
            self.mode >> 6
        } else if in_group {
            self.mode >> 3
        } else {
            self.mode
        };
        bits & want == want
    }
}

/// Owner and time of a change.
#[derive(Clone, Copy, Debug, Default)]
pub struct Who {
    pub uid: u32,
    pub gid: u32,
    pub now: i64,
}

pub struct Fs<P> {
    pub(crate) inodes: BTreeMap<Ino, Inode<P>>,
    next: Ino,
    pages: u64,
    /// For one whose data is on a disk.
    pub(crate) disk: Option<Disk>,
    /// Records of what has changed (log.rs), if somebody wants them.
    pub(crate) log: Option<Vec<u8>>,
}

/// The files from `ino` on, with their pages.
pub(crate) fn pages_from<P>(inodes: &mut BTreeMap<Ino, Inode<P>>, ino: Ino) -> impl Iterator<Item = (Ino, &mut Pages<P>)> {
    inodes.range_mut(ino..).filter_map(|(&n, i)| if let Data::File(p) = &mut i.data { Some((n, p)) } else { None })
}

fn check_name(name: &[u8]) -> Result<(), Errno> {
    if name.is_empty() || name == b"." || name == b".." || name.contains(&b'/') || name.contains(&0) {
        return Err(EINVAL);
    }
    if name.len() > NAME_MAX { Err(ENAMETOOLONG) } else { Ok(()) }
}

impl<P: Page> Default for Fs<P> {
    fn default() -> Self {
        Self::new()
    }
}

impl<P: Page> Fs<P> {
    /// An empty root directory.
    pub fn new() -> Self {
        let mut f = Fs { inodes: BTreeMap::new(), next: ROOT, pages: 0, disk: None, log: None };
        f.add(mode::DIR | 0o755, 0, Who::default(), Data::Dir { entries: BTreeMap::new(), parent: ROOT });
        f
    }

    /// A second file system with the same contents, all pages shared until
    /// they are written. Files without a name do not come along. Of one on
    /// a disk, all of which must be there: it must not change any more.
    pub fn snapshot(&mut self) -> Self {
        let on_disk = self.disk.is_some();
        for i in self.inodes.values_mut() {
            if let Data::File(p) = &mut i.data {
                p.values_mut().for_each(|s| s.cow = true);
            }
        }
        let mut f = Fs { inodes: self.inodes.clone(), next: self.next, pages: self.pages, disk: None, log: None };
        for i in f.inodes.values_mut() {
            i.held = 0;
            if let (true, Data::File(p)) = (on_disk, &mut i.data) {
                p.retain(|_, s| s.at != NONE);
                p.values_mut().for_each(|s| (s.page, s.at) = (None, s.at | BASE));
            }
        }
        let gone: Vec<Ino> = f.inodes.iter().filter(|(_, i)| i.st.nlink == 0).map(|(&n, _)| n).collect();
        gone.into_iter().for_each(|n| f.reap(n));
        f
    }

    /// Pages its files have (shared ones too), and files.
    pub fn usage(&self) -> (u64, u64) {
        (self.pages, self.inodes.len() as u64)
    }

    pub(crate) fn record(&mut self, r: Rec) {
        if let Some(l) = &mut self.log {
            r.put(l);
        }
    }

    /// Log an inode's attributes.
    fn record_attr(&mut self, ino: Ino) {
        if self.log.is_some() {
            if let Ok(st) = self.get(ino).map(|i| i.st) {
                self.record(Rec::Attr { st: &st });
            }
        }
    }

    // What log.rs needs of the insides.

    pub(crate) fn stats(&self) -> impl Iterator<Item = Stat> + '_ {
        self.inodes.values().map(|i| i.st)
    }

    pub(crate) fn pages_of(&self, ino: Ino) -> Option<&Pages<P>> {
        self.file(ino).ok().map(|f| f.0)
    }

    pub(crate) fn slot_mut(&mut self, ino: Ino, index: u64) -> Option<&mut Slot<P>> {
        match &mut self.inodes.get_mut(&ino)?.data {
            Data::File(p) => p.get_mut(&index),
            _ => None,
        }
    }

    /// All pages of all files: file, page, block.
    pub(crate) fn slots(&self) -> impl Iterator<Item = (Ino, u64, u32)> + '_ {
        self.inodes.iter().filter_map(|(&n, i)| if let Data::File(p) = &i.data { Some((n, p)) } else { None }).flat_map(|(n, p)| p.iter().map(move |(&k, s)| (n, k, s.at)))
    }

    /// Pages have left their file.
    fn lost(&mut self, ino: Ino, p: Pages<P>) {
        self.pages -= p.len() as u64;
        if let Some(d) = &mut self.disk {
            p.iter().for_each(|(&i, s)| d.lose((ino, i), s.at, s.page.is_some()));
        }
    }

    // For Fs::replay. (Nothing is in memory then, and no block is free.)

    pub(crate) fn raw_pages(&mut self, ino: Ino, index: u64, block: u32, n: u32, blocks: u32) -> Result<(), Errno> {
        // (Of a disk below, the caller looks: Fs::base_end.)
        let (at, blocks) = if block & BASE != 0 { (block & !BASE, BLOCKS) } else { (block, blocks) };
        if at.checked_add(n).is_none_or(|e| e > blocks) || index.checked_add(n as u64).is_none_or(|e| e > SIZE_MAX / PAGE) {
            return Err(EPROTO);
        }
        let Data::File(p) = &mut self.get_mut(ino)?.data else { return Err(EPROTO) };
        let had = p.len();
        for k in 0..n {
            p.insert(index + k as u64, Slot { page: None, at: block + k, cow: false, used: false });
        }
        let more = p.len() - had;
        self.pages += more as u64;
        Ok(())
    }

    pub(crate) fn raw_size(&mut self, ino: Ino, size: u64, now: i64) -> Result<(), Errno> {
        let i = self.get_mut(ino)?;
        let Data::File(p) = &mut i.data else { return Err(EPROTO) };
        if size > SIZE_MAX {
            return Err(EPROTO);
        }
        let gone = p.split_off(&size.div_ceil(PAGE));
        (i.st.size, i.st.mtime, i.st.ctime) = (size, now, now);
        self.lost(ino, gone);
        Ok(())
    }

    /// (Of pages that were cleared in part, records come along.)
    pub(crate) fn raw_punch(&mut self, ino: Ino, off: u64, len: u64, now: i64) -> Result<(), Errno> {
        let i = self.get_mut(ino)?;
        let Data::File(p) = &mut i.data else { return Err(EPROTO) };
        let (a, z) = (off.div_ceil(PAGE), off.saturating_add(len) / PAGE);
        i.st.mtime = now;
        if a < z {
            let mut gone = p.split_off(&a);
            p.append(&mut gone.split_off(&z));
            self.lost(ino, gone);
        }
        Ok(())
    }

    pub(crate) fn raw_inode(&mut self, st: Stat, link: &[u8]) -> Result<(), Errno> {
        let data = match st.mode & mode::FMT {
            mode::REG => Data::File(BTreeMap::new()),
            mode::DIR => Data::Dir { entries: BTreeMap::new(), parent: ROOT },
            mode::LNK => Data::Link(link.to_vec()),
            _ => Data::Special,
        };
        if st.ino <= ROOT || st.ino > 1 << 60 || self.inodes.contains_key(&st.ino) {
            return Err(EPROTO);
        }
        self.next = self.next.max(st.ino + 1);
        self.inodes.insert(st.ino, Inode { st, held: 0, data });
        Ok(())
    }

    pub(crate) fn raw_enter(&mut self, dir: Ino, name: &[u8], ino: Ino, now: i64) -> Result<(), Errno> {
        check_name(name)?;
        if let Data::Dir { parent, .. } = &mut self.get_mut(ino)?.data {
            *parent = dir;
        }
        let d = self.get_mut(dir)?;
        let Data::Dir { entries, .. } = &mut d.data else { return Err(EPROTO) };
        entries.insert(name.to_vec(), ino);
        (d.st.mtime, d.st.ctime) = (now, now);
        Ok(())
    }

    pub(crate) fn raw_leave(&mut self, dir: Ino, name: &[u8], now: i64) -> Result<(), Errno> {
        let d = self.get_mut(dir)?;
        let Data::Dir { entries, .. } = &mut d.data else { return Err(EPROTO) };
        entries.remove(name);
        (d.st.mtime, d.st.ctime) = (now, now);
        Ok(())
    }

    pub(crate) fn raw_attr(&mut self, n: Stat) -> Result<(), Errno> {
        let st = &mut self.get_mut(n.ino)?.st;
        st.mode = st.mode & mode::FMT | n.mode & 0o7777;
        (st.uid, st.gid, st.atime, st.mtime, st.ctime) = (n.uid, n.gid, n.atime, n.mtime, n.ctime);
        Ok(())
    }

    pub(crate) fn raw_gone(&mut self, ino: Ino) {
        if ino != ROOT {
            if let Some(Inode { data: Data::File(p), .. }) = self.inodes.remove(&ino) {
                self.lost(ino, p);
            }
        }
    }

    /// After the last [`Fs::replay`]: count the names, and drop what has
    /// none.
    pub fn settled(&mut self) {
        let known: Vec<(Ino, bool)> = self.inodes.iter().map(|(&n, i)| (n, i.st.is_dir())).collect();
        let is_dir = |n: Ino| known.binary_search_by_key(&n, |k| k.0).ok().map(|i| known[i].1);
        let mut links: BTreeMap<Ino, u32> = BTreeMap::new();
        // From the root down: what hangs together only with itself goes.
        let mut todo = alloc::vec![ROOT];
        links.insert(ROOT, 2);
        while let Some(d) = todo.pop() {
            let Some(Inode { data: Data::Dir { entries, .. }, .. }) = self.inodes.get_mut(&d) else { continue };
            entries.retain(|_, n| match is_dir(*n) {
                None => false,
                // (A directory has one name.)
                Some(true) if links.contains_key(n) => false,
                Some(true) => {
                    links.insert(*n, 2);
                    *links.get_mut(&d).unwrap() += 1;
                    todo.push(*n);
                    true
                }
                Some(false) => {
                    *links.entry(*n).or_insert(0) += 1;
                    true
                }
            });
        }
        for (n, _) in known {
            match links.get(&n) {
                Some(&l) => self.inodes.get_mut(&n).unwrap().st.nlink = l,
                None => self.raw_gone(n),
            }
        }
    }

    fn add(&mut self, m: u32, rdev: u32, who: Who, data: Data<P>) -> Ino {
        let ino = self.next;
        self.next += 1;
        let nlink = if m & mode::FMT == mode::DIR { 2 } else { 1 };
        let st = Stat { ino, mode: m, nlink, uid: who.uid, gid: who.gid, rdev, atime: who.now, mtime: who.now, ctime: who.now, ..Stat::default() };
        if self.log.is_some() {
            let link: &[u8] = if let Data::Link(t) = &data { t } else { &[] };
            self.record(Rec::Inode { st: &st, link });
        }
        self.inodes.insert(ino, Inode { st, held: 0, data });
        ino
    }

    fn get(&self, ino: Ino) -> Result<&Inode<P>, Errno> {
        self.inodes.get(&ino).ok_or(ENOENT)
    }

    fn get_mut(&mut self, ino: Ino) -> Result<&mut Inode<P>, Errno> {
        self.inodes.get_mut(&ino).ok_or(ENOENT)
    }

    fn dir(&self, ino: Ino) -> Result<&BTreeMap<Vec<u8>, Ino>, Errno> {
        match &self.get(ino)?.data {
            Data::Dir { entries, .. } => Ok(entries),
            _ => Err(ENOTDIR),
        }
    }

    /// The entries of a directory that is still there (has a name).
    fn dir_mut(&mut self, ino: Ino, now: i64) -> Result<&mut BTreeMap<Vec<u8>, Ino>, Errno> {
        let i = self.get_mut(ino)?;
        match &mut i.data {
            Data::Dir { .. } if i.st.nlink == 0 => Err(ENOENT),
            Data::Dir { entries, .. } => {
                i.st.mtime = now;
                i.st.ctime = now;
                Ok(entries)
            }
            _ => Err(ENOTDIR),
        }
    }

    /// Free the inode if nothing refers to it any more.
    fn reap(&mut self, ino: Ino) {
        if self.inodes.get(&ino).is_some_and(|i| i.st.nlink == 0 && i.held == 0) {
            if let Some(Inode { data: Data::File(p), .. }) = self.inodes.remove(&ino) {
                self.lost(ino, p);
            }
            self.record(Rec::Gone { ino });
        }
    }

    /// Keep the inode while it is in use without a name.
    pub fn hold(&mut self, ino: Ino) {
        if let Some(i) = self.inodes.get_mut(&ino) {
            i.held += 1;
        }
    }

    pub fn release(&mut self, ino: Ino) {
        if let Some(i) = self.inodes.get_mut(&ino) {
            i.held = i.held.saturating_sub(1);
            self.reap(ino);
        }
    }

    pub fn stat(&self, ino: Ino) -> Result<Stat, Errno> {
        let i = self.get(ino)?;
        let mut st = i.st;
        match &i.data {
            Data::File(p) => st.blocks = p.len() as u64 * 8,
            Data::Dir { entries, .. } => st.size = 4096.max(entries.len() as u64 * 32),
            Data::Link(t) => st.size = t.len() as u64,
            Data::Special => {}
        }
        Ok(st)
    }

    pub fn lookup(&self, dir: Ino, name: &[u8]) -> Result<Ino, Errno> {
        let i = self.get(dir)?;
        let Data::Dir { entries, parent } = &i.data else { return Err(ENOTDIR) };
        match name {
            b"." => Ok(dir),
            b".." => Ok(*parent),
            _ if name.len() > NAME_MAX => Err(ENAMETOOLONG),
            _ => entries.get(name).copied().ok_or(ENOENT),
        }
    }

    pub fn readlink(&self, ino: Ino) -> Result<Vec<u8>, Errno> {
        match &self.get(ino)?.data {
            Data::Link(t) => Ok(t.clone()),
            _ => Err(EINVAL),
        }
    }

    /// The entries whose names come after `after` (None: from the start),
    /// at most `max`: name, inode, mode. `.` and `..` are not among them.
    pub fn list(&self, dir: Ino, after: Option<&[u8]>, max: usize) -> Result<Vec<(Vec<u8>, Ino, u32)>, Errno> {
        use core::ops::Bound::*;
        let e = self.dir(dir)?;
        let from = after.map_or(Unbounded, Excluded);
        Ok(e.range::<[u8], _>((from, Unbounded)).take(max).map(|(n, &i)| (n.clone(), i, self.inodes.get(&i).map_or(0, |x| x.st.mode))).collect())
    }

    /// The path of a directory from the root, and any name of another
    /// inode is not known here.
    pub fn dir_path(&self, mut ino: Ino) -> Vec<u8> {
        let mut parts: Vec<&[u8]> = Vec::new();
        while ino != ROOT {
            let Ok(Inode { data: Data::Dir { parent, .. }, .. }) = self.get(ino) else { break };
            let Some((n, _)) = self.dir(*parent).ok().and_then(|d| d.iter().find(|&(_, &i)| i == ino)) else { break };
            parts.push(n);
            ino = *parent;
        }
        let mut v = Vec::new();
        for p in parts.iter().rev() {
            v.push(b'/');
            v.extend_from_slice(p);
        }
        if v.is_empty() {
            v.push(b'/');
        }
        v
    }

    fn enter(&mut self, dir: Ino, name: &[u8], m: u32, rdev: u32, who: Who, data: Data<P>) -> Result<Ino, Errno> {
        check_name(name)?;
        if self.dir_mut(dir, who.now)?.contains_key(name) {
            return Err(EEXIST);
        }
        let mut who = who;
        let mut m = m;
        // A set-group-ID directory hands its group on.
        let d = self.get(dir)?.st;
        if d.mode & mode::SGID != 0 {
            who.gid = d.gid;
            if m & mode::FMT == mode::DIR {
                m |= mode::SGID;
            }
        }
        let is_dir = matches!(data, Data::Dir { .. });
        let ino = self.add(m, rdev, who, data);
        self.dir_mut(dir, who.now)?.insert(name.to_vec(), ino);
        self.record(Rec::Enter { dir, name, ino, now: who.now });
        if is_dir {
            self.get_mut(dir)?.st.nlink += 1;
        }
        Ok(ino)
    }

    /// A new file, or a pipe, socket or device node (`m`'s type).
    pub fn create(&mut self, dir: Ino, name: &[u8], m: u32, rdev: u32, who: Who) -> Result<Ino, Errno> {
        let data = match m & mode::FMT {
            mode::REG => Data::File(BTreeMap::new()),
            mode::FIFO | mode::SOCK | mode::CHR | mode::BLK => Data::Special,
            _ => return Err(EINVAL),
        };
        self.enter(dir, name, m, rdev, who, data)
    }

    /// A file without a name (memfd_create, O_TMPFILE, shared memory),
    /// held once.
    pub fn anonymous(&mut self, m: u32, who: Who) -> Ino {
        let ino = self.add(mode::REG | m & 0o7777, 0, who, Data::File(BTreeMap::new()));
        if let Some(i) = self.inodes.get_mut(&ino) {
            i.st.nlink = 0;
            i.held = 1;
        }
        ino
    }

    pub fn mkdir(&mut self, dir: Ino, name: &[u8], perm: u32, who: Who) -> Result<Ino, Errno> {
        self.enter(dir, name, mode::DIR | perm & 0o7777, 0, who, Data::Dir { entries: BTreeMap::new(), parent: dir })
    }

    pub fn symlink(&mut self, dir: Ino, name: &[u8], target: &[u8], who: Who) -> Result<Ino, Errno> {
        if target.is_empty() {
            return Err(ENOENT);
        }
        self.enter(dir, name, mode::LNK | 0o777, 0, who, Data::Link(target.to_vec()))
    }

    pub fn link(&mut self, ino: Ino, dir: Ino, name: &[u8], now: i64) -> Result<(), Errno> {
        check_name(name)?;
        if self.get(ino)?.st.is_dir() {
            return Err(EPERM);
        }
        let d = self.dir_mut(dir, now)?;
        if d.contains_key(name) {
            return Err(EEXIST);
        }
        d.insert(name.to_vec(), ino);
        let st = &mut self.get_mut(ino)?.st;
        st.nlink += 1;
        st.ctime = now;
        self.record(Rec::Enter { dir, name, ino, now });
        Ok(())
    }

    pub fn unlink(&mut self, dir: Ino, name: &[u8], now: i64) -> Result<(), Errno> {
        let ino = self.lookup(dir, name)?;
        if self.get(ino)?.st.is_dir() {
            return Err(EISDIR);
        }
        self.dir_mut(dir, now)?.remove(name);
        self.record(Rec::Leave { dir, name, now });
        let st = &mut self.get_mut(ino)?.st;
        st.nlink = st.nlink.saturating_sub(1);
        st.ctime = now;
        self.reap(ino);
        Ok(())
    }

    pub fn rmdir(&mut self, dir: Ino, name: &[u8], now: i64) -> Result<(), Errno> {
        if name == b"." {
            return Err(EINVAL);
        }
        if name == b".." {
            return Err(ENOTEMPTY);
        }
        let ino = self.lookup(dir, name)?;
        if !self.dir(ino)?.is_empty() {
            return Err(ENOTEMPTY);
        }
        self.dir_mut(dir, now)?.remove(name);
        self.record(Rec::Leave { dir, name, now });
        self.get_mut(dir)?.st.nlink -= 1;
        self.get_mut(ino)?.st.nlink = 0;
        self.reap(ino);
        Ok(())
    }

    /// Remove a name and everything below it.
    pub fn remove_all(&mut self, dir: Ino, name: &[u8], now: i64) -> Result<(), Errno> {
        // (Depth first, without recursion: the tree may be deep.)
        let top = self.lookup(dir, name)?;
        if !self.get(top)?.st.is_dir() {
            return self.unlink(dir, name, now);
        }
        let mut stack: Vec<(Ino, Vec<u8>)> = alloc::vec![(dir, name.to_vec())];
        while let Some((d, n)) = stack.last().cloned() {
            let i = self.lookup(d, &n)?;
            let sub = self.dir(i)?.iter().find(|(_, x)| self.inodes.get(x).is_some_and(|x| x.st.is_dir())).map(|(k, _)| k.clone());
            if let Some(s) = sub {
                stack.push((i, s));
                continue;
            }
            let names: Vec<Vec<u8>> = self.dir(i)?.keys().cloned().collect();
            for f in names {
                self.unlink(i, &f, now)?;
            }
            self.rmdir(d, &n, now)?;
            stack.pop();
        }
        Ok(())
    }

    /// rename(): `to` is replaced, unless `keep` (RENAME_NOREPLACE).
    pub fn rename(&mut self, from_dir: Ino, from: &[u8], to_dir: Ino, to: &[u8], keep: bool, now: i64) -> Result<(), Errno> {
        if [from, to].iter().any(|n| *n == b"." || *n == b"..") {
            return Err(EBUSY);
        }
        check_name(to)?;
        let ino = self.lookup(from_dir, from)?;
        let is_dir = self.get(ino)?.st.is_dir();
        if self.get(to_dir)?.st.nlink == 0 {
            return Err(ENOENT);
        }
        // Not below itself.
        if is_dir {
            let mut d = to_dir;
            loop {
                if d == ino {
                    return Err(EINVAL);
                }
                if d == ROOT {
                    break;
                }
                d = self.lookup(d, b"..")?;
            }
        }
        let mut over = false;
        match self.lookup(to_dir, to) {
            Ok(_) if keep => return Err(EEXIST),
            Ok(old) if old == ino => return Ok(()),
            Ok(old) => match (is_dir, self.get(old)?.st.is_dir()) {
                (true, false) => return Err(ENOTDIR),
                (false, true) => return Err(EISDIR),
                (true, true) => self.rmdir(to_dir, to, now)?,
                (false, false) => {
                    self.unlink(to_dir, to, now)?;
                    over = true;
                }
            },
            Err(ENOENT) => {}
            Err(e) => return Err(e),
        }
        if let (true, Some(d)) = (over, &mut self.disk) {
            d.renamed(ino);
        }
        self.dir_mut(from_dir, now)?.remove(from);
        self.dir_mut(to_dir, now)?.insert(to.to_vec(), ino);
        self.record(Rec::Leave { dir: from_dir, name: from, now });
        self.record(Rec::Enter { dir: to_dir, name: to, ino, now });
        let i = self.get_mut(ino)?;
        i.st.ctime = now;
        if let Data::Dir { parent, .. } = &mut i.data {
            *parent = to_dir;
            self.get_mut(from_dir)?.st.nlink -= 1;
            self.get_mut(to_dir)?.st.nlink += 1;
        }
        Ok(())
    }

    /// RENAME_EXCHANGE.
    pub fn exchange(&mut self, a_dir: Ino, a: &[u8], b_dir: Ino, b: &[u8], now: i64) -> Result<(), Errno> {
        let (x, y) = (self.lookup(a_dir, a)?, self.lookup(b_dir, b)?);
        if self.get(x)?.st.is_dir() || self.get(y)?.st.is_dir() {
            return Err(EINVAL);
        }
        self.dir_mut(a_dir, now)?.insert(a.to_vec(), y);
        self.dir_mut(b_dir, now)?.insert(b.to_vec(), x);
        self.record(Rec::Enter { dir: a_dir, name: a, ino: y, now });
        self.record(Rec::Enter { dir: b_dir, name: b, ino: x, now });
        Ok(())
    }

    pub fn chmod(&mut self, ino: Ino, perm: u32, now: i64) -> Result<(), Errno> {
        let st = &mut self.get_mut(ino)?.st;
        st.mode = st.mode & mode::FMT | perm & 0o7777;
        st.ctime = now;
        self.record_attr(ino);
        Ok(())
    }

    pub fn chown(&mut self, ino: Ino, uid: Option<u32>, gid: Option<u32>, now: i64) -> Result<(), Errno> {
        let st = &mut self.get_mut(ino)?.st;
        st.uid = uid.unwrap_or(st.uid);
        st.gid = gid.unwrap_or(st.gid);
        if st.is_file() {
            st.mode &= !(mode::SUID | mode::SGID);
        }
        st.ctime = now;
        self.record_attr(ino);
        Ok(())
    }

    pub fn utimes(&mut self, ino: Ino, atime: Option<i64>, mtime: Option<i64>, now: i64) -> Result<(), Errno> {
        let st = &mut self.get_mut(ino)?.st;
        st.atime = atime.unwrap_or(st.atime);
        st.mtime = mtime.unwrap_or(st.mtime);
        st.ctime = now;
        self.record_attr(ino);
        Ok(())
    }

    fn file(&self, ino: Ino) -> Result<(&Pages<P>, u64), Errno> {
        let i = self.get(ino)?;
        match &i.data {
            Data::File(p) => Ok((p, i.st.size)),
            Data::Dir { .. } => Err(EISDIR),
            _ => Err(EINVAL),
        }
    }

    /// Fewer bytes than there are, or AWAY for none, if the next page is
    /// not in memory.
    pub fn read(&mut self, ino: Ino, off: u64, out: &mut [u8]) -> Result<usize, Errno> {
        let size = self.file(ino)?.1;
        let Some(Inode { data: Data::File(pages), .. }) = self.inodes.get_mut(&ino) else { return Err(EINVAL) };
        let n = (size.saturating_sub(off)).min(out.len() as u64) as usize;
        let mut done = 0;
        while done < n {
            let at = off + done as u64;
            let o = (at % PAGE) as usize;
            let k = (PAGE as usize - o).min(n - done);
            match pages.get_mut(&(at / PAGE)) {
                Some(s) => match &s.page {
                    Some(p) => {
                        s.used = true;
                        p.read(o, &mut out[done..done + k]);
                    }
                    None if done > 0 => return Ok(done),
                    None => return Err(AWAY),
                },
                None => out[done..done + k].fill(0),
            }
            done += k;
        }
        Ok(n)
    }

    /// Page `index` for writing: made if it is not there, the file's own if
    /// a snapshot shares it. The file's size does not change. `whole`: all
    /// of it will be written.
    fn own_page(&mut self, ino: Ino, index: u64, whole: bool) -> Result<P, Errno> {
        let i = self.inodes.get_mut(&ino).ok_or(ENOENT)?;
        let Data::File(pages) = &mut i.data else { return Err(EINVAL) };
        if let Some(s) = pages.get_mut(&index) {
            s.used = true;
            match &s.page {
                Some(p) if s.cow => {
                    s.page = Some(if whole { P::zeroed() } else { p.copy() }.ok_or(ENOSPC)?);
                    s.cow = false;
                }
                Some(_) => {}
                None if whole => {
                    s.page = Some(P::zeroed().ok_or(ENOSPC)?);
                    s.cow = false;
                    if let Some(d) = &mut self.disk {
                        d.resident += 1;
                    }
                }
                None => return Err(AWAY),
            }
            return Ok(s.page.clone().unwrap());
        }
        let p = P::zeroed().ok_or(ENOSPC)?;
        pages.insert(index, Slot { page: Some(p.clone()), at: NONE, cow: false, used: true });
        self.pages += 1;
        if let Some(d) = &mut self.disk {
            d.resident += 1;
            d.changed(ino, index);
        }
        Ok(p)
    }

    /// Write into one page.
    fn put(&mut self, ino: Ino, index: u64, o: usize, data: &[u8]) -> Result<(), Errno> {
        self.own_page(ino, index, data.len() == PAGE as usize)?.write(o, data);
        if let Some(d) = &mut self.disk {
            d.changed(ino, index);
        }
        Ok(())
    }

    /// The file is about to grow, with a gap up to `to`: what a program
    /// wrote behind its end through a mapping is not to come to light.
    fn clear_tail(&mut self, ino: Ino, to: u64) -> Result<(), Errno> {
        let (pages, size) = self.file(ino)?;
        let o = (size % PAGE) as usize;
        if to > size && o != 0 && pages.contains_key(&(size / PAGE)) {
            let zero = [0u8; PAGE as usize];
            self.put(ino, size / PAGE, o, &zero[o..])?;
        }
        Ok(())
    }

    /// What a program wrote through a mapping counts as a change now.
    pub(crate) fn touched(&mut self, ino: Ino, now: i64) {
        if let Ok(i) = self.get_mut(ino) {
            (i.st.mtime, i.st.ctime) = (now, now);
        }
        if let Some(d) = &mut self.disk {
            d.grown(ino);
        }
    }

    /// AWAY changes nothing; it comes unless all of [`Fs::edges`] (of the
    /// first byte and the one after the last) are in memory.
    pub fn write(&mut self, ino: Ino, off: u64, data: &[u8], now: i64) -> Result<usize, Errno> {
        self.file(ino)?;
        if data.is_empty() {
            return Ok(0);
        }
        if off.checked_add(data.len() as u64).is_none_or(|e| e > SIZE_MAX) {
            return Err(EFBIG);
        }
        if !self.edges(ino, &[off, off + data.len() as u64]).is_empty() {
            return Err(AWAY);
        }
        self.clear_tail(ino, off)?;
        let mut done = 0;
        let mut r = Ok(());
        while done < data.len() {
            let at = off + done as u64;
            let o = (at % PAGE) as usize;
            let k = (PAGE as usize - o).min(data.len() - done);
            match self.put(ino, at / PAGE, o, &data[done..done + k]) {
                Ok(()) => {}
                Err(e) => {
                    r = Err(e);
                    break;
                }
            }
            done += k;
        }
        if done == 0 {
            r?;
        }
        let st = &mut self.get_mut(ino)?.st;
        st.size = st.size.max(off + done as u64);
        st.mtime = now;
        st.ctime = now;
        if let Some(d) = &mut self.disk {
            d.grown(ino);
        }
        Ok(done)
    }

    pub fn truncate(&mut self, ino: Ino, size: u64, now: i64) -> Result<(), Errno> {
        let (_, old) = self.file(ino)?;
        if size > SIZE_MAX {
            return Err(EFBIG);
        }
        if !self.edges(ino, &[size]).is_empty() {
            return Err(AWAY);
        }
        self.clear_tail(ino, size)?;
        if size < old {
            // What is left of the last page is zero if the file grows again.
            let tail = size % PAGE;
            if tail != 0 && self.file(ino)?.0.contains_key(&(size / PAGE)) {
                let zero = [0u8; PAGE as usize];
                self.put(ino, size / PAGE, tail as usize, &zero[tail as usize..])?;
            }
            if let Data::File(p) = &mut self.get_mut(ino)?.data {
                let gone = p.split_off(&size.div_ceil(PAGE));
                self.lost(ino, gone);
            }
        }
        let st = &mut self.get_mut(ino)?.st;
        st.size = size;
        st.mtime = now;
        st.ctime = now;
        self.record(Rec::Size { ino, size, now });
        Ok(())
    }

    /// fallocate's hole: the bytes become zero, whole pages are given back.
    pub fn punch(&mut self, ino: Ino, off: u64, len: u64, now: i64) -> Result<(), Errno> {
        let (_, size) = self.file(ino)?;
        let end = off.saturating_add(len).min(size);
        if off < end && !self.edges(ino, &[off, end]).is_empty() {
            return Err(AWAY);
        }
        let zero = [0u8; PAGE as usize];
        let mut at = off;
        while at < end {
            let o = at % PAGE;
            let k = (PAGE - o).min(end - at);
            if self.file(ino)?.0.contains_key(&(at / PAGE)) {
                if k == PAGE {
                    if let Data::File(p) = &mut self.get_mut(ino)?.data {
                        let gone = p.remove(&(at / PAGE)).map(|s| (at / PAGE, s)).into_iter().collect();
                        self.lost(ino, gone);
                    }
                } else {
                    self.put(ino, at / PAGE, o as usize, &zero[..k as usize])?;
                }
            }
            at += k;
        }
        self.get_mut(ino)?.st.mtime = now;
        self.record(Rec::Punch { ino, off, len, now });
        Ok(())
    }

    /// The page a mapping shows at page `index`: Ok(None) is a hole read
    /// (zeros). `own`: for shared memory, where the page must be the one
    /// `write` changes. Beyond the end of the file: EFAULT (SIGBUS).
    pub fn map(&mut self, ino: Ino, index: u64, own: bool) -> Result<Option<P>, Errno> {
        let size = self.file(ino)?.1;
        if index >= size.div_ceil(PAGE) {
            return Err(EFAULT);
        }
        if own {
            let p = self.own_page(ino, index, false)?;
            if self.disk.as_ref().is_some_and(|l| !l.loose.contains_key(&(ino, index))) {
                let mut b = [0u8; PAGE as usize];
                p.read(0, &mut b);
                if let Some(l) = &mut self.disk {
                    l.loose.insert((ino, index), sum(0, &b));
                }
            }
            return Ok(Some(p));
        }
        match self.slot_mut(ino, index) {
            None => Ok(None),
            Some(s) => {
                s.used = true;
                s.page.clone().map(Some).ok_or(AWAY)
            }
        }
    }

    /// lseek's SEEK_DATA and SEEK_HOLE.
    pub fn seek(&self, ino: Ino, off: u64, hole: bool) -> Result<u64, Errno> {
        let (pages, size) = self.file(ino)?;
        if off >= size {
            return Err(ENXIO);
        }
        if hole {
            let mut i = off / PAGE;
            while pages.contains_key(&i) {
                i += 1;
            }
            return Ok((i * PAGE).clamp(off, size));
        }
        match pages.range(off / PAGE..).next() {
            Some((&i, _)) if i * PAGE < size => Ok((i * PAGE).max(off)),
            _ => Err(ENXIO),
        }
    }

    /// The inode at an absolute path without following links; for the
    /// kernel's own set-up and for layers.
    pub fn find(&self, path: &[u8]) -> Result<Ino, Errno> {
        path.split(|&b| b == b'/').filter(|p| !p.is_empty() && *p != b".").try_fold(ROOT, |d, n| self.lookup(d, n))
    }

    /// The directory `path`, made with all above it where it is not there.
    pub fn make_dirs(&mut self, path: &[u8], perm: u32, who: Who) -> Result<Ino, Errno> {
        let mut d = ROOT;
        for n in path.split(|&b| b == b'/').filter(|p| !p.is_empty() && *p != b".") {
            d = match self.lookup(d, n) {
                Ok(i) => i,
                Err(ENOENT) => self.mkdir(d, n, perm, who)?,
                Err(e) => return Err(e),
            };
        }
        self.dir(d)?;
        Ok(d)
    }
}
