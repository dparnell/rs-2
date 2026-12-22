//! The exFAT file system driver (on the shared `exfat` crate).
//!
//! Long names (up to 255 characters) in UTF-16, case preserved and
//! compared through the volume's up-case table. Names are translated
//! with code page 850; a character the code page lacks shows as `_`.
//! exFAT keeps no extended attributes. The volume is marked dirty at
//! its first change and clean again at DosShutdown.

use alloc::collections::BTreeMap;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;

use super::block::BlockDev;
use super::unicode::{from_uni, to_uni};
use super::{attr, FileInfo, FileSystem, FsFile, SetInfo, Stamp, VolumeInfo};
use crate::api::err;
use crate::sync::{Mutex, SpinLock};

pub struct ExDev(pub Arc<dyn BlockDev>);

impl exfat::BlockDevice for ExDev {
    fn sector_size(&self) -> usize {
        self.0.sector_size()
    }

    fn sector_count(&self) -> u64 {
        self.0.sector_count()
    }

    fn read(&self, lba: u64, buf: &mut [u8]) -> exfat::Result<()> {
        self.0.read(lba, buf).map_err(|_| exfat::Error::Io)
    }

    fn write(&self, lba: u64, buf: &[u8]) -> exfat::Result<()> {
        self.0.write(lba, buf).map_err(|_| exfat::Error::Io)
    }
}

type Vol = exfat::Volume<ExDev>;

pub struct ExfatFs {
    inner: Arc<Inner>,
}

struct Inner {
    vol: Mutex<Vol>,
    /// Open files by entry set (directory cluster, position).
    open: SpinLock<BTreeMap<(u32, u64), Weak<ExfatFile>>>,
    dirty_at_mount: bool,
    /// The name cache epoch last seen: a physical disk write since makes
    /// the volume forget what it kept.
    epoch: core::sync::atomic::AtomicU64,
}

impl Inner {
    /// The volume, having forgotten what it remembered of the disk if a
    /// disk was written behind it (DosPhysicalDisk).
    fn vol(&self) -> crate::sync::MutexGuard<'_, Vol> {
        let mut v = self.vol.lock();
        let e = super::namecache::epoch();
        if self.epoch.swap(e, core::sync::atomic::Ordering::Relaxed) != e {
            v.forget_lookups();
        }
        v
    }
}

fn map(e: exfat::Error) -> u32 {
    use exfat::Error as E;
    match e {
        E::Io | E::NotExfat | E::Corrupt => err::NOT_READY,
        E::NotFound => err::FILE_NOT_FOUND,
        E::PathNotFound | E::NotADirectory => err::PATH_NOT_FOUND,
        E::Exists | E::IsADirectory | E::DirectoryNotEmpty | E::AccessDenied => err::ACCESS_DENIED,
        E::InvalidName => err::FILENAME_EXCED_RANGE,
        E::DiskFull => err::DISK_FULL,
        E::ReadOnly => err::WRITE_PROTECT,
    }
}

/// exFAT keeps local time and how far that is from UTC: a time from
/// another zone (or season) is shown in this one.
fn stamp(t: exfat::Time) -> Stamp {
    let s = Stamp { date: (t.dos >> 16) as u16, time: t.dos as u16 };
    match (t.west(), hpfs::time::from_dos(s.date, s.time)) {
        (Some(w), secs) if secs != 0 && crate::rtc::timezone_minutes().is_some() => {
            super::stamp_of_utc((secs as i64 + w as i64 * 60).max(0) as u64)
        }
        _ => s,
    }
}

fn ts(s: Stamp) -> exfat::Time {
    let dos = (s.date as u32) << 16 | s.time as u32;
    let west = crate::rtc::timezone_minutes().map(|_| {
        let local = hpfs::time::from_dos(s.date, s.time) as i64;
        ((crate::rtc::local_to_utc(local) - local) / 60) as i32
    });
    exfat::Time::new(dos, west)
}

fn now() -> exfat::Time {
    ts(super::now())
}

