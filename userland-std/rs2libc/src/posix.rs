//! What C and C++ in std programs call besides std's own needs (x86-64;
//! docs/STD64.md, "C and C++"). stdio, printf and the like are C, in
//! userland-std/libc.

use core::ffi::{c_char, c_int, c_ulong, c_void};

use libc::{off_t, size_t, ssize_t};

use crate::errno::{fail, fail_os2};
use crate::file;
use crate::sys::*;

// glibc's x86-64 `struct stat` is its `stat64`, and off_t is 64 bits.

#[unsafe(no_mangle)]
pub unsafe extern "C" fn stat(path: *const c_char, buf: *mut libc::stat64) -> c_int {
    unsafe { file::stat64(path, buf) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn lstat(path: *const c_char, buf: *mut libc::stat64) -> c_int {
    unsafe { file::lstat64(path, buf) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fstatat(dir: c_int, path: *const c_char, buf: *mut libc::stat64, flags: c_int) -> c_int {
    unsafe { file::fstatat64(dir, path, buf, flags) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pread(fd: c_int, buf: *mut c_void, n: size_t, off: off_t) -> ssize_t {
    unsafe { file::pread64(fd, buf, n, off) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pwrite(fd: c_int, buf: *const c_void, n: size_t, off: off_t) -> ssize_t {
    unsafe { file::pwrite64(fd, buf, n, off) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn truncate(path: *const c_char, len: off_t) -> c_int {
    unsafe {
        let fd = file::open64(path, libc::O_WRONLY | libc::O_CLOEXEC, 0);
        if fd < 0 {
            return -1;
        }
        let r = file::ftruncate64(fd, len);
        let e = crate::errno::errno();
        file::close(fd);
        crate::errno::set_errno(e);
        r
    }
}

/// Set a file's times, to the microsecond.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn utimes(path: *const c_char, tv: *const libc::timeval) -> c_int {
    unsafe { file::lutimes(path, tv) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn statvfs(path: *const c_char, s: *mut libc::statvfs) -> c_int {
    let p = file::full_path(&unsafe { file::c_path(path) });
    let drive = match &p[..] {
        [d, b':', ..] => (d.to_ascii_uppercase() - b'A' + 1) as u32,
        _ => 0,
    };
    // FSALLOCATE: file system, sectors per unit, units, units free, bytes
    // per sector.
    let mut a = [0u32; 5];
    let rc = unsafe { DosQueryFSInfo(drive, 1, a.as_mut_ptr(), 18) };
    if rc != 0 {
        return fail_os2(rc);
    }
    unsafe {
        core::ptr::write_bytes(s, 0, 1);
        (*s).f_bsize = a[1] as c_ulong * (a[4] & 0xffff) as c_ulong;
        (*s).f_frsize = (*s).f_bsize;
        (*s).f_blocks = a[2] as _;
        (*s).f_bfree = a[3] as _;
        (*s).f_bavail = a[3] as _;
        (*s).f_namemax = 255;
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn fstatvfs(_fd: c_int, s: *mut libc::statvfs) -> c_int {
    unsafe { statvfs(c".".as_ptr(), s) }
}

/// The main thread's stack, and the descriptors there can be; nothing else
/// has a limit.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getrlimit(what: c_int, r: *mut libc::rlimit) -> c_int {
    let (cur, max) = match what as u32 {
        libc::RLIMIT_STACK => (crate::thread::main_stack() as u64, crate::thread::main_stack() as u64),
        libc::RLIMIT_NOFILE => (4096, 4096),
        libc::RLIMIT_CORE => (0, libc::RLIM_INFINITY),
        _ => (libc::RLIM_INFINITY, libc::RLIM_INFINITY),
    };
    unsafe { *r = libc::rlimit { rlim_cur: cur, rlim_max: max } };
    0
}

/// Limits can be set to what they are, or lower (without effect).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn setrlimit(what: c_int, r: *const libc::rlimit) -> c_int {
    unsafe {
        let mut now: libc::rlimit = core::mem::zeroed();
        getrlimit(what, &mut now);
        if (*r).rlim_cur > (*r).rlim_max {
            return fail(libc::EINVAL);
        }
        if (*r).rlim_max > now.rlim_max { fail(libc::EPERM) } else { 0 }
    }
}

/// The time since the program started, as user time (that is also what
/// CLOCK_PROCESS_CPUTIME_ID has).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn getrusage(_who: c_int, r: *mut libc::rusage) -> c_int {
    let us = crate::time::monotonic_ns() / 1000;
    unsafe {
        core::ptr::write_bytes(r, 0, 1);
        (*r).ru_utime.tv_sec = (us / 1_000_000) as _;
        (*r).ru_utime.tv_usec = (us % 1_000_000) as _;
    }
    0
}

/// Only thread names, which OS/2 has nowhere to put.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn prctl(op: c_int, _a: c_ulong, _b: c_ulong, _c: c_ulong, _d: c_ulong) -> c_int {
    if op == libc::PR_SET_NAME { 0 } else { fail(libc::EINVAL) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sched_setaffinity(_pid: c_int, _size: size_t, _set: *const c_void) -> c_int {
    fail(libc::ENOSYS)
}
