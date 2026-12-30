//! File and directory APIs (16- and 32-bit).

use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use super::{err, Ctx};
use crate::fs::{self, attr, ea, mode, path, Device, Ea, FileInfo, FullPath, Handle, OpenFile, SetInfo, Stamp};

// ---- Handle table ----

pub const MAX_HANDLES: usize = 32768;

pub fn get(c: &Ctx, hf: u32) -> Option<Handle> {
    c.process.handles.lock().get(hf as usize).cloned().flatten()
}

/// Rs2DupFileHandle(pidFrom, hf, pidTo, phfNew), RS2API 737: a duplicate of
/// one process's handle in another (0: the caller), as DosDupHandle's within
/// one: Windows' DuplicateHandle, by which programs of several processes
/// hand files and pipes to each other. A child of the target does not
/// inherit it.
pub fn rs2_dup_file_handle(c: &mut Ctx) -> u32 {
    let (from, hf, to, pnew) = (c.arg(0), c.arg(1), c.arg(2), c.arg(3));
    let find = |pid: u32| if pid == 0 { Some(c.process.clone()) } else { crate::task::process::by_pid(pid) };
    let (Some(from), Some(to)) = (find(from), find(to)) else { return err::INVALID_PROCID };
    let Some(h) = from.handles.lock().get(hf as usize).cloned().flatten() else { return err::INVALID_HANDLE };
    match add_to(&to, h) {
        Ok(n) => {
            to.noinherit.lock().insert(n);
            c.write_u32(pnew, n);
            0
        }
        Err(e) => e,
    }
}

/// Put a handle in the lowest free slot.
pub fn add(c: &Ctx, h: Handle) -> Result<u32, u32> {
    add_to(&c.process, h)
}

fn add_to(p: &crate::task::process::Process, h: Handle) -> Result<u32, u32> {
    let mut hs = p.handles.lock();
    if let Some(i) = hs.iter().position(|s| s.is_none()) {
        hs[i] = Some(h);
        return Ok(i as u32);
    }
    if hs.len() >= MAX_HANDLES {
        return Err(err::TOO_MANY_OPEN_FILES);
    }
    hs.push(Some(h));
    Ok(hs.len() as u32 - 1)
}

/// Resolve a path for the calling process. An empty name is not a path
/// (OS/2 does not treat it as the current directory).
pub fn resolve(c: &Ctx, p: &str) -> Result<FullPath, u32> {
    if p.is_empty() {
        return Err(err::FILE_NOT_FOUND);
    }
    let cwd = c.process.cwd.lock();
    let p = path::canonical(p, cwd.0, &cwd.1)?;
    // The system keychain's directory is the kernel's alone.
    if crate::keychain::protected(&p) {
        return Err(err::ACCESS_DENIED);
    }
    Ok(p)
}

fn read_path(c: &Ctx, addr: u32) -> Result<String, u32> {
    let p = c.read_str(addr, path::MAX_PATH).ok_or(err::INVALID_ADDRESS);
    if c.trace {
        crate::trace!("    path {:?}", p);
    }
    p
}

/// Check that each component fits the file system's naming rules.
fn check_names(fs: &dyn fs::FileSystem, p: &FullPath) -> Result<(), u32> {
    let max = fs.max_component();
    for part in &p.parts {
        if part.chars().count() > max || (max == 12 && !fat::valid_83(part)) {
            return Err(err::FILENAME_EXCED_RANGE);
        }
    }
    Ok(())
}

// ---- Read / write ----

/// Write `len` bytes at user address `buf` (above 4 GB only from 64-bit
/// callers, `Ctx::uptr`) to handle `hf`.
/// A file read or write larger than this goes in pieces of it: the kernel
/// holds what it moves, and a program may move a hundred megabytes at a
/// time (Oracle's JDK setup writes each of its cabinets in one WriteFile).
const IO_PIECE: u32 = 1 << 20;

/// `len` bytes moved by `io(offset, n)` a piece at a time, until all are,
/// one fails or one moves less (the end of the file, a lock, a full disk):
/// the first error and how many bytes went.
fn in_pieces(len: u32, mut io: impl FnMut(u32, u32) -> (u32, u32)) -> (u32, u32) {
    let mut done = 0;
    while done < len {
        let want = (len - done).min(IO_PIECE);
        let (e, n) = io(done, want);
        done += n;
        if e != 0 || n < want {
            return (e, done);
        }
    }
    (0, done)
}

pub fn write_handle(c: &Ctx, hf: u32, buf: impl Into<u64>, len: u32) -> (u32, u32) {
    let buf: u64 = buf.into();
    if len > IO_PIECE && matches!(get(c, hf), Some(Handle::File(_))) {
        return in_pieces(len, |at, n| write_handle(c, hf, buf + at as u64, n));
    }
    let Some(h) = get(c, hf) else { return (err::INVALID_HANDLE, 0) };
    if let Handle::Drive(d) = &h {
        let Ok(buf) = u32::try_from(buf) else { return (err::INVALID_ADDRESS, 0) };
        return dasd_rw(c, d, buf, len, true);
    }
    let Some(data) = c.uread_vec(buf, len) else { return (err::INVALID_ADDRESS, 0) };
    match h {
        Handle::Con | Handle::Screen => {
            crate::console::write(&data);
            (0, len)
        }
        Handle::Clock => match crate::chardev::clock_write(&data) {
            Ok(()) => (0, len),
            Err(e) => (e, 0),
        },
        Handle::Char(fs::CharDev::Lpt(n)) => {
            let (e, w) = crate::chardev::lpt_write_rc(n as usize, &data);
            (e, w as u32)
        }
        Handle::Char(fs::CharDev::Module { slot, epoch }) => {
            let (e, n) = crate::ddk::chardev::write(slot, epoch, &data);
            (e, n as u32)
        }
        Handle::Char(d) => (0, crate::chardev::write(d, &data) as u32),
        // The spooler gone: the output is dropped, as a port that went away.
        Handle::Spool(_, p) => (0, p.write(&data) as u32),
        Handle::Nul | Handle::Kbd | Handle::DosDev | Handle::Drive(_) => (0, len),
        Handle::PhysDisk(..) => (err::ACCESS_DENIED, 0),
        Handle::File(f) => {
            if f.access() == mode::READONLY {
                return (err::ACCESS_DENIED, 0);
            }
            let mut pos = f.pos.lock();
            // Byte-range locks (mandatory): a write stops before the
            // first piece that hits one (api/filelock.rs).
            let (want, locked) = super::filelock::io_allowed(&f, c.process.pid, *pos, len, lock_addr(buf), true, !c.is16);
            let fail = if locked { super::filelock::ERROR_LOCK_VIOLATION } else { 0 };
            if want == 0 && locked {
                return (fail, 0);
            }
            let r = f.file.write(*pos, &data[..want as usize]);
            if let Ok(n) = r {
                crate::vmfile::after_write(&c.process, &f, *pos, &data[..n]);
            }
            super::filelock::changed(&f, c.process.pid);
            match r {
                Ok(n) => {
                    *pos += n as u64;
                    drop(pos);
                    // OPEN_FLAGS_WRITE_THROUGH, OPEN_FLAGS_NO_CACHE: the
                    // call ends with the data on the disk.
                    if f.mode.load(core::sync::atomic::Ordering::Relaxed) & (mode::WRITE_THROUGH | 0x1000) != 0 {
                        if let Err(e) = fs::sync_volume(&f.path) {
                            return (e, 0);
                        }
                    }
                    (if n == want as usize { fail } else { 0 }, n as u32)
                }
                Err(e) => (e, 0),
            }
        }
        Handle::Pipe(p) => match p.write(&data) {
            Ok(n) => (0, n as u32),
            Err(e) => (e, 0),
        },
        Handle::NPipe(p) => match p.write(&data) {
            Ok(n) => (0, n as u32),
            Err(e) => (e, 0),
        },
    }
}

/// Read up to `len` bytes from handle `hf` to user address `buf` (any
/// width, as `write_handle`).
pub fn read_handle(c: &Ctx, hf: u32, buf: impl Into<u64>, len: u32) -> (u32, u32) {
    let buf: u64 = buf.into();
    if len > IO_PIECE && matches!(get(c, hf), Some(Handle::File(_))) {
        return in_pieces(len, |at, n| read_handle(c, hf, buf + at as u64, n));
    }
    let Some(h) = get(c, hf) else { return (err::INVALID_HANDLE, 0) };
    if let Handle::Drive(d) = &h {
        let Ok(buf) = u32::try_from(buf) else { return (err::INVALID_ADDRESS, 0) };
        return dasd_rw(c, d, buf, len, false);
    }
    let mut status = 0;
    let data: Vec<u8> = match h {
        Handle::Con | Handle::Kbd => {
            crate::conkbd::read_cooked(len as usize)
        }
        Handle::Clock => crate::chardev::clock_read(),
        Handle::Char(fs::CharDev::Module { slot, epoch }) => {
            let (e, v) = crate::ddk::chardev::read(slot, epoch, len as usize);
            if e != 0 && v.is_empty() {
                return (e, 0);
            }
            status = e;
            v
        }
        Handle::Char(d) => crate::chardev::read(d, len as usize),
        Handle::Spool(..) => Vec::new(),
        Handle::Nul | Handle::Screen | Handle::DosDev | Handle::PhysDisk(..) | Handle::Drive(_) => Vec::new(),
        Handle::File(f) => {
            if f.access() == mode::WRITEONLY {
                return (err::ACCESS_DENIED, 0);
            }
            let mut pos = f.pos.lock();
            // Byte-range locks (mandatory): a read stops before the
            // first piece that hits one (api/filelock.rs).
            let (want, locked) = super::filelock::io_allowed(&f, c.process.pid, *pos, len, lock_addr(buf), false, !c.is16);
            if want == 0 && locked {
                return (super::filelock::ERROR_LOCK_VIOLATION, 0);
            }
            let mut v = alloc::vec![0u8; want as usize];
            crate::vmfile::before_read(&c.process, &f, *pos, want as u64);
            match f.file.read(*pos, &mut v) {
                Ok(n) => {
                    // Short of the locked piece only at the end of the file.
                    if locked && n == want as usize {
                        status = super::filelock::ERROR_LOCK_VIOLATION;
                    }
                    v.truncate(n);
                    *pos += n as u64;
                    v
                }
                Err(e) => return (e, 0),
            }
        }
        Handle::Pipe(p) => match p.read(len as usize) {
            Ok(v) => v,
            Err(e) => return (e, 0),
        },
        Handle::NPipe(p) => match p.read(len as usize) {
            Ok((v, e)) => {
                status = e;
                v
            }
            Err(e) => return (e, 0),
        },
    };
    let n = data.len().min(len as usize);
    if n > 0 && !c.uwrite(buf, &data[..n]) {
        return (err::INVALID_ADDRESS, 0);
    }
    (status, n as u32)
}

/// DosReadAsync / DosWriteAsync(hf, phsemRam, pusErrCode, pvBuf, cbBuf,
/// pcbBytes): done synchronously, then the RAM semaphore is cleared.
fn async_io(c: &mut Ctx, write: bool) -> u32 {
    let (hf, psem, perr, buf, cb, pn) = (c.arg(0), c.ptr(1), c.ptr(2), c.ptr(3), c.arg(4), c.ptr(5));
    let (e, n) = if write { write_handle(c, hf, buf, cb) } else { read_handle(c, hf, buf, cb) };
    c.write_u16(perr, e as u16);
    c.write_u16(pn, n as u16);
    super::sem::clear_ram16(c, psem);
    0
}

