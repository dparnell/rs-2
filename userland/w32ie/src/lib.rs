//! W32IE.DLL: SHDOCVW.DLL and IEFRAME.DLL of rs2's Win32 layer
//! (docs/WIN32.md, "The WebBrowser control"): Internet Explorer's
//! WebBrowser control (CLSID_WebBrowser, "Shell.Explorer.2") for programs
//! that show pages in their windows. The page is WebRS2's (WEB.EXE in a
//! process of its own, userland-std/web/src/embed.rs).
//!
//! (SHDOCVW.DLL and IEFRAME.DLL of Win64 too, docs/WIN64.md.)
//!
//! - com.rs: thunks, other objects' methods, strings, BSTRs, VARIANTs;
//! - browser.rs: the control's interfaces (IWebBrowser2, the OLE control
//!   interfaces, DWebBrowserEvents2's connection point);
//! - view.rs: its window, WebRS2, the pipe between them.
//!
//! Not here: the document (IHTMLDocument2 and the rest of MSHTML), type
//! information, Internet Explorer itself as a program (InternetExplorer,
//! a local server), printing and ExecWB's commands.

#![no_std]
#![no_main]
#![allow(non_snake_case)]
#![allow(clippy::missing_safety_doc)]

extern crate alloc;
extern crate os2;

mod browser;
mod document;
mod dom;
mod dom_gen;
mod host;
pub mod com;
#[cfg(target_arch = "x86")]
mod thunks;
mod view;

#[cfg(target_arch = "x86_64")]
include!(concat!(env!("OUT_DIR"), "/w64.rs"));

use core::sync::atomic::{AtomicU32, Ordering};

use com::*;

/// The size of a pointer.
pub const PTR: usize = size_of::<usize>();

/// A window's or another handle as a pointer-wide value: Win64 has them
/// sign-extended.
pub fn handle(h: u32) -> usize {
    h as i32 as isize as usize
}

static HMOD: AtomicU32 = AtomicU32::new(0);

/// This DLL's module handle.
#[cfg(target_arch = "x86")]
pub fn hmod() -> usize {
    HMOD.load(Ordering::Relaxed) as usize
}

#[cfg(target_arch = "x86_64")]
pub fn hmod() -> usize {
    unsafe extern "C" {
        static __ImageBase: u8;
    }
    &raw const __ImageBase as usize
}

#[unsafe(no_mangle)]
#[cfg_attr(target_arch = "x86", unsafe(link_section = ".text.start"))]
pub extern "C" fn _start(hmod: u32, flag: u32) -> u32 {
    if flag == 0 {
        HMOD.store(hmod, Ordering::Relaxed);
    }
    1
}

pub fn guid_str(g: &Guid) -> alloc::string::String {
    let d1 = u32::from_le_bytes([g[0], g[1], g[2], g[3]]);
    let d2 = u16::from_le_bytes([g[4], g[5]]);
    let d3 = u16::from_le_bytes([g[6], g[7]]);
    alloc::format!("{{{d1:08X}-{d2:04X}-{d3:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}", g[8], g[9], g[10], g[11], g[12], g[13], g[14], g[15])
}

// ---- The class factory ----

#[repr(C)]
struct Factory {
    vtbl: *const Fp,
}
unsafe impl Sync for Factory {}

static FACTORY: Factory = Factory { vtbl: FACTORY_VTBL.0.as_ptr() };

unsafe extern "C" fn f_qi(this: usize, iid: *const Guid, out: *mut usize) -> u32 {
    let g = guid_at(iid);
    if g == IID_IUNKNOWN || g == IID_ICLASSFACTORY {
        put(out, this);
        return S_OK;
    }
    put(out, 0);
    E_NOINTERFACE
}

unsafe extern "C" fn f_ref(_this: usize) -> u32 {
    1
}

unsafe extern "C" fn f_create(_this: usize, outer: usize, iid: *const Guid, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    put(out, 0);
    if outer != 0 {
        return CLASS_E_NOAGGREGATION;
    }
    let o = browser::new();
    let r = call(o, 0, &[iid as usize, out as usize]);
    release(o);
    log!("CreateInstance {}: {r:#x}", guid_str(&guid_at(iid)));
    r
}

unsafe extern "C" fn f_lock(_this: usize, _lock: i32) -> u32 {
    S_OK
}

