//! exFAT, the file system of SDXC cards and most USB sticks over 32 GB,
//! after Microsoft's published exFAT specification.
//!
//! Shared by the kernel (as its exFAT driver), FORMAT and CHKDSK. Reads
//! and writes files and directories: the allocation bitmap, FAT chains
//! and contiguous ("NoFatChain") files, directory entry sets with their
//! checksums, long names with their name hashes, and the volume's
//! up-case table, by which names are compared (case-insensitively, case
//! preserved). Formats volumes ([`format`]) and checks them
//! ([`Volume::check`], [`Volume::repair`]).
//!
//! Metadata is written through at the end of each call. The volume is
//! marked dirty (VolumeFlags) at its first change and clean again by
//! [`Volume::mark_clean`]. Volumes with two FATs (TexFAT) are mounted
//! read-only. exFAT keeps no extended attributes.
//!
//! Names are Unicode (`&str`); paths are relative to the root, components
//! separated by `\` or `/`. Times are exFAT timestamps ([`Time`]): the DOS
//! date in the high 16 bits, the DOS time in the low ones (local time),
//! and the UTC offset stored with them. The on-disk layout is
//! described in `docs/formats/exfat.md`.

#![no_std]

#[cfg(test)]
extern crate std;

extern crate alloc;

mod check;
mod clusters;
mod dir;
mod file;
mod format;
#[allow(dead_code)] // documents the full on-disk layout
pub mod layout;
mod upcase;

#[cfg(test)]
mod tests;

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

pub use check::Report;
pub use format::{format, FormatParams, Geometry, MIN_BYTES};
pub use layout::{MAX_LABEL, MAX_NAME};

use layout::*;
use upcase::Upcase;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Io,
    /// The device holds no exFAT volume (or one rs2 cannot read).
    NotExfat,
    NotFound,
    PathNotFound,
    Exists,
    NotADirectory,
    IsADirectory,
    DirectoryNotEmpty,
    InvalidName,
    DiskFull,
    Corrupt,
    ReadOnly,
    AccessDenied,
}

pub type Result<T> = core::result::Result<T, Error>;

/// Error::Corrupt, telling where in test builds.
macro_rules! corrupt {
    () => {{
        #[cfg(test)]
        std::eprintln!("corrupt at {}:{}", file!(), line!());
        $crate::Error::Corrupt
    }};
}
pub(crate) use corrupt;

/// A block device. Reads and writes are whole sectors and may span
/// several.
pub trait BlockDevice {
    fn sector_size(&self) -> usize;
    fn sector_count(&self) -> u64;
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<()>;
    fn write(&self, lba: u64, buf: &[u8]) -> Result<()>;
}

impl<T: BlockDevice + ?Sized> BlockDevice for &T {
    fn sector_size(&self) -> usize {
        (**self).sector_size()
    }
    fn sector_count(&self) -> u64 {
        (**self).sector_count()
    }
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<()> {
        (**self).read(lba, buf)
    }
    fn write(&self, lba: u64, buf: &[u8]) -> Result<()> {
        (**self).write(lba, buf)
    }
}

/// File attributes (the same bits as OS/2's).
pub mod attr {
    pub const READONLY: u16 = 0x01;
    pub const HIDDEN: u16 = 0x02;
    pub const SYSTEM: u16 = 0x04;
    pub const DIRECTORY: u16 = 0x10;
    pub const ARCHIVE: u16 = 0x20;
    /// Bits a caller may set.
    pub const CHANGEABLE: u16 = READONLY | HIDDEN | SYSTEM | ARCHIVE;
}

/// A cluster chain: where a file's or directory's data lies.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Chain {
    /// First cluster, 0 if none.
    pub cluster: u32,
    /// The clusters follow each other and the FAT holds no chain.
    pub contiguous: bool,
    /// Bytes allocated; for the root directory 0 (the FAT chain's end
    /// tells).
    pub size: u64,
}

/// Where an entry set lies: the directory and the byte offset of its
/// file entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slot {
    pub dir: Chain,
    pub pos: u64,
    /// Entries in the set (file entry included).
    pub entries: u8,
}

/// A time stamp: the DOS date and time (local time) and the UTC offset
/// byte (bit 7: valid; the rest quarter hours east of UTC, signed).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Time {
    pub dos: u32,
    pub utc: u8,
}

