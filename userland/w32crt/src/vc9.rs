//! Functions of MSVCRT and MSVCR80/90 that Visual Studio 2010's tools
//! import (DBGHELP.DLL, the help compiler, al, signtool): wide
//! variants, "secure" ones, and VC7's `_ftol2`.

use crate::stdio::File;
use crate::{cstr, errno, narrow, wstr};

const EINVAL: i32 = 22;
const ERANGE: i32 = 34;

fn ascii(w: *const u16) -> alloc::vec::Vec<u8> {
    let mut v: alloc::vec::Vec<u8> = unsafe { wstr(w) }.iter().map(|&c| if c < 0x80 { c as u8 } else { 0xff }).collect();
    v.push(0);
    v
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wcstoi64(w: *const u16, end: *mut *const u16, base: i32) -> i64 {
    let a = ascii(w);
    let mut e: *const u8 = core::ptr::null();
    let r = unsafe { crate::string::_strtoi64(a.as_ptr(), &mut e, base) };
    if !end.is_null() {
        unsafe { *end = w.add(e as usize - a.as_ptr() as usize) };
    }
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wcstoui64(w: *const u16, end: *mut *const u16, base: i32) -> u64 {
    let a = ascii(w);
    let mut e: *const u8 = core::ptr::null();
    let r = unsafe { crate::string::_strtoui64(a.as_ptr(), &mut e, base) };
    if !end.is_null() {
        unsafe { *end = w.add(e as usize - a.as_ptr() as usize) };
    }
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wtoi64(w: *const u16) -> i64 {
    unsafe { _wcstoi64(w, core::ptr::null_mut(), 10) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wsopen(path: *const u16, flags: i32, _share: i32, mode: i32) -> i32 {
    unsafe { crate::io::_wopen(path, flags, mode) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wsopen_s(pfd: *mut i32, path: *const u16, flags: i32, _share: i32, mode: i32) -> i32 {
    let fd = unsafe { crate::io::_wopen(path, flags, mode) };
    unsafe { *pfd = fd };
    if fd < 0 { errno() } else { 0 }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wfopen_s(pf: *mut *mut File, name: *const u16, mode: *const u16) -> i32 {
    let f = unsafe { crate::stdio::_wfopen(name, mode) };
    unsafe { *pf = f };
    if f.is_null() { errno() } else { 0 }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wchmod(path: *const u16, mode: i32) -> i32 {
    let mut p = narrow(unsafe { wstr(path) });
    p.push(0);
    unsafe { crate::fs::_chmod(p.as_ptr(), mode) }
}

static WTIME: crate::Global<[u16; 32]> = crate::Global::new([0; 32]);

unsafe fn wide_time(s: *const u8) -> *mut u16 {
    if s.is_null() {
        return core::ptr::null_mut();
    }
    WTIME.with(|b| {
        for (i, &c) in unsafe { cstr(s) }.iter().chain(&[0]).take(32).enumerate() {
            b[i] = c as u16;
        }
        b.as_mut_ptr()
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wctime(t: *const crate::time::TimeT) -> *mut u16 {
    unsafe { wide_time(crate::time::ctime(t)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wctime64(t: *const i64) -> *mut u16 {
    unsafe { wide_time(crate::time::_ctime64(t)) }
}

/// _get_tzname(length, buffer, its size, 0 standard or 1 daylight).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _get_tzname(len: *mut usize, buf: *mut u8, size: usize, index: i32) -> i32 {
    if len.is_null() || !(0..=1).contains(&index) {
        return EINVAL;
    }
    let n = unsafe { cstr((&raw const crate::time::_tzname).read()[index as usize]) };
    unsafe {
        *len = n.len() + 1;
        if buf.is_null() {
            return 0;
        }
        if size < n.len() + 1 {
            return ERANGE;
        }
        core::ptr::copy_nonoverlapping(n.as_ptr(), buf, n.len());
        *buf.add(n.len()) = 0;
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _ecvt_s(buf: *mut u8, size: usize, v: f64, count: i32, dec: *mut i32, sign: *mut i32) -> i32 {
    let s = unsafe { cstr(crate::msvcrt6::_ecvt(v, count, dec, sign)) };
    if buf.is_null() || size <= s.len() {
        return ERANGE;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(s.as_ptr(), buf, s.len());
        *buf.add(s.len()) = 0;
    }
    0
}

/// __unDName: C++ names are given as they are (nothing here takes them
/// apart): copied to the caller's buffer, or to a new one.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __unDName(out: *mut u8, name: *const u8, max: i32, alloc_fn: usize, _free_fn: usize, _flags: u32) -> *mut u8 {
    let n = unsafe { cstr(name) };
    let (p, room) = if out.is_null() {
        if alloc_fn == 0 {
            return core::ptr::null_mut();
        }
        let f: unsafe extern "C" fn(usize) -> *mut u8 = unsafe { core::mem::transmute(alloc_fn) };
        (unsafe { f(n.len() + 1) }, n.len() + 1)
    } else {
        (out, max.max(0) as usize)
    };
    if p.is_null() || room == 0 {
        return core::ptr::null_mut();
    }
    let k = n.len().min(room - 1);
    unsafe {
        core::ptr::copy_nonoverlapping(n.as_ptr(), p, k);
        *p.add(k) = 0;
    }
    p
}

// _ftol2: the x87's top as a 64-bit integer in EDX:EAX, cut off;
// _ftol2_sse is the same for processors with SSE.
#[cfg(target_arch = "x86")]
core::arch::global_asm!(
    ".globl _ftol2",
    "_ftol2:",
    ".globl _ftol2_sse",
    "_ftol2_sse:",
    "sub esp, 12",
    "fnstcw word ptr [esp]",
    "movzx eax, word ptr [esp]",
    "or eax, 0xc00",
    "mov word ptr [esp+2], ax",
    "fldcw word ptr [esp+2]",
    "fistp qword ptr [esp+4]",
    "fldcw word ptr [esp]",
    "mov eax, dword ptr [esp+4]",
    "mov edx, dword ptr [esp+8]",
    "add esp, 12",
    "ret",
);
