//! The NTFS file system driver (on the shared `ntfs` crate).
//!
//! Long names in UTF-16, compared case-insensitively through the
//! volume's `$UpCase`; translated with code page 850 (`fs::unicode`).
//! DOS 8.3 names are not listed but open the file. `$EA` attributes are
//! the file's extended attributes. NT times are UTC, shown as
//! local time (`fs::stamp_of_utc`). Encrypted files cannot be opened
//! (ERROR_ACCESS_DENIED).
//!
//! Volumes are written unless Windows left them dirty, unclean (its log
//! in use) or hibernated: those stay read-only (ERROR_WRITE_PROTECT) and
//! the reason is printed at mount. The first change marks the volume
//! dirty; DosShutdown marks it clean. Compressed files are written
//! compressed (LZNT1), and new files in a compressed directory are
//! compressed.

use alloc::collections::BTreeMap;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;

use super::block::BlockDev;
use super::unicode::{from_uni, to_uni};
use super::{attr, Ea, FileInfo, FileSystem, FsFile, SetInfo, Stamp, VolumeInfo};
use crate::api::err;
use crate::sync::{Mutex, SpinLock};

pub struct NtDev(pub Arc<dyn BlockDev>);

impl ntfs::BlockDevice for NtDev {
    fn sector_size(&self) -> usize {
        self.0.sector_size()
    }

    fn sector_count(&self) -> u64 {
        self.0.sector_count()
    }

    fn read(&self, lba: u64, buf: &mut [u8]) -> ntfs::Result<()> {
        self.0.read(lba, buf).map_err(|_| ntfs::Error::Io)
    }

    fn write(&self, lba: u64, buf: &[u8]) -> ntfs::Result<()> {
        self.0.write(lba, buf).map_err(|_| ntfs::Error::Io)
    }
}

type Vol = ntfs::Volume<NtDev>;

pub struct NtfsFs {
    inner: Arc<Inner>,
}

struct Inner {
    vol: Mutex<Vol>,
    /// Open files by MFT record.
    open: SpinLock<BTreeMap<u64, Weak<NtfsFile>>>,
    /// The name cache epoch last seen: a physical disk write since makes
    /// the volume forget the names it found.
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

fn map(e: ntfs::Error) -> u32 {
    use ntfs::Error as E;
    match e {
        E::Io | E::NotNtfs | E::Corrupt => err::NOT_READY,
        E::NotFound => err::FILE_NOT_FOUND,
        E::PathNotFound | E::NotADirectory => err::PATH_NOT_FOUND,
        E::IsADirectory | E::Encrypted | E::Unsupported | E::Exists | E::DirectoryNotEmpty | E::AccessDenied => err::ACCESS_DENIED,
        E::ReadOnly => err::WRITE_PROTECT,
        E::InvalidName => err::FILENAME_EXCED_RANGE,
        E::DiskFull | E::RecordFull => err::DISK_FULL,
    }
}

const NT_1970: u64 = 11_644_473_600;

/// NT time (100 ns since 1601) to a DOS date and time.
fn stamp(nt: u64) -> Stamp {
    super::stamp_of_utc((nt / 10_000_000).saturating_sub(NT_1970))
}

/// A DOS date and time as NT time.
fn nt(s: Stamp) -> u64 {
    (super::utc_of_stamp(s) + NT_1970) * 10_000_000
}

fn now() -> u64 {
    nt(super::now())
}

fn info_of(e: &ntfs::Entry, cs: u64) -> FileInfo {
    FileInfo {
        name: from_uni(&e.name),
        attr: e.attr & 0x37,
        size: e.size,
        alloc: if e.alloc != 0 { e.alloc } else { e.size.next_multiple_of(cs) },
        created: stamp(e.created),
        accessed: stamp(e.accessed),
        modified: stamp(e.modified),
        ea_size: e.ea_size,
    }
}

fn apply(e: &mut ntfs::Entry, info: &SetInfo) {
    if let Some(a) = info.attr {
        e.attr = (e.attr & !0x27) | (a & 0x27);
    }
    if let Some(s) = info.created.filter(|s| s.date != 0) {
        e.created = nt(s);
    }
    if let Some(s) = info.accessed.filter(|s| s.date != 0) {
        e.accessed = nt(s);
    }
    if let Some(s) = info.modified.filter(|s| s.date != 0) {
        e.modified = nt(s);
    }
}

/// Does the device hold an NTFS volume?
pub fn probe(dev: &Arc<dyn BlockDev>) -> bool {
    let mut b = alloc::vec![0u8; dev.sector_size().max(512)];
    dev.read(0, &mut b).is_ok() && &b[3..11] == b"NTFS    "
}

impl NtfsFs {
    pub fn mount(dev: Arc<dyn BlockDev>) -> Result<Arc<dyn FileSystem>, u32> {
        let mut vol = ntfs::Volume::mount(NtDev(dev)).map_err(map)?;
        if vol.enable_write().is_err() {
            crate::println!("ntfs: \"{}\" is read-only: {}", from_uni(&vol.label), vol.read_only_reason().unwrap_or(""));
        }
        Ok(Arc::new(NtfsFs { inner: Arc::new(Inner { vol: Mutex::new(vol), open: SpinLock::new(BTreeMap::new()), epoch: core::sync::atomic::AtomicU64::new(super::namecache::epoch()) }) }))
    }