impl From<u32> for Time {
    /// With no word on the time zone.
    fn from(dos: u32) -> Time {
        Time { dos, utc: 0 }
    }
}

impl Time {
    /// `west` minutes west of UTC, if known.
    pub fn new(dos: u32, west: Option<i32>) -> Time {
        Time { dos, utc: west.map_or(0, |w| 0x80 | (-w / 15) as u8 & 0x7f) }
    }

    /// Minutes west of UTC, if it says.
    pub fn west(&self) -> Option<i32> {
        (self.utc & 0x80 != 0).then(|| -((self.utc << 1) as i8 as i32 / 2) * 15)
    }
}

/// A file or directory.
#[derive(Debug, Clone)]
pub struct Entry {
    /// Name as stored (case preserved); empty for the root.
    pub name: String,
    pub attr: u16,
    /// Size in bytes (DataLength); for directories the bytes allocated.
    pub size: u64,
    /// Bytes written (ValidDataLength); beyond it a file reads as zeros.
    pub valid: u64,
    pub data: Chain,
    pub created: Time,
    pub modified: Time,
    pub accessed: Time,
    pub created_10ms: u8,
    pub modified_10ms: u8,
    /// The entry set; None for the root.
    pub slot: Option<Slot>,
}

impl Entry {
    pub fn is_dir(&self) -> bool {
        self.attr & attr::DIRECTORY != 0
    }

