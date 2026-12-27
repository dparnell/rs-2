//! ext2, ext3 and ext4, the Linux file systems: read-only.
//!
//! Shared by the kernel (its EXT2 driver, `kernel/src/fs/extfs.rs`) and
//! tests. Reads files and directories of any of the three: the old block
//! maps and extent trees, linear and hashed (htree) directories (read as
//! linear: the hash index is laid out so that a linear reader sees it as
//! empty entries), inline data, 32- and 64-bit group descriptors,
//! meta_bg, and extended attributes (`user.*` ones are given to OS/2 as
//! its EAs). Nothing is ever written.
//!
//! A volume with an INCOMPAT feature this reader does not know is not
//! mounted ([`Error::Unsupported`]). RO_COMPAT features are not looked at:
//! they only matter to a writer. Checksums (metadata_csum) are not
//! verified.
//!
//! The journal: a volume Linux did not unmount (INCOMPAT_RECOVER set)
//! has its jbd2 journal replayed into an in-memory overlay when it is
//! mounted (`journal.rs`): reads of a block the journal holds a newer copy
//! of come from the journal. The disk is not changed, so Linux still
//! replays the journal itself when it next mounts the volume. A journal on
//! another device cannot be replayed: the volume is mounted as it is, and
//! [`Volume::journal`] says so.
//!
//! Names are bytes on disk, by convention UTF-8. They are given as code
//! page text (one character U+0000-U+00FF per code page byte, as in the
//! `hpfs` and `jfs` crates): characters outside the code page become `_`.
//! Lookups are case-insensitive on top of the case-sensitive names: an
//! exact match wins, otherwise the first name that matches ignoring case.
//! Symbolic links show as files whose content is the link's target;
//! device nodes, FIFOs and sockets are not listed. The on-disk layout is
//! described in `docs/formats/ext4.md`.

#![no_std]

#[cfg(test)]
extern crate std;

extern crate alloc;

mod journal;
pub mod layout;
mod xattr;

#[cfg(test)]
mod tests;

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec;
use alloc::vec::Vec;

pub use jfs::CodePage;
pub use journal::Journal;

use layout::*;

/// Errors, mapped to OS/2 codes by the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Io,
    /// The device does not hold an ext2/3/4 volume.
    NotExt,
    /// An ext volume with an INCOMPAT feature this reader does not know
    /// (the flags in question).
    Unsupported(u32),
    NotFound,
    PathNotFound,
    NotADirectory,
    IsADirectory,
    Corrupt,
    /// Every write: the driver is read-only.
    ReadOnly,
}

pub type Result<T> = core::result::Result<T, Error>;

/// A block device. Reads are whole sectors and may span several.
pub trait BlockDevice {
    fn sector_size(&self) -> usize;
    fn sector_count(&self) -> u64;
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<()>;
}

/// OS/2 attribute bits given to files.
pub mod attr {
    pub const READONLY: u8 = 0x01;
    /// Names starting with `.` (hidden by Linux convention).
    pub const HIDDEN: u8 = 0x02;
    pub const DIRECTORY: u8 = 0x10;
}

/// What an entry is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    File,
    Dir,
    /// A symbolic link: read as a file holding its target.
    Symlink,
}

/// A file or directory.
#[derive(Debug, Clone)]
pub struct Entry {
    /// Name as code page text; empty for the root.
    pub name: String,
    pub kind: Kind,
    pub attr: u8,
    pub size: u64,
    pub ino: u32,
    /// Seconds since 1970, UTC. `created` is the inode's crtime where it
    /// has one, else its ctime.
    pub created: u32,
    pub accessed: u32,
    pub modified: u32,
    /// Size of the `user.*` attributes as an OS/2 FEA list (with its
    /// 4-byte length), 0 if there are none.
    pub ea_size: u32,
}

impl Entry {
    pub fn is_dir(&self) -> bool {
        self.kind == Kind::Dir
    }
}

/// An extended attribute (`user.NAME` given as `NAME`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ea {
    /// FEA flags (always 0).
    pub flags: u8,
    pub name: Vec<u8>,
    pub value: Vec<u8>,
}

