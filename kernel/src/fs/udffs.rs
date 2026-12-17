//! UDF volumes (DVDs), read only, on the shared `udf` crate.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::block::BlockDev;
use super::{attr, FileInfo, FileSystem, FsFile, SetInfo, Stamp, VolumeInfo};
use crate::api::err;

/// Adapter so the shared crate can read kernel block devices.
struct UdfDev(Arc<dyn BlockDev>);

impl udf::BlockDevice for UdfDev {
    fn sector_count(&self) -> u64 {
        self.0.sector_count()
    }
    fn read(&self, lba: u64, buf: &mut [u8]) -> udf::Result<()> {
        self.0.read(lba, buf).map_err(|_| udf::Error::Io)
    }
}

pub struct UdfFs(Arc<udf::Volume<UdfDev>>);

struct UdfFile {
    vol: Arc<udf::Volume<UdfDev>>,
    entry: udf::Entry,
}

fn map(e: udf::Error) -> u32 {
    match e {
        udf::Error::NotFound => err::FILE_NOT_FOUND,
        udf::Error::PathNotFound => err::PATH_NOT_FOUND,
        _ => err::NOT_READY,
    }
}

fn stamp(t: udf::Time) -> Stamp {
    let f = fat::Timestamp::new(t.year.max(1980), t.month, t.day, t.hour, t.minute, t.second);
    Stamp { date: f.date, time: f.time }
}

fn info(e: &udf::Entry) -> FileInfo {
    let mut a = attr::READONLY;
    if e.dir {
        a |= attr::DIRECTORY;
    }
    if e.hidden {
        a |= attr::HIDDEN;
    }
    let size = if e.dir { 0 } else { e.size };
    FileInfo {
        name: e.name.clone(),
        attr: a,
        size,
        alloc: size.next_multiple_of(udf::BLOCK as u64),
        created: stamp(e.created),
        accessed: stamp(e.accessed),
        modified: stamp(e.modified),
        ea_size: 0,
    }
}

impl UdfFs {
    pub fn mount(dev: Arc<dyn BlockDev>) -> Result<Arc<dyn FileSystem>, u32> {
        if dev.sector_size() != udf::BLOCK {
            return Err(err::INVALID_PARAMETER);
        }
        match udf::Volume::mount(UdfDev(dev)) {
            Ok(v) => Ok(Arc::new(UdfFs(Arc::new(v)))),
            Err(udf::Error::NotUdf) => Err(err::INVALID_PARAMETER),
            Err(e) => {
                crate::println!("udf: volume not mounted: {e:?}");
                Err(map(e))
            }
        }
    }
}

impl FileSystem for UdfFs {
    fn name(&self) -> &'static str {
        "UDF"
    }
    fn device(&self) -> Option<Arc<dyn BlockDev>> {
        Some(self.0.dev.0.clone())
    }
    fn stat(&self, path: &str) -> Result<FileInfo, u32> {
        self.0.lookup(path).map(|e| info(&e)).map_err(map)
    }
    fn list(&self, dir: &str) -> Result<Vec<FileInfo>, u32> {
        let d = self.0.lookup(dir).map_err(map)?;
        if !d.dir {
            return Err(err::PATH_NOT_FOUND);
        }
        Ok(self.0.read_dir(&d).map_err(map)?.iter().map(info).collect())
    }
    fn open(&self, path: &str) -> Result<Arc<dyn FsFile>, u32> {
        let entry = self.0.lookup(path).map_err(map)?;
        if entry.dir {
            return Err(err::ACCESS_DENIED);
        }
        Ok(Arc::new(UdfFile { vol: self.0.clone(), entry }))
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
        Ok(VolumeInfo {
            serial: self.0.serial,
            label: self.0.label.chars().take(32).collect::<String>(),
            sectors_per_unit: 1,
            units: self.0.blocks,
            free_units: 0,
            bytes_per_sector: udf::BLOCK as u32,
        })
    }
}

impl FsFile for UdfFile {
    fn read(&self, off: u64, buf: &mut [u8]) -> Result<usize, u32> {
        self.vol.read(&self.entry, off, buf).map_err(map)
    }
    fn write(&self, _: u64, _: &[u8]) -> Result<usize, u32> {
        Err(err::WRITE_PROTECT)
    }
    fn size(&self) -> u64 {
        self.entry.size
    }
    fn set_size(&self, _: u64) -> Result<(), u32> {
        Err(err::WRITE_PROTECT)
    }
    fn info(&self) -> FileInfo {
        info(&self.entry)
    }
    fn set_info(&self, _: &SetInfo) -> Result<(), u32> {
        Err(err::WRITE_PROTECT)
    }
}