    /// The one file object of a record. Callers hold the volume lock
    /// from the lookup that found `e`.
    fn file_for(&self, e: ntfs::Entry) -> Arc<NtfsFile> {
        let mut o = self.inner.open.lock();
        if let Some(f) = o.get(&e.mft).and_then(|w| w.upgrade()) {
            return f;
        }
        let n = e.mft;
        let f = Arc::new(NtfsFile { fs: self.inner.clone(), entry: Mutex::new(e), changed: SpinLock::new(false) });
        o.retain(|_, w| w.strong_count() > 0);
        o.insert(n, Arc::downgrade(&f));
        f
    }

    fn open_file(&self, n: u64) -> Option<Arc<NtfsFile>> {
        self.inner.open.lock().get(&n).and_then(|w| w.upgrade())
    }
}

fn cs(v: &mut Vol) -> u64 {
    v.info().map_or(4096, |i| i.cluster_size as u64)
}

fn eas(v: &mut Vol, e: &ntfs::Entry) -> Result<Vec<Ea>, u32> {
    Ok(v.read_eas(e)
        .map_err(map)?
        .into_iter()
        .map(|x| Ea { flags: x.flags, name: x.name.chars().map(|c| c as u8).collect(), value: x.value })
        .collect())
}

fn to_crate(eas: &[Ea]) -> Vec<ntfs::Ea> {
    eas.iter().map(|x| ntfs::Ea { flags: x.flags, name: x.name.iter().map(|&b| b as char).collect(), value: x.value.clone() }).collect()
}

impl FileSystem for NtfsFs {
    fn name(&self) -> &'static str {
        "NTFS"
    }

    fn max_component(&self) -> usize {
        255
    }

    fn stat(&self, path: &str) -> Result<FileInfo, u32> {
        let p = to_uni(path)?;
        let mut v = self.inner.vol();
        let e = v.lookup(&p).map_err(map)?;
        let mut i = info_of(&e, cs(&mut v));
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
        let c = cs(&mut v);
        Ok(v.read_dir(&e).map_err(map)?.iter().map(|e| info_of(e, c)).collect())
    }

    fn open(&self, path: &str) -> Result<Arc<dyn FsFile>, u32> {
        let p = to_uni(path)?;
        let mut v = self.inner.vol();
        let e = v.lookup(&p).map_err(map)?;
        if e.is_dir() {
            return Err(err::ACCESS_DENIED);
        }
        v.data(&e).map_err(map)?;
        Ok(self.file_for(e))
    }

    fn create(&self, path: &str, a: u32) -> Result<Arc<dyn FsFile>, u32> {
        let p = to_uni(path)?;
        let mut v = self.inner.vol();
        let e = v.create_file(&p, a & 0x27, now()).map_err(|e| if e == ntfs::Error::Exists { err::FILE_EXISTS } else { map(e) })?;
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
        // An open file's entry is locked before the volume (the order of
        // its writes) and given its new name and directory.
        let n = self.inner.vol().lookup(&f).ok().map(|e| e.mft);
        let file = n.and_then(|n| self.open_file(n));
        let mut fe = file.as_ref().map(|f| f.entry.lock());
        let mut v = self.inner.vol();
        v.rename(&f, &t).map_err(map)?;
        if let (Some(fe), Ok(e)) = (fe.as_mut(), v.lookup(&t)) {
            fe.name = e.name;
            fe.parent = e.parent;
        }
        Ok(())
    }