#[derive(Debug, Clone, Copy)]
pub struct Info {
    pub total_blocks: u64,
    pub free_blocks: u64,
    pub block_size: u32,
    pub serial: u32,
}

/// Bytes of metadata blocks cached.
const CACHE_BYTES: usize = 4 << 20;
/// The largest directory read (more than a million names).
const MAX_DIR: u64 = 64 << 20;

/// Directories whose entries are kept.
const DIRS_KEPT: usize = 64;

/// A directory entry as stored: name bytes, inode, file type (0 if the
/// volume has none).
#[derive(Clone)]
struct RawEnt {
    name: Vec<u8>,
    ino: u32,
    ftype: u8,
}

pub struct Volume<D: BlockDevice> {
    pub dev: D,
    pub sb: Super,
    bs: u32,
    /// Group descriptors: inode table block of each group.
    itable: Vec<u64>,
    cache: BTreeMap<u64, Arc<Vec<u8>>>,
    dirs: BTreeMap<u32, Arc<Vec<RawEnt>>>,
    journal: Journal,
    /// Code page of names.
    pub cp: CodePage,
    pub serial: u32,
    /// Volume label (code page text, up to 16 characters).
    pub label: String,
}

/// Path components (`\` or `/` separated).
fn components(path: &str) -> impl Iterator<Item = &str> {
    path.split(['\\', '/']).filter(|s| !s.is_empty() && *s != ".")
}

impl<D: BlockDevice> Volume<D> {
    /// Mount, replaying the journal into memory if Linux left it in use.
    pub fn mount(dev: D) -> Result<Self> {
        Self::mount_opts(dev, true)
    }

    /// Mount; `replay` false leaves a journal that needs recovery alone
    /// (the volume then reads as the disk holds it).
    pub fn mount_opts(dev: D, replay: bool) -> Result<Self> {
        let mut b = vec![0u8; 1024];
        read_bytes(&dev, SB_OFFSET, &mut b)?;
        let sb = Super::parse(&b).ok_or(Error::NotExt)?;
        let unknown = sb.incompat & !feature::INCOMPAT_KNOWN;
        if unknown != 0 {
            return Err(Error::Unsupported(unknown));
        }
        let mut v = Volume {
            dev,
            bs: sb.block_size,
            sb,
            itable: Vec::new(),
            cache: BTreeMap::new(),
            dirs: BTreeMap::new(),
            journal: Journal::default(),
            cp: CodePage::builtin(850),
            serial: 0,
            label: String::new(),
        };
        v.load_groups()?;
        if v.sb.incompat & feature::INCOMPAT_RECOVER != 0 {
            v.journal = if !replay {
                Journal::NotReplayed("not asked to")
            } else if v.sb.journal_inum == 0 || v.sb.journal_dev != 0 {
                Journal::NotReplayed("external journal")
            } else {
                match journal::replay(&mut v) {
                    Ok(j) => j,
                    Err(_) => Journal::NotReplayed("journal unreadable"),
                }
            };
            if let Journal::Replayed { .. } = v.journal {
                // The superblock and descriptors may be in the journal.
                v.cache.clear();
                let blk = SB_OFFSET / v.bs as u64;
                let off = (SB_OFFSET % v.bs as u64) as usize;
                let b = v.block(blk)?;
                let sb = Super::parse(&b[off..off + 1024]).ok_or(Error::Corrupt)?;
                if sb.incompat & !feature::INCOMPAT_KNOWN != 0 || sb.block_size != v.bs {
                    return Err(Error::Corrupt);
                }
                v.sb = sb;
                v.load_groups()?;
            }
        }
        v.serial = le32(&v.sb.uuid, 0);
        v.label = v.text(&v.sb.volume_name.split(|&c| c == 0).next().unwrap_or(&[]).to_vec());
        Ok(v)
    }

    /// What was done with the journal at mount.
    pub fn journal(&self) -> &Journal {
        &self.journal
    }

    pub fn block_size(&self) -> u32 {
        self.bs
    }

    pub fn info(&self) -> Info {
        Info {
            total_blocks: self.sb.blocks_count,
            free_blocks: self.sb.free_blocks.min(self.sb.blocks_count),
            block_size: self.bs,
            serial: self.serial,
        }
    }

