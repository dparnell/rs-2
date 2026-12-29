//! KERNEL32's functions. A Win32 program's process has W32KERN, looked up
//! here as it is needed; a Windows task has none, and could not start one
//! (it wants a PE program): there OS/2's own calls do, and WIN16 for what
//! is Windows' (WIN.INI, the Windows directory).

use alloc::vec::Vec;
#[cfg(target_arch = "x86")]
use core::sync::atomic::{AtomicU32, Ordering};

#[cfg(target_arch = "x86")]
use crate::host::win16;
use crate::sys::*;

/// W32KERN's function `name` (with its 0); 0 in a Windows task.
#[cfg(target_arch = "x86")]
fn find(cache: &AtomicU32, name: &'static str) -> u32 {
    let f = cache.load(Ordering::Relaxed);
    if f != 0 || win16() {
        return f;
    }
    let (mut h, mut a) = (0, 0usize);
    unsafe {
        if DosQueryModuleHandle(c"W32KERN".as_ptr() as _, &mut h) == 0 && DosQueryProcAddr(h, 0, name.as_ptr(), &mut a) == 0 {
            cache.store(a as u32, Ordering::Relaxed);
        }
    }
    a as u32
}

/// `name(arguments) = what it is without W32KERN`.
#[cfg(target_arch = "x86")]
macro_rules! kern {
    ($(fn $name:ident($($a:ident: $t:ty),*) -> $r:ty = $none:expr;)*) => { $(
        #[allow(clippy::too_many_arguments)]
        pub unsafe fn $name($($a: $t),*) -> $r {
            static F: AtomicU32 = AtomicU32::new(0);
            let f = find(&F, concat!(stringify!($name), "\0"));
            if f == 0 {
                return $none;
            }
            let f: extern "stdcall" fn($($t),*) -> $r = unsafe { core::mem::transmute(f as usize) };
            f($($a),*)
        }
    )* };
}

#[cfg(target_arch = "x86")]
kern! {
    fn CreateThread(sa: usize, stack: usize, f: extern "stdcall" fn(usize) -> u32, param: usize, fl: u32, ptid: *mut u32) -> u32 = 0;
    fn CloseHandle(h: u32) -> u32 = unsafe { DosClose(h) == 0 } as u32;
    fn SetEvent(h: u32) -> u32 = 0;
    fn PulseEvent(h: u32) -> u32 = 0;
    fn GetCurrentThreadId() -> u32 = thread();
    fn FindResourceA(h: usize, name: *const u8, typ: *const u8) -> usize = 0;
    fn LoadResource(h: usize, r: usize) -> usize = 0;
    fn LockResource(h: usize) -> usize = 0;
    fn SizeofResource(h: usize, r: usize) -> u32 = 0;
    fn SearchPathA(path: *const u8, file: *const u8, ext: *const u8, cb: u32, buf: *mut u8, part: *mut usize) -> u32 = 0;
    fn GetProfileStringA(app: *const u8, key: *const u8, def: *const u8, buf: *mut u8, size: u32) -> u32 = 0;
    fn CreateFileA(name: *const u8, access: u32, share: u32, sa: usize, how: u32, attr: u32, template: u32) -> u32 = create(name, access, share, how);
    fn ReadFile(h: u32, p: usize, n: u32, got: *mut u32, ov: usize) -> u32 = unsafe { DosRead(h, p as *mut u8, n, &mut *got) == 0 } as u32;
    fn WriteFile(h: u32, p: usize, n: u32, got: *mut u32, ov: usize) -> u32 = unsafe { DosWrite(h, p as *const u8, n, &mut *got) == 0 } as u32;
    fn SetFilePointer(h: u32, off: u32, hi: usize, how: u32) -> u32 = {
        let mut n = 0;
        if unsafe { DosSetFilePtr(h, off as i32, how, &mut n) } == 0 { n } else { u32::MAX }
    };
    fn DeleteFileA(name: *const u8) -> u32 = unsafe { DosDelete(oem(name).as_ptr()) == 0 } as u32;
    fn MoveFileA(from: *const u8, to: *const u8) -> u32 = unsafe { DosMove(oem(from).as_ptr(), oem(to).as_ptr()) == 0 } as u32;
    fn GetFileAttributesA(name: *const u8) -> u32 = {
        // FILESTATUS3: the attributes at 20.
        let mut b = [0u32; 6];
        if unsafe { DosQueryPathInfo(oem(name).as_ptr(), 1, b.as_mut_ptr() as *mut u8, 24) } == 0 { b[5] } else { u32::MAX }
    };
    fn GetFullPathNameA(name: *const u8, cb: u32, buf: *mut u8, part: *mut usize) -> u32 = {
        // FIL_QUERYFULLNAME.
        if unsafe { DosQueryPathInfo(oem(name).as_ptr(), 5, buf, cb) } != 0 {
            give(buf as usize, cb, &text_a(name as usize), false);
        }
        1
    };
    fn GetTempFileNameA(dir: *const u8, prefix: *const u8, n: u32, buf: *mut u8) -> u32 = {
        let n = GetTickCount() & 0xffff;
        give(buf as usize, 260, &alloc::format!("{}\\{}{n:04X}.TMP", text_a(dir as usize), text_a(prefix as usize)), false);
        n
    };
    fn MultiByteToWideChar(cp: u32, fl: u32, s: *const u8, n: i32, w: *mut u16, cw: i32) -> u32 = 0;
    fn WideCharToMultiByte(cp: u32, fl: u32, w: *const u16, cw: i32, s: *mut u8, n: i32, def: usize, used: usize) -> u32 = 0;
}