fn info_of(e: &exfat::Entry, cs: u64) -> FileInfo {
    FileInfo {
        name: from_uni(&e.name),
        attr: e.attr as u32 & 0x37,
        size: e.size,
        alloc: e.size.next_multiple_of(cs),
        created: stamp(e.created),
        accessed: stamp(e.accessed),
        modified: stamp(e.modified),
        ea_size: 0,
    }
}

/// Does the device hold an exFAT volume?
pub fn probe(dev: &Arc<dyn BlockDev>) -> bool {
    let mut b = alloc::vec![0u8; dev.sector_size().max(512)];
    dev.read(0, &mut b).is_ok() && &b[3..11] == b"EXFAT   "
}

impl ExfatFs {
    pub fn mount(dev: Arc<dyn BlockDev>) -> Result<Arc<dyn FileSystem>, u32> {
        let vol = exfat::Volume::mount(ExDev(dev)).map_err(map)?;
        let dirty = vol.was_dirty();
        Ok(Arc::new(ExfatFs {
            inner: Arc::new(Inner { vol: Mutex::new(vol), open: SpinLock::new(BTreeMap::new()), dirty_at_mount: dirty, epoch: core::sync::atomic::AtomicU64::new(super::namecache::epoch()) }),
        }))
    }

    /// The one file object of an entry set. Callers hold the volume lock
    /// from the lookup that found `e`.
    fn file_for(&self, e: exfat::Entry) -> Arc<ExfatFile> {
        let key = e.key();
        let mut o = self.inner.open.lock();
        if let Some(f) = o.get(&key).and_then(|w| w.upgrade()) {
            return f;
        }
        let f = Arc::new(ExfatFile { fs: self.inner.clone(), entry: Mutex::new(e) });
        o.retain(|_, w| w.strong_count() > 0);
        o.insert(key, Arc::downgrade(&f));
        f
    }

    fn cs(v: &Vol) -> u64 {
        v.info().cluster_size as u64
    }
}

