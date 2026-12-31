//! W32SHELL.DLL: SHELL32 of rs2's Win32 layer (docs/WIN32.md):
//!
//! - pidl.rs: item ID lists (rs2's own items: My Computer, drives, and
//!   names in folders with their attributes, size and time), the special
//!   folders (CSIDL_*), paths, and the IL* calls;
//! - folder.rs: the shell namespace: IShellFolder2 for the desktop, My
//!   Computer and file system folders, IEnumIDList for their items;
//! - info.rs: SHGetFileInfo and the system image lists (rs2's own icons);
//! - browse.rs: SHBrowseForFolder;
//! - exec.rs: ShellExecute(Ex), SHFileOperation, drag and drop (nothing
//!   is dragged here), and the small calls;
//! - cpl.rs: Control_RunDLL, which opens a Control Panel applet (.cpl);
//! - userenv.rs: USERENV, the user's profile and environment.
//!
//! Strings: paths are the code page's bytes (OS/2's), as the A calls take
//! them; the W calls convert (code page 1252). What W32SHELL lacks is
//! W32STUB's polite stubs.

#![no_std]
#![no_main]
#![allow(non_snake_case)]
#![allow(clippy::missing_safety_doc)]

extern crate alloc;
extern crate os2;

mod autocomp;
mod browse;
mod cpl;
mod exec;
mod filedlg;
mod folder;
mod info;
mod link;
mod notify;
mod pidl;
mod userenv;
#[cfg(target_arch = "x86")]
mod thunks;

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

use alloc::vec::Vec;

pub const S_OK: u32 = 0;
pub const S_FALSE: u32 = 1;
pub const E_NOTIMPL: u32 = 0x8000_4001;
pub const E_NOINTERFACE: u32 = 0x8000_4002;
pub const E_POINTER: u32 = 0x8000_4003;
pub const E_FAIL: u32 = 0x8000_4005;
pub const E_INVALIDARG: u32 = 0x8007_0057;
pub const E_OUTOFMEMORY: u32 = 0x8007_000e;
/// HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND).
pub const E_FILE_NOT_FOUND: u32 = 0x8007_0002;

unsafe extern "stdcall" {
    #[link_name = "W32OLE.CoTaskMemAlloc"]
    pub fn CoTaskMemAlloc(n: usize) -> *mut u8;
    #[link_name = "W32OLE.CoTaskMemFree"]
    pub fn CoTaskMemFree(p: *mut u8);
    #[link_name = "W32OLE.CreateFormatEnumerator"]
    fn CreateFormatEnumerator(n: u32, list: *const u32, out: *mut usize) -> u32;
    #[link_name = "W32OLE.CoGetMalloc"]
    pub fn CoGetMalloc(ctx: u32, out: *mut usize) -> u32;
    #[link_name = "W32KERN.FindFirstFileA"]
    pub fn FindFirstFileA(name: *const u8, data: *mut u8) -> u32;
    #[link_name = "W32KERN.FindNextFileA"]
    pub fn FindNextFileA(h: u32, data: *mut u8) -> i32;
    #[link_name = "W32KERN.FindClose"]
    pub fn FindClose(h: u32) -> i32;
    #[link_name = "W32KERN.GetFileAttributesA"]
    pub fn GetFileAttributesA(name: *const u8) -> u32;
    #[link_name = "W32KERN.GetLogicalDrives"]
    pub fn GetLogicalDrives() -> u32;
    #[link_name = "W32KERN.GetDriveTypeA"]
    pub fn GetDriveTypeA(root: *const u8) -> u32;
    #[link_name = "W32KERN.GetEnvironmentVariableA"]
    pub fn GetEnvironmentVariableA(name: *const u8, buf: *mut u8, n: u32) -> u32;
    #[link_name = "W32KERN.CreateDirectoryA"]
    pub fn CreateDirectoryA(name: *const u8, sa: usize) -> i32;
    #[link_name = "W32KERN.CreateProcessA"]
    pub fn CreateProcessA(app: *const u8, cmd: *mut u8, psa: usize, tsa: usize, inherit: i32, flags: u32, env: usize, dir: *const u8, si: *const u8, pi: *mut u32) -> i32;
    #[link_name = "W32KERN.CopyFileA"]
    pub fn CopyFileA(from: *const u8, to: *const u8, fail_if_exists: i32) -> i32;
    #[link_name = "W32KERN.MoveFileA"]
    pub fn MoveFileA(from: *const u8, to: *const u8) -> i32;
    #[link_name = "W32KERN.DeleteFileA"]
    pub fn DeleteFileA(name: *const u8) -> i32;
    #[link_name = "W32KERN.RemoveDirectoryA"]
    pub fn RemoveDirectoryA(name: *const u8) -> i32;
    #[link_name = "W32KERN.GetDiskFreeSpaceExA"]
    pub fn GetDiskFreeSpaceExA(root: *const u8, avail: *mut u64, total: *mut u64, free: *mut u64) -> i32;
    #[link_name = "W32KERN.FileTimeToLocalFileTime"]
    pub fn FileTimeToLocalFileTime(ft: *const u64, local: *mut u64) -> i32;
    #[link_name = "W32KERN.FileTimeToSystemTime"]
    pub fn FileTimeToSystemTime(ft: *const u64, st: *mut u16) -> i32;
    #[link_name = "W32KERN.SetLastError"]
    pub fn SetLastError(e: u32);
    #[link_name = "W32KERN.GetLastError"]
    pub fn GetLastError() -> u32;
    #[link_name = "W32KERN.CloseHandle"]
    pub fn CloseHandle(h: u32) -> i32;
    #[link_name = "W32KERN.CreateFileA"]
    pub fn CreateFileA(name: *const u8, access: u32, share: u32, sa: usize, disposition: u32, flags: u32, template: u32) -> u32;
    #[link_name = "W32KERN.ReadFile"]
    pub fn ReadFile(h: u32, buf: *mut u8, n: u32, got: *mut u32, ov: usize) -> i32;
    #[link_name = "W32KERN.WriteFile"]
    pub fn WriteFile(h: u32, buf: *const u8, n: u32, put: *mut u32, ov: usize) -> i32;
    #[link_name = "W32KERN.GetFileSize"]
    pub fn GetFileSize(h: u32, hi: usize) -> u32;
    #[link_name = "W32USER.MessageBoxA"]
    pub fn MessageBoxA(h: u32, text: *const u8, caption: *const u8, ty: u32) -> i32;
}

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.start")]
pub extern "C" fn _start(_hmod: u32, _flag: u32) -> u32 {
    1
}