// (No Windows tasks here: straight from W32KERN.)
#[cfg(target_arch = "x86_64")]
unsafe extern "stdcall" {
    #[link_name = "W32KERN.LoadLibraryA"]
    pub fn LoadLibraryA(name: *const u8) -> usize;
    #[link_name = "W32KERN.CreateThread"]
    pub fn CreateThread(sa: usize, stack: usize, f: extern "stdcall" fn(usize) -> u32, param: usize, fl: u32, ptid: *mut u32) -> u32;
    #[link_name = "W32KERN.CloseHandle"]
    pub fn CloseHandle(h: u32) -> u32;
    #[link_name = "W32KERN.SetEvent"]
    pub fn SetEvent(h: u32) -> u32;
    #[link_name = "W32KERN.PulseEvent"]
    pub fn PulseEvent(h: u32) -> u32;
    #[link_name = "W32KERN.GetCurrentThreadId"]
    pub fn GetCurrentThreadId() -> u32;
    #[link_name = "W32KERN.FindResourceA"]
    pub fn FindResourceA(h: usize, name: *const u8, typ: *const u8) -> usize;
    #[link_name = "W32KERN.LoadResource"]
    pub fn LoadResource(h: usize, r: usize) -> usize;
    #[link_name = "W32KERN.LockResource"]
    pub fn LockResource(h: usize) -> usize;
    #[link_name = "W32KERN.SizeofResource"]
    pub fn SizeofResource(h: usize, r: usize) -> u32;
    #[link_name = "W32KERN.SearchPathA"]
    pub fn SearchPathA(path: *const u8, file: *const u8, ext: *const u8, cb: u32, buf: *mut u8, part: *mut usize) -> u32;
    #[link_name = "W32KERN.GetProfileStringA"]
    pub fn GetProfileStringA(app: *const u8, key: *const u8, def: *const u8, buf: *mut u8, size: u32) -> u32;
    #[link_name = "W32KERN.CreateFileA"]
    pub fn CreateFileA(name: *const u8, access: u32, share: u32, sa: usize, how: u32, attr: u32, template: u32) -> u32;
    #[link_name = "W32KERN.ReadFile"]
    pub fn ReadFile(h: u32, p: usize, n: u32, got: *mut u32, ov: usize) -> u32;
    #[link_name = "W32KERN.WriteFile"]
    pub fn WriteFile(h: u32, p: usize, n: u32, got: *mut u32, ov: usize) -> u32;
    #[link_name = "W32KERN.SetFilePointer"]
    pub fn SetFilePointer(h: u32, off: u32, hi: usize, how: u32) -> u32;
    #[link_name = "W32KERN.DeleteFileA"]
    pub fn DeleteFileA(name: *const u8) -> u32;
    #[link_name = "W32KERN.MoveFileA"]
    pub fn MoveFileA(from: *const u8, to: *const u8) -> u32;
    #[link_name = "W32KERN.GetFileAttributesA"]
    pub fn GetFileAttributesA(name: *const u8) -> u32;
    #[link_name = "W32KERN.GetFullPathNameA"]
    pub fn GetFullPathNameA(name: *const u8, cb: u32, buf: *mut u8, part: *mut usize) -> u32;
    #[link_name = "W32KERN.GetTempFileNameA"]
    pub fn GetTempFileNameA(dir: *const u8, prefix: *const u8, n: u32, buf: *mut u8) -> u32;
    #[link_name = "W32KERN.MultiByteToWideChar"]
    pub fn MultiByteToWideChar(cp: u32, fl: u32, s: *const u8, n: i32, w: *mut u16, cw: i32) -> u32;
    #[link_name = "W32KERN.WideCharToMultiByte"]
    pub fn WideCharToMultiByte(cp: u32, fl: u32, w: *const u16, cw: i32, s: *mut u8, n: i32, def: usize, used: usize) -> u32;
}

/// The milliseconds since the system started.
pub fn GetTickCount() -> u32 {
    let mut ms = 0;
    // QSV_MS_COUNT.
    unsafe { DosQuerySysInfo(14, 14, &mut ms, 4) };
    ms
}

/// The number of this thread.
#[cfg(target_arch = "x86")]
fn thread() -> u32 {
    let tid: u32;
    unsafe { core::arch::asm!("mov {0}, fs:[0x0c]", "mov {0}, [{0}]", out(reg) tid, options(nostack, readonly)) };
    tid
}

#[cfg(target_arch = "x86")]
fn oem(name: *const u8) -> Vec<u8> {
    file_name(&text_a(name as usize))
}

/// A file's name in the file system's code page, with its 0.
pub fn file_name(s: &str) -> Vec<u8> {
    let mut v = z(s);
    if v.iter().any(|&c| c >= 0x80) {
        unsafe { Rs2W32AnsiPm(v.as_mut_ptr(), v.len() as u32, 1) };
    }
    v
}

/// CreateFile's arguments for DosOpen: `how` is CREATE_ALWAYS (2) or
/// OPEN_EXISTING.
#[cfg(target_arch = "x86")]
fn create(name: *const u8, access: u32, share: u32, how: u32) -> u32 {
    let (mut h, mut act) = (0, 0);
    let mode = match access >> 30 {
        1 => 1,
        3 => 2,
        _ => 0,
    } | match share & 3 {
        0 => 0x10,
        1 => 0x20,
        2 => 0x30,
        _ => 0x40,
    };
    // Create if new, truncate if not; or open only.
    let action = if how == 2 { 0x12 } else { 0x01 };
    if unsafe { DosOpen(oem(name).as_ptr(), &mut h, &mut act, 0, 0, action, mode, core::ptr::null_mut()) } == 0 { h } else { u32::MAX }
}
