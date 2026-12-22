//! The FAT file system driver (on the shared `fat` crate).

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;

use super::block::{BlockDev, FatDev};
use super::{attr, Ea, FileInfo, FileSystem, FsFile, SetInfo, Stamp, VolumeInfo};
use crate::api::err;
use crate::sync::{Mutex, SpinLock};

type Vol = fat::Volume<FatDev>;

pub struct FatFs {
    inner: Arc<Inner>,
}

struct Inner {
    vol: Mutex<Vol>,
    /// Open files by directory slot so all handles share one entry.
    open: SpinLock<BTreeMap<(u32, u32), Weak<FatFile>>>,
    /// The name cache epoch last seen: a physical disk write since makes
    /// the volume forget the names it found (`fat::Volume::forget_lookups`).
    epoch: core::sync::atomic::AtomicU64,
}

fn map(e: fat::Error) -> u32 {
    match e {
        fat::Error::Io => err::NOT_READY,
        fat::Error::NotFound => err::FILE_NOT_FOUND,
        fat::Error::PathNotFound => err::PATH_NOT_FOUND,
        fat::Error::Exists => err::ACCESS_DENIED,
        fat::Error::NotADirectory => err::PATH_NOT_FOUND,
        fat::Error::IsADirectory => err::ACCESS_DENIED,
        fat::Error::DirectoryNotEmpty => err::ACCESS_DENIED,
        fat::Error::InvalidName => err::FILENAME_EXCED_RANGE,
        fat::Error::DiskFull => err::DISK_FULL,
        fat::Error::Corrupt => err::NOT_READY,
        fat::Error::ReadOnly => err::WRITE_PROTECT,
        fat::Error::AccessDenied => err::ACCESS_DENIED,
        fat::Error::EaCorrupt => err::EA_FILE_CORRUPT,
        fat::Error::EaTableFull => err::EA_TABLE_FULL,
        fat::Error::EaTooLong => err::EA_LIST_TOO_LONG,
    }
}

fn ts(s: Stamp) -> fat::Timestamp {
    fat::Timestamp { date: s.date, time: s.time }
}

fn now() -> fat::Timestamp {
    ts(super::now())
}

fn info_of(e: &fat::Entry, cluster_size: u32) -> FileInfo {
    FileInfo {
        name: e.name.clone(),
        attr: e.attr as u32 & 0x37,
        size: e.size as u64,
        alloc: (e.size as u64).next_multiple_of(cluster_size as u64),
        created: Stamp { date: e.created.date, time: e.created.time },
        accessed: Stamp { date: e.accessed, time: 0 },
        modified: Stamp { date: e.modified.date, time: e.modified.time },
        ea_size: (e.ea_handle != 0 || e.nt_flags & fat::ea::FAT32_EA_MASK != 0) as u32,
    }
}

fn to_fat(eas: &[Ea]) -> Vec<fat::ea::Ea> {
    eas.iter().map(|e| fat::ea::Ea { flags: e.flags, name: e.name.clone(), value: e.value.clone() }).collect()
}

fn from_fat(eas: Vec<fat::ea::Ea>) -> Vec<Ea> {
    eas.into_iter().map(|e| Ea { flags: e.flags, name: e.name, value: e.value }).collect()
}

fn slot_key(e: &fat::Entry) -> Option<(u32, u32)> {
    let s = e.slot?;
    let d = match s.dir {
        fat::Dir::FixedRoot | fat::Dir::Nowhere => 0,
        fat::Dir::Cluster(c) => c,
    };
    Some((d, s.index))
}

impl FatFs {
    /// The volume, having forgotten its found names if a disk was written
    /// behind it.
    fn vol(&self) -> crate::sync::MutexGuard<'_, Vol> {
        let v = self.inner.vol.lock();
        let e = super::namecache::epoch();
        if self.inner.epoch.swap(e, core::sync::atomic::Ordering::Relaxed) != e {
            v.forget_lookups();
        }
        v
    }

    pub fn mount(dev: Arc<dyn BlockDev>) -> Result<Arc<dyn FileSystem>, u32> {
        let mut vol = fat::Volume::mount(FatDev(dev.clone())).map_err(map)?;
        if dev.cache().is_some_and(|c| c.allow_lazy()) {
            vol.track_dirty();
        }
        Ok(Arc::new(FatFs { inner: Arc::new(Inner { vol: Mutex::new(vol), open: SpinLock::new(BTreeMap::new()), epoch: core::sync::atomic::AtomicU64::new(super::namecache::epoch()) }) }))
    }

    /// The one file object of a directory entry. Callers hold the volume
    /// lock from the lookup that found `e` (no other open, write or close
    /// can come between), and the map is searched and filled under one lock.
    fn file_for(&self, e: fat::Entry) -> Arc<FatFile> {
        let key = slot_key(&e);
        let Some(k) = key else {
            return Arc::new(FatFile::new(self.inner.clone(), e));
        };
        let mut o = self.inner.open.lock();
        if let Some(f) = o.get(&k).and_then(|w| w.upgrade()) {
            return f;
        }
        let f = Arc::new(FatFile::new(self.inner.clone(), e));
        o.retain(|_, w| w.strong_count() > 0);
        o.insert(k, Arc::downgrade(&f));
        f
    }
}

