//! The NTFS file system driver (on the shared `ntfs` crate), read-only.
//!
//! Long names in UTF-16, compared case-insensitively through the
//! volume's `$UpCase`; translated with code page 850 (`fs::unicode`).
//! DOS 8.3 names are not listed but open the file. `$EA` attributes are
//! the file's extended attributes. NT times are UTC; they are shown as
//! they are (rs2 keeps local time). Encrypted files cannot be opened
//! (ERROR_ACCESS_DENIED); every change is ERROR_WRITE_PROTECT.

use alloc::sync::Arc;
use alloc::vec::Vec;

use super::block::BlockDev;
use super::unicode::{from_uni, to_uni};
use super::{attr, Ea, FileInfo, FileSystem, FsFile, SetInfo, Stamp, VolumeInfo};
use crate::api::err;
use crate::sync::Mutex;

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
}

type Vol = ntfs::Volume<NtDev>;

pub struct NtfsFs {
    vol: Arc<Mutex<Vol>>,
}

fn map(e: ntfs::Error) -> u32 {
    use ntfs::Error as E;
    match e {
        E::Io | E::NotNtfs | E::Corrupt => err::NOT_READY,
        E::NotFound => err::FILE_NOT_FOUND,
        E::PathNotFound | E::NotADirectory => err::PATH_NOT_FOUND,
        E::IsADirectory | E::Encrypted | E::Unsupported => err::ACCESS_DENIED,
    }
}

/// NT time (100 ns since 1601) to a DOS date and time.
fn stamp(nt: u64) -> Stamp {
    let secs = (nt / 10_000_000).saturating_sub(11_644_473_600);
    let (date, time) = hpfs::time::to_dos(secs.min(u32::MAX as u64) as u32);
    Stamp { date, time }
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

/// Does the device hold an NTFS volume?
pub fn probe(dev: &Arc<dyn BlockDev>) -> bool {
    let mut b = alloc::vec![0u8; dev.sector_size().max(512)];
    dev.read(0, &mut b).is_ok() && &b[3..11] == b"NTFS    "
}

impl NtfsFs {
    pub fn mount(dev: Arc<dyn BlockDev>) -> Result<Arc<dyn FileSystem>, u32> {
        let vol = ntfs::Volume::mount(NtDev(dev)).map_err(map)?;
        Ok(Arc::new(NtfsFs { vol: Arc::new(Mutex::new(vol)) }))
    }

    fn lookup(&self, path: &str) -> Result<ntfs::Entry, u32> {
        let p = to_uni(path)?;
        self.vol.lock().lookup(&p).map_err(map)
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

impl FileSystem for NtfsFs {
    fn name(&self) -> &'static str {
        "NTFS"
    }

    fn max_component(&self) -> usize {
        255
    }

    fn stat(&self, path: &str) -> Result<FileInfo, u32> {
        let p = to_uni(path)?;
        let mut v = self.vol.lock();
        let e = v.lookup(&p).map_err(map)?;
        let mut i = info_of(&e, cs(&mut v));
        if p.is_empty() {
            i.attr = attr::DIRECTORY;
        }
        Ok(i)
    }

    fn list(&self, dir: &str) -> Result<Vec<FileInfo>, u32> {
        let p = to_uni(dir)?;
        let mut v = self.vol.lock();
        let e = v.lookup(&p).map_err(map)?;
        if !e.is_dir() {
            return Err(err::PATH_NOT_FOUND);
        }
        let c = cs(&mut v);
        Ok(v.read_dir(&e).map_err(map)?.iter().map(|e| info_of(e, c)).collect())
    }

    fn open(&self, path: &str) -> Result<Arc<dyn FsFile>, u32> {
        let p = to_uni(path)?;
        let mut v = self.vol.lock();
        let e = v.lookup(&p).map_err(map)?;
        if e.is_dir() {
            return Err(err::ACCESS_DENIED);
        }
        let s = v.data(&e).map_err(map)?;
        Ok(Arc::new(NtfsFile { vol: self.vol.clone(), entry: e, stream: s }))
    }

    fn create(&self, _: &str, _: u32) -> Result<Arc<dyn FsFile>, u32> {
        Err(err::WRITE_PROTECT)
    }

    fn delete(&self, _: &str) -> Result<(), u32> {
        Err(err::WRITE_PROTECT)
    }

    fn mkdir(&self, _: &str) -> Result<(), u32> {
        Err(err::WRITE_PROTECT)
    }

    fn rmdir(&self, _: &str) -> Result<(), u32> {
        Err(err::WRITE_PROTECT)
    }

    fn rename(&self, _: &str, _: &str) -> Result<(), u32> {
        Err(err::WRITE_PROTECT)
    }

    fn set_info(&self, _: &str, _: &SetInfo) -> Result<(), u32> {
        Err(err::WRITE_PROTECT)
    }

    fn volume(&self) -> Result<VolumeInfo, u32> {
        let mut v = self.vol.lock();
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

    fn set_label(&self, _: &str) -> Result<(), u32> {
        Err(err::WRITE_PROTECT)
    }

    fn device(&self) -> Option<Arc<dyn BlockDev>> {
        Some(self.vol.lock().dev.0.clone())
    }

    fn read_eas(&self, path: &str) -> Result<Vec<Ea>, u32> {
        let e = self.lookup(path)?;
        eas(&mut self.vol.lock(), &e)
    }

    fn write_eas(&self, _: &str, _: &[Ea]) -> Result<(), u32> {
        Err(err::WRITE_PROTECT)
    }
}

pub struct NtfsFile {
    vol: Arc<Mutex<Vol>>,
    entry: ntfs::Entry,
    stream: ntfs::Stream,
}

impl FsFile for NtfsFile {
    fn read(&self, off: u64, buf: &mut [u8]) -> Result<usize, u32> {
        self.vol.lock().read_stream(&self.stream, off, buf).map_err(map)
    }

    fn write(&self, _: u64, _: &[u8]) -> Result<usize, u32> {
        Err(err::WRITE_PROTECT)
    }

    fn size(&self) -> u64 {
        self.stream.size
    }

    fn set_size(&self, _: u64) -> Result<(), u32> {
        Err(err::WRITE_PROTECT)
    }

    fn info(&self) -> FileInfo {
        let c = cs(&mut self.vol.lock());
        info_of(&self.entry, c)
    }

    fn set_info(&self, _: &SetInfo) -> Result<(), u32> {
        Err(err::WRITE_PROTECT)
    }

    fn read_eas(&self) -> Result<Vec<Ea>, u32> {
        eas(&mut self.vol.lock(), &self.entry)
    }

    fn write_eas(&self, _: &[Ea]) -> Result<(), u32> {
        Err(err::WRITE_PROTECT)
    }
}
