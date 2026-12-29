//! The character calls (CharUpper, IsCharAlpha...) and wsprintf.

use alloc::vec::Vec;
use crate::{cstr, narrow, wstr};
use crate::kern::{byte_to_wide, wide_to_byte};

/// A code page byte's character and back (the process code page).
pub fn to_char(b: u8) -> char {
    if b.is_ascii() {
        return b as char;
    }
    char::from_u32(byte_to_wide(b) as u32).unwrap_or('?')
}

pub fn to_byte(c: char) -> Option<u8> {
    if c.is_ascii() {
        return Some(c as u8);
    }
    let w = c as u32;
    if w > 0xffff {
        return None;
    }
    let b = wide_to_byte(w as u16);
    (b != b'?').then_some(b)
}

pub fn upper(b: u8) -> u8 {
    let mut u = to_char(b).to_uppercase();
    match (u.next(), u.next()) {
        (Some(c), None) => to_byte(c).unwrap_or(b),
        _ => b,
    }
}

pub fn lower(b: u8) -> u8 {
    let mut l = to_char(b).to_lowercase();
    match (l.next(), l.next()) {
        (Some(c), None) => to_byte(c).unwrap_or(b),
        _ => b,
    }
}

fn wcase(c: u16, up: bool) -> u16 {
    match char::from_u32(c as u32) {
        Some(ch) => {
            let mut it: alloc::vec::IntoIter<char> = if up { ch.to_uppercase().collect::<Vec<_>>() } else { ch.to_lowercase().collect::<Vec<_>>() }.into_iter();
            match (it.next(), it.next()) {
                (Some(x), None) if (x as u32) < 0x10000 => x as u16,
                _ => c,
            }
        }
        None => c,
    }
}

