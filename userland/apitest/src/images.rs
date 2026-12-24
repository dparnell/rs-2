//! Disc images as drives (DosFSAttach): a small ISO 9660 image made here,
//! mounted, read, refused while in use, and unmounted.

use alloc::vec;
use alloc::vec::Vec;
use core::ptr::null_mut;

use os2::image;
use os2::*;

use crate::check;

const FILE: &[u8] = b"APITEST.ISO\0";
const TEXT: &[u8] = b"Hello from the image\r\n";

fn both16(b: &mut [u8], v: u16) {
    b[..2].copy_from_slice(&v.to_le_bytes());
    b[2..4].copy_from_slice(&v.to_be_bytes());
}

fn both32(b: &mut [u8], v: u32) {
    b[..4].copy_from_slice(&v.to_le_bytes());
    b[4..8].copy_from_slice(&v.to_be_bytes());
}

/// A directory record.
fn record(lba: u32, size: u32, dir: bool, name: &[u8]) -> Vec<u8> {
    let mut r = vec![0u8; (33 + name.len()).next_multiple_of(2)];
    r[0] = r.len() as u8;
    both32(&mut r[2..], lba);
    both32(&mut r[10..], size);
    r[18..24].copy_from_slice(&[126, 12, 24, 12, 0, 0]);
    r[25] = if dir { 2 } else { 0 };
    both16(&mut r[28..], 1);
    r[32] = name.len() as u8;
    r[33..33 + name.len()].copy_from_slice(name);
    r
}

/// Descriptors at 16 and 17, the root directory at 18, HELLO.TXT at 19.
fn iso() -> Vec<u8> {
    let mut d = vec![0u8; 20 * 2048];
    {
        let v = &mut d[16 * 2048..17 * 2048];
        v[..7].copy_from_slice(b"\x01CD001\x01");
        v[40..72].fill(b' ');
        v[40..47].copy_from_slice(b"APITEST");
        both32(&mut v[80..], 20);
        both16(&mut v[120..], 1);
        both16(&mut v[124..], 1);
        both16(&mut v[128..], 2048);
        v[156..190].copy_from_slice(&record(18, 2048, true, &[0]));
    }
    d[17 * 2048..17 * 2048 + 7].copy_from_slice(b"\xffCD001\x01");
    let root = [record(18, 2048, true, &[0]), record(18, 2048, true, &[1]), record(19, TEXT.len() as u32, false, b"HELLO.TXT;1")].concat();
    d[18 * 2048..18 * 2048 + root.len()].copy_from_slice(&root);
    d[19 * 2048..19 * 2048 + TEXT.len()].copy_from_slice(TEXT);
    d
}

/// Write FILE.
fn save(data: &[u8]) -> u32 {
    let (mut hf, mut act, mut n) = (0, 0, 0);
    unsafe {
        // Create or replace; write only, deny all.
        let rc = DosOpen(FILE.as_ptr(), &mut hf, &mut act, 0, 0, 0x12, 0x11, null_mut());
        if rc != 0 {
            return rc;
        }
        let rc = DosWrite(hf, data.as_ptr(), data.len() as u32, &mut n);
        DosClose(hf);
        rc
    }
}

fn open(name: &[u8], mode: u32) -> Result<u32, u32> {
    let (mut hf, mut act) = (0, 0);
    match unsafe { DosOpen(name.as_ptr(), &mut hf, &mut act, 0, 0, 1, mode, null_mut()) } {
        0 => Ok(hf),
        rc => Err(rc),
    }
}

pub fn run() {
    let mut full = [0u8; 300];
    unsafe { DosQueryPathInfo(FILE.as_ptr(), 5, full.as_mut_ptr(), 300) };
    let path = &full[..full.iter().position(|&c| c == 0).unwrap_or(0)];

    save(&[0x55; 40000]);
    check("image: a file that is none is refused", image::mount(path) == Err(image::ERROR_NOT_DOS_DISK));
    check("image: a missing file", image::mount(b"C:\\NOSUCH.ISO") == Err(2));

    check("image: written", save(&iso()) == 0);
    let d = match image::mount(path) {
        Ok(d) => d,
        Err(e) => {
            println!("mounting the image: error {e}");
            check("image: mounted", false);
            return;
        }
    };
    check("image: mounted", true);
    check("image: its path", image::path_of(d).is_some_and(|p| p.eq_ignore_ascii_case(path)) && image::drive_of(path) == Some(d));
    check("image: C: is none", image::path_of(2).is_none() && image::unmount(2) == Err(15));
    check("image: the letter is taken", image::mount_as(path, d) == Err(image::ERROR_ALREADY_ASSIGNED));

    let l = b'A' + d;
    let hello = [&[l][..], b":\\hello.txt\0"].concat();
    match open(&hello, 0x40) {
        Ok(hf) => {
            let (mut b, mut n) = ([0u8; 64], 0);
            unsafe { DosRead(hf, b.as_mut_ptr(), 64, &mut n) };
            check("image: a file on it", &b[..n as usize] == TEXT);
            check("image: not unmounted while a file is open", image::unmount(d) == Err(image::ERROR_DRIVE_LOCKED));
            unsafe { DosClose(hf) };
        }
        Err(e) => {
            println!("opening HELLO.TXT: error {e}");
            check("image: a file on it", false);
        }
    }
    check("image: read-only", unsafe { DosDelete(hello.as_ptr()) } == 19);
    // The image cannot be changed under the drive.
    check("image: the image file is kept", unsafe { DosDelete(FILE.as_ptr()) } != 0 && open(FILE, 0x42) == Err(32));

    // CD-ROM IOCtls: the size, then DSK_REDETERMINEMEDIA (the volume
    // stays), then eject, which unmounts.
    let root = [l, b':', b'\\', 0];
    let there = || {
        let mut b = [0u8; 24];
        unsafe { DosQueryPathInfo(root.as_ptr(), 1, b.as_mut_ptr(), 24) == 0 }
    };
    let dev = [l, b':', 0];
    match open(&dev, 0x8000 | 0x2000 | 0x40) {
        Ok(hf) => unsafe {
            let (mut size, mut pl, mut dl) = (0u32, 0u32, 0u32);
            let mut sig = *b"CD01";
            let rc = DosDevIOCtl(hf, 0x80, 0x78, sig.as_mut_ptr(), 4, &mut pl, (&raw mut size).cast(), 4, &mut dl);
            check("image: volume size", rc == 0 && size == 20);
            let mut cmd = 0u8;
            let rc = DosDevIOCtl(hf, 8, 2, &mut cmd, 1, &mut pl, null_mut(), 0, &mut dl);
            check("image: redetermine media", rc == 0 && there());
            let rc = DosDevIOCtl(hf, 0x80, 0x44, sig.as_mut_ptr(), 4, &mut pl, null_mut(), 0, &mut dl);
            DosClose(hf);
            check("image: ejecting unmounts", rc == 0 && !there() && image::path_of(d).is_none());
        },
        Err(e) => {
            println!("opening the drive: error {e}");
            check("image: volume size", false);
        }
    }
    check("image: mounted again", image::mount_as(path, d) == Ok(()));
    check("image: unmounted", image::unmount(d) == Ok(()) && !there());
    check("image: the file is free again", unsafe { DosDelete(FILE.as_ptr()) } == 0);
}
