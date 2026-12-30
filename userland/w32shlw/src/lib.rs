//! W32SHLW.DLL: SHLWAPI of rs2's Win32 layer (docs/WIN32.md): the path
//! calls (Path*), some of the string ones (Str*), and the URL ones (Url*,
//! crates/winurl), each as A (the code page's bytes) and W (UTF-16). What W32SHLW lacks is W32STUB's polite
//! stubs.
//!
//! Paths are Windows paths: `\` (or `/`) separates, `X:` names a drive,
//! `\\server\share` is UNC; MAX_PATH (260) bounds what is written.

#![no_std]
#![no_main]
#![allow(non_snake_case)]
#![allow(clippy::missing_safety_doc)]

extern crate alloc;
extern crate os2;

mod more;
mod path;
mod reg;
mod stream;
mod string;
#[cfg(target_arch = "x86")]
mod thunks;
mod url;

#[cfg(target_arch = "x86_64")]
include!(concat!(env!("OUT_DIR"), "/w64.rs"));

/// The size of a pointer, handle, WPARAM or LPARAM (docs/WIN64.md).
pub const W: usize = size_of::<usize>();

/// A handle to return, or for a structure: sign-extended in Win64.
pub const fn handle(h: u32) -> usize {
    h as i32 as isize as usize
}

/// An offset in a structure: in the 32-bit and in the 64-bit one.
pub const fn at(o32: usize, o64: usize) -> usize {
    if W == 8 { o64 } else { o32 }
}

unsafe extern "stdcall" {
    #[link_name = "W32KERN.GetFileAttributesA"]
    pub fn GetFileAttributesA(name: *const u8) -> u32;
    #[link_name = "W32KERN.GetFileAttributesW"]
    pub fn GetFileAttributesW(name: *const u16) -> u32;
    #[link_name = "W32KERN.LocalAlloc"]
    pub fn LocalAlloc(flags: u32, n: usize) -> *mut u8;
    #[link_name = "W32KERN.GetStringTypeExW"]
    fn GetStringTypeExW(lcid: u32, ty: u32, s: *const u16, n: i32, out: *mut u16) -> i32;
    #[link_name = "W32KERN.GetUserDefaultUILanguage"]
    fn GetUserDefaultUILanguage() -> u16;
}

// SHLWAPI's unnamed exports, imported by ordinal (exports.extra numbers
// them): Outlook Express's INETCOMM takes these two.

/// Ordinal 88: KERNEL32's GetStringTypeExW, which Windows 9x lacked.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetStringTypeExWrapW(lcid: u32, ty: u32, s: *const u16, n: i32, out: *mut u16) -> i32 {
    unsafe { GetStringTypeExW(lcid, ty, s, n, out) }
}

/// Ordinal 219: a QueryInterface from a table of QITAB { the interface's
/// id, the offset of its vtable in the object }, which ends with a null id;
/// the first one is the object's IUnknown. (Java's AWT for its file
/// dialog's events.)
#[unsafe(no_mangle)]
pub extern "stdcall" fn QISearch(this: usize, table: usize, iid: usize, out: *mut usize) -> u32 {
    const IID_IUNKNOWN: u128 = 0x4600_0000_0000_00c0_0000_0000_0000_0000;
    if out.is_null() {
        return 0x8000_4003; // E_POINTER
    }
    let rd = |p: usize| unsafe { (p as *const usize).read_unaligned() };
    let guid = |p: usize| unsafe { (p as *const u128).read_unaligned() };
    let mut e = table;
    if this != 0 && table != 0 && iid != 0 {
        let want = guid(iid);
        while rd(e) != 0 {
            if want == IID_IUNKNOWN || guid(rd(e)) == want {
                let offset = unsafe { ((e + W) as *const i32).read_unaligned() };
                let p = this.wrapping_add_signed(offset as isize);
                unsafe { *out = p };
                let add_ref: extern "stdcall" fn(usize) -> u32 = unsafe { core::mem::transmute(rd(rd(p) + W)) };
                add_ref(p);
                return 0;
            }
            e += 2 * W;
        }
    }
    unsafe { *out = 0 };
    0x8000_4002 // E_NOINTERFACE
}

/// Ordinal 376: the language of the user interface.
#[unsafe(no_mangle)]
pub extern "stdcall" fn MLGetUILanguage() -> u16 {
    unsafe { GetUserDefaultUILanguage() }
}

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.start")]
pub extern "C" fn _start(_hmod: u32, _flag: u32) -> u32 {
    1
}

pub const MAX_PATH: usize = 260;

/// A character of an A (byte) or W (UTF-16) string.
pub trait Ch: Copy + PartialEq + 'static {
    const NUL: Self;
    fn of(c: u8) -> Self;
    fn code(self) -> u32;
    /// The character in upper case (ASCII and Latin-1 letters).
    fn upper(self) -> u32 {
        let c = self.code();
        match c {
            0x61..=0x7a => c - 0x20,
            0xe0..=0xfe if c != 0xf7 => c - 0x20,
            _ => c,
        }
    }
}

impl Ch for u8 {
    const NUL: u8 = 0;
    fn of(c: u8) -> u8 {
        c
    }
    fn code(self) -> u32 {
        self as u32
    }
}

impl Ch for u16 {
    const NUL: u16 = 0;
    fn of(c: u8) -> u16 {
        c as u16
    }
    fn code(self) -> u32 {
        self as u32
    }
}

/// The length of a NUL-terminated string.
pub unsafe fn len<T: Ch>(p: *const T) -> usize {
    let mut n = 0;
    while unsafe { *p.add(n) } != T::NUL {
        n += 1;
    }
    n
}

/// A NUL-terminated string as a slice (empty for NULL).
pub unsafe fn slice<'a, T: Ch>(p: *const T) -> &'a [T] {
    if p.is_null() {
        return &[];
    }
    unsafe { core::slice::from_raw_parts(p, len(p)) }
}

/// Write `s` and a NUL at `out` if it fits in `cap` characters.
pub unsafe fn put<T: Ch>(s: &[T], out: *mut T, cap: usize) -> bool {
    if out.is_null() || s.len() + 1 > cap {
        return false;
    }
    unsafe {
        core::ptr::copy(s.as_ptr(), out, s.len());
        *out.add(s.len()) = T::NUL;
    }
    true
}

/// #437 (OS_ number): Windows XP Professional, in no domain, no server
/// and not under another Windows.
#[unsafe(no_mangle)]
pub extern "stdcall" fn IsOS(os: u32) -> i32 {
    // NT, NT4 or later, 2000 or later, XP or later, XP Professional.
    matches!(os, 1 | 3 | 7 | 18 | 20) as i32
}
