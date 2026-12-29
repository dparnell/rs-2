//! W32CAB.DLL: CABINET.DLL and SETUPAPI's file queues (setupapi.rs) and
//! INF files (setupinf.rs) of
//! rs2's Win32 layer (docs/WIN32.md). FDI is the calls that take files
//! out of a cabinet (FDICreate, FDIIsCabinet, FDICopy, FDIDestroy), on
//! crates/cab. The caller's own functions do
//! the memory and the files (open, read, write, seek, close), as on
//! Windows; they and FDI's calls are cdecl. FCI (making cabinets) is
//! W32STUB's.
//!
//! InstallShield's setup.exe (Delphi 7's CD) loads CABINET.DLL and stops
//! without a word when it is missing.

#![no_std]
#![no_main]
#![allow(non_snake_case)]
#![allow(clippy::missing_safety_doc)]

extern crate alloc;
extern crate os2;

mod extract;
mod setupapi;
mod setupinf;
#[cfg(target_arch = "x86")]
mod thunks;

use alloc::boxed::Box;
use alloc::vec::Vec;
use cab::{Cabinet, Error, Source};

#[cfg(target_arch = "x86_64")]
include!(concat!(env!("OUT_DIR"), "/w64.rs"));

/// An offset in a structure: in the 32-bit and in the 64-bit one
/// (docs/WIN64.md).
const fn at(o32: usize, o64: usize) -> usize {
    if size_of::<usize>() == 8 { o64 } else { o32 }
}

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.start")]
pub extern "C" fn _start(_hmod: u32, _flag: u32) -> u32 {
    1
}

type Alloc = unsafe extern "C" fn(u32) -> *mut u8;
type Free = unsafe extern "C" fn(*mut u8);
type Open = unsafe extern "C" fn(*const u8, i32, i32) -> isize;
type Io = unsafe extern "C" fn(isize, *mut u8, u32) -> u32;
type Close = unsafe extern "C" fn(isize) -> i32;
type Seek = unsafe extern "C" fn(isize, i32, i32) -> i32;
type Notify = unsafe extern "C" fn(i32, *mut Notification) -> isize;

/// ERF: what went wrong (an FDIERROR), its C runtime error, and whether.
#[repr(C)]
pub struct Erf {
    oper: i32,
    kind: i32,
    error: i32,
}

/// FDICABINETINFO.
#[repr(C)]
pub struct CabinetInfo {
    size: i32,
    folders: u16,
    files: u16,
    set_id: u16,
    index: u16,
    reserve: i32,
    has_prev: i32,
    has_next: i32,
}

/// FDINOTIFICATION.
#[repr(C)]
pub struct Notification {
    cb: i32,
    psz1: *const u8,
    psz2: *const u8,
    psz3: *const u8,
    pv: *mut u8,
    hf: isize,
    date: u16,
    time: u16,
    attribs: u16,
    set_id: u16,
    index: u16,
    folder: u16,
    fdie: i32,
}

// FDIERROR
const CABINET_NOT_FOUND: i32 = 1;
const NOT_A_CABINET: i32 = 2;
const CORRUPT_CABINET: i32 = 4;
const BAD_COMPR_TYPE: i32 = 6;
const TARGET_FILE: i32 = 8;
const USER_ABORT: i32 = 11;

// FDINOTIFICATIONTYPE
const CABINET_INFO: i32 = 0;
const COPY_FILE: i32 = 2;
const CLOSE_FILE_INFO: i32 = 3;

/// An FDI context (HFDI): the caller's functions and its ERF.
pub struct Fdi {
    free: Free,
    open: Open,
    read: Io,
    write: Io,
    close: Close,
    seek: Seek,
    erf: *mut Erf,
}

impl Fdi {
    fn fail(&self, oper: i32) -> i32 {
        if !self.erf.is_null() {
            unsafe {
                (*self.erf).oper = oper;
                (*self.erf).kind = 0;
                (*self.erf).error = 1;
            }
        }
        0
    }
}

/// A cabinet read through the caller's seek and read.
struct Callbacks<'a> {
    fdi: &'a Fdi,
    hf: isize,
}

impl Source for Callbacks<'_> {
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> bool {
        if off > i32::MAX as u64 || unsafe { (self.fdi.seek)(self.hf, off as i32, 0) } != off as i32 {
            return false;
        }
        let mut got = 0;
        while got < buf.len() {
            let n = unsafe { (self.fdi.read)(self.hf, buf[got..].as_mut_ptr(), (buf.len() - got) as u32) };
            if n == 0 || n == u32::MAX {
                return false;
            }
            got += n as usize;
        }
        true
    }
}

