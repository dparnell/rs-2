//! FAT12/16/32 file system.
//!
//! Shared by the kernel (as its FAT file system driver) and the build tool
//! (to create boot volumes). Names follow OS/2 rules: directory entries are
//! created in 8.3 form, case-insensitive matching; VFAT long names written by
//! other systems are read so such volumes are usable.
//!
//! Paths are relative to the volume root, components separated by `\` or
//! `/`.

#![no_std]

extern crate alloc;

pub mod check;
pub mod ea;
mod index;
mod name;

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

pub use name::{to_83, valid_83};

/// Errors, mapped to OS/2 codes by the caller.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Io,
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
    /// `EA DATA. SF` (or an EA file) is damaged or does not match.
    EaCorrupt,
    /// No free EA handle is left.
    EaTableFull,
    /// The EA set is larger than 64 KB.
    EaTooLong,
}

pub type Result<T> = core::result::Result<T, Error>;

/// A sector-addressed device.
pub trait BlockDevice {
    fn sector_size(&self) -> usize;
    fn sector_count(&self) -> u64;
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<()>;
    fn write(&self, lba: u64, buf: &[u8]) -> Result<()>;
    /// Everything written so far reaches the disk before anything later.
    fn sync(&self) -> Result<()> {
        Ok(())
    }
}

pub mod attr {
    pub const READONLY: u8 = 0x01;
    pub const HIDDEN: u8 = 0x02;
    pub const SYSTEM: u8 = 0x04;
    pub const VOLUME: u8 = 0x08;
    pub const DIRECTORY: u8 = 0x10;
    pub const ARCHIVE: u8 = 0x20;
    pub const LFN: u8 = 0x0f;
}

/// DOS packed date/time.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Timestamp {
    pub date: u16,
    pub time: u16,
}

impl Timestamp {
    pub fn new(year: u16, month: u8, day: u8, hour: u8, minute: u8, second: u8) -> Self {
        let y = year.saturating_sub(1980).min(127);
        Timestamp {
            date: y << 9 | (month as u16) << 5 | day as u16,
            time: (hour as u16) << 11 | (minute as u16) << 5 | (second as u16 / 2),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FatType {
    Fat12,
    Fat16,
    Fat32,
}

/// Where a directory's entries live.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Dir {
    /// The fixed root directory of FAT12/16.
    FixedRoot,
    Cluster(u32),
    /// A damaged directory: it has no cluster. Not the root, as whose
    /// cluster number 0 stands elsewhere: RD /S on such a directory would
    /// empty the drive.
    Nowhere,
}

/// Location of a directory entry (for updates).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slot {
    pub dir: Dir,
    pub index: u32,
}

#[derive(Debug, Clone)]
pub struct Entry {
    /// Name as displayed: the long name if present, else `NAME.EXT`.
    pub name: String,
    /// The 8.3 name (`NAME.EXT`).
    pub short: String,
    pub attr: u8,
    pub size: u32,
    pub cluster: u32,
    pub created: Timestamp,
    pub accessed: u16,
    pub modified: Timestamp,
    /// OS/2 extended attribute handle (FAT12/16 only; offset 0x14).
    pub ea_handle: u16,
    /// Byte 0x0C: Windows NT lower-case flags (0x08, 0x10) and, on FAT32,
    /// the FAT32.IFS EA flags ([`ea::FAT32_HAS_EAS`]).
    pub nt_flags: u8,
    pub slot: Option<Slot>,
}

impl Entry {
    pub fn is_dir(&self) -> bool {
        self.attr & attr::DIRECTORY != 0
    }