impl FileSystem for FatFs {
    fn name(&self) -> &'static str {
        "FAT"
    }

    fn max_component(&self) -> usize {
        12
    }

    fn stat(&self, path: &str) -> Result<FileInfo, u32> {
        let v = self.vol();
        let e = v.lookup(path).map_err(map)?;
        let mut i = info_of(&e, v.cluster_size());
        if path.is_empty() {
            i.attr = attr::DIRECTORY;
        }
        Ok(i)
    }

    fn list(&self, dir: &str) -> Result<Vec<FileInfo>, u32> {
        let v = self.vol();
        let e = v.lookup(dir).map_err(map)?;
        if !e.is_dir() {
            return Err(err::PATH_NOT_FOUND);
        }
        let d = v.dir_of(&e);
        let cs = v.cluster_size();
        // FAT32 keeps EAs in "NAME EA. SF" files, which OS/2 does not show.
        let fat32 = v.fat_type == fat::FatType::Fat32;
        Ok(v.read_dir(d)
            .map_err(map)?
            .iter()
            .filter(|e| !(fat32 && fat::ea::is_ea_companion(&e.name)))
            .map(|e| info_of(e, cs))
            .collect())
    }

    fn open(&self, path: &str) -> Result<Arc<dyn FsFile>, u32> {
        let v = self.vol();
        let e = v.lookup(path).map_err(map)?;
        if e.is_dir() {
            return Err(err::ACCESS_DENIED);
        }
        Ok(self.file_for(e))
    }

    fn create(&self, path: &str, attr: u32) -> Result<Arc<dyn FsFile>, u32> {
        let mut v = self.vol();
        let e = v.create_file(path, attr as u8 & 0x27, now()).map_err(|e| {
            if e == fat::Error::Exists { err::FILE_EXISTS } else { map(e) }
        })?;
        Ok(self.file_for(e))
    }

    fn delete(&self, path: &str) -> Result<(), u32> {
        self.vol().delete(path).map_err(map)
    }

    fn mkdir(&self, path: &str) -> Result<(), u32> {
        self.vol().mkdir(path, now()).map(|_| ()).map_err(map)
    }

    fn rmdir(&self, path: &str) -> Result<(), u32> {
        self.vol().rmdir(path).map_err(map)
    }

    fn rename(&self, from: &str, to: &str) -> Result<(), u32> {
        self.vol().rename(from, to).map_err(map)
    }

    fn set_info(&self, path: &str, info: &SetInfo) -> Result<(), u32> {
        let mut v = self.vol();
        let mut e = v.lookup(path).map_err(map)?;
        apply(&mut e, info);
        v.update_entry(&e).map_err(map)
    }

    fn volume(&self) -> Result<VolumeInfo, u32> {
        let mut v = self.vol();
        let i = v.info().map_err(map)?;
        let label: String = v.label.iter().map(|&c| c as char).collect::<String>().trim_end().into();
        Ok(VolumeInfo {
            serial: i.serial,
            label: if label == "NO NAME" { String::new() } else { label },
            sectors_per_unit: i.bytes_per_cluster / i.sector_size,
            units: i.total_clusters,
            free_units: i.free_clusters,
            bytes_per_sector: i.sector_size,
        })
    }

    fn needs_check(&self) -> bool {
        self.vol().is_dirty().unwrap_or(false)
    }

    /// Everything out, then the volume is clean.
    fn shutdown(&self) {
        let mut v = self.vol();
        if let Some(c) = v.dev.0.cache() {
            let _ = c.sync();
        }
        let _ = v.mark_clean();
    }

    fn set_label(&self, label: &str) -> Result<(), u32> {
        self.vol().set_label(label).map_err(map)
    }

    fn device(&self) -> Option<Arc<dyn BlockDev>> {
        Some(self.vol().dev.0.clone())
    }

    fn read_eas(&self, path: &str) -> Result<Vec<Ea>, u32> {
        let v = self.vol();
        let e = v.lookup(path).map_err(map)?;
        v.read_eas(&e).map(from_fat).map_err(map)
    }

    fn write_eas(&self, path: &str, eas: &[Ea]) -> Result<(), u32> {
        let mut v = self.vol();
        let e = v.lookup(path).map_err(map)?;
        v.write_eas(&e, &to_fat(eas), now()).map_err(map)
    }
}

