//! W32CCTL.DLL: COMCTL32 of rs2's Win32 layer (docs/WIN32.md, stage 3).
//! Written as Windows' own is, as a client of USER32 and GDI32 (W32USER):
//!
//! - imagelist.rs: image lists (ImageList_*), kept as pixels and masks
//!   here and drawn with StretchDIBits;
//! - classes.rs: the common controls' window classes, registered when
//!   the DLL loads and by InitCommonControls(Ex);
//! - the controls themselves, one module each.
//!
//! The rest of COMCTL32 is W32STUB's polite stubs (the kernel binds an
//! import W32CCTL lacks to them).

#![no_std]
#![no_main]
#![allow(non_snake_case)]
#![allow(clippy::missing_safety_doc)]

extern crate alloc;
extern crate os2;

mod animate;
mod classes;
mod comboex;
mod ctl;
mod date;
mod datetime;
mod dpa;
mod draglist;
mod flatsb;
mod header;
mod hotkey;
mod imagelist;
mod legacy;
mod listview;
mod monthcal;
mod pager;
mod progress;
mod propsheet;
mod rebar;
mod status;
mod subclass;
mod stdimages;
mod tab;
mod toolbar;
mod tooltip;
mod trackbar;
mod tree;
mod updown;
mod thunks;
mod win;

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.start")]
pub extern "C" fn _start(hmod: u32, flag: u32) -> u32 {
    // Windows' COMCTL32 registers its classes when it loads.
    if flag == 0 {
        classes::HMOD.store(hmod, core::sync::atomic::Ordering::Relaxed);
        classes::register();
    }
    1
}

/// InitCommonControls: the classes are registered already.
#[unsafe(no_mangle)]
pub extern "stdcall" fn InitCommonControls() {
    classes::register();
}

/// InitCommonControlsEx(INITCOMMONCONTROLSEX): TRUE.
#[unsafe(no_mangle)]
pub extern "stdcall" fn InitCommonControlsEx(_p: u32) -> i32 {
    classes::register();
    1
}

/// DllGetVersion(DLLVERSIONINFO): COMCTL32 5.81 (Windows 2000's, IE 5's).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DllGetVersion(p: *mut u32) -> u32 {
    if p.is_null() || unsafe { *p } < 20 {
        return 0x8007_0057; // E_INVALIDARG
    }
    unsafe {
        *p.add(1) = 5;
        *p.add(2) = 81;
        *p.add(3) = 4704;
        *p.add(4) = 2; // DLLVER_PLATFORM_NT
    }
    0
}

/// _TrackMouseEvent: USER32's TrackMouseEvent.
#[unsafe(no_mangle)]
pub extern "stdcall" fn _TrackMouseEvent(p: u32) -> i32 {
    unsafe { win::TrackMouseEvent(p) }
}
