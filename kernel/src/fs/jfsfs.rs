//! The JFS file system driver (on the shared `jfs` crate).
//!
//! Long names (up to 254 characters) in UCS-2, case preserved; OS/2
//! volumes are case-insensitive. Names are translated with code page 850.
//! The volume is marked mounted at its first change and clean again at
//! DosShutdown ([`FileSystem::shutdown`]). A log another system left in
//! use is replayed when the volume is mounted (`jfs::Volume::mount`).

use alloc::collections::BTreeMap;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;

use super::block::BlockDev;
use super::{attr, Ea, FileInfo, FileSystem, FsFile, SetInfo, Stamp, VolumeInfo};
use crate::api::err;
use crate::sync::{Mutex, SpinLock};

/// Adapter so the shared JFS crate can use kernel block devices.
pub struct JfsDev(pub Arc<dyn BlockDev>);

impl jfs::BlockDevice for JfsDev {
    fn sector_size(&self) -> usize {
        self.0.sector_size()
    }

    fn sector_count(&self) -> u64 {
        self.0.sector_count()
    }

    fn read(&self, lba: u64, buf: &mut [u8]) -> jfs::Result<()> {
        self.0.read(lba, buf).map_err(|_| jfs::Error::Io)
    }

    fn write(&self, lba: u64, buf: &[u8]) -> jfs::Result<()> {
        self.0.write(lba, buf).map_err(|_| jfs::Error::Io)
    }
}

type Vol = jfs::Volume<JfsDev>;

pub struct JfsFs {
    inner: Arc<Inner>,
}

struct Inner {
    vol: Mutex<Vol>,
    /// Open files by F-node so all handles share one entry.
    /// The name cache epoch last seen: a physical disk write since makes
    /// the volume forget the names it found.
    epoch: core::sync::atomic::AtomicU64,
    open: SpinLock<BTreeMap<u32, Weak<JfsFile>>>,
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

fn map(e: jfs::Error) -> u32 {
    match e {
        jfs::Error::Io => err::NOT_READY,
        jfs::Error::NotJfs => err::NOT_READY,
        jfs::Error::NotFound => err::FILE_NOT_FOUND,
        jfs::Error::PathNotFound => err::PATH_NOT_FOUND,
        jfs::Error::Exists => err::ACCESS_DENIED,
        jfs::Error::NotADirectory => err::PATH_NOT_FOUND,
        jfs::Error::IsADirectory => err::ACCESS_DENIED,
        jfs::Error::DirectoryNotEmpty => err::ACCESS_DENIED,
        jfs::Error::InvalidName => err::FILENAME_EXCED_RANGE,
        jfs::Error::DiskFull => err::DISK_FULL,
        jfs::Error::Corrupt => err::NOT_READY,
        jfs::Error::ReadOnly => err::WRITE_PROTECT,
        jfs::Error::AccessDenied => err::ACCESS_DENIED,
        jfs::Error::EaTooLong => err::EA_LIST_TOO_LONG,
    }
}

fn stamp(secs: u32) -> Stamp {
    let (date, time) = hpfs::time::to_dos(secs);
    Stamp { date, time }
}

fn secs(s: Stamp) -> u32 {
    hpfs::time::from_dos(s.date, s.time)
}

fn now() -> u32 {
    secs(super::now())
}

fn to_hpfs(eas: &[Ea]) -> Vec<jfs::Ea> {
    eas.iter().map(|e| jfs::Ea { flags: e.flags, name: e.name.clone(), value: e.value.clone() }).collect()
}

fn from_hpfs(eas: Vec<jfs::Ea>) -> Vec<Ea> {
    eas.into_iter().map(|e| Ea { flags: e.flags, name: e.name, value: e.value }).collect()
}

fn info_of(_v: &mut Vol, e: &jfs::Entry) -> FileInfo {
    let ea_size = e.ea_size;
    FileInfo {
        name: e.name.clone(),
        attr: e.attr as u32 & 0x37,
        size: e.size,
        alloc: e.size.next_multiple_of(4096),
        created: stamp(e.created),
        accessed: stamp(e.accessed),
        modified: stamp(e.modified),
        ea_size,
    }
}

/// Does the device hold a JFS volume (primary or secondary superblock)?
pub fn probe(dev: &Arc<dyn BlockDev>) -> bool {
    let ss = dev.sector_size() as u64;
    let mut b = alloc::vec![0u8; ss as usize];
    [0x8000u64, 0xf000].iter().any(|&off| dev.read(off / ss, &mut b).is_ok() && &b[0..4] == b"JFS1")
}

impl JfsFs {
    pub fn mount(dev: Arc<dyn BlockDev>) -> Result<Arc<dyn FileSystem>, u32> {
        let vol = jfs::Volume::mount(JfsDev(dev)).map_err(map)?;
        if let Some(r) = vol.replayed() {
            crate::println!("jfs: log replayed ({} records, {} pages written)", r.records, r.pages);
        }
        Ok(Arc::new(JfsFs { inner: Arc::new(Inner { vol: Mutex::new(vol), epoch: core::sync::atomic::AtomicU64::new(super::namecache::epoch()), open: SpinLock::new(BTreeMap::new()) }) }))
    }