    fn load_groups(&mut self) -> Result<()> {
        let groups = self.sb.group_count();
        let per = self.bs / self.sb.desc_size;
        let is64 = self.sb.desc_size >= 64;
        let mut t = Vec::with_capacity(groups as usize);
        let mut g = 0;
        while g < groups {
            let b = self.block(self.sb.desc_block(g / per))?;
            for i in 0..per.min(groups - g) {
                let d = &b[(i * self.sb.desc_size) as usize..];
                let hi = if is64 { (le32(d, 0x28) as u64) << 32 } else { 0 };
                t.push(le32(d, 8) as u64 | hi);
            }
            g += per;
        }
        self.itable = t;
        Ok(())
    }

    // ---- Blocks ----

    /// Read block `n` from the disk itself (no journal overlay).
    fn disk_block(&self, n: u64, buf: &mut [u8]) -> Result<()> {
        if n >= self.sb.blocks_count {
            return Err(Error::Corrupt);
        }
        read_bytes(&self.dev, n * self.bs as u64, buf)
    }

    /// Block `n` as the volume holds it (the journal's copy if newer).
    fn read_block_into(&self, n: u64, buf: &mut [u8]) -> Result<()> {
        match self.journal.overlay(n) {
            Some(src) => {
                self.disk_block(src.block, buf)?;
                if src.escaped {
                    buf[..4].copy_from_slice(&journal::MAGIC.to_be_bytes());
                }
                Ok(())
            }
            None => self.disk_block(n, buf),
        }
    }

    /// A metadata block, cached.
    fn block(&mut self, n: u64) -> Result<Arc<Vec<u8>>> {
        if let Some(b) = self.cache.get(&n) {
            return Ok(b.clone());
        }
        let mut b = vec![0u8; self.bs as usize];
        self.read_block_into(n, &mut b)?;
        if self.cache.len() * self.bs as usize >= CACHE_BYTES {
            self.cache.clear();
        }
        let b = Arc::new(b);
        self.cache.insert(n, b.clone());
        Ok(b)
    }

    // ---- Inodes ----

    pub(crate) fn inode(&mut self, ino: u32) -> Result<Inode> {
        if ino == 0 || ino > self.sb.inodes_count {
            return Err(Error::Corrupt);
        }
        let g = (ino - 1) / self.sb.inodes_per_group;
        let idx = (ino - 1) % self.sb.inodes_per_group;
        let table = *self.itable.get(g as usize).ok_or(Error::Corrupt)?;
        let off = idx as u64 * self.sb.inode_size as u64;
        let b = self.block(table.checked_add(off / self.bs as u64).ok_or(Error::Corrupt)?)?;
        let o = (off % self.bs as u64) as usize;
        Ok(Inode { ino, raw: b[o..o + self.sb.inode_size as usize].to_vec() })
    }

    /// Where logical block `lb` of `ino` is: `(Some(physical), n)` for a
    /// run of `n` contiguous blocks, `(None, n)` for `n` blocks of hole
    /// (or of uninitialized extent, which reads as zeros).
    fn map(&mut self, ino: &Inode, lb: u32) -> Result<(Option<u64>, u32)> {
        if ino.flags() & iflag::EXTENTS != 0 {
            self.map_extent(ino, lb)
        } else {
            self.map_indirect(ino, lb)
        }
    }