fn apply(e: &mut fat::Entry, info: &SetInfo) {
    if let Some(a) = info.attr {
        e.attr = (e.attr & fat::attr::DIRECTORY) | (a as u8 & 0x27);
    }
    if let Some(s) = info.created {
        if s.date != 0 {
            e.created = ts(s);
        }
    }
    if let Some(s) = info.accessed {
        if s.date != 0 {
            e.accessed = s.date;
        }
    }
    if let Some(s) = info.modified {
        if s.date != 0 {
            e.modified = ts(s);
        }
    }
}

pub struct FatFile {
    fs: Arc<Inner>,
    entry: Mutex<fat::Entry>,
    /// Where the last read got to in the file's cluster chain
    /// (`fat::Volume::read_from`). Held through a read, and through every
    /// change to the file, which forgets it: a read that raced a change
    /// cannot leave a place in the old chain behind.
    at: Mutex<Option<(u32, u32, u32)>>,
}

impl FatFile {
    fn new(fs: Arc<Inner>, e: fat::Entry) -> FatFile {
        FatFile { fs, entry: Mutex::new(e), at: Mutex::new(None) }
    }
}

impl FsFile for FatFile {
    fn read(&self, off: u64, buf: &mut [u8]) -> Result<usize, u32> {
        let e = self.entry.lock().clone();
        let mut at = self.at.lock();
        self.fs.vol.lock().read_from(&e, off, buf, &mut at).map_err(map)
    }

    fn write(&self, off: u64, data: &[u8]) -> Result<usize, u32> {
        let mut e = self.entry.lock();
        // Held: no read meanwhile keeps a place in the old chain.
        let mut at = self.at.lock();
        *at = None;
        self.fs.vol.lock().write(&mut e, off, data, now()).map_err(map)
    }

    fn size(&self) -> u64 {
        self.entry.lock().size as u64
    }

    fn set_size(&self, size: u64) -> Result<(), u32> {
        if size > u32::MAX as u64 {
            return Err(err::DISK_FULL);
        }
        let mut e = self.entry.lock();
        // Held: no read meanwhile keeps a place in the old chain.
        let mut at = self.at.lock();
        *at = None;
        self.fs.vol.lock().set_size(&mut e, size as u32, now()).map_err(map)
    }

    fn attr(&self) -> u32 {
        self.entry.lock().attr as u32 & 0x37
    }

    fn info(&self) -> FileInfo {
        let e = self.entry.lock().clone();
        let v = self.fs.vol.lock();
        let mut i = info_of(&e, v.cluster_size());
        i.ea_size = v.has_eas(&e).unwrap_or(false) as u32;
        i
    }

    fn grow_raw(&self, size: u64) -> Result<(), u32> {
        if size > u32::MAX as u64 {
            return Err(err::DISK_FULL);
        }
        let mut e = self.entry.lock();
        // Held: no read meanwhile keeps a place in the old chain.
        let mut at = self.at.lock();
        *at = None;
        self.fs.vol.lock().grow_raw(&mut e, size as u32, now()).map_err(map)
    }

    fn disk_runs(&self) -> Result<Vec<(u64, u64, u64)>, u32> {
        let e = self.entry.lock().clone();
        self.fs.vol.lock().disk_runs(&e).map_err(map)
    }

    fn read_eas(&self) -> Result<Vec<Ea>, u32> {
        let e = self.entry.lock().clone();
        self.fs.vol.lock().read_eas(&e).map(from_fat).map_err(map)
    }

    fn write_eas(&self, eas: &[Ea]) -> Result<(), u32> {
        let e = self.entry.lock().clone();
        self.fs.vol.lock().write_eas(&e, &to_fat(eas), now()).map_err(map)
    }

    fn set_info(&self, info: &SetInfo) -> Result<(), u32> {
        let mut e = self.entry.lock();
        apply(&mut e, info);
        // Held: no read meanwhile keeps a place in the old chain.
        let mut at = self.at.lock();
        *at = None;
        self.fs.vol.lock().update_entry(&e).map_err(map)
    }
}
