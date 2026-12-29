//! Small parts of MSVCRT programs import: `_XcptFilter`, `_adjust_fdiv`,
//! `_sys_errlist`, `_sys_nerr`, `_mktemp`, `_swab`, `_popen`.

/// The startup code's filter: rs2 has no "unhandled exception" filter
/// chain of its own here, so the search goes on (to the system's).
#[unsafe(no_mangle)]
pub extern "C" fn _XcptFilter(_code: u32, _pointers: usize) -> i32 {
    0
}

/// Set when the Pentium FDIV workaround is needed: never.
#[unsafe(no_mangle)]
pub static mut _adjust_fdiv: i32 = 0;

#[repr(transparent)]
pub struct Msg(*const u8);
unsafe impl Sync for Msg {}

macro_rules! errlist {
    ($($s:literal),* $(,)?) => { [$(Msg(concat!($s, "\0").as_ptr())),*] };
}

/// The messages of the errno values (strerror's).
#[unsafe(no_mangle)]
pub static _sys_errlist: [Msg; 43] = errlist![
    "No error", "Operation not permitted", "No such file or directory", "No such process", "Interrupted function call",
    "Input/output error", "No such device or address", "Arg list too long", "Exec format error", "Bad file descriptor",
    "No child processes", "Resource temporarily unavailable", "Not enough space", "Permission denied", "Bad address",
    "Unknown error", "Resource device", "File exists", "Improper link", "No such device", "Not a directory",
    "Is a directory", "Invalid argument", "Too many open files in system", "Too many open files",
    "Inappropriate I/O control operation", "Unknown error", "File too large", "No space left on device", "Invalid seek",
    "Read-only file system", "Too many links", "Broken pipe", "Domain error", "Result too large", "Unknown error",
    "Resource deadlock avoided", "Unknown error", "Filename too long", "No locks available", "Function not implemented",
    "Directory not empty", "Illegal byte sequence",
];

#[unsafe(no_mangle)]
pub static mut _sys_nerr: i32 = 43;

/// _mktemp(template): the trailing "XXXXXX" become a letter and the
/// process id (5 digits); the first letter from 'a' that names no file.
/// NULL when there is no such template or every letter is taken.
/// _wmktemp: _mktemp's wide form.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wmktemp(t: *mut u16) -> *mut u16 {
    unsafe {
        if t.is_null() {
            return t;
        }
        let mut n = 0;
        while *t.add(n) != 0 {
            n += 1;
        }
        if n < 6 || (n - 6..n).any(|i| *t.add(i) != b'X' as u16) {
            return core::ptr::null_mut();
        }
        let mut pid = crate::k::GetCurrentProcessId() % 100_000;
        for i in (n - 5..n).rev() {
            *t.add(i) = (b'0' + (pid % 10) as u8) as u16;
            pid /= 10;
        }
        for c in b'a'..=b'z' {
            *t.add(n - 6) = c as u16;
            if crate::k::GetFileAttributesW(t) == u32::MAX {
                return t;
            }
        }
        core::ptr::null_mut()
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mktemp(t: *mut u8) -> *mut u8 {
    unsafe {
        if t.is_null() {
            return t;
        }
        let n = crate::cstr(t).len();
        if n < 6 || (n - 6..n).any(|i| *t.add(i) != b'X') {
            return core::ptr::null_mut();
        }
        let mut pid = crate::k::GetCurrentProcessId() % 100_000;
        for i in (n - 5..n).rev() {
            *t.add(i) = b'0' + (pid % 10) as u8;
            pid /= 10;
        }
        for c in b'a'..=b'z' {
            *t.add(n - 6) = c;
            if crate::k::GetFileAttributesA(t) == u32::MAX {
                return t;
            }
        }
        core::ptr::null_mut()
    }
}

/// _swab(src, dst, n): swap the bytes of each pair.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _swab(src: *const u8, dst: *mut u8, n: i32) {
    let mut i = 0;
    while i + 1 < n {
        unsafe {
            let (a, b) = (*src.add(i as usize), *src.add(i as usize + 1));
            *dst.add(i as usize) = b;
            *dst.add(i as usize + 1) = a;
        }
        i += 2;
    }
}

/// _popen(command, mode): pipes to other programs are not here yet (NULL,
/// errno ENOSYS); programs that offer a shell command (ISQL) go on.
#[unsafe(no_mangle)]
pub extern "C" fn _popen(_cmd: *const u8, _mode: *const u8) -> *mut u8 {
    crate::set_errno(40);
    core::ptr::null_mut()
}

#[unsafe(no_mangle)]
pub extern "C" fn _pclose(_f: *mut u8) -> i32 {
    -1
}