pub fn dos16_read_async(c: &mut Ctx) -> u32 {
    async_io(c, false)
}

pub fn dos16_write_async(c: &mut Ctx) -> u32 {
    async_io(c, true)
}

pub fn dos16_write(c: &mut Ctx) -> u32 {
    let (e, n) = write_handle(c, c.arg(0), c.ptr(1), c.arg(2));
    c.write_u16(c.ptr(3), n as u16);
    e
}

/// The buffer address byte-range locking chunks a transfer by (IBM's
/// 64 KB pieces): memory above 4 GB counts as high memory.
fn lock_addr(buf: u64) -> u32 {
    u32::try_from(buf).unwrap_or(0x2000_0000)
}

pub fn dos_write(c: &mut Ctx) -> u32 {
    let (e, n) = write_handle(c, c.arg(0), c.uptr(1), c.arg(2));
    c.uwrite_u32(c.uptr(3), n);
    e
}

pub fn dos16_read(c: &mut Ctx) -> u32 {
    let (e, n) = read_handle(c, c.arg(0), c.ptr(1), c.arg(2));
    c.write_u16(c.ptr(3), n as u16);
    e
}

pub fn dos_read(c: &mut Ctx) -> u32 {
    let (e, n) = read_handle(c, c.arg(0), c.uptr(1), c.arg(2));
    if c.trace {
        crate::trace!("    read {} of {} at {:x} (handle {})", n, c.arg(2), c.uptr(1), c.arg(0));
    }
    c.uwrite_u32(c.uptr(3), n);
    e
}

pub fn dos_close(c: &mut Ctx) -> u32 {
    let hf = c.arg(0) as usize;
    if c.trace {
        crate::trace!("    close handle {hf}");
    }
    let old = {
        let mut hs = c.process.handles.lock();
        match hs.get_mut(hf) {
            Some(slot @ Some(_)) => slot.take(),
            _ => return err::INVALID_HANDLE,
        }
    };
    c.process.noinherit.lock().remove(&(hf as u32));
    if let Some(Handle::File(f)) = &old {
        super::filelock::handle_closed(&c.process, f);
    }
    drop(old);
    0
}

fn seek(c: &Ctx, hf: u32, off: i64, method: u32) -> Result<u64, u32> {
    let Some(h) = get(c, hf) else { return Err(err::INVALID_HANDLE) };
    match h {
        Handle::File(f) => {
            let mut pos = f.pos.lock();
            let base = match method {
                0 => 0i64,
                1 => *pos as i64,
                2 => f.file.size() as i64,
                _ => return Err(err::INVALID_FUNCTION),
            };
            let np = base + off;
            if np < 0 {
                return Err(err::NEGATIVE_SEEK);
            }
            *pos = np as u64;
            Ok(np as u64)
        }
        Handle::Drive(d) => {
            let mut pos = d.pos.lock();
            let base = match method {
                0 => 0i64,
                1 => *pos as i64,
                2 => (d.dev.sector_count() * d.dev.sector_size() as u64) as i64,
                _ => return Err(err::INVALID_FUNCTION),
            };
            if base + off < 0 {
                return Err(err::NEGATIVE_SEEK);
            }
            *pos = (base + off) as u64;
            Ok(*pos)
        }
        Handle::Pipe(_) | Handle::NPipe(_) => Err(err::SEEK_ON_DEVICE),
        _ => Ok(0),
    }
}

pub fn dos_set_file_ptr(c: &mut Ctx) -> u32 {
    let r = seek(c, c.arg(0), c.arg(1) as i32 as i64, c.arg(2));
    if c.trace {
        crate::trace!("    seek {} {} -> {:?} (handle {})", c.arg(1) as i32, c.arg(2), r, c.arg(0));
    }
    match r {
        Ok(p) => {
            c.write_u32(c.arg(3), p as u32);
            0
        }
        Err(e) => e,
    }
}

pub fn dos16_chg_file_ptr(c: &mut Ctx) -> u32 {
    match seek(c, c.arg(0), c.arg(1) as i32 as i64, c.arg(2)) {
        Ok(p) => {
            c.write_u32(c.ptr(3), p as u32);
            0
        }
        Err(e) => e,
    }
}

pub fn dos_set_file_ptr_l(c: &mut Ctx) -> u32 {
    // DosSetFilePtrL(hf, LONGLONG ib, method, PLONGLONG pibActual)
    let (off, k) = c.arg_ll(1);
    match seek(c, c.arg(0), off as i64, c.arg(k)) {
        Ok(p) => {
            let a = c.arg(k + 1);
            c.write_u32(a, p as u32);
            c.write_u32(a.wrapping_add(4), (p >> 32) as u32);
            0
        }
        Err(e) => e,
    }
}

fn set_size(c: &Ctx, hf: u32, size: u64) -> u32 {
    match get(c, hf) {
        Some(Handle::File(f)) => {
            if f.access() == mode::READONLY {
                return err::ACCESS_DENIED;
            }
            if !super::filelock::size_allowed(&f, c.process.pid, f.file.size(), size) {
                return super::filelock::ERROR_LOCK_VIOLATION;
            }
            let r = f.file.set_size(size);
            super::filelock::changed(&f, c.process.pid);
            r.err().unwrap_or(0)
        }
        Some(_) => err::INVALID_HANDLE,
        None => err::INVALID_HANDLE,
    }
}

pub fn dos_set_file_size(c: &mut Ctx) -> u32 {
    set_size(c, c.arg(0), c.arg(1) as u64)
}

pub fn dos_set_file_size_l(c: &mut Ctx) -> u32 {
    set_size(c, c.arg(0), c.arg_ll(1).0)
}

pub fn dos_reset_buffer(c: &mut Ctx) -> u32 {
    let hf = c.arg(0);
    if hf == 0xffff || hf == 0xffff_ffff {
        // Flush all: the disks' write caches.
        crate::drivers::flush_disks();
        return 0;
    }
    match get(c, hf) {
        Some(Handle::File(f)) => {
            let r = f.file.commit().err().unwrap_or(0);
            crate::drivers::flush_disks();
            r
        }
        Some(Handle::NPipe(e)) => e.flush(),
        Some(_) => 0,
        None => err::INVALID_HANDLE,
    }
}

// ---- Open ----

/// EAs to give a file that DosOpen creates or replaces: the EAOP (0 for
/// none), whether its pointers are 16:16 and its list a 16-bit FEALIST.
#[derive(Clone, Copy)]
struct OpenEas {
    eaop: u32,
    ptr16: bool,
    list16: bool,
}

const NO_EAS: OpenEas = OpenEas { eaop: 0, ptr16: false, list16: false };

/// Result of an open: the handle and the action taken.
fn open(c: &Ctx, name: &str, size: u64, attrib: u32, flags: u32, omode: u32, eas: OpenEas) -> Result<(u32, u32), u32> {
    if let Some(pn) = crate::npipe::pipe_name(name) {
        let end = crate::npipe::open(&pn)?;
        return Ok((add(c, Handle::NPipe(end))?, 1));
    }
    if let Some(d) = fs::device_name(name) {
        // A printer port served by the spooler: a print job.
        if let fs::Device::Char(fs::CharDev::Lpt(n)) = d {
            if let Some(end) = crate::chardev::lpt_spool_open(n) {
                return Ok((add(c, Handle::Spool(n, end))?, 1));
            }
            // A port NET USE redirected to a print share: a remote file.
            if let Some(r) = fs::redir::open_printer(n) {
                let (p, f) = r?;
                return Ok((add(c, Handle::File(OpenFile::new(p, f, omode)?))?, 1));
            }
        }
        let h = add(c, Handle::open_device(d)?)?;
        return Ok((h, 1));
    }
    if omode & mode::DASD != 0 {
        return open_dasd(c, name);
    }
    let p = resolve(c, name)?;
    if p.parts.is_empty() {
        return Err(err::ACCESS_DENIED);
    }
    let fsys = fs::fs_of(&p)?;
    check_names(fsys.as_ref(), &p)?;
    let rel = p.rel();
    let access = omode & mode::ACCESS_MASK;
    if access > mode::READWRITE {
        return Err(err::INVALID_ACCESS);
    }
    // The EAs are read only when the file is created or replaced, before it
    // is touched. A plain open ignores the EAOP: IBM's CMD.EXE (COPY) passes
    // the still empty list it fills with DosQFileInfo level 4 afterwards.
    let read_eas = || match eas.eaop {
        0 => Ok(None),
        a => eaop_changes(c, a, eas.ptr16, eas.list16).map(Some),
    };
    let mut new_eas = None;
    let create = |new_eas: &mut Option<_>| -> Result<(Arc<dyn fs::FsFile>, u32), u32> {
        match flags & 0xf0 {
            0 => Err(err::OPEN_FAILED),
            0x10 => {
                *new_eas = read_eas()?;
                let f = fsys.create_mode(&rel, attrib, omode)?;
                if size > 0 {
                    f.set_size(size)?;
                }
                Ok((f, 2))
            }
            _ => Err(err::INVALID_PARAMETER),
        }
    };
    // Opening a file that is there, on a local volume: one lookup (the
    // file's attributes come from it). Any error goes the long way below,
    // which gives the codes it always gave.
    let quick = if flags & 0x0f == 1 && fsys.remote_name().is_none() { fsys.open_mode(&rel, omode).ok() } else { None };
    let (file, action) = match quick {
        Some(f) => {
            let a = f.attr();
            if a & attr::DIRECTORY != 0 || a & attr::READONLY != 0 && access != mode::READONLY {
                return Err(err::ACCESS_DENIED);
            }
            (f, 1)
        }
        None => match fsys.stat(&rel) {
            Ok(info) => {
                if info.is_dir() {
                    return Err(err::ACCESS_DENIED);
                }
                match flags & 0x0f {
                    0 => return Err(err::OPEN_FAILED),
                    1 => {
                        if info.attr & attr::READONLY != 0 && access != mode::READONLY {
                            return Err(err::ACCESS_DENIED);
                        }
                        (fsys.open_mode(&rel, omode)?, 1)
                    }
                    2 => {
                        if info.attr & attr::READONLY != 0 {
                            return Err(err::ACCESS_DENIED);
                        }
                        // Not a running program's file (before it is cut).
                        if crate::loader::image_in_use(&p.display()) {
                            return Err(err::SHARING_VIOLATION);
                        }
                        new_eas = read_eas()?;
                        let f = fsys.open_mode(&rel, omode & !mode::ACCESS_MASK | mode::READWRITE)?;
                        let r = f.set_size(size);
                        super::filelock::path_changed(&p.display().to_ascii_uppercase());
                        r?;
                        f.set_info(&SetInfo { attr: Some(attrib | attr::ARCHIVED), ..Default::default() })?;
                        (f, 3)
                    }
                    _ => return Err(err::INVALID_PARAMETER),
                }
            }
            Err(e) if e == err::FILE_NOT_FOUND => match create(&mut new_eas) {
                // Another thread or process has just created it.
                Err(err::FILE_EXISTS) if flags & 0x0f == 1 => {
                    new_eas = None;
                    (fsys.open_mode(&rel, omode)?, 1)
                }
                r => r?,
            },
            Err(e) => return Err(e),
        },
    };
    // A created or replaced file gets the EAs passed (replacing any it
    // had); without a list a replaced file keeps its EAs.
    if let Some(list) = new_eas {
        let r = ea::merge(Vec::new(), &list).and_then(|set| match file.write_eas(&set) {
            Err(e) if set.is_empty() && e == err::EAS_NOT_SUPPORTED => Ok(()),
            r => r,
        });
        if let Err(e) = r {
            if action == 2 {
                drop(file);
                let _ = fsys.delete(&rel);
            }
            return Err(e);
        }
    }
    let of = OpenFile::new(p, file, omode)?;
    match action {
        2 => super::fslog::note(super::fslog::ADDED, &of.path),
        3 => super::fslog::note(super::fslog::MODIFIED, &of.path),
        _ => {}
    }
    let h = add(c, Handle::File(of))?;
    if omode & mode::NOINHERIT != 0 {
        c.process.noinherit.lock().insert(h);
    }
    Ok((h, action))
}

