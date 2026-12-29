//! SHLWAPI calls on paths and strings that Visual Studio uses: roots and
//! prefixes, numbers with a check, formatting into a bounded buffer, and
//! STRRETs.

use alloc::vec::Vec;

use crate::{len, put, slice, Ch};

unsafe extern "stdcall" {
    #[link_name = "W32KERN.MultiByteToWideChar"]
    fn MultiByteToWideChar(page: u32, flags: u32, src: *const u8, n: i32, dst: *mut u16, size: i32) -> i32;
    #[link_name = "W32KERN.FindFirstFileW"]
    fn FindFirstFileW(name: *const u16, data: *mut u16) -> u32;
    #[link_name = "W32KERN.FindNextFileW"]
    fn FindNextFileW(h: u32, data: *mut u16) -> i32;
    #[link_name = "W32KERN.FindClose"]
    fn FindClose(h: u32) -> i32;
    #[link_name = "W32KERN.GetDriveTypeW"]
    fn GetDriveTypeW(root: *const u16) -> u32;
    #[link_name = "W32OLE.CoTaskMemFree"]
    fn CoTaskMemFree(p: usize);
}

unsafe extern "C" {
    #[link_name = "W32CRT._vsnwprintf"]
    fn vsnwprintf(buf: *mut u16, n: usize, f: *const u16, args: usize) -> i32;
    #[link_name = "W32CRT._vsnprintf"]
    fn vsnprintf(buf: *mut u8, n: usize, f: *const u8, args: usize) -> i32;
}

const E_INVALIDARG: u32 = 0x8007_0057;

fn is_sep<T: Ch>(c: T) -> bool {
    c.code() == b'\\' as u32 || c.code() == b'/' as u32
}

fn same<T: Ch>(a: &[T], b: &[T]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.upper() == y.upper() || is_sep(*x) && is_sep(*y))
}

