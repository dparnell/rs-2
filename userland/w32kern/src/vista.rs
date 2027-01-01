//! What KERNEL32 has had since Windows Vista and programs of today start
//! with: condition variables, one-time initialisation, file information by
//! class, paths of handles, attribute lists for new processes, and the
//! `Ex` calls that take locale names (Sublime Text, Python 3).

use alloc::collections::VecDeque;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::file::*;
use crate::handles::{self, Obj};
use crate::sync::*;
use crate::text::{from_wide, to_wide, wupper};
use crate::{err, fail, put_wstr, set_error, wstr, z, Global, FALSE, TRUE};

const ERROR_TIMEOUT: u32 = 1460;
const ERROR_BAD_LENGTH: u32 = 24;

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn InitializeCriticalSectionEx(cs: *mut CriticalSection, spin: u32, _flags: u32) -> i32 {
    unsafe { InitializeCriticalSectionAndSpinCount(cs, spin) }
}

// ---- Condition variables ----
//
// The variable's own word stays 0: who waits is in a list here, by the
// variable's address, each thread with an event of its own. A thread is
// in the list before it lets go of the lock, so no wakeup is lost.

static SLEEPERS: Global<VecDeque<(usize, Arc<Waitable>)>> = Global::new(VecDeque::new());

fn signal(e: &Waitable) {
    e.update(|k| {
        if let Kind::Event { signaled, .. } = k {
            *signaled = true;
        }
    });
}