/// OPEN_FLAGS_DASD: `"D:"` opens the volume of drive D: as sectors.
fn open_dasd(c: &Ctx, name: &str) -> Result<(u32, u32), u32> {
    let b = name.as_bytes();
    if b.len() != 2 || b[1] != b':' || !b[0].is_ascii_alphabetic() {
        return Err(err::INVALID_PARAMETER);
    }
    let d = b[0].to_ascii_uppercase() - b'A';
    if fs::locked_by_other(d) {
        return Err(err::DRIVE_LOCKED);
    }
    let fsys = fs::drive(d).ok_or(err::INVALID_DRIVE)?;
    let dev = fsys.device().ok_or(err::NOT_SUPPORTED)?;
    Ok((add(c, Handle::Drive(fs::Dasd::new(d, dev)))?, 1))
}

/// DosRead/DosWrite on a DASD handle: bytes of the volume at the file
/// pointer (sector-granular underneath).
fn dasd_rw(c: &Ctx, d: &fs::Dasd, buf: u32, len: u32, write: bool) -> (u32, u32) {
    let ss = d.dev.sector_size() as u64;
    let size = d.dev.sector_count() * ss;
    let mut pos = d.pos.lock();
    let len = (len as u64).min(size.saturating_sub(*pos)) as usize;
    if len == 0 {
        return (0, 0);
    }
    let first = *pos / ss;
    let last = (*pos + len as u64).div_ceil(ss);
    let Some(mut data) = super::zeroed(((last - first) * ss) as usize) else { return (err::NOT_ENOUGH_MEMORY, 0) };
    if let Err(e) = d.dev.read(first, &mut data) {
        return (e, 0);
    }
    let at = (*pos - first * ss) as usize;
    if write {
        if !c.read(buf, &mut data[at..at + len]) {
            return (err::INVALID_ADDRESS, 0);
        }
        if let Err(e) = d.dev.write(first, &data) {
            return (e, 0);
        }
        d.written.store(true, core::sync::atomic::Ordering::Relaxed);
    } else if !c.write(buf, &data[at..at + len]) {
        return (err::INVALID_ADDRESS, 0);
    }
    *pos += len as u64;
    (0, len as u32)
}

pub fn dos_open(c: &mut Ctx) -> u32 {
    // DosOpen(psz, phf, pulAction, cbFile, ulAttribute, fsOpenFlags, fsOpenMode, peaop2)
    let name = match read_path(c, c.arg(0)) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let eas = OpenEas { eaop: c.arg(7), ..NO_EAS };
    if super::tracing() {
        crate::trace!("    open {name} flags {:x} mode {:x}", c.arg(5), c.arg(6));
    }
    match open(c, &name, c.arg(3) as u64, c.arg(4), c.arg(5), c.arg(6), eas) {
        Ok((h, act)) => {
            if c.trace {
                crate::trace!("    handle {h}");
            }
            c.write_u32(c.arg(1), h);
            c.write_u32(c.arg(2), act);
            0
        }
        Err(e) => e,
    }
}

pub fn dos_open_l(c: &mut Ctx) -> u32 {
    // DosOpenL(psz, phf, pulAction, LONGLONG cbFile, ulAttribute, flags, mode, peaop2)
    let name = match read_path(c, c.arg(0)) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let (size, k) = c.arg_ll(3);
    let eas = OpenEas { eaop: c.arg(k + 3), ..NO_EAS };
    match open(c, &name, size, c.arg(k), c.arg(k + 1), c.arg(k + 2), eas) {
        Ok((h, act)) => {
            c.write_u32(c.arg(1), h);
            c.write_u32(c.arg(2), act);
            0
        }
        Err(e) => e,
    }
}

pub fn dos16_open(c: &mut Ctx) -> u32 {
    // DosOpen(psz, phf, pusAction, ulFSize, usAttr, fsOpenFlags, fsOpenMode, ulReserved)
    let name = match read_path(c, c.ptr(0)) {
        Ok(n) => n,
        Err(e) => return e,
    };
    match open(c, &name, c.arg(3) as u64, c.arg(4), c.arg(5), c.arg(6), NO_EAS) {
        Ok((h, act)) => {
            c.write_u16(c.ptr(1), h as u16);
            c.write_u16(c.ptr(2), act as u16);
            0
        }
        Err(e) => e,
    }
}

pub fn dos16_open_l(c: &mut Ctx) -> u32 {
    // Dos16OpenL(psz, phf, pusAction, LONGLONG cbFile, usAttr, fsOpenFlags,
    //            ULONG fsOpenMode, peaop, reserved)
    let name = match read_path(c, c.ptr(0)) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let size = c.arg(3) as u64 | (c.arg(4) as u64) << 32;
    // An OS/2 1.x EAOP with a 16-bit FEALIST, as for DosOpen2: IBM's
    // RESTORE hands over the list as its BACKUP stored it.
    let eas = OpenEas { eaop: c.ptr(8), ptr16: true, list16: true };
    match open(c, &name, size, c.arg(5), c.arg(6), c.arg(7), eas) {
        Ok((h, act)) => {
            c.write_u16(c.ptr(1), h as u16);
            c.write_u16(c.ptr(2), act as u16);
            0
        }
        Err(e) => e,
    }
}

pub fn dos16_set_file_ptr_l(c: &mut Ctx) -> u32 {
    // Dos16SetFilePtrL(hf, LONGLONG ib, ULONG method, PLONGLONG pibActual)
    // The LONGLONG arrives as two dwords, low part first (CMD.EXE seeks
    // back with 0xfffffff1, 0xffffffff).
    let off = (c.arg(1) as u64 | (c.arg(2) as u64) << 32) as i64;
    match seek(c, c.arg(0), off, c.arg(3)) {
        Ok(p) => {
            let a = c.ptr(4);
            c.write_u32(a, p as u32);
            c.write_u32(a.wrapping_add(4), (p >> 32) as u32);
            0
        }
        Err(e) => e,
    }
}

pub fn dos16_set_file_size_l(c: &mut Ctx) -> u32 {
    set_size(c, c.arg(0), c.arg_ll(1).0)
}

pub fn dos16_open2(c: &mut Ctx) -> u32 {
    // DosOpen2(psz, phf, pusAction, ulFSize, usAttr, usOpenFlags, ulOpenMode, pEABuf, ulReserved)
    let name = match read_path(c, c.ptr(0)) {
        Ok(n) => n,
        Err(e) => return e,
    };
    // pEABuf: an OS/2 1.x EAOP with an FEALIST.
    let eas = OpenEas { eaop: c.ptr(7), ptr16: true, list16: true };
    match open(c, &name, c.arg(3) as u64, c.arg(4), c.arg(5), c.arg(6), eas) {
        Ok((h, act)) => {
            c.write_u16(c.ptr(1), h as u16);
            c.write_u16(c.ptr(2), act as u16);
            0
        }
        Err(e) => e,
    }
}

// ---- Handle state ----

pub fn dos_dup_handle(c: &mut Ctx) -> u32 {
    let (old, pnew) = (c.arg(0), if c.is16 { c.ptr(1) } else { c.arg(1) });
    let Some(h) = get(c, old) else { return err::INVALID_HANDLE };
    let want = if c.is16 { c.read_u16(pnew).map(|v| if v == 0xffff { u32::MAX } else { v as u32 }) } else { c.read_u32(pnew) };
    let Some(want) = want else { return err::INVALID_ADDRESS };
    let new = if want == u32::MAX {
        match add(c, h) {
            Ok(n) => n,
            Err(e) => return e,
        }
    } else {
        if want as usize >= MAX_HANDLES {
            return err::INVALID_TARGET_HANDLE;
        }
        let old_h = {
            let mut hs = c.process.handles.lock();
            if hs.len() <= want as usize {
                hs.resize(want as usize + 1, None);
            }
            hs[want as usize].replace(h)
        };
        if let Some(Handle::File(f)) = &old_h {
            super::filelock::handle_closed(&c.process, f);
        }
        drop(old_h);
        want
    };
    // A duplicate does not take over the no-inherit mark.
    c.process.noinherit.lock().remove(&new);
    if c.is16 { c.write_u16(pnew, new as u16) } else { c.write_u32(pnew, new) };
    0
}

fn fh_state(c: &Ctx, hf: u32) -> Result<u32, u32> {
    let base = match get(c, hf).ok_or(err::INVALID_HANDLE)? {
        Handle::File(f) => f.mode.load(core::sync::atomic::Ordering::Relaxed) & 0x7fff,
        Handle::Pipe(p) => p.mode(),
        Handle::NPipe(p) => p.open_mode() & 0x3 | mode::DENYNONE,
        _ => mode::READWRITE | mode::DENYNONE,
    };
    let ni = if c.process.noinherit.lock().contains(&hf) { mode::NOINHERIT } else { 0 };
    Ok((base & !mode::NOINHERIT) | ni)
}

pub fn dos_query_fh_state(c: &mut Ctx) -> u32 {
    match fh_state(c, c.arg(0)) {
        Ok(m) => {
            if c.is16 { c.write_u16(c.ptr(1), m as u16) } else { c.write_u32(c.arg(1), m) };
            0
        }
        Err(e) => e,
    }
}

pub fn dos_set_fh_state(c: &mut Ctx) -> u32 {
    let (hf, state) = (c.arg(0), c.arg(1));
    if get(c, hf).is_some() {
        let mut ni = c.process.noinherit.lock();
        if state & mode::NOINHERIT != 0 {
            ni.insert(hf);
        } else {
            ni.remove(&hf);
        }
    }
    // Only the inheritance, write-through and fail-on-error bits change.
    let changeable = mode::NOINHERIT | mode::WRITE_THROUGH | mode::FAILONERROR | 0x1000;
    match get(c, hf) {
        Some(Handle::File(f)) => {
            let old = f.mode.load(core::sync::atomic::Ordering::Relaxed);
            f.mode.store((old & !changeable) | (state & changeable), core::sync::atomic::Ordering::Relaxed);
            0
        }
        Some(Handle::Pipe(p)) => {
            p.set_mode(state);
            0
        }
        Some(_) => 0,
        None => err::INVALID_HANDLE,
    }
}

