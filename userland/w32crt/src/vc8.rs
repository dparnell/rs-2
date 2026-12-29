//! What Visual C++ 2005's runtime (MSVCR80) has that programs import and
//! the older ones lack: encoded pointers, more of the "secure" string
//! functions, and the calls its C++ library (MSVCP80.DLL, and MSVCP71.DLL
//! before it) makes into the C runtime: the locale's handles and names,
//! std::bad_cast. Oracle's 11g client (its DLLs, sqlplus, MFC80) needs
//! them. The only locale is "C".

use alloc::vec::Vec;

use crate::fmt::{Args, StrInput, scan_impl, units_a};
use crate::stdio::{self, File};
use crate::time::Tm;
use crate::{cstr, k, wstr};

const EINVAL: i32 = 22;
const ERANGE: i32 = 34;
const STRUNCATE: i32 = 80;
const TRUNCATE: usize = usize::MAX;

// ---- Encoded pointers ----

/// `_encode_pointer`: the pointer itself (`_encoded_null` is 0 too).
#[unsafe(no_mangle)]
pub extern "C" fn _encode_pointer(p: usize) -> usize {
    p
}

#[unsafe(no_mangle)]
pub extern "C" fn _decode_pointer(p: usize) -> usize {
    p
}

// ---- Results into sized buffers ----

fn fail(e: i32) -> i32 {
    crate::set_errno(e);
    e
}

/// `s` and a NUL into `d` of `size` units; ERANGE (and an empty `d`) when
/// they do not fit.
unsafe fn put<T: Copy + Default>(d: *mut T, size: usize, s: &[T]) -> i32 {
    if d.is_null() || size == 0 {
        return fail(EINVAL);
    }
    if s.len() >= size {
        unsafe { *d = T::default() };
        return fail(ERANGE);
    }
    unsafe {
        core::ptr::copy_nonoverlapping(s.as_ptr(), d, s.len());
        *d.add(s.len()) = T::default();
    }
    0
}

/// The text of `neg` and `v` in `radix`.
fn digits(neg: bool, mut v: u64, radix: i32) -> Option<Vec<u8>> {
    if !(2..=36).contains(&radix) {
        return None;
    }
    let mut out = Vec::new();
    loop {
        out.push(b"0123456789abcdefghijklmnopqrstuvwxyz"[(v % radix as u64) as usize]);
        v /= radix as u64;
        if v == 0 {
            break;
        }
    }
    if neg {
        out.push(b'-');
    }
    out.reverse();
    Some(out)
}

unsafe fn num_a(d: *mut u8, size: usize, neg: bool, v: u64, radix: i32) -> i32 {
    match digits(neg, v, radix) {
        Some(s) => unsafe { put(d, size, &s) },
        None => fail(EINVAL),
    }
}

unsafe fn num_w(d: *mut u16, size: usize, neg: bool, v: u64, radix: i32) -> i32 {
    match digits(neg, v, radix) {
        Some(s) => unsafe { put(d, size, &s.iter().map(|&c| c as u16).collect::<Vec<u16>>()) },
        None => fail(EINVAL),
    }
}

/// A signed long's digits: the sign only in radix 10.
fn split32(v: i32, radix: i32) -> (bool, u64) {
    if radix == 10 && v < 0 { (true, v.unsigned_abs() as u64) } else { (false, v as u32 as u64) }
}

