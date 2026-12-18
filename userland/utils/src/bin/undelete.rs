//! UNDELETE: bring back deleted files kept in the drive's DELDIR
//! directory. UNDELETE [drive:][path][filename] [/L | /S] [/A] [/F]
//!
//! With `SET DELDIR=d:\path,maxKB;...`, DosDelete moves a deleted file
//! into the drive's storage directory (named by the time it was deleted)
//! and records it at the front of `CONTROL.DEL` there: 277-byte records of
//! the original path without the drive, the name in the storage directory
//! and the size (see kernel/src/api/deldir.rs). UNDELETE works on that
//! file, as IBM's UNDELETE.COM does: for each record whose original path
//! matches the specification (the directory given, with /S also the ones
//! below it; the name may have wildcards) it shows the path, then, unless
//! /L, asks (not with /A) and moves the file back, creating its directory
//! again if needed, or with /F deletes it for good. Records of files
//! brought back or purged leave CONTROL.DEL.
//!
//! /LIST, /ALL and /FORCE are accepted for /L, /A and /F, as IBM's.
#![no_std]
#![no_main]
extern crate alloc;
use alloc::string::String;
use alloc::vec::Vec;
use os2::path::cstr;
use os2::*;
use utils::files::{base_name, exists, full_path, set_info, yes_no};
use utils::msgs::{err, say};
use utils::*;
os2::entry!(main);

const RECORD: usize = 0x115;
const NAME_AT: usize = 0x104;

fn env(name: &str) -> Option<String> {
    let c = cstr(name);
    let mut p: *const u8 = core::ptr::null();
    if unsafe { DosScanEnv(c.as_ptr(), &mut p) } != 0 || p.is_null() {
        return None;
    }
    let mut s = String::new();
    unsafe {
        while *p != 0 {
            s.push(*p as char);
            p = p.add(1);
        }
    }
    Some(s)
}

/// The storage directory DELDIR gives for drive letter `d` (an entry
/// without a size does not count, as for the kernel).
fn deldir(d: char) -> Option<String> {
    let v = env("DELDIR")?;
    for e in v.split(';') {
        let e = e.trim();
        let mut it = e.chars();
        if !it.next()?.eq_ignore_ascii_case(&d) || it.next() != Some(':') {
            continue;
        }
        let end = e.find([' ', ',']).unwrap_or(e.len());
        if !e[end..].chars().any(|c| c.is_ascii_digit()) {
            return None;
        }
        return Some(String::from(e[..end].trim_end_matches('\\')));
    }
    None
}

fn cstr_of(b: &[u8]) -> String {
    b.iter().take_while(|&&x| x != 0).map(|&x| x as char).collect()
}

/// `a` is `dir` or below it (both without a trailing separator).
fn under(a: &str, dir: &str) -> bool {
    let (a, dir) = (a.to_ascii_uppercase(), dir.to_ascii_uppercase());
    a == dir || (a.starts_with(&dir) && a.as_bytes().get(dir.len()) == Some(&b'\\'))
}

/// Split a full path into its directory (no trailing `\`, so the root is
/// `C:`) and its last component.
fn split_path(p: &str) -> (&str, &str) {
    match p.rfind('\\') {
        Some(i) => (&p[..i], &p[i + 1..]),
        None => ("", p),
    }
}

struct Opts {
    list: bool,
    sub: bool,
    all: bool,
    force: bool,
}

/// Move the kept file `kept` back to `orig`. Ok(false): the user left it
/// where it is.
fn restore(kept: &str, orig: &str) -> Result<bool, u32> {
    let (dir, _) = split_path(orig);
    if !dir.is_empty() && !dir.ends_with(':') && !exists(dir) && utils::files::make_dirs(dir) != 0 {
        err(3206, &[dir], "Directory %1 could not be created.\r\n");
        return Err(0);
    }
    let mut to = String::from(orig);
    let mut bad = false;
    loop {
        if !bad && !exists(&to) {
            let (a, b) = (cstr(kept), cstr(&to));
            match unsafe { DosMove(a.as_ptr(), b.as_ptr()) } {
                0 => return Ok(true),
                5 | 80 | 183 => {}
                3 | 15 | 123 | 206 => bad = true,
                rc => return Err(rc),
            }
        }
        let name = String::from(base_name(&to));
        let n = if bad { 3208 } else { 3207 };
        let fallback = if bad {
            "%1 cannot be used as a file name.\r\nEnter another file name, or press Enter to go on.\r\n"
        } else {
            "This directory already has a file called %1.\r\nEnter another file name, or press Enter to go on.\r\n"
        };
        let a = ask(&utils::msgs::text(n, &[&name], utils::msgs::Class::Info, fallback));
        if a.is_empty() {
            return Ok(false);
        }
        bad = false;
        to = if a.contains(['\\', ':']) { full_path(&a) } else { full_path(&utils::files::join(split_path(&to).0, &a)) };
        if !to.contains('\\') {
            bad = true;
        }
    }
}