/// (type, device attribute) for DosQHandType / DosQueryHType.
pub fn htype(c: &Ctx, hf: u32) -> Option<(u32, u32)> {
    Some(match get(c, hf)? {
        // HANDTYPE_DEVICE with the character device attribute word.
        Handle::Con => (1, 0x8083),
        Handle::Kbd => (1, 0x8081),
        Handle::Screen => (1, 0x8082),
        Handle::Nul => (1, 0x8084),
        Handle::Clock => (1, 0x8088),
        Handle::File(_) => (0, 0),
        Handle::Pipe(_) | Handle::NPipe(_) => (2, 0),
        Handle::PhysDisk(..) => (1, 0x8000),
        Handle::Drive(_) => (0, 0),
        Handle::DosDev => (1, 0x8080),
        Handle::Char(_) | Handle::Spool(..) => (1, 0x8080),
    })
}

// ---- Directories and drives ----

pub fn dos_query_current_disk(c: &mut Ctx) -> u32 {
    let d = c.process.cwd.lock().0 as u32 + 1;
    let map = fs::drive_map();
    if c.is16 {
        c.write_u16(c.ptr(0), d as u16);
        c.write_u32(c.ptr(1), map);
    } else {
        c.write_u32(c.arg(0), d);
        c.write_u32(c.arg(1), map);
    }
    0
}

pub fn dos_set_default_disk(c: &mut Ctx) -> u32 {
    let d = c.arg(0);
    if d == 0 || d > 26 || fs::drive(d as u8 - 1).is_none() {
        return err::INVALID_DRIVE;
    }
    c.process.cwd.lock().0 = d as u8 - 1;
    0
}

pub fn dos_query_current_dir(c: &mut Ctx) -> u32 {
    let (d, buf, pcb) = if c.is16 { (c.arg(0), c.ptr(1), c.ptr(2)) } else { (c.arg(0), c.arg(1), c.arg(2)) };
    let dir = {
        let cwd = c.process.cwd.lock();
        let drv = if d == 0 { cwd.0 } else { u8::try_from(d - 1).unwrap_or(u8::MAX) };
        if drv >= 26 || fs::drive(drv).is_none() {
            return err::INVALID_DRIVE;
        }
        cwd.1[drv as usize].clone()
    };
    let have = if c.is16 { c.read_u16(pcb).map(|v| v as u32) } else { c.read_u32(pcb) };
    let Some(have) = have else { return err::INVALID_ADDRESS };
    let need = dir.len() as u32 + 1;
    if have < need {
        if c.is16 { c.write_u16(pcb, need as u16) } else { c.write_u32(pcb, need) };
        return err::BUFFER_OVERFLOW;
    }
    c.write_str(buf, &dir);
    0
}

pub fn dos_set_current_dir(c: &mut Ctx) -> u32 {
    let a = if c.is16 { c.ptr(0) } else { c.arg(0) };
    let name = match read_path(c, a) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let p = match resolve(c, &name) {
        Ok(p) => p,
        Err(e) => return e,
    };
    // A UNC path cannot be a current directory.
    if p.is_unc() {
        return err::PATH_NOT_FOUND;
    }
    match fs::stat(&p) {
        Ok(i) if i.is_dir() || p.parts.is_empty() => {
            c.process.cwd.lock().1[p.drive as usize] = p.rel();
            0
        }
        Ok(_) => err::PATH_NOT_FOUND,
        Err(e) if e == err::FILE_NOT_FOUND => err::PATH_NOT_FOUND,
        Err(e) => e,
    }
}

fn path_op(c: &Ctx, arg: usize, op: impl FnOnce(&dyn fs::FileSystem, &FullPath) -> Result<(), u32>) -> u32 {
    let a = if c.is16 { c.ptr(arg) } else { c.arg(arg) };
    let name = match read_path(c, a) {
        Ok(n) => n,
        Err(e) => return e,
    };
    if fs::device_name(&name).is_some() {
        return err::ACCESS_DENIED;
    }
    let p = match resolve(c, &name) {
        Ok(p) => p,
        Err(e) => return e,
    };
    if super::tracing() {
        crate::trace!("    path {}", p.display());
    }
    let fsys = match fs::fs_of(&p) {
        Ok(f) => f,
        Err(e) => return e,
    };
    if let Err(e) = check_names(fsys.as_ref(), &p) {
        return e;
    }
    op(fsys.as_ref(), &p).err().unwrap_or(0)
}

/// DosDelete: with DELDIR set for the drive the file is kept for UNDELETE
/// (api::deldir) instead of freed.
pub fn dos_delete(c: &mut Ctx) -> u32 {
    delete(c, true)
}

/// DosForceDelete: the file is freed, whatever DELDIR says.
pub fn dos_force_delete(c: &mut Ctx) -> u32 {
    delete(c, false)
}

fn delete(c: &Ctx, keep: bool) -> u32 {
    path_op(c, 0, |f, p| {
        if path::has_wildcards(p.file_name()) {
            return Err(err::FILE_NOT_FOUND);
        }
        if crate::fs::is_open(p) || crate::loader::image_in_use(&p.display()) {
            return Err(err::SHARING_VIOLATION);
        }
        if keep {
            if let Some(r) = super::deldir::keep(c, f, p) {
                if r.is_ok() {
                    super::fslog::note(super::fslog::REMOVED, p);
                }
                return r;
            }
        }
        f.delete(&p.rel())?;
        super::fslog::note(super::fslog::REMOVED, p);
        Ok(())
    })
}

/// Create a directory and give it the EAs of the EAOP at `eaop` (0: none).
fn create_dir(c: &Ctx, eas: OpenEas) -> u32 {
    let list = if eas.eaop != 0 {
        match eaop_changes(c, eas.eaop, eas.ptr16, eas.list16).and_then(|l| ea::merge(Vec::new(), &l)) {
            Ok(l) => l,
            Err(e) => return e,
        }
    } else {
        Vec::new()
    };
    path_op(c, 0, |f, p| {
        f.mkdir(&p.rel())?;
        if !list.is_empty() {
            if let Err(e) = f.write_eas(&p.rel(), &list) {
                let _ = f.rmdir(&p.rel());
                return Err(e);
            }
        }
        super::fslog::note(super::fslog::ADDED, p);
        Ok(())
    })
}

/// DosCreateDir(pszDirName, peaop2); 16-bit DosMkDir(psz, ulReserved).
pub fn dos_create_dir(c: &mut Ctx) -> u32 {
    let eas = if c.is16 { NO_EAS } else { OpenEas { eaop: c.arg(1), ..NO_EAS } };
    create_dir(c, eas)
}

/// DosMkDir2(pszDirName, pEABuf, ulReserved): EAs in an OS/2 1.x EAOP.
pub fn dos16_mkdir2(c: &mut Ctx) -> u32 {
    let eas = OpenEas { eaop: c.ptr(1), ptr16: true, list16: true };
    create_dir(c, eas)
}

pub fn dos_delete_dir(c: &mut Ctx) -> u32 {
    let cur: Vec<(u8, String)> = {
        let cwd = c.process.cwd.lock();
        (0..26u8).map(|d| (d, cwd.1[d as usize].to_ascii_uppercase())).collect()
    };
    path_op(c, 0, |f, p| {
        if cur.iter().any(|(d, s)| *d == p.drive && *s == p.rel().to_ascii_uppercase()) {
            return Err(err::CURRENT_DIRECTORY);
        }
        // (one that is not there is a missing path, a file is no directory)
        match f.stat(&p.rel()) {
            Err(err::FILE_NOT_FOUND) => return Err(err::PATH_NOT_FOUND),
            Ok(i) if !i.is_dir() => return Err(err::ACCESS_DENIED),
            _ => {}
        }
        f.rmdir(&p.rel())?;
        super::fslog::note(super::fslog::REMOVED, p);
        Ok(())
    })
}

pub fn dos_move(c: &mut Ctx) -> u32 {
    let b = if c.is16 { c.ptr(1) } else { c.arg(1) };
    let to = match read_path(c, b) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let to = match resolve(c, &to) {
        Ok(p) => p,
        Err(e) => return e,
    };
    path_op(c, 0, |f, p| {
        if p.drive != to.drive {
            return Err(err::NOT_SAME_DEVICE);
        }
        if crate::keychain::contains_protected(p) {
            return Err(err::ACCESS_DENIED);
        }
        f.rename(&p.rel(), &to.rel())?;
        super::fslog::renamed(p, &to);
        Ok(())
    })
}

// ---- Information ----

/// FILESTATUS (16-bit, level 1) / FILESTATUS3 (32-bit, level 1), with
/// cbList appended for level 2. Levels 11 and 12 are the large-file
/// variants (FILESTATUS3L/4L) with 64-bit sizes and a 32-bit attribute.
fn status_bytes(i: &FileInfo, is16: bool, level: u32, cb_list: u32) -> Vec<u8> {
    let mut b = Vec::with_capacity(40);
    for s in [i.created, i.accessed, i.modified] {
        b.extend_from_slice(&s.date.to_le_bytes());
        b.extend_from_slice(&s.time.to_le_bytes());
    }
    let large = level >= 11;
    if large {
        b.extend_from_slice(&i.size.to_le_bytes());
        b.extend_from_slice(&i.alloc.to_le_bytes());
    } else {
        b.extend_from_slice(&(i.size.min(u32::MAX as u64) as u32).to_le_bytes());
        b.extend_from_slice(&(i.alloc.min(u32::MAX as u64) as u32).to_le_bytes());
    }
    if is16 && !large {
        b.extend_from_slice(&(i.attr as u16).to_le_bytes());
    } else {
        b.extend_from_slice(&i.attr.to_le_bytes());
    }
    if level == 2 || level == 12 {
        // cbList: the size of the EA list (FEA2LIST, or FEALIST for
        // 16-bit callers); 4 when there are none.
        b.extend_from_slice(&cb_list.to_le_bytes());
    }
    b
}

/// File information at `level` for DosQueryPathInfo/DosQueryFileInfo;
/// `eas` reads the file's extended attributes when a level needs them.
fn write_status(c: &Ctx, info: &FileInfo, level: u32, buf: u32, cb: u32, eas: impl FnOnce() -> Result<Vec<Ea>, u32>) -> u32 {
    match level {
        1 | 2 | 11 | 12 => {
            let cb_list = if matches!(level, 2 | 12) && info.ea_size != 0 {
                match eas() {
                    Ok(l) => ea::list_size(&l, c.is16),
                    Err(e) => return e,
                }
            } else {
                4
            };
            let mut b = status_bytes(info, c.is16, level, cb_list);
            // Level 1 for 32-bit callers: IBM's DOSCALL1 makes it the 16-bit
            // call, which needs only the old FILESTATUS (22 bytes, a USHORT
            // attrFile), and then clears attrFile's high word. Programs built
            // with the OS/2 1.x headers pass 22 (IBM's Jigsaw sample, also
            // in Borland C++: "Error reading file" for every bitmap).
            if level == 1 && !c.is16 && (22..24).contains(&cb) {
                b.truncate(22);
            }
            if (cb as usize) < b.len() {
                return err::BUFFER_OVERFLOW;
            }
            if c.write(buf, &b) { 0 } else { err::INVALID_ADDRESS }
        }
        3 | 4 | 13 => {
            // FIL_QUERYEASFROMLIST: the EAs named in the EAOP2's GEA2
            // list; level 4: all of them.
            if cb < 12 {
                return err::BUFFER_OVERFLOW;
            }
            let all = match eas() {
                Ok(l) => l,
                Err(e) => return e,
            };
            query_eas(c, &all, level == 4, buf)
        }
        _ => {
            if super::tracing() {
                crate::trace!("    info level {level} not supported");
            }
            err::INVALID_LEVEL
        }
    }
}