    fn map_extent(&mut self, ino: &Inode, lb: u32) -> Result<(Option<u64>, u32)> {
        let mut node: Vec<u8> = ino.i_block().to_vec();
        // The first logical block not covered below this node.
        let mut limit = u64::from(u32::MAX) + 1;
        for _ in 0..8 {
            if le16(&node, 0) != EXT_MAGIC {
                return Err(Error::Corrupt);
            }
            let n = (le16(&node, 2) as usize).min((node.len() - 12) / 12);
            let depth = le16(&node, 6);
            let first = |i: usize| le32(&node, 12 + i * 12);
            // The last entry starting at or before lb.
            let i = (0..n).take_while(|&i| first(i) <= lb).last();
            if depth == 0 {
                let next = match i {
                    Some(i) => (i + 1 < n).then(|| first(i + 1) as u64),
                    None => (n > 0).then(|| first(0) as u64),
                }
                .unwrap_or(limit)
                .min(limit);
                let hole = |from: u64| (next.saturating_sub(from)).clamp(1, u32::MAX as u64) as u32;
                let Some(i) = i else { return Ok((None, hole(lb as u64))) };
                let e = &node[12 + i * 12..24 + i * 12];
                let start = le32(e, 0);
                let raw_len = le16(e, 4);
                let (len, uninit) = if raw_len > EXT_INIT_MAX_LEN { (raw_len - EXT_INIT_MAX_LEN, true) } else { (raw_len, false) };
                let pblk = (le16(e, 6) as u64) << 32 | le32(e, 8) as u64;
                let off = lb - start;
                if off >= len as u32 {
                    return Ok((None, hole(lb as u64)));
                }
                let run = len as u32 - off;
                return Ok((if uninit { None } else { Some(pblk + off as u64) }, run));
            }
            let Some(i) = i else {
                let next = if n > 0 { first(0) as u64 } else { limit };
                return Ok((None, (next.min(limit) - lb as u64).clamp(1, u32::MAX as u64) as u32));
            };
            if i + 1 < n {
                limit = limit.min(first(i + 1) as u64);
            }
            let e = &node[12 + i * 12..24 + i * 12];
            let child = (le16(e, 8) as u64) << 32 | le32(e, 4) as u64;
            node = self.block(child)?.to_vec();
        }
        Err(Error::Corrupt)
    }

    fn map_indirect(&mut self, ino: &Inode, lb: u32) -> Result<(Option<u64>, u32)> {
        let p = (self.bs / 4) as u64;
        let ib = ino.i_block();
        let lb = lb as u64;
        if lb < 12 {
            let at = |i: u64| le32(ib, i as usize * 4);
            let first = at(lb);
            let mut n = 1;
            while lb + n < 12 && (if first == 0 { at(lb + n) == 0 } else { at(lb + n) as u64 == first as u64 + n }) {
                n += 1;
            }
            return Ok(((first != 0).then_some(first as u64), n as u32));
        }
        // Levels: single, double, triple indirect.
        let mut base = 12u64;
        let mut span = p;
        for level in 0..3u32 {
            if lb < base + span {
                let mut blk = le32(ib, (12 + level) as usize * 4) as u64;
                let mut rel = lb - base;
                let mut sub = span;
                loop {
                    if blk == 0 {
                        // A missing indirect block: the rest of its range is hole.
                        let left = sub - rel % sub;
                        return Ok((None, left.min(u32::MAX as u64) as u32));
                    }
                    sub /= p;
                    let b = self.block(blk)?;
                    let i = rel / sub;
                    if sub == 1 {
                        let at = |i: u64| le32(&b, i as usize * 4);
                        let first = at(i);
                        let mut n = 1;
                        while i + n < p && (if first == 0 { at(i + n) == 0 } else { at(i + n) as u64 == first as u64 + n }) {
                            n += 1;
                        }
                        return Ok(((first != 0).then_some(first as u64), n as u32));
                    }
                    blk = le32(&b, i as usize * 4) as u64;
                    rel %= sub;
                }
            }
            base += span;
            span *= p;
        }
        Ok((None, 1))
    }

