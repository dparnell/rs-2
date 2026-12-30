//! The Windows Runtime's entry points, as COMBASE and the API sets
//! `api-ms-win-core-winrt-*` have them: its strings, and activation, where
//! no class is registered.

use core::ptr::null_mut;

use crate::{alloc_zeroed, free};

const E_INVALIDARG: u32 = 0x8007_0057;
const E_OUTOFMEMORY: u32 = 0x8007_000e;
const REGDB_E_CLASSNOTREG: u32 = 0x8004_0154;

/// What an HSTRING points at. A null HSTRING is the empty string. A string
/// made by reference lies in the caller's HSTRING_HEADER (as large as
/// this, or larger) and is not counted.
#[repr(C)]
pub struct Text {
    count: core::sync::atomic::AtomicU32, // 0: by reference
    len: u32,
    text: *const u16,
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WindowsCreateString(src: *const u16, n: u32, out: *mut *mut Text) -> u32 {
    unsafe {
        if out.is_null() || (src.is_null() && n != 0) {
            return E_INVALIDARG;
        }
        *out = null_mut();
        if n == 0 {
            return 0;
        }
        // (alloc_zeroed: the text ends in a NUL.)
        let p = alloc_zeroed(size_of::<Text>() + n as usize * 2 + 2).cast::<Text>();
        if p.is_null() {
            return E_OUTOFMEMORY;
        }
        let t = p.add(1).cast::<u16>();
        core::ptr::copy_nonoverlapping(src, t, n as usize);
        p.write(Text { count: core::sync::atomic::AtomicU32::new(1), len: n, text: t });
        *out = p;
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WindowsCreateStringReference(src: *const u16, n: u32, header: *mut Text, out: *mut *mut Text) -> u32 {
    unsafe {
        if out.is_null() || header.is_null() || (src.is_null() && n != 0) {
            return E_INVALIDARG;
        }
        header.write(Text { count: core::sync::atomic::AtomicU32::new(0), len: n, text: src });
        *out = if n == 0 { null_mut() } else { header };
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WindowsDuplicateString(s: *mut Text, out: *mut *mut Text) -> u32 {
    unsafe {
        if s.is_null() || (*s).count.load(core::sync::atomic::Ordering::Relaxed) == 0 {
            let (t, n) = if s.is_null() { (core::ptr::null(), 0) } else { ((*s).text, (*s).len) };
            return WindowsCreateString(t, n, out);
        }
        (*s).count.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        *out = s;
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WindowsDeleteString(s: *mut Text) -> u32 {
    use core::sync::atomic::Ordering::*;
    unsafe {
        if !s.is_null() && (*s).count.load(Acquire) != 0 && (*s).count.fetch_sub(1, AcqRel) == 1 {
            free(s.cast());
        }
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WindowsGetStringLen(s: *mut Text) -> u32 {
    if s.is_null() { 0 } else { unsafe { (*s).len } }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WindowsGetStringRawBuffer(s: *mut Text, n: *mut u32) -> *const u16 {
    static EMPTY: u16 = 0;
    unsafe {
        if !n.is_null() {
            *n = WindowsGetStringLen(s);
        }
        if s.is_null() { &EMPTY } else { (*s).text }
    }
}

/// RO_INIT_SINGLETHREADED 0, RO_INIT_MULTITHREADED 1.
#[unsafe(no_mangle)]
pub extern "stdcall" fn RoInitialize(kind: u32) -> u32 {
    crate::context::CoInitializeEx(0, if kind == 0 { 2 } else { 0 })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RoUninitialize() {
    crate::context::CoUninitialize()
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RoGetActivationFactory(_class: *mut Text, _iid: usize, out: *mut usize) -> u32 {
    unsafe { *out = 0 };
    REGDB_E_CLASSNOTREG
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RoActivateInstance(_class: *mut Text, out: *mut usize) -> u32 {
    unsafe { *out = 0 };
    REGDB_E_CLASSNOTREG
}
