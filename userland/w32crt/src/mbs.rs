//! MSVCRT's multibyte-string functions (`_mbs*`, `_mbc*`, `_ismbc*`),
//! and a few conversions programs of the Office 2000 era import:
//! `_ltow`, `_ultow`, `_wsplitpath`, `_wmakepath`, `_fcvt` and
//! `_EH_prolog`.
//!
//! rs2's Windows code page is single-byte (`__mb_cur_max` is 1), so
//! every character is one byte and the multibyte functions are the byte
//! string ones.

use alloc::vec::Vec;

use crate::string::{_stricmp, _strnicmp, strchr, strcmp, strncmp, strncpy, strpbrk, strrchr, strstr, strtok, to_radix};
use crate::{cstr, wstr};

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mbscmp(a: *const u8, b: *const u8) -> i32 {
    unsafe { strcmp(a, b) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mbsicmp(a: *const u8, b: *const u8) -> i32 {
    unsafe { _stricmp(a, b) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mbsncmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    unsafe { strncmp(a, b, n) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mbsnbcmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    unsafe { strncmp(a, b, n) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mbsnbicmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    unsafe { _strnicmp(a, b, n) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mbsnbcpy(d: *mut u8, s: *const u8, n: usize) -> *mut u8 {
    unsafe { strncpy(d, s, n) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mbschr(s: *const u8, c: u32) -> *const u8 {
    unsafe { strchr(s, c as i32) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mbsrchr(s: *const u8, c: u32) -> *const u8 {
    unsafe { strrchr(s, c as i32) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mbsstr(h: *const u8, n: *const u8) -> *const u8 {
    unsafe { strstr(h, n) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mbspbrk(s: *const u8, set: *const u8) -> *const u8 {
    unsafe { strpbrk(s, set) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mbstok(s: *mut u8, delim: *const u8) -> *mut u8 {
    unsafe { strtok(s, delim) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mbslen(s: *const u8) -> usize {
    unsafe { cstr(s) }.len()
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mbsinc(p: *const u8) -> *const u8 {
    unsafe { p.add(1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mbsninc(p: *const u8, n: usize) -> *const u8 {
    if p.is_null() {
        return p;
    }
    unsafe { p.add(n.min(cstr(p).len())) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mbsdec(start: *const u8, cur: *const u8) -> *const u8 {
    if start.is_null() || cur.is_null() || cur <= start {
        return core::ptr::null();
    }
    unsafe { cur.sub(1) }
}

#[unsafe(no_mangle)]
pub extern "C" fn _mbclen(_p: *const u8) -> usize {
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mbccpy(d: *mut u8, s: *const u8) {
    unsafe { *d = *s };
}

#[unsafe(no_mangle)]
pub extern "C" fn _mbctoupper(c: u32) -> u32 {
    if (b'a' as u32..=b'z' as u32).contains(&c) { c - 32 } else { c }
}

#[unsafe(no_mangle)]
pub extern "C" fn _mbctolower(c: u32) -> u32 {
    if (b'A' as u32..=b'Z' as u32).contains(&c) { c + 32 } else { c }
}

#[unsafe(no_mangle)]
pub extern "C" fn _ismbcspace(c: u32) -> i32 {
    matches!(c, 0x20 | 0x09..=0x0d) as i32
}

#[unsafe(no_mangle)]
pub extern "C" fn _ismbcdigit(c: u32) -> i32 {
    (b'0' as u32..=b'9' as u32).contains(&c) as i32
}

#[unsafe(no_mangle)]
pub extern "C" fn _ismbblead(_c: u32) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn isleadbyte(_c: i32) -> i32 {
    0
}

/// _ismbclegal: whether `c` is a valid double-byte character: none in
/// a single-byte code page.
#[unsafe(no_mangle)]
pub extern "C" fn _ismbclegal(_c: u32) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mbsspn(s: *const u8, set: *const u8) -> usize {
    unsafe { crate::string::strspn(s, set) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mbscspn(s: *const u8, set: *const u8) -> usize {
    unsafe { crate::string::strcspn(s, set) }
}

/// _mbsnbcat: at most `n` bytes of `s` after `d`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _mbsnbcat(d: *mut u8, s: *const u8, n: usize) -> *mut u8 {
    unsafe { crate::string::strncat(d, s, n) }
}

/// The multibyte character types (`_mbctype[c + 1]`): no lead or trail
/// bytes in a single-byte code page.
#[unsafe(no_mangle)]
pub static mut _mbctype: [u8; 257] = [0; 257];

#[unsafe(no_mangle)]
pub extern "C" fn __p__mbctype() -> *mut u8 {
    &raw mut _mbctype as *mut u8
}

/// _setmbcp: the multibyte code page; rs2's is the ANSI one, single-byte,
/// whatever is asked.
#[unsafe(no_mangle)]
pub extern "C" fn _setmbcp(_cp: i32) -> i32 {
    0
}

// ---- Wide conversions and paths ----

unsafe fn put_wide(d: &[u8], buf: *mut u16) -> *mut u16 {
    for (i, &c) in d.iter().enumerate() {
        unsafe { *buf.add(i) = c as u16 };
    }
    unsafe { *buf.add(d.len()) = 0 };
    buf
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _ltow(v: i32, buf: *mut u16, radix: i32) -> *mut u16 {
    let neg = radix == 10 && v < 0;
    let u = if neg { (v as i64).unsigned_abs() } else { v as u32 as u64 };
    unsafe { put_wide(&to_radix(u, neg, radix as u32), buf) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _ultow(v: u32, buf: *mut u16, radix: i32) -> *mut u16 {
    unsafe { put_wide(&to_radix(v as u64, false, radix as u32), buf) }
}

unsafe fn put_wpart(dst: *mut u16, s: &[u16]) {
    if !dst.is_null() {
        unsafe {
            core::ptr::copy_nonoverlapping(s.as_ptr(), dst, s.len());
            *dst.add(s.len()) = 0;
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wsplitpath(path: *const u16, drive: *mut u16, dir: *mut u16, name: *mut u16, ext: *mut u16) {
    let p = unsafe { wstr(path) };
    let (d, rest) = if p.len() >= 2 && p[1] == b':' as u16 { (&p[..2], &p[2..]) } else { (&p[..0], p) };
    let split = rest.iter().rposition(|&c| c == b'\\' as u16 || c == b'/' as u16).map_or(0, |i| i + 1);
    let (dirp, file) = rest.split_at(split);
    let dot = file.iter().rposition(|&c| c == b'.' as u16).unwrap_or(file.len());
    let (nm, ex) = file.split_at(dot);
    unsafe {
        put_wpart(drive, d);
        put_wpart(dir, dirp);
        put_wpart(name, nm);
        put_wpart(ext, ex);
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn _wmakepath(out: *mut u16, drive: *const u16, dir: *const u16, name: *const u16, ext: *const u16) {
    let (bs, sl, dot) = (b'\\' as u16, b'/' as u16, b'.' as u16);
    let mut v: Vec<u16> = Vec::new();
    let d = unsafe { wstr(drive) };
    if !d.is_empty() {
        v.push(d[0]);
        v.push(b':' as u16);
    }
    let di = unsafe { wstr(dir) };
    v.extend_from_slice(di);
    if let Some(&l) = di.last() {
        if l != bs && l != sl {
            v.push(bs);
        }
    }
    v.extend_from_slice(unsafe { wstr(name) });
    let e = unsafe { wstr(ext) };
    if !e.is_empty() && e[0] != dot {
        v.push(dot);
    }
    v.extend_from_slice(e);
    unsafe { put_wpart(out, &v) };
}

// ---- _fcvt ----

struct Buf(core::cell::UnsafeCell<[u8; 352]>);
unsafe impl Sync for Buf {}
static FCVT: Buf = Buf(core::cell::UnsafeCell::new([0; 352]));

/// `_fcvt(value, count, &dec, &sign)`: the digits of `value` rounded to
/// `count` places after the point, without the point (in a static
/// buffer); `dec` is where the point goes, `sign` is nonzero if
/// negative.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn _fcvt(v: f64, count: i32, dec: *mut i32, sign: *mut i32) -> *mut u8 {
    let neg = v.is_sign_negative() && v != 0.0;
    let a = if v.is_finite() { v.abs() } else { 0.0 };
    let s = alloc::format!("{:.*}", count.clamp(0, 300) as usize, a);
    let (int, frac) = s.split_once('.').unwrap_or((&s, ""));
    let mut digits: Vec<u8> = Vec::new();
    let mut point = int.len() as i32;
    if int == "0" {
        // No integer part: leading zeros of the fraction move the point.
        point = 0;
        let z = frac.bytes().take_while(|&c| c == b'0').count();
        if z == frac.len() {
            digits.clear(); // value rounds to zero: an empty string
        } else {
            point = -(z as i32);
            digits.extend_from_slice(&frac.as_bytes()[z..]);
        }
    } else {
        digits.extend_from_slice(int.as_bytes());
        digits.extend_from_slice(frac.as_bytes());
    }
    digits.truncate(350);
    let b = FCVT.0.get() as *mut u8;
    unsafe {
        core::ptr::copy_nonoverlapping(digits.as_ptr(), b, digits.len());
        *b.add(digits.len()) = 0;
        if !dec.is_null() {
            *dec = point;
        }
        if !sign.is_null() {
            *sign = neg as i32;
        }
    }
    b
}

// ---- _EH_prolog ----
//
// Visual C++'s shared C++ EH prologue, called with EAX = the function's
// handler: it builds the frame `[ebp-12] next, [ebp-8] handler,
// [ebp-4] state = -1`, links it at FS:[0] and sets up EBP, then returns.
#[cfg(target_arch = "x86")]
core::arch::global_asm!(
    ".globl _EH_prolog",
    "_EH_prolog:",
    "push -1",
    "push eax",
    "mov eax, fs:[0]",
    "push eax",
    "mov eax, [esp+12]",
    "mov fs:[0], esp",
    "mov [esp+12], ebp",
    "lea ebp, [esp+12]",
    "push eax",
    "ret",
);
