//! Files, directories and paths on DosOpen and friends.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::handles::{self, Obj, INVALID_HANDLE_VALUE};
use crate::text::{from_wide, to_wide};
use crate::time::{ft_from_os2, get_ft, os2_from_ft, put_ft};
use crate::Global;
use crate::{cstr, err, fail, put_str, put_wstr, set_error, win_error, wstr, z, FALSE, TRUE};

unsafe extern "C" {
    #[link_name = "DOSCALLS.254"]
    fn DosResetBuffer(hf: u32) -> u32;
}

const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const GENERIC_ALL: u32 = 0x1000_0000;
const FILE_SHARE_READ: u32 = 1;
const FILE_SHARE_WRITE: u32 = 2;

const CREATE_NEW: u32 = 1;
const CREATE_ALWAYS: u32 = 2;
const OPEN_EXISTING: u32 = 3;
const OPEN_ALWAYS: u32 = 4;
const TRUNCATE_EXISTING: u32 = 5;

pub const FILE_ATTRIBUTE_DIRECTORY: u32 = 0x10;
pub const FILE_ATTRIBUTE_NORMAL: u32 = 0x80;
pub const INVALID_FILE_ATTRIBUTES: u32 = 0xffff_ffff;

const ERROR_OPEN_FAILED: u32 = 110;

/// Windows attributes from OS/2's (the same bits), NORMAL for none.
fn win_attr(a: u32) -> u32 {
    let a = a & 0x37;
    if a == 0 { FILE_ATTRIBUTE_NORMAL } else { a }
}

/// A path for OS/2: '/' becomes '\', a trailing '\' of a directory
/// (not a root) goes, and short names (PROGRA~1) become their long ones.
pub fn os2_path(p: &[u8]) -> Vec<u8> {
    // \\.\pipe\NAME: an OS/2 named pipe.
    if let Some(n) = crate::ipc::pipe_name(p) {
        return n;
    }
    if let Some(l) = admin_share(p) {
        return os2_path(&l);
    }
    // \\?\C:\DIR and \\?\UNC\HOST\SHARE, Windows' paths of any length.
    if let Some(rest) = p.strip_prefix(b"\\\\?\\") {
        if rest.len() >= 2 && rest[0].is_ascii_alphabetic() && rest[1] == b':' {
            return os2_path(rest);
        }
        if rest.len() > 4 && rest[..4].eq_ignore_ascii_case(b"UNC\\") {
            return os2_path(&[b"\\\\", &rest[4..]].concat());
        }
    }
    if let Some((d, rest)) = crate::extra::volume_drive(p) {
        let mut l = alloc::vec![d, b':'];
        l.extend_from_slice(rest);
        return os2_path(&l);
    }
    let mut v: Vec<u8> = p.iter().map(|&c| if c == b'/' { b'\\' } else { c }).collect();
    while v.len() > 1 && v.ends_with(b"\\") && !(v.len() == 3 && v[1] == b':') {
        v.pop();
    }
    let v = etc_alias(crate::shortname::expand(v));
    let v = crate::process::system_dll(&v).unwrap_or(v);
    crate::fonts::wanted(&v);
    v
}

/// The local path of one of this computer's administrative shares, which
/// Windows always has: \\HOST\D$\DIR is D:\DIR and \\HOST\ADMIN$ the
/// Windows directory (Oracle's installer copies its checks there).
fn admin_share(p: &[u8]) -> Option<Vec<u8>> {
    let s: Vec<u8> = p.iter().map(|&c| if c == b'/' { b'\\' } else { c }).collect();
    let rest = s.strip_prefix(b"\\\\")?;
    let i = rest.iter().position(|&c| c == b'\\')?;
    let (host, tail) = (&rest[..i], &rest[i + 1..]);
    let n = tail.iter().position(|&c| c == b'\\').unwrap_or(tail.len());
    let (share, dir) = (&tail[..n], &tail[n..]);
    let mut root = match share {
        [d, b'$'] if d.is_ascii_alphabetic() => alloc::vec![d.to_ascii_uppercase(), b':'],
        s if s.eq_ignore_ascii_case(b"ADMIN$") => crate::misc::windows_dir(),
        _ => return None,
    };
    let me = crate::process::env_get(b"HOSTNAME").unwrap_or_else(|| b"RS2".to_vec());
    if !host.eq_ignore_ascii_case(&me) && !host.eq_ignore_ascii_case(b"localhost") && host != b"127.0.0.1" {
        return None;
    }
    root.extend_from_slice(if dir.is_empty() && root.len() == 2 { b"\\" } else { dir });
    Some(root)
}

/// Windows' TCP/IP files (services, hosts, protocol, networks) are in
/// the system directory's drivers\etc; rs2's, as OS/2's, in %ETC%
/// (\MPTN\ETC on the boot drive). The one folder is the other, so what
/// an installer adds there (InterBase's gds_db port) is what rs2's
/// getservbyname reads.
fn etc_alias(v: Vec<u8>) -> Vec<u8> {
    let win = crate::misc::windows_dir();
    let up = v.to_ascii_uppercase();
    let rest = [&b"\\DRIVERS\\ETC"[..], b"\\SYSTEM32\\DRIVERS\\ETC"].iter().find_map(|tail| {
        let mut pre = win.to_ascii_uppercase();
        pre.extend_from_slice(tail);
        (up.starts_with(&pre) && (up.len() == pre.len() || up[pre.len()] == b'\\')).then(|| v[pre.len()..].to_vec())
    });
    let Some(rest) = rest else { return v };
    let mut d = crate::process::env_get(b"ETC").filter(|e| e.len() > 2 && e[1] == b':').unwrap_or_else(|| {
        let mut d = alloc::vec![b'A' + boot_drive() as u8 - 1];
        d.extend_from_slice(b":\\MPTN\\ETC");
        d
    });
    while d.ends_with(b"\\") {
        d.pop();
    }
    d.extend_from_slice(&rest);
    d
}

fn device(name: &[u8]) -> Option<u32> {
    let up = name.to_ascii_uppercase();
    match &up[..] {
        b"CONIN$" => Some(0),
        b"CONOUT$" => Some(1),
        _ => None,
    }
}

/// CONIN$ and CONOUT$: the console, whatever the standard handles are.
unsafe fn open_console(input: bool, sa: *const u32) -> usize {
    if crate::console::session().is_none() {
        return fail(err::INVALID_HANDLE, crate::handle(INVALID_HANDLE_VALUE));
    }
    let inherit = !sa.is_null() && unsafe { (sa as *const usize).add(2).read() as u32 } != 0;
    let mode = 0x42 | if inherit { 0 } else { 0x80 };
    let (mut hf, mut action) = (0u32, 0u32);
    if unsafe { os2::DosOpen(b"CON\0".as_ptr(), &mut hf, &mut action, 0, 0, 1, mode, core::ptr::null_mut()) } != 0 {
        return fail(err::INVALID_HANDLE, crate::handle(INVALID_HANDLE_VALUE));
    }
    if input {
        crate::console::input(hf);
    }
    let h = handles::add(Obj::File { hf });
    if inherit {
        handles::set_inherit(h, true);
    }
    crate::handle(h)
}