    /// Read bytes of an inode's data (regular file, directory, slow
    /// symlink, EA inode). Returns how many were read.
    fn read_data(&mut self, ino: &Inode, off: u64, buf: &mut [u8]) -> Result<usize> {
        let size = ino.size();
        if off >= size {
            return Ok(0);
        }
        let len = ((size - off).min(buf.len() as u64)) as usize;
        let buf = &mut buf[..len];
        if ino.flags() & iflag::INLINE_DATA != 0 {
            let data = self.inline_data(ino)?;
            buf.fill(0);
            if (off as usize) < data.len() {
                let n = (data.len() - off as usize).min(len);
                buf[..n].copy_from_slice(&data[off as usize..off as usize + n]);
            }
            return Ok(len);
        }
        if ino.kind() == S_IFLNK && self.fast_symlink(ino) {
            let t = &ino.i_block()[..size.min(60) as usize];
            buf.copy_from_slice(&t[off as usize..off as usize + len]);
            return Ok(len);
        }
        let bs = self.bs as u64;
        let mut done = 0usize;
        let mut tmp = Vec::new();
        while done < len {
            let pos = off + done as u64;
            let lb = pos / bs;
            if lb > u32::MAX as u64 {
                return Err(Error::Corrupt);
            }
            let (phys, run) = self.map(ino, lb as u32)?;
            let in_blk = (pos % bs) as usize;
            let avail = (run as u64 * bs - in_blk as u64).min((len - done) as u64) as usize;
            let out = &mut buf[done..done + avail];
            match phys {
                None => out.fill(0),
                Some(p) => {
                    let whole = in_blk == 0 && avail % bs as usize == 0;
                    let nblk = (in_blk + avail).div_ceil(bs as usize) as u64;
                    if whole && !self.journal.overlaps(p, nblk) {
                        // Straight into the caller's buffer.
                        if p + nblk > self.sb.blocks_count {
                            return Err(Error::Corrupt);
                        }
                        read_bytes(&self.dev, p * bs, out)?;
                    } else {
                        tmp.resize(bs as usize, 0);
                        let mut o = 0;
                        for i in 0..nblk {
                            self.read_block_into(p + i, &mut tmp)?;
                            let from = if i == 0 { in_blk } else { 0 };
                            let n = (bs as usize - from).min(avail - o);
                            out[o..o + n].copy_from_slice(&tmp[from..from + n]);
                            o += n;
                        }
                    }
                }
            }
            done += avail;
        }
        Ok(len)
    }

    /// A symlink whose target is in i_block.
    fn fast_symlink(&self, ino: &Inode) -> bool {
        if ino.flags() & (iflag::EXTENTS | iflag::INLINE_DATA) != 0 || ino.size() >= 60 {
            return false;
        }
        let ea = if ino.file_acl() != 0 { self.bs / 512 } else { 0 };
        ino.blocks_lo().saturating_sub(ea) == 0
    }

    /// The data of an inline-data inode: i_block, then the
    /// `system.data` attribute.
    fn inline_data(&mut self, ino: &Inode) -> Result<Vec<u8>> {
        let mut d = ino.i_block().to_vec();
        if let Some(more) = self.xattrs(ino)?.into_iter().find(|x| x.index == 7 && x.name == b"data") {
            d.extend_from_slice(&more.value);
        }
        Ok(d)
    }

    // ---- Names ----

    /// Name bytes (UTF-8, or anything) to code page text.
    fn text(&self, raw: &[u8]) -> String {
        let mut s = String::new();
        let mut rest = raw;
        while !rest.is_empty() {
            match core::str::from_utf8(rest) {
                Ok(t) => {
                    push_cp(&self.cp, &mut s, t);
                    break;
                }
                Err(e) => {
                    let (good, bad) = rest.split_at(e.valid_up_to());
                    push_cp(&self.cp, &mut s, core::str::from_utf8(good).unwrap());
                    // A byte that is not UTF-8: taken as Latin-1.
                    let c = char::from(bad[0]);
                    s.push(self.cp.from_ucs(c as u16).map_or('_', char::from));
                    rest = &bad[1..];
                }
            }
        }
        s
    }

    // ---- Directories ----

    fn dir_entries(&mut self, dir: &Inode) -> Result<Arc<Vec<RawEnt>>> {
        if let Some(d) = self.dirs.get(&dir.ino) {
            return Ok(d.clone());
        }
        let filetype = self.sb.incompat & feature::INCOMPAT_FILETYPE != 0;
        let mut out = Vec::new();
        if dir.flags() & iflag::INLINE_DATA != 0 {
            // The parent's inode number, then entries in the rest of
            // i_block, then in system.data.
            let d = self.inline_data(dir)?;
            parse_dirents(&d[4..60], 0, filetype, &mut out);
            if d.len() > 60 {
                parse_dirents(&d[60..], 0, filetype, &mut out);
            }
        } else {
            let size = dir.size();
            let bs = self.bs as u64;
            // A damaged size must not keep the reader busy for ever.
            if size > MAX_DIR.min(self.dev.sector_count().saturating_mul(self.dev.sector_size() as u64)) {
                return Err(Error::Corrupt);
            }
            let mut b = vec![0u8; bs as usize];
            let mut pos = 0;
            while pos < size {
                let n = self.read_data(dir, pos, &mut b)?;
                if n == 0 {
                    break;
                }
                parse_dirents(&b[..n], self.bs, filetype, &mut out);
                pos += bs;
            }
        }
        let out = Arc::new(out);
        if self.dirs.len() >= DIRS_KEPT {
            self.dirs.clear();
        }
        self.dirs.insert(dir.ino, out.clone());
        Ok(out)
    }

