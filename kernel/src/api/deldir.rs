//! Deleted-file tracking (DELDIR), as OS/2's DosDelete does it.
//!
//! With `SET DELDIR=C:\DELETE,512;D:\DELETE,512` in the environment of
//! the program that deletes a file, DosDelete does not free the file: it
//! moves it into that drive's storage directory under a name made from
//! the time (`DDHHMMSS.hh`, a letter added when the name is taken), makes
//! it hidden and system, and puts a record about it at the front of the
//! directory's `CONTROL.DEL`. When the files kept there come to more than
//! the size given (in KB), the oldest are purged until they fit again.
//! UNDELETE reads CONTROL.DEL to list, restore or purge the files.
//! DosForceDelete always frees the file.
//!
//! This is OS/2's own scheme (OS2KRNL's W_DOSDELETE, _GetEnvVars,
//! _StoreFile, _CreateDeleteRecord, _MakeRoom and _EraseOverflow): it
//! sits above the file systems, so FAT, HPFS, JFS and the others all keep
//! deleted files the same way. Files that are read-only, hidden or system,
//! files on remote drives and UNC names are deleted at once, as there.
//!
//! CONTROL.DEL is an array of 277-byte records, newest first:
//!   0x000  the file's path without the drive (`\DIR\FILE.TXT`), NUL-ended
//!   0x104  its name in the storage directory, NUL-ended (13 bytes)
//!   0x111  its allocated size (u32), counted against the limit

use alloc::string::String;
use alloc::vec::Vec;

use super::Ctx;
use crate::fs::{self, attr, path::FullPath, FileSystem, SetInfo};

/// Size of a CONTROL.DEL record.
pub const RECORD: usize = 0x115;
const NAME_AT: usize = 0x104;
const SIZE_AT: usize = 0x111;

/// One deleter at a time: the moves and CONTROL.DEL updates of two
/// deletes must not interleave (OS/2 takes a semaphore for this).
static LOCK: crate::sync::Mutex<()> = crate::sync::Mutex::new(());

/// The storage directory and size limit (bytes) that a DELDIR value gives
/// for `drive` (0 = A:), if any. As OS/2, an entry without a size does not
/// count.
pub fn entry_for(value: &str, drive: u8) -> Option<(String, u64)> {
    let letter = (b'A' + drive) as char;
    for e in value.split(';') {
        let e = e.trim();
        let mut it = e.chars();
        let (d, colon) = (it.next()?, it.next());
        if !d.eq_ignore_ascii_case(&letter) || colon != Some(':') {
            continue;
        }
        let end = e.find([' ', ',']).unwrap_or(e.len());
        let dir = e[..end].trim_end_matches('\\');
        let rest = &e[end..];
        let digits: String = rest.chars().skip_while(|c| !c.is_ascii_digit()).take_while(|c| c.is_ascii_digit()).collect();
        let kb: u64 = digits.parse().ok()?;
        if dir.len() < 2 {
            return None;
        }
        return Some((String::from(dir), kb * 1024));
    }
    None
}

/// Try to keep the file `p` (on file system `f`) in its drive's storage
/// directory instead of freeing it. Returns None when DELDIR does not
/// apply or the file could not be stored: the caller then deletes it.
pub fn keep(c: &Ctx, f: &dyn FileSystem, p: &FullPath) -> Option<Result<(), u32>> {
    if p.is_unc() || f.remote_name().is_some() {
        return None;
    }
    let value = env_var(c, "DELDIR")?;
    let (dir, max) = entry_for(&value, p.drive)?;
    let dir = super::file::resolve(c, &dir).ok()?;
    if dir.drive != p.drive || dir.parts.is_empty() {
        return None;
    }
    let info = f.stat(&p.rel()).ok()?;
    if info.attr & (attr::READONLY | attr::HIDDEN | attr::SYSTEM | 0x08 | attr::DIRECTORY) != 0 {
        return None;
    }
    // A file in the storage directory itself (CONTROL.DEL, a kept file
    // made visible again) is not stored a second time.
    if p.parent().rel().eq_ignore_ascii_case(&dir.rel()) {
        return None;
    }
    let _g = LOCK.lock();
    make_dirs(f, &dir).ok()?;
    let stored = store(f, p, &dir)?;
    let mut rec = [0u8; RECORD];
    let orig = super::os2_bytes(&alloc::format!("\\{}", p.rel()));
    let n = orig.len().min(NAME_AT - 1);
    rec[..n].copy_from_slice(&orig[..n]);
    let name = super::os2_bytes(&stored);
    rec[NAME_AT..NAME_AT + name.len()].copy_from_slice(&name);
    let size = info.alloc.max(info.size).min(u32::MAX as u64) as u32;
    rec[SIZE_AT..SIZE_AT + 4].copy_from_slice(&size.to_le_bytes());
    let kept = alloc::format!("{}\\{}", dir.rel(), stored);
    if add_record(f, &dir, &rec, max).is_err() {
        // Without its record the file could never be found again.
        return Some(f.delete(&kept));
    }
    let _ = f.set_info(&kept, &SetInfo { attr: Some(attr::HIDDEN | attr::SYSTEM), ..Default::default() });
    Some(Ok(()))
}