fn fdierror<E>(e: &Error<E>) -> i32 {
    match e {
        Error::NotCabinet => NOT_A_CABINET,
        Error::Damaged => CORRUPT_CABINET,
        Error::Unsupported => BAD_COMPR_TYPE,
        Error::Sink(_) => TARGET_FILE,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FDICreate(alloc: Alloc, free: Free, open: Open, read: Io, write: Io, close: Close, seek: Seek, _cpu: i32, erf: *mut Erf) -> *mut Fdi {
    let _ = alloc;
    Box::into_raw(Box::new(Fdi { free, open, read, write, close, seek, erf }))
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn FDIDestroy(h: *mut Fdi) -> i32 {
    if h.is_null() {
        return 0;
    }
    drop(unsafe { Box::from_raw(h) });
    1
}

/// FDIIsCabinet: whether the open file is a cabinet, and what is in it.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FDIIsCabinet(h: *mut Fdi, hf: isize, info: *mut CabinetInfo) -> i32 {
    let Some(fdi) = (unsafe { h.as_ref() }) else { return 0 };
    let Ok(c) = Cabinet::open::<()>(&mut Callbacks { fdi, hf }) else { return 0 };
    if let Some(i) = unsafe { info.as_mut() } {
        *i = CabinetInfo {
            size: c.size as i32,
            folders: c.folders.len() as u16,
            files: c.files.len() as u16,
            set_id: c.set_id,
            index: c.index,
            reserve: 0,
            has_prev: 0,
            has_next: c.next_cabinet.is_some() as i32,
        };
    }
    1
}

fn z(b: &[u8]) -> Vec<u8> {
    let mut v = b.to_vec();
    v.push(0);
    v
}

pub(crate) unsafe fn cstr<'a>(p: *const u8) -> &'a [u8] {
    if p.is_null() {
        return &[];
    }
    let mut n = 0;
    while unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    unsafe { core::slice::from_raw_parts(p, n) }
}

fn blank() -> Notification {
    Notification {
        cb: 0,
        psz1: c"".as_ptr() as *const u8,
        psz2: c"".as_ptr() as *const u8,
        psz3: c"".as_ptr() as *const u8,
        pv: core::ptr::null_mut(),
        hf: 0,
        date: 0,
        time: 0,
        attribs: 0,
        set_id: 0,
        index: 0,
        folder: 0,
        fdie: 0,
    }
}

/// FDICopy: every file of the cabinet `path` + `name`, each offered to
/// `notify` (fdintCOPY_FILE: it opens the target and gives its handle,
/// 0 to skip the file, -1 to stop), written with the caller's write,
/// then handed back (fdintCLOSE_FILE_INFO) to close.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn FDICopy(h: *mut Fdi, name: *const u8, path: *const u8, _flags: i32, notify: Notify, _decrypt: usize, user: *mut u8) -> i32 {
    let Some(fdi) = (unsafe { h.as_ref() }) else { return 0 };
    let (name, dir) = unsafe { (cstr(name), cstr(path)) };
    let mut full = dir.to_vec();
    full.extend_from_slice(name);
    let fz = z(&full);
    // _O_BINARY | _O_RDONLY
    let hf = unsafe { (fdi.open)(fz.as_ptr(), 0x8000, 0) };
    if hf == -1 || hf == 0 {
        return fdi.fail(CABINET_NOT_FOUND);
    }
    let mut src = Callbacks { fdi, hf };
    let c = match Cabinet::open::<()>(&mut src) {
        Ok(c) => c,
        Err(e) => {
            unsafe { (fdi.close)(hf) };
            return fdi.fail(fdierror(&e));
        }
    };
    let next = z(c.next_cabinet.as_deref().unwrap_or(b""));
    let dirz = z(dir);
    let mut n = blank();
    n.psz1 = next.as_ptr();
    n.psz3 = dirz.as_ptr();
    n.pv = user;
    n.set_id = c.set_id;
    n.index = c.index;
    if unsafe { notify(CABINET_INFO, &mut n) } == -1 {
        unsafe { (fdi.close)(hf) };
        return fdi.fail(USER_ABORT);
    }
    // Each file's target handle: None until offered, Some(0) skipped.
    let mut targets: Vec<Option<isize>> = alloc::vec![None; c.files.len()];
    let names: Vec<Vec<u8>> = c.files.iter().map(|f| z(&f.name)).collect();
    let file_note = |i: usize| {
        let f = &c.files[i];
        let mut n = blank();
        n.psz1 = names[i].as_ptr();
        n.pv = user;
        n.cb = f.size as i32;
        n.date = f.date;
        n.time = f.time;
        // _A_NAME_IS_UTF (0x80) as the cabinet keeps it; _A_EXEC (0x40) too.
        n.attribs = f.attribs;
        n.folder = f.folder;
        n
    };
    let done = |i: usize, targets: &mut Vec<Option<isize>>| -> Result<(), i32> {
        if let Some(t) = targets[i].filter(|&t| t != 0) {
            let mut n = file_note(i);
            n.hf = t;
            // cb: run the file after extracting it (_A_EXEC).
            n.cb = (c.files[i].attribs & 0x40 != 0) as i32;
            targets[i] = Some(0);
            if unsafe { notify(CLOSE_FILE_INFO, &mut n) } == 0 {
                return Err(TARGET_FILE);
            }
        }
        Ok(())
    };
    let mut last: Option<usize> = None;
    let r = c.extract::<i32>(&mut src, &mut |i, data| {
        if last != Some(i) {
            if let Some(p) = last {
                done(p, &mut targets)?;
            }
            last = Some(i);
            if targets[i].is_none() {
                let mut n = file_note(i);
                let t = unsafe { notify(COPY_FILE, &mut n) };
                if t == -1 {
                    return Err(USER_ABORT);
                }
                targets[i] = Some(t);
            }
        }
        match targets[i] {
            Some(t) if t != 0 && !data.is_empty() => {
                if unsafe { (fdi.write)(t, data.as_ptr() as *mut u8, data.len() as u32) } != data.len() as u32 {
                    return Err(TARGET_FILE);
                }
                Ok(())
            }
            _ => Ok(()),
        }
    });
    let r = r.map_err(|e| match e {
        Error::Sink(code) => code,
        e => fdierror(&e),
    });
    let r = r.and_then(|_| match last {
        Some(p) => done(p, &mut targets),
        None => Ok(()),
    });
    unsafe { (fdi.close)(hf) };
    let _ = fdi.free;
    match r {
        Ok(()) => 1,
        Err(code) => fdi.fail(code),
    }
}