/// Sleep on `cv`, letting go of the lock meanwhile.
fn sleep_on(cv: usize, ms: u32, release: impl FnOnce(), acquire: impl FnOnce()) -> i32 {
    let ev = Waitable::new(Kind::Event { manual: false, signaled: false });
    SLEEPERS.with(|s| s.push_back((cv, ev.clone())));
    release();
    let mut woken = wait(core::slice::from_ref(&ev), false, ms) == WAIT_OBJECT_0;
    if !woken {
        // (Woken between the time running out and now: no longer listed.)
        woken = SLEEPERS.with(|s| match s.iter().position(|(_, e)| Arc::ptr_eq(e, &ev)) {
            Some(i) => {
                s.remove(i);
                false
            }
            None => true,
        });
    }
    acquire();
    if woken { TRUE } else { fail(ERROR_TIMEOUT, FALSE) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn InitializeConditionVariable(cv: *mut usize) {
    unsafe { cv.write(0) };
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SleepConditionVariableCS(cv: *mut usize, cs: *mut CriticalSection, ms: u32) -> i32 {
    sleep_on(cv as usize, ms, || unsafe { LeaveCriticalSection(cs) }, || unsafe { EnterCriticalSection(cs) })
}

/// SleepConditionVariableSRW: CONDITION_VARIABLE_LOCKMODE_SHARED is 1.
#[unsafe(no_mangle)]
pub extern "stdcall" fn SleepConditionVariableSRW(cv: *mut usize, lock: *mut u32, ms: u32, flags: u32) -> i32 {
    if flags & 1 != 0 {
        sleep_on(cv as usize, ms, || ReleaseSRWLockShared(lock), || AcquireSRWLockShared(lock))
    } else {
        sleep_on(cv as usize, ms, || ReleaseSRWLockExclusive(lock), || AcquireSRWLockExclusive(lock))
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WakeConditionVariable(cv: *mut usize) {
    let e = SLEEPERS.with(|s| s.iter().position(|x| x.0 == cv as usize).and_then(|i| s.remove(i)));
    if let Some((_, e)) = e {
        signal(&e);
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WakeAllConditionVariable(cv: *mut usize) {
    let mut all = Vec::new();
    SLEEPERS.with(|s| {
        s.retain(|x| {
            if x.0 == cv as usize {
                all.push(x.1.clone());
            }
            x.0 != cv as usize
        })
    });
    for e in all {
        signal(&e);
    }
}

// ---- One-time initialisation ----
//
// INIT_ONCE's word: 0 before, 1 while a thread does it, 3 while threads
// do it side by side (INIT_ONCE_ASYNC), the context | 2 once it is done.

const ONCE_BUSY: usize = 1;
const ONCE_DONE: usize = 2;
const ONCE_ASYNC: usize = 3;
const INIT_ONCE_CHECK_ONLY: u32 = 1;
const INIT_ONCE_ASYNC: u32 = 2;
const INIT_ONCE_INIT_FAILED: u32 = 4;

fn once<'a>(p: *mut usize) -> &'a AtomicUsize {
    unsafe { AtomicUsize::from_ptr(p) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn InitOnceInitialize(p: *mut usize) {
    once(p).store(0, Ordering::Release);
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn InitOnceBeginInitialize(p: *mut usize, flags: u32, pending: *mut i32, context: *mut usize) -> i32 {
    let busy = if flags & INIT_ONCE_ASYNC != 0 { ONCE_ASYNC } else { ONCE_BUSY };
    let mut n = 0u32;
    loop {
        let v = once(p).load(Ordering::Acquire);
        if v & 3 == ONCE_DONE {
            unsafe {
                *pending = FALSE;
                if !context.is_null() {
                    *context = v & !3;
                }
            }
            return TRUE;
        }
        if flags & INIT_ONCE_CHECK_ONLY != 0 {
            unsafe { *pending = TRUE };
            return fail(err::GEN_FAILURE, FALSE);
        }
        if v == 0 && once(p).compare_exchange(0, busy, Ordering::AcqRel, Ordering::Relaxed).is_err() {
            continue;
        }
        if v == 0 || (v == ONCE_ASYNC && busy == ONCE_ASYNC) {
            unsafe { *pending = TRUE };
            return TRUE;
        }
        if v == ONCE_ASYNC || busy == ONCE_ASYNC {
            return fail(err::INVALID_PARAMETER, FALSE);
        }
        n += 1;
        Sleep((n > 50) as u32);
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn InitOnceComplete(p: *mut usize, flags: u32, context: usize) -> i32 {
    let busy = if flags & INIT_ONCE_ASYNC != 0 { ONCE_ASYNC } else { ONCE_BUSY };
    if context & 3 != 0 || (flags & INIT_ONCE_INIT_FAILED != 0 && busy == ONCE_ASYNC) {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let new = if flags & INIT_ONCE_INIT_FAILED != 0 { 0 } else { context | ONCE_DONE };
    match once(p).compare_exchange(busy, new, Ordering::AcqRel, Ordering::Relaxed) {
        Ok(_) => TRUE,
        // Another thread was first (INIT_ONCE_ASYNC), or nobody began.
        Err(_) => fail(err::GEN_FAILURE, FALSE),
    }
}

/// InitOnceExecuteOnce(once, f(once, parameter, context), ...).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn InitOnceExecuteOnce(p: *mut usize, f: usize, parameter: usize, context: *mut usize) -> i32 {
    let mut pending = FALSE;
    let mut cx = 0usize;
    unsafe {
        if InitOnceBeginInitialize(p, 0, &mut pending, &mut cx) == FALSE {
            return FALSE;
        }
        if pending != FALSE {
            let ok = crate::call(f, p as usize, parameter, &raw mut cx as usize, 0) as i32;
            InitOnceComplete(p, if ok == 0 { INIT_ONCE_INIT_FAILED } else { 0 }, if ok == 0 { 0 } else { cx & !3 });
            if ok == 0 {
                return FALSE;
            }
        }
        if !context.is_null() {
            *context = cx;
        }
    }
    TRUE
}

// ---- Text ----

/// LCMapStringEx: as LCMapString, whose locale does not matter here.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LCMapStringEx(_locale: *const u16, flags: u32, s: *const u16, n: i32, d: *mut u16, size: i32, _version: usize, _res: usize, _sort: usize) -> i32 {
    unsafe { crate::text::LCMapStringW(0, flags, s, n, d, size) }
}

/// CompareStringOrdinal: by code units, `fold` without regard to case.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CompareStringOrdinal(a: *const u16, na: i32, b: *const u16, nb: i32, fold: i32) -> i32 {
    if a.is_null() || b.is_null() {
        return fail(err::INVALID_PARAMETER, 0);
    }
    let s = |p: *const u16, n: i32| unsafe { if n < 0 { wstr(p) } else { core::slice::from_raw_parts(p, n as usize) } };
    let f = |c: &u16| if fold != 0 { wupper(*c) } else { *c };
    2 + s(a, na).iter().map(f).cmp(s(b, nb).iter().map(f)) as i32
}

// ---- Directories, read many entries at a time ----

/// A directory handle's listing: WIN32_FIND_DATAW records, and the next.
struct Listing {
    of: Weak<Vec<u8>>,
    found: Vec<[u8; FIND_DATA_W]>,
    next: usize,
}
const FIND_DATA_W: usize = 592;

static LISTINGS: Global<Vec<Listing>> = Global::new(Vec::new());

const STATUS_BUFFER_OVERFLOW: u32 = 0x8000_0005;
const STATUS_NO_MORE_FILES: u32 = 0x8000_0006;
const STATUS_INVALID_INFO_CLASS: u32 = 0xC000_0003;
const STATUS_INVALID_HANDLE: u32 = 0xC000_0008;
const STATUS_INVALID_PARAMETER: u32 = 0xC000_000D;
const STATUS_NO_SUCH_FILE: u32 = 0xC000_000F;
const STATUS_BUFFER_TOO_SMALL: u32 = 0xC000_0023;

/// NtQueryDirectoryFile's work (W32NTDLL): entries of the directory `h`
/// matching `pattern` (null: all) into `buf`, as FILE_INFORMATION_CLASS
/// `class` lays them out. The bytes written go to `done`.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Rs2W32QueryDirectory(h: u32, buf: *mut u8, size: u32, class: u32, single: i32, pattern: *const u16, restart: i32, done: *mut u32) -> u32 {
    // Where the name goes, and the short name and the index before it.
    let (name_at, short, id) = match class {
        1 => (64, 0, 0),
        2 => (68, 0, 0),
        3 => (94, 68, 0),
        12 => (12, 0, 0),
        37 => (104, 68, 96),
        38 => (80, 0, 72),
        _ => return STATUS_INVALID_INFO_CLASS,
    };
    unsafe { *done = 0 };
    let Some(Obj::Dir(dir)) = handles::get(h) else {
        return if handles::get(h).is_some() { STATUS_INVALID_PARAMETER } else { STATUS_INVALID_HANDLE };
    };
    let mine = |l: &Listing| l.of.as_ptr() == Arc::as_ptr(&dir);
    let begun = LISTINGS.with(|v| {
        v.retain(|l| l.of.strong_count() != 0);
        v.iter().any(&mine)
    });
    if !begun || restart != 0 {
        let mut spec = to_wide(&dir);
        if spec.last() != Some(&(b'\\' as u16)) {
            spec.push(b'\\' as u16);
        }
        let all = [b'*' as u16];
        spec.extend_from_slice(if pattern.is_null() { &all } else { unsafe { wstr(pattern) } });
        spec.push(0);
        let mut found = Vec::new();
        let mut fd = [0u8; FIND_DATA_W];
        unsafe {
            let f = FindFirstFileW(spec.as_ptr(), fd.as_mut_ptr());
            if f as u32 != handles::INVALID_HANDLE_VALUE {
                loop {
                    found.push(fd);
                    if FindNextFileW(f as u32, fd.as_mut_ptr()) == FALSE {
                        break;
                    }
                }
                FindClose(f as u32);
            }
        }
        let none = found.is_empty();
        LISTINGS.with(|v| {
            v.retain(|l| !mine(l));
            v.push(Listing { of: Arc::downgrade(&dir), found, next: 0 });
        });
        if none {
            return STATUS_NO_SUCH_FILE;
        }
    }
    LISTINGS.with(|v| {
        let Some(l) = v.iter_mut().find(|l| mine(l)) else { return STATUS_NO_MORE_FILES };
        if l.next >= l.found.len() {
            return STATUS_NO_MORE_FILES;
        }
        let size = size as usize;
        let (mut at, mut last) = (0usize, None::<usize>);
        while let Some(fd) = l.found.get(l.next) {
            let w = |o: usize| u32::from_le_bytes(fd[o..o + 4].try_into().unwrap());
            let name = fd[44..44 + 520].chunks_exact(2).take_while(|c| c != b"\0\0").count() * 2;
            if at + name_at + name > size {
                if last.is_none() {
                    // The first one: what fits of its name.
                    return if size < name_at { STATUS_BUFFER_TOO_SMALL } else { STATUS_BUFFER_OVERFLOW };
                }
                break;
            }
            unsafe {
                let p = buf.add(at);
                core::ptr::write_bytes(p, 0, name_at);
                let p32 = |o: usize, x: u32| (p.add(o) as *mut u32).write_unaligned(x);
                if class == 12 {
                    p32(8, name as u32);
                } else {
                    // Created, read, written, changed; size and room.
                    for (o, from) in [(8, 4), (16, 12), (24, 20), (32, 20)] {
                        core::ptr::copy_nonoverlapping(fd[from..].as_ptr(), p.add(o), 8);
                    }
                    p32(40, w(32));
                    p32(44, w(28));
                    p32(48, (w(32).wrapping_add(4095)) & !4095);
                    p32(52, w(28));
                    p32(56, w(0));
                    p32(60, name as u32);
                }
                if short != 0 {
                    let n = fd[564..564 + 24].chunks_exact(2).take_while(|c| c != b"\0\0").count() * 2;
                    *p.add(short) = n as u8;
                    core::ptr::copy_nonoverlapping(fd[564..].as_ptr(), p.add(short + 2), n);
                }
                if id != 0 {
                    // (GetFileInformationByHandle's index.)
                    let mut full: Vec<u8> = dir.get(3..).unwrap_or(&[]).to_vec();
                    if !full.is_empty() {
                        full.push(b'\\');
                    }
                    let u: Vec<u16> = fd[44..44 + name].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
                    full.extend(from_wide(&u));
                    (p.add(id) as *mut u64).write_unaligned(path_id(&full));
                }
                core::ptr::copy_nonoverlapping(fd[44..].as_ptr(), p.add(name_at), name);
                if let Some(q) = last {
                    (buf.add(q) as *mut u32).write_unaligned((at - q) as u32);
                }
                *done = (at + name_at + name) as u32;
            }
            last = Some(at);
            l.next += 1;
            if single != 0 {
                break;
            }
            at = (at + name_at + name).next_multiple_of(8);
        }
        0
    })
}

// ---- Files by handle ----

/// GetFileInformationByHandleEx: FILE_INFO_BY_HANDLE_CLASS `class`.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetFileInformationByHandleEx(h: u32, class: u32, buf: *mut u8, size: u32) -> i32 {
    let need = match class {
        0 => 40,
        1 => 24,
        2 => 8,
        9 => 8,
        18 => 24,
        10 | 11 | 14 | 15 => {
            let (nt, restart) = match class {
                10 => (37, 0),
                11 => (37, 1),
                14 => (2, 0),
                _ => (2, 1),
            };
            let mut n = 0;
            return match unsafe { Rs2W32QueryDirectory(h, buf, size, nt, 0, core::ptr::null(), restart, &mut n) } {
                0 => TRUE,
                STATUS_NO_MORE_FILES => fail(err::NO_MORE_FILES, FALSE),
                STATUS_NO_SUCH_FILE => fail(err::FILE_NOT_FOUND, FALSE),
                STATUS_BUFFER_OVERFLOW => fail(err::MORE_DATA, FALSE),
                STATUS_BUFFER_TOO_SMALL => fail(ERROR_BAD_LENGTH, FALSE),
                STATUS_INVALID_HANDLE => fail(err::INVALID_HANDLE, FALSE),
                _ => fail(err::INVALID_PARAMETER, FALSE),
            };
        }
        _ => return fail(err::INVALID_PARAMETER, FALSE),
    };
    if size < need {
        return fail(ERROR_BAD_LENGTH, FALSE);
    }
    let mut i = [0u32; 13];
    if class != 2 && unsafe { GetFileInformationByHandle(h, i.as_mut_ptr()) } == FALSE {
        return FALSE;
    }
    let w = |o: usize, x: u32| unsafe { (buf.add(o) as *mut u32).write_unaligned(x) };
    match class {
        0 => {
            // Created, read, written, changed (as written).
            for (k, &x) in [i[1], i[2], i[3], i[4], i[5], i[6], i[5], i[6], i[0], 0].iter().enumerate() {
                w(k * 4, x);
            }
        }
        1 => {
            let dir = i[0] & 0x10 != 0;
            w(0, i[9].wrapping_add(4095) & !4095);
            w(4, i[8]);
            w(8, i[9]);
            w(12, i[8]);
            w(16, i[10]);
            w(20, (dir as u32) << 8);
        }
        2 => {
            let Some(p) = handle_path(h) else { return fail(err::INVALID_HANDLE, FALSE) };
            // Without the drive; a pipe's without "\PIPE".
            let name = to_wide(p.strip_prefix(b"\\PIPE").or(p.get(2..)).unwrap_or(&[]));
            let room = (size as usize - 4) / 2;
            w(0, name.len() as u32 * 2);
            for (k, &c) in name.iter().take(room).enumerate() {
                unsafe { (buf.add(4 + 2 * k) as *mut u16).write_unaligned(c) };
            }
            if name.len() > room {
                return fail(err::MORE_DATA, FALSE);
            }
        }
        9 => {
            w(0, i[0]);
            w(4, 0);
        }
        _ => {
            for (k, x) in [i[7], 0, i[12], i[11], 0, 0].into_iter().enumerate() {
                w(k * 4, x);
            }
        }
    }
    TRUE
}

/// SetFileInformationByHandle: times and attributes, the end of the file;
/// room set aside is nothing to do.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetFileInformationByHandle(h: u32, class: u32, buf: *const u8, size: u32) -> i32 {
    unsafe {
        match class {
            0 if size >= 40 => {
                // A time of 0 or -1 stays as it is.
                let t = |o: usize| {
                    let p = buf.add(o) as *const u32;
                    if matches!((p as *const i64).read_unaligned(), 0 | -1) { core::ptr::null() } else { p }
                };
                if SetFileTime(h, t(0), t(8), t(16)) == FALSE {
                    return FALSE;
                }
                let attr = (buf.add(32) as *const u32).read_unaligned();
                match handle_path(h) {
                    Some(p) if attr != 0 && attr & 0x10 == 0 => {
                        SetFileAttributesA(z(&p).as_ptr(), attr);
                    }
                    _ => {}
                }
                set_error(0);
                TRUE
            }
            // FileRenameInfo and FileRenameInfoEx: whether what has the
            // name is replaced (a BOOLEAN; bit 0), the directory the name is
            // in (0: none given), its length in bytes, the name.
            3 | 22 if size as usize > 2 * size_of::<usize>() + 4 => {
                let w = size_of::<usize>();
                let n = (buf.add(2 * w) as *const u32).read_unaligned() as usize / 2;
                let text = buf.add(2 * w + 4) as *const u16;
                let mut to = crate::text::from_wide(&(0..n).map(|i| text.add(i).read_unaligned()).collect::<Vec<u16>>());
                let root = (buf.add(w) as *const usize).read_unaligned() as u32;
                if root != 0 {
                    let Some(d) = handle_path(root) else { return fail(err::INVALID_HANDLE, FALSE) };
                    to = [&d[..], b"\\", &to].concat();
                }
                let Some(from) = handle_path(h) else { return fail(err::INVALID_HANDLE, FALSE) };
                crate::file::MoveFileExA(z(&from).as_ptr(), z(&to).as_ptr(), (*buf & 1) as u32)
            }
            // FileDispositionInfo: delete at the close (a BOOLEAN).
            4 if size >= 1 => {
                if crate::file::set_doomed(h, *buf != 0) { TRUE } else { fail(err::INVALID_HANDLE, FALSE) }
            }
            5 if size >= 8 => TRUE,
            // FileDispositionInfoEx: FILE_DISPOSITION_FLAG_DELETE is bit 0.
            21 if size >= 4 => {
                if crate::file::set_doomed(h, *buf & 1 != 0) { TRUE } else { fail(err::INVALID_HANDLE, FALSE) }
            }
            6 if size >= 8 => {
                let end = (buf as *const i64).read_unaligned();
                let mut was = 0i64;
                if SetFilePointerEx(h, 0, &mut was, 1) == FALSE || SetFilePointerEx(h, end, core::ptr::null_mut(), 0) == FALSE {
                    return FALSE;
                }
                let r = SetEndOfFile(h);
                SetFilePointerEx(h, was, core::ptr::null_mut(), 0);
                r
            }
            _ => fail(err::INVALID_PARAMETER, FALSE),
        }
    }
}

/// GetFinalPathNameByHandle: "\\?\C:\...", or the volume's device or no
/// volume at all (VOLUME_NAME_NT 2, VOLUME_NAME_NONE 4).
fn final_path(h: u32, flags: u32) -> Option<Vec<u8>> {
    let p = handle_path(h).filter(|p| !p.starts_with(b"\\PIPE\\"))?;
    let mut v = Vec::new();
    match flags & 7 {
        0 if p.starts_with(b"\\\\") => {
            v.extend_from_slice(b"\\\\?\\UNC");
            v.extend_from_slice(&p[1..]);
        }
        0 => {
            v.extend_from_slice(b"\\\\?\\");
            v.extend_from_slice(&p);
        }
        2 => {
            v.extend_from_slice(alloc::format!("\\Device\\HarddiskVolume{}", (p[0].to_ascii_uppercase() as u32).wrapping_sub(66)).as_bytes());
            v.extend_from_slice(p.get(2..)?);
        }
        4 => v.extend_from_slice(p.get(2..)?),
        _ => return None,
    }
    Some(v)
}

/// (The length without the NUL, or the room needed with it.)
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetFinalPathNameByHandleW(h: u32, buf: *mut u16, size: u32, flags: u32) -> u32 {
    let Some(p) = final_path(h, flags) else { return fail(err::INVALID_HANDLE, 0) };
    let w = to_wide(&p);
    if w.len() >= size as usize {
        return fail(err::NOT_ENOUGH_MEMORY, w.len() as u32 + 1);
    }
    unsafe { put_wstr(&w, buf, size) };
    w.len() as u32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetFinalPathNameByHandleA(h: u32, buf: *mut u8, size: u32, flags: u32) -> u32 {
    let Some(p) = final_path(h, flags) else { return fail(err::INVALID_HANDLE, 0) };
    if p.len() >= size as usize {
        return fail(err::NOT_ENOUGH_MEMORY, p.len() as u32 + 1);
    }
    unsafe { crate::put_str(&p, buf, size) };
    p.len() as u32
}

/// The volume a handle's file is on.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetVolumeInformationByHandleW(h: u32, name: *mut u16, nsize: u32, serial: *mut u32, maxlen: *mut u32, flags: *mut u32, fsname: *mut u16, fssize: u32) -> i32 {
    let Some(p) = handle_path(h).filter(|p| p.get(1) == Some(&b':')) else { return fail(err::INVALID_HANDLE, FALSE) };
    let root = [p[0] as u16, b':' as u16, b'\\' as u16, 0];
    unsafe { crate::extra::GetVolumeInformationW(root.as_ptr(), name, nsize, serial, maxlen, flags, fsname, fssize) }
}

/// Symbolic links: rs2's file systems make none.
#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateSymbolicLinkW(_link: *const u16, _target: *const u16, _flags: u32) -> u8 {
    fail(err::NOT_SUPPORTED, 0)
}

/// CopyFile2(from, to, parameters {size, flags, ...}): an HRESULT.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CopyFile2(from: *const u16, to: *const u16, params: *const u32) -> u32 {
    let flags = if params.is_null() { 0 } else { unsafe { params.add(1).read() } };
    if unsafe { crate::extra::CopyFileW(from, to, (flags & 1) as i32) } == FALSE {
        return 0x8007_0000 | crate::misc::GetLastError();
    }
    0
}

/// Whether a program without a path is looked for in the current
/// directory: not with NoDefaultCurrentDirectoryInExePath set.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NeedCurrentDirectoryForExePathW(name: *const u16) -> i32 {
    let var: Vec<u16> = "NoDefaultCurrentDirectoryInExePath\0".encode_utf16().collect();
    let set = unsafe { crate::process::GetEnvironmentVariableW(var.as_ptr(), core::ptr::null_mut(), 0) } != 0;
    (!set || unsafe { wstr(name) }.contains(&(b'\\' as u16))) as i32
}

// ---- Named pipes ----

fn pipe_pid(h: u32, server: bool, pid: *mut u32) -> i32 {
    unsafe extern "C" {
        #[link_name = "RS2API.453"]
        fn Rs2W32PipePid(hf: u32, server: u32, pid: *mut u32) -> u32;
    }
    let Some(hf) = handles::file(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    match unsafe { Rs2W32PipePid(hf, server as u32, pid) } {
        0 => TRUE,
        rc => fail(crate::win_error(rc), FALSE),
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetNamedPipeServerProcessId(h: u32, pid: *mut u32) -> i32 {
    pipe_pid(h, true, pid)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetNamedPipeClientProcessId(h: u32, pid: *mut u32) -> i32 {
    pipe_pid(h, false, pid)
}

// ---- Timers ----

/// CreateWaitableTimerEx: CREATE_WAITABLE_TIMER_MANUAL_RESET is 1.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateWaitableTimerExW(sa: usize, name: *const u16, flags: u32, _access: u32) -> usize {
    unsafe { crate::ipc::CreateWaitableTimerW(sa, (flags & 1) as i32, name) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetWaitableTimerEx(h: u32, due: *const i64, period: i32, routine: usize, arg: usize, _wake: usize, _delay: u32) -> i32 {
    unsafe { crate::ipc::SetWaitableTimer(h, due, period, routine, arg, 0) }
}

// ---- Processes ----
//
// An attribute list for CreateProcess (EXTENDED_STARTUPINFO_PRESENT): how
// many it has room for and has (two ULONGs), then from LIST_HEAD on each
// one's number, value and size. Of these CreateProcess looks at the pseudo
// console. Inherited handles are all inherited, not only those listed
// (PROC_THREAD_ATTRIBUTE_HANDLE_LIST).

const LIST_HEAD: usize = 24;
pub const ATTRIBUTE_PSEUDOCONSOLE: usize = 0x2_0016;

/// The value of an attribute in a list.
pub unsafe fn attribute(list: *const u8, which: usize) -> Option<usize> {
    if list.is_null() {
        return None;
    }
    let n = unsafe { *(list as *const u32).add(1) } as usize;
    let at = unsafe { list.add(LIST_HEAD) } as *const usize;
    (0..n).find(|i| unsafe { *at.add(i * 3) } == which).map(|i| unsafe { *at.add(i * 3 + 1) })
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn InitializeProcThreadAttributeList(list: *mut u8, count: u32, _flags: u32, size: *mut usize) -> i32 {
    let need = LIST_HEAD + count as usize * 3 * size_of::<usize>();
    let have = unsafe { size.replace(need) };
    if list.is_null() || have < need {
        return fail(err::INSUFFICIENT_BUFFER, FALSE);
    }
    unsafe {
        core::ptr::write_bytes(list, 0, need);
        *(list as *mut u32) = count;
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn UpdateProcThreadAttribute(list: *mut u8, _flags: u32, attribute: usize, value: usize, size: usize, _old: usize, _ret: usize) -> i32 {
    unsafe {
        let head = list as *mut u32;
        let (room, n) = (*head as usize, *head.add(1) as usize);
        let at = list.add(LIST_HEAD) as *mut usize;
        let i = (0..n).find(|i| *at.add(i * 3) == attribute).unwrap_or(n);
        if i >= room {
            return fail(err::INSUFFICIENT_BUFFER, FALSE);
        }
        for (k, v) in [attribute, value, size].into_iter().enumerate() {
            *at.add(i * 3 + k) = v;
        }
        *head.add(1) = n.max(i + 1) as u32;
    }
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeleteProcThreadAttributeList(_list: *mut u8) {}

/// Process snapshots: not here.
#[unsafe(no_mangle)]
pub extern "stdcall" fn PssCaptureSnapshot(_process: usize, _flags: u32, _context: u32, _out: *mut usize) -> u32 {
    err::NOT_SUPPORTED
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PssQuerySnapshot(_snapshot: usize, _class: u32, _buf: usize, _size: u32) -> u32 {
    err::NOT_SUPPORTED
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PssFreeSnapshot(_process: usize, _snapshot: usize) -> u32 {
    err::NOT_SUPPORTED
}

// ---- Processors ----

/// How many processors there are (all in group 0).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetActiveProcessorCount(_group: u32) -> u32 {
    // SYSTEM_INFO's dwNumberOfProcessors comes after a ULONG, dwPageSize,
    // two pointers and the mask.
    let mut si = [0usize; 12];
    unsafe {
        crate::misc::GetSystemInfo(si.as_mut_ptr().cast());
        (si.as_ptr() as *const u8).add(8 + 3 * size_of::<usize>()).cast::<u32>().read()
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCurrentProcessorNumber() -> u32 {
    0
}

/// One NUMA node, 0, with all processors.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetNumaHighestNodeNumber(n: *mut u32) -> i32 {
    unsafe { *n = 0 };
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetNumaNodeProcessorMask(node: u32, mask: *mut u64) -> i32 {
    if node & 0xff != 0 {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    unsafe { *mask = (1u64 << GetActiveProcessorCount(0).min(63)) - 1 };
    TRUE
}

/// No large pages.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GetLargePageMinimum() -> usize {
    0
}

/// The thread's stack, lowest address and end (the TEB's).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetCurrentThreadStackLimits(low: *mut usize, high: *mut usize) {
    let here = &raw const low as usize;
    let mut mbi = [0usize; 8];
    unsafe {
        crate::mem::VirtualQuery(here, mbi.as_mut_ptr().cast(), size_of_val(&mbi));
        *low = mbi[1];
        *high = teb_stack_base();
    }
}

fn teb_stack_base() -> usize {
    let v: usize;
    unsafe {
        #[cfg(target_arch = "x86")]
        core::arch::asm!("mov {}, fs:[4]", out(reg) v, options(nostack, readonly));
        #[cfg(target_arch = "x86_64")]
        core::arch::asm!("mov {}, gs:[8]", out(reg) v, options(nostack, readonly));
    }
    v
}

// ---- DLL directories ----

/// AddDllDirectory: a cookie; LoadLibraryEx looks where it looks anyway.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn AddDllDirectory(dir: *const u16) -> usize {
    static NEXT: AtomicUsize = AtomicUsize::new(1);
    if GetFileAttributesW_dir(dir) { NEXT.fetch_add(1, Ordering::Relaxed) } else { fail(err::FILE_NOT_FOUND, 0) }
}

#[allow(non_snake_case)]
fn GetFileAttributesW_dir(dir: *const u16) -> bool {
    let a = unsafe { GetFileAttributesW(dir) };
    a != u32::MAX && a & 0x10 != 0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RemoveDllDirectory(cookie: usize) -> i32 {
    (cookie != 0) as i32
}

/// GenerateConsoleCtrlEvent: Ctrl+C and Ctrl+Break for a process group.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GenerateConsoleCtrlEvent(_event: u32, _group: u32) -> i32 {
    fail(err::NOT_SUPPORTED, FALSE)
}

// ---- PATHCCH (api-ms-win-core-path) ----

const E_INVALIDARG: u32 = 0x8007_0057;
const TOO_LONG: u32 = 0x8007_00CE;

/// The length of a path's root ("C:\", "\\server\share\", "\", with
/// "\\?\" before it); None: it has none.
fn root_len(p: &[u16]) -> Option<usize> {
    let s = b'\\' as u16;
    let mut at = 0;
    let low = |c: u16| (c as u8 | 32) as u16;
    if p.starts_with(&[s, s, b'?' as u16, s]) {
        at = 4;
        if p.len() >= 8 && low(p[4]) == b'u' as u16 && low(p[5]) == b'n' as u16 && low(p[6]) == b'c' as u16 && p[7] == s {
            at = 8;
        }
    } else if p.starts_with(&[s, s]) {
        at = 2;
    }
    if at == 2 || at == 8 {
        // The server and the share.
        let mut n = 0;
        while at < p.len() && n < 2 {
            n += (p[at] == s) as u32;
            at += 1;
        }
        return Some(at);
    }
    match p.get(at..)? {
        [d, c, rest @ ..] if *c == b':' as u16 && (*d as u8).is_ascii_alphabetic() => Some(at + 2 + (rest.first() == Some(&s)) as usize),
        [c, ..] if *c == s && at == 0 => Some(1),
        _ => None,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn PathCchSkipRoot(path: *const u16, end: *mut *const u16) -> u32 {
    if path.is_null() || end.is_null() {
        return E_INVALIDARG;
    }
    match root_len(unsafe { wstr(path) }) {
        Some(n) => {
            unsafe { *end = path.add(n) };
            0
        }
        None => E_INVALIDARG,
    }
}

/// PathCchStripPrefix: `\\?\C:\x` is `C:\x`, `\\?\UNC\x` is `\\x`; S_FALSE
/// when there is no such prefix.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn PathCchStripPrefix(path: *mut u16, size: usize) -> u32 {
    if path.is_null() || size == 0 || size > 0x8000 {
        return 0x8007_0057;
    }
    let s = unsafe { core::slice::from_raw_parts_mut(path, size) };
    let Some(n) = s.iter().position(|&c| c == 0) else { return 0x8007_0057 };
    let is = |at: usize, t: &[u8]| at + t.len() <= n && t.iter().enumerate().all(|(i, &c)| s[at + i] < 128 && (s[at + i] as u8).eq_ignore_ascii_case(&c));
    let (from, to) = if is(0, b"\\\\?\\UNC\\") {
        (8, 2)
    } else if is(0, b"\\\\?\\") && n > 5 && s[5] == b':' as u16 {
        (4, 0)
    } else {
        return 1;
    };
    s.copy_within(from..=n, to);
    0
}

/// PathCchCombineEx: `more` after `path`, "." and ".." worked out.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn PathCchCombineEx(out: *mut u16, size: usize, path: *const u16, more: *const u16, flags: u32) -> u32 {
    let s = b'\\' as u16;
    if out.is_null() || size == 0 || (path.is_null() && more.is_null()) {
        return E_INVALIDARG;
    }
    let (p, m) = unsafe { (wstr(path), wstr(more)) };
    let whole: Vec<u16> = match root_len(m) {
        // (A rooted one without a drive is on the first one's.)
        Some(1) => p[..root_len(p).map_or(0, |n| if n > 0 && p[n - 1] == s { n - 1 } else { n })].iter().chain(m).copied().collect(),
        Some(_) => m.to_vec(),
        None if p.is_empty() || m.is_empty() || p.last() == Some(&s) => p.iter().chain(m).copied().collect(),
        None => p.iter().chain(&[s]).chain(m).copied().collect(),
    };
    let root = root_len(&whole).unwrap_or(0);
    let mut parts: Vec<&[u16]> = Vec::new();
    let dot = b'.' as u16;
    for x in whole[root..].split(|&c| c == s) {
        match x {
            [a] if *a == dot => {}
            [a, b] if *a == dot && *b == dot => {
                parts.pop();
            }
            _ => parts.push(x),
        }
    }
    let mut v = whole[..root].to_vec();
    v.extend(parts.join(&s));
    // PATHCCH_ALLOW_LONG_PATHS 1
    if v.len() >= size || (v.len() >= 260 && flags & 1 == 0) {
        unsafe { *out = 0 };
        return TOO_LONG;
    }
    unsafe { put_wstr(&v, out, size as u32) };
    0
}
