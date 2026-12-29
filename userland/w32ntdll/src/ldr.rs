//! NTDLL's loader functions, on KERNEL32's, and its address-to-text ones.
//! (Microsoft's Unicode layer, linked into Visual Studio's setup, takes a
//! system whose NTDLL has no LdrUnloadDll for Windows 98.)

use alloc::vec::Vec;

use crate::rtl::Counted;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.LoadLibraryExW"]
    fn LoadLibraryExW(name: *const u16, file: u32, flags: u32) -> usize;
    #[link_name = "W32KERN.FreeLibrary"]
    fn FreeLibrary(h: usize) -> i32;
    #[link_name = "W32KERN.GetModuleHandleW"]
    fn GetModuleHandleW(name: *const u16) -> usize;
    #[link_name = "W32KERN.GetProcAddress"]
    fn GetProcAddress(h: usize, name: *const u8) -> usize;
}

unsafe extern "stdcall" {
    #[link_name = "W32KERN.Rs2W32QueryDirectory"]
    fn Rs2W32QueryDirectory(h: u32, buf: *mut u8, size: u32, class: u32, single: i32, pattern: *const u16, restart: i32, done: *mut u32) -> u32;
    #[link_name = "W32KERN.SetEvent"]
    fn SetEvent(h: u32) -> i32;
}

/// NtQueryDirectoryFile(directory, event, APC, its context, status block,
/// buffer, length, class, single, pattern, restart): W32KERN's. No APCs.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtQueryDirectoryFile(h: u32, event: u32, _apc: usize, _cx: usize, iosb: *mut usize, buf: *mut u8, size: u32, class: u32, single: u8, pattern: *const Counted, restart: u8) -> u32 {
    let p: Vec<u16> = if pattern.is_null() { Vec::new() } else { unsafe { (*pattern).wide() } };
    let spec = if p.len() > 1 { p.as_ptr() } else { core::ptr::null() };
    let mut n = 0;
    let r = unsafe { Rs2W32QueryDirectory(h, buf, size, class, single as i32, spec, restart as i32, &mut n) };
    unsafe {
        *(iosb as *mut u32) = r;
        *iosb.add(1) = n as usize;
        if event != 0 {
            SetEvent(event);
        }
    }
    r
}

const STATUS_DLL_NOT_FOUND: u32 = 0xC000_0135;
const STATUS_PROCEDURE_NOT_FOUND: u32 = 0xC000_007A;

/// LdrLoadDll(path, flags, name, handle). The search path is the
/// process's own.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LdrLoadDll(_path: *const u16, flags: *const u32, name: *const Counted, h: *mut usize) -> u32 {
    let n: Vec<u16> = unsafe { (*name).wide() };
    let f = if flags.is_null() { 0 } else { unsafe { *flags } };
    // LDRP's "do not call DllMain" (2) is DONT_RESOLVE_DLL_REFERENCES.
    let m = unsafe { LoadLibraryExW(n.as_ptr(), 0, f >> 1 & 1) };
    unsafe { *h = m };
    if m == 0 { STATUS_DLL_NOT_FOUND } else { 0 }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LdrUnloadDll(h: usize) -> u32 {
    if unsafe { FreeLibrary(h) } == 0 { STATUS_DLL_NOT_FOUND } else { 0 }
}

/// LdrGetDllHandle(path, flags, name, handle).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LdrGetDllHandle(_path: *const u16, _flags: *const u32, name: *const Counted, h: *mut usize) -> u32 {
    let n: Vec<u16> = unsafe { (*name).wide() };
    let m = unsafe { GetModuleHandleW(n.as_ptr()) };
    unsafe { *h = m };
    if m == 0 { STATUS_DLL_NOT_FOUND } else { 0 }
}

/// LdrGetProcedureAddress(module, ANSI_STRING name, ordinal, address).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LdrGetProcedureAddress(h: usize, name: *const Counted, ordinal: u32, p: *mut usize) -> u32 {
    let f = if name.is_null() {
        unsafe { GetProcAddress(h, ordinal as *const u8) }
    } else {
        let n: Vec<u8> = unsafe { (*name).bytes() };
        unsafe { GetProcAddress(h, n.as_ptr()) }
    };
    unsafe { *p = f };
    if f == 0 { STATUS_PROCEDURE_NOT_FOUND } else { 0 }
}

/// RtlIpv4AddressToStringA(address, text): where the text ends.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlIpv4AddressToStringA(a: *const [u8; 4], out: *mut u8) -> *mut u8 {
    put(&alloc::format!("{}", core::net::Ipv4Addr::from(unsafe { *a })), out)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlIpv6AddressToStringA(a: *const [u8; 16], out: *mut u8) -> *mut u8 {
    put(&alloc::format!("{}", core::net::Ipv6Addr::from(unsafe { *a })), out)
}

fn put(s: &str, out: *mut u8) -> *mut u8 {
    unsafe {
        core::ptr::copy_nonoverlapping(s.as_ptr(), out, s.len());
        let end = out.add(s.len());
        *end = 0;
        end
    }
}
