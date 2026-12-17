//! W32ADV.DLL: ADVAPI32 of rs2's Win32 layer (docs/WIN32.md, stage 3).
//!
//! - The registry: the Reg* calls forward to rs2's REGISTRY.DLL
//!   (exports.extra), which already implements Win32's registry for
//!   Open32 and keeps it in \OS2\SYSTEM\REGSYS.INI and REGUSER.INI; reg.rs
//!   adds the few REGISTRY lacks.
//! - security.rs: one user, who is an administrator. Tokens, SIDs,
//!   security descriptors and privileges succeed without doing anything;
//!   GetUserName says USERNAME (or USER, else "User").
//! - eventlog.rs: an event source's reports go to the kernel log.
//! - sd.rs: security descriptors, SDDL.
//! - crypto.rs: CryptoAPI (crates/cryptoapi); RtlGenRandom
//!   (SystemFunction036).
//! - crypt32.rs: CRYPT32 and WINTRUST (the kernel maps them here).
//! - etw.rs: event tracing, which no session listens to.
//!
//! - svc.rs: the service control manager, with no services.
//!
//! Everything else is W32STUB's polite stubs (the kernel binds an import
//! ADVAPI32 lacks to them).
//!
//! Text is the process's code page, as in W32KERN; W calls convert with
//! its MultiByteToWideChar.

#![no_std]
#![no_main]
#![allow(non_snake_case)]
#![allow(clippy::missing_safety_doc)]

extern crate alloc;
extern crate os2;

mod crypt32;
mod crypto;
mod etw;
mod eventlog;
mod logon;
mod reg;
mod sd;
mod security;
mod svc;
mod thunks;

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.start")]
pub extern "C" fn _start(_hmod: u32, _flag: u32) -> u32 {
    1
}

pub const TRUE: i32 = 1;
pub const FALSE: i32 = 0;

pub mod err {
    pub const SUCCESS: u32 = 0;
    pub const INVALID_HANDLE: u32 = 6;
    pub const NOT_ENOUGH_MEMORY: u32 = 8;
    pub const BAD_NETPATH: u32 = 53;
    pub const INVALID_PARAMETER: u32 = 87;
    pub const INSUFFICIENT_BUFFER: u32 = 122;
    pub const MORE_DATA: u32 = 234;
    pub const NO_TOKEN: u32 = 1008;
}

unsafe extern "stdcall" {
    #[link_name = "W32KERN.LocalAlloc"]
    pub fn LocalAlloc(flags: u32, n: u32) -> u32;
    #[link_name = "W32KERN.MultiByteToWideChar"]
    pub fn MultiByteToWideChar(page: u32, flags: u32, src: *const u8, n: i32, dst: *mut u16, size: i32) -> i32;
    #[link_name = "W32KERN.WideCharToMultiByte"]
    pub fn WideCharToMultiByte(page: u32, flags: u32, src: *const u16, n: i32, dst: *mut u8, size: i32, default: *const u8, used: *mut i32) -> i32;
}

unsafe extern "C" {
    #[link_name = "RS2API.4"]
    fn Rs2DebugTrace(psz: *const u8) -> u32;
}

pub fn trace(s: &[u8]) {
    let mut b = alloc::vec::Vec::with_capacity(s.len() + 1);
    b.extend_from_slice(s);
    b.push(0);
    unsafe { Rs2DebugTrace(b.as_ptr()) };
}

const TEB_LAST_ERROR: u32 = 0x34;

pub fn set_error(e: u32) {
    unsafe {
        let teb: u32;
        core::arch::asm!("mov {}, fs:[0x18]", out(reg) teb, options(nostack, readonly, preserves_flags));
        ((teb + TEB_LAST_ERROR) as *mut u32).write_volatile(e);
    }
}

/// Set the last error and return `v`.
pub fn fail<T>(e: u32, v: T) -> T {
    set_error(e);
    v
}

/// A NUL-terminated string (empty for NULL).
pub unsafe fn cstr<'a>(s: *const u8) -> &'a [u8] {
    if s.is_null() {
        return &[];
    }
    let mut n = 0;
    while unsafe { *s.add(n) } != 0 {
        n += 1;
    }
    unsafe { core::slice::from_raw_parts(s, n) }
}

/// A NUL-terminated wide string (empty for NULL).
pub unsafe fn wstr<'a>(s: *const u16) -> &'a [u16] {
    if s.is_null() {
        return &[];
    }
    let mut n = 0;
    while unsafe { *s.add(n) } != 0 {
        n += 1;
    }
    unsafe { core::slice::from_raw_parts(s, n) }
}

/// Bytes of the process code page to UTF-16.
pub fn to_wide(b: &[u8]) -> alloc::vec::Vec<u16> {
    if b.is_empty() {
        return alloc::vec::Vec::new();
    }
    let mut w = alloc::vec![0u16; b.len()];
    let n = unsafe { MultiByteToWideChar(0, 0, b.as_ptr(), b.len() as i32, w.as_mut_ptr(), w.len() as i32) };
    w.truncate(n.max(0) as usize);
    w
}

/// UTF-16 to bytes of the process code page.
pub fn from_wide(w: &[u16]) -> alloc::vec::Vec<u8> {
    if w.is_empty() {
        return alloc::vec::Vec::new();
    }
    let mut b = alloc::vec![0u8; w.len() * 3];
    let n = unsafe { WideCharToMultiByte(0, 0, w.as_ptr(), w.len() as i32, b.as_mut_ptr(), b.len() as i32, core::ptr::null(), core::ptr::null_mut()) };
    b.truncate(n.max(0) as usize);
    b
}

/// Copy `s` and a NUL to `buf` of `*size` characters as GetUserName and
/// friends do: on success `*size` is the length with the NUL, else it is
/// the size needed and the error is ERROR_INSUFFICIENT_BUFFER.
pub unsafe fn out_string<T: Copy + Default>(s: &[T], buf: *mut T, size: *mut u32) -> i32 {
    if size.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let need = s.len() as u32 + 1;
    if buf.is_null() || unsafe { *size } < need {
        unsafe { *size = need };
        return fail(err::INSUFFICIENT_BUFFER, FALSE);
    }
    unsafe {
        core::ptr::copy_nonoverlapping(s.as_ptr(), buf, s.len());
        *buf.add(s.len()) = T::default();
        *size = need;
    }
    TRUE
}