pub fn dos_query_path_info(c: &mut Ctx) -> u32 {
    // DosQueryPathInfo(psz, level, pInfo, cbInfo)
    let (pa, level, buf, cb) = if c.is16 { (c.ptr(0), c.arg(1), c.ptr(2), c.arg(3)) } else { (c.arg(0), c.arg(1), c.arg(2), c.arg(3)) };
    let name = match read_path(c, pa) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let p = match resolve(c, &name) {
        Ok(p) => p,
        Err(e) => return e,
    };
    if level == 5 {
        // FIL_QUERYFULLNAME
        let full = p.display();
        if full.len() + 1 > cb as usize {
            return err::BUFFER_OVERFLOW;
        }
        c.write_str(buf, &full);
        return 0;
    }
    if level == 6 {
        // FIL_NAMEISVALID: the name resolved.
        return 0;
    }
    if path::has_wildcards(&name) {
        return err::INVALID_NAME;
    }
    let fsys = match fs::fs_of(&p) {
        Ok(f) => f,
        Err(e) => return e,
    };
    let info = match fsys.stat(&p.rel()) {
        Ok(i) => i,
        Err(_) if device_in(&p) => FileInfo::default(),
        Err(e) => return e,
    };
    write_status(c, &info, level, buf, cb, || fsys.read_eas(&p.rel()))
}

pub fn dos_query_file_info(c: &mut Ctx) -> u32 {
    let (hf, level, buf, cb) = if c.is16 { (c.arg(0), c.arg(1), c.ptr(2), c.arg(3)) } else { (c.arg(0), c.arg(1), c.arg(2), c.arg(3)) };
    let (info, file) = match get(c, hf) {
        Some(Handle::File(f)) => (f.file.info(), Some(f)),
        Some(_) => (FileInfo { attr: 0, ..Default::default() }, None),
        None => return err::INVALID_HANDLE,
    };
    write_status(c, &info, level, buf, cb, || file.map_or(Ok(Vec::new()), |f| f.file.read_eas()))
}

/// FILESTATUS (level 1) or FILESTATUS3L (level 11, 64-bit sizes: the
/// attributes move from offset 20 to 28).
fn parse_set_info(c: &Ctx, buf: u32, cb: u32, level: u32) -> Option<SetInfo> {
    let raw = c.read_vec(buf, cb.min(32))?;
    if raw.len() < 12 {
        return None;
    }
    let st = |i: usize| Stamp { date: u16::from_le_bytes([raw[i], raw[i + 1]]), time: u16::from_le_bytes([raw[i + 2], raw[i + 3]]) };
    let attr_off = if level == 11 { 28 } else { 20 };
    let attr = if raw.len() >= attr_off + 2 { Some(u16::from_le_bytes([raw[attr_off], raw[attr_off + 1]]) as u32) } else { None };
    Some(SetInfo { attr, created: Some(st(0)), accessed: Some(st(4)), modified: Some(st(8)) })
}

pub fn dos_set_path_info(c: &mut Ctx) -> u32 {
    // DosSetPathInfo(psz, level, pInfo, cbInfo, flOptions)
    let (level, buf, cb) = if c.is16 { (c.arg(1), c.ptr(2), c.arg(3)) } else { (c.arg(1), c.arg(2), c.arg(3)) };
    if level == 2 || level == 12 {
        // Set EAs from the EAOP2's FEA2 list.
        if cb < 12 {
            return err::INVALID_PARAMETER;
        }
        let changes = match eaop_changes(c, buf, c.is16, c.is16) {
            Ok(l) => l,
            Err(e) => return e,
        };
        return path_op(c, 0, |f, p| {
            if path::has_wildcards(p.file_name()) {
                return Err(err::INVALID_NAME);
            }
            let cur = f.read_eas(&p.rel())?;
            let new = ea::merge(cur, &changes)?;
            f.write_eas(&p.rel(), &new)
        });
    }
    if level != 1 && level != 11 {
        return err::INVALID_LEVEL;
    }
    let Some(info) = parse_set_info(c, buf, cb, level) else { return err::INVALID_ADDRESS };
    path_op(c, 0, |f, p| {
        f.set_info(&p.rel(), &info)?;
        super::fslog::note(super::fslog::MODIFIED, p);
        Ok(())
    })
}

pub fn dos_set_file_info(c: &mut Ctx) -> u32 {
    let (hf, level, buf, cb) = if c.is16 { (c.arg(0), c.arg(1), c.ptr(2), c.arg(3)) } else { (c.arg(0), c.arg(1), c.arg(2), c.arg(3)) };
    if level == 2 || level == 12 {
        if cb < 12 {
            return err::INVALID_PARAMETER;
        }
        let f = match get(c, hf) {
            Some(Handle::File(f)) => f,
            Some(_) => return err::INVALID_HANDLE,
            None => return err::INVALID_HANDLE,
        };
        if f.access() == mode::READONLY {
            return err::ACCESS_DENIED;
        }
        let changes = match eaop_changes(c, buf, c.is16, c.is16) {
            Ok(l) => l,
            Err(e) => return e,
        };
        let r = f.file.read_eas().and_then(|cur| ea::merge(cur, &changes)).and_then(|new| f.file.write_eas(&new));
        return r.err().unwrap_or(0);
    }
    if level != 1 && level != 11 {
        return err::INVALID_LEVEL;
    }
    let Some(info) = parse_set_info(c, buf, cb, level) else { return err::INVALID_ADDRESS };
    match get(c, hf) {
        Some(Handle::File(f)) => match f.file.set_info(&info) {
            Ok(()) => {
                super::fslog::note(super::fslog::MODIFIED, &f.path);
                0
            }
            Err(e) => e,
        },
        Some(_) => 0,
        None => err::INVALID_HANDLE,
    }
}

pub fn dos16_qfile_mode(c: &mut Ctx) -> u32 {
    let name = match read_path(c, c.ptr(0)) {
        Ok(n) => n,
        Err(e) => return e,
    };
    let p = match resolve(c, &name) {
        Ok(p) => p,
        Err(e) => return e,
    };
    match fs::stat(&p) {
        Ok(i) => {
            c.write_u16(c.ptr(1), i.attr as u16);
            0
        }
        Err(e) => e,
    }
}

pub fn dos16_set_file_mode(c: &mut Ctx) -> u32 {
    let a = c.arg(1);
    if a & !0x27 != 0 {
        return err::ACCESS_DENIED;
    }
    path_op(c, 0, |f, p| f.set_info(&p.rel(), &SetInfo { attr: Some(a), ..Default::default() }))
}

// ---- File system information ----

fn fs_drive(c: &Ctx, d: u32) -> Result<(u8, Arc<dyn fs::FileSystem>), u32> {
    let drv = if d == 0 { c.process.cwd.lock().0 } else { (d - 1) as u8 };
    Ok((drv, fs::drive(drv).ok_or(err::INVALID_DRIVE)?))
}

pub fn dos_query_fs_info(c: &mut Ctx) -> u32 {
    let (d, level, buf, cb) = if c.is16 { (c.arg(0), c.arg(1), c.ptr(2), c.arg(3)) } else { (c.arg(0), c.arg(1), c.arg(2), c.arg(3)) };
    let (_, f) = match fs_drive(c, d) {
        Ok(x) => x,
        Err(e) => return e,
    };
    let v = match f.volume() {
        Ok(v) => v,
        Err(e) => return e,
    };
    let mut b = Vec::new();
    match level {
        1 => {
            // FSALLOCATE: idFileSystem, cSectorUnit, cUnit, cUnitAvail, cbSector(u16)
            b.extend_from_slice(&v.serial.to_le_bytes());
            b.extend_from_slice(&v.sectors_per_unit.to_le_bytes());
            b.extend_from_slice(&v.units.to_le_bytes());
            b.extend_from_slice(&v.free_units.to_le_bytes());
            b.extend_from_slice(&(v.bytes_per_sector as u16).to_le_bytes());
        }
        2 => {
            // FSINFO: ULONG serial number (the FDATE/FTIME of 1.x), then
            // VOLUMELABEL {cch, szVolLabel[12]}.
            b.extend_from_slice(&v.serial.to_le_bytes());
            b.push(v.label.len() as u8);
            let mut l = [0u8; 12];
            for (d, s) in l.iter_mut().zip(v.label.bytes()) {
                *d = s;
            }
            b.extend_from_slice(&l);
        }
        _ => return err::INVALID_LEVEL,
    }
    if (cb as usize) < b.len() {
        return err::BUFFER_OVERFLOW;
    }
    if c.write(buf, &b) { 0 } else { err::INVALID_ADDRESS }
}

pub fn dos_set_fs_info(c: &mut Ctx) -> u32 {
    let (d, level, buf) = if c.is16 { (c.arg(0), c.arg(1), c.ptr(2)) } else { (c.arg(0), c.arg(1), c.arg(2)) };
    if level != 2 {
        return err::INVALID_LEVEL;
    }
    let (_, f) = match fs_drive(c, d) {
        Ok(x) => x,
        Err(e) => return e,
    };
    let Some(n) = c.read_u8(buf) else { return err::INVALID_ADDRESS };
    let Some(l) = c.read_vec(buf.wrapping_add(1), n as u32) else { return err::INVALID_ADDRESS };
    let s: String = l.iter().map(|&b| b as char).collect();
    f.set_label(&s).err().unwrap_or(0)
}

pub fn dos_query_fs_attach(c: &mut Ctx) -> u32 {
    // DosQueryFSAttach(pszDeviceName, ulOrdinal, ulFSAInfoLevel, pfsqb, pcbBuffLength)
    let (pdev, level, buf, pcb) = if c.is16 { (c.ptr(0), c.arg(2), c.ptr(3), c.ptr(4)) } else { (c.arg(0), c.arg(2), c.arg(3), c.arg(4)) };
    if level != 1 {
        return err::INVALID_LEVEL;
    }
    let Some(dev) = c.read_str(pdev, 16) else { return err::INVALID_ADDRESS };
    let b = dev.as_bytes();
    if b.len() < 2 || b[1] != b':' {
        return err::INVALID_DRIVE;
    }
    let drv = b[0].to_ascii_uppercase().wrapping_sub(b'A');
    let Some(f) = fs::drive(drv) else { return err::INVALID_DRIVE };
    // FSQBUFFER2: iType(u16) cbName(u16) cbFSDName(u16) cbFSAData(u16)
    // szName szFSDName rgFSAData
    let name = alloc::format!("{}:", (b'A' + drv) as char);
    let fsd = f.name();
    // A network drive: FSAT_REMOTEDRV, its \\SERVER\SHARE as the data.
    let remote = f.remote_name();
    let data: Vec<u8> = remote.as_ref().map(|r| r.bytes().chain(core::iter::once(0)).collect()).unwrap_or_default();
    let mut out = Vec::new();
    out.extend_from_slice(&(if remote.is_some() { 4u16 } else { 3 }).to_le_bytes()); // FSAT_REMOTEDRV / FSAT_LOCALDRV
    out.extend_from_slice(&(name.len() as u16).to_le_bytes());
    if c.is16 {
        // DosQFSAttach fills an FSQBUFFER: each length precedes its string.
        out.extend_from_slice(name.as_bytes());
        out.push(0);
        out.extend_from_slice(&(fsd.len() as u16).to_le_bytes());
        out.extend_from_slice(fsd.as_bytes());
        out.push(0);
        out.extend_from_slice(&(data.len() as u16).to_le_bytes());
        out.extend_from_slice(&data);
    } else {
        out.extend_from_slice(&(fsd.len() as u16).to_le_bytes());
        out.extend_from_slice(&(data.len() as u16).to_le_bytes());
        out.extend_from_slice(name.as_bytes());
        out.push(0);
        out.extend_from_slice(fsd.as_bytes());
        out.push(0);
        if data.is_empty() {
            out.push(0);
        }
        out.extend_from_slice(&data);
    }
    let have = if c.is16 { c.read_u16(pcb).map(|v| v as u32) } else { c.read_u32(pcb) }.unwrap_or(0);
    if (have as usize) < out.len() {
        return err::BUFFER_OVERFLOW;
    }
    c.write(buf, &out);
    if c.is16 { c.write_u16(pcb, out.len() as u16) } else { c.write_u32(pcb, out.len() as u32) };
    0
}