// ---- Strings ----

/// A NUL-terminated byte string.
pub unsafe fn cstr<'a>(p: *const u8) -> &'a [u8] {
    if p.is_null() {
        return &[];
    }
    let mut n = 0;
    while unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    unsafe { core::slice::from_raw_parts(p, n) }
}

pub fn wstr(p: *const u16) -> Vec<u16> {
    let mut v = Vec::new();
    if p.is_null() {
        return v;
    }
    let mut i = 0;
    loop {
        let c = unsafe { p.add(i).read_unaligned() };
        if c == 0 || i > 32768 {
            return v;
        }
        v.push(c);
        i += 1;
    }
}

/// Code page 1252's upper half as Unicode (0x80-0x9F differ from
/// Latin-1).
const HI: [u16; 32] = [
    0x20ac, 0x81, 0x201a, 0x192, 0x201e, 0x2026, 0x2020, 0x2021, 0x2c6, 0x2030, 0x160, 0x2039, 0x152, 0x8d, 0x17d, 0x8f, 0x90, 0x2018, 0x2019, 0x201c, 0x201d, 0x2022, 0x2013, 0x2014, 0x2dc, 0x2122, 0x161, 0x203a, 0x153, 0x9d, 0x17e, 0x178,
];

pub fn to_wide(s: &[u8]) -> Vec<u16> {
    s.iter().map(|&c| if (0x80..0xa0).contains(&c) { HI[(c - 0x80) as usize] } else { c as u16 }).collect()
}

pub fn narrow(s: &[u16]) -> Vec<u8> {
    s.iter()
        .map(|&c| {
            if c < 0x80 || (0xa0..0x100).contains(&c) {
                c as u8
            } else {
                (0x80..0xa0u8).find(|&b| HI[(b - 0x80) as usize] == c).unwrap_or(b'?')
            }
        })
        .collect()
}

pub fn z(s: &[u8]) -> Vec<u8> {
    let mut v = s.to_vec();
    v.push(0);
    v
}

/// Copy a string into a caller's buffer of `cap` bytes (with the NUL).
pub fn put_a(s: &[u8], buf: *mut u8, cap: usize) -> bool {
    if buf.is_null() || cap == 0 {
        return false;
    }
    let n = s.len().min(cap - 1);
    unsafe {
        core::ptr::copy_nonoverlapping(s.as_ptr(), buf, n);
        *buf.add(n) = 0;
    }
    n == s.len()
}

pub fn put_w(s: &[u8], buf: *mut u16, cap: usize) -> bool {
    if buf.is_null() || cap == 0 {
        return false;
    }
    let w = to_wide(s);
    let n = w.len().min(cap - 1);
    unsafe {
        for (i, c) in w[..n].iter().enumerate() {
            buf.add(i).write_unaligned(*c);
        }
        buf.add(n).write_unaligned(0);
    }
    n == w.len()
}

/// A pointer-sized field of a program's structure.
pub fn rdw(p: usize, o: usize) -> usize {
    unsafe { ((p + o) as *const usize).read_unaligned() }
}

pub fn wrw(p: usize, o: usize, v: usize) {
    unsafe { ((p + o) as *mut usize).write_unaligned(v) }
}

pub fn rd32(p: usize, o: usize) -> u32 {
    unsafe { ((p + o) as *const u32).read_unaligned() }
}

pub fn wr32(p: usize, o: usize, v: u32) {
    unsafe { ((p + o) as *mut u32).write_unaligned(v) }
}

/// The task allocator's memory (CoTaskMem: IMalloc frees it).
pub fn task_alloc(b: &[u8]) -> *mut u8 {
    let p = unsafe { CoTaskMemAlloc(b.len().max(1)) };
    if !p.is_null() {
        unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), p, b.len()) };
    }
    p
}

/// SHGetMalloc: the task allocator (CoGetMalloc's).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHGetMalloc(out: *mut usize) -> u32 {
    unsafe { CoGetMalloc(1, out) }
}

/// GUIDs as 16 bytes.
pub fn guid(p: usize) -> [u8; 16] {
    let mut g = [0u8; 16];
    if p != 0 {
        unsafe { core::ptr::copy_nonoverlapping(p as *const u8, g.as_mut_ptr(), 16) };
    }
    g
}

/// A GUID from its text form's parts.
pub const fn mkguid(a: u32, b: u16, c: u16, d: [u8; 8]) -> [u8; 16] {
    let a = a.to_le_bytes();
    let b = b.to_le_bytes();
    let c = c.to_le_bytes();
    [a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d[0], d[1], d[2], d[3], d[4], d[5], d[6], d[7]]
}

/// SHCreateStdEnumFmtEtc(n, formats, ppenum): URLMON's enumerator.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SHCreateStdEnumFmtEtc(n: u32, list: *const u32, out: *mut usize) -> u32 {
    unsafe { CreateFormatEnumerator(n, list, out) }
}