fn main(s: &os2::Startup) -> u32 {
    let mut o = Opts { list: false, sub: false, all: false, force: false };
    let mut spec: Option<String> = None;
    for a in args(s) {
        match a.to_ascii_uppercase().as_str() {
            "/L" | "/LIST" => o.list = true,
            "/S" => o.sub = true,
            "/A" | "/ALL" => o.all = true,
            "/F" | "/FORCE" => o.force = true,
            "/?" => {
                say(3193, &[], "UNDELETE recovers files that were erased from a disk.\r\nSyntax:\r\n  UNDELETE [drive:][path][filename] [/L | /S] [/A] [/F]\r\n");
                return 0;
            }
            x if x.starts_with('/') || spec.is_some() => {
                err(3192, &[], "The path or a parameter is not valid.\r\n");
                return 1;
            }
            _ => spec = Some(a),
        }
    }
    let mut target = full_path(spec.as_deref().unwrap_or("*"));
    if !target.contains(":\\") {
        err(3192, &[], "The path or a parameter is not valid.\r\n");
        return 1;
    }
    // A directory (a drive's root too) stands for every file in it.
    if target.ends_with('\\') {
        target.push('*');
    } else if spec.is_some() && is_dir(&target) {
        target = utils::files::join(&target, "*");
    }
    let drive = target.chars().next().map_or('C', |c| c.to_ascii_uppercase());
    let Some(store) = deldir(drive) else {
        err(3194, &[], "The DELDIR environment variable has no valid entry for the\r\ngiven drive.\r\n");
        return 1;
    };
    if o.force {
        say(3204, &[&target], "Purging %1.\r\n");
    } else {
        say(3205, &[&target], "Recovering %1.\r\n");
    }
    out("\r\n");
    let (spec_dir, pattern) = split_path(&target);
    let (spec_dir, pattern) = (String::from(spec_dir), String::from(pattern));

    // CONTROL.DEL, held open (and so left alone by DosDelete) until done.
    let ctl = alloc::format!("{store}\\CONTROL.DEL");
    set_info(&ctl, 0, 0, 0);
    let c = cstr(&ctl);
    let (mut hf, mut act) = (0, 0);
    let rc = unsafe {
        DosOpen(c.as_ptr(), &mut hf, &mut act, 0, 0, OPEN_ACTION_OPEN_IF_EXISTS, OPEN_ACCESS_READWRITE | OPEN_SHARE_DENYREADWRITE, core::ptr::null_mut())
    };
    if rc != 0 {
        if exists(&ctl) {
            set_info(&ctl, FILE_HIDDEN | FILE_SYSTEM, 0, 0);
        }
        if matches!(rc, 2 | 3 | 110) {
            say(3195, &[], "There is nothing to undelete on this disk: the storage\r\ndirectory of the disk holds no erased files.\r\n");
        } else {
            say(3196, &[], "The control file could not be opened.\r\n");
        }
        return 1;
    }
    let data = read_all(hf);
    let close = |hf: u32| {
        unsafe { DosClose(hf) };
        set_info(&ctl, FILE_HIDDEN | FILE_SYSTEM, 0, 0);
    };
    if data.is_empty() {
        close(hf);
        say(3195, &[], "There is nothing to undelete on this disk: the storage\r\ndirectory of the disk holds no erased files.\r\n");
        return 1;
    }
    if data.len() % RECORD != 0 {
        close(hf);
        err(3197, &[], "The control file has an unsupported version.\r\n");
        return 1;
    }
    let mut keep: Vec<&[u8]> = Vec::new();
    let mut matched = false;
    let mut changed = false;
    let mut rc = 0;
    for rec in data.chunks(RECORD) {
        let orig = alloc::format!("{drive}:{}", cstr_of(&rec[..NAME_AT]));
        let kept = alloc::format!("{store}\\{}", cstr_of(&rec[NAME_AT..NAME_AT + 13]));
        let (odir, oname) = split_path(&orig);
        let dir_ok = if o.sub { under(odir, &spec_dir) } else { odir.eq_ignore_ascii_case(&spec_dir) };
        if !dir_ok || !utils::files::edit_name(oname, &pattern).eq_ignore_ascii_case(oname) {
            keep.push(rec);
            continue;
        }
        if !exists(&kept) {
            say(3202, &[], "The control file entry for an erased file could not be read.\r\nThe entry was skipped, and that file is left as it is.\r\n");
            keep.push(rec);
            continue;
        }
        matched = true;
        outln(&orig);
        if o.list {
            keep.push(rec);
            continue;
        }
        let go = o.all
            || if o.force {
                yes_no(3198, &[], "Purge this file for good (Y/N)? ")
            } else {
                yes_no(3199, &[], "Recover this file (Y/N)? ")
            };
        if !o.all {
            out("\r\n");
        }
        if !go {
            keep.push(rec);
            continue;
        }
        set_info(&kept, 0, 0, 0);
        let done = if o.force {
            let k = cstr(&kept);
            match unsafe { DosForceDelete(k.as_ptr()) } {
                0 => true,
                _ => {
                    err(3201, &[&orig], "%1 could not be purged.\r\n");
                    rc = 1;
                    false
                }
            }
        } else {
            match restore(&kept, &orig) {
                Ok(b) => b,
                Err(e) => {
                    if e != 0 {
                        err(3200, &[&orig], "%1 could not be recovered.\r\n");
                    }
                    rc = 1;
                    false
                }
            }
        };
        if done {
            changed = true;
        } else {
            set_info(&kept, FILE_HIDDEN | FILE_SYSTEM, 0, 0);
            keep.push(rec);
        }
    }
    if changed {
        let mut new = Vec::with_capacity(keep.len() * RECORD);
        for r in &keep {
            new.extend_from_slice(r);
        }
        let mut pos = 0;
        unsafe {
            DosSetFilePtr(hf, 0, 0, &mut pos);
            DosSetFileSize(hf, new.len() as u32);
        }
        if let Err(e) = utils::files::write_all(hf, &new) {
            error(e);
            rc = 1;
        }
    }
    close(hf);
    if !matched {
        err(3203, &[], "No files match.\r\n");
        return 1;
    }
    rc
}