fn split64(v: i64, radix: i32) -> (bool, u64) {
    if radix == 10 && v < 0 { (true, v.unsigned_abs()) } else { (false, v as u64) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _itoa_s(v: i32, d: *mut u8, size: usize, radix: i32) -> i32 {
    let (n, v) = split32(v, radix);
    unsafe { num_a(d, size, n, v, radix) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _ltoa_s(v: i32, d: *mut u8, size: usize, radix: i32) -> i32 {
    unsafe { _itoa_s(v, d, size, radix) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _ultoa_s(v: u32, d: *mut u8, size: usize, radix: i32) -> i32 {
    unsafe { num_a(d, size, false, v as u64, radix) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _i64toa_s(v: i64, d: *mut u8, size: usize, radix: i32) -> i32 {
    let (n, v) = split64(v, radix);
    unsafe { num_a(d, size, n, v, radix) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _ui64toa_s(v: u64, d: *mut u8, size: usize, radix: i32) -> i32 {
    unsafe { num_a(d, size, false, v, radix) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _itow_s(v: i32, d: *mut u16, size: usize, radix: i32) -> i32 {
    let (n, v) = split32(v, radix);
    unsafe { num_w(d, size, n, v, radix) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _ltow_s(v: i32, d: *mut u16, size: usize, radix: i32) -> i32 {
    unsafe { _itow_s(v, d, size, radix) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _ultow_s(v: u32, d: *mut u16, size: usize, radix: i32) -> i32 {
    unsafe { num_w(d, size, false, v as u64, radix) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _i64tow_s(v: i64, d: *mut u16, size: usize, radix: i32) -> i32 {
    let (n, v) = split64(v, radix);
    unsafe { num_w(d, size, n, v, radix) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _ui64tow_s(v: u64, d: *mut u16, size: usize, radix: i32) -> i32 {
    unsafe { num_w(d, size, false, v, radix) }
}

// ---- Multibyte and wide ----

/// `mbstowcs_s(&done, d, size, s, count)`: `done` counts the NUL.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn mbstowcs_s(done: *mut usize, d: *mut u16, size: usize, s: *const u8, count: usize) -> i32 {
    if !done.is_null() {
        unsafe { *done = 0 };
    }
    if s.is_null() || (d.is_null() != (size == 0)) {
        return fail(EINVAL);
    }
    let src = unsafe { cstr(s) };
    let mut w = alloc::vec![0u16; src.len() + 1];
    let n = unsafe { k::MultiByteToWideChar(0, 0, src.as_ptr(), src.len() as i32, w.as_mut_ptr(), w.len() as i32) }.max(0) as usize;
    unsafe { sized(done, d, size, &w[..n], count) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn wcstombs_s(done: *mut usize, d: *mut u8, size: usize, s: *const u16, count: usize) -> i32 {
    if !done.is_null() {
        unsafe { *done = 0 };
    }
    if s.is_null() || (d.is_null() != (size == 0)) {
        return fail(EINVAL);
    }
    let src = unsafe { wstr(s) };
    let mut b = alloc::vec![0u8; src.len() * 2 + 1];
    let n = unsafe { k::WideCharToMultiByte(0, 0, src.as_ptr(), src.len() as i32, b.as_mut_ptr(), b.len() as i32, core::ptr::null(), core::ptr::null_mut()) };
    unsafe { sized(done, d, size, &b[..n.max(0) as usize], count) }
}

/// The rest of the two above: at most `count` units of `s` to `d`.
unsafe fn sized<T: Copy + Default>(done: *mut usize, d: *mut T, size: usize, s: &[T], count: usize) -> i32 {
    let mut s = s;
    let mut e = 0;
    if !d.is_null() {
        if count != TRUNCATE {
            s = &s[..s.len().min(count)];
        } else if s.len() >= size {
            s = &s[..size - 1];
            e = STRUNCATE;
        }
        let r = unsafe { put(d, size, s) };
        if r != 0 {
            return r;
        }
    }
    if !done.is_null() {
        unsafe { *done = s.len() + 1 };
    }
    e
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wcslwr_s(s: *mut u16, size: usize) -> i32 {
    if s.is_null() || unsafe { wstr(s) }.len() >= size {
        return fail(EINVAL);
    }
    unsafe { crate::string::_wcslwr(s) };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wcsupr_s(s: *mut u16, size: usize) -> i32 {
    if s.is_null() || unsafe { wstr(s) }.len() >= size {
        return fail(EINVAL);
    }
    unsafe { crate::string::_wcsupr(s) };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mbslwr_s(s: *mut u8, size: usize) -> i32 {
    unsafe { crate::vc10::_strlwr_s(s, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mbsupr_s(s: *mut u8, size: usize) -> i32 {
    unsafe { crate::vc10::_strupr_s(s, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mbsnbcpy_s(d: *mut u8, size: usize, s: *const u8, count: usize) -> i32 {
    unsafe { crate::vc10::strncpy_s(d, size, s, count) }
}

/// The code page is a single-byte one: no trail bytes.
#[unsafe(no_mangle)]
pub extern "C" fn _ismbbtrail(_c: u32) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mbscoll(a: *const u8, b: *const u8) -> i32 {
    unsafe { crate::string::strcoll(a, b) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mbsicoll(a: *const u8, b: *const u8) -> i32 {
    unsafe { crate::string::_stricoll(a, b) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wcsicoll(a: *const u16, b: *const u16) -> i32 {
    unsafe { crate::string::_wcsicmp(a, b) }
}

// ---- Paths ----

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _makepath_s(d: *mut u8, size: usize, drive: *const u8, dir: *const u8, name: *const u8, ext: *const u8) -> i32 {
    let len = |p: *const u8| if p.is_null() { 0 } else { unsafe { cstr(p) }.len() };
    let mut b = alloc::vec![0u8; len(drive) + len(dir) + len(name) + len(ext) + 8];
    unsafe {
        crate::fs::_makepath(b.as_mut_ptr(), drive, dir, name, ext);
        put(d, size, cstr(b.as_ptr()))
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wmakepath_s(d: *mut u16, size: usize, drive: *const u16, dir: *const u16, name: *const u16, ext: *const u16) -> i32 {
    let empty = [0u16];
    let or = |p: *const u16| if p.is_null() { empty.as_ptr() } else { p };
    let (drive, dir, name, ext) = (or(drive), or(dir), or(name), or(ext));
    let len = |p: *const u16| unsafe { wstr(p) }.len();
    let mut b = alloc::vec![0u16; len(drive) + len(dir) + len(name) + len(ext) + 8];
    unsafe {
        crate::mbs::_wmakepath(b.as_mut_ptr(), drive, dir, name, ext);
        put(d, size, wstr(b.as_ptr()))
    }
}

/// Give one part of a split path; a null buffer (size 0) wants none.
unsafe fn part<T: Copy + Default>(d: *mut T, size: usize, s: &[T]) -> i32 {
    if d.is_null() && size == 0 { 0 } else { unsafe { put(d, size, s) } }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _splitpath_s(path: *const u8, dr: *mut u8, drn: usize, di: *mut u8, din: usize, nm: *mut u8, nmn: usize, ex: *mut u8, exn: usize) -> i32 {
    if path.is_null() {
        return fail(EINVAL);
    }
    let n = unsafe { cstr(path) }.len() + 4;
    let mut b = alloc::vec![0u8; n * 4];
    unsafe {
        let p = b.as_mut_ptr();
        crate::fs::_splitpath(path, p, p.add(n), p.add(n * 2), p.add(n * 3));
        let r = [part(dr, drn, cstr(p)), part(di, din, cstr(p.add(n))), part(nm, nmn, cstr(p.add(n * 2))), part(ex, exn, cstr(p.add(n * 3)))];
        r.into_iter().find(|&e| e != 0).unwrap_or(0)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wsplitpath_s(path: *const u16, dr: *mut u16, drn: usize, di: *mut u16, din: usize, nm: *mut u16, nmn: usize, ex: *mut u16, exn: usize) -> i32 {
    if path.is_null() {
        return fail(EINVAL);
    }
    let n = unsafe { wstr(path) }.len() + 4;
    let mut b = alloc::vec![0u16; n * 4];
    unsafe {
        let p = b.as_mut_ptr();
        crate::mbs::_wsplitpath(path, p, p.add(n), p.add(n * 2), p.add(n * 3));
        let r = [part(dr, drn, wstr(p)), part(di, din, wstr(p.add(n))), part(nm, nmn, wstr(p.add(n * 2))), part(ex, exn, wstr(p.add(n * 3)))];
        r.into_iter().find(|&e| e != 0).unwrap_or(0)
    }
}

/// The drives there are (bit 0 is A:).
#[unsafe(no_mangle)]
pub extern "C" fn _getdrives() -> u32 {
    unsafe { k::GetLogicalDrives() }
}

// ---- Streams ----

#[unsafe(no_mangle)]
pub extern "C" fn clearerr_s(f: *mut File) -> i32 {
    if f.is_null() {
        return fail(EINVAL);
    }
    stdio::clearerr(f);
    0
}

/// `_getws`: a line of standard input, through the code page.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _getws(buf: *mut u16) -> *mut u16 {
    let f = stdio::stream(0);
    let mut line = Vec::new();
    loop {
        let c = stdio::fgetc(f);
        if c < 0 && line.is_empty() {
            return core::ptr::null_mut();
        }
        if c < 0 || c == b'\n' as i32 {
            break;
        }
        line.push(c as u8);
    }
    unsafe {
        let n = if line.is_empty() { 0 } else { k::MultiByteToWideChar(0, 0, line.as_ptr(), line.len() as i32, buf, line.len() as i32) };
        *buf.add(n.max(0) as usize) = 0;
    }
    buf
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vwscanf(fmt: *const u16, va: *const u32) -> i32 {
    unsafe { crate::fmt::vfwscanf(stdio::stream(0), fmt, va) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vsscanf_s(s: *const u8, fmt: *const u8, va: *const u32) -> i32 {
    unsafe { _vsnscanf_s(s, usize::MAX, fmt, va) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn vswscanf_s(s: *const u16, fmt: *const u16, va: *const u32) -> i32 {
    unsafe { _vsnwscanf_s(s, usize::MAX, fmt, va) }
}

/// The first `n` characters (or to the NUL) of `s`, scanned.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _vsnscanf_s(s: *const u8, n: usize, fmt: *const u8, va: *const u32) -> i32 {
    let len = (0..n).take_while(|&i| unsafe { *s.add(i) } != 0).count();
    let src = units_a(unsafe { core::slice::from_raw_parts(s, len) });
    let f = units_a(unsafe { cstr(fmt) });
    scan_impl(&mut StrInput { s: &src, i: 0 }, &f, Args(va), false, true)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _vsnwscanf_s(s: *const u16, n: usize, fmt: *const u16, va: *const u32) -> i32 {
    let len = (0..n).take_while(|&i| unsafe { *s.add(i) } != 0).count();
    let src = unsafe { core::slice::from_raw_parts(s, len) };
    scan_impl(&mut StrInput { s: src, i: 0 }, unsafe { wstr(fmt) }, Args(va), true, true)
}

// ---- Small ones ----

static mut WASC: [u16; 32] = [0; 32];

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wasctime(tm: *const Tm) -> *mut u16 {
    let p = &raw mut WASC as *mut u16;
    unsafe {
        let s = cstr(crate::time::asctime(tm));
        let n = s.len().min(31);
        for (i, &c) in s[..n].iter().enumerate() {
            *p.add(i) = c as u16;
        }
        *p.add(n) = 0;
    }
    p
}

/// `_resetstkoflw`: rs2 puts the guard page back itself.
#[unsafe(no_mangle)]
pub extern "C" fn _resetstkoflw() -> i32 {
    1
}

static PERCENT_N: core::sync::atomic::AtomicI32 = core::sync::atomic::AtomicI32::new(0);

/// `_set_printf_count_output`: whether printf takes %n (kept; %n always
/// works here).
#[unsafe(no_mangle)]
pub extern "C" fn _set_printf_count_output(on: i32) -> i32 {
    PERCENT_N.swap((on != 0) as i32, core::sync::atomic::Ordering::Relaxed)
}

/// VER_PLATFORM_WIN32_NT.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _get_osplatform(p: *mut i32) -> i32 {
    if p.is_null() {
        return fail(EINVAL);
    }
    unsafe { *p = 2 };
    0
}

/// `_callnewh`: no new handler is called, so the allocation fails.
#[unsafe(no_mangle)]
pub extern "C" fn _callnewh(_n: usize) -> i32 {
    0
}

/// Visual C++ 2003's /GS failure: the stack is gone, so is the program.
#[unsafe(no_mangle)]
pub extern "C" fn __security_error_handler(_code: i32, _data: usize) {
    crate::start::abort()
}

/// `_local_unwind2(frame, level)`: run the `__finally` blocks out to
/// `level` (a `return` or `goto` out of a `__try`).
#[cfg(target_arch = "x86")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _local_unwind2(frame: *mut u32, stop: i32) {
    unsafe { crate::seh::local_unwind(frame, stop) }
}

// ---- What MSVCP71 and MSVCP80 ask of the C runtime ----

/// Whether an exception is being thrown: not known here, so no (streams'
/// destructors flush either way).
#[unsafe(no_mangle)]
pub extern "C" fn __uncaught_exception() -> i32 {
    0
}

static LC_HANDLE: [u32; 8] = [0; 8];

/// The locale's LCID per category: 0 is the "C" locale, for which the C++
/// library compares and maps characters itself.
#[unsafe(no_mangle)]
pub extern "C" fn ___lc_handle_func() -> *const u32 {
    LC_HANDLE.as_ptr()
}

#[unsafe(no_mangle)]
pub extern "C" fn ___mb_cur_max_l_func(_locale: usize) -> i32 {
    1
}

static SETLC: [core::sync::atomic::AtomicU32; 2] = [const { core::sync::atomic::AtomicU32::new(0) }; 2];

#[unsafe(no_mangle)]
pub extern "C" fn ___setlc_active_func() -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn ___unguarded_readlc_active_add_func() -> *const u32 {
    SETLC[1].as_ptr()
}

/// A `malloc`ed string: ":Sun:Sunday:Mon:Monday..." as the C++ library's
/// time facets take the names.
fn names(of: &[&str]) -> *mut u8 {
    let mut s = Vec::new();
    for n in of {
        s.push(b':');
        s.extend_from_slice(&n.as_bytes()[..3]);
        s.push(b':');
        s.extend_from_slice(n.as_bytes());
    }
    s.push(0);
    let p = crate::mem::malloc(s.len());
    if !p.is_null() {
        unsafe { core::ptr::copy_nonoverlapping(s.as_ptr(), p, s.len()) };
    }
    p
}

#[unsafe(no_mangle)]
pub extern "C" fn _Getdays() -> *mut u8 {
    names(&crate::time::DAYS)
}

#[unsafe(no_mangle)]
pub extern "C" fn _Getmonths() -> *mut u8 {
    names(&crate::time::MONTHS)
}

/// The locale's time names, which the C++ library only keeps for
/// `_Strftime` and frees: an empty block.
#[unsafe(no_mangle)]
pub extern "C" fn _Gettnames() -> *mut u8 {
    crate::mem::calloc(1, 256)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _Strftime(buf: *mut u8, max: usize, fmt: *const u8, tm: *const Tm, _names: usize) -> usize {
    unsafe { crate::time::strftime(buf, max, fmt, tm) }
}

// The C runtime's wrappers of KERNEL32's string calls. Visual C++ 2005
// put a locale in front of the arguments of 2003's, and both runtimes are
// this DLL: which one calls shows in an argument that is a pointer in one
// and flags (below 64 KB) in the other.

fn is_ptr(a: usize) -> bool {
    a >= 0x10000
}

/// 2003: (lcid, flags, s1, n1, s2, n2, cp); 2005: a locale first.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __crtCompareStringA(a: usize, b: usize, c: usize, d: usize, e: usize, f: usize, g: usize, _h: usize) -> i32 {
    unsafe { if is_ptr(c) { k::CompareStringA(a as u32, b as u32, c as _, d as i32, e as _, f as i32) } else { k::CompareStringA(b as u32, c as u32, d as _, e as i32, f as _, g as i32) } }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __crtCompareStringW(a: usize, b: usize, c: usize, d: usize, e: usize, f: usize, g: usize, _h: usize) -> i32 {
    unsafe { if is_ptr(c) { k::CompareStringW(a as u32, b as u32, c as _, d as i32, e as _, f as i32) } else { k::CompareStringW(b as u32, c as u32, d as _, e as i32, f as _, g as i32) } }
}

/// 2003: (lcid, flags, src, n, dst, size, cp); 2005: a locale first.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __crtLCMapStringA(a: usize, b: usize, c: usize, d: usize, e: usize, f: usize, g: usize, _cp: usize, _err: usize) -> i32 {
    unsafe { if is_ptr(c) { k::LCMapStringA(a as u32, b as u32, c as _, d as i32, e as _, f as i32) } else { k::LCMapStringA(b as u32, c as u32, d as _, e as i32, f as _, g as i32) } }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __crtLCMapStringW(a: usize, b: usize, c: usize, d: usize, e: usize, f: usize, g: usize, _cp: usize) -> i32 {
    unsafe { if is_ptr(c) { k::LCMapStringW(a as u32, b as u32, c as _, d as i32, e as _, f as i32) } else { k::LCMapStringW(b as u32, c as u32, d as _, e as i32, f as _, g as i32) } }
}

/// 2003: (type, s, n, out, cp, lcid); 2005: a locale first.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __crtGetStringTypeW(a: usize, b: usize, c: usize, d: usize, e: usize, _f: usize, _g: usize) -> i32 {
    unsafe { if is_ptr(b) { k::GetStringTypeW(a as u32, b as _, c as i32, d as _) } else { k::GetStringTypeW(b as u32, c as _, d as i32, e as _) } }
}

#[cfg(target_arch = "x86")]
core::arch::global_asm!(
    // std::bad_cast (2003's is ::bad_cast): an exception of its own type;
    // the constructors are thiscall, as exception's (cxxeh.rs). Each
    // export is its own entry.
    ".globl rs2_vc8_bad_cast_new", "rs2_vc8_bad_cast_new:", "nop",
    ".globl rs2_vc8_bad_cast_new71", "rs2_vc8_bad_cast_new71:",
    "mov eax, [esp+4]",
    "mov dword ptr [ecx], offset rs2_cxx_exception_vtable",
    "mov [ecx+4], eax",
    "mov dword ptr [ecx+8], 0",
    "mov eax, ecx",
    "ret 4",
    ".globl rs2_vc8_bad_cast_copy", "rs2_vc8_bad_cast_copy:", "jmp rs2_cxx_exception_copy",
    ".globl rs2_vc8_bad_cast_copy71", "rs2_vc8_bad_cast_copy71:", "jmp rs2_cxx_exception_copy",
    ".globl rs2_vc8_bad_cast_del", "rs2_vc8_bad_cast_del:", "ret",
    ".globl rs2_vc8_bad_cast_del71", "rs2_vc8_bad_cast_del71:", "ret",
    // exception::exception(const char *const &, int): the message is not
    // copied.
    ".globl rs2_vc8_exception_noalloc", "rs2_vc8_exception_noalloc:",
    "mov eax, [esp+4]",
    "mov eax, [eax]",
    "mov dword ptr [ecx], offset rs2_cxx_exception_vtable",
    "mov [ecx+4], eax",
    "mov dword ptr [ecx+8], 0",
    "mov eax, ecx",
    "ret 8",
);

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _strlwr_l(s: *mut u8, _loc: usize) -> *mut u8 {
    unsafe { crate::string::_strlwr(s) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _strupr_l(s: *mut u8, _loc: usize) -> *mut u8 {
    unsafe { crate::string::_strupr(s) }
}

// std::_Lockit::_Lockit() and ~_Lockit (MSVCP60): the library's lock for
// the object's life, recursive. W32KERN's critical section, made at the
// first use.
unsafe extern "stdcall" {
    #[link_name = "W32KERN.InitializeCriticalSection"]
    fn InitializeCriticalSection(cs: *mut usize);
    #[link_name = "W32KERN.EnterCriticalSection"]
    fn EnterCriticalSection(cs: *mut usize);
    #[link_name = "W32KERN.LeaveCriticalSection"]
    fn LeaveCriticalSection(cs: *mut usize);
}

struct Section(core::cell::UnsafeCell<[usize; 6]>);
unsafe impl Sync for Section {}
static LOCKIT: Section = Section(core::cell::UnsafeCell::new([0; 6]));
static LOCKIT_STATE: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

#[unsafe(no_mangle)]
pub extern "C" fn rs2_lockit_enter() {
    use core::sync::atomic::Ordering::{AcqRel, Acquire, Release};
    if LOCKIT_STATE.load(Acquire) != 2 {
        if LOCKIT_STATE.compare_exchange(0, 1, AcqRel, Acquire).is_ok() {
            unsafe { InitializeCriticalSection(LOCKIT.0.get() as *mut usize) };
            LOCKIT_STATE.store(2, Release);
        }
        while LOCKIT_STATE.load(Acquire) != 2 {
            unsafe { os2::DosSleep(1) };
        }
    }
    unsafe { EnterCriticalSection(LOCKIT.0.get() as *mut usize) };
}

#[unsafe(no_mangle)]
pub extern "C" fn rs2_lockit_leave() {
    unsafe { LeaveCriticalSection(LOCKIT.0.get() as *mut usize) };
}

#[cfg(target_arch = "x86")]
core::arch::global_asm!(
    ".globl rs2_lockit_new", "rs2_lockit_new:", "push ecx", "call rs2_lockit_enter", "pop eax", "ret",
    ".globl rs2_lockit_del", "rs2_lockit_del:", "jmp rs2_lockit_leave",
);
