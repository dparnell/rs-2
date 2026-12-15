//! The ext2/ext3/ext4 file system driver (on the shared `ext4` crate):
//! Linux volumes, read-only.
//!
//! Names are bytes (UTF-8 by convention) shown in code page 850, looked
//! up case-insensitively; `user.*` attributes are the files' EAs. Every
//! change fails with ERROR_WRITE_PROTECT. A volume Linux did not unmount
//! has its journal replayed into memory when it is mounted; the disk is
//! left as it is (see the crate).

use alloc::collections::BTreeMap;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;

use super::block::BlockDev;
use super::{attr, Ea, FileInfo, FileSystem, FsFile, SetInfo, Stamp, VolumeInfo};
use crate::api::err;
use crate::sync::{Mutex, SpinLock};

/// Adapter so the shared crate can read kernel block devices.
pub struct ExtDev(pub Arc<dyn BlockDev>);

impl ext4::BlockDevice for ExtDev {
    fn sector_size(&self) -> usize {
        self.0.sector_size()
    }

    fn sector_count(&self) -> u64 {
        self.0.sector_count()
    }

    fn read(&self, lba: u64, buf: &mut [u8]) -> ext4::Result<()> {
        self.0.read(lba, buf).map_err(|_| ext4::Error::Io)
    }
}

type Vol = ext4::Volume<ExtDev>;

pub struct ExtFs {
    inner: Arc<Inner>,
    name: &'static str,
}

struct Inner {
    vol: Mutex<Vol>,
    /// Open files by inode so all handles share one entry.
    open: SpinLock<BTreeMap<u32, Weak<ExtFile>>>,
}

fn map(e: ext4::Error) -> u32 {
    match e {
        ext4::Error::Io | ext4::Error::NotExt | ext4::Error::Unsupported(_) | ext4::Error::Corrupt => err::NOT_READY,
        ext4::Error::NotFound => err::FILE_NOT_FOUND,
        ext4::Error::PathNotFound | ext4::Error::NotADirectory => err::PATH_NOT_FOUND,
        ext4::Error::IsADirectory => err::ACCESS_DENIED,
        ext4::Error::ReadOnly => err::WRITE_PROTECT,
    }
}

fn stamp(secs: u32) -> Stamp {
    let (date, time) = hpfs::time::to_dos(secs);
    Stamp { date, time }
}

fn info_of(e: &ext4::Entry) -> FileInfo {
    FileInfo {
        name: e.name.clone(),
        attr: e.attr as u32,
        size: e.size,
        alloc: e.size.next_multiple_of(4096),
        created: stamp(e.created),
        accessed: stamp(e.accessed),
        modified: stamp(e.modified),
        ea_size: e.ea_size,
    }
}

fn from_ext(eas: Vec<ext4::Ea>) -> Vec<Ea> {
    eas.into_iter().map(|e| Ea { flags: e.flags, name: e.name, value: e.value }).collect()
}

/// Does the device hold an ext2/3/4 superblock (magic 0xEF53 at byte
/// 1024 + 0x38)?
pub fn probe(dev: &Arc<dyn BlockDev>) -> bool {
    let ss = dev.sector_size().max(1) as u64;
    let lba = 1024 / ss;
    let mut b = alloc::vec![0u8; (ss as usize).max(2048 - (lba * ss) as usize).next_multiple_of(ss as usize)];
    dev.read(lba, &mut b).is_ok() && {
        let o = (1024 - lba * ss) as usize + 0x38;
        u16::from_le_bytes([b[o], b[o + 1]]) == 0xef53
    }
}

impl ExtFs {
    pub fn mount(dev: Arc<dyn BlockDev>) -> Result<Arc<dyn FileSystem>, u32> {
        let vol = match ext4::Volume::mount(ExtDev(dev)) {
            Ok(v) => v,
            Err(ext4::Error::Unsupported(f)) => {
                crate::println!("ext: volume has INCOMPAT features {f:#x} rs2 does not know: not mounted");
                return Err(err::NOT_READY);
            }
            Err(e) => return Err(map(e)),
        };
        match vol.journal() {
            ext4::Journal::Clean => {}
            ext4::Journal::Replayed { transactions, blocks, .. } => {
                crate::println!("ext: journal needs recovery: {transactions} transactions ({blocks} blocks) read from it, disk unchanged")
            }
            ext4::Journal::NotReplayed(why) => {
                crate::println!("ext: journal needs recovery, not replayed ({why}): the volume may be inconsistent")
            }
        }
        let f = &vol.sb;
        use ext4::layout::feature as ft;
        let name = if f.incompat & (ft::INCOMPAT_EXTENTS | ft::INCOMPAT_64BIT | ft::INCOMPAT_FLEX_BG) != 0 {
            "EXT4"
        } else if f.compat & ft::COMPAT_HAS_JOURNAL != 0 {
            "EXT3"
        } else {
            "EXT2"
        };
        Ok(Arc::new(ExtFs { inner: Arc::new(Inner { vol: Mutex::new(vol), open: SpinLock::new(BTreeMap::new()) }), name }))
    }