// ---- Find ----

pub struct Search {
    results: Vec<FileInfo>,
    next: usize,
    level: u32,
    /// The directory searched (the entries' EAs are read through it).
    dir: FullPath,
}

/// Is this a device's name (NUL, COM1) in a directory that exists, where
/// no file has that name?
fn device_in(p: &FullPath) -> bool {
    let here = || fs::fs_of(p).is_ok_and(|f| f.stat(&p.rel()).is_err() && (p.parts.len() == 1 || f.stat(&p.parent().rel()).is_ok_and(|d| d.is_dir())));
    !p.parts.is_empty() && !p.is_unc() && fs::device_name(p.file_name()).is_some() && here()
}

/// Collect directory entries matching `spec` and the attribute rules.
fn search(c: &Ctx, spec: &str, attrib: u32) -> Result<(Vec<FileInfo>, FullPath), u32> {
    if spec.is_empty() {
        return Err(err::NO_MORE_FILES);
    }
    let p = resolve(c, spec)?;
    let fsys = fs::fs_of(&p)?;
    let pattern = String::from(p.file_name());
    let dir = p.parent();
    let must = (attrib >> 8) & 0x37;
    let allowed = attrib & 0x37;
    let ok = |i: &FileInfo| {
        let special = i.attr & (attr::HIDDEN | attr::SYSTEM | attr::DIRECTORY);
        special & !allowed == 0 && i.attr & must == must
    };
    if pattern.is_empty() {
        return Err(err::NO_MORE_FILES);
    }
    if !path::has_wildcards(&pattern) {
        // \DEV and the devices in it are there on every drive: kLIBC
        // resolves /dev/null (its /dev/nul) a component at a time.
        let dev = p.parts.first().is_some_and(|d| d.eq_ignore_ascii_case("DEV"));
        if dev && p.parts.len() <= 2 && fsys.stat(&p.rel()).is_err() {
            let is_dir = p.parts.len() == 1;
            if is_dir || fs::device_name(&pattern).is_some() {
                let i = FileInfo { name: pattern, attr: if is_dir { attr::DIRECTORY } else { 0 }, ..FileInfo::default() };
                return if ok(&i) { Ok((alloc::vec![i], dir)) } else { Err(err::NO_MORE_FILES) };
            }
        }
        // The devices are in every directory.
        if device_in(&p) {
            let i = FileInfo { name: pattern, ..FileInfo::default() };
            return if ok(&i) { Ok((alloc::vec![i], dir)) } else { Err(err::NO_MORE_FILES) };
        }
        let mut i = fsys.stat(&p.rel()).map_err(|e| if e == err::FILE_NOT_FOUND { err::NO_MORE_FILES } else { e })?;
        if i.name.is_empty() {
            i.name = pattern;
        }
        return if ok(&i) { Ok((alloc::vec![i], dir)) } else { Err(err::NO_MORE_FILES) };
    }
    let mut list = fsys.list(&dir.rel())?;
    // "." and ".." for subdirectories, as OS/2 reports them.
    if !dir.parts.is_empty() && allowed & attr::DIRECTORY != 0 {
        if let Ok(d) = fsys.stat(&dir.rel()) {
            for n in ["..", "."] {
                let mut e = d.clone();
                e.name = String::from(n);
                e.size = 0;
                e.alloc = 0;
                list.insert(0, e);
            }
        }
    }
    let r: Vec<FileInfo> = list.into_iter().filter(|i| path::matches(&pattern, &i.name) && ok(i)).collect();
    if r.is_empty() {
        return Err(err::NO_MORE_FILES);
    }
    Ok((r, dir))
}

/// The EAs of a search result ("." and ".." report none).
fn entry_eas(s: &Search, i: &FileInfo) -> Vec<Ea> {
    if i.ea_size == 0 || i.name == "." || i.name == ".." {
        return Vec::new();
    }
    let p = child(&s.dir, &i.name);
    fs::fs_of(&p).and_then(|f| f.read_eas(&p.rel())).unwrap_or_default()
}

/// Encode entries into the caller's buffer; returns (count, return code).
/// Levels 3 and 13 (FIL_QUERYEASFROMLIST) start the buffer with the
/// caller's EAOP2 naming the EAs to return with each entry.
fn fill(c: &Ctx, s: &mut Search, buf: u32, cb: u32, max: u32) -> Result<(u32, u32), u32> {
    let ea_level = matches!(s.level, 3 | 13);
    let with_eas = ea_level || matches!(s.level, 2 | 12);
    let names = if ea_level { eaop_names(c, buf)? } else { None };
    let (base, room) = if ea_level {
        if cb < 12 {
            return Err(err::BUFFER_OVERFLOW);
        }
        (buf + 12, cb - 12)
    } else {
        (buf, cb)
    };
    let list16 = c.is16 && s.level < 11;
    let mut out: Vec<u8> = Vec::new();
    let mut n = 0u32;
    let mut rc = 0;
    let mut last_off: Option<usize> = None;
    while (s.next < s.results.len()) && n < max {
        let i = &s.results[s.next];
        let name_bytes = super::os2_bytes(&i.name);
        let name = &name_bytes[..];
        let eas = if with_eas { entry_eas(s, i) } else { Vec::new() };
        let cb_list = if eas.is_empty() { 4 } else { ea::list_size(&eas, list16) };
        let list = if ea_level {
            let sel = match &names {
                Some(n) => ea::select(&eas, n),
                None => eas.clone(),
            };
            ea::encode(&sel, list16)
        } else {
            Vec::new()
        };
        let entry = |list: &[u8]| {
            let mut e = Vec::new();
            if !list16 {
                e.extend_from_slice(&0u32.to_le_bytes()); // oNextEntryOffset
            }
            e.extend_from_slice(&status_bytes(i, list16, s.level, cb_list));
            e.extend_from_slice(list);
            e.push(name.len() as u8);
            e.extend_from_slice(name);
            e.push(0);
            // 16-bit callers at levels 11-13 get the 32-bit layout but
            // packed, the next entry right after the name's zero (IBM's
            // 16-bit CMD steps through the buffer that way).
            while !c.is16 && e.len() % 4 != 0 {
                e.push(0);
            }
            e
        };
        let mut e = entry(&list);
        if out.len() + e.len() > room as usize {
            if n != 0 {
                break;
            }
            // The first entry's EAs do not fit: return it with only the
            // size its EA list needs.
            let short = entry(&(list.len() as u32).to_le_bytes());
            if !ea_level || short.len() > room as usize {
                return Err(err::BUFFER_OVERFLOW);
            }
            e = short;
            rc = err::EAS_DIDNT_FIT;
        }
        if !list16 {
            if let Some(lo) = last_off {
                let delta = (out.len() - lo) as u32;
                out[lo..lo + 4].copy_from_slice(&delta.to_le_bytes());
            }
            last_off = Some(out.len());
        }
        out.extend_from_slice(&e);
        s.next += 1;
        n += 1;
        if rc != 0 {
            break;
        }
    }
    if !c.write(base, &out) {
        return Err(err::INVALID_ADDRESS);
    }
    Ok((n, rc))
}

fn find_first(c: &mut Ctx, spec_addr: u32, phdir: u32, attrib: u32, buf: u32, cb: u32, pcount: u32, level: u32) -> u32 {
    if !matches!(level, 1 | 2 | 3 | 11 | 12 | 13) {
        crate::trace!("DosFindFirst: unsupported level {level}");
        return err::INVALID_LEVEL;
    }
    let spec = match read_path(c, spec_addr) {
        Ok(s) => s,
        Err(e) => return e,
    };
    let want = if c.is16 { c.read_u16(pcount).map(|v| v as u32) } else { c.read_u32(pcount) };
    let Some(want) = want else { return err::INVALID_ADDRESS };
    let req = if c.is16 { c.read_u16(phdir).map(|v| if v == 0xffff { u32::MAX } else { v as u32 }) } else { c.read_u32(phdir) };
    let Some(req) = req else { return err::INVALID_ADDRESS };
    let (results, dir) = match search(c, &spec, attrib) {
        Ok(r) => r,
        Err(e) => {
            if c.is16 { c.write_u16(pcount, 0) } else { c.write_u32(pcount, 0) };
            return e;
        }
    };
    let mut s = Search { results, next: 0, level, dir };
    let (n, rc) = match fill(c, &mut s, buf, cb, want.max(1)) {
        Ok(n) => n,
        Err(e) => return e,
    };
    if c.trace {
        crate::trace!("    level {level}, {want} wanted, buffer {cb} bytes: {n} found");
    }
    let h = {
        let mut sr = c.process.searches.lock();
        let h = if req == u32::MAX {
            let mut h = 2;
            while sr.contains_key(&h) {
                h += 1;
            }
            h
        } else {
            1 // HDIR_SYSTEM (or a caller-supplied handle is reused)
        };
        sr.insert(h, Arc::new(crate::sync::Mutex::new(s)));
        h
    };
    if c.is16 {
        c.write_u16(phdir, h as u16);
        c.write_u16(pcount, n as u16);
    } else {
        c.write_u32(phdir, h);
        c.write_u32(pcount, n);
    }
    rc
}

pub fn dos_find_first(c: &mut Ctx) -> u32 {
    // DosFindFirst(pszFileSpec, phdir, flAttribute, pfindbuf, cbBuf, pcFileNames, ulInfoLevel)
    let (a0, a1, a2, a3, a4, a5, a6) = (c.arg(0), c.arg(1), c.arg(2), c.arg(3), c.arg(4), c.arg(5), c.arg(6));
    find_first(c, a0, a1, a2, a3, a4, a5, a6)
}

pub fn dos16_find_first(c: &mut Ctx) -> u32 {
    // DosFindFirst(psz, phdir, usAttr, pffb, cbBuf, pcSearch, ulReserved)
    let (a0, a1, a2, a3, a4, a5) = (c.ptr(0), c.ptr(1), c.arg(2), c.ptr(3), c.arg(4), c.ptr(5));
    find_first(c, a0, a1, a2 & 0x37, a3, a4, a5, 1)
}

pub fn dos16_find_first2(c: &mut Ctx) -> u32 {
    // DosFindFirst2(psz, phdir, usAttr, pBuf, cbBuf, pcSearch, usInfoLevel, ulReserved)
    let (a0, a1, a2, a3, a4, a5, a6) = (c.ptr(0), c.ptr(1), c.arg(2), c.ptr(3), c.arg(4), c.ptr(5), c.arg(6));
    find_first(c, a0, a1, a2 & 0x37, a3, a4, a5, a6)
}