    /// An entry from its inode. None for what is not shown (device nodes,
    /// FIFOs, sockets, encrypted files).
    fn entry(&mut self, name: String, ino: Inode) -> Result<Option<Entry>> {
        let kind = match ino.kind() {
            S_IFDIR => Kind::Dir,
            S_IFREG => Kind::File,
            S_IFLNK => Kind::Symlink,
            _ => return Ok(None),
        };
        if ino.flags() & iflag::ENCRYPT != 0 {
            return Ok(None);
        }
        let mut a = 0;
        if kind == Kind::Dir {
            a |= attr::DIRECTORY;
        } else if ino.mode() & 0o200 == 0 {
            a |= attr::READONLY;
        }
        if name.starts_with('.') {
            a |= attr::HIDDEN;
        }
        let ea_size = self.user_eas(&ino).map(|e| fea_list_size(&e)).unwrap_or(0);
        Ok(Some(Entry {
            name,
            kind,
            attr: a,
            size: if kind == Kind::Dir { 0 } else { ino.size() },
            ino: ino.ino,
            created: ino.crtime().unwrap_or(ino.ctime()),
            accessed: ino.atime(),
            modified: ino.mtime(),
            ea_size,
        }))
    }

    pub fn root_entry(&mut self) -> Result<Entry> {
        let ino = self.inode(ROOT_INO)?;
        if !ino.is_dir() {
            return Err(Error::Corrupt);
        }
        self.entry(String::new(), ino)?.ok_or(Error::Corrupt)
    }

    /// The entries of a directory (not `.` and `..`).
    pub fn read_dir(&mut self, dir: &Entry) -> Result<Vec<Entry>> {
        if !dir.is_dir() {
            return Err(Error::NotADirectory);
        }
        let ino = self.inode(dir.ino)?;
        let ents = self.dir_entries(&ino)?;
        let mut out = Vec::with_capacity(ents.len());
        for e in ents.iter() {
            if e.ftype != 0 && !matches!(e.ftype, 1 | 2 | 7) {
                continue;
            }
            let name = self.text(&e.name);
            let i = self.inode(e.ino)?;
            if let Some(en) = self.entry(name, i)? {
                out.push(en);
            }
        }
        Ok(out)
    }

    /// Find `name` (code page text) in directory inode `dir`: the exact
    /// name, otherwise one that differs only in case.
    fn find(&mut self, dir: &Inode, name: &str) -> Result<Option<(String, u32)>> {
        let ents = self.dir_entries(dir)?;
        let key = fold(&self.cp, name);
        let mut ci = None;
        for e in ents.iter() {
            let n = self.text(&e.name);
            if n == name {
                return Ok(Some((n, e.ino)));
            }
            if ci.is_none() && fold(&self.cp, &n) == key {
                ci = Some((n, e.ino));
            }
        }
        Ok(ci)
    }

    /// Look up a path relative to the root.
    pub fn lookup(&mut self, path: &str) -> Result<Entry> {
        let parts: Vec<&str> = components(path).collect();
        let mut cur = self.inode(ROOT_INO)?;
        let mut name = String::new();
        for (i, p) in parts.iter().enumerate() {
            let last = i + 1 == parts.len();
            if !cur.is_dir() {
                return Err(Error::PathNotFound);
            }
            let (n, ino) = match self.find(&cur, p)? {
                Some(f) => f,
                None if last => return Err(Error::NotFound),
                None => return Err(Error::PathNotFound),
            };
            if *p == ".." {
                name = String::new();
            } else {
                name = n;
            }
            cur = self.inode(ino)?;
        }
        match self.entry(name, cur)? {
            Some(e) => Ok(e),
            None => Err(if parts.is_empty() { Error::Corrupt } else { Error::NotFound }),
        }
    }