    fn file_for(&self, e: ext4::Entry) -> Arc<ExtFile> {
        let key = e.ino;
        let mut o = self.inner.open.lock();
        if let Some(f) = o.get(&key).and_then(|w| w.upgrade()) {
            return f;
        }
        let f = Arc::new(ExtFile { fs: self.inner.clone(), entry: e });
        o.retain(|_, w| w.strong_count() > 0);
        o.insert(key, Arc::downgrade(&f));
        f
    }
}

impl FileSystem for ExtFs {
    fn name(&self) -> &'static str {
        self.name
    }

    fn stat(&self, path: &str) -> Result<FileInfo, u32> {
        let e = self.inner.vol.lock().lookup(path).map_err(map)?;
        let mut i = info_of(&e);
        if path.trim_matches(['\\', '/']).is_empty() {
            i.attr = attr::DIRECTORY;
        }
        Ok(i)
    }

    fn list(&self, dir: &str) -> Result<Vec<FileInfo>, u32> {
        let mut v = self.inner.vol.lock();
        let e = v.lookup(dir).map_err(map)?;
        if !e.is_dir() {
            return Err(err::PATH_NOT_FOUND);
        }
        Ok(v.read_dir(&e).map_err(map)?.iter().map(info_of).collect())
    }

    fn open(&self, path: &str) -> Result<Arc<dyn FsFile>, u32> {
        let e = self.inner.vol.lock().lookup(path).map_err(map)?;
        if e.is_dir() {
            return Err(err::ACCESS_DENIED);
        }
        Ok(self.file_for(e))
    }

    fn create(&self, _path: &str, _attr: u32) -> Result<Arc<dyn FsFile>, u32> {
        Err(err::WRITE_PROTECT)
    }

    fn delete(&self, _path: &str) -> Result<(), u32> {
        Err(err::WRITE_PROTECT)
    }

    fn mkdir(&self, _path: &str) -> Result<(), u32> {
        Err(err::WRITE_PROTECT)
    }

    fn rmdir(&self, _path: &str) -> Result<(), u32> {
        Err(err::WRITE_PROTECT)
    }

    fn rename(&self, _from: &str, _to: &str) -> Result<(), u32> {
        Err(err::WRITE_PROTECT)
    }

    fn set_info(&self, _path: &str, _info: &SetInfo) -> Result<(), u32> {
        Err(err::WRITE_PROTECT)
    }

    fn set_label(&self, _label: &str) -> Result<(), u32> {
        Err(err::WRITE_PROTECT)
    }

    fn volume(&self) -> Result<VolumeInfo, u32> {
        let v = self.inner.vol.lock();
        let i = v.info();
        Ok(VolumeInfo {
            serial: i.serial,
            label: v.label.chars().take(11).collect(),
            sectors_per_unit: i.block_size / 512,
            units: i.total_blocks.min(u32::MAX as u64) as u32,
            free_units: i.free_blocks.min(u32::MAX as u64) as u32,
            bytes_per_sector: 512,
        })
    }

    fn device(&self) -> Option<Arc<dyn BlockDev>> {
        Some(self.inner.vol.lock().dev.0.clone())
    }

    fn read_eas(&self, path: &str) -> Result<Vec<Ea>, u32> {
        let mut v = self.inner.vol.lock();
        let e = v.lookup(path).map_err(map)?;
        v.read_eas(&e).map(from_ext).map_err(map)
    }

    fn write_eas(&self, _path: &str, _eas: &[Ea]) -> Result<(), u32> {
        Err(err::WRITE_PROTECT)
    }
}

pub struct ExtFile {
    fs: Arc<Inner>,
    entry: ext4::Entry,
}

impl FsFile for ExtFile {
    fn read(&self, off: u64, buf: &mut [u8]) -> Result<usize, u32> {
        self.fs.vol.lock().read(&self.entry, off, buf).map_err(map)
    }

    fn write(&self, _off: u64, _data: &[u8]) -> Result<usize, u32> {
        Err(err::WRITE_PROTECT)
    }

    fn size(&self) -> u64 {
        self.entry.size
    }

    fn set_size(&self, _size: u64) -> Result<(), u32> {
        Err(err::WRITE_PROTECT)
    }

    fn info(&self) -> FileInfo {
        info_of(&self.entry)
    }

    fn read_eas(&self) -> Result<Vec<Ea>, u32> {
        self.fs.vol.lock().read_eas(&self.entry).map(from_ext).map_err(map)
    }

    fn write_eas(&self, _eas: &[Ea]) -> Result<(), u32> {
        Err(err::WRITE_PROTECT)
    }

    fn set_info(&self, _info: &SetInfo) -> Result<(), u32> {
        Err(err::WRITE_PROTECT)
    }
}