fn find_next(c: &mut Ctx, h: u32, buf: u32, cb: u32, pcount: u32) -> u32 {
    let want = if c.is16 { c.read_u16(pcount).map(|v| v as u32) } else { c.read_u32(pcount) };
    let Some(want) = want else { return err::INVALID_ADDRESS };
    let Some(s) = c.process.searches.lock().get(&h).cloned() else { return err::INVALID_HANDLE };
    let mut s = s.lock();
    let r = if s.next >= s.results.len() { Err(err::NO_MORE_FILES) } else { fill(c, &mut s, buf, cb, want.max(1)) };
    drop(s);
    match r {
        Ok((n, rc)) => {
            if c.is16 { c.write_u16(pcount, n as u16) } else { c.write_u32(pcount, n) };
            rc
        }
        Err(e) => {
            if c.is16 { c.write_u16(pcount, 0) } else { c.write_u32(pcount, 0) };
            e
        }
    }
}

pub fn dos_find_next(c: &mut Ctx) -> u32 {
    let (h, b, cb, pc) = (c.arg(0), c.arg(1), c.arg(2), c.arg(3));
    find_next(c, h, b, cb, pc)
}

pub fn dos16_find_next(c: &mut Ctx) -> u32 {
    let (h, b, cb, pc) = (c.arg(0), c.ptr(1), c.arg(2), c.ptr(3));
    find_next(c, h, b, cb, pc)
}

pub fn dos_find_close(c: &mut Ctx) -> u32 {
    let h = c.arg(0);
    match c.process.searches.lock().remove(&h) {
        Some(_) => 0,
        None => err::INVALID_HANDLE,
    }
}

// ---- Search path ----

pub fn dos_search_path(c: &mut Ctx) -> u32 {
    // DosSearchPath(flSearch, pszPathOrName, pszFilename, pBuf, cbBuf)
    let (flags, ppath, pname, buf, cb) = if c.is16 {
        (c.arg(0), c.ptr(1), c.ptr(2), c.ptr(3), c.arg(4))
    } else {
        (c.arg(0), c.arg(1), c.arg(2), c.arg(3), c.arg(4))
    };
    let Some(name) = c.read_str(pname, path::MAX_PATH) else { return err::INVALID_ADDRESS };
    let Some(mut list) = c.read_str(ppath, 4096) else { return err::INVALID_ADDRESS };
    if flags & 2 != 0 {
        // SEARCH_ENVIRONMENT: the argument names an environment variable.
        match super::doscalls::env_value(c, &list) {
            Some(v) => list = v,
            None => return err::ENVVAR_NOT_FOUND,
        }
    }
    let mut dirs: Vec<String> = Vec::new();
    if flags & 1 != 0 {
        dirs.push(String::from("."));
    }
    dirs.extend(list.split(';').filter(|s| !s.is_empty()).map(String::from));
    for d in dirs {
        let cand = alloc::format!("{}\\{}", d.trim_end_matches('\\'), name);
        if let Ok(p) = resolve(c, &cand) {
            if let Ok(i) = fs::stat(&p) {
                if !i.is_dir() {
                    let full = p.display();
                    if full.len() + 1 > cb as usize {
                        return err::BUFFER_OVERFLOW;
                    }
                    c.write_str(buf, &full);
                    return 0;
                }
            }
        }
    }
    err::FILE_NOT_FOUND
}

pub fn dos_query_htype_any(c: &mut Ctx) -> u32 {
    let Some((t, a)) = htype(c, c.arg(0)) else { return err::INVALID_HANDLE };
    if c.is16 {
        c.write_u16(c.ptr(1), t as u16);
        c.write_u16(c.ptr(2), a as u16);
    } else {
        c.write_u32(c.arg(1), t);
        c.write_u32(c.arg(2), a);
    }
    0
}

/// Build the device handle for the standard handles of a new session.
pub fn console_handles() -> Vec<Option<Handle>> {
    alloc::vec![Some(Handle::Con), Some(Handle::Con), Some(Handle::Con)]
}

pub fn device_handle(d: Device) -> Handle {
    Handle::device(d)
}

// ---- Pipes ----

fn make_pipe(c: &Ctx, size: u32) -> Result<(u32, u32), u32> {
    let (r, w) = crate::pipe::create(size as usize);
    let hr = add(c, Handle::Pipe(r))?;
    let hw = match add(c, Handle::Pipe(w)) {
        Ok(h) => h,
        Err(e) => {
            c.process.handles.lock()[hr as usize] = None;
            return Err(e);
        }
    };
    Ok((hr, hw))
}

pub fn dos_create_pipe(c: &mut Ctx) -> u32 {
    match make_pipe(c, c.arg(2)) {
        Ok((r, w)) => {
            c.write_u32(c.arg(0), r);
            c.write_u32(c.arg(1), w);
            0
        }
        Err(e) => e,
    }
}

pub fn dos16_make_pipe(c: &mut Ctx) -> u32 {
    match make_pipe(c, c.arg(2)) {
        Ok((r, w)) => {
            c.write_u16(c.ptr(0), r as u16);
            c.write_u16(c.ptr(1), w as u16);
            0
        }
        Err(e) => e,
    }
}

/// Apply a wildcard edit string to a file name component (the target of
/// `COPY *.TXT *.BAK`): `?` takes the source character at that position,
/// `*` the source up to the edit string's next character, `.` moves to
/// the source's next extension.
pub fn edit_name(src: &[u8], edit: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    for (k, &ch) in edit.iter().enumerate() {
        match ch {
            b'?' => {
                if i < src.len() && src[i] != b'.' {
                    out.push(src[i]);
                    i += 1;
                }
            }
            b'*' => {
                let stop = match edit.get(k + 1) {
                    None => src.len(),
                    Some(b'.') => src[i..].iter().rposition(|&c| c == b'.').map_or(src.len(), |p| i + p),
                    Some(&n) => src[i..].iter().position(|&c| c.eq_ignore_ascii_case(&n)).map_or(src.len(), |p| i + p),
                };
                out.extend_from_slice(&src[i..stop]);
                i = stop;
            }
            b'.' => {
                while i < src.len() && src[i] != b'.' {
                    i += 1;
                }
                if i < src.len() {
                    i += 1;
                }
                out.push(b'.');
            }
            c => {
                out.push(c);
                if i < src.len() && src[i] != b'.' {
                    i += 1;
                }
            }
        }
    }
    while out.last() == Some(&b'.') {
        out.pop();
    }
    out
}

/// DosEditName(level, pszSource, pszEdit, pszTarget, cbTarget)
pub fn dos_edit_name(c: &mut Ctx) -> u32 {
    let (level, ps, pe, pt, cb) =
        if c.is16 { (c.arg(0), c.ptr(1), c.ptr(2), c.ptr(3), c.arg(4)) } else { (c.arg(0), c.arg(1), c.arg(2), c.arg(3), c.arg(4)) };
    if level != 1 {
        return err::INVALID_PARAMETER;
    }
    let (Some(s), Some(e)) = (c.read_str(ps, 260), c.read_str(pe, 260)) else { return err::INVALID_ADDRESS };
    let last = |x: &str| -> Vec<u8> { super::os2_bytes(x.rsplit(['\\', '/', ':']).next().unwrap_or("")) };
    let mut t = edit_name(&last(&s), &last(&e));
    if t.len() + 1 > cb as usize {
        return err::BUFFER_OVERFLOW;
    }
    t.push(0);
    if c.write(pt, &t) { 0 } else { err::INVALID_ADDRESS }
}

// ---- Extended attributes ----

/// The GEA and FEA list addresses of an EAOP/EAOP2 at `eaop` (16:16
/// pointers converted when `ptr16`).
fn eaop_lists(c: &Ctx, eaop: u32, ptr16: bool) -> Result<(u32, u32), u32> {
    let g = c.read_u32(eaop).ok_or(err::INVALID_ADDRESS)?;
    let f = c.read_u32(eaop.wrapping_add(4)).ok_or(err::INVALID_ADDRESS)?;
    if ptr16 { Ok((c.far16_to_flat(g), c.far16_to_flat(f))) } else { Ok((g, f)) }
}

/// A caller's GEA/FEA list: cbList bytes.
fn read_list(c: &Ctx, addr: u32) -> Result<Vec<u8>, u32> {
    let cb = c.read_u32(addr).ok_or(err::INVALID_ADDRESS)?;
    if cb < 4 {
        return Err(err::EA_LIST_INCONSISTENT);
    }
    if cb > 0x2_0000 {
        return Err(err::EA_LIST_TOO_LONG);
    }
    c.read_vec(addr, cb).ok_or(err::INVALID_ADDRESS)
}

/// The EAs to set from the FEA list of the EAOP at `eaop`. A malformed
/// list stores the offset of the bad entry in oError.
fn eaop_changes(c: &Ctx, eaop: u32, ptr16: bool, list16: bool) -> Result<Vec<Ea>, u32> {
    let (_, pfea) = eaop_lists(c, eaop, ptr16)?;
    if pfea == 0 {
        return Ok(Vec::new());
    }
    let raw = read_list(c, pfea)?;
    ea::parse(&raw, list16).map_err(|e| {
        c.write_u32(eaop.wrapping_add(8), e.offset);
        e.code
    })
}

/// The names requested by the GEA list of the EAOP at `eaop` (None: all).
fn eaop_names(c: &Ctx, eaop: u32) -> Result<Option<Vec<Vec<u8>>>, u32> {
    let (pgea, _) = eaop_lists(c, eaop, c.is16)?;
    if pgea == 0 {
        return Ok(None);
    }
    let raw = read_list(c, pgea)?;
    ea::parse_gea(&raw, c.is16).map(Some).map_err(|e| {
        c.write_u32(eaop.wrapping_add(8), e.offset);
        e.code
    })
}

/// Answer an EA query (info level 3, or 4 for all EAs) into the FEA
/// list of the EAOP at `eaop`, whose cbList says how much room it has.
fn query_eas(c: &Ctx, eas: &[Ea], all: bool, eaop: u32) -> u32 {
    let names = if all { None } else {
        match eaop_names(c, eaop) {
            Ok(n) => n,
            Err(e) => return e,
        }
    };
    let selected = match &names {
        Some(n) => ea::select(eas, n),
        None => eas.to_vec(),
    };
    let pfea = match eaop_lists(c, eaop, c.is16) {
        Ok((_, f)) => f,
        Err(e) => return e,
    };
    let Some(room) = c.read_u32(pfea) else { return err::INVALID_ADDRESS };
    let out = ea::encode(&selected, c.is16);
    if out.len() > room as usize {
        return err::BUFFER_OVERFLOW;
    }
    if c.write(pfea, &out) { 0 } else { err::INVALID_ADDRESS }
}

