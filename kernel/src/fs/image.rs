//! CD and DVD images as drives: an .ISO file attached to a free drive
//! letter (DosFSAttach with the file system CDFS, as MOUNT.EXE and the
//! shell do) and mounted as the disc it is an image of, UDF or ISO 9660.
//!
//! The image stays open, denying writes, while it is mounted, so it can
//! be neither changed nor deleted under the drive. Ejecting the drive (the
//! CD-ROM category's IOCtl) or DosFSAttach's detach takes it away again;
//! both are refused while files on it are open or programs run from it.

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::block::BlockDev;
use super::{mode, FullPath, OpenFile};
use crate::api::err;
use crate::sync::SpinLock;

const SECTOR: usize = 2048;

/// ERROR_NOT_DOS_DISK: the file is no image of a disc rs2 can read.
const NOT_DOS_DISK: u32 = 26;
/// ERROR_ALREADY_ASSIGNED.
const ALREADY_ASSIGNED: u32 = 85;

/// The drives that are images.
static IMAGES: SpinLock<Vec<(u8, Arc<ImageDev>)>> = SpinLock::new(Vec::new());

/// The disc in an image file.
struct ImageDev {
    file: Arc<OpenFile>,
    sectors: u64,
}

impl BlockDev for ImageDev {
    fn sector_size(&self) -> usize {
        SECTOR
    }
    fn sector_count(&self) -> u64 {
        self.sectors
    }
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<(), u32> {
        let end = lba.checked_add(buf.len().div_ceil(SECTOR) as u64);
        if end.is_none_or(|e| e > self.sectors) {
            return Err(err::INVALID_PARAMETER);
        }
        let mut at = 0;
        while at < buf.len() {
            match self.file.file.read(lba * SECTOR as u64 + at as u64, &mut buf[at..])? {
                0 => return Err(err::NOT_READY),
                n => at += n,
            }
        }
        Ok(())
    }
    fn write(&self, _lba: u64, _buf: &[u8]) -> Result<(), u32> {
        Err(err::WRITE_PROTECT)
    }
    /// The few commands that make sense for a disc that is always there
    /// and has one data track.
    fn packet(&self, cdb: &[u8], buf: &mut [u8]) -> Result<usize, u32> {
        match cdb[0] {
            // TEST UNIT READY, PREVENT ALLOW MEDIUM REMOVAL, SEEK.
            0x00 | 0x1e | 0x2b => Ok(0),
            // READ TOC, format 0: track 1 (data) and the lead-out.
            0x43 if cdb[2] & 0xf == 0 && cdb[9] >> 6 == 0 => {
                let mut v = alloc::vec![0, 18, 1, 1, 0, 0x14, 1, 0, 0, 0, 0, 0, 0, 0x14, 0xaa, 0];
                v.extend_from_slice(&(self.sectors.min(u32::MAX as u64) as u32).to_be_bytes());
                let n = v.len().min(buf.len());
                buf[..n].copy_from_slice(&v[..n]);
                Ok(n)
            }
            _ => Err(err::NOT_SUPPORTED),
        }
    }
}

/// Mount the image `path` as drive `d` (2: C:).
pub fn attach(d: u8, path: FullPath) -> Result<(), u32> {
    if !(2..26).contains(&d) {
        return Err(err::INVALID_DRIVE);
    }
    // Before the file is looked at: a caller looking for a free letter
    // tries again.
    if super::drive_map() & 1 << d != 0 {
        return Err(ALREADY_ASSIGNED);
    }
    let omode = mode::READONLY | mode::DENYWRITE;
    let fs = super::fs_of(&path)?;
    if fs.stat(&path.rel())?.is_dir() {
        return Err(err::ACCESS_DENIED);
    }
    let file = fs.open_mode(&path.rel(), omode)?;
    let sectors = file.size() / SECTOR as u64;
    let file = OpenFile::new(path, file, omode)?;
    let dev = Arc::new(ImageDev { file, sectors });
    let disc = super::cdrom::mount_disc(dev.clone()).map_err(|_| NOT_DOS_DISK)?;
    let _m = super::MOUNTING.lock();
    if super::drive_map() & 1 << d != 0 {
        return Err(ALREADY_ASSIGNED);
    }
    super::mount(d, disc);
    IMAGES.lock().push((d, dev));
    Ok(())
}

/// Whether drive `d` is an image.
pub fn is_image(d: u8) -> bool {
    IMAGES.lock().iter().any(|i| i.0 == d)
}

/// The image file drive `d` is.
pub fn path_of(d: u8) -> Option<String> {
    IMAGES.lock().iter().find(|i| i.0 == d).map(|i| i.1.file.path.display())
}

/// Take the image that is drive `d` away: ERROR_DRIVE_LOCKED while it is
/// in use, ERROR_INVALID_DRIVE if the drive is none.
pub fn detach(d: u8) -> Result<(), u32> {
    let _m = super::MOUNTING.lock();
    if !is_image(d) {
        return Err(err::INVALID_DRIVE);
    }
    if crate::loader::drive_in_use(d) {
        return Err(err::DRIVE_LOCKED);
    }
    // Fails while files are open, and keeps others from opening any.
    super::lock_drive(d)?;
    super::unmount(d);
    super::unlock_drive(d);
    let gone = {
        let mut l = IMAGES.lock();
        l.iter().position(|i| i.0 == d).map(|i| l.remove(i))
    };
    // Closes the image file, outside the lock.
    drop(gone);
    Ok(())
}
