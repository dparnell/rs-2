//! Some of the Str* calls (case-insensitive compares, searches, copies),
//! A and W. Case is folded as [`Ch::upper`] does (ASCII and Latin-1).

use crate::{len, slice, Ch};

fn cmp_i<T: Ch>(a: &[T], b: &[T], n: usize) -> i32 {
    for i in 0..n {
        let x = a.get(i).map_or(0, |c| c.upper());
        let y = b.get(i).map_or(0, |c| c.upper());
        if x != y {
            return if x < y { -1 } else { 1 };
        }
        if x == 0 {
            break;
        }
    }
    0
}

fn cmp<T: Ch>(a: &[T], b: &[T], n: usize) -> i32 {
    for i in 0..n {
        let x = a.get(i).map_or(0, |c| c.code());
        let y = b.get(i).map_or(0, |c| c.code());
        if x != y {
            return if x < y { -1 } else { 1 };
        }
        if x == 0 {
            break;
        }
    }
    0
}

macro_rules! both {
    ($a:ident, $w:ident, fn($($arg:ident: $ty:ident),*) -> $ret:ident = $f:ident) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "stdcall" fn $a($($arg: both!(@ty u8, $ty)),*) -> both!(@ret u8, $ret) {
            unsafe { $f::<u8>($($arg),*) }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "stdcall" fn $w($($arg: both!(@ty u16, $ty)),*) -> both!(@ret u16, $ret) {
            unsafe { $f::<u16>($($arg),*) }
        }
    };
    (@ty $t:ty, In) => { *const $t };
    (@ty $t:ty, Out) => { *mut $t };
    (@ty $t:ty, I32) => { i32 };
    (@ty $t:ty, U32) => { u32 };
    (@ret $t:ty, Ptr) => { *mut $t };
    (@ret $t:ty, i32) => { i32 };
}

unsafe fn str_cmp_i<T: Ch>(a: *const T, b: *const T) -> i32 {
    unsafe { cmp_i(slice(a), slice(b), usize::MAX) }
}
both!(StrCmpIA, StrCmpIW, fn(a: In, b: In) -> i32 = str_cmp_i);

unsafe fn str_cmp<T: Ch>(a: *const T, b: *const T) -> i32 {
    unsafe { cmp(slice(a), slice(b), usize::MAX) }
}
both!(StrCmpA, StrCmpW, fn(a: In, b: In) -> i32 = str_cmp);

unsafe fn str_cmp_ni<T: Ch>(a: *const T, b: *const T, n: i32) -> i32 {
    unsafe { cmp_i(slice(a), slice(b), n.max(0) as usize) }
}
both!(StrCmpNIA, StrCmpNIW, fn(a: In, b: In, n: I32) -> i32 = str_cmp_ni);

unsafe fn str_cmp_n<T: Ch>(a: *const T, b: *const T, n: i32) -> i32 {
    unsafe { cmp(slice(a), slice(b), n.max(0) as usize) }
}
both!(StrCmpNA, StrCmpNW, fn(a: In, b: In, n: I32) -> i32 = str_cmp_n);

unsafe fn str_chr<T: Ch>(s: *const T, c: u32) -> *mut T {
    let v = unsafe { slice(s) };
    match v.iter().position(|x| x.code() == c & 0xffff) {
        Some(i) => unsafe { s.add(i) as *mut T },
        None => core::ptr::null_mut(),
    }
}
both!(StrChrA, StrChrW, fn(s: In, c: U32) -> Ptr = str_chr);

unsafe fn str_chr_i<T: Ch>(s: *const T, c: u32) -> *mut T {
    let v = unsafe { slice(s) };
    let u = T::of((c & 0xff) as u8).upper();
    match v.iter().position(|x| x.upper() == u) {
        Some(i) => unsafe { s.add(i) as *mut T },
        None => core::ptr::null_mut(),
    }
}
both!(StrChrIA, StrChrIW, fn(s: In, c: U32) -> Ptr = str_chr_i);