    fn set_info(&self, path: &str, info: &SetInfo) -> Result<(), u32> {
        let p = to_uni(path)?;
        let n = self.inner.vol().lookup(&p).map_err(map)?.mft;
        if let Some(f) = self.open_file(n) {
            return f.set_info(info);
        }
        let mut v = self.inner.vol();
        let mut e = v.lookup(&p).map_err(map)?;
        apply(&mut e, info);
        v.update_entry(&e, now()).map_err(map)
    }

    fn volume(&self) -> Result<VolumeInfo, u32> {
        let mut v = self.inner.vol();
        let i = v.info().map_err(map)?;
        Ok(VolumeInfo {
            serial: i.serial as u32,
            label: from_uni(&v.label),
            sectors_per_unit: i.cluster_size / i.bytes_per_sector,
            units: i.clusters.min(u32::MAX as u64) as u32,
            free_units: i.free_clusters.min(u32::MAX as u64) as u32,
            bytes_per_sector: i.bytes_per_sector,
        })
    }

    fn set_label(&self, label: &str) -> Result<(), u32> {
        let l = to_uni(label)?;
        self.inner.vol().set_label(&l).map_err(map)
    }

    fn shutdown(&self) {
        let files: Vec<Arc<NtfsFile>> = self.inner.open.lock().values().filter_map(|w| w.upgrade()).collect();
        for f in files {
            let _ = f.flush();
        }
        let _ = self.inner.vol().mark_clean();
    }

    fn device(&self) -> Option<Arc<dyn BlockDev>> {
        Some(self.inner.vol().dev.0.clone())
    }

    fn read_eas(&self, path: &str) -> Result<Vec<Ea>, u32> {
        let p = to_uni(path)?;
        let mut v = self.inner.vol();
        let e = v.lookup(&p).map_err(map)?;
        eas(&mut v, &e)
    }

    fn write_eas(&self, path: &str, list: &[Ea]) -> Result<(), u32> {
        let p = to_uni(path)?;
        let mut v = self.inner.vol();
        let e = v.lookup(&p).map_err(map)?;
        v.write_eas(&e, &to_crate(list)).map_err(map)
    }
}

pub struct NtfsFile {
    fs: Arc<Inner>,
    entry: Mutex<ntfs::Entry>,
    /// Written to since its times and size were last stored.
    changed: SpinLock<bool>,
}

impl NtfsFile {
    fn touch(&self, e: &mut ntfs::Entry) {
        e.modified = now();
        *self.changed.lock() = true;
    }
}

impl FsFile for NtfsFile {
    fn read(&self, off: u64, buf: &mut [u8]) -> Result<usize, u32> {
        let e = self.entry.lock().clone();
        self.fs.vol().read(&e, off, buf).map_err(map)
    }

    fn write(&self, off: u64, data: &[u8]) -> Result<usize, u32> {
        let mut e = self.entry.lock();
        let n = self.fs.vol().write(&mut e, off, data).map_err(map)?;
        self.touch(&mut e);
        Ok(n)
    }

    fn size(&self) -> u64 {
        self.entry.lock().size
    }

    fn set_size(&self, size: u64) -> Result<(), u32> {
        let mut e = self.entry.lock();
        self.fs.vol().set_size(&mut e, size).map_err(map)?;
        self.touch(&mut e);
        Ok(())
    }

    fn info(&self) -> FileInfo {
        let e = self.entry.lock().clone();
        let c = cs(&mut self.fs.vol());
        info_of(&e, c)
    }

    fn set_info(&self, info: &SetInfo) -> Result<(), u32> {
        let mut e = self.entry.lock();
        apply(&mut e, info);
        self.fs.vol().update_entry(&e, now()).map_err(map)?;
        *self.changed.lock() = false;
        Ok(())
    }

    fn flush(&self) -> Result<(), u32> {
        if !core::mem::replace(&mut *self.changed.lock(), false) {
            return Ok(());
        }
        let e = self.entry.lock();
        self.fs.vol().update_entry(&e, now()).map_err(map)
    }

    fn read_eas(&self) -> Result<Vec<Ea>, u32> {
        let e = self.entry.lock().clone();
        eas(&mut self.fs.vol(), &e)
    }

    fn write_eas(&self, list: &[Ea]) -> Result<(), u32> {
        let e = self.entry.lock().clone();
        self.fs.vol().write_eas(&e, &to_crate(list)).map_err(map)
    }
}

impl Drop for NtfsFile {
    fn drop(&mut self) {
        let _ = self.flush();
    }
}