    fn root(cluster: u32) -> Entry {
        Entry {
            name: String::new(),
            short: String::new(),
            attr: attr::DIRECTORY,
            size: 0,
            cluster,
            created: Timestamp::default(),
            accessed: 0,
            modified: Timestamp::default(),
            ea_handle: 0,
            nt_flags: 0,
            slot: None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Info {
    pub fat_type: FatType,
    pub bytes_per_cluster: u32,
    pub total_clusters: u32,
    pub free_clusters: u32,
    pub serial: u32,
    pub sector_size: u32,
}

pub struct Volume<D: BlockDevice> {
    pub dev: D,
    pub fat_type: FatType,
    bps: u32,
    spc: u32,
    reserved: u32,
    fats: u32,
    fat_size: u32,
    root_entries: u32,
    root_start: u32,
    root_sectors: u32,
    data_start: u32,
    clusters: u32,
    root_cluster: u32,
    pub serial: u32,
    pub label: [u8; 11],
    /// Next cluster to try when allocating.
    hint: u32,
    free_count: Option<u32>,
    /// FAT32's FSInfo sector, which has the number of free clusters for the
    /// next system that mounts the volume (0: none).
    fsinfo: u32,
    /// This mount has marked FSInfo's count as not known, before its first
    /// change of the FAT.
    fsinfo_unknown: bool,
    readonly: bool,
    /// Files grow without zeros in the new part (`grow_raw`).
    raw: bool,
    /// Recently read FAT sectors (lba, contents), most recent last: chain
    /// walks touch the same sector for many clusters in a row.
    fat_cache: core::cell::RefCell<Vec<(u64, Vec<u8>)>>,
    /// Names found by `find_in`, by directory (0: the fixed root) and the
    /// name as asked for: a program's files are looked up again and again
    /// (DosOpen asks for the file's information, then opens it). None: no
    /// such name (a file about to be made is looked for several times).
    /// Forgotten on every write through the volume, so an entry is never
    /// stale.
    found: core::cell::RefCell<alloc::collections::BTreeMap<(u32, String), Option<Entry>>>,
    /// Directories searched more than once (index.rs).
    indexes: core::cell::RefCell<index::Indexes>,
    /// By directory (as `found`): no entry before this index is free.
    free_from: alloc::collections::BTreeMap<u32, u32>,
    dirty: core::cell::Cell<DirtyState>,
    /// Where the last writes got to in their files' chains (the first
    /// cluster, a cluster's number in the chain, the cluster), latest
    /// last: a file written in order is not followed from its start each
    /// time. Forgotten whenever a chain changes other than by growing.
    places: core::cell::RefCell<Vec<(u32, u32, u32)>>,
}

/// The boot sector's dirty flag, for a mounted volume that keeps it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum DirtyState {
    /// Nobody asked: tools that write with the volume unmounted.
    Untracked,
    /// To be set before the next write.
    Clean,
    /// Set by this mount.
    Marked,
    /// Was set at mount: a clean shutdown does not clear it, only CHKDSK.
    WasDirty,
}

/// FAT sectors kept in [`Volume::fat_cache`].
const FAT_CACHE: usize = 16;

/// Files whose place in the chain is remembered between writes.
const PLACES: usize = 4;

/// Bytes read or written in one request at most.
const TRANSFER: usize = 64 * 1024;

/// Changes of FAT entries, collected while they are in the same sector.
struct FatBatch {
    /// The sector, counted from the start of a FAT, once there is one.
    at: Option<u32>,
    sec: Vec<u8>,
}

fn rd16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

fn rd32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

/// What [`Volume`]'s memory of a directory goes by (0: the fixed root).
fn dir_key(dir: Dir) -> Option<u32> {
    match dir {
        Dir::FixedRoot => Some(0),
        Dir::Cluster(c) => Some(c),
        Dir::Nowhere => None,
    }
}

/// Whether the entry `d` with the long name `lfn` (empty: none) is called
/// `name` (`want83`: that as a short name): as comparing its name (long,
/// else short) and its short name, without case.
fn is_named(d: &[u8], lfn: &[u16], name: &str, want83: Option<&str>) -> bool {
    (!lfn.is_empty() && name::wide_eq(lfn, name)) || name::short_eq(&d[0..11], name) || want83.is_some_and(|w| name::short_eq(&d[0..11], w))
}

fn split(path: &str) -> impl Iterator<Item = &str> {
    path.split(['\\', '/']).filter(|s| !s.is_empty() && *s != ".")
}

/// Volumes have two FATs, or one; a larger number is damage.
const MAX_FATS: u32 = 4;
/// No FAT directory is longer (2 MB).
const MAX_DIR_ENTRIES: u32 = 65536;

impl<D: BlockDevice> Volume<D> {
    pub fn mount(dev: D) -> Result<Self> {
        let mut bs = vec![0u8; dev.sector_size().max(512)];
        dev.read(0, &mut bs)?;
        if bs[510] != 0x55 || bs[511] != 0xaa {
            // Some media omit the signature; require a sane BPB instead.
            if rd16(&bs, 11) == 0 {
                return Err(Error::Corrupt);
            }
        }
        let bps = rd16(&bs, 11) as u32;
        let spc = bs[13] as u32;
        let reserved = rd16(&bs, 14) as u32;
        let fats = bs[16] as u32;
        let root_entries = rd16(&bs, 17) as u32;
        let total16 = rd16(&bs, 19) as u32;
        let fat16 = rd16(&bs, 22) as u32;
        let total32 = rd32(&bs, 32);
        if !matches!(bps, 512 | 1024 | 2048 | 4096) || spc == 0 || !spc.is_power_of_two() || fats == 0 || fats > MAX_FATS {
            return Err(Error::Corrupt);
        }
        let fat_size = if fat16 != 0 { fat16 } else { rd32(&bs, 36) };
        let total = if total16 != 0 { total16 } else { total32 };
        let root_sectors = (root_entries * 32).div_ceil(bps);
        let root_start = fats.checked_mul(fat_size).and_then(|n| n.checked_add(reserved)).ok_or(Error::Corrupt)?;
        let data_start = root_start.checked_add(root_sectors).ok_or(Error::Corrupt)?;
        if total <= data_start {
            return Err(Error::Corrupt);
        }
        let clusters = (total - data_start) / spc;
        let fat_type = if clusters < 4085 {
            FatType::Fat12
        } else if clusters < 65525 {
            FatType::Fat16
        } else {
            FatType::Fat32
        };
        // A damaged boot sector may claim any size: no more clusters than
        // the FAT has entries for and the device has room for (which is
        // also how long a chain can get before it is taken for a loop).
        let bits = match fat_type {
            FatType::Fat12 => 12,
            FatType::Fat16 => 16,
            FatType::Fat32 => 32,
        };
        let entries = fat_size as u64 * bps as u64 * 8 / bits;
        let room = match dev.sector_count() {
            0 => u64::MAX,
            n => (n.saturating_mul(dev.sector_size() as u64) / bps as u64).saturating_sub(data_start as u64) / spc as u64,
        };
        let clusters = (clusters as u64).min(entries.saturating_sub(2)).min(room) as u32;
        if clusters == 0 {
            return Err(Error::Corrupt);
        }
        let (root_cluster, serial, label) = if fat_type == FatType::Fat32 {
            let mut l = [0u8; 11];
            l.copy_from_slice(&bs[71..82]);
            (rd32(&bs, 44), rd32(&bs, 67), l)
        } else {
            let mut l = [0u8; 11];
            l.copy_from_slice(&bs[43..54]);
            (0, rd32(&bs, 39), l)
        };
        let mut v = Volume {
            dev,
            fat_type,
            bps,
            spc,
            reserved,
            fats,
            fat_size,
            root_entries,
            root_start,
            root_sectors,
            data_start,
            clusters,
            root_cluster,
            serial,
            label,
            hint: 2,
            free_count: None,
            fsinfo: if fat_type == FatType::Fat32 && (1..reserved).contains(&(rd16(&bs, 48) as u32)) { rd16(&bs, 48) as u32 } else { 0 },
            fsinfo_unknown: false,
            readonly: false,
            raw: false,
            fat_cache: core::cell::RefCell::new(Vec::new()),
            found: core::cell::RefCell::new(alloc::collections::BTreeMap::new()),
            indexes: Default::default(),
            free_from: alloc::collections::BTreeMap::new(),
            dirty: core::cell::Cell::new(DirtyState::Untracked),
            places: core::cell::RefCell::new(Vec::new()),
        };
        // The label proper is the root directory entry; the boot sector
        // holds a copy.
        if let Ok((_, Some(l))) = v.label_entry() {
            v.label = l;
        }
        Ok(v)
    }

    pub fn set_readonly(&mut self, ro: bool) {
        self.readonly = ro;
    }

    pub fn cluster_size(&self) -> u32 {
        self.bps * self.spc
    }

    fn cluster_lba(&self, c: u32) -> Result<u64> {
        self.valid(c)?;
        Ok((self.data_start + (c - 2) * self.spc) as u64)
    }

    /// Is `c` a cluster of the volume? (A directory entry can say anything.)
    fn valid(&self, c: u32) -> Result<()> {
        if c < 2 || c - 2 >= self.clusters { Err(Error::Corrupt) } else { Ok(()) }
    }

    fn in_fat(&self, lba: u64) -> bool {
        (self.reserved as u64..(self.reserved + self.fats * self.fat_size) as u64).contains(&lba)
    }

    fn read_sector(&self, lba: u64, buf: &mut [u8]) -> Result<()> {
        if buf.len() != self.bps as usize || !self.in_fat(lba) {
            return self.dev.read(lba, buf);
        }
        let mut cache = self.fat_cache.borrow_mut();
        if let Some(i) = cache.iter().position(|(l, _)| *l == lba) {
            let e = cache.remove(i);
            buf.copy_from_slice(&e.1);
            cache.push(e);
            return Ok(());
        }
        self.dev.read(lba, buf)?;
        if cache.len() >= FAT_CACHE {
            cache.remove(0);
        }
        cache.push((lba, buf.to_vec()));
        Ok(())
    }

    /// Where the boot sector has the flag: bit 0 of byte 25h, as OS/2's
    /// kernel keeps it (FatDirtyBitToggle), in the FAT32 layout byte 41h.
    fn dirty_offset(&self) -> usize {
        if self.fat_type == FatType::Fat32 { 0x41 } else { 0x25 }
    }

    /// Keep the dirty flag from now on: set on the disk before the first
    /// write of the mount, cleared by [`Volume::mark_clean`].
    pub fn track_dirty(&mut self) {
        self.dirty.set(DirtyState::Clean);
    }

    /// The flag: the volume was not shut down cleanly, or this mount has
    /// written to it.
    pub fn is_dirty(&self) -> Result<bool> {
        let mut b = vec![0u8; self.bps as usize];
        self.dev.read(0, &mut b)?;
        Ok(b[self.dirty_offset()] & 1 != 0)
    }

    fn write_dirty(&self, on: bool) -> Result<()> {
        let mut b = vec![0u8; self.bps as usize];
        self.dev.read(0, &mut b)?;
        let o = self.dirty_offset();
        b[o] = b[o] & !1 | on as u8;
        self.dev.write(0, &b)?;
        self.dev.sync()
    }

    fn mark_dirty(&self) -> Result<()> {
        if self.is_dirty()? {
            self.dirty.set(DirtyState::WasDirty);
            return Ok(());
        }
        self.write_dirty(true)?;
        self.dirty.set(DirtyState::Marked);
        Ok(())
    }

    /// Put the number of free clusters and the next one to try into
    /// FAT32's FSInfo sector, if it has one (0xffffffff: not known).
    fn write_fsinfo(&self, free: u32, next: u32) -> Result<()> {
        let mut b = vec![0u8; self.bps as usize];
        self.dev.read(self.fsinfo as u64, &mut b)?;
        if rd32(&b, 0) != 0x4161_5252 || rd32(&b, 484) != 0x6141_7272 {
            return Ok(());
        }
        if (rd32(&b, 488), rd32(&b, 492)) != (free, next) {
            b[488..492].copy_from_slice(&free.to_le_bytes());
            b[492..496].copy_from_slice(&next.to_le_bytes());
            self.write_sector(self.fsinfo as u64, &b)?;
        }
        Ok(())
    }

    /// Everything is on the disk: FSInfo gets the count of free clusters,
    /// if this mount changed it and knows it, and the dirty flag is
    /// cleared, if this mount set it. A later write undoes both.
    pub fn mark_clean(&mut self) -> Result<()> {
        if let (true, Some(free)) = (self.fsinfo_unknown, self.free_count) {
            let next = if self.hint < self.clusters + 2 { self.hint } else { 2 };
            self.write_fsinfo(free, next)?;
            self.fsinfo_unknown = false;
            self.dev.sync()?;
        }
        if self.dirty.get() == DirtyState::Marked {
            self.write_dirty(false)?;
            self.dirty.set(DirtyState::Clean);
        }
        Ok(())
    }

    /// CHKDSK /F has been over the volume.
    pub fn clear_dirty(&self) -> Result<()> {
        self.write_dirty(false)
    }

    /// Forget the names `find_in` remembers and the places in chains (the
    /// disk changed, or may have, behind the volume's back).
    pub fn forget_lookups(&self) {
        self.forget_names();
        self.indexes.borrow_mut().clear();
        self.places.borrow_mut().clear();
    }

    fn forget_names(&self) {
        self.found.borrow_mut().clear();
    }

    fn write_sector(&self, lba: u64, buf: &[u8]) -> Result<()> {
        self.write_sector_entry(lba, buf, None)
    }

    /// A sector of a directory of which `only` the entry there is new.
    fn write_sector_entry(&self, lba: u64, buf: &[u8], only: Option<usize>) -> Result<()> {
        if self.readonly {
            return Err(Error::ReadOnly);
        }
        self.forget_names();
        if self.dirty.get() == DirtyState::Clean {
            self.mark_dirty()?;
        }
        // Keep cached FAT sectors in step (whole-sector writes only reach
        // the FAT; drop anything a larger write covers).
        let n = (buf.len() / self.bps as usize).max(1) as u64;
        let mut cache = self.fat_cache.borrow_mut();
        cache.retain_mut(|(l, data)| {
            if *l < lba || *l >= lba + n {
                return true;
            }
            if buf.len() == data.len() {
                data.copy_from_slice(buf);
                return true;
            }
            false
        });
        drop(cache);
        match self.dev.write(lba, buf) {
            Ok(()) => self.sector_written(lba, buf, only),
            Err(e) => {
                self.indexes.borrow_mut().clear();
                return Err(e);
            }
        }
        Ok(())
    }

    // ---- FAT access ----

    fn fat_entry(&self, c: u32) -> Result<u32> {
        self.valid(c)?;
        let bps = self.bps;
        // Following a chain, the sector is mostly that of the last look.
        if self.fat_type != FatType::Fat12 {
            let off = c * if self.fat_type == FatType::Fat32 { 4 } else { 2 };
            let (lba, i) = ((self.reserved + off / bps) as u64, (off % bps) as usize);
            if let Some((_, sec)) = self.fat_cache.borrow().last().filter(|(l, _)| *l == lba) {
                return Ok(if self.fat_type == FatType::Fat32 { rd32(sec, i) & 0x0fff_ffff } else { rd16(sec, i) as u32 });
            }
        }
        let mut sec = vec![0u8; bps as usize];
        match self.fat_type {
            FatType::Fat12 => {
                let off = c + c / 2;
                let lba = (self.reserved + off / bps) as u64;
                self.read_sector(lba, &mut sec)?;
                let i = (off % bps) as usize;
                let lo = sec[i];
                let hi = if i + 1 < bps as usize {
                    sec[i + 1]
                } else {
                    let mut next = vec![0u8; bps as usize];
                    self.read_sector(lba + 1, &mut next)?;
                    next[0]
                };
                let v = u16::from_le_bytes([lo, hi]) as u32;
                Ok(if c & 1 != 0 { v >> 4 } else { v & 0xfff })
            }
            FatType::Fat16 => {
                let off = c * 2;
                self.read_sector((self.reserved + off / bps) as u64, &mut sec)?;
                Ok(rd16(&sec, (off % bps) as usize) as u32)
            }
            FatType::Fat32 => {
                let off = c * 4;
                self.read_sector((self.reserved + off / bps) as u64, &mut sec)?;
                Ok(rd32(&sec, (off % bps) as usize) & 0x0fff_ffff)
            }
        }
    }

    /// Before a change of the FAT: FSInfo's count is no longer right. One
    /// that is wrong is worse than none: a disk taken out, or a power
    /// failure, leaves one that others count again.
    fn fat_changes(&mut self) -> Result<()> {
        if self.fsinfo != 0 && !self.fsinfo_unknown {
            self.write_fsinfo(u32::MAX, u32::MAX)?;
            self.fsinfo_unknown = true;
        }
        Ok(())
    }

    fn batch(&self) -> FatBatch {
        FatBatch { at: None, sec: vec![0u8; self.bps as usize] }
    }

    /// `set_fat_entry` for many entries: a sector is written (to every copy
    /// of the FAT) once the next change is in another one, the last with
    /// [`flush_fat`](Self::flush_fat). Until then reading an entry gives
    /// what it was. The caller forgets `places` if they go stale.
    fn batch_fat_entry(&mut self, b: &mut FatBatch, c: u32, v: u32) -> Result<()> {
        // (Entries cross sectors, and there are few.)
        if self.fat_type == FatType::Fat12 {
            return self.set_fat_entry(c, v);
        }
        self.valid(c)?;
        let off = c * if self.fat_type == FatType::Fat32 { 4 } else { 2 };
        let (at, i) = (off / self.bps, (off % self.bps) as usize);
        if b.at != Some(at) {
            self.flush_fat(b)?;
            self.read_sector((self.reserved + at) as u64, &mut b.sec)?;
            b.at = Some(at);
        }
        if self.fat_type == FatType::Fat32 {
            let v = rd32(&b.sec, i) & 0xf000_0000 | v & 0x0fff_ffff;
            b.sec[i..i + 4].copy_from_slice(&v.to_le_bytes());
        } else {
            b.sec[i..i + 2].copy_from_slice(&(v as u16).to_le_bytes());
        }
        Ok(())
    }

    fn flush_fat(&mut self, b: &mut FatBatch) -> Result<()> {
        let Some(at) = b.at.take() else { return Ok(()) };
        self.fat_changes()?;
        for copy in 0..self.fats {
            self.write_sector((self.reserved + copy * self.fat_size + at) as u64, &b.sec)?;
        }
        Ok(())
    }

    fn set_fat_entry(&mut self, c: u32, v: u32) -> Result<()> {
        self.valid(c)?;
        self.places.borrow_mut().clear();
        self.fat_changes()?;
        let bps = self.bps;
        let mut sec = vec![0u8; bps as usize];
        for copy in 0..self.fats {
            let base = self.reserved + copy * self.fat_size;
            match self.fat_type {
                FatType::Fat12 => {
                    let off = c + c / 2;
                    let lba = (base + off / bps) as u64;
                    let i = (off % bps) as usize;
                    self.read_sector(lba, &mut sec)?;
                    let mut next = vec![0u8; bps as usize];
                    let straddle = i + 1 >= bps as usize;
                    if straddle {
                        self.read_sector(lba + 1, &mut next)?;
                    }
                    let lo = sec[i];
                    let hi = if straddle { next[0] } else { sec[i + 1] };
                    let mut w = u16::from_le_bytes([lo, hi]);
                    if c & 1 != 0 {
                        w = (w & 0x000f) | ((v as u16) << 4);
                    } else {
                        w = (w & 0xf000) | (v as u16 & 0x0fff);
                    }
                    let [a, b] = w.to_le_bytes();
                    sec[i] = a;
                    if straddle {
                        next[0] = b;
                        self.write_sector(lba + 1, &next)?;
                    } else {
                        sec[i + 1] = b;
                    }
                    self.write_sector(lba, &sec)?;
                }
                FatType::Fat16 => {
                    let off = c * 2;
                    let lba = (base + off / bps) as u64;
                    self.read_sector(lba, &mut sec)?;
                    let i = (off % bps) as usize;
                    sec[i..i + 2].copy_from_slice(&(v as u16).to_le_bytes());
                    self.write_sector(lba, &sec)?;
                }
                FatType::Fat32 => {
                    let off = c * 4;
                    let lba = (base + off / bps) as u64;
                    self.read_sector(lba, &mut sec)?;
                    let i = (off % bps) as usize;
                    let old = rd32(&sec, i);
                    sec[i..i + 4].copy_from_slice(&((old & 0xf000_0000) | (v & 0x0fff_ffff)).to_le_bytes());
                    self.write_sector(lba, &sec)?;
                }
            }
        }
        Ok(())
    }

    fn eoc(&self) -> u32 {
        match self.fat_type {
            FatType::Fat12 => 0xfff,
            FatType::Fat16 => 0xffff,
            FatType::Fat32 => 0x0fff_ffff,
        }
    }

    fn is_eoc(&self, v: u32) -> bool {
        match self.fat_type {
            FatType::Fat12 => v >= 0xff8,
            FatType::Fat16 => v >= 0xfff8,
            FatType::Fat32 => v >= 0x0fff_fff8,
        }
    }

    /// Next cluster in a chain, None at the end.
    pub fn next_cluster(&self, c: u32) -> Result<Option<u32>> {
        let v = self.fat_entry(c)?;
        if self.is_eoc(v) {
            return Ok(None);
        }
        if v < 2 || v >= self.clusters + 2 {
            return Err(Error::Corrupt);
        }
        Ok(Some(v))
    }

    fn chain(&self, start: u32) -> Result<Vec<u32>> {
        let mut v = Vec::new();
        let mut c = start;
        while c >= 2 {
            v.push(c);
            if v.len() as u32 > self.clusters {
                return Err(Error::Corrupt);
            }
            match self.next_cluster(c)? {
                Some(n) => c = n,
                None => break,
            }
        }
        Ok(v)
    }

    /// How many clusters a chain has, and its last one.
    fn chain_end(&self, start: u32) -> Result<(u32, Option<u32>)> {
        let (mut n, mut last, mut c) = (0, None, start);
        while c >= 2 {
            (n, last) = (n + 1, Some(c));
            if n > self.clusters {
                return Err(Error::Corrupt);
            }
            match self.next_cluster(c)? {
                Some(x) => c = x,
                None => break,
            }
        }
        Ok((n, last))
    }

    /// The furthest place known in the chain from `start` that is not past
    /// cluster number `want`: (number, cluster).
    fn place(&self, start: u32, want: u32) -> (u32, u32) {
        match self.places.borrow().iter().find(|p| p.0 == start && p.1 <= want) {
            Some(&(_, ci, c)) => (ci, c),
            None => (0, start),
        }
    }

    fn keep_place(&self, start: u32, ci: u32, c: u32) {
        let mut p = self.places.borrow_mut();
        match p.iter().position(|p| p.0 == start) {
            Some(i) => _ = p.remove(i),
            None if p.len() >= PLACES => _ = p.remove(0),
            None => {}
        }
        p.push((start, ci, c));
    }

    /// Allocate a zeroed cluster and link it after `prev` (if any).
    fn alloc_cluster(&mut self, prev: Option<u32>) -> Result<u32> {
        let c = self.take_cluster(prev)?;
        self.zero_clusters(c, 1)?;
        Ok(c)
    }

    /// Zeros in `n` clusters from `c` on.
    fn zero_clusters(&mut self, c: u32, n: u32) -> Result<()> {
        self.zero_sectors(self.cluster_lba(c)?, n as u64 * self.spc as u64)
    }

    fn zero_sectors(&mut self, mut lba: u64, mut left: u64) -> Result<()> {
        if left == 0 || self.raw {
            return Ok(());
        }
        let most = (TRANSFER / self.bps as usize) as u64;
        let zero = vec![0u8; left.min(most) as usize * self.bps as usize];
        while left != 0 {
            let k = left.min(most);
            self.write_sector(lba, &zero[..k as usize * self.bps as usize])?;
            (lba, left) = (lba + k, left - k);
        }
        Ok(())
    }

    /// Allocate a cluster, with whatever is in it, and link it after `prev`.
    fn take_cluster(&mut self, prev: Option<u32>) -> Result<u32> {
        Ok(self.take_clusters(prev, 1)?[0].0)
    }

    /// Allocate `count` clusters, with whatever is in them, and link them
    /// after `prev`, the end of a chain (if any). Returns them in order,
    /// neighbours joined: (first, how many). With too few free ones
    /// nothing changes.
    fn take_clusters(&mut self, prev: Option<u32>, count: u32) -> Result<Vec<(u32, u32)>> {
        let mut runs: Vec<(u32, u32)> = Vec::new();
        let (n, mut left) = (self.clusters, count);
        for i in 0..n {
            if left == 0 {
                break;
            }
            let c = 2 + (self.hint - 2 + i) % n;
            if self.fat_entry(c)? == 0 {
                match runs.last_mut() {
                    Some(r) if r.0 + r.1 == c => r.1 += 1,
                    _ => runs.push((c, 1)),
                }
                left -= 1;
            }
        }
        if left != 0 {
            return Err(Error::DiskFull);
        }
        // The new part first, then the link to it.
        let mut b = self.batch();
        for (i, &(first, len)) in runs.iter().enumerate() {
            for c in first..first + len - 1 {
                self.batch_fat_entry(&mut b, c, c + 1)?;
            }
            let next = runs.get(i + 1).map_or(self.eoc(), |r| r.0);
            self.batch_fat_entry(&mut b, first + len - 1, next)?;
        }
        if let (Some(p), Some(r)) = (prev, runs.first()) {
            self.batch_fat_entry(&mut b, p, r.0)?;
        }
        self.flush_fat(&mut b)?;
        if let Some(r) = runs.last() {
            self.hint = r.0 + r.1;
        }
        if let Some(f) = self.free_count.as_mut() {
            *f = f.saturating_sub(count);
        }
        Ok(runs)
    }

    fn free_chain(&mut self, start: u32) -> Result<()> {
        // (The chain's end is found first: a damaged one stays as it is.)
        let (n, _) = self.chain_end(start)?;
        self.places.borrow_mut().clear();
        self.indexes.borrow_mut().drop_dir(start);
        let mut c = start;
        let mut b = self.batch();
        for _ in 0..n {
            let next = self.next_cluster(c)?;
            self.batch_fat_entry(&mut b, c, 0)?;
            c = next.unwrap_or(0);
        }
        self.flush_fat(&mut b)?;
        if let Some(f) = self.free_count.as_mut() {
            *f += n;
        }
        Ok(())
    }

    /// Free clusters, from the first FAT read in large pieces (one request
    /// per 64 KB rather than one per cluster).
    fn count_free(&self) -> Result<u32> {
        let width = match self.fat_type {
            FatType::Fat12 => {
                let mut f = 0;
                for c in 2..self.clusters + 2 {
                    if self.fat_entry(c)? == 0 {
                        f += 1;
                    }
                }
                return Ok(f);
            }
            FatType::Fat16 => 2u64,
            FatType::Fat32 => 4u64,
        };
        let bps = self.bps as u64;
        let end = (self.clusters as u64 + 2) * width;
        let per = (65536 / bps).max(1);
        let mut buf = vec![0u8; (per * bps) as usize];
        let mut f = 0;
        let mut sector = 0u64;
        while sector * bps < end {
            let n = per.min((end - sector * bps).div_ceil(bps));
            let chunk = &mut buf[..(n * bps) as usize];
            self.read_sector(self.reserved as u64 + sector, chunk)?;
            let first = sector * bps;
            for (i, e) in chunk.chunks_exact(width as usize).enumerate() {
                let off = first + i as u64 * width;
                if off < 2 * width || off >= end {
                    continue;
                }
                let v = if width == 2 { rd16(e, 0) as u32 } else { rd32(e, 0) & 0x0fff_ffff };
                if v == 0 {
                    f += 1;
                }
            }
            sector += n;
        }
        Ok(f)
    }

    pub fn info(&mut self) -> Result<Info> {
        let free = match self.free_count {
            Some(f) => f,
            None => {
                let f = self.count_free()?;
                self.free_count = Some(f);
                f
            }
        };
        Ok(Info {
            fat_type: self.fat_type,
            bytes_per_cluster: self.cluster_size(),
            total_clusters: self.clusters,
            free_clusters: free,
            serial: self.serial,
            sector_size: self.bps,
        })
    }

    // ---- Directories ----

    pub fn root_dir(&self) -> Dir {
        if self.fat_type == FatType::Fat32 { Dir::Cluster(self.root_cluster) } else { Dir::FixedRoot }
    }

    pub fn root_entry(&self) -> Entry {
        Entry::root(if self.fat_type == FatType::Fat32 { self.root_cluster } else { 0 })
    }

    /// Where the entries of the directory `e` are.
    pub fn dir_of(&self, e: &Entry) -> Dir {
        match e.cluster {
            0 if e.slot.is_some() => Dir::Nowhere,
            0 => self.root_dir(),
            c => Dir::Cluster(c),
        }
    }

    /// Sector LBA and byte offset of entry `index` in `dir`, None past the
    /// end of the directory.
    fn entry_pos(&self, dir: Dir, index: u32) -> Result<Option<(u64, usize)>> {
        self.entry_pos_from(dir, index, &mut self.indexed_place(dir, index))
    }

    /// As `entry_pos`, for walking a directory in order: `at` keeps the
    /// cluster reached (its number in the chain and the cluster), so the
    /// chain is not followed from its start for every entry.
    fn entry_pos_from(&self, dir: Dir, index: u32, at: &mut Option<(u32, u32)>) -> Result<Option<(u64, usize)>> {
        let per_sector = self.bps / 32;
        let start = match dir {
            Dir::Nowhere => return Ok(None),
            Dir::FixedRoot => {
                if index >= self.root_entries {
                    return Ok(None);
                }
                return Ok(Some(((self.root_start + index / per_sector) as u64, (index % per_sector * 32) as usize)));
            }
            Dir::Cluster(c) => c,
        };
        if index >= MAX_DIR_ENTRIES {
            // Its clusters are a loop.
            return Err(Error::Corrupt);
        }
        let per_cluster = per_sector * self.spc;
        let want = index / per_cluster;
        let (mut n, mut c) = match *at {
            Some((n, c)) if n <= want => (n, c),
            _ => (0, start),
        };
        while n < want {
            match self.next_cluster(c)? {
                Some(x) => c = x,
                None => return Ok(None),
            }
            n += 1;
        }
        *at = Some((n, c));
        let within = index % per_cluster;
        Ok(Some((self.cluster_lba(c)? + (within / per_sector) as u64, (within % per_sector * 32) as usize)))
    }

    /// Read all live entries of a directory (excluding `.`, `..` and the
    /// volume label).
    pub fn read_dir(&self, dir: Dir) -> Result<Vec<Entry>> {
        let mut out = Vec::new();
        self.scan_dir(dir, |d, lfn, index| {
            out.push(self.entry_from(dir, d, lfn, index));
            false
        })?;
        Ok(out)
    }

    /// Walk a directory's live entries (as `read_dir`), giving `f` each
    /// one's raw 32 bytes, its long name (empty when none) and its index,
    /// until `f` says to stop. Nothing is built for the entries passed
    /// over: a lookup in a directory of hundreds of files is then cheap.
    fn scan_dir(&self, dir: Dir, f: impl FnMut(&[u8], &[u16], u32) -> bool) -> Result<()> {
        self.scan_from(dir, 0, None, f)
    }

    /// From entry `index` on, to which `at` leads (`entry_pos_from`).
    fn scan_from(&self, dir: Dir, mut index: u32, mut at: Option<(u32, u32)>, mut f: impl FnMut(&[u8], &[u16], u32) -> bool) -> Result<()> {
        let mut lfn: Vec<u16> = Vec::new();
        // (sequence number, checksum, characters)
        let mut lfn_parts: Vec<(u8, u8, [u16; 13])> = Vec::new();
        let mut sec = vec![0u8; self.bps as usize];
        let mut off = usize::MAX - 32;
        loop {
            // (Where the entry is needs asking once a sector.)
            off += 32;
            if off >= sec.len() {
                let Some((lba, o)) = self.entry_pos_from(dir, index, &mut at)? else { break };
                self.read_sector(lba, &mut sec)?;
                off = o;
            }
            let d = &sec[off..off + 32];
            index += 1;
            if d[0] == 0 {
                break;
            }
            if d[0] == 0xe5 {
                lfn_parts.clear();
                continue;
            }
            if d[11] == attr::LFN {
                let mut chars = [0u16; 13];
                for (k, o) in [1, 3, 5, 7, 9, 14, 16, 18, 20, 22, 24, 28, 30].iter().enumerate() {
                    chars[k] = rd16(d, *o);
                }
                lfn_parts.push((d[0] & 0x1f, d[13], chars));
                continue;
            }
            if d[11] & attr::VOLUME != 0 {
                lfn_parts.clear();
                continue;
            }
            if d[0] == b'.' && (d[1..11].iter().all(|&c| c == b' ') || (d[1] == b'.' && d[2..11].iter().all(|&c| c == b' '))) {
                lfn_parts.clear();
                continue;
            }
            lfn.clear();
            if lfn_parts.is_empty() {
                if f(d, &lfn, index - 1) {
                    break;
                }
                continue;
            }
            // Long-name parts left over from an entry rewritten in place
            // (or by a system without long names) do not match.
            let mut n83 = [0u8; 11];
            n83.copy_from_slice(&d[0..11]);
            let sum = ea::lfn_checksum(&n83);
            if lfn_parts.iter().any(|p| p.1 != sum) {
                lfn_parts.clear();
            }
            lfn_parts.sort_by_key(|p| p.0);
            for (_, _, chars) in &lfn_parts {
                for &ch in chars {
                    if ch == 0 || ch == 0xffff {
                        break;
                    }
                    lfn.push(ch);
                }
            }
            lfn_parts.clear();
            if f(d, &lfn, index - 1) {
                break;
            }
        }
        Ok(())
    }

    /// The entry for raw directory entry `d` (at `index`) with long name `lfn`.
    fn entry_from(&self, dir: Dir, d: &[u8], lfn: &[u16], index: u32) -> Entry {
        let short = name::from_83(&d[0..11]);
        let long: String = char::decode_utf16(lfn.iter().copied()).map(|r| r.unwrap_or('?')).collect();
        let hi = rd16(d, 20) as u32;
        let cluster = rd16(d, 26) as u32 | if self.fat_type == FatType::Fat32 { hi << 16 } else { 0 };
        Entry {
            name: if long.is_empty() { short.clone() } else { long },
            short,
            attr: d[11],
            size: rd32(d, 28),
            cluster,
            created: Timestamp { time: rd16(d, 14), date: rd16(d, 16) },
            accessed: rd16(d, 18),
            modified: Timestamp { time: rd16(d, 22), date: rd16(d, 24) },
            ea_handle: if self.fat_type == FatType::Fat32 { 0 } else { hi as u16 },
            nt_flags: d[12],
            slot: Some(Slot { dir, index }),
        }
    }

    fn find_in(&self, dir: Dir, component: &str) -> Result<Option<Entry>> {
        let Some(k) = dir_key(dir) else { return Ok(None) };
        let key = (k, String::from(component));
        if let Some(e) = self.found.borrow().get(&key) {
            return Ok(e.clone());
        }
        let found = match self.find_indexed(dir, k, component) {
            Some(f) => f,
            None => self.find_in_dir(dir, component)?,
        };
        let mut m = self.found.borrow_mut();
        if m.len() >= 512 {
            m.clear();
        }
        m.insert(key, found.clone());
        Ok(found)
    }

    fn find_in_dir(&self, dir: Dir, component: &str) -> Result<Option<Entry>> {
        let want83 = to_83(component);
        // Most short names differ in their first character already.
        let starts = |s: &str| s.bytes().next().filter(|&b| b.is_ascii_graphic() && b != b'.').map(|b| b.to_ascii_uppercase());
        let firsts = match (starts(component), want83.as_deref().map(starts)) {
            (Some(a), None) => Some((a, a)),
            (Some(a), Some(Some(b))) => Some((a, b)),
            _ => None,
        };
        let mut found = None;
        self.scan_dir(dir, |d, lfn, index| {
            let c = d[0].to_ascii_uppercase();
            if lfn.is_empty() && firsts.is_some_and(|(a, b)| c != a && c != b) {
                return false;
            }
            let hit = is_named(d, lfn, component, want83.as_deref());
            if hit {
                found = Some(self.entry_from(dir, d, lfn, index));
            }
            hit
        })?;
        Ok(found)
    }

    /// Look up a path; the empty path is the root directory.
    pub fn lookup(&self, path: &str) -> Result<Entry> {
        let mut cur = self.root_entry();
        let parts: Vec<&str> = split(path).collect();
        for (i, p) in parts.iter().enumerate() {
            if !cur.is_dir() {
                return Err(Error::PathNotFound);
            }
            if *p == ".." {
                // Resolve via the parent directory's ".." entry.
                cur = self.parent_of(&cur)?;
                continue;
            }
            match self.find_in(self.dir_of(&cur), p)? {
                Some(e) => cur = e,
                None => return Err(if i + 1 == parts.len() { Error::NotFound } else { Error::PathNotFound }),
            }
        }
        Ok(cur)
    }

    fn parent_of(&self, dir: &Entry) -> Result<Entry> {
        if dir.cluster == 0 || dir.cluster == self.root_cluster {
            return Ok(self.root_entry());
        }
        let Some((lba, off)) = self.entry_pos(Dir::Cluster(dir.cluster), 1)? else { return Err(Error::Corrupt) };
        let mut sec = vec![0u8; self.bps as usize];
        self.read_sector(lba, &mut sec)?;
        let d = &sec[off..off + 32];
        let c = rd16(d, 26) as u32 | if self.fat_type == FatType::Fat32 { (rd16(d, 20) as u32) << 16 } else { 0 };
        if c == 0 {
            return Ok(self.root_entry());
        }
        Ok(Entry::root(c))
    }

    /// Split a path into (parent directory entry, final component).
    fn parent(&self, path: &str) -> Result<(Entry, String)> {
        let parts: Vec<&str> = split(path).collect();
        let Some((last, dirs)) = parts.split_last() else { return Err(Error::InvalidName) };
        let mut p = String::new();
        for d in dirs {
            p.push_str(d);
            p.push('\\');
        }
        let parent = self.lookup(&p).map_err(|e| if e == Error::NotFound { Error::PathNotFound } else { e })?;
        if !parent.is_dir() {
            return Err(Error::PathNotFound);
        }
        Ok((parent, String::from(*last)))
    }

    fn write_entry_raw(&mut self, slot: Slot, raw: &[u8; 32]) -> Result<()> {
        let (lba, off) = self.entry_pos(slot.dir, slot.index)?.ok_or(Error::Corrupt)?;
        let mut sec = vec![0u8; self.bps as usize];
        self.read_sector(lba, &mut sec)?;
        sec[off..off + 32].copy_from_slice(raw);
        self.write_sector(lba, &sec)
    }

    fn raw_entry(&self, e: &Entry, name83: &[u8; 11]) -> [u8; 32] {
        let mut d = [0u8; 32];
        d[0..11].copy_from_slice(name83);
        d[11] = e.attr;
        d[12] = e.nt_flags;
        d[14..16].copy_from_slice(&e.created.time.to_le_bytes());
        d[16..18].copy_from_slice(&e.created.date.to_le_bytes());
        d[18..20].copy_from_slice(&e.accessed.to_le_bytes());
        let hi = if self.fat_type == FatType::Fat32 { (e.cluster >> 16) as u16 } else { e.ea_handle };
        d[20..22].copy_from_slice(&hi.to_le_bytes());
        d[22..24].copy_from_slice(&e.modified.time.to_le_bytes());
        d[24..26].copy_from_slice(&e.modified.date.to_le_bytes());
        d[26..28].copy_from_slice(&(e.cluster as u16).to_le_bytes());
        d[28..32].copy_from_slice(&e.size.to_le_bytes());
        d
    }

    /// Rewrite an entry's metadata (size, cluster, attributes, times).
    /// The EA reference on disk (handle or FAT32 flags) is kept: it belongs
    /// to the EA code, and `e` may be an older copy.
    pub fn update_entry(&mut self, e: &Entry) -> Result<()> {
        let Some(slot) = e.slot else { return Ok(()) };
        let name83 = name::pack_83(&e.short).ok_or(Error::InvalidName)?;
        let mut raw = self.raw_entry(e, &name83);
        let (lba, off) = self.entry_pos(slot.dir, slot.index)?.ok_or(Error::Corrupt)?;
        let mut sec = vec![0u8; self.bps as usize];
        self.read_sector(lba, &mut sec)?;
        let d = &sec[off..off + 32];
        if d[0] != 0 && d[0] != 0xe5 && d[11] != attr::LFN {
            if self.fat_type == FatType::Fat32 {
                raw[12] = (raw[12] & !ea::FAT32_EA_MASK) | (d[12] & ea::FAT32_EA_MASK);
            } else {
                raw[20..22].copy_from_slice(&d[20..22]);
            }
        }
        sec[off..off + 32].copy_from_slice(&raw);
        self.write_sector_entry(lba, &sec, Some(off))
    }

    /// Write an entry exactly as given (EA reference included).
    fn write_entry(&mut self, e: &Entry) -> Result<()> {
        let Some(slot) = e.slot else { return Ok(()) };
        let name83 = name::pack_83(&e.short).ok_or(Error::InvalidName)?;
        let raw = self.raw_entry(e, &name83);
        self.write_entry_raw(slot, &raw)
    }

    /// Find a free slot in a directory, growing it if needed.
    fn free_slot(&mut self, dir: Dir) -> Result<Slot> {
        let key = dir_key(dir).ok_or(Error::Corrupt)?;
        let mut sec = vec![0u8; self.bps as usize];
        let mut cur_lba = u64::MAX;
        let mut at = None;
        let mut last_cluster = match dir {
            Dir::Cluster(c) => Some(c),
            _ => None,
        };
        let kept = self.free_from.get(&key).copied();
        let mut first = kept.or_else(|| self.indexed_free(key)).unwrap_or(0);
        if first != 0 {
            // Nothing may ever be put behind the end mark: look whether
            // the entry before is still in use.
            let used = match self.entry_pos_from(dir, first - 1, &mut at)? {
                Some((lba, off)) => {
                    self.read_sector(lba, &mut sec)?;
                    cur_lba = lba;
                    sec[off] != 0 && sec[off] != 0xe5
                }
                None => false,
            };
            if !used {
                first = 0;
            }
        }
        let mut index = first;
        loop {
            match self.entry_pos_from(dir, index, &mut at)? {
                Some((lba, off)) => {
                    if lba != cur_lba {
                        self.read_sector(lba, &mut sec)?;
                        cur_lba = lba;
                    }
                    if sec[off] == 0 || sec[off] == 0xe5 {
                        if self.free_from.len() >= 512 {
                            self.free_from.clear();
                        }
                        self.free_from.insert(key, index);
                        return Ok(Slot { dir, index });
                    }
                    index += 1;
                }
                // (The directory may have been changed by others.)
                None if first != 0 && kept.is_some() => {
                    self.free_from.remove(&key);
                    return self.free_slot(dir);
                }
                None => {
                    let Dir::Cluster(start) = dir else { return Err(Error::DiskFull) };
                    // Find the last cluster and extend.
                    let chain = self.chain(start)?;
                    last_cluster = chain.last().copied().or(last_cluster);
                    self.alloc_cluster(last_cluster)?;
                    return Ok(Slot { dir, index });
                }
            }
        }
    }

    fn create_entry(&mut self, path: &str, attr: u8, cluster: u32, now: Timestamp) -> Result<Entry> {
        if self.readonly {
            return Err(Error::ReadOnly);
        }
        let (parent, name) = self.parent(path)?;
        let short = to_83(&name).ok_or(Error::InvalidName)?;
        let pdir = self.dir_of(&parent);
        if self.find_in(pdir, &name)?.is_some() {
            return Err(Error::Exists);
        }
        let slot = self.free_slot(pdir)?;
        let e = Entry {
            name: short.clone(),
            short,
            attr,
            size: 0,
            cluster,
            created: now,
            accessed: now.date,
            modified: now,
            ea_handle: 0,
            nt_flags: 0,
            slot: Some(slot),
        };
        self.write_entry(&e)?;
        Ok(e)
    }

    /// Create an empty file. Fails if it exists.
    pub fn create_file(&mut self, path: &str, attr: u8, now: Timestamp) -> Result<Entry> {
        self.create_entry(path, attr | attr::ARCHIVE, 0, now)
    }

    pub fn mkdir(&mut self, path: &str, now: Timestamp) -> Result<Entry> {
        let (parent, _) = self.parent(path)?;
        if self.readonly {
            return Err(Error::ReadOnly);
        }
        // The cluster first: on a full disk no entry without one is left.
        let c = self.alloc_cluster(None)?;
        match self.new_dir(path, parent, c, now) {
            Ok(e) => Ok(e),
            Err(e) => {
                self.free_chain(c)?;
                Err(e)
            }
        }
    }

    /// The directory `path` in the zeroed cluster `c`: "." and "..", then
    /// its entry.
    fn new_dir(&mut self, path: &str, parent: Entry, c: u32, now: Timestamp) -> Result<Entry> {
        let mut dot = Entry { cluster: c, attr: attr::DIRECTORY, created: now, accessed: now.date, modified: now, ..Entry::root(c) };
        dot.slot = Some(Slot { dir: Dir::Cluster(c), index: 0 });
        let raw = self.raw_entry(&dot, b".          ");
        self.write_entry_raw(Slot { dir: Dir::Cluster(c), index: 0 }, &raw)?;
        let mut dotdot = parent.clone();
        if parent.cluster == self.root_cluster {
            dotdot.cluster = 0;
        }
        dotdot.attr = attr::DIRECTORY;
        dotdot.created = now;
        dotdot.modified = now;
        dotdot.size = 0;
        dotdot.ea_handle = 0;
        dotdot.nt_flags = 0;
        let raw = self.raw_entry(&dotdot, b"..         ");
        self.write_entry_raw(Slot { dir: Dir::Cluster(c), index: 1 }, &raw)?;
        self.create_entry(path, attr::DIRECTORY, c, now)
    }

    fn mark_deleted(&mut self, slot: Slot) -> Result<()> {
        let mut sec = vec![0u8; self.bps as usize];
        let mut index = slot.index;
        let mut first = true;
        if let Some(k) = dir_key(slot.dir) {
            self.free_from.remove(&k);
        }
        // The entry, then the long-name entries before it.
        loop {
            let (lba, off) = self.entry_pos(slot.dir, index)?.ok_or(Error::Corrupt)?;
            self.read_sector(lba, &mut sec)?;
            if !first && (sec[off + 11] != attr::LFN || sec[off] == 0xe5 || sec[off] == 0) {
                break;
            }
            // The last long-name part (the first on disk) carries 0x40.
            let last_part = !first && sec[off] & 0x40 != 0;
            sec[off] = 0xe5;
            self.write_sector(lba, &sec)?;
            first = false;
            if index == 0 || last_part {
                break;
            }
            index -= 1;
        }
        Ok(())
    }

    pub fn delete(&mut self, path: &str) -> Result<()> {
        let e = self.lookup(path)?;
        if e.is_dir() {
            return Err(Error::IsADirectory);
        }
        if e.attr & attr::READONLY != 0 || self.is_ea_file(&e) {
            return Err(Error::AccessDenied);
        }
        let slot = e.slot.ok_or(Error::AccessDenied)?;
        self.drop_eas(&e)?;
        if e.cluster != 0 {
            self.free_chain(e.cluster)?;
        }
        self.mark_deleted(slot)
    }

    pub fn rmdir(&mut self, path: &str) -> Result<()> {
        let e = self.lookup(path)?;
        if !e.is_dir() {
            return Err(Error::NotADirectory);
        }
        let slot = e.slot.ok_or(Error::AccessDenied)?;
        if !self.read_dir(self.dir_of(&e))?.is_empty() {
            return Err(Error::DirectoryNotEmpty);
        }
        self.drop_eas(&e)?;
        if e.cluster != 0 {
            self.free_chain(e.cluster)?;
        }
        self.mark_deleted(slot)
    }

    /// Rename or move within the volume.
    pub fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        let e = self.lookup(from)?;
        let old_slot = e.slot.ok_or(Error::AccessDenied)?;
        if self.is_ea_file(&e) {
            return Err(Error::AccessDenied);
        }
        let (parent, name) = self.parent(to)?;
        let short = to_83(&name).ok_or(Error::InvalidName)?;
        let pdir = self.dir_of(&parent);
        if let Some(existing) = self.find_in(pdir, &name)? {
            if existing.slot != Some(old_slot) {
                return Err(Error::Exists);
            }
        }
        let same_dir = old_slot.dir == pdir;
        let mut ne = e.clone();
        ne.short = short.clone();
        ne.name = short;
        if same_dir {
            // Overwrite in place (drops any long name).
            self.update_entry(&ne)?;
            return self.eas_renamed(&e, &ne);
        }
        let slot = self.free_slot(pdir)?;
        ne.slot = Some(slot);
        self.write_entry(&ne)?;
        self.mark_deleted(old_slot)?;
        self.eas_renamed(&e, &ne)?;
        if ne.is_dir() {
            // Fix "..".
            let raw_parent = if parent.cluster == self.root_cluster { 0 } else { parent.cluster };
            let (lba, off) = self.entry_pos(Dir::Cluster(ne.cluster), 1)?.ok_or(Error::Corrupt)?;
            let mut sec = vec![0u8; self.bps as usize];
            self.read_sector(lba, &mut sec)?;
            sec[off + 26..off + 28].copy_from_slice(&(raw_parent as u16).to_le_bytes());
            if self.fat_type == FatType::Fat32 {
                sec[off + 20..off + 22].copy_from_slice(&((raw_parent >> 16) as u16).to_le_bytes());
            }
            self.write_sector(lba, &sec)?;
        }
        Ok(())
    }

    // ---- File data ----

    /// Read file data at `offset`; returns bytes read.
    pub fn read(&self, e: &Entry, offset: u64, buf: &mut [u8]) -> Result<usize> {
        self.read_from(e, offset, buf, &mut None)
    }

    /// [`read`](Self::read) that starts following the file's clusters at
    /// `at`, a place in its chain an earlier read reached (its first
    /// cluster, the cluster's number in the chain and the cluster), and
    /// leaves the place it reaches there: reading a file in order then
    /// costs no walk from its start each time. The caller forgets `at`
    /// when the file's clusters change.
    pub fn read_from(&self, e: &Entry, offset: u64, buf: &mut [u8], at: &mut Option<(u32, u32, u32)>) -> Result<usize> {
        if offset >= e.size as u64 {
            return Ok(0);
        }
        let len = buf.len().min((e.size as u64 - offset) as usize);
        let cs = self.cluster_size() as u64;
        let want = (offset / cs) as u32;
        let (mut ci, mut c) = match *at {
            Some((first, ci, c)) if first == e.cluster && ci <= want => (ci, c),
            _ => (0, e.cluster),
        };
        while ci < want {
            c = self.next_cluster(c)?.ok_or(Error::Corrupt)?;
            ci += 1;
        }
        *at = Some((e.cluster, ci, c));
        let mut done = 0usize;
        let mut pos = offset;
        let bps = self.bps as usize;
        while done < len {
            let in_cluster = pos % cs;
            let s = (in_cluster / bps as u64) as u32;
            let o = (in_cluster % bps as u64) as usize;
            let lba = self.cluster_lba(c)? + s as u64;
            let n = if o != 0 || len - done < bps {
                let n = (bps - o).min(len - done);
                let mut sec = vec![0u8; bps];
                self.read_sector(lba, &mut sec)?;
                buf[done..done + n].copy_from_slice(&sec[o..o + n]);
                n
            } else {
                let n = self.run(&mut ci, &mut c, s, (len - done) / bps) * bps;
                self.dev.read(lba, &mut buf[done..done + n])?;
                n
            };
            done += n;
            pos += n as u64;
            if pos % cs == 0 && done < len {
                c = self.next_cluster(c)?.ok_or(Error::Corrupt)?;
                ci += 1;
            }
            *at = Some((e.cluster, ci, c));
        }
        Ok(done)
    }

    /// How many of `want` sectors, from sector `s` of cluster `c` on, one
    /// request can transfer: those in clusters that follow one another.
    /// `c`, number `ci` in its chain, becomes the cluster with the last.
    fn run(&self, ci: &mut u32, c: &mut u32, s: u32, want: usize) -> usize {
        let want = want.min(TRANSFER / self.bps as usize);
        let mut n = (self.spc - s) as usize;
        while n < want && matches!(self.next_cluster(*c), Ok(Some(x)) if x == *c + 1) {
            (*ci, *c) = (*ci + 1, *c + 1);
            n += self.spc as usize;
        }
        n.min(want)
    }

    /// Write file data at `offset`, extending the file. Updates `e`.
    pub fn write(&mut self, e: &mut Entry, offset: u64, data: &[u8], now: Timestamp) -> Result<usize> {
        if self.readonly {
            return Err(Error::ReadOnly);
        }
        if data.is_empty() {
            return Ok(0);
        }
        let end = offset + data.len() as u64;
        if end > u32::MAX as u64 {
            return Err(Error::DiskFull);
        }
        self.ensure_clusters(e, end, offset)?;
        if offset > e.size as u64 {
            self.zero_tail(e, offset as u32, now)?;
        }
        let cs = self.cluster_size() as u64;
        let bps = self.bps as usize;
        let want = (offset / cs) as u32;
        let (mut ci, mut c) = self.place(e.cluster, want);
        while ci < want {
            c = self.next_cluster(c)?.ok_or(Error::Corrupt)?;
            ci += 1;
        }
        let mut done = 0usize;
        let mut pos = offset;
        while done < data.len() {
            let in_cluster = pos % cs;
            let s = (in_cluster / bps as u64) as u32;
            let o = (in_cluster % bps as u64) as usize;
            let lba = self.cluster_lba(c)? + s as u64;
            let n = if o != 0 || data.len() - done < bps {
                let n = (bps - o).min(data.len() - done);
                let mut sec = vec![0u8; bps];
                self.read_sector(lba, &mut sec)?;
                sec[o..o + n].copy_from_slice(&data[done..done + n]);
                self.write_sector(lba, &sec)?;
                n
            } else {
                let n = self.run(&mut ci, &mut c, s, (data.len() - done) / bps) * bps;
                self.write_sector(lba, &data[done..done + n])?;
                n
            };
            done += n;
            pos += n as u64;
            if pos % cs == 0 && done < data.len() {
                c = self.next_cluster(c)?.ok_or(Error::Corrupt)?;
                ci += 1;
            }
        }
        self.keep_place(e.cluster, ci, c);
        if end > e.size as u64 {
            e.size = end as u32;
        }
        e.modified = now;
        e.attr |= attr::ARCHIVE;
        self.update_entry(e)?;
        Ok(done)
    }

    /// Where the file's clusters are: (offset in the file, length, offset
    /// on the volume), in bytes, neighbours joined.
    pub fn disk_runs(&self, e: &Entry) -> Result<Vec<(u64, u64, u64)>> {
        let cs = self.cluster_size() as u64;
        let mut runs: Vec<(u64, u64, u64)> = Vec::new();
        if e.cluster == 0 {
            return Ok(runs);
        }
        let (mut c, mut at) = (e.cluster, 0);
        loop {
            let disk = self.cluster_lba(c)? * self.bps as u64;
            match runs.last_mut() {
                Some(r) if r.2 + r.1 == disk => r.1 += cs,
                _ => runs.push((at, cs, disk)),
            }
            at += cs;
            match self.next_cluster(c)? {
                Some(_) if at / cs > self.clusters as u64 => return Err(Error::Corrupt),
                Some(n) => c = n,
                None => return Ok(runs),
            }
        }
    }

    /// Make sure the chain covers `len` bytes. New clusters get zeros, but
    /// for the whole sectors from byte `from` on: the caller writes there
    /// up to `len`.
    fn ensure_clusters(&mut self, e: &mut Entry, len: u64, from: u64) -> Result<()> {
        let cs = self.cluster_size() as u64;
        let need = len.div_ceil(cs) as u32;
        let (mut have, mut last) = (0, None);
        if e.cluster >= 2 && need != 0 {
            let (mut ci, mut c) = self.place(e.cluster, need - 1);
            while ci + 1 < need {
                if ci >= self.clusters {
                    return Err(Error::Corrupt);
                }
                match self.next_cluster(c)? {
                    Some(n) => (ci, c) = (ci + 1, n),
                    None => break,
                }
            }
            (have, last) = (ci + 1, Some(c));
        }
        if have >= need {
            return Ok(());
        }
        let runs = self.take_clusters(last, need - have)?;
        if last.is_none() {
            e.cluster = runs[0].0;
        }
        // In sectors of the file: what the caller writes, and each run.
        let bps = self.bps as u64;
        let (a, z) = (from.div_ceil(bps), len / bps);
        let mut at = have as u64 * self.spc as u64;
        for (c, n) in runs {
            let (lba, end) = (self.cluster_lba(c)?, at + n as u64 * self.spc as u64);
            if a < z {
                self.zero_sectors(lba, a.clamp(at, end) - at)?;
                let z = z.clamp(at, end);
                self.zero_sectors(lba + (z - at), end - z)?;
            } else {
                self.zero_sectors(lba, end - at)?;
            }
            at = end;
        }
        Ok(())
    }

    /// `set_size`, but a new part keeps what was on the disk there: for the
    /// swap file, which reads nothing it has not written.
    pub fn grow_raw(&mut self, e: &mut Entry, len: u32, now: Timestamp) -> Result<()> {
        self.raw = true;
        let r = self.set_size(e, len, now);
        self.raw = false;
        r
    }

    /// The file is about to grow to `len` or beyond: zeros in the rest of
    /// its last cluster, up to there.
    fn zero_tail(&mut self, e: &Entry, len: u32, now: Timestamp) -> Result<()> {
        let (old, cs) = (e.size, self.cluster_size());
        if old % cs == 0 || len <= old {
            return Ok(());
        }
        let zeros = vec![0u8; (cs - old % cs).min(len - old) as usize];
        let mut tmp = e.clone();
        tmp.size = len;
        self.write(&mut tmp, old as u64, &zeros, now)?;
        Ok(())
    }

    /// Change the file size (truncate or extend with zeros).
    pub fn set_size(&mut self, e: &mut Entry, len: u32, now: Timestamp) -> Result<()> {
        if self.readonly {
            return Err(Error::ReadOnly);
        }
        let cs = self.cluster_size();
        if len > e.size {
            self.ensure_clusters(e, len as u64, len as u64)?;
            self.zero_tail(e, len, now)?;
        } else if e.cluster != 0 {
            let keep = len.div_ceil(cs);
            if keep == 0 {
                self.free_chain(e.cluster)?;
                e.cluster = 0;
            } else {
                let mut last = e.cluster;
                for _ in 1..keep {
                    match self.next_cluster(last)? {
                        Some(c) => last = c,
                        None => break,
                    }
                }
                if let Some(c) = self.next_cluster(last)? {
                    self.free_chain(c)?;
                    self.set_fat_entry(last, self.eoc())?;
                }
            }
        }
        e.size = len;
        e.modified = now;
        self.update_entry(e)
    }

    /// The root directory's volume label entry: (index of the first free
    /// or label slot, label if present).
    fn label_entry(&self) -> Result<(Option<u32>, Option<[u8; 11]>)> {
        let dir = self.root_dir();
        let mut sec = vec![0u8; self.bps as usize];
        let mut cur = u64::MAX;
        let mut free = None;
        let mut index = 0;
        while let Some((lba, off)) = self.entry_pos(dir, index)? {
            if lba != cur {
                self.read_sector(lba, &mut sec)?;
                cur = lba;
            }
            let d = &sec[off..off + 32];
            if d[0] == 0 {
                return Ok((free.or(Some(index)), None));
            }
            if d[0] == 0xe5 {
                free = free.or(Some(index));
            } else if d[11] != attr::LFN && d[11] & attr::VOLUME != 0 {
                let mut l = [0u8; 11];
                l.copy_from_slice(&d[0..11]);
                return Ok((Some(index), Some(l)));
            }
            index += 1;
        }
        Ok((free, None))
    }

    /// Set the volume label (root directory entry and boot sector); an
    /// empty label removes it.
    pub fn set_label(&mut self, label: &str) -> Result<()> {
        if self.readonly {
            return Err(Error::ReadOnly);
        }
        let mut l = [b' '; 11];
        for (d, s) in l.iter_mut().zip(label.bytes()) {
            *d = s.to_ascii_uppercase();
        }
        let (slot, _) = self.label_entry()?;
        let dir = self.root_dir();
        if label.is_empty() {
            if let (Some(i), Some(_)) = self.label_entry()? {
                self.mark_deleted(Slot { dir, index: i })?;
            }
        } else {
            let slot = match slot {
                Some(i) => Slot { dir, index: i },
                None => self.free_slot(dir)?,
            };
            let mut raw = [0u8; 32];
            raw[0..11].copy_from_slice(&l);
            raw[11] = attr::VOLUME;
            self.write_entry_raw(slot, &raw)?;
        }
        self.label = l;
        let mut bs = vec![0u8; self.bps as usize];
        self.read_sector(0, &mut bs)?;
        let at = if self.fat_type == FatType::Fat32 { 71 } else { 43 };
        bs[at..at + 11].copy_from_slice(if label.is_empty() { b"NO NAME    " } else { &l });
        self.write_sector(0, &bs)
    }
}

/// Parameters for [`format`].
pub struct FormatParams<'a> {
    pub label: &'a str,
    pub serial: u32,
    /// Force a FAT type; None picks by size.
    pub fat_type: Option<FatType>,
    /// Sectors before the volume (partition offset), recorded in the BPB.
    pub hidden_sectors: u32,
}

/// Create an empty FAT file system on `dev`.
pub fn format<D: BlockDevice>(dev: &D, p: &FormatParams) -> Result<()> {
    let bps = dev.sector_size() as u32;
    let total = dev.sector_count().min(u32::MAX as u64) as u32;
    let mb = total as u64 * bps as u64 / (1024 * 1024);
    let fat_type = p.fat_type.unwrap_or(if mb < 16 {
        FatType::Fat12
    } else if mb < 512 {
        FatType::Fat16
    } else {
        FatType::Fat32
    });
    let spc: u32 = match fat_type {
        FatType::Fat12 => {
            if total <= 2880 * 2 { 1 } else { 8 }
        }
        FatType::Fat16 => match mb {
            0..=64 => 4,
            65..=128 => 8,
            129..=256 => 16,
            _ => 32,
        },
        FatType::Fat32 => match mb {
            0..=8192 => 8,
            8193..=16384 => 16,
            _ => 32,
        },
    } * 512
        / bps;
    let mut spc = spc.max(1);
    // The FAT type is defined by the cluster count: keep it in range.
    let approx = |spc: u32| total / spc;
    match fat_type {
        FatType::Fat32 => {
            while approx(spc) < 65_600 && spc > 1 {
                spc /= 2;
            }
        }
        FatType::Fat16 => {
            while approx(spc) >= 65_500 && spc < 128 {
                spc *= 2;
            }
            while approx(spc) < 4_100 && spc > 1 {
                spc /= 2;
            }
        }
        FatType::Fat12 => {
            while approx(spc) >= 4_080 && spc < 128 {
                spc *= 2;
            }
        }
    }
    let reserved: u32 = if fat_type == FatType::Fat32 { 32 } else { 1 };
    let root_entries: u32 = match fat_type {
        FatType::Fat32 => 0,
        FatType::Fat12 if total <= 2880 => 224,
        _ => 512,
    };
    let root_sectors = (root_entries * 32).div_ceil(bps);
    let fats = 2;
    // Solve for the FAT size iteratively.
    let mut fat_size = 1;
    loop {
        let data = total.saturating_sub(reserved + fats * fat_size + root_sectors);
        let clusters = data / spc;
        let bytes = match fat_type {
            FatType::Fat12 => (clusters + 2) * 3 / 2 + 1,
            FatType::Fat16 => (clusters + 2) * 2,
            FatType::Fat32 => (clusters + 2) * 4,
        };
        let need = bytes.div_ceil(bps);
        if need <= fat_size {
            break;
        }
        fat_size = need;
    }
    let mut bs = vec![0u8; bps as usize];
    bs[0..3].copy_from_slice(&[0xeb, 0x3c, 0x90]);
    bs[3..11].copy_from_slice(b"RS2 4.52");
    bs[11..13].copy_from_slice(&(bps as u16).to_le_bytes());
    bs[13] = spc as u8;
    bs[14..16].copy_from_slice(&(reserved as u16).to_le_bytes());
    bs[16] = fats as u8;
    bs[17..19].copy_from_slice(&(root_entries as u16).to_le_bytes());
    if total < 0x10000 && fat_type != FatType::Fat32 {
        bs[19..21].copy_from_slice(&(total as u16).to_le_bytes());
    } else {
        bs[32..36].copy_from_slice(&total.to_le_bytes());
    }
    bs[21] = if total <= 2880 { 0xf0 } else { 0xf8 };
    bs[24..26].copy_from_slice(&63u16.to_le_bytes());
    bs[26..28].copy_from_slice(&255u16.to_le_bytes());
    bs[28..32].copy_from_slice(&p.hidden_sectors.to_le_bytes());
    let mut label = [b' '; 11];
    for (d, s) in label.iter_mut().zip(p.label.bytes()) {
        *d = s.to_ascii_uppercase();
    }
    if p.label.is_empty() {
        label = *b"NO NAME    ";
    }
    if fat_type == FatType::Fat32 {
        bs[36..40].copy_from_slice(&fat_size.to_le_bytes());
        bs[44..48].copy_from_slice(&2u32.to_le_bytes());
        bs[48..50].copy_from_slice(&1u16.to_le_bytes());
        bs[50..52].copy_from_slice(&6u16.to_le_bytes());
        bs[64] = 0x80;
        bs[66] = 0x29;
        bs[67..71].copy_from_slice(&p.serial.to_le_bytes());
        bs[71..82].copy_from_slice(&label);
        bs[82..90].copy_from_slice(b"FAT32   ");
    } else {
        bs[22..24].copy_from_slice(&(fat_size as u16).to_le_bytes());
        bs[36] = 0x80;
        bs[38] = 0x29;
        bs[39..43].copy_from_slice(&p.serial.to_le_bytes());
        bs[43..54].copy_from_slice(&label);
        bs[54..62].copy_from_slice(if fat_type == FatType::Fat12 { b"FAT12   " } else { b"FAT16   " });
    }
    bs[510] = 0x55;
    bs[511] = 0xaa;
    dev.write(0, &bs)?;
    let zero = vec![0u8; bps as usize];
    if fat_type == FatType::Fat32 {
        // FSInfo and backup boot sector.
        let mut fsi = vec![0u8; bps as usize];
        fsi[0..4].copy_from_slice(&0x4161_5252u32.to_le_bytes());
        fsi[484..488].copy_from_slice(&0x6141_7272u32.to_le_bytes());
        fsi[488..492].copy_from_slice(&0xffff_ffffu32.to_le_bytes());
        fsi[492..496].copy_from_slice(&0xffff_ffffu32.to_le_bytes());
        fsi[510] = 0x55;
        fsi[511] = 0xaa;
        dev.write(1, &fsi)?;
        dev.write(6, &bs)?;
        dev.write(7, &fsi)?;
    }
    // Clear FATs, root directory and (FAT32) the root cluster.
    let clear_end = reserved + fats * fat_size + root_sectors + if fat_type == FatType::Fat32 { spc } else { 0 };
    for s in reserved..clear_end {
        dev.write(s as u64, &zero)?;
    }
    // Media descriptor entries.
    for copy in 0..fats {
        let base = (reserved + copy * fat_size) as u64;
        let mut sec = vec![0u8; bps as usize];
        match fat_type {
            FatType::Fat12 => sec[0..3].copy_from_slice(&[bs[21], 0xff, 0xff]),
            FatType::Fat16 => sec[0..4].copy_from_slice(&[bs[21], 0xff, 0xff, 0xff]),
            FatType::Fat32 => {
                sec[0..4].copy_from_slice(&(0x0fff_ff00 | bs[21] as u32).to_le_bytes());
                sec[4..8].copy_from_slice(&0x0fff_ffffu32.to_le_bytes());
                sec[8..12].copy_from_slice(&0x0fff_ffffu32.to_le_bytes()); // root cluster
            }
        }
        dev.write(base, &sec)?;
    }
    if !p.label.is_empty() {
        // The label entry opens the root directory.
        let mut sec = vec![0u8; bps as usize];
        sec[0..11].copy_from_slice(&label);
        sec[11] = attr::VOLUME;
        dev.write((reserved + fats * fat_size) as u64, &sec)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    extern crate std;

    use super::*;
    use core::cell::RefCell;
    use std::vec::Vec;

    struct Mem(RefCell<Vec<u8>>);

    impl BlockDevice for Mem {
        fn sector_size(&self) -> usize {
            512
        }
        fn sector_count(&self) -> u64 {
            self.0.borrow().len() as u64 / 512
        }
        fn read(&self, lba: u64, buf: &mut [u8]) -> Result<()> {
            let o = lba as usize * 512;
            buf.copy_from_slice(&self.0.borrow()[o..o + buf.len()]);
            Ok(())
        }
        fn write(&self, lba: u64, buf: &[u8]) -> Result<()> {
            let o = lba as usize * 512;
            self.0.borrow_mut()[o..o + buf.len()].copy_from_slice(buf);
            Ok(())
        }
    }

    fn roundtrip(bytes: usize, ty: Option<FatType>, expect: FatType) {
        let dev = Mem(RefCell::new(std::vec![0u8; bytes]));
        format(&dev, &FormatParams { label: "TEST", serial: 0x1234, fat_type: ty, hidden_sectors: 0 }).unwrap();
        let mut v = Volume::mount(dev).unwrap();
        assert_eq!(v.fat_type, expect);
        let now = Timestamp::new(2026, 10, 18, 12, 0, 0);
        v.mkdir("OS2", now).unwrap();
        v.mkdir("OS2\\DLL", now).unwrap();
        let mut e = v.create_file("OS2\\DLL\\test.dll", 0, now).unwrap();
        let data: Vec<u8> = (0..100_000u32).map(|i| (i * 7) as u8).collect();
        v.write(&mut e, 0, &data, now).unwrap();
        let e2 = v.lookup("os2\\dll\\TEST.DLL").unwrap();
        assert_eq!(e2.size, 100_000);
        let mut back = std::vec![0u8; 100_000];
        assert_eq!(v.read(&e2, 0, &mut back).unwrap(), 100_000);
        assert_eq!(back, data);
        // Many files force directory growth.
        for i in 0..200 {
            v.create_file(&std::format!("OS2\\F{i}.TXT"), 0, now).unwrap();
        }
        assert_eq!(v.read_dir(Dir::Cluster(v.lookup("OS2").unwrap().cluster)).unwrap().len(), 201);
        v.rename("OS2\\F1.TXT", "OS2\\DLL\\MOVED.TXT").unwrap();
        assert!(v.lookup("OS2\\DLL\\MOVED.TXT").is_ok());
        assert_eq!(v.lookup("OS2\\F1.TXT").unwrap_err(), Error::NotFound);
        assert_eq!(v.lookup("OS2\\DLL\\..\\F2.TXT").unwrap().short, "F2.TXT");
        let mut e3 = v.lookup("OS2\\DLL\\TEST.DLL").unwrap();
        v.set_size(&mut e3, 10, now).unwrap();
        assert_eq!(v.lookup("OS2\\DLL\\TEST.DLL").unwrap().size, 10);
        let free_before = v.info().unwrap().free_clusters;
        v.delete("OS2\\DLL\\TEST.DLL").unwrap();
        v.delete("OS2\\DLL\\MOVED.TXT").unwrap();
        v.rmdir("OS2\\DLL").unwrap();
        assert!(v.info().unwrap().free_clusters > free_before);
        assert_eq!(v.create_file("LONGFILENAME.TEXT", 0, now).unwrap_err(), Error::InvalidName);
    }

    fn sample(ty: FatType, bytes: usize) -> Volume<Mem> {
        let dev = Mem(RefCell::new(std::vec![0u8; bytes]));
        format(&dev, &FormatParams { label: "CHK", serial: 1, fat_type: Some(ty), hidden_sectors: 0 }).unwrap();
        let mut v = Volume::mount(dev).unwrap();
        let now = Timestamp::new(2026, 10, 18, 12, 0, 0);
        v.mkdir("DIR", now).unwrap();
        for (name, len) in [("A.TXT", 10_000usize), ("DIR\\B.TXT", 20_000), ("C.TXT", 5_000)] {
            let mut e = v.create_file(name, 0, now).unwrap();
            v.write(&mut e, 0, &std::vec![7u8; len], now).unwrap();
        }
        v
    }

    fn scan(v: &mut Volume<Mem>, fix: bool) -> (Vec<check::Finding>, check::Totals) {
        let mut c = check::Checker::new(v, fix).unwrap();
        c.scan().unwrap();
        c.recover(true, Timestamp::default()).unwrap();
        (c.findings.clone(), c.totals.clone())
    }

    /// On a full disk MD must leave nothing: a directory without a cluster
    /// was the root, and RD /S on it emptied the drive.
    /// Files and directories come and go at random: nothing the volume
    /// remembers (free entries, names found and not found) may be wrong,
    /// also when a removed directory's cluster becomes another's.
    #[test]
    fn many_names_come_and_go() {
        for (ty, bytes) in [(FatType::Fat12, 4 << 20), (FatType::Fat16, 20 << 20), (FatType::Fat32, 40 << 20)] {
            let mut v = sample(ty, bytes);
            let now = Timestamp::new(2026, 12, 27, 1, 2, 4);
            let mut have: alloc::collections::BTreeSet<String> = Default::default();
            let mut seed = 7u32;
            let mut rnd = |n: u32| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                (seed >> 8) % n
            };
            for d in ["D0", "D1", "D2"] {
                v.mkdir(d, now).unwrap();
            }
            for step in 0..6000 {
                let d = alloc::format!("D{}", rnd(3));
                let f = alloc::format!("{d}\\F{}.X", rnd(150));
                assert_eq!(v.lookup(&f).is_ok(), have.contains(&f), "{f} at {step}");
                match rnd(40) {
                    // The directory goes, another takes its place.
                    0 => {
                        have.retain(|x| if x.starts_with(&d) { v.delete(x).unwrap(); false } else { true });
                        v.rmdir(&d).unwrap();
                        v.mkdir("OTHER", now).unwrap();
                        v.mkdir(&d, now).unwrap();
                        v.rmdir("OTHER").unwrap();
                    }
                    1..=22 => assert_eq!(v.create_file(&f, 0, now).is_ok(), have.insert(f)),
                    23..=26 => {
                        let to = alloc::format!("D{}\\F{}.X", rnd(3), rnd(150));
                        if to != f && v.rename(&f, &to).is_ok() {
                            assert!(have.remove(&f) && have.insert(to));
                        }
                    }
                    _ => assert_eq!(v.delete(&f).is_ok(), have.remove(&f)),
                }
                if step % 500 == 499 {
                    v = Volume::mount(v.dev).unwrap();
                    let mut seen: alloc::collections::BTreeSet<String> = Default::default();
                    for d in ["D0", "D1", "D2"] {
                        let e = v.lookup(d).unwrap();
                        seen.extend(v.read_dir(v.dir_of(&e)).unwrap().iter().map(|x| alloc::format!("{d}\\{}", x.name)));
                    }
                    assert_eq!(seen, have, "at {step}");
                }
            }
            clean(&mut v);
        }
    }

    /// The index of a directory (index.rs) says what looking at all entries
    /// says, whatever is done to it: short and long names, labels, growth,
    /// sectors written by others, and long directories.
    #[test]
    fn index_finds_what_a_scan_finds() {
        for (ty, bytes, seed) in [(FatType::Fat12, 4 << 20, 1u32), (FatType::Fat16, 20 << 20, 2), (FatType::Fat32, 40 << 20, 3), (FatType::Fat32, 40 << 20, 4)] {
            let mut v = sample(ty, bytes);
            let now = Timestamp::new(2026, 12, 28, 1, 2, 4);
            let mut seed = seed;
            let mut rnd = |n: u32| {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                (seed >> 8) % n
            };
            v.mkdir("D0", now).unwrap();
            v.mkdir("D1", now).unwrap();
            let (mut hits, mut misses, mut indexed) = (0, 0, 0);
            for step in 0..12_000 {
                let d = ["D0", "D1", ""][rnd(3) as usize];
                let dir = if d.is_empty() { v.root_dir() } else { let e = v.lookup(d).unwrap(); v.dir_of(&e) };
                let crowd = if d.is_empty() { 60 } else { 400 };
                let name = match rnd(4) {
                    0 => alloc::format!("A long name {}.text", rnd(crowd / 8)),
                    1 => alloc::format!("ALONGN~{}.TEX", 1 + rnd(9)),
                    _ => alloc::format!("f{}.x", rnd(crowd)),
                };
                let path = alloc::format!("{d}\\{name}");
                match rnd(30) {
                    0..=13 if name.len() < 13 => _ = v.create_file(&path, 0, now),
                    14..=16 if v.lookup(&path).is_err() && name.len() > 12 => _ = v.create_long(dir, &name, 0, now),
                    17..=20 => _ = v.delete(&path),
                    21 | 22 => _ = v.rename(&path, &alloc::format!("{}\\G{}.X", ["D0", "D1", ""][rnd(3) as usize], rnd(crowd))),
                    23 => {
                        if let Ok(mut e) = v.lookup(&path) {
                            v.write(&mut e, 0, &[1; 600], now).unwrap();
                        }
                    }
                    24 if d.is_empty() => _ = v.set_label(&alloc::format!("L{step}")),
                    25 => {
                        // Somebody writes the sector of an entry.
                        let i = rnd(crowd);
                        if let Some((lba, off)) = v.entry_pos(dir, i).unwrap() {
                            let mut s = vec![0; 512];
                            v.read_sector(lba, &mut s).unwrap();
                            if s[off] != 0 && s[off] != 0xe5 && s[off + 11] & attr::DIRECTORY == 0 && i > 1 {
                                s[off] = [0xe5, b'Z', 0x05][rnd(3) as usize];
                                v.write_sector(lba, &s).unwrap();
                            }
                        }
                    }
                    26 if step % 9 == 0 && !d.is_empty() => {
                        for e in v.read_dir(dir).unwrap() {
                            v.delete(&alloc::format!("{d}\\{}", e.short)).unwrap();
                        }
                        v.rmdir(d).unwrap();
                        v.mkdir(d, now).unwrap();
                        continue;
                    }
                    _ => {}
                }
                for n in [&name[..], &alloc::format!("F{}.X", rnd(crowd)), "ZLONGN~1.TEX", "zonea.x", "."] {
                    let all = v.find_in_dir(dir, n).unwrap();
                    let key = dir_key(dir).unwrap();
                    if let Some(x) = v.find_indexed(dir, key, n) {
                        indexed += 1;
                        assert_eq!(x.as_ref().map(|e| (e.slot, &e.name)), all.as_ref().map(|e| (e.slot, &e.name)), "{n} in {d} at {step}");
                        // The first free entry, too.
                        let mut first = 0;
                        while let Some((lba, off)) = v.entry_pos_from(dir, first, &mut None).unwrap() {
                            let mut s = vec![0; 512];
                            v.read_sector(lba, &mut s).unwrap();
                            if step % 16 != 0 || matches!(s[off], 0 | 0xe5) {
                                break;
                            }
                            first += 1;
                        }
                        if step % 16 == 0 {
                            assert_eq!(v.indexed_free(key), Some(first), "{d} at {step}");
                        }
                    }
                    if all.is_some() { hits += 1 } else { misses += 1 }
                }
            }
            assert!(hits > 5000 && misses > 5000 && indexed > 55_000, "{hits} {misses} {indexed}");
        }
    }

    /// Files written, cut, grown and deleted in turn on a disk full of
    /// rubbish read back as they should: nothing old shows in new
    /// clusters, no place in a chain outlives a change of it, and the
    /// checker finds nothing, also after the disk was full.
    #[test]
    fn random_writes_read_back() {
        let now = Timestamp::new(2026, 12, 28, 12, 0, 0);
        for (ty, mb) in [(FatType::Fat12, 2), (FatType::Fat16, 8), (FatType::Fat16, 80), (FatType::Fat32, 40)] {
            let dev = Mem(RefCell::new(std::vec![0xeeu8; mb << 20]));
            format(&dev, &FormatParams { label: "TEST", serial: 1, fat_type: Some(ty), hidden_sectors: 0 }).unwrap();
            let mut v = Volume::mount(dev).unwrap();
            let mut x = 88172645463325252u64;
            let mut below = |n: usize| {
                x ^= x << 13;
                x ^= x >> 7;
                x ^= x << 17;
                (x >> 8) as usize % n
            };
            let mut files: Vec<(Entry, Vec<u8>)> = (0..6).map(|i| (v.create_file(&std::format!("F{i}"), 0, now).unwrap(), Vec::new())).collect();
            let mut full = 0;
            for turn in 0..1500 {
                let i = below(files.len());
                let (e, m) = &mut files[i];
                let len = [1, 100, 512, 4096, 70_000, 300_000][below(6)];
                let len = if below(2) == 0 { len } else { 1 + below(len) };
                match below(10) {
                    0 => {
                        v.delete(&std::format!("F{i}")).unwrap();
                        *e = v.create_file(&std::format!("F{i}"), 0, now).unwrap();
                        m.clear();
                    }
                    1 | 2 => {
                        let to = if below(2) == 0 { below(m.len() + 1) } else { m.len() + len };
                        match v.set_size(e, to as u32, now) {
                            Ok(()) => m.resize(to, 0),
                            Err(x) => {
                                assert_eq!(x, Error::DiskFull);
                                full += 1;
                            }
                        }
                    }
                    k => {
                        let at = match k {
                            3..=6 => m.len(),
                            7 => m.len() + below(20_000),
                            _ => below(m.len() + 1),
                        };
                        let data: Vec<u8> = (0..len).map(|i| (turn + i * 7) as u8).collect();
                        match v.write(e, at as u64, &data, now) {
                            Ok(n) => assert_eq!(n, len),
                            Err(x) => {
                                assert_eq!(x, Error::DiskFull);
                                full += 1;
                                continue;
                            }
                        }
                        // (What was skipped over is zeros.)
                        if at + len > m.len() {
                            m.resize(at + len, 0);
                        }
                        m[at..at + len].copy_from_slice(&data);
                    }
                }
                assert_eq!(e.size as usize, m.len());
                let from = below(m.len() + 1);
                let mut b = std::vec![0u8; 1 + below(200_000)];
                let n = v.read(e, from as u64, &mut b).unwrap();
                assert_eq!(n, b.len().min(m.len() - from));
                assert!(b[..n] == m[from..from + n], "{ty:?} turn {turn}: F{i} at {from}");
            }
            assert!(mb > 2 || full > 0, "never full");
            for (i, (_, m)) in files.iter().enumerate() {
                let e = v.lookup(&std::format!("F{i}")).unwrap();
                let mut b = std::vec![0u8; m.len()];
                assert_eq!(v.read(&e, 0, &mut b).unwrap(), m.len());
                assert!(b == *m);
            }
            let free = v.info().unwrap().free_clusters;
            clean(&mut v);
            assert_eq!(v.count_free().unwrap(), free);
        }
    }

    #[test]
    fn no_directory_on_a_full_disk() {
        for (ty, size) in [(FatType::Fat16, 32 << 20), (FatType::Fat32, 80 << 20)] {
            let mut v = sample(ty, size);
            let now = Timestamp::new(2026, 12, 20, 12, 0, 0);
            let mut e = v.create_file("FULL", 0, now).unwrap();
            let free = v.info().unwrap().free_clusters;
            let cs = v.cluster_size();
            v.set_size(&mut e, free * cs, now).unwrap();
            assert_eq!(v.info().unwrap().free_clusters, 0);
            assert_eq!(v.mkdir("NEW", now).unwrap_err(), Error::DiskFull);
            assert_eq!(v.lookup("NEW").unwrap_err(), Error::NotFound);
            // One that a disk has from before is empty, not the root.
            let old = v.create_entry("OLD", attr::DIRECTORY, 0, now).unwrap();
            assert!(v.read_dir(v.dir_of(&old)).unwrap().is_empty());
            assert_eq!(v.lookup("OLD\\A.TXT").unwrap_err(), Error::NotFound);
            assert!(v.create_file("OLD\\X", 0, now).is_err());
            v.rmdir("OLD").unwrap();
            v.lookup("A.TXT").unwrap();
            // A name that cannot be made costs no cluster.
            v.delete("FULL").unwrap();
            let free = v.info().unwrap().free_clusters;
            assert_eq!(v.mkdir("DIR", now).unwrap_err(), Error::Exists);
            assert_eq!(v.info().unwrap().free_clusters, free);
        }
    }

    /// Code page characters in 8.3 names (rs2's paths hold them one per
    /// character, U+0080..U+00FF): UltiMail names its mail store files
    /// with bytes 0xE0..0xED; they are stored as those bytes.
    #[test]
    fn code_page_characters_in_short_names() {
        let mut v = sample(FatType::Fat16, 32 << 20);
        let now = Timestamp::new(2026, 11, 18, 8, 0, 0);
        let name = "E0G004\u{e7}\u{eb}.{\u{ed}-";
        assert_eq!(to_83(name).as_deref(), Some(name));
        v.create_file(name, 0, now).unwrap();
        let e = v.lookup(name).unwrap();
        assert_eq!(e.short, name);
        assert_eq!(&name::pack_83(name).unwrap(), b"E0G004\xe7\xeb{\xed-");
        // Nine characters do not fit, whatever their bytes.
        assert!(to_83("E0G004\u{e7}\u{eb}X.A").is_none());
    }

    #[test]
    fn dirty_flag_follows_the_mount() {
        for (ty, size, at) in [(FatType::Fat16, 32 << 20, 0x25), (FatType::Fat32, 80 << 20, 0x41)] {
            let mut v = sample(ty, size);
            let before = v.dev.0.borrow()[at];
            let now = Timestamp::new(2026, 11, 6, 12, 0, 0);
            v.track_dirty();
            assert!(!v.is_dirty().unwrap());
            v.create_file("DQ1.TXT", 0, now).unwrap();
            assert!(v.is_dirty().unwrap());
            assert_eq!(v.dev.0.borrow()[at], before | 1);
            v.mark_clean().unwrap();
            assert!(!v.is_dirty().unwrap());
            assert_eq!(v.dev.0.borrow()[at], before);
            // A write after shutdown sets it again.
            v.create_file("DQ2.TXT", 0, now).unwrap();
            assert!(v.is_dirty().unwrap());
            // Dirty at mount: only CHKDSK clears it.
            let mut w = Volume::mount(v.dev).unwrap();
            w.track_dirty();
            w.create_file("DQ3.TXT", 0, now).unwrap();
            w.mark_clean().unwrap();
            assert!(w.is_dirty().unwrap());
            w.clear_dirty().unwrap();
            assert!(!w.is_dirty().unwrap());
        }
    }

    /// FAT32's FSInfo: the count is right after a clean shutdown and not
    /// known while the volume is in use.
    #[test]
    fn fsinfo_follows_the_mount() {
        let count = |v: &Volume<Mem>| rd32(&v.dev.0.borrow()[512..1024], 488);
        let mut v = sample(FatType::Fat32, 80 << 20);
        let now = Timestamp::new(2026, 12, 24, 12, 0, 0);
        assert_eq!(count(&v), u32::MAX);
        // Not counted: it stays unknown.
        v.mark_clean().unwrap();
        assert_eq!(count(&v), u32::MAX);
        let free = v.info().unwrap().free_clusters;
        v.mark_clean().unwrap();
        assert_eq!(count(&v), free);
        // Another mount (another system's count is there): only a change
        // of the FAT makes it unknown.
        let mut w = Volume::mount(v.dev).unwrap();
        w.track_dirty();
        w.create_file("EMPTY", 0, now).unwrap();
        assert_eq!(count(&w), free);
        w.delete("A.TXT").unwrap();
        assert_eq!(count(&w), u32::MAX);
        let more = w.info().unwrap().free_clusters;
        assert!(more > free);
        w.mark_clean().unwrap();
        assert_eq!(count(&w), more);
        assert_eq!(w.count_free().unwrap(), more);
        assert!(!w.is_dirty().unwrap());
        // Written to again after that.
        w.delete("C.TXT").unwrap();
        assert_eq!(count(&w), u32::MAX);
        // No FSInfo sector: nothing is written where it would be.
        w.dev.0.borrow_mut()[48..50].copy_from_slice(&[0xff, 0xff]);
        w.dev.0.borrow_mut()[512..1024].fill(0);
        let mut x = Volume::mount(w.dev).unwrap();
        x.delete("DIR\\B.TXT").unwrap();
        x.info().unwrap();
        x.mark_clean().unwrap();
        assert!(x.dev.0.borrow()[512..1024].iter().all(|&b| b == 0));
    }

    #[test]
    fn check_clean_and_damaged() {
        for (ty, size) in [(FatType::Fat12, 1_474_560), (FatType::Fat16, 32 << 20), (FatType::Fat32, 80 << 20)] {
            let mut v = sample(ty, size);
            let (f, t) = scan(&mut v, false);
            assert!(f.is_empty(), "{ty:?}: {f:?}");
            assert_eq!((t.files, t.dirs, t.lost_chains), (3, 1, 0));
            let cs = v.cluster_size();
            assert_eq!(t.file_clusters, 10_000u32.div_ceil(cs) + 20_000u32.div_ceil(cs) + 5_000u32.div_ceil(cs));
            // A lost two-cluster chain, a cross-link (C.TXT's chain points
            // into A.TXT's) and a file whose size is too large.
            let free = v.clusters - 10;
            v.set_fat_entry(free, free + 1).unwrap();
            v.set_fat_entry(free + 1, v.eoc()).unwrap();
            let a = v.lookup("A.TXT").unwrap().cluster;
            let c = v.lookup("C.TXT").unwrap().cluster;
            v.set_fat_entry(c, a).unwrap();
            let mut b = v.lookup("DIR\\B.TXT").unwrap();
            b.size = 1_000_000;
            v.update_entry(&b).unwrap();
            let (f, t) = scan(&mut v, false);
            assert!(f.contains(&check::Finding::CrossLinked { path: "\\C.TXT".into(), cluster: a }), "{ty:?}: {f:?}");
            assert!(f.contains(&check::Finding::SizeAdjusted("\\DIR\\B.TXT".into())));
            // The planted chain, and the rest of C.TXT cut off by the link.
            assert_eq!(t.lost_chains, 2);
            assert_eq!(t.lost_clusters, 2 + 5_000u32.div_ceil(cs) - 1);
            // Nothing was written without fix.
            assert_eq!(v.lookup("DIR\\B.TXT").unwrap().size, 1_000_000);
            let (_, t) = scan(&mut v, true);
            assert!(t.recovered >= 1);
            assert!(v.lookup("FILE0000.CHK").is_ok());
            assert_eq!(v.lookup("DIR\\B.TXT").unwrap().size, 20_000u32.div_ceil(cs) * cs);
            // The cross-linked file was cut before the shared cluster.
            let (f, t) = scan(&mut v, false);
            assert!(f.is_empty(), "{ty:?}: {f:?}");
            assert_eq!(t.lost_chains, 0);
        }
    }

    /// The bulk free count agrees with counting entry by entry.
    #[test]
    fn free_count_in_chunks() {
        for (ty, size) in [(FatType::Fat12, 1_474_560), (FatType::Fat16, 32 << 20), (FatType::Fat32, 80 << 20)] {
            let v = sample(ty, size);
            let slow = (2..v.clusters + 2).filter(|&c| v.fat_entry(c).unwrap() == 0).count() as u32;
            assert_eq!(v.count_free().unwrap(), slow, "{ty:?}");
            assert!(slow > 0 && slow < v.clusters);
        }
    }

    #[test]
    fn check_broken_chain() {
        let mut v = sample(FatType::Fat16, 32 << 20);
        let a = v.lookup("A.TXT").unwrap().cluster;
        // Point A.TXT's first cluster at a free cluster: the chain ends
        // there (that cluster is kept, as its link is the bad one).
        v.set_fat_entry(a, v.clusters - 1).unwrap();
        let (f, _) = scan(&mut v, true);
        assert!(f.contains(&check::Finding::BadChain("\\A.TXT".into())), "{f:?}");
        let (f, t) = scan(&mut v, false);
        assert!(f.is_empty(), "{f:?}");
        assert_eq!(t.lost_chains, 0);
        assert_eq!(v.lookup("A.TXT").unwrap().size, 2 * v.cluster_size());
    }

    #[test]
    fn labels() {
        let mut v = sample(FatType::Fat16, 32 << 20);
        assert_eq!(&v.label, b"CHK        ");
        v.set_label("NEW LABEL").unwrap();
        let v2 = Volume::mount(v.dev).unwrap();
        assert_eq!(&v2.label, b"NEW LABEL  ");
        assert_eq!(v2.read_dir(v2.root_dir()).unwrap().len(), 3);
        let mut v2 = v2;
        v2.set_label("").unwrap();
        let v3 = Volume::mount(v2.dev).unwrap();
        assert_eq!(&v3.label, b"NO NAME    ");
    }

    #[test]
    fn fat12() {
        roundtrip(1_474_560, None, FatType::Fat12);
    }

    /// `disk_runs`, as the swap file uses it: the file grown in steps beside
    /// another, then written to where they say, reads back so.
    #[test]
    fn runs_are_where_the_data_is() {
        let mut v = {
            let dev = Mem(RefCell::new(std::vec![0u8; 80 << 20]));
            format(&dev, &FormatParams { label: "TEST", serial: 1, fat_type: Some(FatType::Fat32), hidden_sectors: 0 }).unwrap();
            Volume::mount(dev).unwrap()
        };
        let mut a = v.create_file("SWAPPER.DAT", 0, Timestamp::new(2026, 12, 20, 12, 0, 0)).unwrap();
        let mut b = v.create_file("OTHER.DAT", 0, Timestamp::new(2026, 12, 20, 12, 0, 0)).unwrap();
        const STEP: usize = 512 << 10;
        for k in 1..=8usize {
            v.grow_raw(&mut a, (k * STEP) as _, Timestamp::new(2026, 12, 20, 12, 0, 0)).unwrap();
            v.write(&mut b, ((k - 1) * 5000) as _, &[0xee; 5000], Timestamp::new(2026, 12, 20, 12, 0, 0)).unwrap();
        }
        let runs = v.disk_runs(&a).unwrap();
        assert!(runs.len() > 1);
        let mut at = 0;
        for &(off, len, disk) in &runs {
            assert_eq!((off, (len | disk) % 512), (at, 0));
            at += len;
            let n = len.min((8 * STEP) as u64 - off) as usize;
            let data: Vec<u8> = (0..n).map(|i| ((off as usize + i) / 7 + i) as u8).collect();
            v.dev.write(disk / 512, &data).unwrap();
        }
        assert!(at >= (8 * STEP) as u64);
        let mut back = std::vec![0u8; 8 * STEP];
        assert_eq!(v.read(&a, 0, &mut back).unwrap(), 8 * STEP);
        for &(off, len, _) in &runs {
            let n = len.min((8 * STEP) as u64 - off) as usize;
            assert!((0..n).all(|i| back[off as usize + i] == ((off as usize + i) / 7 + i) as u8));
        }
        let mut other = std::vec![0u8; 40000];
        assert_eq!(v.read(&b, 0, &mut other).unwrap(), 40000);
        assert!(other.iter().all(|&x| x == 0xee));
        // Smaller and larger again: the same sizes, and zeros in the new part.
        v.set_size(&mut a, STEP as _, Timestamp::new(2026, 12, 20, 12, 0, 0)).unwrap();
        v.set_size(&mut a, (3 * STEP) as _, Timestamp::new(2026, 12, 20, 12, 0, 0)).unwrap();
        assert_eq!(v.read(&a, 0, &mut back).unwrap(), 3 * STEP);
        assert!(back[STEP..3 * STEP].iter().all(|&x| x == 0));
    }

    #[test]
    fn fat16() {
        roundtrip(32 << 20, None, FatType::Fat16);
    }

    #[test]
    fn fat32() {
        roundtrip(80 << 20, Some(FatType::Fat32), FatType::Fat32);
    }

    fn ea(name: &str, len: usize, seed: u8) -> ea::Ea {
        ea::Ea { flags: 0, name: name.as_bytes().to_vec(), value: (0..len).map(|i| (i as u8).wrapping_mul(31).wrapping_add(seed)).collect() }
    }

    fn clean(v: &mut Volume<Mem>) {
        let (f, t) = scan(v, false);
        assert!(f.is_empty(), "{f:?}");
        assert_eq!(t.lost_chains, 0);
    }

    fn ea_roundtrip(ty: FatType, bytes: usize) {
        let dev = Mem(RefCell::new(std::vec![0u8; bytes]));
        format(&dev, &FormatParams { label: "EA", serial: 7, fat_type: Some(ty), hidden_sectors: 0 }).unwrap();
        let mut v = Volume::mount(dev).unwrap();
        let now = Timestamp::new(2026, 10, 18, 12, 0, 0);
        let free0 = v.info().unwrap().free_clusters;
        v.mkdir("DIR", now).unwrap();
        let mut a = v.create_file("A.TXT", 0, now).unwrap();
        v.write(&mut a, 0, b"hello", now).unwrap();
        v.create_file("DIR\\B.TXT", 0, now).unwrap();
        let a = v.lookup("A.TXT").unwrap();
        assert!(v.read_eas(&a).unwrap().is_empty());
        let set1 = std::vec![ea(".TYPE", 20, 1), ea(".LONGNAME", 9, 2)];
        v.write_eas(&a, &set1, now).unwrap();
        assert_eq!(v.read_eas(&a).unwrap(), set1);
        // A stale copy of the entry (as an open file holds) still finds them,
        // and rewriting its metadata keeps the reference.
        let mut stale = a.clone();
        v.write(&mut stale, 5, b" world", now).unwrap();
        assert_eq!(v.read_eas(&v.lookup("A.TXT").unwrap()).unwrap(), set1);
        let d = v.lookup("DIR").unwrap();
        let dset = std::vec![ea(".ICON", 3000, 3)];
        v.write_eas(&d, &dset, now).unwrap();
        let b = v.lookup("DIR\\B.TXT").unwrap();
        let bset = std::vec![ea("BIG", 60_000, 4)];
        v.write_eas(&b, &bset, now).unwrap();
        clean(&mut v);
        // Grow and shrink sets in the middle of the file.
        let set2 = std::vec![ea(".TYPE", 5000, 5)];
        v.write_eas(&a, &set2, now).unwrap();
        assert_eq!(v.read_eas(&v.lookup("DIR").unwrap()).unwrap(), dset);
        assert_eq!(v.read_eas(&v.lookup("DIR\\B.TXT").unwrap()).unwrap(), bset);
        assert_eq!(v.read_eas(&v.lookup("A.TXT").unwrap()).unwrap(), set2);
        v.write_eas(&d, &std::vec![ea("X", 1, 6)], now).unwrap();
        assert_eq!(v.read_eas(&v.lookup("DIR\\B.TXT").unwrap()).unwrap(), bset);
        assert_eq!(v.read_eas(&v.lookup("A.TXT").unwrap()).unwrap(), set2);
        clean(&mut v);
        // Too large.
        assert_eq!(v.write_eas(&a, &[ea("HUGE", 65_530, 0)], now).unwrap_err(), Error::EaTooLong);
        // Rename and move keep EAs.
        v.rename("A.TXT", "C.TXT").unwrap();
        v.rename("C.TXT", "DIR\\D.TXT").unwrap();
        assert_eq!(v.read_eas(&v.lookup("DIR\\D.TXT").unwrap()).unwrap(), set2);
        clean(&mut v);
        // Remount and read back.
        let mut v = Volume::mount(v.dev).unwrap();
        assert_eq!(v.read_eas(&v.lookup("DIR\\D.TXT").unwrap()).unwrap(), set2);
        // Many files with small EAs (FAT12/16: more handle tables).
        for i in 0..300 {
            let mut e = v.create_file(&std::format!("DIR\\F{i}.X"), 0, now).unwrap();
            v.write(&mut e, 0, b"x", now).unwrap();
            let e = v.lookup(&std::format!("DIR\\F{i}.X")).unwrap();
            v.write_eas(&e, &[ea("N", i % 50, i as u8)], now).unwrap();
        }
        clean(&mut v);
        for i in (0..300).step_by(7) {
            assert_eq!(v.read_eas(&v.lookup(&std::format!("DIR\\F{i}.X")).unwrap()).unwrap(), std::vec![ea("N", i % 50, i as u8)]);
        }
        // Deleting files and removing EAs frees the space again.
        for i in 0..300 {
            v.delete(&std::format!("DIR\\F{i}.X")).unwrap();
        }
        let d = v.lookup("DIR").unwrap();
        v.write_eas(&d, &[], now).unwrap();
        assert!(v.read_eas(&v.lookup("DIR").unwrap()).unwrap().is_empty());
        v.delete("DIR\\D.TXT").unwrap();
        v.delete("DIR\\B.TXT").unwrap();
        clean(&mut v);
        assert!(v.read_dir(Dir::Cluster(v.lookup("DIR").unwrap().cluster)).unwrap().is_empty());
        v.rmdir("DIR").unwrap();
        clean(&mut v);
        let left = free0 - v.info().unwrap().free_clusters;
        if ty == FatType::Fat32 {
            assert_eq!(left, 0);
        } else {
            // Only EA DATA. SF's header remains.
            let f = v.load_ea_file().unwrap().unwrap();
            assert_eq!(left, f.entry.size / v.cluster_size());
            assert!(f.offsets.iter().all(|&o| o == ea::UNUSED));
            let root = v.read_dir(v.root_dir()).unwrap();
            let e = root.iter().find(|e| e.short == ea::EA_FILE_NAME).unwrap();
            assert_eq!(e.attr, 0x27);
        }
    }

    #[test]
    fn eas_fat12() {
        ea_roundtrip(FatType::Fat12, 1_474_560);
    }

    #[test]
    fn eas_fat16() {
        ea_roundtrip(FatType::Fat16, 32 << 20);
    }

    #[test]
    fn eas_fat32() {
        ea_roundtrip(FatType::Fat32, 80 << 20);
    }

    #[test]
    fn eas_checker_repairs() {
        let mut v = sample(FatType::Fat16, 32 << 20);
        let now = Timestamp::new(2026, 10, 18, 12, 0, 0);
        let a = v.lookup("A.TXT").unwrap();
        let c = v.lookup("C.TXT").unwrap();
        v.write_eas(&a, &[ea("ONE", 10, 1)], now).unwrap();
        v.write_eas(&c, &[ea("TWO", 10, 2)], now).unwrap();
        clean(&mut v);
        // C.TXT's handle copied to B.TXT.
        let h = v.ea_handle_of(&v.lookup("C.TXT").unwrap()).unwrap();
        let mut b = v.lookup("DIR\\B.TXT").unwrap();
        b.ea_handle = h;
        v.write_entry(&b).unwrap();
        let (f, _) = scan(&mut v, false);
        assert_eq!(f, std::vec![check::Finding::EaShared("\\DIR\\B.TXT".into())]);
        // Point A.TXT at a handle that does not exist: its set is orphaned.
        let mut a = v.lookup("A.TXT").unwrap();
        a.ea_handle = 200;
        v.write_entry(&a).unwrap();
        let (f, _) = scan(&mut v, true);
        assert!(f.contains(&check::Finding::EaMissing("\\A.TXT".into())), "{f:?}");
        assert!(f.iter().any(|x| matches!(x, check::Finding::EaOrphaned(_))), "{f:?}");
        clean(&mut v);
        assert!(v.read_eas(&v.lookup("DIR\\B.TXT").unwrap()).unwrap().is_empty());
        assert!(v.read_eas(&v.lookup("A.TXT").unwrap()).unwrap().is_empty());
        assert_eq!(v.read_eas(&v.lookup("C.TXT").unwrap()).unwrap(), std::vec![ea("TWO", 10, 2)]);
    }

    /// OS/2's own EA DATA. SF on the Warp 4.52 boot floppy.
    #[test]
    fn os2_floppy_eas() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../work/media/client/bootimgs/disk_0_1.img");
        let Ok(img) = std::fs::read(path) else { return };
        let mut v = Volume::mount(Mem(RefCell::new(img))).unwrap();
        let k = v.lookup("OS2KRNL").unwrap();
        assert_ne!(k.ea_handle, 0);
        let eas = v.read_eas(&k).unwrap();
        assert!(eas.iter().any(|e| e.name == b".TYPE"), "{eas:?}");
        let d = v.lookup("OS2DASD.DMD").unwrap();
        let eas = v.read_eas(&d).unwrap();
        assert_eq!(eas[0].name, b".APPTYPE");
        clean(&mut v);
        // Our writes keep it well formed.
        let now = Timestamp::new(2026, 10, 18, 12, 0, 0);
        v.write_eas(&d, &[ea(".SUBJECT", 2000, 1)], now).unwrap();
        clean(&mut v);
        assert!(v.read_eas(&v.lookup("OS2KRNL").unwrap()).unwrap().iter().any(|e| e.name == b".TYPE"));
    }