unsafe fn same_root<T: Ch>(a: *const T, b: *const T) -> i32 {
    let (a, b) = unsafe { (slice(a), slice(b)) };
    let (x, y) = (crate::path::root_len(a), crate::path::root_len(b));
    (x != 0 && y != 0 && same(&a[..x], &b[..y])) as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn PathIsSameRootA(a: *const u8, b: *const u8) -> i32 {
    unsafe { same_root(a, b) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn PathIsSameRootW(a: *const u16, b: *const u16) -> i32 {
    unsafe { same_root(a, b) }
}

/// The path starts with all of `prefix`'s components.
unsafe fn is_prefix<T: Ch>(prefix: *const T, path: *const T) -> i32 {
    let (p, s) = unsafe { (slice(prefix), slice(path)) };
    let ends = |n: usize| s.len() == n || is_sep(s[n]) || n > 0 && is_sep(s[n - 1]);
    (!p.is_empty() && s.len() >= p.len() && same(p, &s[..p.len()]) && ends(p.len())) as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn PathIsPrefixA(prefix: *const u8, path: *const u8) -> i32 {
    unsafe { is_prefix(prefix, path) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn PathIsPrefixW(prefix: *const u16, path: *const u16) -> i32 {
    unsafe { is_prefix(prefix, path) }
}

/// A name that is not 8.3.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn PathIsLFNFileSpecW(name: *const u16) -> i32 {
    let s = unsafe { slice(name) };
    let mut parts = s.split(|&c| c == b'.' as u16);
    let (n, e) = (parts.next().map_or(0, |p| p.len()), parts.next().map_or(0, |p| p.len()));
    (n > 8 || e > 3 || parts.next().is_some() || s.contains(&(b' ' as u16))) as i32
}

/// "\\server", nothing more.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn PathIsUNCServerW(path: *const u16) -> i32 {
    let s = unsafe { slice(path) };
    (s.len() >= 2 && is_sep(s[0]) && is_sep(s[1]) && !s[2..].iter().any(|&c| is_sep(c))) as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn PathIsNetworkPathW(path: *const u16) -> i32 {
    let s = unsafe { slice(path) };
    if s.len() >= 2 && is_sep(s[0]) && is_sep(s[1]) {
        return 1;
    }
    if s.len() < 2 || s[1] != b':' as u16 {
        return 0;
    }
    (unsafe { GetDriveTypeW([s[0], s[1], b'\\' as u16, 0].as_ptr()) } == 4) as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn PathIsDirectoryEmptyA(path: *const u8) -> i32 {
    let mut w = [0u16; 260];
    if path.is_null() || unsafe { MultiByteToWideChar(0, 0, path, -1, w.as_mut_ptr(), 260) } == 0 {
        return 0;
    }
    unsafe { PathIsDirectoryEmptyW(w.as_ptr()) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn PathIsDirectoryEmptyW(path: *const u16) -> i32 {
    let mut p = unsafe { slice(path) }.to_vec();
    if p.last().is_some_and(|&c| !is_sep(c)) {
        p.push(b'\\' as u16);
    }
    p.extend([b'*' as u16, 0]);
    // WIN32_FIND_DATAW: the name is at 44 bytes.
    let mut d = [0u16; 300];
    let h = unsafe { FindFirstFileW(p.as_ptr(), d.as_mut_ptr()) };
    if h == u32::MAX {
        return 0;
    }
    let dot = b'.' as u16;
    let mut empty = 1;
    loop {
        if !matches!(d[22..25], [a, 0, _] | [a, _, 0] if a == dot && (d[23] == 0 || d[23] == dot)) {
            empty = 0;
            break;
        }
        if unsafe { FindNextFileW(h, d.as_mut_ptr()) } == 0 {
            break;
        }
    }
    unsafe { FindClose(h) };
    empty
}

/// StrToIntEx's number: decimal, or hexadecimal ("0x...") where the
/// flags allow it (STIF_SUPPORT_HEX).
fn number<T: Ch>(s: &[T], hex: bool) -> Option<i64> {
    let c: Vec<u32> = s.iter().map(|c| c.code()).skip_while(|&c| c == 32 || c == 9 || c == 10 || c == 13).collect();
    let (neg, c) = match c.first() {
        Some(&0x2d) => (true, &c[1..]),
        Some(&0x2b) => (false, &c[1..]),
        _ => (false, &c[..]),
    };
    let (radix, c) = if hex && c.len() > 2 && c[0] == 0x30 && c[1] | 0x20 == 0x78 { (16, &c[2..]) } else { (10, c) };
    let mut v = 0i64;
    let mut any = false;
    for d in c.iter().map_while(|&c| char::from_u32(c).and_then(|c| c.to_digit(radix))) {
        v = v.wrapping_mul(radix as i64).wrapping_add(d as i64);
        any = true;
    }
    any.then_some(if neg { v.wrapping_neg() } else { v })
}

unsafe fn int_ex<T: Ch>(s: *const T, flags: u32, out: *mut i32) -> i32 {
    match number(unsafe { slice(s) }, flags & 1 != 0) {
        Some(v) if !out.is_null() => {
            unsafe { *out = v as i32 };
            1
        }
        _ => 0,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn StrToIntExA(s: *const u8, flags: u32, out: *mut i32) -> i32 {
    unsafe { int_ex(s, flags, out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn StrToIntExW(s: *const u16, flags: u32, out: *mut i32) -> i32 {
    unsafe { int_ex(s, flags, out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn StrToInt64ExW(s: *const u16, flags: u32, out: *mut i64) -> i32 {
    match number(unsafe { slice(s) }, flags & 1 != 0) {
        Some(v) if !out.is_null() => {
            unsafe { out.write_unaligned(v) };
            1
        }
        _ => 0,
    }
}

/// The last place of `what` in the string up to `end`, not telling upper
/// from lower case.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn StrRStrIW(s: *const u16, end: *const u16, what: *const u16) -> *mut u16 {
    let (v, w) = unsafe { (slice(s), slice(what)) };
    if w.is_empty() {
        return core::ptr::null_mut();
    }
    let stop = if end.is_null() { v.len() } else { ((end as usize).saturating_sub(s as usize) / 2).min(v.len()) };
    let at = (0..stop).rev().find(|&i| v.len() - i >= w.len() && v[i..i + w.len()].iter().zip(w).all(|(a, b)| a.upper() == b.upper()));
    at.map_or(core::ptr::null_mut(), |i| unsafe { s.add(i) as *mut u16 })
}

/// wvnsprintf(buffer, its size, format, arguments): always ended; -1
/// when the text did not fit.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn wvnsprintfW(buf: *mut u16, n: i32, f: *const u16, args: usize) -> i32 {
    if n <= 0 {
        return -1;
    }
    let r = unsafe { vsnwprintf(buf, n as usize, f, args) };
    if r < 0 || r >= n {
        unsafe { *buf.add(n as usize - 1) = 0 };
        return -1;
    }
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn wvnsprintfA(buf: *mut u8, n: i32, f: *const u8, args: usize) -> i32 {
    if n <= 0 {
        return -1;
    }
    let r = unsafe { vsnprintf(buf, n as usize, f, args) };
    if r < 0 || r >= n {
        unsafe { *buf.add(n as usize - 1) = 0 };
        return -1;
    }
    r
}

/// wnsprintf's (exports.extra makes it of this).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn Rs2WnsprintfW(buf: *mut u16, n: i32, f: *const u16, args: usize) -> i32 {
    unsafe { wvnsprintfW(buf, n, f, args) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn Rs2WnsprintfA(buf: *mut u8, n: i32, f: *const u8, args: usize) -> i32 {
    unsafe { wvnsprintfA(buf, n, f, args) }
}

/// StrRetToBuf(STRRET, item, buffer, size): the text a shell folder gave
/// (a string of the task allocator's, one within the item, or here).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn StrRetToBufW(sr: *const u32, item: *const u8, buf: *mut u16, n: u32) -> u32 {
    if sr.is_null() || buf.is_null() || n == 0 {
        return E_INVALIDARG;
    }
    let wide = |p: *const u8| -> Vec<u16> { unsafe { slice(p) }.iter().map(|&c| c as u16).collect() };
    let s = unsafe {
        match *sr {
            0 => {
                let p = (sr as *const usize).add(1).read_unaligned();
                let v = slice(p as *const u16).to_vec();
                CoTaskMemFree(p);
                v
            }
            1 => wide(item.add(*sr.add(crate::W / 4) as usize)),
            2 => wide(sr.add(crate::W / 4) as *const u8),
            _ => return E_INVALIDARG,
        }
    };
    let k = s.len().min(n as usize - 1);
    unsafe { put(&s[..k], buf, n as usize) };
    0
}

/// SHAutoComplete: file names completed in an edit field. The field just
/// has none here.
#[unsafe(no_mangle)]
pub extern "stdcall" fn SHAutoComplete(_edit: u32, _flags: u32) -> u32 {
    0
}

/// PathCompactPath(dc, path, width): shortened to fit, judged by eight
/// pixels a character.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn PathCompactPathW(_dc: u32, path: *mut u16, width: u32) -> i32 {
    if path.is_null() {
        return 0;
    }
    let fits = (width / 8) as usize;
    let n = unsafe { len(path) };
    if n <= fits {
        return 1;
    }
    let s = unsafe { slice(path) }.to_vec();
    let name = s.iter().rposition(|&c| is_sep(c)).unwrap_or(0);
    let tail = &s[name..];
    let mut v: Vec<u16> = s[..fits.saturating_sub(tail.len() + 3).min(name)].to_vec();
    v.extend([b'.' as u16; 3]);
    v.extend_from_slice(tail);
    v.truncate(fits.max(3).min(n));
    unsafe { put(&v, path, n + 1) };
    1
}