/// DosEnumAttribute(ulRefType, pvFile, ulEntry, pvBuf, cbBuf, pulCount,
/// ulInfoLevel): the EAs of a file (by handle or path) from entry ulEntry
/// (1-based) on, without their values: DENA2 records (DENA1 for 16-bit
/// callers). *pulCount is the number wanted (-1: all) and returned.
pub fn dos_enum_attribute(c: &mut Ctx) -> u32 {
    let (reftype, pfile, entry, buf, cb, pcount, level) = if c.is16 {
        (c.arg(0), c.arg(1), c.arg(2), c.ptr(3), c.arg(4), c.ptr(5), c.arg(6))
    } else {
        (c.arg(0), c.arg(1), c.arg(2), c.arg(3), c.arg(4), c.arg(5), c.arg(6))
    };
    if level != 1 {
        return err::INVALID_LEVEL;
    }
    let eas = match reftype {
        // ENUMEA_REFTYPE_FHANDLE: pvFile points at the handle.
        0 => {
            let p = if c.is16 { c.far16_to_flat(pfile) } else { pfile };
            let hf = if c.is16 { c.read_u16(p).map(u32::from) } else { c.read_u32(p) };
            let Some(hf) = hf else { return err::INVALID_ADDRESS };
            match get(c, hf) {
                Some(Handle::File(f)) => f.file.read_eas(),
                Some(_) => Ok(Vec::new()),
                None => return err::INVALID_HANDLE,
            }
        }
        // ENUMEA_REFTYPE_PATH
        1 => {
            let p = if c.is16 { c.far16_to_flat(pfile) } else { pfile };
            let name = match read_path(c, p) {
                Ok(n) => n,
                Err(e) => return e,
            };
            let path = match resolve(c, &name) {
                Ok(p) => p,
                Err(e) => return e,
            };
            fs::fs_of(&path).and_then(|f| f.stat(&path.rel()).and_then(|_| f.read_eas(&path.rel())))
        }
        _ => return err::INVALID_PARAMETER,
    };
    let eas = match eas {
        Ok(e) => e,
        Err(e) => return e,
    };
    let Some(want) = c.read_u32(pcount) else { return err::INVALID_ADDRESS };
    if entry == 0 {
        return err::INVALID_PARAMETER;
    }
    let from = (entry as usize - 1).min(eas.len());
    let take = (want as usize).min(eas.len() - from);
    let (out, n) = ea::encode_dena(&eas[from..from + take], c.is16, cb as usize);
    if n == 0 && take > 0 {
        return err::BUFFER_OVERFLOW;
    }
    if !c.write_u32(pcount, n as u32) || (!out.is_empty() && !c.write(buf, &out)) {
        return err::INVALID_ADDRESS;
    }
    0
}

// ---- DosCopy ----

const DCPY_EXISTING: u32 = 1;
const DCPY_APPEND: u32 = 2;
const DCPY_FAILEAS: u32 = 4;

/// Copy the EAs of `src` to `dst` (replacing those it had). A target
/// that cannot hold EAs is acceptable unless DCPY_FAILEAS is set or the
/// source has critical (NEEDEA) EAs.
fn copy_eas(sfs: &dyn fs::FileSystem, src: &FullPath, dfs: &dyn fs::FileSystem, dst: &FullPath, opt: u32) -> Result<(), u32> {
    let eas = sfs.read_eas(&src.rel())?;
    match dfs.write_eas(&dst.rel(), &eas) {
        Ok(()) => Ok(()),
        Err(e) if e == err::EAS_NOT_SUPPORTED => {
            if eas.is_empty() {
                Ok(())
            } else if opt & DCPY_FAILEAS != 0 {
                Err(e)
            } else if eas.iter().any(|x| x.flags & ea::FEA_NEEDEA != 0) {
                Err(err::NEED_EAS_FOUND)
            } else {
                Ok(())
            }
        }
        Err(e) if eas.is_empty() && e == err::ACCESS_DENIED => Ok(()),
        Err(e) => Err(e),
    }
}

fn child(p: &FullPath, name: &str) -> FullPath {
    let mut c = p.clone();
    c.parts.push(String::from(name));
    c
}

/// Copy a file or a directory tree.
pub fn copy_path(src: &FullPath, dst: &FullPath, opt: u32) -> Result<(), u32> {
    copy_reporting(src, dst, opt, &mut |_| true)
}

/// [`copy_path`] that calls `report` with the bytes of the current file
/// copied so far, after each piece. When it returns false, the copy ends
/// with ERROR_INTERRUPT and the file it was making is deleted (one that
/// was appended to gets its old size back).
/// Something writes to the file with this upper-case path without a handle
/// (api/filelock.rs, "Watches").
struct Changing(String);

impl Changing {
    fn new(key: String) -> Changing {
        super::filelock::path_changed(&key);
        Changing(key)
    }
}

impl Drop for Changing {
    fn drop(&mut self) {
        super::filelock::path_changed(&self.0);
    }
}

fn copy_reporting(src: &FullPath, dst: &FullPath, opt: u32, report: &mut dyn FnMut(u64) -> bool) -> Result<(), u32> {
    let sfs = fs::fs_of(src)?;
    let dfs = fs::fs_of(dst)?;
    let info = sfs.stat(&src.rel())?;
    if info.is_dir() {
        match dfs.stat(&dst.rel()) {
            Ok(d) if d.is_dir() => {}
            Ok(_) => return Err(err::ACCESS_DENIED),
            Err(_) => {
                dfs.mkdir(&dst.rel())?;
                super::fslog::note(super::fslog::ADDED, dst);
            }
        }
        if !src.parts.is_empty() && !dst.parts.is_empty() {
            copy_eas(sfs.as_ref(), src, dfs.as_ref(), dst, opt)?;
        }
        for e in sfs.list(&src.rel())? {
            if e.name == "." || e.name == ".." || crate::keychain::protected(&child(src, &e.name)) {
                continue;
            }
            copy_reporting(&child(src, &e.name), &child(dst, &e.name), opt, report)?;
        }
        return Ok(());
    }
    // DosCopy reads and writes through handles of its own, which other
    // processes' byte-range locks stop (api/filelock.rs).
    let key = |p: &FullPath| p.display().to_ascii_uppercase();
    if super::filelock::path_blocked(&key(src), 0, info.size, false) {
        return Err(super::filelock::ERROR_LOCK_VIOLATION);
    }
    let from = sfs.open_mode(&src.rel(), mode::READONLY | mode::DENYNONE)?;
    let existing = dfs.stat(&dst.rel()).ok();
    if let Some(d) = existing.as_ref().filter(|d| !d.is_dir()) {
        let at = if opt & DCPY_APPEND != 0 { d.size } else { 0 };
        if super::filelock::path_blocked(&key(dst), at, info.size, true) {
            return Err(super::filelock::ERROR_LOCK_VIOLATION);
        }
    }
    if existing.as_ref().is_some_and(|d| d.is_dir()) {
        return copy_reporting(src, &child(dst, src.file_name()), opt, report);
    }
    // (Told at the end, and at the beginning for those that read meanwhile.)
    let _told = existing.is_some().then(|| Changing::new(key(dst)));
    let (to, mut at) = match existing {
        Some(_) if opt & DCPY_APPEND != 0 => {
            let f = dfs.open(&dst.rel())?;
            let n = f.size();
            (f, n)
        }
        Some(d) if opt & DCPY_EXISTING != 0 => {
            if d.attr & attr::READONLY != 0 {
                return Err(err::ACCESS_DENIED);
            }
            let f = dfs.open(&dst.rel())?;
            f.set_size(0)?;
            (f, 0)
        }
        Some(_) => return Err(err::ACCESS_DENIED),
        None => {
            let f = dfs.create(&dst.rel(), info.attr & 0x27)?;
            super::fslog::note(super::fslog::ADDED, dst);
            (f, 0)
        }
    };
    let start = at;
    let mut buf = alloc::vec![0u8; 0x10000];
    let mut off = 0u64;
    loop {
        let n = from.read(off, &mut buf)?;
        if n == 0 {
            break;
        }
        to.write(at, &buf[..n])?;
        off += n as u64;
        at += n as u64;
        if !report(off) {
            if opt & DCPY_APPEND != 0 && start != 0 {
                to.set_size(start)?;
            } else {
                // A read-only file could not be deleted.
                let _ = to.set_info(&SetInfo { attr: Some(0), ..Default::default() });
                drop(to);
                dfs.delete(&dst.rel())?;
            }
            return Err(err::INTERRUPT);
        }
    }
    if opt & DCPY_APPEND == 0 {
        copy_eas(sfs.as_ref(), src, dfs.as_ref(), dst, opt)?;
    }
    super::fslog::note(super::fslog::MODIFIED, dst);
    let _ = to.set_info(&SetInfo {
        attr: Some(info.attr & 0x27),
        created: Some(info.created),
        accessed: Some(info.accessed),
        modified: Some(info.modified),
    });
    to.flush()
}

/// DosCopy(pszSource, pszTarget, ulOptions)
pub fn dos_copy(c: &mut Ctx) -> u32 {
    copy_call(c, &mut |_, _| true)
}

/// Rs2CopyFile(pszSource, pszTarget, ulOptions, PULONG pState) (RS2API
/// 640): DosCopy that another thread can watch and stop. pState[0] is set
/// to the KB of the current file copied so far; when pState[1] is not 0,
/// the copy ends with ERROR_INTERRUPT and leaves no part of that file.
pub fn rs2_copy_file(c: &mut Ctx) -> u32 {
    let state = c.arg(3);
    if c.read_u32(state).is_none() || c.read_u32(state.wrapping_add(4)).is_none() {
        return err::INVALID_ADDRESS;
    }
    let mut rested = 0u64;
    copy_call(c, &mut |c, done| {
        c.write_u32(state, (done >> 10) as u32);
        // Files in the cache copy without ever waiting, with interrupts
        // off: let the watching thread run now and then.
        if done < rested || done - rested >= 4 << 20 {
            rested = done;
            crate::task::sched::sleep_ms(1);
        }
        c.read_u32(state.wrapping_add(4)) == Some(0)
    })
}

fn copy_call(c: &Ctx, report: &mut dyn FnMut(&Ctx, u64) -> bool) -> u32 {
    let (ps, pd, opt) = if c.is16 { (c.ptr(0), c.ptr(1), c.arg(2)) } else { (c.arg(0), c.arg(1), c.arg(2)) };
    let (src, dst) = match (read_path(c, ps), read_path(c, pd)) {
        (Ok(s), Ok(d)) => (s, d),
        (Err(e), _) | (_, Err(e)) => return e,
    };
    if path::has_wildcards(&src) || path::has_wildcards(&dst) {
        return err::INVALID_NAME;
    }
    let (s, d) = match (resolve(c, &src), resolve(c, &dst)) {
        (Ok(s), Ok(d)) => (s, d),
        (Err(e), _) | (_, Err(e)) => return e,
    };
    if super::tracing() {
        crate::trace!("    copy {} -> {}", s.display(), d.display());
    }
    copy_reporting(&s, &d, opt, &mut |done| report(c, done)).err().unwrap_or(0)
}

/// DosReplaceModule(pszOld, pszNew, pszBackup): modules are not locked
/// while in use here, so this is a copy (with an optional backup first).
pub fn dos_replace_module(c: &mut Ctx) -> u32 {
    let (pold, pnew, pbak) = (c.arg(0), c.arg(1), c.arg(2));
    let old = match read_path(c, pold).and_then(|n| resolve(c, &n)) {
        Ok(p) => p,
        Err(e) => return e,
    };
    if pbak != 0 {
        let bak = match read_path(c, pbak).and_then(|n| resolve(c, &n)) {
            Ok(p) => p,
            Err(e) => return e,
        };
        if let Err(e) = copy_path(&old, &bak, DCPY_EXISTING) {
            return e;
        }
    }
    if pnew == 0 {
        return 0;
    }
    let new = match read_path(c, pnew).and_then(|n| resolve(c, &n)) {
        Ok(p) => p,
        Err(e) => return e,
    };
    copy_path(&new, &old, DCPY_EXISTING).err().unwrap_or(0)
}