com_thunks! {
    __f_qi => f_qi, 12;
    __f_ref => f_ref, 4;
    __f_create => f_create, 16;
    __f_lock => f_lock, 8;
}

static FACTORY_VTBL: Vtbl<5> = Vtbl([__f_qi, __f_ref, __f_ref, __f_create, __f_lock]);

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DllGetClassObject(clsid: *const Guid, iid: *const Guid, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    put(out, 0);
    let c = guid_at(clsid);
    log!("DllGetClassObject {}", guid_str(&c));
    if c != CLSID_WEBBROWSER && c != CLSID_WEBBROWSER_V1 {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    unsafe { f_qi(&FACTORY as *const Factory as usize, iid, out) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DllCanUnloadNow() -> u32 {
    S_FALSE
}

/// IERefreshElevationPolicy (IEFRAME): a running Internet Explorer reads
/// its policies again. There is none (Java 8's setup calls it).
#[unsafe(no_mangle)]
pub extern "stdcall" fn IERefreshElevationPolicy() -> u32 {
    S_OK
}

// ---- Registration ----

unsafe extern "stdcall" {
    #[link_name = "W32ADV.RegCreateKeyExW"]
    fn RegCreateKeyExW(key: u32, sub: *const u16, r: u32, class: usize, opt: u32, sam: u32, sa: usize, out: *mut usize, disp: *mut u32) -> u32;
    #[link_name = "W32ADV.RegSetValueExW"]
    fn RegSetValueExW(key: u32, name: *const u16, r: u32, ty: u32, data: *const u8, n: u32) -> u32;
    #[link_name = "W32ADV.RegCloseKey"]
    fn RegCloseKey(key: u32) -> u32;
}

const HKCR: u32 = 0x8000_0000;

fn set_key(path: &str, name: &str, value: &str) -> bool {
    let mut k = 0;
    let mut disp = 0;
    if unsafe { RegCreateKeyExW(HKCR, wz(&w(path)).as_ptr(), 0, 0, 0, 0xF003F, 0, &mut k, &mut disp) } != 0 {
        return false;
    }
    let k = k as u32;
    let v = wz(&w(value));
    let r = unsafe { RegSetValueExW(k, wz(&w(name)).as_ptr(), 0, 1, v.as_ptr() as *const u8, (v.len() * 2) as u32) };
    unsafe { RegCloseKey(k) };
    r == 0
}

/// The classes' keys, as REGISTRY.DLL makes them from the start
/// (userland/registry, seed_webbrowser).
#[unsafe(no_mangle)]
pub extern "stdcall" fn DllRegisterServer() -> u32 {
    let mut ok = true;
    for (g, name, progid, indep) in [(CLSID_WEBBROWSER, "Microsoft Web Browser", "Shell.Explorer.2", "Shell.Explorer"), (CLSID_WEBBROWSER_V1, "Microsoft Web Browser Version 1", "Shell.Explorer.1", "Shell.Explorer")] {
        let c = alloc::format!("CLSID\\{}", guid_str(&g));
        ok &= set_key(&c, "", name);
        ok &= set_key(&alloc::format!("{c}\\InprocServer32"), "", "shdocvw.dll");
        ok &= set_key(&alloc::format!("{c}\\InprocServer32"), "ThreadingModel", "Apartment");
        ok &= set_key(&alloc::format!("{c}\\ProgID"), "", progid);
        ok &= set_key(&alloc::format!("{c}\\VersionIndependentProgID"), "", indep);
        ok &= set_key(&alloc::format!("{c}\\Control"), "", "");
        ok &= set_key(&alloc::format!("{c}\\MiscStatus"), "", &alloc::format!("{}", browser::MISC_STATUS));
        ok &= set_key(progid, "", name);
        ok &= set_key(&alloc::format!("{progid}\\CLSID"), "", &guid_str(&g));
    }
    ok &= set_key("Shell.Explorer", "", "Microsoft Web Browser");
    ok &= set_key("Shell.Explorer\\CLSID", "", &guid_str(&CLSID_WEBBROWSER));
    ok &= set_key("Shell.Explorer\\CurVer", "", "Shell.Explorer.2");
    if ok { S_OK } else { E_FAIL }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DllUnregisterServer() -> u32 {
    S_OK
}