/// W32FILE=1 in the environment: every CreateFile that fails on the
/// serial log, with its path and error.
pub fn file_trace() -> bool {
    static ON: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(2);
    let v = ON.load(core::sync::atomic::Ordering::Relaxed);
    if v != 2 {
        return v == 1;
    }
    // (Not GetEnvironmentVariableA: it sets the last error, which the
    // traced call has just set.)
    let mut p: *const u8 = core::ptr::null();
    let on = unsafe { os2::DosScanEnv(b"W32FILE\0".as_ptr(), &mut p) } == 0 && !p.is_null() && unsafe { *p } != b'0';
    ON.store(on as u8, core::sync::atomic::Ordering::Relaxed);
    on
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateFileA(name: *const u8, access: u32, share: u32, sa: *const u32, disposition: u32, flags: u32, _template: u32) -> usize {
    let n = unsafe { cstr(name) };
    if n.is_empty() {
        return fail(err::PATH_NOT_FOUND, crate::handle(INVALID_HANDLE_VALUE));
    }
    if let Some(std) = device(n) {
        return unsafe { open_console(std == 0, sa) };
    }
    let open_flags = match disposition {
        CREATE_NEW => 0x10,
        CREATE_ALWAYS => 0x12,
        OPEN_EXISTING => 0x01,
        OPEN_ALWAYS => 0x11,
        TRUNCATE_EXISTING => 0x02,
        _ => return fail(err::INVALID_PARAMETER, crate::handle(INVALID_HANDLE_VALUE)),
    };
    let rw = access & (GENERIC_READ | GENERIC_ALL) != 0 || access & 1 != 0;
    // (FILE_WRITE_DATA, FILE_APPEND_DATA)
    let ww = access & (GENERIC_WRITE | GENERIC_ALL) != 0 || access & 6 != 0;
    let mut mode = match (rw, ww) {
        (_, false) => 0,
        (false, true) => 1,
        (true, true) => 2,
    };
    // Without access to the data the sharing does not count, and it keeps
    // nobody out (Python's os.stat opens files so).
    let share = if access & 0xf000_0007 == 0 { FILE_SHARE_READ | FILE_SHARE_WRITE } else { share };
    mode |= match share & (FILE_SHARE_READ | FILE_SHARE_WRITE) {
        0 => 0x10,
        FILE_SHARE_READ => 0x20,
        FILE_SHARE_WRITE => 0x30,
        _ => 0x40,
    };
    // Windows handles are not inherited unless the security attributes
    // say so (bInheritHandle, after the size and a pointer).
    let inherit = !sa.is_null() && unsafe { (sa as *const usize).add(2).read() as u32 } != 0;
    if !inherit {
        mode |= 0x80;
    }
    // FILE_FLAG_WRITE_THROUGH
    if flags & 0x8000_0000 != 0 {
        mode |= 0x4000;
    }
    let attr = flags & 0x27;
    let path = z(&os2_path(n));
    let (mut hf, mut action) = (0u32, 0u32);
    let rc = unsafe { os2::DosOpen(path.as_ptr(), &mut hf, &mut action, 0, attr, open_flags, mode, core::ptr::null_mut()) };
    // A directory opens with FILE_FLAG_BACKUP_SEMANTICS (for its times and
    // attributes); OS/2 has no handles of directories.
    if rc != 0 && flags & 0x0200_0000 != 0 && matches!(disposition, OPEN_EXISTING | OPEN_ALWAYS) && path_status(n).is_ok_and(|b| u32_at(&b, 20) & FILE_ATTRIBUTE_DIRECTORY != 0) {
        set_error(0);
        return crate::handle(handles::add(Obj::Dir(alloc::sync::Arc::new(full_path(&path[..path.len() - 1])))));
    }
    // Without any access a file opens whoever has it open and however
    // they share it, for its times, size and index (MSPDBSRV.EXE tells
    // program databases apart by that).
    if rc == 32 && access & 0xf000_0007 == 0 && disposition == OPEN_EXISTING && path_status(n).is_ok() {
        set_error(0);
        return crate::handle(handles::add(Obj::Dir(alloc::sync::Arc::new(full_path(&path[..path.len() - 1])))));
    }
    if rc != 0 {
        let e = match (rc, disposition) {
            (ERROR_OPEN_FAILED, CREATE_NEW) => err::FILE_EXISTS,
            (ERROR_OPEN_FAILED, _) => err::FILE_NOT_FOUND,
            (r, d) => path_error(&path, r, matches!(d, CREATE_NEW | CREATE_ALWAYS | OPEN_ALWAYS)),
        };
        if file_trace() {
            crate::trace(alloc::format!("w32: CreateFile {} (access {access:#x}, disposition {disposition}) failed: OS/2 {rc}, error {e}", core::str::from_utf8(n).unwrap_or("?")).as_bytes());
        }
        return fail(e, crate::handle(INVALID_HANDLE_VALUE));
    }
    // OPEN_ALWAYS and CREATE_ALWAYS say whether the file was there.
    let existed = action == 1 || action == 3;
    set_error(if existed && (disposition == OPEN_ALWAYS || disposition == CREATE_ALWAYS) { err::ALREADY_EXISTS } else { 0 });
    let h = handles::add(Obj::File { hf });
    if inherit {
        handles::set_inherit(h, true);
    }
    // FILE_APPEND_DATA without FILE_WRITE_DATA
    if ww && access & (GENERIC_WRITE | GENERIC_ALL | 2) == 0 {
        append_only(hf);
    }
    // FILE_FLAG_DELETE_ON_CLOSE
    if flags & 0x0400_0000 != 0 {
        set_doomed(h, true);
    }
    // FILE_FLAG_OVERLAPPED
    if flags & 0x4000_0000 != 0 && GetFileType(crate::handle(h) as u32) == 3 {
        crate::overlapped::register(hf);
    }
    if file_trace() {
        crate::trace(alloc::format!("w32: CreateFile {} (access {access:#x}, disposition {disposition}) -> {h:#x}", core::str::from_utf8(n).unwrap_or("?")).as_bytes());
    }
    crate::handle(h)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateFileW(name: *const u16, access: u32, share: u32, sa: *const u32, disposition: u32, flags: u32, template: u32) -> usize {
    let n = z(&from_wide(unsafe { wstr(name) }));
    unsafe { CreateFileA(n.as_ptr(), access, share, sa, disposition, flags, template) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ReadFile(h: u32, buf: *mut u8, n: u32, read: *mut u32, ov: usize) -> i32 {
    let Some(hf) = handles::file(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    if crate::overlapped::is(hf) {
        return crate::overlapped::read(hf, buf, n, read, ov);
    }
    if crate::console::is_console(hf) && crate::console::is_input(hf) {
        return unsafe { crate::console::read_line(buf, n, read) };
    }
    let at = unsafe { at_offset(hf, ov as usize) };
    let mut got = 0u32;
    let mut rc = unsafe { os2::DosRead(hf, buf, n, &mut got) };
    drop(at);
    // A named pipe whose other end is closed.
    if rc == 0 && got == 0 && n != 0 && GetFileType(h) == 3 && crate::overlapped::broken(hf) {
        rc = 109;
    }
    if !read.is_null() {
        unsafe { *read = got };
    }
    // With an OVERLAPPED the end of a file is an error, not 0 bytes.
    if ov != 0 && rc == 0 && got == 0 && n != 0 && GetFileType(h) == 1 {
        unsafe { overlapped_at_once(hf, ov, err::HANDLE_EOF, 0) };
        return fail(err::HANDLE_EOF, FALSE);
    }
    unsafe { overlapped_at_once(hf, ov, rc, got) };
    // A broken pipe is the end of the data (ERROR_BROKEN_PIPE 109).
    if rc == 109 {
        return fail(109, FALSE);
    }
    if rc != 0 { fail(win_error(rc), FALSE) } else { TRUE }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WriteFile(h: u32, buf: *const u8, n: u32, written: *mut u32, ov: usize) -> i32 {
    let Some(hf) = handles::file(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    if crate::overlapped::is(hf) {
        return crate::overlapped::write(hf, buf, n, written, ov);
    }
    let at = if is_append_only(hf) { Some(at_end(hf)) } else { unsafe { at_offset(hf, ov as usize) } };
    let mut done = 0u32;
    let rc = if n == 0 { 0 } else { unsafe { crate::console::write(hf, buf, n, &mut done) } };
    drop(at);
    if !written.is_null() {
        unsafe { *written = done };
    }
    unsafe { overlapped_at_once(hf, ov, rc, done) };
    if rc != 0 { fail(win_error(rc), FALSE) } else { TRUE }
}

/// OVERLAPPED: Internal and InternalHigh are as wide as pointers, then
/// Offset and OffsetHigh (this word of 32 bits), and hEvent (this word as
/// wide as a pointer).
const OV_OFFSET: usize = 2 * size_of::<usize>() / 4;
pub const OV_EVENT: usize = 2 + 8 / size_of::<usize>();

/// ReadFileEx and WriteFileEx: the transfer is done now, the completion
/// routine called in the thread's next alertable wait. Their OVERLAPPED's
/// hEvent is the program's own.
unsafe fn with_completion(ov: *mut u32, done: u32, f: impl FnOnce(*mut u32) -> i32) -> i32 {
    if ov.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let mut n = 0;
    unsafe {
        let event = (ov as *mut usize).add(OV_EVENT);
        let ev = event.replace(0);
        let r = f(&mut n);
        event.write(ev);
        if r == FALSE {
            return r;
        }
    }
    crate::sync::queue_completion(done as usize, 0, n, ov as usize);
    crate::set_error(0);
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ReadFileEx(h: u32, buf: *mut u8, n: u32, ov: *mut u32, done: usize) -> i32 {
    if let Some(hf) = handles::file(h).filter(|&hf| crate::overlapped::is(hf) && !ov.is_null()) {
        return crate::overlapped::with_routine(false, hf, buf as usize, n, ov as usize, done);
    }
    unsafe { with_completion(ov, done as u32, |got| ReadFile(h, buf, n, got, ov as usize)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WriteFileEx(h: u32, buf: *const u8, n: u32, ov: *mut u32, done: usize) -> i32 {
    if let Some(hf) = handles::file(h).filter(|&hf| crate::overlapped::is(hf) && !ov.is_null()) {
        return crate::overlapped::with_routine(true, hf, buf as usize, n, ov as usize, done);
    }
    unsafe { with_completion(ov, done as u32, |got| WriteFile(h, buf, n, got, ov as usize)) }
}

unsafe extern "C" {
    #[link_name = "DOSCALLS.988"]
    fn DosSetFilePtrL(hf: u32, off: i64, method: u32, actual: *mut i64) -> u32;
}

/// ReadFile and WriteFile with an OVERLAPPED (Offset +8, OffsetHigh +12):
/// the transfer is at its offset (positioned I/O; rs2's file handles are
/// synchronous, so it is done when the call returns). Not for pipes and
/// devices, which have no position.
///
/// The seek and the transfer are two calls, so the returned guard holds
/// POSITIONED until the transfer is done: without it two threads' positioned
/// I/O on one handle interleave and one reads or writes at the other's
/// offset (Firebird's server reads and writes database pages so from its
/// worker, cache-writer and garbage-collector threads, and lost pages as
/// "Table unknown" and "BLOB not found").
unsafe fn at_offset(hf: u32, ov: usize) -> Option<crate::LockGuard<'static>> {
    if ov == 0 {
        return None;
    }
    let g = POSITIONED.lock();
    let p = ov as *const u32;
    let off = unsafe { (p.add(OV_OFFSET + 1).read() as i64) << 32 | p.add(OV_OFFSET).read() as i64 };
    // (All ones: a write at the end of the file.)
    let (off, origin) = if off == -1 { (0, 2) } else { (off, 0) };
    let mut new = 0i64;
    let _ = unsafe { DosSetFilePtrL(hf, off, origin, &mut new) };
    Some(g)
}

static POSITIONED: crate::Lock = crate::Lock::new();

/// The end of the file, for one write there.
fn at_end(hf: u32) -> crate::LockGuard<'static> {
    let g = POSITIONED.lock();
    let mut new = 0i64;
    let _ = unsafe { DosSetFilePtrL(hf, 0, 2, &mut new) };
    g
}

/// OS/2 handles opened with FILE_APPEND_DATA and not FILE_WRITE_DATA (Java's
/// appending streams): what is written goes to the end, wherever the file
/// pointer is.
static APPEND: Global<Vec<u32>> = Global::new(Vec::new());
static APPENDS: AtomicU32 = AtomicU32::new(0);

pub fn append_only(hf: u32) {
    APPEND.with(|a| a.push(hf));
    APPENDS.fetch_add(1, Ordering::AcqRel);
}

pub fn is_append_only(hf: u32) -> bool {
    APPENDS.load(Ordering::Acquire) != 0 && APPEND.with(|a| a.contains(&hf))
}

/// The handle is closed.
pub fn append_closed(hf: u32) {
    if is_append_only(hf) {
        APPEND.with(|a| a.retain(|&x| x != hf));
        APPENDS.fetch_sub(1, Ordering::AcqRel);
    }
}

/// The OVERLAPPED's result (Internal: the status, InternalHigh: the bytes)
/// and its event (+16) signalled, as for an I/O that completed at once.
pub unsafe fn overlapped_done(hf: u32, ov: usize, rc: u32, n: u32) {
    if ov == 0 {
        return;
    }
    let p = ov as *mut usize;
    unsafe {
        // (Once the status is there the OVERLAPPED may go.)
        let ev = p.add(OV_EVENT).read() as u32;
        let pending = p.read() == 0x103;
        p.add(1).write(n as usize);
        p.write_volatile(crate::overlapped::status_of(rc));
        if ev & !1 != 0 {
            crate::sync::SetEvent(ev & !1);
        }
        // (One that fails at once has no packet.)
        if rc == 0 || pending {
            crate::pool::transferred(hf, ov, ev as usize, n, win_error(rc));
        }
    }
}

/// A transfer that ended in its own call. One that failed there tells
/// nobody but its caller: Windows leaves the event reset (SBCL waits for
/// it and the child's end, and would take the end of the pipe for more
/// data for ever). ERROR_MORE_DATA is no failure.
pub unsafe fn overlapped_at_once(hf: u32, ov: usize, rc: u32, n: u32) {
    if ov == 0 || rc == 0 || rc == err::MORE_DATA {
        return unsafe { overlapped_done(hf, ov, rc, n) };
    }
    let p = ov as *mut usize;
    unsafe {
        let ev = p.add(OV_EVENT).read() as u32 & !1;
        if ev != 0 {
            crate::sync::ResetEvent(ev);
        }
        p.add(1).write(n as usize);
        p.write_volatile(crate::overlapped::status_of(rc));
    }
}

/// GetOverlappedResult(h, ov, pcb, wait): the transfer (done, unless it
/// is a pipe's, overlapped.rs).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetOverlappedResult(_h: u32, ov: usize, n: *mut u32, wait: i32) -> i32 {
    if ov == 0 {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    crate::overlapped::result(ov, n, wait != 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetFilePointer(h: u32, lo: i32, hi: *mut i32, method: u32) -> u32 {
    let Some(hf) = handles::file(h) else { return fail(err::INVALID_HANDLE, 0xffff_ffff) };
    if !hi.is_null() {
        let high = unsafe { *hi };
        if high != 0 && !(high == -1 && lo < 0) {
            return fail(err::INVALID_PARAMETER, 0xffff_ffff);
        }
    }
    let mut new = 0u32;
    let rc = unsafe { os2::DosSetFilePtr(hf, lo, method, &mut new) };
    if rc != 0 {
        return fail(if rc == 131 { err::NEGATIVE_SEEK } else { win_error(rc) }, 0xffff_ffff);
    }
    if !hi.is_null() {
        unsafe { *hi = 0 };
    }
    set_error(0);
    new
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetFilePointerEx(h: u32, dist: i64, new: *mut i64, method: u32) -> i32 {
    if dist > i32::MAX as i64 || dist < i32::MIN as i64 {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let r = unsafe { SetFilePointer(h, dist as i32, core::ptr::null_mut(), method) };
    if r == 0xffff_ffff && crate::last_error() != 0 {
        return FALSE;
    }
    if !new.is_null() {
        unsafe { new.write_unaligned(r as i64) };
    }
    TRUE
}

/// FILESTATUS3 of a handle.
fn file_status(hf: u32) -> Option<[u8; 24]> {
    let mut b = [0u8; 24];
    (unsafe { os2::DosQueryFileInfo(hf, 1, b.as_mut_ptr(), 24) } == 0).then_some(b)
}

fn u16_at(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([b[o], b[o + 1], b[o + 2], b[o + 3]])
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetFileSize(h: u32, hi: *mut u32) -> u32 {
    let Some(hf) = handles::file(h) else { return fail(err::INVALID_HANDLE, 0xffff_ffff) };
    let Some(b) = file_status(hf) else { return fail(err::INVALID_HANDLE, 0xffff_ffff) };
    if !hi.is_null() {
        unsafe { *hi = 0 };
    }
    set_error(0);
    u32_at(&b, 12)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetFileSizeEx(h: u32, size: *mut i64) -> i32 {
    let s = unsafe { GetFileSize(h, core::ptr::null_mut()) };
    if s == 0xffff_ffff && crate::last_error() != 0 {
        return FALSE;
    }
    unsafe { size.write_unaligned(s as i64) };
    TRUE
}

pub const FILE_TYPE_UNKNOWN: u32 = 0;
pub const FILE_TYPE_DISK: u32 = 1;
pub const FILE_TYPE_CHAR: u32 = 2;
pub const FILE_TYPE_PIPE: u32 = 3;

pub fn handle_type(hf: u32) -> u32 {
    let (mut ty, mut attr) = (0u32, 0u32);
    if unsafe { os2::DosQueryHType(hf, &mut ty, &mut attr) } != 0 {
        return FILE_TYPE_UNKNOWN;
    }
    match ty & 0xff {
        0 => FILE_TYPE_DISK,
        1 => FILE_TYPE_CHAR,
        2 => FILE_TYPE_PIPE,
        _ => FILE_TYPE_UNKNOWN,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetFileType(h: u32) -> u32 {
    match handles::file(h) {
        Some(hf) => handle_type(hf),
        // (A directory, or a file opened only for its attributes.)
        None if matches!(handles::get(h), Some(Obj::Dir(_))) => FILE_TYPE_DISK,
        None => fail(err::INVALID_HANDLE, FILE_TYPE_UNKNOWN),
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FlushFileBuffers(h: u32) -> i32 {
    if let Some(Obj::Dir(_)) = handles::get(h) {
        // A directory's (programs that rename a file into place flush it
        // after): the file systems write those themselves.
        return TRUE;
    }
    let Some(hf) = handles::file(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    // (A pipe's: until the other end has read it all.)
    if matches!(handle_type(hf), FILE_TYPE_DISK | FILE_TYPE_PIPE) {
        unsafe { DosResetBuffer(hf) };
    }
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetEndOfFile(h: u32) -> i32 {
    let Some(hf) = handles::file(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    let mut pos = 0u32;
    if unsafe { os2::DosSetFilePtr(hf, 0, 1, &mut pos) } != 0 {
        return fail(err::INVALID_HANDLE, FALSE);
    }
    let rc = unsafe { os2::DosSetFileSize(hf, pos) };
    if rc != 0 { fail(win_error(rc), FALSE) } else { TRUE }
}

/// The level 1 information (DosQueryFileInfo's) of a file's or a
/// directory's handle.
fn handle_status(h: u32) -> Option<[u8; 24]> {
    match handles::get(h)? {
        Obj::Dir(p) => path_status(&p).ok(),
        _ => file_status(handles::file(h)?),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetFileTime(h: u32, created: *mut u32, accessed: *mut u32, written: *mut u32) -> i32 {
    let Some(b) = handle_status(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    unsafe {
        put_ft(created, ft_from_os2(u16_at(&b, 0), u16_at(&b, 2)));
        put_ft(accessed, ft_from_os2(u16_at(&b, 4), u16_at(&b, 6)));
        put_ft(written, ft_from_os2(u16_at(&b, 8), u16_at(&b, 10)));
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetFileTime(h: u32, created: *const u32, accessed: *const u32, written: *const u32) -> i32 {
    let Some(mut b) = handle_status(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    for (p, o) in [(created, 0), (accessed, 4), (written, 8)] {
        if !p.is_null() {
            let (d, t) = os2_from_ft(unsafe { get_ft(p) });
            b[o..o + 2].copy_from_slice(&d.to_le_bytes());
            b[o + 2..o + 4].copy_from_slice(&t.to_le_bytes());
        }
    }
    unsafe extern "C" {
        #[link_name = "DOSCALLS.218"]
        fn DosSetFileInfo(hf: u32, level: u32, buf: *const u8, cb: u32) -> u32;
    }
    let rc = match (handles::get(h), handles::file(h)) {
        (Some(Obj::Dir(p)), _) => unsafe { os2::DosSetPathInfo(z(&p).as_ptr(), 1, b.as_ptr(), 24, 0) },
        (_, Some(hf)) => unsafe { DosSetFileInfo(hf, 1, b.as_ptr(), 24) },
        _ => return fail(err::INVALID_HANDLE, FALSE),
    };
    if rc != 0 { fail(win_error(rc), FALSE) } else { TRUE }
}

/// A file's index, from its path below the root (as the kernel's
/// Rs2W32FileId makes it).
pub fn path_id(p: &[u8]) -> u64 {
    p.iter().fold(0xcbf2_9ce4_8422_2325, |x, c| (x ^ c.to_ascii_uppercase() as u64).wrapping_mul(0x100_0000_01b3))
}

/// The full path of a handle's file or directory.
pub fn handle_path(h: u32) -> Option<Vec<u8>> {
    unsafe extern "C" {
        #[link_name = "RS2API.452"]
        fn Rs2W32FilePath(hf: u32, buf: *mut u8, cb: u32) -> u32;
    }
    if let Some(Obj::Dir(p)) = handles::get(h) {
        return Some(p.to_vec());
    }
    let mut b = [0u8; 520];
    (unsafe { Rs2W32FilePath(handles::file(h)?, b.as_mut_ptr(), b.len() as u32) } == 0).then(|| unsafe { cstr(b.as_ptr()) }.to_vec())
}

/// Files and directories to delete when their handles are closed
/// (FILE_FLAG_DELETE_ON_CLOSE, FileDispositionInfo), by full path.
static DOOMED: crate::Global<Vec<Vec<u8>>> = crate::Global::new(Vec::new());

/// Delete the handle's file at its close, or do not.
pub fn set_doomed(h: u32, on: bool) -> bool {
    let Some(p) = handle_path(h) else { return false };
    DOOMED.with(|d| {
        d.retain(|x| *x != p);
        if on {
            d.push(p);
        }
    });
    true
}

/// The path of the handle's file if it is to be deleted (before a close).
pub fn doomed(h: u32) -> Option<Vec<u8>> {
    if DOOMED.with(|d| d.is_empty()) {
        return None;
    }
    let p = handle_path(h)?;
    DOOMED.with(|d| d.contains(&p)).then_some(p)
}

/// Its handle is closed: the file goes, unless another handle has it open
/// (then at that one's close).
pub fn closed_doomed(p: &[u8]) {
    let n = z(p);
    if unsafe { os2::DosDelete(n.as_ptr()) } == 0 || unsafe { os2::DosDeleteDir(n.as_ptr()) } == 0 {
        DOOMED.with(|d| d.retain(|x| x != p));
    }
}

/// The process ends: what is still to delete.
pub fn delete_doomed() {
    if DOOMED.with(|d| d.is_empty()) {
        return;
    }
    let open: Vec<u32> = handles::open_files();
    for h in open {
        if doomed(h).is_some() {
            handles::CloseHandle(h);
        }
    }
}

/// BY_HANDLE_FILE_INFORMATION.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetFileInformationByHandle(h: u32, info: *mut u32) -> i32 {
    unsafe extern "C" {
        #[link_name = "RS2API.442"]
        fn Rs2W32FileId(hf: u32, id: *mut u32) -> u32;
    }
    let Some(b) = handle_status(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    // The drive and the file's index, by which programs tell whether two
    // handles are of one file (WPF does with each font it opens).
    let mut id = [0u32; 3];
    if let Some(Obj::Dir(p)) = handles::get(h) {
        let x = path_id(p.get(3..).unwrap_or(&[]));
        id = [p.first().map_or(0, |c| (c.to_ascii_uppercase() as u32).wrapping_sub(65)), x as u32, (x >> 32) as u32];
    } else if let Some(hf) = handles::file(h) {
        unsafe { Rs2W32FileId(hf, id.as_mut_ptr()) };
    }
    let mut fs = [0u8; 18];
    unsafe { os2::DosQueryFSInfo(id[0] + 1, 2, fs.as_mut_ptr(), 18) };
    unsafe {
        core::ptr::write_bytes(info, 0, 13);
        *info.add(7) = u32_at(&fs, 0);
        *info = win_attr(u32_at(&b, 20));
        put_ft(info.add(1), ft_from_os2(u16_at(&b, 0), u16_at(&b, 2)));
        put_ft(info.add(3), ft_from_os2(u16_at(&b, 4), u16_at(&b, 6)));
        put_ft(info.add(5), ft_from_os2(u16_at(&b, 8), u16_at(&b, 10)));
        *info.add(9) = u32_at(&b, 12);
        *info.add(10) = 1;
        *info.add(11) = id[2];
        *info.add(12) = id[1];
    }
    TRUE
}

// ---- Paths ----

pub fn path_status(path: &[u8]) -> Result<[u8; 24], u32> {
    let p = os2_path(path);
    let p = z(&crate::process::system_exe(&p).unwrap_or(p));
    let mut b = [0u8; 24];
    match unsafe { os2::DosQueryPathInfo(p.as_ptr(), 1, b.as_mut_ptr(), 24) } {
        0 => Ok(b),
        rc => Err(path_error(&p, rc, false)),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetFileAttributesA(name: *const u8) -> u32 {
    let r = match path_status(unsafe { cstr(name) }) {
        Ok(b) => win_attr(u32_at(&b, 20)),
        Err(e) => fail(e, INVALID_FILE_ATTRIBUTES),
    };
    if file_trace() {
        crate::trace(alloc::format!("w32: GetFileAttributes {} -> {r:#x}", core::str::from_utf8(unsafe { cstr(name) }).unwrap_or("?")).as_bytes());
    }
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetFileAttributesW(name: *const u16) -> u32 {
    let n = z(&from_wide(unsafe { wstr(name) }));
    unsafe { GetFileAttributesA(n.as_ptr()) }
}

/// WIN32_FILE_ATTRIBUTE_DATA.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetFileAttributesExA(name: *const u8, _level: u32, info: *mut u32) -> i32 {
    match path_status(unsafe { cstr(name) }) {
        Ok(b) => {
            unsafe {
                *info = win_attr(u32_at(&b, 20));
                put_ft(info.add(1), ft_from_os2(u16_at(&b, 0), u16_at(&b, 2)));
                put_ft(info.add(3), ft_from_os2(u16_at(&b, 4), u16_at(&b, 6)));
                put_ft(info.add(5), ft_from_os2(u16_at(&b, 8), u16_at(&b, 10)));
                *info.add(7) = 0;
                *info.add(8) = u32_at(&b, 12);
            }
            TRUE
        }
        Err(e) => fail(e, FALSE),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetFileAttributesA(name: *const u8, attr: u32) -> i32 {
    let n = unsafe { cstr(name) };
    let mut b = match path_status(n) {
        Ok(b) => b,
        Err(e) => return fail(e, FALSE),
    };
    let dir = u32_at(&b, 20) & 0x10;
    b[20..24].copy_from_slice(&((attr & 0x27) | dir).to_le_bytes());
    let p = z(&os2_path(n));
    let rc = unsafe { os2::DosSetPathInfo(p.as_ptr(), 1, b.as_ptr(), 24, 0) };
    if rc != 0 { fail(win_error(rc), FALSE) } else { TRUE }
}

/// What an OS/2 error for the OS/2 path `p` is on Windows. FAT refuses a
/// name that is not 8.3 with ERROR_FILENAME_EXCED_RANGE before it looks
/// for it; on Windows such a name is just not there: a directory of the
/// path gives ERROR_PATH_NOT_FOUND, the last name ERROR_FILE_NOT_FOUND.
/// Only a name to be made (`making`) is still too long.
fn path_error(p: &[u8], rc: u32, making: bool) -> u32 {
    let p = p.strip_suffix(b"\0").unwrap_or(p);
    if rc != 206 || p.len() >= 260 {
        return win_error(rc);
    }
    let dir_there = match p.iter().rposition(|&c| c == b'\\') {
        None | Some(0) => true,
        Some(2) if p[1] == b':' => true,
        Some(i) => {
            let d = z(&p[..i]);
            let mut b = [0u8; 24];
            unsafe { os2::DosQueryPathInfo(d.as_ptr(), 1, b.as_mut_ptr(), 24) == 0 && u32_at(&b, 20) & 0x10 != 0 }
        }
    };
    match (dir_there, making) {
        (false, _) => err::PATH_NOT_FOUND,
        (true, false) => err::FILE_NOT_FOUND,
        (true, true) => 206,
    }
}

fn path_call(name: *const u8, f: impl FnOnce(*const u8) -> u32) -> i32 {
    path_call_to(name, None, f)
}

/// path_call for a function that makes `to` (from `name`, or itself).
fn path_call_to(name: *const u8, to: Option<&[u8]>, f: impl FnOnce(*const u8) -> u32) -> i32 {
    let p = z(&os2_path(unsafe { cstr(name) }));
    let rc = f(p.as_ptr());
    if file_trace() {
        // (delete, make or remove a directory, move, set attributes)
        crate::trace(alloc::format!("w32: change {} -> OS/2 {rc}", alloc::string::String::from_utf8_lossy(unsafe { cstr(name) })).as_bytes());
    }
    match rc {
        0 => TRUE,
        rc => {
            let e = match to {
                Some(t) if &p[..] == t || path_status(unsafe { cstr(name) }).is_ok() => path_error(t, rc, true),
                _ => path_error(&p, rc, false),
            };
            fail(e, FALSE)
        }
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeleteFileA(name: *const u8) -> i32 {
    path_call(name, |p| unsafe { os2::DosDelete(p) })
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DeleteFileW(name: *const u16) -> i32 {
    let n = z(&from_wide(unsafe { wstr(name) }));
    DeleteFileA(n.as_ptr())
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateDirectoryA(name: *const u8, _sa: usize) -> i32 {
    let r = path_call_to(name, Some(&z(&os2_path(unsafe { cstr(name) }))), |p| unsafe { os2::DosCreateDir(p, core::ptr::null_mut()) });
    // An existing directory: ERROR_ALREADY_EXISTS (OS/2 says access denied).
    if r == FALSE && crate::last_error() == err::ACCESS_DENIED {
        if let Ok(b) = path_status(unsafe { cstr(name) }) {
            if u32_at(&b, 20) & 0x10 != 0 {
                set_error(err::ALREADY_EXISTS);
            }
        }
    }
    if file_trace() {
        crate::trace(alloc::format!("w32: CreateDirectory {} -> {r} (error {})", core::str::from_utf8(unsafe { cstr(name) }).unwrap_or("?"), crate::last_error()).as_bytes());
    }
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateDirectoryW(name: *const u16, sa: usize) -> i32 {
    let n = z(&from_wide(unsafe { wstr(name) }));
    CreateDirectoryA(n.as_ptr(), sa)
}

/// CreateDirectoryExA(template, new, sa): the template directory's
/// attributes are not copied (OS/2's directories have none that matter).
#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateDirectoryExA(_template: *const u8, name: *const u8, sa: usize) -> i32 {
    CreateDirectoryA(name, sa)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateDirectoryExW(_template: *const u16, name: *const u16, sa: usize) -> i32 {
    unsafe { CreateDirectoryW(name, sa) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RemoveDirectoryA(name: *const u8) -> i32 {
    let r = path_call(name, |p| unsafe { os2::DosDeleteDir(p) });
    // OS/2 says access denied for a directory with files in it, path not
    // found for a file. (Oracle's installer empties the directory on the first.)
    let e = crate::last_error();
    if r == FALSE && (e == err::ACCESS_DENIED || e == err::PATH_NOT_FOUND) {
        let n = unsafe { cstr(name) };
        match path_status(n) {
            Ok(b) if u32_at(&b, 20) & 0x10 == 0 => set_error(ERROR_DIRECTORY),
            Ok(_) => {
                let has_files = !dir_is_empty(n);
                set_error(if has_files { ERROR_DIR_NOT_EMPTY } else { err::ACCESS_DENIED });
            }
            Err(_) => set_error(e),
        }
    }
    r
}

const ERROR_DIR_NOT_EMPTY: u32 = 145;
const ERROR_DIRECTORY: u32 = 267;

fn dir_is_empty(dir: &[u8]) -> bool {
    let mut spec = dir.to_vec();
    if !dir.ends_with(b"\\") && !dir.ends_with(b"/") {
        spec.push(b'\\');
    }
    spec.extend_from_slice(b"*\0");
    // WIN32_FIND_DATAA: the name at 44.
    let mut fd = [0u8; 320];
    let h = unsafe { FindFirstFileA(spec.as_ptr(), fd.as_mut_ptr()) };
    if h as u32 == u32::MAX {
        return true;
    }
    let mut empty = true;
    loop {
        let n = unsafe { cstr(fd[44..].as_ptr()) };
        if n != b"." && n != b".." {
            empty = false;
            break;
        }
        if unsafe { FindNextFileA(h as u32, fd.as_mut_ptr()) } == FALSE {
            break;
        }
    }
    FindClose(h as u32);
    empty
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MoveFileA(from: *const u8, to: *const u8) -> i32 {
    let t = z(&os2_path(unsafe { cstr(to) }));
    path_call_to(from, Some(&t), |p| unsafe { os2::DosMove(p, t.as_ptr()) })
}

/// MoveFileWithProgress: without calls of the progress function.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MoveFileWithProgressA(from: *const u8, to: *const u8, _progress: usize, _data: usize, flags: u32) -> i32 {
    unsafe { MoveFileExA(from, to, flags) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MoveFileWithProgressW(from: *const u16, to: *const u16, _progress: usize, _data: usize, flags: u32) -> i32 {
    unsafe { crate::extra::MoveFileExW(from, to, flags) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn MoveFileExA(from: *const u8, to: *const u8, flags: u32) -> i32 {
    if to.is_null() {
        // Delete at reboot: not done.
        return TRUE;
    }
    // MOVEFILE_REPLACE_EXISTING
    if flags & 1 != 0 && unsafe { GetFileAttributesA(to) } != INVALID_FILE_ATTRIBUTES {
        DeleteFileA(to);
    }
    let r = unsafe { MoveFileA(from, to) };
    // MOVEFILE_COPY_ALLOWED: across drives.
    if r == FALSE && flags & 2 != 0 && unsafe { CopyFileA(from, to, FALSE) } == TRUE {
        DeleteFileA(from);
        return TRUE;
    }
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CopyFileA(from: *const u8, to: *const u8, fail_if_exists: i32) -> i32 {
    let t = z(&os2_path(unsafe { cstr(to) }));
    if fail_if_exists != 0 && unsafe { GetFileAttributesA(to) } != INVALID_FILE_ATTRIBUTES {
        return fail(err::FILE_EXISTS, FALSE);
    }
    // DCPY_EXISTING
    path_call_to(from, Some(&t), |p| unsafe { os2::DosCopy(p, t.as_ptr(), 1) })
}

// ---- Searches ----

/// FILEFINDBUF3 to WIN32_FIND_DATAA.
unsafe fn find_data(b: &[u8], fd: *mut u8) {
    let name_len = b[28] as usize;
    let name = &b[29..29 + name_len.min(255)];
    unsafe {
        core::ptr::write_bytes(fd, 0, 320);
        let w = fd as *mut u32;
        *w = win_attr(u32_at(b, 24));
        put_ft(w.add(1), ft_from_os2(u16_at(b, 4), u16_at(b, 6)));
        put_ft(w.add(3), ft_from_os2(u16_at(b, 8), u16_at(b, 10)));
        put_ft(w.add(5), ft_from_os2(u16_at(b, 12), u16_at(b, 14)));
        *w.add(8) = u32_at(b, 16);
        core::ptr::copy_nonoverlapping(name.as_ptr(), fd.add(44), name.len());
        // The 8.3 name: the long one if it is one.
        if name.len() <= 12 {
            core::ptr::copy_nonoverlapping(name.as_ptr(), fd.add(304), name.len());
        }
    }
}

/// WIN32_FIND_DATAA to WIN32_FIND_DATAW.
unsafe fn find_data_w(a: *const u8, w: *mut u8) {
    unsafe {
        core::ptr::copy_nonoverlapping(a, w, 44);
        let name = to_wide(cstr(a.add(44)));
        let alt = to_wide(cstr(a.add(304)));
        core::ptr::write_bytes(w.add(44), 0, 520 + 28);
        core::ptr::copy_nonoverlapping(name.as_ptr(), w.add(44) as *mut u16, name.len().min(259));
        core::ptr::copy_nonoverlapping(alt.as_ptr(), w.add(44 + 520) as *mut u16, alt.len().min(13));
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn FindFirstFileA(spec: *const u8, fd: *mut u8) -> usize {
    let s = os2_path(unsafe { cstr(spec) });
    // A name ending in a backslash ("C:\", "DIR\") finds nothing, as on
    // Windows (Delphi's ComServ walks a path up until the root's search
    // fails).
    if s.ends_with(b"\\") || s.is_empty() {
        return fail(err::FILE_NOT_FOUND, crate::handle(INVALID_HANDLE_VALUE));
    }
    let s = z(&s);
    let mut hdir = 0xffff_ffffu32; // HDIR_CREATE
    let mut buf = [0u8; 300];
    let mut count = 1u32;
    let rc = unsafe { os2::DosFindFirst(s.as_ptr(), &mut hdir, 0x37, buf.as_mut_ptr(), buf.len() as u32, &mut count, 1) };
    if rc != 0 {
        return fail(if rc == err::NO_MORE_FILES { err::FILE_NOT_FOUND } else { path_error(&s, rc, false) }, crate::handle(INVALID_HANDLE_VALUE));
    }
    unsafe { find_data(&buf, fd) };
    // A system DLL has the name it was asked for by.
    let asked = unsafe { cstr(spec) };
    let base = asked.rsplit(|&c| c == b'\\' || c == b'/').next().unwrap_or(asked);
    if s.ends_with(b".DLL\0") && base.len() < 64 && !base.eq_ignore_ascii_case(unsafe { cstr(fd.add(44)) }) && base[base.len().saturating_sub(4)..].eq_ignore_ascii_case(b".DLL") && !base.contains(&b'*') && !base.contains(&b'?') && crate::process::win32_module(base).is_some() {
        unsafe {
            core::ptr::copy_nonoverlapping(base.as_ptr(), fd.add(44), base.len());
            *fd.add(44 + base.len()) = 0;
        }
    }
    crate::handle(handles::add(Obj::Find { hdir }))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn FindNextFileA(h: u32, fd: *mut u8) -> i32 {
    let Some(Obj::Find { hdir }) = handles::get(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    let mut buf = [0u8; 300];
    let mut count = 1u32;
    let rc = unsafe { os2::DosFindNext(hdir, buf.as_mut_ptr(), buf.len() as u32, &mut count) };
    if rc != 0 || count == 0 {
        return fail(if rc == 0 { err::NO_MORE_FILES } else { win_error(rc) }, FALSE);
    }
    unsafe { find_data(&buf, fd) };
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn FindFirstFileW(spec: *const u16, fd: *mut u8) -> usize {
    let s = z(&from_wide(unsafe { wstr(spec) }));
    let mut a = [0u8; 320];
    let h = unsafe { FindFirstFileA(s.as_ptr(), a.as_mut_ptr()) };
    if h != crate::handle(INVALID_HANDLE_VALUE) {
        unsafe { find_data_w(a.as_ptr(), fd) };
    }
    h
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn FindNextFileW(h: u32, fd: *mut u8) -> i32 {
    let mut a = [0u8; 320];
    let r = unsafe { FindNextFileA(h, a.as_mut_ptr()) };
    if r == TRUE {
        unsafe { find_data_w(a.as_ptr(), fd) };
    }
    r
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FindClose(h: u32) -> i32 {
    match handles::remove(h) {
        Some(Obj::Find { hdir }) => {
            unsafe { os2::DosFindClose(hdir) };
            TRUE
        }
        _ => fail(err::INVALID_HANDLE, FALSE),
    }
}

// ---- Directories and drives ----

pub fn current_drive() -> u32 {
    let (mut d, mut map) = (0u32, 0u32);
    unsafe { os2::DosQueryCurrentDisk(&mut d, &mut map) };
    d
}

/// The current directory of drive `d` (1 = A:), "X:\DIR".
pub fn current_dir(d: u32) -> Vec<u8> {
    let mut buf = [0u8; 260];
    let mut n = buf.len() as u32;
    unsafe { os2::DosQueryCurrentDir(d, buf.as_mut_ptr(), &mut n) };
    let dir = unsafe { cstr(buf.as_ptr()) };
    let mut v = alloc::vec![b'A' + d as u8 - 1, b':', b'\\'];
    v.extend_from_slice(dir);
    v
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetCurrentDirectoryA(size: u32, buf: *mut u8) -> u32 {
    let d = current_dir(current_drive());
    unsafe { put_str(&d, buf, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetCurrentDirectoryW(size: u32, buf: *mut u16) -> u32 {
    let d = to_wide(&current_dir(current_drive()));
    unsafe { put_wstr(&d, buf, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetCurrentDirectoryA(path: *const u8) -> i32 {
    // Quotes are in no name: a service of Oracle's installer goes to the
    // directory of its quoted command line, opening quote and all.
    let p = unsafe { cstr(path) };
    let p = p.strip_prefix(b"\"").unwrap_or(p);
    let p = os2_path(p.strip_suffix(b"\"").unwrap_or(p));
    let mut rest = &p[..];
    if p.len() >= 2 && p[1] == b':' {
        let d = (p[0].to_ascii_uppercase().wrapping_sub(b'A')) as u32 + 1;
        let rc = unsafe { os2::DosSetDefaultDisk(d) };
        if rc != 0 {
            return fail(win_error(rc), FALSE);
        }
        rest = &p[2..];
        if rest.is_empty() {
            crate::process::current_directory();
            return TRUE;
        }
    }
    let r = z(rest);
    let rc = unsafe { os2::DosSetCurrentDir(r.as_ptr()) };
    crate::process::current_directory();
    if rc != 0 { fail(path_error(&p, rc, false), FALSE) } else { TRUE }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetCurrentDirectoryW(path: *const u16) -> i32 {
    let p = z(&from_wide(unsafe { wstr(path) }));
    unsafe { SetCurrentDirectoryA(p.as_ptr()) }
}

/// The full path of `p`: drive and directory filled in, "." and ".."
/// folded.
pub fn full_path(p: &[u8]) -> Vec<u8> {
    let p = os2_path(p);
    let (drive, rest): (u32, &[u8]) = if p.len() >= 2 && p[1] == b':' {
        ((p[0].to_ascii_uppercase().wrapping_sub(b'A')) as u32 + 1, &p[2..])
    } else {
        (current_drive(), &p[..])
    };
    let mut parts: Vec<Vec<u8>> = Vec::new();
    if !rest.starts_with(b"\\") {
        let cd = current_dir(drive);
        for s in cd[3..].split(|&c| c == b'\\').filter(|s| !s.is_empty()) {
            parts.push(s.to_vec());
        }
    }
    for s in rest.split(|&c| c == b'\\') {
        match s {
            b"" | b"." => {}
            b".." => {
                parts.pop();
            }
            s => parts.push(s.to_vec()),
        }
    }
    let mut v = alloc::vec![b'A' + drive as u8 - 1, b':', b'\\'];
    for (i, s) in parts.iter().enumerate() {
        if i > 0 {
            v.push(b'\\');
        }
        v.extend_from_slice(s);
    }
    // "X:\dir\" kept a trailing separator the caller gave.
    if rest.ends_with(b"\\") && !parts.is_empty() {
        v.push(b'\\');
    }
    v
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetFullPathNameA(name: *const u8, size: u32, buf: *mut u8, file_part: *mut *mut u8) -> u32 {
    // An empty name is no path (Delphi's ExpandFileName('') is then '').
    if unsafe { cstr(name) }.is_empty() {
        return fail(err::INVALID_NAME, 0);
    }
    let f = full_path(unsafe { cstr(name) });
    let r = unsafe { put_str(&f, buf, size) };
    if !file_part.is_null() && (r as usize) == f.len() {
        let i = f.iter().rposition(|&c| c == b'\\').map_or(0, |i| i + 1);
        unsafe { *file_part = if i < f.len() { buf.add(i) } else { core::ptr::null_mut() } };
    }
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetFullPathNameW(name: *const u16, size: u32, buf: *mut u16, file_part: *mut *mut u16) -> u32 {
    if unsafe { wstr(name) }.is_empty() {
        return fail(err::INVALID_NAME, 0);
    }
    let f = to_wide(&full_path(&from_wide(unsafe { wstr(name) })));
    let r = unsafe { put_wstr(&f, buf, size) };
    if !file_part.is_null() && (r as usize) == f.len() {
        let i = f.iter().rposition(|&c| c == b'\\' as u16).map_or(0, |i| i + 1);
        unsafe { *file_part = if i < f.len() { buf.add(i) } else { core::ptr::null_mut() } };
    }
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetShortPathNameA(long: *const u8, buf: *mut u8, size: u32) -> u32 {
    if long.is_null() {
        return fail(err::INVALID_PARAMETER, 0);
    }
    let p: Vec<u8> = unsafe { cstr(long) }.iter().map(|&c| if c == b'/' { b'\\' } else { c }).collect();
    match crate::shortname::shorten(&p) {
        Some(s) => unsafe { put_str(&s, buf, size) },
        None => fail(err::FILE_NOT_FOUND, 0),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetLongPathNameA(short: *const u8, buf: *mut u8, size: u32) -> u32 {
    if short.is_null() {
        return fail(err::INVALID_PARAMETER, 0);
    }
    let p: Vec<u8> = unsafe { cstr(short) }.iter().map(|&c| if c == b'/' { b'\\' } else { c }).collect();
    match crate::shortname::lengthen(&p) {
        Some(s) => unsafe { put_str(&s, buf, size) },
        None => fail(err::FILE_NOT_FOUND, 0),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetShortPathNameW(long: *const u16, buf: *mut u16, size: u32) -> u32 {
    if long.is_null() {
        return fail(err::INVALID_PARAMETER, 0);
    }
    let a = z(&from_wide(unsafe { wstr(long) }));
    let mut out = [0u8; 1024];
    let n = unsafe { GetShortPathNameA(a.as_ptr(), out.as_mut_ptr(), out.len() as u32) } as usize;
    if n == 0 || n >= out.len() {
        return 0;
    }
    unsafe { put_wstr(&to_wide(&out[..n]), buf, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetLongPathNameW(short: *const u16, buf: *mut u16, size: u32) -> u32 {
    if short.is_null() {
        return fail(err::INVALID_PARAMETER, 0);
    }
    let a = z(&from_wide(unsafe { wstr(short) }));
    let mut out = [0u8; 1024];
    let n = unsafe { GetLongPathNameA(a.as_ptr(), out.as_mut_ptr(), out.len() as u32) } as usize;
    if n == 0 || n >= out.len() {
        return 0;
    }
    unsafe { put_wstr(&to_wide(&out[..n]), buf, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetTempPathA(size: u32, buf: *mut u8) -> u32 {
    let mut p = ["TMP", "TEMP"]
        .iter()
        .find_map(|v| crate::process::env_get(v.as_bytes()))
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| alloc::vec![b'A' + boot_drive() as u8 - 1, b':', b'\\']);
    if !p.ends_with(b"\\") {
        p.push(b'\\');
    }
    unsafe { put_str(&p, buf, size) }
}

/// (Windows 11's: another directory only for services.)
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetTempPath2A(size: u32, buf: *mut u8) -> u32 {
    unsafe { GetTempPathA(size, buf) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetTempPath2W(size: u32, buf: *mut u16) -> u32 {
    unsafe { GetTempPathW(size, buf) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetTempPathW(size: u32, buf: *mut u16) -> u32 {
    let mut a = [0u8; 260];
    let n = unsafe { GetTempPathA(260, a.as_mut_ptr()) } as usize;
    let w = to_wide(&a[..n.min(259)]);
    unsafe { put_wstr(&w, buf, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetTempFileNameA(dir: *const u8, prefix: *const u8, unique: u32, out: *mut u8) -> u32 {
    let d = unsafe { cstr(dir) };
    let pre = unsafe { cstr(prefix) };
    let mut n = if unique != 0 { unique } else { crate::time::GetTickCount() & 0xffff };
    loop {
        let mut v = d.to_vec();
        if !v.ends_with(b"\\") && !v.is_empty() {
            v.push(b'\\');
        }
        v.extend_from_slice(&pre[..pre.len().min(3)]);
        v.extend_from_slice(alloc::format!("{:04X}.TMP", n & 0xffff).as_bytes());
        let path = z(&v);
        if unique != 0 {
            unsafe { core::ptr::copy_nonoverlapping(path.as_ptr(), out, path.len()) };
            return unique;
        }
        let h = unsafe { CreateFileA(path.as_ptr(), GENERIC_WRITE, 0, core::ptr::null(), CREATE_NEW, 0, 0) };
        if h as u32 != INVALID_HANDLE_VALUE {
            crate::handles::CloseHandle(h as u32);
            unsafe { core::ptr::copy_nonoverlapping(path.as_ptr(), out, path.len()) };
            return n & 0xffff;
        }
        if crate::last_error() != err::FILE_EXISTS {
            return 0;
        }
        n = n.wrapping_add(1);
    }
}

pub fn boot_drive() -> u32 {
    let mut d = 3u32;
    unsafe { os2::DosQuerySysInfo(5, 5, &mut d, 4) };
    d
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetLogicalDrives() -> u32 {
    let (mut d, mut map) = (0u32, 0u32);
    unsafe { os2::DosQueryCurrentDisk(&mut d, &mut map) };
    map
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetLogicalDriveStringsA(size: u32, buf: *mut u8) -> u32 {
    let map = GetLogicalDrives();
    let mut v = Vec::new();
    for i in 0..26 {
        if map & (1 << i) != 0 {
            v.extend_from_slice(&[b'A' + i as u8, b':', b'\\', 0]);
        }
    }
    v.push(0);
    if (size as usize) < v.len() {
        return v.len() as u32;
    }
    unsafe { core::ptr::copy_nonoverlapping(v.as_ptr(), buf, v.len()) };
    v.len() as u32 - 1
}

fn drive_of(root: *const u8) -> u32 {
    let r = unsafe { cstr(root) };
    if let Some((d, _)) = crate::extra::volume_drive(r) {
        return (d - b'A') as u32 + 1;
    }
    if r.len() >= 2 && r[1] == b':' { (r[0].to_ascii_uppercase().wrapping_sub(b'A')) as u32 + 1 } else { current_drive() }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetDriveTypeA(root: *const u8) -> u32 {
    let d = drive_of(root);
    if GetLogicalDrives() & (1 << (d - 1)) == 0 {
        return 1; // DRIVE_NO_ROOT_DIR
    }
    // DRIVE_REMOVABLE for A: and B:, else DRIVE_FIXED.
    if d <= 2 { 2 } else { 3 }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetDiskFreeSpaceA(root: *const u8, spc: *mut u32, bps: *mut u32, free: *mut u32, total: *mut u32) -> i32 {
    let mut b = [0u8; 18];
    let rc = unsafe { os2::DosQueryFSInfo(drive_of(root), 1, b.as_mut_ptr(), 18) };
    if rc != 0 {
        return fail(win_error(rc), FALSE);
    }
    unsafe {
        if !spc.is_null() {
            *spc = u32_at(&b, 4);
        }
        if !total.is_null() {
            *total = u32_at(&b, 8);
        }
        if !free.is_null() {
            *free = u32_at(&b, 12);
        }
        if !bps.is_null() {
            *bps = u16_at(&b, 16) as u32;
        }
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetDiskFreeSpaceExA(root: *const u8, avail: *mut u64, total: *mut u64, free: *mut u64) -> i32 {
    let (mut spc, mut bps, mut f, mut t) = (0, 0, 0, 0);
    if unsafe { GetDiskFreeSpaceA(root, &mut spc, &mut bps, &mut f, &mut t) } == FALSE {
        return FALSE;
    }
    let unit = spc as u64 * bps as u64;
    unsafe {
        if !avail.is_null() {
            avail.write_unaligned(f as u64 * unit);
        }
        if !total.is_null() {
            total.write_unaligned(t as u64 * unit);
        }
        if !free.is_null() {
            free.write_unaligned(f as u64 * unit);
        }
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetVolumeInformationA(root: *const u8, name: *mut u8, nsize: u32, serial: *mut u32, maxlen: *mut u32, flags: *mut u32, fsname: *mut u8, fssize: u32) -> i32 {
    let mut b = [0u8; 18];
    let rc = unsafe { os2::DosQueryFSInfo(drive_of(root), 2, b.as_mut_ptr(), 18) };
    if rc != 0 {
        return fail(win_error(rc), FALSE);
    }
    let label_len = (b[4] as usize).min(11);
    unsafe {
        if !name.is_null() {
            put_str(&b[5..5 + label_len], name, nsize);
        }
        if !serial.is_null() {
            *serial = u32_at(&b, 0);
        }
        if !maxlen.is_null() {
            *maxlen = 255;
        }
        if !flags.is_null() {
            *flags = 0x2; // FILE_CASE_PRESERVED_NAMES
        }
        if !fsname.is_null() {
            put_str(b"FAT", fsname, fssize);
        }
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SearchPathA(path: *const u8, file: *const u8, ext: *const u8, size: u32, buf: *mut u8, file_part: *mut *mut u8) -> u32 {
    let f = unsafe { cstr(file) };
    let mut names = alloc::vec![f.to_vec()];
    let last = f.iter().rposition(|c| matches!(c, b'\\' | b'/' | b':')).map_or(0, |i| i + 1);
    if !ext.is_null() && !f[last..].contains(&b'.') {
        let mut n = f.to_vec();
        n.extend_from_slice(unsafe { cstr(ext) });
        names.insert(0, n);
    }
    // A name with its directory is looked for only there (Visual C++'s
    // TRACKER.EXE).
    if last != 0 {
        for n in &names {
            if path_status(n).is_ok() {
                let full = full_path(n);
                return unsafe { GetFullPathNameA(z(&full).as_ptr(), size, buf, file_part) };
            }
        }
        return fail(err::FILE_NOT_FOUND, 0);
    }
    let dirs: Vec<Vec<u8>> = if path.is_null() {
        crate::process::search_dirs()
    } else {
        unsafe { cstr(path) }.split(|&c| c == b';').filter(|d| !d.is_empty()).map(|d| d.to_vec()).collect()
    };
    for d in dirs {
        for n in &names {
            let mut p = d.clone();
            if !p.ends_with(b"\\") {
                p.push(b'\\');
            }
            p.extend_from_slice(n);
            if path_status(&p).is_ok() {
                let full = full_path(&p);
                return unsafe { GetFullPathNameA(z(&full).as_ptr(), size, buf, file_part) };
            }
        }
    }
    fail(err::FILE_NOT_FOUND, 0)
}

// ---- Byte-range locks ----

unsafe extern "C" {
    #[link_name = "DOSCALLS.986"]
    fn DosSetFileLocksL(hf: u32, unlock: *const FileLockL, lock: *const FileLockL, timeout: u32, flags: u32) -> u32;
}

/// FILELOCKL: offset and length (64-bit).
#[repr(C)]
struct FileLockL {
    offset: i64,
    range: i64,
}

fn range(lo: u32, hi: u32, len_lo: u32, len_hi: u32) -> FileLockL {
    let offset = ((hi as u64) << 32 | lo as u64).min(i64::MAX as u64);
    let range = (len_hi as u64) << 32 | len_lo as u64;
    // (All of a file is 0xffffffffffffffff bytes for many programs.)
    FileLockL { offset: offset as i64, range: range.min(i64::MAX as u64 - offset) as i64 }
}

/// Lock (or unlock) a range: exclusive or shared, waiting (`ms`) or not.
fn set_lock(h: u32, r: FileLockL, unlock: bool, shared: bool, ms: u32) -> i32 {
    let Some(hf) = handles::file(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    if r.range == 0 {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let rc = unsafe {
        if unlock {
            DosSetFileLocksL(hf, &r, core::ptr::null(), 0, 0)
        } else {
            DosSetFileLocksL(hf, core::ptr::null(), &r, ms, shared as u32)
        }
    };
    match rc {
        0 => TRUE,
        // ERROR_LOCK_VIOLATION (33), ERROR_NOT_LOCKED (158): Windows' too.
        33 | 158 => fail(rc, FALSE),
        _ => fail(win_error(rc), FALSE),
    }
}

/// LockFile: an exclusive lock on a range, failing at once when another
/// handle holds part of it (ERROR_LOCK_VIOLATION). Paradox tables lock so.
#[unsafe(no_mangle)]
pub extern "stdcall" fn LockFile(h: u32, lo: u32, hi: u32, len_lo: u32, len_hi: u32) -> i32 {
    set_lock(h, range(lo, hi, len_lo, len_hi), false, false, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn UnlockFile(h: u32, lo: u32, hi: u32, len_lo: u32, len_hi: u32) -> i32 {
    set_lock(h, range(lo, hi, len_lo, len_hi), true, false, 0)
}

/// LockFileEx: LOCKFILE_EXCLUSIVE_LOCK (2) or shared, LOCKFILE_FAIL_
/// IMMEDIATELY (1) or waiting; the range's offset in the OVERLAPPED.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LockFileEx(h: u32, flags: u32, _res: u32, len_lo: u32, len_hi: u32, ov: *const u32) -> i32 {
    if ov.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let (lo, hi) = unsafe { (*ov.add(OV_OFFSET), *ov.add(OV_OFFSET + 1)) };
    let ms = if flags & 1 != 0 { 0 } else { 0xffff_ffff };
    set_lock(h, range(lo, hi, len_lo, len_hi), false, flags & 2 == 0, ms)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn UnlockFileEx(h: u32, _res: u32, len_lo: u32, len_hi: u32, ov: *const u32) -> i32 {
    if ov.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let (lo, hi) = unsafe { (*ov.add(OV_OFFSET), *ov.add(OV_OFFSET + 1)) };
    set_lock(h, range(lo, hi, len_lo, len_hi), true, false, 0)
}

// ---- The 16-bit file calls (HFILE): _lopen and OpenFile ----

const HFILE_ERROR: u32 = 0xffff_ffff;

/// An OF_ access and sharing mode as CreateFile's access and share.
fn of_mode(style: u32) -> (u32, u32) {
    let access = match style & 3 {
        0 => GENERIC_READ,
        1 => GENERIC_WRITE,
        _ => GENERIC_READ | GENERIC_WRITE,
    };
    let share = match style & 0x70 {
        0x10 => 0,                                  // OF_SHARE_EXCLUSIVE
        0x20 => FILE_SHARE_READ,                    // OF_SHARE_DENY_WRITE
        0x30 => FILE_SHARE_WRITE,                   // OF_SHARE_DENY_READ
        _ => FILE_SHARE_READ | FILE_SHARE_WRITE,    // compatibility, deny none
    };
    (access, share)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn _lopen(path: *const u8, style: u32) -> u32 {
    let (access, share) = of_mode(style);
    unsafe { (CreateFileA(path, access, share, core::ptr::null(), OPEN_EXISTING, 0, 0)) as u32 }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn _lcreat(path: *const u8, attr: u32) -> u32 {
    unsafe { (CreateFileA(path, GENERIC_READ | GENERIC_WRITE, FILE_SHARE_READ | FILE_SHARE_WRITE, core::ptr::null(), CREATE_ALWAYS, attr & 7, 0)) as u32 }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn _lclose(h: u32) -> u32 {
    if crate::handles::CloseHandle(h) != 0 { 0 } else { HFILE_ERROR }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn _lread(h: u32, buf: *mut u8, n: u32) -> u32 {
    let mut got = 0;
    if unsafe { ReadFile(h, buf, n, &mut got, 0) } != 0 { got } else { HFILE_ERROR }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn _hread(h: u32, buf: *mut u8, n: u32) -> u32 {
    unsafe { _lread(h, buf, n) }
}

/// _lwrite: a count of 0 cuts the file at the file pointer.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn _lwrite(h: u32, buf: *const u8, n: u32) -> u32 {
    if n == 0 {
        return if SetEndOfFile(h) != 0 { 0 } else { HFILE_ERROR };
    }
    let mut put = 0;
    if unsafe { WriteFile(h, buf, n, &mut put, 0) } != 0 { put } else { HFILE_ERROR }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn _hwrite(h: u32, buf: *const u8, n: u32) -> u32 {
    unsafe { _lwrite(h, buf, n) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn _llseek(h: u32, offset: i32, origin: u32) -> u32 {
    unsafe { SetFilePointer(h, offset, core::ptr::null_mut(), origin) }
}

/// OFSTRUCT: cBytes, fFixedDisk, nErrCode, two reserved words, the path.
#[repr(C)]
pub struct OfStruct {
    bytes: u8,
    fixed: u8,
    err: u16,
    reserved: [u16; 2],
    path: [u8; 128],
}

/// OpenFile: opens, makes, deletes or looks for a file; a name without a
/// directory is looked for as LoadLibrary would (SearchPath).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OpenFile(name: *const u8, of: *mut OfStruct, style: u32) -> u32 {
    const OF_PARSE: u32 = 0x100;
    const OF_DELETE: u32 = 0x200;
    const OF_CREATE: u32 = 0x1000;
    const OF_EXIST: u32 = 0x4000;
    const OF_REOPEN: u32 = 0x8000;
    let of = unsafe { &mut *of };
    let given: Vec<u8> = if style & OF_REOPEN != 0 {
        let p = &of.path;
        p[..p.iter().position(|&c| c == 0).unwrap_or(p.len())].to_vec()
    } else {
        unsafe { cstr(name) }.to_vec()
    };
    of.bytes = core::mem::size_of::<OfStruct>() as u8;
    of.err = 0;
    let bare = !given.iter().any(|&c| c == b'\\' || c == b'/' || c == b':');
    let mut path = full_path(&given);
    if bare && style & (OF_CREATE | OF_PARSE) == 0 && path_status(&path).is_err() {
        let mut buf = [0u8; 260];
        let n = unsafe { SearchPathA(core::ptr::null(), z(&given).as_ptr(), core::ptr::null(), 260, buf.as_mut_ptr(), core::ptr::null_mut()) };
        if n > 0 && (n as usize) < buf.len() {
            path = buf[..n as usize].to_vec();
        }
    }
    let n = path.len().min(127);
    of.path[..n].copy_from_slice(&path[..n]);
    of.path[n] = 0;
    of.fixed = (path.len() >= 2 && path[1] == b':' && path[0].to_ascii_uppercase() >= b'C') as u8;
    if style & OF_PARSE != 0 {
        return 0;
    }
    let zp = z(&path);
    if style & OF_DELETE != 0 {
        if DeleteFileA(zp.as_ptr()) != 0 {
            return 1;
        }
        of.err = crate::misc::GetLastError() as u16;
        return HFILE_ERROR;
    }
    let (access, share) = of_mode(style);
    let disposition = if style & OF_CREATE != 0 { CREATE_ALWAYS } else { OPEN_EXISTING };
    let h = unsafe { CreateFileA(zp.as_ptr(), access, share, core::ptr::null(), disposition, 0, 0) };
    if h as u32 == INVALID_HANDLE_VALUE {
        of.err = crate::misc::GetLastError() as u16;
        return HFILE_ERROR;
    }
    if style & OF_EXIST != 0 {
        crate::handles::CloseHandle(h as u32);
        return 1;
    }
    h as u32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetLogicalDriveStringsW(size: u32, buf: *mut u16) -> u32 {
    let mut a = [0u8; 26 * 4 + 1];
    let n = unsafe { GetLogicalDriveStringsA(a.len() as u32, a.as_mut_ptr()) } as usize;
    if (size as usize) < n + 1 {
        return n as u32 + 1;
    }
    for (i, &c) in a[..=n].iter().enumerate() {
        unsafe { *buf.add(i) = c as u16 };
    }
    n as u32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SearchPathW(path: *const u16, file: *const u16, ext: *const u16, size: u32, buf: *mut u16, file_part: *mut *mut u16) -> u32 {
    let w = |s: *const u16| (!s.is_null()).then(|| z(&from_wide(unsafe { wstr(s) })));
    let (p, f, e) = (w(path), w(file), w(ext));
    let ptr = |v: &Option<Vec<u8>>| v.as_ref().map_or(core::ptr::null(), |x| x.as_ptr());
    let mut a = alloc::vec![0u8; 1024];
    let n = unsafe { SearchPathA(ptr(&p), ptr(&f), ptr(&e), a.len() as u32, a.as_mut_ptr(), core::ptr::null_mut()) } as usize;
    if n == 0 || n >= a.len() {
        return 0;
    }
    let wide = to_wide(&a[..n]);
    if (size as usize) < wide.len() + 1 {
        return wide.len() as u32 + 1;
    }
    let r = unsafe { put_wstr(&wide, buf, size) };
    if !file_part.is_null() {
        let i = wide.iter().rposition(|&c| c == b'\\' as u16).map_or(0, |i| i + 1);
        unsafe { *file_part = buf.add(i) };
    }
    r
}

/// GetBinaryType: SCS_32BIT_BINARY 0, SCS_DOS_BINARY 1, SCS_WOW_BINARY 2
/// (16-bit Windows), SCS_PIF_BINARY 3, SCS_OS216_BINARY 5 (OS/2's NE
/// and LX programs), SCS_64BIT_BINARY 6.
pub fn binary_type(name: &[u8]) -> Result<u32, u32> {
    let up = name.to_ascii_uppercase();
    if up.ends_with(b".PIF") {
        return Ok(3);
    }
    let p = z(&os2_path(name));
    let (mut hf, mut action) = (0u32, 0u32);
    // OPEN_ACTION_OPEN_IF_EXISTS, OPEN_SHARE_DENYNONE | OPEN_ACCESS_READONLY.
    let rc = unsafe { os2::DosOpen(p.as_ptr(), &mut hf, &mut action, 0, 0, 1, 0x40, core::ptr::null_mut()) };
    if rc != 0 {
        return Err(win_error(rc));
    }
    let mut h = [0u8; 64];
    let mut got = 0;
    unsafe { os2::DosRead(hf, h.as_mut_ptr(), 64, &mut got) };
    let mut r = Err(193); // ERROR_BAD_EXE_FORMAT
    if got >= 2 && &h[..2] == b"MZ" {
        r = Ok(1);
        let off = u32::from_le_bytes([h[60], h[61], h[62], h[63]]);
        let mut s = [0u8; 64];
        let mut n = 0;
        let mut pos = 0u32;
        if got == 64 && off >= 64 && unsafe { os2::DosSetFilePtr(hf, off as i32, 0, &mut pos) } == 0 && unsafe { os2::DosRead(hf, s.as_mut_ptr(), 64, &mut n) } == 0 && n >= 24 {
            r = match &s[..2] {
                b"PE" if s[2] == 0 && s[3] == 0 => Ok(if u16::from_le_bytes([s[4], s[5]]) == 0x8664 { 6 } else { 0 }),
                // The NE header's target OS (offset 0x36): 1 is OS/2.
                b"NE" => Ok(if n > 0x36 && s[0x36] == 1 { 5 } else { 2 }),
                b"LX" | b"LE" => Ok(5),
                _ => Ok(1),
            };
        }
    } else if up.ends_with(b".COM") {
        r = Ok(1);
    }
    unsafe { os2::DosClose(hf) };
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetBinaryTypeA(name: *const u8, ty: *mut u32) -> i32 {
    if name.is_null() || ty.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    match binary_type(unsafe { cstr(name) }) {
        Ok(t) => {
            unsafe { *ty = t };
            TRUE
        }
        Err(e) => fail(e, FALSE),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetBinaryTypeW(name: *const u16, ty: *mut u32) -> i32 {
    if name.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let n = z(&from_wide(unsafe { wstr(name) }));
    unsafe { GetBinaryTypeA(n.as_ptr(), ty) }
}

/// GetCompressedFileSize: no file system here compresses, so the size.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetCompressedFileSizeA(name: *const u8, hi: *mut u32) -> u32 {
    match path_status(unsafe { cstr(name) }) {
        Ok(b) => {
            if !hi.is_null() {
                unsafe { *hi = 0 };
            }
            set_error(0);
            u32_at(&b, 12)
        }
        Err(e) => fail(e, u32::MAX),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetCompressedFileSizeW(name: *const u16, hi: *mut u32) -> u32 {
    let n = z(&from_wide(unsafe { wstr(name) }));
    unsafe { GetCompressedFileSizeA(n.as_ptr(), hi) }
}

/// QueryDosDevice: what an MS-DOS device name stands for ("C:" is
/// \Device\HarddiskVolumeN, "COM1" \Device\Serial0, ...), or with no
/// name the list of them.
fn dos_device(name: &[u8]) -> Option<Vec<u8>> {
    let up = name.to_ascii_uppercase();
    if up.len() == 2 && up[1] == b':' && up[0].is_ascii_uppercase() {
        let d = up[0] - b'A';
        if GetLogicalDrives() & (1 << d) == 0 {
            return None;
        }
        return Some(match d {
            0 | 1 => alloc::format!("\\Device\\Floppy{d}").into_bytes(),
            _ => alloc::format!("\\Device\\HarddiskVolume{}", d - 1).into_bytes(),
        });
    }
    for (pre, dev) in [(&b"COM"[..], "Serial"), (b"LPT", "Parallel")] {
        if let Some(n) = up.strip_prefix(pre).and_then(|n| core::str::from_utf8(n).ok()?.parse::<u32>().ok()).filter(|n| (1..=4).contains(n)) {
            return Some(alloc::format!("\\Device\\{dev}{}", n - 1).into_bytes());
        }
    }
    match &up[..] {
        b"NUL" => Some(b"\\Device\\Null".to_vec()),
        b"PRN" => Some(b"\\DosDevices\\LPT1".to_vec()),
        b"AUX" => Some(b"\\DosDevices\\COM1".to_vec()),
        _ => None,
    }
}

fn dos_devices(name: Option<&[u8]>) -> Option<Vec<u8>> {
    let mut v = Vec::new();
    match name {
        Some(n) => {
            v = dos_device(n)?;
            v.push(0);
        }
        None => {
            let map = GetLogicalDrives();
            for i in 0..26u8 {
                if map & (1 << i) != 0 {
                    v.extend_from_slice(&[b'A' + i, b':', 0]);
                }
            }
            for d in [&b"AUX"[..], b"COM1", b"COM2", b"LPT1", b"NUL", b"PRN"] {
                v.extend_from_slice(d);
                v.push(0);
            }
        }
    }
    v.push(0);
    Some(v)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn QueryDosDeviceA(name: *const u8, buf: *mut u8, max: u32) -> u32 {
    let n = (!name.is_null()).then(|| unsafe { cstr(name) });
    let Some(v) = dos_devices(n) else { return fail(err::FILE_NOT_FOUND, 0) };
    if (max as usize) < v.len() || buf.is_null() {
        return fail(err::INSUFFICIENT_BUFFER, 0);
    }
    unsafe { core::ptr::copy_nonoverlapping(v.as_ptr(), buf, v.len()) };
    v.len() as u32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn QueryDosDeviceW(name: *const u16, buf: *mut u16, max: u32) -> u32 {
    let n = (!name.is_null()).then(|| from_wide(unsafe { wstr(name) }));
    let Some(v) = dos_devices(n.as_deref()) else { return fail(err::FILE_NOT_FOUND, 0) };
    if (max as usize) < v.len() || buf.is_null() {
        return fail(err::INSUFFICIENT_BUFFER, 0);
    }
    for (i, &c) in v.iter().enumerate() {
        unsafe { *buf.add(i) = c as u16 };
    }
    v.len() as u32
}

/// DefineDosDevice: rs2's drive letters and devices are fixed.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DefineDosDeviceA(_flags: u32, _name: *const u8, _target: *const u8) -> i32 {
    fail(err::ACCESS_DENIED, FALSE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DefineDosDeviceW(_flags: u32, _name: *const u16, _target: *const u16) -> i32 {
    fail(err::ACCESS_DENIED, FALSE)
}

/// SetVolumeLabel: OS/2's FSIL_VOLSER level (a length byte and up to 11
/// characters); NULL removes the label.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetVolumeLabelA(root: *const u8, label: *const u8) -> i32 {
    let l = if label.is_null() { &[][..] } else { unsafe { cstr(label) } };
    if l.len() > 11 {
        return fail(err::INVALID_NAME, FALSE);
    }
    let mut b = [0u8; 13];
    b[0] = l.len() as u8;
    b[1..1 + l.len()].copy_from_slice(l);
    match unsafe { os2::DosSetFSInfo(drive_of(root), 2, b.as_ptr(), 13) } {
        0 => TRUE,
        rc => fail(win_error(rc), FALSE),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetVolumeLabelW(root: *const u16, label: *const u16) -> i32 {
    let r = (!root.is_null()).then(|| z(&from_wide(unsafe { wstr(root) })));
    let l = (!label.is_null()).then(|| z(&from_wide(unsafe { wstr(label) })));
    let ptr = |v: &Option<Vec<u8>>| v.as_ref().map_or(core::ptr::null(), |x| x.as_ptr());
    unsafe { SetVolumeLabelA(ptr(&r), ptr(&l)) }
}

/// File names are in the process's ANSI code page; the OEM one is not
/// used for them (SetFileApisToOEM is accepted and changes nothing).
#[unsafe(no_mangle)]
pub extern "stdcall" fn AreFileApisANSI() -> i32 {
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetFileApisToANSI() {}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetFileApisToOEM() {}