    /// The one file object of a file. Callers hold the volume lock from the
    /// lookup that found `e` (no other open, write or close can come
    /// between), and the map is searched and filled under one lock.
    fn file_for(&self, e: jfs::Entry) -> Arc<JfsFile> {
        let key = e.ino;
        let mut o = self.inner.open.lock();
        if let Some(f) = o.get(&key).and_then(|w| w.upgrade()) {
            return f;
        }
        let f = Arc::new(JfsFile { fs: self.inner.clone(), entry: Mutex::new(e) });
        o.retain(|_, w| w.strong_count() > 0);
        o.insert(key, Arc::downgrade(&f));
        f
    }
}

impl FileSystem for JfsFs {
    fn name(&self) -> &'static str {
        "JFS"
    }

    fn max_component(&self) -> usize {
        jfs::MAX_NAME
    }

    fn stat(&self, path: &str) -> Result<FileInfo, u32> {
        let mut v = self.inner.vol();
        let e = v.lookup(path).map_err(map)?;
        let mut i = info_of(&mut v, &e);
        if path.is_empty() {
            i.attr = attr::DIRECTORY;
        }
        Ok(i)
    }

    fn list(&self, dir: &str) -> Result<Vec<FileInfo>, u32> {
        let mut v = self.inner.vol();
        let e = v.lookup(dir).map_err(map)?;
        if !e.is_dir() {
            return Err(err::PATH_NOT_FOUND);
        }
        let entries = v.read_dir(&e).map_err(map)?;
        Ok(entries.iter().map(|e| info_of(&mut v, e)).collect())
    }

    fn open(&self, path: &str) -> Result<Arc<dyn FsFile>, u32> {
        let mut v = self.inner.vol();
        let e = v.lookup(path).map_err(map)?;
        if e.is_dir() {
            return Err(err::ACCESS_DENIED);
        }
        Ok(self.file_for(e))
    }

    fn create(&self, path: &str, attr: u32) -> Result<Arc<dyn FsFile>, u32> {
        let mut v = self.inner.vol();
        let e = v.create_file(path, attr as u8 & 0x27, now()).map_err(|e| {
            if e == jfs::Error::Exists { err::FILE_EXISTS } else { map(e) }
        })?;
        Ok(self.file_for(e))
    }

    fn delete(&self, path: &str) -> Result<(), u32> {
        self.inner.vol().delete(path).map_err(map)
    }

    fn mkdir(&self, path: &str) -> Result<(), u32> {
        self.inner.vol().mkdir(path, now()).map(|_| ()).map_err(map)
    }

    fn rmdir(&self, path: &str) -> Result<(), u32> {
        self.inner.vol().rmdir(path).map_err(map)
    }

    fn rename(&self, from: &str, to: &str) -> Result<(), u32> {
        // An open file's entry is locked before the volume (the order of
        // its writes) and updated with the rename in one critical section:
        // a write waiting for the volume must not then store the entry
        // under the old name.
        let key = self.inner.vol().lookup(from).ok().map(|e| e.ino);
        let f = key.and_then(|k| self.inner.open.lock().get(&k).and_then(|w| w.upgrade()));
        let mut fe = f.as_ref().map(|f| f.entry.lock());
        let mut v = self.inner.vol();
        v.rename(from, to).map_err(map)?;
        if let (Some(fe), Ok(e)) = (fe.as_mut(), v.lookup(to)) {
            if e.ino == fe.ino {
                fe.name = e.name;
                fe.parent = e.parent;
            }
        }
        Ok(())
    }

    fn set_info(&self, path: &str, info: &SetInfo) -> Result<(), u32> {
        let mut v = self.inner.vol();
        let mut e = v.lookup(path).map_err(map)?;
        apply(&mut e, info);
        v.update_entry(&e).map_err(map)
    }

