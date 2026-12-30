//! Functions of the UCRT and VCRUNTIME140 that Visual C++ 2019's and later
//! C++ library (a program's own MSVCP140) and Java 25 import, and no
//! older runtime has.

use alloc::vec::Vec;

use crate::math::{floor_f, trunc_f};
use crate::stdio::File;
use crate::time::Tm;

/// `_sopen_s` and `_wsopen_s` as the headers call them: the errno.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _sopen_dispatch(path: *const u8, flags: i32, share: i32, mode: i32, fd: *mut i32, _secure: i32) -> i32 {
    unsafe { crate::io::_sopen_s(fd, path, flags, share, mode) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wsopen_dispatch(path: *const u16, flags: i32, share: i32, mode: i32, fd: *mut i32, _secure: i32) -> i32 {
    unsafe { crate::vc9::_wsopen_s(fd, path, flags, share, mode) }
}

// ---- Floating point ----

#[unsafe(no_mangle)]
pub extern "C" fn log2f(x: f32) -> f32 {
    crate::math::log2(x as f64) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn roundf(x: f32) -> f32 {
    let (x, t) = (x as f64, trunc_f(x as f64));
    (if (x - t).abs() >= 0.5 { t + x.signum() } else { t }) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn lroundf(x: f32) -> i32 {
    roundf(x) as i32
}

/// (To even in the middle, the rounding programs leave set.)
#[unsafe(no_mangle)]
pub extern "C" fn lrintf(x: f32) -> i32 {
    let (x, f) = (x as f64, floor_f(x as f64));
    let up = match (x - f).partial_cmp(&0.5) {
        Some(core::cmp::Ordering::Greater) => true,
        Some(core::cmp::Ordering::Equal) => f as i64 & 1 != 0,
        _ => false,
    };
    (f + up as i32 as f64) as i32
}

#[unsafe(no_mangle)]
pub extern "C" fn _hypotf(x: f32, y: f32) -> f32 {
    crate::math::_hypot(x as f64, y as f64) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn _fdclass(x: f32) -> i16 {
    match x.classify() {
        core::num::FpCategory::Nan => 2,
        core::num::FpCategory::Infinite => 1,
        core::num::FpCategory::Zero => 0,
        core::num::FpCategory::Subnormal => -2,
        core::num::FpCategory::Normal => -1,
    }
}

/// (long double is double.)
#[unsafe(no_mangle)]
pub extern "C" fn _ldclass(x: f64) -> i16 {
    crate::math::_dclass(x)
}

// ---- The locale: "C", always ----

/// The names of the locale's categories: null, as for "C".
#[unsafe(no_mangle)]
pub extern "C" fn ___lc_locale_name_func() -> *const usize {
    static NAMES: [usize; 6] = [0; 6];
    NAMES.as_ptr()
}

#[unsafe(no_mangle)]
pub extern "C" fn _lock_locales() {}

#[unsafe(no_mangle)]
pub extern "C" fn _unlock_locales() {}

/// As vc8.rs's `names`, in UTF-16.
fn names(of: &[&str]) -> *mut u16 {
    let mut s: Vec<u16> = Vec::new();
    for n in of {
        s.push(b':' as u16);
        s.extend(n.bytes().take(3).map(u16::from));
        s.push(b':' as u16);
        s.extend(n.bytes().map(u16::from));
    }
    s.push(0);
    let p = crate::mem::malloc(s.len() * 2) as *mut u16;
    if !p.is_null() {
        unsafe { core::ptr::copy_nonoverlapping(s.as_ptr(), p, s.len()) };
    }
    p
}

#[unsafe(no_mangle)]
pub extern "C" fn _W_Getdays() -> *mut u16 {
    names(&crate::time::DAYS)
}

#[unsafe(no_mangle)]
pub extern "C" fn _W_Getmonths() -> *mut u16 {
    names(&crate::time::MONTHS)
}

#[unsafe(no_mangle)]
pub extern "C" fn _W_Gettnames() -> *mut u8 {
    crate::mem::calloc(1, 512)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _Wcsftime(buf: *mut u16, max: usize, fmt: *const u16, tm: *const Tm, _names: usize) -> usize {
    unsafe { crate::time::wcsftime(buf, max, fmt, tm) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __strncnt(s: *const u8, n: usize) -> usize {
    unsafe { crate::string::strnlen(s, n) }
}

// ---- Streams, errors, exceptions ----

/// Where a stream has its buffer, place in it and count, for the C++
/// library's file streams.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _get_stream_buffer_pointers(f: *mut File, base: *mut usize, ptr: *mut usize, cnt: *mut usize) -> i32 {
    let (p, c, b) = unsafe { File::places(f) };
    for (to, v) in [(base, b), (ptr, p), (cnt, c)] {
        if !to.is_null() {
            unsafe { *to = v };
        }
    }
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn _invalid_parameter_noinfo_noreturn() {
    crate::start::abort()
}

/// The object a pointer to member (or base) displacement leads to.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __AdjustPointer(obj: usize, pmd: *const i32) -> usize {
    unsafe {
        let (mdisp, pdisp, vdisp) = (*pmd as isize, *pmd.add(1) as isize, *pmd.add(2) as isize);
        let mut p = obj.wrapping_add_signed(mdisp);
        if pdisp >= 0 {
            let vbtable = *(obj.wrapping_add_signed(pdisp) as *const usize);
            p = p.wrapping_add_signed(pdisp + *(vbtable.wrapping_add_signed(vdisp) as *const i32) as isize);
        }
        p
    }
}