    /// Test disks built by `cargo xtask disk` (and written by rs2 in QEMU):
    /// check them, EAs included, if present.
    #[test]
    fn xtask_disk_images() {
        for name in ["disk.img", "t16.img", "f32.img"] {
            let path = std::format!("{}/../../work/{name}", env!("CARGO_MANIFEST_DIR"));
            let Ok(img) = std::fs::read(&path) else { continue };
            let mut v = Volume::mount(Mem(RefCell::new(img[2048 * 512..].to_vec()))).unwrap();
            let (f, t) = scan(&mut v, false);
            assert!(f.is_empty(), "{path}: {f:?}");
            let mut with_eas = 0;
            let mut stack = std::vec![v.root_dir()];
            while let Some(d) = stack.pop() {
                for e in v.read_dir(d).unwrap() {
                    if e.is_dir() {
                        stack.push(Dir::Cluster(e.cluster));
                    }
                    let eas = v.read_eas(&e).unwrap();
                    if !eas.is_empty() {
                        with_eas += 1;
                        std::println!("{name}: {}: {:?}", e.name, eas.iter().map(|x| std::string::String::from_utf8_lossy(&x.name).into_owned()).collect::<Vec<_>>());
                    }
                }
            }
            std::println!("{path}: {:?}, {} files, {} with EAs, {} EA clusters", v.fat_type, t.files, with_eas, t.ea_clusters);
        }
    }

    #[test]
    fn os2_boot_floppy() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/../../work/media/client/bootimgs/disk_0_1.img");
        let Ok(img) = std::fs::read(path) else { return };
        let v = Volume::mount(Mem(RefCell::new(img))).unwrap();
        let root = v.read_dir(v.root_dir()).unwrap();
        let krnl = root.iter().find(|e| e.name == "OS2KRNL").expect("OS2KRNL");
        let mut buf = std::vec![0u8; krnl.size as usize];
        v.read(krnl, 0, &mut buf).unwrap();
        assert_eq!(&buf[0..2], b"MZ");
    }
}