/// CharUpperA: a string in place, or (HIWORD 0) one character.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CharUpperA(s: *mut u8) -> *mut u8 {
    if (s as usize) < 0x10000 {
        return upper(s as u32 as u8) as usize as *mut u8;
    }
    let mut p = s;
    unsafe {
        while *p != 0 {
            *p = upper(*p);
            p = p.add(1);
        }
    }
    s
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CharLowerA(s: *mut u8) -> *mut u8 {
    if (s as usize) < 0x10000 {
        return lower(s as u32 as u8) as usize as *mut u8;
    }
    let mut p = s;
    unsafe {
        while *p != 0 {
            *p = lower(*p);
            p = p.add(1);
        }
    }
    s
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CharUpperW(s: *mut u16) -> *mut u16 {
    if (s as usize) < 0x10000 {
        return wcase(s as u32 as u16, true) as usize as *mut u16;
    }
    let mut p = s;
    unsafe {
        while *p != 0 {
            *p = wcase(*p, true);
            p = p.add(1);
        }
    }
    s
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CharLowerW(s: *mut u16) -> *mut u16 {
    if (s as usize) < 0x10000 {
        return wcase(s as u32 as u16, false) as usize as *mut u16;
    }
    let mut p = s;
    unsafe {
        while *p != 0 {
            *p = wcase(*p, false);
            p = p.add(1);
        }
    }
    s
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CharUpperBuffA(s: *mut u8, n: u32) -> u32 {
    for i in 0..n as usize {
        unsafe { *s.add(i) = upper(*s.add(i)) };
    }
    n
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CharLowerBuffA(s: *mut u8, n: u32) -> u32 {
    for i in 0..n as usize {
        unsafe { *s.add(i) = lower(*s.add(i)) };
    }
    n
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CharNextA(s: *const u8) -> *const u8 {
    if unsafe { *s } == 0 { s } else { unsafe { s.add(1) } }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CharPrevA(start: *const u8, s: *const u8) -> *const u8 {
    if s > start { unsafe { s.sub(1) } } else { start }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CharNextW(s: *const u16) -> *const u16 {
    if unsafe { *s } == 0 { s } else { unsafe { s.add(1) } }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CharPrevW(start: *const u16, s: *const u16) -> *const u16 {
    if s > start { unsafe { s.sub(1) } } else { start }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CharToOemA(s: *const u8, d: *mut u8) -> i32 {
    let mut i = 0;
    unsafe {
        loop {
            let c = *s.add(i);
            *d.add(i) = c;
            if c == 0 {
                break;
            }
            i += 1;
        }
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OemToCharA(s: *const u8, d: *mut u8) -> i32 {
    unsafe { CharToOemA(s, d) }
}

/// CharToOemBuff: `n` bytes (ANSI and OEM are both the process's code
/// page, as CharToOem's).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CharToOemBuffA(s: *const u8, d: *mut u8, n: u32) -> i32 {
    if !s.is_null() && !d.is_null() {
        unsafe { core::ptr::copy(s, d, n as usize) };
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OemToCharBuffA(s: *const u8, d: *mut u8, n: u32) -> i32 {
    unsafe { CharToOemBuffA(s, d, n) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsCharAlphaA(c: u8) -> i32 {
    to_char(c).is_alphabetic() as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsCharAlphaNumericA(c: u8) -> i32 {
    to_char(c).is_alphanumeric() as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsCharUpperA(c: u8) -> i32 {
    to_char(c).is_uppercase() as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsCharLowerA(c: u8) -> i32 {
    to_char(c).is_lowercase() as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsCharAlphaW(c: u16) -> i32 {
    char::from_u32(c as u32).is_some_and(|c| c.is_alphabetic()) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsCharAlphaNumericW(c: u16) -> i32 {
    char::from_u32(c as u32).is_some_and(|c| c.is_alphanumeric()) as i32
}


#[unsafe(no_mangle)]
pub extern "stdcall" fn CharLowerBuffW(s: *mut u16, n: u32) -> u32 {
    if s.is_null() {
        return 0;
    }
    for i in 0..n as usize {
        unsafe { *s.add(i) = wcase(*s.add(i), false) };
    }
    n
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CharUpperBuffW(s: *mut u16, n: u32) -> u32 {
    if s.is_null() {
        return 0;
    }
    for i in 0..n as usize {
        unsafe { *s.add(i) = wcase(*s.add(i), true) };
    }
    n
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsCharLowerW(c: u16) -> i32 {
    char::from_u32(c as u32).is_some_and(|ch| ch.is_lowercase()) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsCharUpperW(c: u16) -> i32 {
    char::from_u32(c as u32).is_some_and(|ch| ch.is_uppercase()) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CharNextExA(_cp: u16, s: *const u8, _f: u32) -> *const u8 {
    unsafe { CharNextA(s) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CharPrevExA(_cp: u16, start: *const u8, s: *const u8, _f: u32) -> *const u8 {
    unsafe { CharPrevA(start, s) }
}

/// CharToOemBuffW(wide, OEM bytes, n): through the ANSI code page.
#[unsafe(no_mangle)]
pub extern "stdcall" fn CharToOemBuffW(s: *const u16, d: *mut u8, n: u32) -> i32 {
    if s.is_null() || d.is_null() {
        return 0;
    }
    let w = unsafe { core::slice::from_raw_parts(s, n as usize) };
    let a = narrow(w);
    unsafe { CharToOemBuffA(a.as_ptr(), d, n) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CharToOemW(s: *const u16, d: *mut u8) -> i32 {
    if s.is_null() {
        return 0;
    }
    let n = unsafe { wstr(s) }.len() as u32;
    let r = CharToOemBuffW(s, d, n);
    unsafe { *d.add(n as usize) = 0 };
    r
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OemToCharBuffW(s: *const u8, d: *mut u16, n: u32) -> i32 {
    if s.is_null() || d.is_null() {
        return 0;
    }
    let mut a = alloc::vec![0u8; n as usize];
    unsafe { OemToCharBuffA(s, a.as_mut_ptr(), n) };
    for (i, w) in crate::to_wide(&a).iter().enumerate() {
        unsafe { *d.add(i) = *w };
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OemToCharW(s: *const u8, d: *mut u16) -> i32 {
    if s.is_null() {
        return 0;
    }
    let n = unsafe { cstr(s) }.len() as u32;
    let r = OemToCharBuffW(s, d, n);
    unsafe { *d.add(n as usize) = 0 };
    r
}

// ---- wsprintf ----

/// wvsprintfA(buf, fmt, args): %[-][0][#][width][.prec][l|h]{s,c,d,i,u,x,X,%}
/// (Windows' wsprintf has no floating point); at most 1024 characters.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn wvsprintfA(buf: *mut u8, fmt: *const u8, args: *const usize) -> i32 {
    let f = unsafe { cstr(fmt) };
    let out = unsafe { format(f, args, false) };
    let n = out.len().min(1024);
    unsafe {
        core::ptr::copy_nonoverlapping(out.as_ptr(), buf, n);
        *buf.add(n) = 0;
    }
    n as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn wvsprintfW(buf: *mut u16, fmt: *const u16, args: *const usize) -> i32 {
    let f: Vec<u8> = narrow(unsafe { wstr(fmt) });
    let out = unsafe { format(&f, args, true) };
    let n = out.len().min(1024);
    for (i, &b) in out[..n].iter().enumerate() {
        let w = byte_to_wide(b);
        unsafe { *buf.add(i) = w };
    }
    unsafe { *buf.add(n) = 0 };
    n as i32
}

unsafe fn format(f: &[u8], mut args: *const usize, wide: bool) -> Vec<u8> {
    let mut out = Vec::new();
    let mut i = 0;
    let mut next = || {
        let v = unsafe { *args };
        args = unsafe { args.add(1) };
        v
    };
    while i < f.len() {
        if f[i] != b'%' {
            out.push(f[i]);
            i += 1;
            continue;
        }
        i += 1;
        let (mut left, mut zero, mut hash) = (false, false, false);
        while i < f.len() && (f[i] == b'-' || f[i] == b'0' || f[i] == b'#') {
            if f[i] == b'-' {
                left = true;
            } else if f[i] == b'0' {
                zero = true;
            } else {
                hash = true;
            }
            i += 1;
        }
        let mut width = 0usize;
        while i < f.len() && f[i].is_ascii_digit() {
            width = width * 10 + (f[i] - b'0') as usize;
            i += 1;
        }
        let mut prec: Option<usize> = None;
        if i < f.len() && f[i] == b'.' {
            i += 1;
            let mut p = 0;
            while i < f.len() && f[i].is_ascii_digit() {
                p = p * 10 + (f[i] - b'0') as usize;
                i += 1;
            }
            prec = Some(p);
        }
        let mut long_wide = false;
        while i < f.len() && matches!(f[i], b'l' | b'h' | b'L') {
            long_wide = f[i] == b'l';
            i += 1;
        }
        if i >= f.len() {
            break;
        }
        let c = f[i];
        i += 1;
        let mut s: Vec<u8> = match c {
            b'%' => alloc::vec![b'%'],
            b'c' | b'C' => alloc::vec![next() as u8],
            b's' | b'S' => {
                let p = next();
                // %s is the call's own width; %ls / %S the other one.
                let w = (wide && c == b's') || (!wide && (c == b'S' || long_wide));
                let mut v = if w { narrow(unsafe { wstr(p as *const u16) }) } else { unsafe { cstr(p as *const u8) }.to_vec() };
                if p == 0 {
                    v = b"(null)".to_vec();
                }
                if let Some(pr) = prec {
                    v.truncate(pr);
                }
                v
            }
            b'd' | b'i' => alloc::format!("{}", next() as i32).into_bytes(),
            b'u' => alloc::format!("{}", next() as u32).into_bytes(),
            b'x' => alloc::format!("{:x}", next() as u32).into_bytes(),
            b'X' => alloc::format!("{:X}", next() as u32).into_bytes(),
            b'p' => alloc::format!("{:0w$X}", next(), w = size_of::<usize>() * 2).into_bytes(),
            _ => alloc::vec![c],
        };
        // %#x: "0x" before the digits, which zero padding fills to the
        // width on their own, as Windows does: "%#04x" of 0x409 is
        // "0x0409" (InstallShield's setup.exe finds 0x0409.ini so).
        if hash && matches!(c, b'x' | b'X') {
            if zero && !left {
                let n = width.saturating_sub(s.len());
                s.splice(0..0, core::iter::repeat_n(b'0', n));
            }
            s.splice(0..0, [b'0', if c == b'X' { b'X' } else { b'x' }]);
        }
        let pad = width.saturating_sub(s.len());
        if left {
            out.extend_from_slice(&s);
            out.extend(core::iter::repeat_n(b' ', pad));
        } else if zero && matches!(c, b'd' | b'i' | b'u' | b'x' | b'X') {
            let (sign, digits) = if s.first() == Some(&b'-') { (&s[..1], &s[1..]) } else { (&s[..0], &s[..]) };
            out.extend_from_slice(sign);
            out.extend(core::iter::repeat_n(b'0', pad));
            out.extend_from_slice(digits);
        } else {
            out.extend(core::iter::repeat_n(b' ', pad));
            out.extend_from_slice(&s);
        }
    }
    out
}

// wsprintfA(buf, fmt, ...) and wsprintfW are cdecl with variable
// arguments: they pass the address of the arguments to wvsprintf. (The
// 64-bit build makes them from exports64.extra.)
#[cfg(target_arch = "x86")]
core::arch::global_asm!(
    ".globl wsprintfA",
    "wsprintfA:",
    "lea eax, [esp+12]",
    "push eax",
    "push dword ptr [esp+12]",
    "push dword ptr [esp+12]",
    "call __w32t_wvsprintfA",
    "ret",
    ".globl wsprintfW",
    "wsprintfW:",
    "lea eax, [esp+12]",
    "push eax",
    "push dword ptr [esp+12]",
    "push dword ptr [esp+12]",
    "call __w32t_wvsprintfW",
    "ret",
);
