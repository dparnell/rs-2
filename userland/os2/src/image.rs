//! CD and DVD images as drives (the kernel's fs/image.rs), for MOUNT and
//! the shell: DosFSAttach with the file system CDFS and the image file's
//! path as its data; detaching takes the drive away.

use alloc::vec::Vec;

use crate::dos::*;

/// The file is no image of a UDF or ISO 9660 disc.
pub const ERROR_NOT_DOS_DISK: u32 = 26;
pub const ERROR_ALREADY_ASSIGNED: u32 = 85;
/// Files on the drive are open, or programs run from it.
pub const ERROR_DRIVE_LOCKED: u32 = 108;

const FS_ATTACH: u32 = 0;
const FS_DETACH: u32 = 1;
const FSCTL_PATHNAME: u32 = 2;
const RS2_IMAGE_PATH: u32 = 0x9f02;

fn name(d: u8) -> [u8; 3] {
    [b'A' + d, b':', 0]
}

fn drive_map() -> u32 {
    let (mut cur, mut map) = (0u32, 0u32);
    unsafe { DosQueryCurrentDisk(&mut cur, &mut map) };
    map
}

/// The first free drive letter from C: on (2: C:).
pub fn free_drive() -> Option<u8> {
    let map = drive_map();
    (2..26u8).find(|d| map & 1 << d == 0)
}

/// Mount the image `path` as drive `d`.
pub fn mount_as(path: &[u8], d: u8) -> Result<(), u32> {
    let mut p = path.to_vec();
    p.push(0);
    match unsafe { DosFSAttach(name(d).as_ptr(), b"CDFS\0".as_ptr(), p.as_ptr(), p.len() as u32, FS_ATTACH) } {
        0 => Ok(()),
        rc => Err(rc),
    }
}

/// Mount the image `path` on the first free drive letter: which it is.
pub fn mount(path: &[u8]) -> Result<u8, u32> {
    loop {
        // ERROR_INVALID_DRIVE: no letter is left.
        let d = free_drive().ok_or(15u32)?;
        match mount_as(path, d) {
            Ok(()) => return Ok(d),
            // Someone else took the letter meanwhile.
            Err(ERROR_ALREADY_ASSIGNED) => {}
            Err(e) => return Err(e),
        }
    }
}

/// Take drive `d`, an image, away.
pub fn unmount(d: u8) -> Result<(), u32> {
    match unsafe { DosFSAttach(name(d).as_ptr(), b"CDFS\0".as_ptr(), core::ptr::null(), 0, FS_DETACH) } {
        0 => Ok(()),
        rc => Err(rc),
    }
}

/// The image file that is drive `d`.
pub fn path_of(d: u8) -> Option<Vec<u8>> {
    let mut buf = [0u8; 300];
    let mut n = 0u32;
    let rc = unsafe {
        DosFSCtl(buf.as_mut_ptr(), buf.len() as u32, &mut n, core::ptr::null_mut(), 0, core::ptr::null_mut(), RS2_IMAGE_PATH, name(d).as_ptr(), u32::MAX, FSCTL_PATHNAME)
    };
    (rc == 0).then(|| buf[..(n as usize).saturating_sub(1).min(buf.len())].to_vec())
}

/// The mounted images: drive and file.
pub fn mounted() -> Vec<(u8, Vec<u8>)> {
    let map = drive_map();
    (2..26u8).filter(|d| map & 1 << d != 0).filter_map(|d| Some((d, path_of(d)?))).collect()
}

/// The drive the image `path` (fully qualified) is mounted as.
pub fn drive_of(path: &[u8]) -> Option<u8> {
    mounted().into_iter().find(|m| m.1.eq_ignore_ascii_case(path)).map(|m| m.0)
}
