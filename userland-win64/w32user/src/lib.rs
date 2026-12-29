//! The 64-bit W32USER.DLL (docs/WIN64.md), as far as console programs need
//! USER32: the character calls and wsprintf (userland/w32user's text.rs),
//! strings from resources, and MessageBox, which writes to the console.
//! There are no windows: the rest is W32STUB's polite stubs.

#![no_std]
#![no_main]
#![allow(non_snake_case)]
#![allow(clippy::missing_safety_doc)]

extern crate alloc;
extern crate os2;

include!(concat!(env!("OUT_DIR"), "/w64.rs"));

use alloc::vec::Vec;

#[path = "../../../userland/w32user/src/text.rs"]
mod text;

#[unsafe(no_mangle)]
pub extern "C" fn _start(_hmod: u32, _flag: u32) -> u32 {
    1
}

unsafe extern "C" {
    #[link_name = "W32KERN.MultiByteToWideChar"]
    fn MultiByteToWideChar(cp: u32, fl: u32, s: *const u8, n: i32, w: *mut u16, cw: i32) -> i32;
    #[link_name = "W32KERN.WideCharToMultiByte"]
    fn WideCharToMultiByte(cp: u32, fl: u32, w: *const u16, cw: i32, s: *mut u8, n: i32, def: *const u8, used: *mut i32) -> i32;
    #[link_name = "W32KERN.FindResourceW"]
    fn FindResourceW(h: usize, name: usize, ty: usize) -> usize;
    #[link_name = "W32KERN.LoadResource"]
    fn LoadResource(h: usize, r: usize) -> usize;
    #[link_name = "W32KERN.LockResource"]
    fn LockResource(h: usize) -> *const u16;
    #[link_name = "W32KERN.SizeofResource"]
    fn SizeofResource(h: usize, r: usize) -> u32;
    #[link_name = "W32KERN.GetStdHandle"]
    fn GetStdHandle(n: u32) -> usize;
    #[link_name = "W32KERN.WriteFile"]
    fn WriteFile(h: usize, p: *const u8, n: u32, done: *mut u32, ov: usize) -> i32;
}

/// What text.rs takes from the 32-bit DLL's kern.rs.
mod kern {
    pub fn byte_to_wide(b: u8) -> u16 {
        let mut w = b as u16;
        if b >= 0x80 {
            unsafe { super::MultiByteToWideChar(0, 0, &b, 1, &mut w, 1) };
        }
        w
    }

    pub fn wide_to_byte(c: u16) -> u8 {
        let mut b = c as u8;
        if c >= 0x80 {
            b = b'?';
            unsafe { super::WideCharToMultiByte(0, 0, &c, 1, &mut b, 1, core::ptr::null(), core::ptr::null_mut()) };
        }
        b
    }
}

unsafe fn text_of<'a, T: Copy + PartialEq + Default>(p: *const T) -> &'a [T] {
    if p.is_null() {
        return &[];
    }
    let mut n = 0;
    while unsafe { *p.add(n) } != T::default() {
        n += 1;
    }
    unsafe { core::slice::from_raw_parts(p, n) }
}

pub unsafe fn cstr<'a>(p: *const u8) -> &'a [u8] {
    unsafe { text_of(p) }
}

pub unsafe fn wstr<'a>(p: *const u16) -> &'a [u16] {
    unsafe { text_of(p) }
}

pub fn narrow(w: &[u16]) -> Vec<u8> {
    w.iter().map(|&c| kern::wide_to_byte(c)).collect()
}

pub fn to_wide(b: &[u8]) -> Vec<u16> {
    b.iter().map(|&c| kern::byte_to_wide(c)).collect()
}

/// A string resource: blocks of sixteen, each a length and its characters.
fn string(h: usize, id: u32) -> Option<&'static [u16]> {
    const RT_STRING: usize = 6;
    let (block, at) = (((id & 0xffff) >> 4) as usize + 1, id & 15);
    unsafe {
        let r = FindResourceW(h, block, RT_STRING);
        if r == 0 {
            return None;
        }
        let p = LockResource(LoadResource(h, r));
        if p.is_null() {
            return None;
        }
        let mut all = core::slice::from_raw_parts(p, SizeofResource(h, r) as usize / 2);
        for _ in 0..at {
            all = all.get(1 + *all.first()? as usize..)?;
        }
        let s = all.get(1..1 + *all.first()? as usize)?;
        (!s.is_empty()).then_some(s)
    }
}

/// LoadStringW: with no room, the address of the string itself.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn LoadStringW(h: usize, id: u32, buf: *mut u16, max: i32) -> i32 {
    if buf.is_null() || max < 0 {
        return 0;
    }
    let s = string(h, id);
    if max == 0 {
        unsafe { (buf as *mut *const u16).write_unaligned(s.map_or(core::ptr::null(), |s| s.as_ptr())) };
        return s.map_or(0, |s| s.len() as i32);
    }
    let s = s.unwrap_or(&[]);
    let n = s.len().min(max as usize - 1);
    unsafe {
        core::ptr::copy_nonoverlapping(s.as_ptr(), buf, n);
        *buf.add(n) = 0;
    }
    n as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn LoadStringA(h: usize, id: u32, buf: *mut u8, max: i32) -> i32 {
    if buf.is_null() || max <= 0 {
        return 0;
    }
    let s = narrow(string(h, id).unwrap_or(&[]));
    let n = s.len().min(max as usize - 1);
    unsafe {
        core::ptr::copy_nonoverlapping(s.as_ptr(), buf, n);
        *buf.add(n) = 0;
    }
    n as i32
}

/// A message on the standard error output; the answer is the button that
/// says no more than "seen": OK, else Cancel, No, or Abort's.
fn message(text: &[u8], title: &[u8], style: u32) -> i32 {
    let mut m = Vec::new();
    m.extend_from_slice(title);
    m.extend_from_slice(if title.is_empty() { b"" } else { b": " });
    m.extend_from_slice(text);
    m.extend_from_slice(b"\r\n");
    let mut done = 0;
    unsafe { WriteFile(GetStdHandle(-12i32 as u32), m.as_ptr(), m.len() as u32, &mut done, 0) };
    match style & 15 {
        0 => 1,         // OK
        1 | 3 | 5 => 2, // Cancel
        2 => 3,         // Abort
        _ => 7,         // No
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn MessageBoxA(_owner: usize, text: *const u8, title: *const u8, style: u32) -> i32 {
    unsafe { message(cstr(text), cstr(title), style) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn MessageBoxW(_owner: usize, text: *const u16, title: *const u16, style: u32) -> i32 {
    unsafe { message(&narrow(wstr(text)), &narrow(wstr(title)), style) }
}