impl FileSystem for ExfatFs {
    fn name(&self) -> &'static str {
        "EXFAT"
    }

    fn max_component(&self) -> usize {
        exfat::MAX_NAME
    }

    fn stat(&self, path: &str) -> Result<FileInfo, u32> {
        let p = to_uni(path)?;
        let mut v = self.inner.vol();
        let e = v.lookup(&p).map_err(map)?;
        let mut i = info_of(&e, Self::cs(&v));
        if p.is_empty() {
            i.attr = attr::DIRECTORY;
        }
        Ok(i)
    }

    fn list(&self, dir: &str) -> Result<Vec<FileInfo>, u32> {
        let p = to_uni(dir)?;
        let mut v = self.inner.vol();
        let e = v.lookup(&p).map_err(map)?;
        if !e.is_dir() {
            return Err(err::PATH_NOT_FOUND);
        }
        let cs = Self::cs(&v);
        Ok(v.read_dir(&e).map_err(map)?.iter().map(|e| info_of(e, cs)).collect())
    }

    fn open(&self, path: &str) -> Result<Arc<dyn FsFile>, u32> {
        let p = to_uni(path)?;
        let mut v = self.inner.vol();
        let e = v.lookup(&p).map_err(map)?;
        if e.is_dir() {
            return Err(err::ACCESS_DENIED);
        }
        Ok(self.file_for(e))
    }

    fn create(&self, path: &str, a: u32) -> Result<Arc<dyn FsFile>, u32> {
        let p = to_uni(path)?;
        let mut v = self.inner.vol();
        let e = v.create_file(&p, a as u16 & 0x27, now()).map_err(|e| {
            if e == exfat::Error::Exists { err::FILE_EXISTS } else { map(e) }
        })?;
        Ok(self.file_for(e))
    }

    fn delete(&self, path: &str) -> Result<(), u32> {
        let p = to_uni(path)?;
        self.inner.vol().delete(&p).map_err(map)
    }

    fn mkdir(&self, path: &str) -> Result<(), u32> {
        let p = to_uni(path)?;
        self.inner.vol().mkdir(&p, now()).map(|_| ()).map_err(map)
    }

    fn rmdir(&self, path: &str) -> Result<(), u32> {
        let p = to_uni(path)?;
        self.inner.vol().rmdir(&p).map_err(map)
    }

    fn rename(&self, from: &str, to: &str) -> Result<(), u32> {
        let (f, t) = (to_uni(from)?, to_uni(to)?);
        // The entry set moves: an open file's entry is locked before the
        // volume (the order of its writes) and pointed at the new set in
        // the same critical section.
        let key = self.inner.vol().lookup(&f).ok().map(|e| e.key());
        let file = key.and_then(|k| self.inner.open.lock().get(&k).and_then(|w| w.upgrade()));
        let mut fe = file.as_ref().map(|f| f.entry.lock());
        let mut v = self.inner.vol();
        v.rename(&f, &t).map_err(map)?;
        if let (Some(fe), Ok(e)) = (fe.as_mut(), v.lookup(&t)) {
            fe.name = e.name;
            fe.slot = e.slot;
        }
        if let (Some(k), Some(file), Ok(e)) = (key, file.as_ref(), v.lookup(&t)) {
            let mut o = self.inner.open.lock();
            o.remove(&k);
            o.insert(e.key(), Arc::downgrade(file));
        }
        Ok(())
    }

    fn set_info(&self, path: &str, info: &SetInfo) -> Result<(), u32> {
        let p = to_uni(path)?;
        let mut v = self.inner.vol();
        let mut e = v.lookup(&p).map_err(map)?;
        if e.slot.is_none() {
            return Ok(());
        }
        apply(&mut e, info);
        v.update_entry(&e).map_err(map)
    }

    fn volume(&self) -> Result<VolumeInfo, u32> {
        let v = self.inner.vol();
        let i = v.info();
        Ok(VolumeInfo {
            serial: i.serial,
            label: from_uni(&v.label),
            sectors_per_unit: i.cluster_size / i.bytes_per_sector,
            units: i.clusters,
            free_units: i.free_clusters,
            bytes_per_sector: i.bytes_per_sector,
        })
    }

    fn set_label(&self, label: &str) -> Result<(), u32> {
        let l = to_uni(label)?;
        self.inner.vol().set_label(&l).map_err(map)
    }

    fn needs_check(&self) -> bool {
        self.inner.dirty_at_mount
    }

    fn shutdown(&self) {
        let _ = self.inner.vol().mark_clean();
    }

    fn device(&self) -> Option<Arc<dyn BlockDev>> {
        Some(self.inner.vol().dev.0.clone())
    }
}

fn apply(e: &mut exfat::Entry, info: &SetInfo) {
    if let Some(a) = info.attr {
        e.attr = (e.attr & exfat::attr::DIRECTORY) | (a as u16 & 0x27);
    }
    if let Some(s) = info.created.filter(|s| s.date != 0) {
        e.created = ts(s);
    }
    if let Some(s) = info.accessed.filter(|s| s.date != 0) {
        e.accessed = ts(s);
    }
    if let Some(s) = info.modified.filter(|s| s.date != 0) {
        e.modified = ts(s);
    }
}

pub struct ExfatFile {
    fs: Arc<Inner>,
    entry: Mutex<exfat::Entry>,
}

impl FsFile for ExfatFile {
    fn read(&self, off: u64, buf: &mut [u8]) -> Result<usize, u32> {
        let e = self.entry.lock().clone();
        self.fs.vol().read(&e, off, buf).map_err(map)
    }

    fn write(&self, off: u64, data: &[u8]) -> Result<usize, u32> {
        let mut e = self.entry.lock();
        self.fs.vol().write(&mut e, off, data, now()).map_err(map)
    }

    fn size(&self) -> u64 {
        self.entry.lock().size
    }

    fn set_size(&self, size: u64) -> Result<(), u32> {
        let mut e = self.entry.lock();
        self.fs.vol().set_size(&mut e, size, now()).map_err(map)
    }

    fn info(&self) -> FileInfo {
        let e = self.entry.lock().clone();
        let cs = ExfatFs::cs(&self.fs.vol());
        info_of(&e, cs)
    }

    fn set_info(&self, info: &SetInfo) -> Result<(), u32> {
        let mut e = self.entry.lock();
        apply(&mut e, info);
        self.fs.vol().update_entry(&e).map_err(map)
    }
}