    /// Identifies the file while it keeps its place: the directory's
    /// first cluster and the entry's position.
    pub fn key(&self) -> (u32, u64) {
        match self.slot {
            Some(s) => (s.dir.cluster, s.pos),
            None => (0, 0),
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Info {
    pub cluster_size: u32,
    pub clusters: u32,
    pub free_clusters: u32,
    pub serial: u32,
    pub bytes_per_sector: u32,
}

/// A directory's contents, cached between calls.
pub(crate) struct DirData {
    pub data: Vec<u8>,
    pub clusters: Vec<u32>,
    /// Name hash and slot index of every set, once a name was looked for:
    /// a lookup then looks at the sets with its hash only.
    pub index: Option<alloc::collections::BTreeSet<(u16, u32)>>,
}

/// Directories kept in memory (bytes) before the cache starts again.
const DIR_CACHE_BYTES: usize = 4 << 20;
/// FAT chains of files kept as runs.
const RUNS_KEPT: usize = 256;

pub struct Volume<D: BlockDevice> {
    pub dev: D,
    /// Device sector size.
    pub(crate) ss: u32,
    /// exFAT sector size.
    pub(crate) bps: u32,
    pub(crate) cshift: u32,
    pub(crate) csize: u32,
    /// Byte offsets of the (active) FAT and the cluster heap.
    pub(crate) fat_off: u64,
    pub(crate) heap_off: u64,
    pub(crate) clusters: u32,
    pub(crate) root: u32,
    pub serial: u32,
    pub(crate) vflags: u16,
    /// The allocation bitmap, all of it, and where it lies.
    pub(crate) bitmap: Vec<u8>,
    pub(crate) bitmap_chain: Vec<u32>,
    /// Bitmap pieces (device sectors of it) changed since the last flush.
    pub(crate) bitmap_dirty: BTreeSet<u64>,
    pub(crate) free: u32,
    /// Where the next allocation starts looking.
    pub(crate) hint: u32,
    pub(crate) up: Upcase,
    /// The up-case table as stored and its first cluster (CHKDSK).
    pub(crate) upcase_chain: Chain,
    /// Volume label (Unicode).
    pub label: String,
    /// FAT sectors read (device sector index), and whether changed.
    pub(crate) fat_cache: BTreeMap<u64, (Vec<u8>, bool)>,
    pub(crate) dirs: BTreeMap<u32, DirData>,
    /// Directories that grew: their chains now (by first cluster).
    pub(crate) dir_chains: BTreeMap<u32, Chain>,
    pub(crate) dir_bytes: usize,
    /// FAT chains as runs (first cluster -> (cluster, count) runs).
    pub(crate) runs: BTreeMap<u32, Vec<(u32, u32)>>,
    /// Device writes so far: `names` is good while this has not moved.
    pub(crate) writes: core::cell::Cell<u64>,
    /// (directory's first cluster, name up-cased) → the entry, or not
    /// there; as of `names_at` writes.
    pub(crate) names: BTreeMap<(u32, Vec<u16>), Option<Entry>>,
    pub(crate) names_at: u64,
    pub(crate) readonly: bool,
    /// VolumeDirty set by us (cleared by mark_clean).
    pub(crate) marked: bool,
}

/// Name components of a path ("." skipped).
fn components(path: &str) -> Vec<&str> {
    path.split(['\\', '/']).filter(|s| !s.is_empty() && *s != ".").collect()
}

/// Is `n` a valid name (UTF-16)?
pub fn valid_name(n: &[u16]) -> bool {
    let dot = '.' as u16;
    if n.is_empty() || n.len() > MAX_NAME || n == [dot] || n == [dot, dot] {
        return false;
    }
    n.iter().all(|&c| c >= 0x20 && !"\\/:*?\"<>|".encode_utf16().any(|x| x == c))
}

impl<D: BlockDevice> Volume<D> {
    pub fn mount(dev: D) -> Result<Self> {
        let ss = dev.sector_size() as u32;
        if !ss.is_power_of_two() || !(512..=4096).contains(&ss) {
            return Err(Error::NotExfat);
        }
        // The main boot region, or the backup if the main one is damaged.
        let mut b = Self::read_boot(&dev, 0);
        if b.is_err() {
            b = Self::read_boot(&dev, 1);
        }
        let (b, bps) = b?;
        let cshift = b[boot::SECTOR_SHIFT] as u32 + b[boot::CLUSTER_SHIFT] as u32;
        let fat_len = rd32(&b, boot::FAT_LENGTH) as u64 * bps as u64;
        let clusters = rd32(&b, boot::CLUSTER_COUNT);
        let nfats = b[boot::NUMBER_OF_FATS];
        let vflags = rd16(&b, boot::VOLUME_FLAGS);
        let active = if nfats == 2 && vflags & vflag::ACTIVE_FAT != 0 { 1 } else { 0 };
        let mut v = Volume {
            ss,
            bps,
            cshift,
            csize: 1 << cshift,
            fat_off: rd32(&b, boot::FAT_OFFSET) as u64 * bps as u64 + active * fat_len,
            heap_off: rd32(&b, boot::HEAP_OFFSET) as u64 * bps as u64,
            clusters,
            root: rd32(&b, boot::ROOT_CLUSTER),
            serial: rd32(&b, boot::SERIAL),
            vflags,
            bitmap: Vec::new(),
            bitmap_chain: Vec::new(),
            bitmap_dirty: BTreeSet::new(),
            free: 0,
            hint: FIRST,
            up: Upcase::identity(),
            upcase_chain: Chain { cluster: 0, contiguous: false, size: 0 },
            label: String::new(),
            fat_cache: BTreeMap::new(),
            dirs: BTreeMap::new(),
            dir_chains: BTreeMap::new(),
            dir_bytes: 0,
            runs: BTreeMap::new(),
            writes: core::cell::Cell::new(0),
            names: BTreeMap::new(),
            names_at: 0,
            readonly: nfats != 1,
            marked: false,
            dev,
        };
        if (clusters as u64 + 2) * 4 > fat_len
            || v.heap_off + ((clusters as u64) << cshift) > v.dev.sector_count() * ss as u64
            || !v.valid_cluster(v.root)
        {
            return Err(Error::NotExfat);
        }
        v.load_root_metadata()?;
        Ok(v)
    }

    /// Boot region `which` (0 main, 1 backup): its boot sector, checked,
    /// and the exFAT sector size.
    fn read_boot(dev: &D, which: u64) -> Result<(Vec<u8>, u32)> {
        let ss = dev.sector_size() as u64;
        let mut s0 = vec![0u8; ss as usize];
        // The backup region's place depends on the sector size, which its
        // own boot sector tells: try each.
        let shifts: &[u32] = if which == 0 { &[0] } else { &[9, 10, 11, 12] };
        for &sh in shifts {
            let off = if which == 0 { 0 } else { BOOT_REGION << sh };
            if off % ss != 0 {
                continue;
            }
            dev.read(off / ss, &mut s0)?;
            if &s0[boot::NAME..boot::NAME + 8] != FS_NAME || rd16(&s0, boot::SIGNATURE) != 0xaa55 {
                continue;
            }
            let bshift = s0[boot::SECTOR_SHIFT] as u32;
            let cshift = s0[boot::CLUSTER_SHIFT] as u32;
            if !(9..=12).contains(&bshift)
                || bshift + cshift > 25
                || s0[boot::ZERO..boot::ZERO + 53].iter().any(|&x| x != 0)
                || s0[boot::REVISION + 1] != 1
                || (which == 1 && bshift != sh)
            {
                continue;
            }
            let bps = 1usize << bshift;
            // The whole region, for its checksum.
            let len = (BOOT_REGION as usize * bps).next_multiple_of(ss as usize);
            let mut r = vec![0u8; len];
            dev.read(off / ss, &mut r)?;
            let sum = boot_checksum(&r, bps);
            let sums = &r[11 * bps..12 * bps];
            if sums.chunks_exact(4).any(|c| u32::from_le_bytes(c.try_into().unwrap()) != sum) {
                continue;
            }
            r.truncate(bps.max(512));
            return Ok((r, bps as u32));
        }
        Err(Error::NotExfat)
    }

    /// Read the root directory's bitmap, up-case table and label entries.
    fn load_root_metadata(&mut self) -> Result<()> {
        let root = self.root_chain();
        self.load_dir(root)?;
        let d = &self.dirs[&root.cluster].data;
        let (mut bm, mut uc, mut label) = (None, None, String::new());
        for e in d.chunks_exact(DENTRY) {
            match e[0] {
                etype::END => break,
                etype::BITMAP if e[1] & 1 == 0 => bm = Some((rd32(e, 20), rd64(e, 24))),
                etype::UPCASE => uc = Some((rd32(e, 4), rd32(e, 20), rd64(e, 24))),
                etype::LABEL => {
                    let n = (e[1] as usize).min(MAX_LABEL);
                    let u: Vec<u16> = (0..n).map(|i| rd16(e, 2 + 2 * i)).collect();
                    label = String::from_utf16_lossy(&u);
                }
                _ => {}
            }
        }
        let (bc, blen) = bm.ok_or(Error::NotExfat)?;
        if blen < (self.clusters as u64).div_ceil(8) || !self.valid_cluster(bc) {
            return Err(Error::NotExfat);
        }
        let chain = Chain { cluster: bc, contiguous: false, size: blen.next_multiple_of(self.csize as u64) };
        self.bitmap_chain = self.chain_clusters(chain)?;
        let mut bm = vec![0u8; (blen as usize).next_multiple_of(self.csize as usize)];
        self.read_clusters(&self.bitmap_chain.clone(), &mut bm)?;
        bm.truncate((self.clusters as usize).div_ceil(8));
        // Bits past the last cluster are not ours to count.
        if self.clusters % 8 != 0 {
            let last = bm.len() - 1;
            bm[last] &= (1u8 << (self.clusters % 8)) - 1;
        }
        self.bitmap = bm;
        self.free = self.clusters - self.bitmap.iter().map(|b| b.count_ones()).sum::<u32>();
        let (sum, uc_cluster, uc_len) = uc.ok_or(Error::NotExfat)?;
        if !self.valid_cluster(uc_cluster) || uc_len == 0 || uc_len > 0x20000 {
            return Err(Error::NotExfat);
        }
        let ch = Chain { cluster: uc_cluster, contiguous: false, size: uc_len.next_multiple_of(self.csize as u64) };
        let cl = self.chain_clusters(ch)?;
        let mut t = vec![0u8; cl.len() << self.cshift];
        self.read_clusters(&cl, &mut t)?;
        t.truncate(uc_len as usize);
        if table_checksum(&t) != sum {
            return Err(corrupt!());
        }
        self.up = Upcase::parse(&t);
        self.upcase_chain = Chain { cluster: uc_cluster, contiguous: false, size: uc_len };
        self.label = label;
        Ok(())
    }

    pub(crate) fn valid_cluster(&self, c: u32) -> bool {
        c >= FIRST && c - FIRST < self.clusters
    }

    pub(crate) fn root_chain(&self) -> Chain {
        Chain { cluster: self.root, contiguous: false, size: 0 }
    }

    // ---- Device I/O at byte offsets ----

    pub(crate) fn read_at(&self, off: u64, buf: &mut [u8]) -> Result<()> {
        let ss = self.ss as u64;
        if off % ss == 0 && buf.len() as u64 % ss == 0 {
            return self.dev.read(off / ss, buf);
        }
        let start = off / ss * ss;
        let end = (off + buf.len() as u64).next_multiple_of(ss);
        let mut t = vec![0u8; (end - start) as usize];
        self.dev.read(start / ss, &mut t)?;
        let o = (off - start) as usize;
        buf.copy_from_slice(&t[o..o + buf.len()]);
        Ok(())
    }

    pub(crate) fn write_at(&self, off: u64, data: &[u8]) -> Result<()> {
        self.writes.set(self.writes.get() + 1);
        let ss = self.ss as u64;
        if off % ss == 0 && data.len() as u64 % ss == 0 {
            return self.dev.write(off / ss, data);
        }
        let start = off / ss * ss;
        let end = (off + data.len() as u64).next_multiple_of(ss);
        let mut t = vec![0u8; (end - start) as usize];
        self.dev.read(start / ss, &mut t)?;
        let o = (off - start) as usize;
        t[o..o + data.len()].copy_from_slice(data);
        self.dev.write(start / ss, &t)
    }

    pub(crate) fn cluster_off(&self, c: u32) -> u64 {
        self.heap_off + (((c - FIRST) as u64) << self.cshift)
    }

    /// Read whole clusters into `buf` (cluster after cluster), merging
    /// neighbours into one request.
    pub(crate) fn read_clusters(&self, cl: &[u32], buf: &mut [u8]) -> Result<()> {
        let cs = self.csize as usize;
        let mut i = 0;
        while i < cl.len() {
            let mut n = 1;
            while i + n < cl.len() && cl[i + n] == cl[i] + n as u32 && n < 256 {
                n += 1;
            }
            self.read_at(self.cluster_off(cl[i]), &mut buf[i * cs..(i + n) * cs])?;
            i += n;
        }
        Ok(())
    }

    pub(crate) fn check_writable(&mut self) -> Result<()> {
        if self.readonly {
            return Err(Error::ReadOnly);
        }
        if !self.marked {
            self.set_dirty(true)?;
            self.marked = true;
        }
        Ok(())
    }

    /// Set or clear VolumeDirty in the main boot sector (outside the
    /// checksum).
    fn set_dirty(&mut self, dirty: bool) -> Result<()> {
        let f = if dirty { self.vflags | vflag::DIRTY } else { self.vflags & !vflag::DIRTY };
        let mut b = [0u8; 2];
        b.copy_from_slice(&f.to_le_bytes());
        self.write_at(boot::VOLUME_FLAGS as u64, &b)?;
        if !dirty {
            let used = (self.clusters - self.free) as u64;
            let pct = if self.clusters == 0 { 0 } else { (used * 100 / self.clusters as u64) as u8 };
            self.write_at(boot::PERCENT_IN_USE as u64, &[pct])?;
        }
        self.vflags = f;
        Ok(())
    }

    /// Was the volume left dirty by whoever wrote it last?
    pub fn was_dirty(&self) -> bool {
        self.vflags & vflag::DIRTY != 0 && !self.marked
    }

    /// Clear VolumeDirty (at shutdown); the next change sets it again.
    pub fn mark_clean(&mut self) -> Result<()> {
        if self.marked && !self.readonly {
            self.flush()?;
            self.set_dirty(false)?;
            self.marked = false;
        }
        Ok(())
    }

    pub fn set_readonly(&mut self, ro: bool) {
        self.readonly = ro;
    }

    pub fn is_readonly(&self) -> bool {
        self.readonly
    }

    /// Forget the directories, chains and names kept and the clean FAT
    /// sectors (the disk may have been written behind the volume's back).
    pub fn forget_lookups(&mut self) {
        self.dirs.clear();
        self.dir_bytes = 0;
        self.runs.clear();
        self.fat_cache.retain(|_, v| v.1);
        self.writes.set(self.writes.get() + 1);
    }

    /// Write out the FAT and bitmap pieces changed.
    pub fn flush(&mut self) -> Result<()> {
        let ss = self.ss as u64;
        let dirty: Vec<u64> = self.fat_cache.iter().filter(|(_, v)| v.1).map(|(&k, _)| k).collect();
        for s in dirty {
            let e = self.fat_cache.get_mut(&s).unwrap();
            e.1 = false;
            self.writes.set(self.writes.get() + 1);
            self.dev.write(s, &e.0)?;
        }
        if self.fat_cache.len() > 1024 {
            self.fat_cache.clear();
        }
        let pieces: Vec<u64> = core::mem::take(&mut self.bitmap_dirty).into_iter().collect();
        let cs = self.csize as u64;
        for p in pieces {
            let off = p * ss;
            let ci = (off / cs) as usize;
            let Some(&c) = self.bitmap_chain.get(ci) else { continue };
            let mut b = vec![0u8; ss as usize];
            let from = off as usize;
            let n = self.bitmap.len().saturating_sub(from).min(ss as usize);
            b[..n].copy_from_slice(&self.bitmap[from..from + n]);
            if n < ss as usize {
                // Keep what lies past the bitmap's end in that sector.
                let mut old = vec![0u8; ss as usize];
                self.read_at(self.cluster_off(c) + off % cs, &mut old)?;
                b[n..].copy_from_slice(&old[n..]);
            }
            self.write_at(self.cluster_off(c) + off % cs, &b)?;
        }
        Ok(())
    }

    pub fn info(&self) -> Info {
        Info {
            cluster_size: self.csize,
            clusters: self.clusters,
            free_clusters: self.free,
            serial: self.serial,
            bytes_per_sector: self.bps,
        }
    }

    pub fn unmount(mut self) -> Result<D> {
        self.mark_clean()?;
        Ok(self.dev)
    }

    // ---- Paths ----

    pub fn root_entry(&mut self) -> Result<Entry> {
        let cl = self.chain_clusters(self.root_chain())?;
        let size = (cl.len() as u64) << self.cshift;
        Ok(Entry {
            name: String::new(),
            attr: attr::DIRECTORY,
            size,
            valid: size,
            data: self.root_chain(),
            created: Time::default(),
            modified: Time::default(),
            accessed: Time::default(),
            created_10ms: 0,
            modified_10ms: 0,
            slot: None,
        })
    }

    /// The chain describing a directory entry's contents as a directory.
    pub(crate) fn dir_chain(e: &Entry) -> Chain {
        if e.slot.is_none() {
            Chain { size: 0, ..e.data }
        } else {
            e.data
        }
    }

    pub fn lookup(&mut self, path: &str) -> Result<Entry> {
        let parts = components(path);
        let mut stack = vec![self.root_entry()?];
        for (i, p) in parts.iter().enumerate() {
            if *p == ".." {
                if stack.len() > 1 {
                    stack.pop();
                }
                continue;
            }
            let cur = stack.last().unwrap();
            if !cur.is_dir() {
                return Err(Error::PathNotFound);
            }
            let name: Vec<u16> = p.encode_utf16().collect();
            match self.find(&Self::dir_chain(cur), &name)? {
                Some(e) => stack.push(e),
                None => return Err(if i + 1 == parts.len() { Error::NotFound } else { Error::PathNotFound }),
            }
        }
        Ok(stack.pop().unwrap())
    }

    /// The directory a path's last component goes in, and that component.
    pub(crate) fn parent_of(&mut self, path: &str) -> Result<(Entry, Vec<u16>)> {
        let parts = components(path);
        let (last, dirs) = parts.split_last().ok_or(Error::InvalidName)?;
        let mut p = String::new();
        for d in dirs {
            p.push('\\');
            p.push_str(d);
        }
        let dir = match self.lookup(&p) {
            Ok(d) => d,
            Err(Error::NotFound) => return Err(Error::PathNotFound),
            Err(e) => return Err(e),
        };
        if !dir.is_dir() {
            return Err(Error::PathNotFound);
        }
        let name: Vec<u16> = last.encode_utf16().collect();
        if !valid_name(&name) {
            return Err(Error::InvalidName);
        }
        Ok((dir, name))
    }

    pub fn create_file(&mut self, path: &str, attr_bits: u16, now: impl Into<Time>) -> Result<Entry> {
        let now = now.into();
        self.check_writable()?;
        let (dir, name) = self.parent_of(path)?;
        let dc = Self::dir_chain(&dir);
        if self.find(&dc, &name)?.is_some() {
            return Err(Error::Exists);
        }
        let mut e = Entry {
            name: String::from_utf16_lossy(&name),
            attr: (attr_bits & attr::CHANGEABLE) | attr::ARCHIVE,
            size: 0,
            valid: 0,
            data: Chain { cluster: 0, contiguous: false, size: 0 },
            created: now,
            modified: now,
            accessed: now,
            created_10ms: 0,
            modified_10ms: 0,
            slot: None,
        };
        self.insert(&dir, &name, &mut e)?;
        self.flush()?;
        Ok(e)
    }

    pub fn mkdir(&mut self, path: &str, now: impl Into<Time>) -> Result<Entry> {
        let now = now.into();
        self.check_writable()?;
        let (dir, name) = self.parent_of(path)?;
        let dc = Self::dir_chain(&dir);
        if self.find(&dc, &name)?.is_some() {
            return Err(Error::Exists);
        }
        let c = self.alloc_contiguous(1).ok_or(Error::DiskFull)?;
        let zero = vec![0u8; self.csize as usize];
        self.write_at(self.cluster_off(c), &zero)?;
        let cs = self.csize as u64;
        let mut e = Entry {
            name: String::from_utf16_lossy(&name),
            attr: attr::DIRECTORY,
            size: cs,
            valid: cs,
            data: Chain { cluster: c, contiguous: true, size: cs },
            created: now,
            modified: now,
            accessed: now,
            created_10ms: 0,
            modified_10ms: 0,
            slot: None,
        };
        if let Err(err) = self.insert(&dir, &name, &mut e) {
            self.free_run(c, 1);
            let _ = self.flush();
            return Err(err);
        }
        self.flush()?;
        Ok(e)
    }

    pub fn delete(&mut self, path: &str) -> Result<()> {
        self.check_writable()?;
        let e = self.lookup(path)?;
        if e.is_dir() {
            return Err(Error::IsADirectory);
        }
        if e.attr & attr::READONLY != 0 {
            return Err(Error::AccessDenied);
        }
        self.remove(&e, true)?;
        self.flush()
    }

    pub fn rmdir(&mut self, path: &str) -> Result<()> {
        self.check_writable()?;
        let e = self.lookup(path)?;
        if !e.is_dir() {
            return Err(Error::NotADirectory);
        }
        if e.slot.is_none() {
            return Err(Error::AccessDenied);
        }
        if !self.read_dir(&e)?.is_empty() {
            return Err(Error::DirectoryNotEmpty);
        }
        self.remove(&e, true)?;
        self.dirs.remove(&e.data.cluster);
        self.flush()
    }

    pub fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        self.check_writable()?;
        let e = self.lookup(from)?;
        let old = e.slot.ok_or(Error::AccessDenied)?;
        let (dir, name) = self.parent_of(to)?;
        let dc = Self::dir_chain(&dir);
        if let Some(t) = self.find(&dc, &name)? {
            if t.slot != Some(old) {
                return Err(Error::Exists);
            }
        }
        // A directory cannot go below itself.
        if e.is_dir() {
            let parts = components(to);
            let mut p = String::new();
            for c in &parts[..parts.len() - 1] {
                p.push('\\');
                p.push_str(c);
                if self.lookup(&p).ok().and_then(|x| x.slot) == Some(old) {
                    return Err(Error::AccessDenied);
                }
            }
        }
        let mut n = e.clone();
        n.name = String::from_utf16_lossy(&name);
        n.slot = None;
        // The new set first, then the old one goes: the data never has no
        // name. Other secondary entries (vendor extensions) stay with the
        // old set.
        self.insert(&dir, &name, &mut n)?;
        let old_e = Entry { slot: Some(old), ..e };
        self.remove(&old_e, false)?;
        self.flush()
    }

    /// Write an entry's attributes, times, size and chain back.
    pub fn update_entry(&mut self, e: &Entry) -> Result<()> {
        self.check_writable()?;
        if e.slot.is_some() {
            self.write_set(e)?;
        }
        self.flush()
    }

    pub fn set_label(&mut self, label: &str) -> Result<()> {
        self.check_writable()?;
        let u: Vec<u16> = label.encode_utf16().collect();
        if u.len() > MAX_LABEL {
            return Err(Error::InvalidName);
        }
        let mut ent = [0u8; DENTRY];
        ent[0] = etype::LABEL;
        ent[1] = u.len() as u8;
        for (i, &c) in u.iter().enumerate() {
            wr16(&mut ent, 2 + 2 * i, c);
        }
        let root = self.root_chain();
        self.load_dir(root)?;
        let d = &self.dirs[&root.cluster].data;
        let at = d.chunks_exact(DENTRY).position(|e| e[0] == etype::LABEL || e[0] == etype::LABEL & 0x7f);
        let pos = match at {
            Some(i) => i * DENTRY,
            None => {
                let mut r = self.root_entry()?;
                self.free_slots(&mut r, 1)?
            }
        };
        self.dir_write(&root, pos as u64, &ent)?;
        self.label = String::from_utf16_lossy(&u);
        self.flush()
    }
}