    /// Read from a file (or a symlink's target text).
    pub fn read(&mut self, e: &Entry, off: u64, buf: &mut [u8]) -> Result<usize> {
        if e.is_dir() {
            return Err(Error::IsADirectory);
        }
        let ino = self.inode(e.ino)?;
        self.read_data(&ino, off, buf)
    }

    // ---- Extended attributes ----

    fn user_eas(&mut self, ino: &Inode) -> Result<Vec<Ea>> {
        let x = self.xattrs(ino)?;
        Ok(x.into_iter()
            .filter(|a| a.index == 1 && !a.name.is_empty())
            .map(|a| Ea { flags: 0, name: a.name.to_ascii_uppercase(), value: a.value })
            .collect())
    }

    /// The `user.*` attributes of a file, as OS/2 EAs (names upper-cased).
    pub fn read_eas(&mut self, e: &Entry) -> Result<Vec<Ea>> {
        let ino = self.inode(e.ino)?;
        self.user_eas(&ino)
    }
}

/// Size of an OS/2 FEA2 list holding `eas` (0 for none).
pub fn fea_list_size(eas: &[Ea]) -> u32 {
    if eas.is_empty() {
        return 0;
    }
    4 + eas.iter().map(|e| (5 + e.name.len() + 1 + e.value.len()) as u32).sum::<u32>()
}

fn push_cp(cp: &CodePage, s: &mut String, t: &str) {
    for c in t.chars() {
        let u = c as u32;
        let b = if u < 0x10000 { cp.from_ucs(u as u16) } else { None };
        // Control characters cannot be in OS/2 names either.
        s.push(match b {
            Some(b) if b >= 0x20 => char::from(b),
            _ => '_',
        });
    }
}

/// Code page text folded for case-insensitive comparison.
fn fold(cp: &CodePage, s: &str) -> Vec<u32> {
    s.chars()
        .map(|c| {
            let u = char::from_u32(cp.to_ucs(c as u32 as u8) as u32).unwrap_or(c);
            let mut up = u.to_uppercase();
            match (up.next(), up.next()) {
                (Some(x), None) => x as u32,
                _ => u as u32,
            }
        })
        .collect()
}

/// Directory entries of one block (`bs` = block size for rec_len
/// decoding; 0 inside inline data).
fn parse_dirents(b: &[u8], bs: u32, filetype: bool, out: &mut Vec<RawEnt>) {
    let mut o = 0usize;
    while o + 8 <= b.len() {
        let ino = le32(b, o);
        let raw = le16(b, o + 4) as u32;
        let rec = if bs >= 65536 && (raw == 65535 || raw == 0) {
            bs
        } else if bs >= 65536 {
            (raw & 65532) | (raw & 3) << 16
        } else {
            raw
        } as usize;
        if rec < 8 || o + rec > b.len() || rec % 4 != 0 {
            break;
        }
        let (nlen, ft) = if filetype { (b[o + 6] as usize, b[o + 7]) } else { (le16(b, o + 6) as usize, 0) };
        if ino != 0 && nlen > 0 && 8 + nlen <= rec {
            let name = &b[o + 8..o + 8 + nlen];
            if name != b"." && name != b".." {
                out.push(RawEnt { name: name.to_vec(), ino, ftype: ft });
            }
        }
        o += rec;
    }
}

/// Read `buf.len()` bytes at byte offset `off`, whatever the sector size.
fn read_bytes<D: BlockDevice>(dev: &D, off: u64, buf: &mut [u8]) -> Result<()> {
    let ss = dev.sector_size() as u64;
    if off % ss == 0 && buf.len() as u64 % ss == 0 {
        let end = off / ss + buf.len() as u64 / ss;
        if end > dev.sector_count() {
            return Err(Error::Io);
        }
        return dev.read(off / ss, buf);
    }
    let first = off / ss;
    let last = (off + buf.len() as u64).div_ceil(ss);
    let mut t = vec![0u8; ((last - first) * ss) as usize];
    if last > dev.sector_count() {
        return Err(Error::Io);
    }
    dev.read(first, &mut t)?;
    let s = (off - first * ss) as usize;
    buf.copy_from_slice(&t[s..s + buf.len()]);
    Ok(())
}