    fn volume(&self) -> Result<VolumeInfo, u32> {
        let v = self.inner.vol();
        let i = v.info();
        let label = v.label.clone();
        Ok(VolumeInfo {
            serial: i.serial,
            label,
            sectors_per_unit: i.block_size / 512,
            units: i.total_blocks.min(u32::MAX as u64) as u32,
            free_units: i.free_blocks.min(u32::MAX as u64) as u32,
            bytes_per_sector: 512,
        })
    }

    fn set_label(&self, label: &str) -> Result<(), u32> {
        self.inner.vol().set_label(label).map_err(map)
    }

    /// Not shut down cleanly (rs2 writes without a log, so CHKDSK has to
    /// find what was half done), or marked dirty, which is read-only.
    fn needs_check(&self) -> bool {
        let v = self.inner.vol();
        v.was_unclean() || v.is_readonly()
    }

    fn shutdown(&self) {
        let _ = self.inner.vol().mark_clean();
    }

    fn device(&self) -> Option<Arc<dyn BlockDev>> {
        Some(self.inner.vol().dev.0.clone())
    }

    fn read_eas(&self, path: &str) -> Result<Vec<Ea>, u32> {
        let mut v = self.inner.vol();
        let e = v.lookup(path).map_err(map)?;
        v.read_eas(&e).map(from_hpfs).map_err(map)
    }

    fn write_eas(&self, path: &str, eas: &[Ea]) -> Result<(), u32> {
        let mut v = self.inner.vol();
        let e = v.lookup(path).map_err(map)?;
        v.write_eas(&e, &to_hpfs(eas)).map_err(map)
    }
}

fn apply(e: &mut jfs::Entry, info: &SetInfo) {
    if let Some(a) = info.attr {
        e.attr = (e.attr & jfs::attr::DIRECTORY) | (a as u8 & 0x27);
    }
    if let Some(s) = info.created.filter(|s| s.date != 0) {
        e.created = secs(s);
    }
    if let Some(s) = info.accessed.filter(|s| s.date != 0) {
        e.accessed = secs(s);
    }
    if let Some(s) = info.modified.filter(|s| s.date != 0) {
        e.modified = secs(s);
    }
}

pub struct JfsFile {
    fs: Arc<Inner>,
    entry: Mutex<jfs::Entry>,
}

impl FsFile for JfsFile {
    fn read(&self, off: u64, buf: &mut [u8]) -> Result<usize, u32> {
        let e = self.entry.lock().clone();
        self.fs.vol().read(&e, off, buf).map_err(map)
    }

    fn write(&self, off: u64, data: &[u8]) -> Result<usize, u32> {
        let mut e = self.entry.lock();
        self.fs.vol().write(&mut e, off, data, now()).map_err(map)
    }

    fn size(&self) -> u64 {
        self.entry.lock().size as u64
    }

    fn set_size(&self, size: u64) -> Result<(), u32> {
        let mut e = self.entry.lock();
        self.fs.vol().set_size(&mut e, size, now()).map_err(map)
    }

    fn attr(&self) -> u32 {
        self.entry.lock().attr as u32 & 0x37
    }

    fn info(&self) -> FileInfo {
        let e = self.entry.lock().clone();
        let mut v = self.fs.vol();
        let mut i = info_of(&mut v, &e);
        // The entry may predate an EA change: ask the F-node.
        i.ea_size = v.ea_info(e.ino).unwrap_or(0);
        i
    }

    fn grow_raw(&self, size: u64) -> Result<(), u32> {
        let mut e = self.entry.lock();
        self.fs.vol().grow_raw(&mut e, size, now()).map_err(map)
    }

    fn disk_runs(&self) -> Result<Vec<(u64, u64, u64)>, u32> {
        let e = self.entry.lock().clone();
        self.fs.vol().disk_runs(&e).map_err(map)
    }

    fn read_eas(&self) -> Result<Vec<Ea>, u32> {
        let e = self.entry.lock().clone();
        self.fs.vol().read_eas(&e).map(from_hpfs).map_err(map)
    }

    fn write_eas(&self, eas: &[Ea]) -> Result<(), u32> {
        let e = self.entry.lock().clone();
        self.fs.vol().write_eas(&e, &to_hpfs(eas)).map_err(map)
    }

    fn set_info(&self, info: &SetInfo) -> Result<(), u32> {
        let mut e = self.entry.lock();
        apply(&mut e, info);
        self.fs.vol().update_entry(&e).map_err(map)
    }
}