/// StrRChr(start, end (NULL: the string's end), c).
unsafe fn str_rchr<T: Ch>(s: *const T, end: *const T, c: u32) -> *mut T {
    if s.is_null() {
        return core::ptr::null_mut();
    }
    let n = if end.is_null() { unsafe { len(s) } } else { (end as usize - s as usize) / core::mem::size_of::<T>() };
    let v = unsafe { core::slice::from_raw_parts(s, n) };
    match v.iter().rposition(|x| x.code() == c & 0xffff) {
        Some(i) => unsafe { s.add(i) as *mut T },
        None => core::ptr::null_mut(),
    }
}
both!(StrRChrA, StrRChrW, fn(s: In, end: In, c: U32) -> Ptr = str_rchr);

unsafe fn find<T: Ch>(s: *const T, what: *const T, fold: bool) -> *mut T {
    let (v, w) = unsafe { (slice(s), slice(what)) };
    if s.is_null() || what.is_null() {
        return core::ptr::null_mut();
    }
    if w.is_empty() {
        return s as *mut T;
    }
    let eq = |a: &T, b: &T| if fold { a.upper() == b.upper() } else { a.code() == b.code() };
    for i in 0..v.len().saturating_sub(w.len() - 1) {
        if v[i..i + w.len()].iter().zip(w).all(|(a, b)| eq(a, b)) {
            return unsafe { s.add(i) as *mut T };
        }
    }
    core::ptr::null_mut()
}

unsafe fn str_str<T: Ch>(s: *const T, what: *const T) -> *mut T {
    unsafe { find(s, what, false) }
}
both!(StrStrA, StrStrW, fn(s: In, what: In) -> Ptr = str_str);

unsafe fn str_str_i<T: Ch>(s: *const T, what: *const T) -> *mut T {
    unsafe { find(s, what, true) }
}
both!(StrStrIA, StrStrIW, fn(s: In, what: In) -> Ptr = str_str_i);

/// StrDup: a copy in LocalAlloc memory.
unsafe fn str_dup<T: Ch>(s: *const T) -> *mut T {
    let v = unsafe { slice(s) };
    let n = (v.len() + 1) * core::mem::size_of::<T>();
    let p = unsafe { crate::LocalAlloc(0, n as u32) } as *mut T;
    if !p.is_null() {
        unsafe { crate::put(v, p, v.len() + 1) };
    }
    p
}
both!(StrDupA, StrDupW, fn(s: In) -> Ptr = str_dup);

/// StrCpyN(dest, src, n): at most n - 1 characters and a NUL.
unsafe fn str_cpy_n<T: Ch>(d: *mut T, s: *const T, n: i32) -> *mut T {
    if d.is_null() || n <= 0 {
        return d;
    }
    let v = unsafe { slice(s) };
    let k = v.len().min(n as usize - 1);
    unsafe { crate::put(&v[..k], d, k + 1) };
    d
}
both!(StrCpyNA, StrCpyNW, fn(d: Out, s: In, n: I32) -> Ptr = str_cpy_n);

/// StrToInt: a decimal number at the start (a sign allowed).
unsafe fn str_to_int<T: Ch>(s: *const T) -> i32 {
    let v = unsafe { slice(s) };
    let (neg, rest) = match v.first().map(|c| c.code()) {
        Some(0x2d) => (true, &v[1..]),
        Some(0x2b) => (false, &v[1..]),
        _ => (false, v),
    };
    let mut n: i32 = 0;
    for c in rest {
        let d = c.code();
        if !(0x30..=0x39).contains(&d) {
            break;
        }
        n = n.wrapping_mul(10).wrapping_add((d - 0x30) as i32);
    }
    if neg { n.wrapping_neg() } else { n }
}
both!(StrToIntA, StrToIntW, fn(s: In) -> i32 = str_to_int);

/// StrTrim(s, chars): those characters off both ends; TRUE if any were.
unsafe fn str_trim<T: Ch>(s: *mut T, chars: *const T) -> i32 {
    if s.is_null() {
        return 0;
    }
    let (v, t) = unsafe { (slice(s), slice(chars)) };
    let trim = |c: &T| t.iter().any(|x| x.code() == c.code());
    let a = v.iter().position(|c| !trim(c)).unwrap_or(v.len());
    let b = v.iter().rposition(|c| !trim(c)).map_or(a, |i| i + 1);
    if a == 0 && b == v.len() {
        return 0;
    }
    let w = v[a..b].to_vec();
    unsafe { crate::put(&w, s, w.len() + 1) };
    1
}
both!(StrTrimA, StrTrimW, fn(s: Out, chars: In) -> i32 = str_trim);