/// A variable of the caller's environment, read where its PIB points
/// (CMD moves its environment there when SET makes it grow), as OS/2
/// reads the environment of the program that deletes.
fn env_var(c: &Ctx, name: &str) -> Option<String> {
    let pib = c.process.info + crate::task::process::info::PIB;
    let mut a = c.read_u32(pib.wrapping_add(16)).filter(|&a| a != 0).unwrap_or(c.process.env);
    for _ in 0..4096 {
        let s = c.read_str(a, 4096)?;
        if s.is_empty() {
            return None;
        }
        if let Some((k, v)) = s.split_once('=') {
            if k.eq_ignore_ascii_case(name) {
                return Some(String::from(v));
            }
        }
        a = a.wrapping_add(s.chars().count() as u32 + 1);
    }
    None
}

/// Create the storage directory and the directories above it.
fn make_dirs(f: &dyn FileSystem, dir: &FullPath) -> Result<(), u32> {
    let mut rel = String::new();
    for part in &dir.parts {
        if !rel.is_empty() {
            rel.push('\\');
        }
        rel.push_str(part);
        match f.stat(&rel) {
            Ok(i) if i.is_dir() => {}
            Ok(_) => return Err(super::err::ACCESS_DENIED),
            Err(_) => f.mkdir(&rel)?,
        }
    }
    Ok(())
}

/// Move the file into the storage directory; returns its name there.
fn store(f: &dyn FileSystem, p: &FullPath, dir: &FullPath) -> Option<String> {
    let (t, hs) = crate::rtc::now_hundredths();
    let base = alloc::format!("{:02}{:02}{:02}{:02}.{:02}", t.day, t.hour, t.minute, t.second, hs);
    for k in 0..=26u8 {
        let name = if k == 0 { base.clone() } else { alloc::format!("{base}{}", (b'A' + k - 1) as char) };
        let to = alloc::format!("{}\\{}", dir.rel(), name);
        if f.stat(&to).is_ok() {
            continue;
        }
        return match f.rename(&p.rel(), &to) {
            Ok(()) => Some(name),
            Err(_) => None,
        };
    }
    None
}

/// Put `rec` at the front of the directory's CONTROL.DEL, first purging
/// the oldest kept files while all of them (and the control file) would
/// come to more than `max` bytes.
fn add_record(f: &dyn FileSystem, dir: &FullPath, rec: &[u8; RECORD], max: u64) -> Result<(), u32> {
    let ctl = alloc::format!("{}\\CONTROL.DEL", dir.rel());
    let mut cp = dir.clone();
    cp.parts.push(String::from("CONTROL.DEL"));
    if fs::is_open(&cp) {
        // UNDELETE is working on it.
        return Err(super::err::SHARING_VIOLATION);
    }
    let file = match f.open(&ctl) {
        Ok(h) => h,
        Err(_) => f.create(&ctl, attr::HIDDEN | attr::SYSTEM)?,
    };
    let len = file.size() as usize;
    let mut old = alloc::vec![0u8; len - len % RECORD];
    let mut got = 0;
    while got < old.len() {
        match file.read(got as u64, &mut old[got..])? {
            0 => break,
            n => got += n,
        }
    }
    old.truncate(got - got % RECORD);
    let size_of = |r: &[u8]| u32::from_le_bytes([r[SIZE_AT], r[SIZE_AT + 1], r[SIZE_AT + 2], r[SIZE_AT + 3]]) as u64;
    let new_size = size_of(rec);
    if !old.is_empty() {
        let mut total = old.len() as u64 + RECORD as u64 + new_size;
        for r in old.chunks(RECORD) {
            total += size_of(r);
        }
        // Purge from the end (the oldest) until the rest fits.
        while total > max && !old.is_empty() {
            let r = old.split_off(old.len() - RECORD);
            let name = cstr(&r[NAME_AT..SIZE_AT]);
            let kept = alloc::format!("{}\\{}", dir.rel(), name);
            match f.delete(&kept) {
                Ok(()) | Err(super::err::FILE_NOT_FOUND) => {}
                Err(_) => {
                    // A kept file that cannot go (read-only again?):
                    // keep its record too and stop, as OS/2 does.
                    old.extend_from_slice(&r);
                    break;
                }
            }
            total -= size_of(&r) + RECORD as u64;
        }
    }
    let mut data = Vec::with_capacity(RECORD + old.len());
    data.extend_from_slice(rec);
    data.extend_from_slice(&old);
    file.set_size(data.len() as u64)?;
    let mut put = 0;
    while put < data.len() {
        match file.write(put as u64, &data[put..])? {
            0 => return Err(super::err::DISK_FULL),
            n => put += n,
        }
    }
    file.flush()?;
    drop(file);
    let _ = f.set_info(&ctl, &SetInfo { attr: Some(attr::HIDDEN | attr::SYSTEM), ..Default::default() });
    Ok(())
}

/// A NUL-ended OS/2 string from record bytes (one char per byte).
fn cstr(b: &[u8]) -> String {
    b.iter().take_while(|&&x| x != 0).map(|&x| x as char).collect()
}
