//! MSVCRT 6's remaining entries that the system DLLs Office 2000 installs
//! import (MFC42, OLE DB, Jet 4): multibyte string forms, wide date,
//! time, reversal and temporary names, `_ecvt`, `_HUGE`, the low-level
//! I/O information arrays, and `_set_se_translator`.

use crate::{cstr, wstr};

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mbscpy(d: *mut u8, s: *const u8) -> *mut u8 {
    unsafe { crate::string::strcpy(d, s) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mbsrev(s: *mut u8) -> *mut u8 {
    unsafe { crate::string::_strrev(s) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mbslwr(s: *mut u8) -> *mut u8 {
    unsafe { crate::string::_strlwr(s) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mbsupr(s: *mut u8) -> *mut u8 {
    unsafe { crate::string::_strupr(s) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wcsrev(s: *mut u16) -> *mut u16 {
    if !s.is_null() {
        let n = unsafe { wstr(s) }.len();
        unsafe { core::slice::from_raw_parts_mut(s, n) }.reverse();
    }
    s
}

/// A narrow result widened into `buf` (ASCII: dates and times).
unsafe fn widen_into(narrow: &[u8], buf: *mut u16) -> *mut u16 {
    for (i, &c) in narrow.iter().enumerate() {
        unsafe { *buf.add(i) = c as u16 };
    }
    unsafe { *buf.add(narrow.len()) = 0 };
    buf
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wstrdate(buf: *mut u16) -> *mut u16 {
    let mut b = [0u8; 9];
    unsafe {
        crate::time::_strdate(b.as_mut_ptr());
        widen_into(&b[..8], buf)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wstrtime(buf: *mut u16) -> *mut u16 {
    let mut b = [0u8; 9];
    unsafe {
        crate::time::_strtime(b.as_mut_ptr());
        widen_into(&b[..8], buf)
    }
}

/// _wtempnam: _tempnam's wide form (the names are ASCII but for the
/// directory, passed through code page 1252's Latin-1 part).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wtempnam(dir: *const u16, prefix: *const u16) -> *mut u16 {
    let narrow = |p: *const u16| -> alloc::vec::Vec<u8> {
        let mut v: alloc::vec::Vec<u8> = if p.is_null() { alloc::vec::Vec::new() } else { unsafe { wstr(p) }.iter().map(|&c| if c < 256 { c as u8 } else { b'_' }).collect() };
        v.push(0);
        v
    };
    let (d, p) = (narrow(dir), narrow(prefix));
    let n = unsafe { crate::stdio::_tempnam(if dir.is_null() { core::ptr::null() } else { d.as_ptr() }, p.as_ptr()) };
    if n.is_null() {
        return core::ptr::null_mut();
    }
    let s = unsafe { cstr(n) };
    let w = crate::mem::heap_alloc((s.len() + 1) * 2) as *mut u16;
    if !w.is_null() {
        unsafe { widen_into(s, w) };
    }
    crate::mem::free(n);
    w
}

struct Buf(core::cell::UnsafeCell<[u8; 352]>);
unsafe impl Sync for Buf {}
static ECVT: Buf = Buf(core::cell::UnsafeCell::new([0; 352]));

/// `_ecvt(value, count, &dec, &sign)`: `value`'s first `count`
/// significant digits, rounded (in a static buffer); `dec` is where the
/// point goes, `sign` is nonzero if negative.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _ecvt(v: f64, count: i32, dec: *mut i32, sign: *mut i32) -> *mut u8 {
    let neg = v.is_sign_negative() && v != 0.0;
    let a = if v.is_finite() { v.abs() } else { 0.0 };
    let count = count.clamp(1, 340) as usize;
    let s = alloc::format!("{:.*e}", count - 1, a);
    let (mant, exp) = s.split_once('e').unwrap_or((&s, "0"));
    let digits: alloc::vec::Vec<u8> = mant.bytes().filter(u8::is_ascii_digit).collect();
    let point = if a == 0.0 { 0 } else { exp.parse::<i32>().unwrap_or(0) + 1 };
    let b = ECVT.0.get() as *mut u8;
    unsafe {
        core::ptr::copy_nonoverlapping(digits.as_ptr(), b, digits.len().min(350));
        *b.add(digits.len().min(350)) = 0;
        if !dec.is_null() {
            *dec = point;
        }
        if !sign.is_null() {
            *sign = neg as i32;
        }
    }
    b
}

/// `_HUGE`: what the math functions return on overflow.
#[unsafe(no_mangle)]
pub static _HUGE: f64 = f64::INFINITY;

/// The low-level I/O information (`ioinfo`, MSVCRT 6's 36 bytes on i386: the
/// OS handle, flags, pipe character, lock) programs built with the CRT's
/// macros read: blocks of 32 descriptors. The first block has the
/// standard handles as open text files (FOPEN | FTEXT, FDEV for a
/// console); rs2's descriptors are W32CRT's own, so the rest read as
/// closed.
#[repr(C)]
pub struct IoInfo {
    handle: usize,
    flags: u8,
    pipech: u8,
    _pad: u16,
    lockinit: u32,
    lock: [usize; if size_of::<usize>() == 8 { 5 } else { 6 }],
}

const CLOSED: IoInfo = IoInfo { handle: usize::MAX, flags: 0, pipech: 10, _pad: 0, lockinit: 0, lock: [0; if size_of::<usize>() == 8 { 5 } else { 6 }] };

#[unsafe(no_mangle)]
pub static mut __badioinfo: IoInfo = IoInfo { handle: usize::MAX, flags: 0x80, pipech: 10, _pad: 0, lockinit: 0, lock: [0; if size_of::<usize>() == 8 { 5 } else { 6 }] };

static mut FIRST_BLOCK: [IoInfo; 32] = [CLOSED; 32];

#[unsafe(no_mangle)]
pub static mut __pioinfo: [*mut IoInfo; 64] = [core::ptr::null_mut(); 64];

/// Fill the first block (at start-up).
pub fn init_ioinfo() {
    unsafe {
        let b = &mut *(&raw mut FIRST_BLOCK);
        for (fd, std) in [(0usize, -10i32 as u32), (1, -11i32 as u32), (2, -12i32 as u32)] {
            b[fd].handle = crate::k::GetStdHandle(std) as i32 as isize as usize;
            b[fd].flags = 0x01 | 0x80 | 0x40;
        }
        (*(&raw mut __pioinfo))[0] = b.as_mut_ptr();
    }
}

static SE_TRANSLATOR: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

/// `_set_se_translator` (exported by its C++ name): the function
/// structured exceptions become C++ ones through; rs2 keeps it but its
/// C++ exception handling does not call it.
#[unsafe(no_mangle)]
pub extern "C" fn _set_se_translator(f: usize) -> usize {
    SE_TRANSLATOR.swap(f, core::sync::atomic::Ordering::Relaxed)
}

#[cfg(target_arch = "x86")]
core::arch::global_asm!(".globl rs2_crt_set_se_translator", "rs2_crt_set_se_translator:", "jmp __w32t__set_se_translator",);

#[unsafe(no_mangle)]
pub extern "C" fn _ismbcalnum(c: u32) -> i32 {
    (c < 0x80 && (c as u8).is_ascii_alphanumeric()) as i32
}

#[unsafe(no_mangle)]
pub extern "C" fn _ismbcalpha(c: u32) -> i32 {
    (c < 0x80 && (c as u8).is_ascii_alphabetic()) as i32
}

/// `_wcsnicoll`: the locale's case-blind order of the first `n`
/// characters (rs2's "C" locale: _wcsnicmp's).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wcsnicoll(a: *const u16, b: *const u16, n: usize) -> i32 {
    unsafe { crate::string::_wcsnicmp(a, b, n) }
}
