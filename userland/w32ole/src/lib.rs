//! W32OLE.DLL: OLE32 and OLEAUT32 of rs2's Win32 layer (docs/WIN32.md,
//! stage 3). What programs need even when they use no COM objects:
//!
//! - bstr.rs: BSTRs (SysAllocString and friends), which Delphi's
//!   WideString and many C++ runtimes are built on;
//! - variant.rs: VARIANTs (VariantInit, VariantClear, VariantCopy,
//!   VariantChangeType);
//! - safearray.rs: SAFEARRAYs;
//! - com.rs: CoTaskMem, GUIDs and their strings, CoInitialize (it
//!   succeeds; CoCreateInstance then says the class is not registered, as
//!   on a Windows without it), the error info calls.
//!
//! The rest of OLE32 and OLEAUT32 (type libraries, monikers, storage,
//! OLE's drag and drop...) are W32STUB's polite stubs: the kernel binds
//! an import W32OLE lacks to them.
//!
//! Memory is W32KERN's LocalAlloc (as LocalAlloc's handles are pointers,
//! LocalFree frees a BSTR's block too).

#![no_std]
#![no_main]
#![allow(non_snake_case)]
#![allow(clippy::missing_safety_doc)]

extern crate alloc;
extern crate os2;

mod bstr;
mod com;
mod safearray;
mod thunks;
mod variant;

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.start")]
pub extern "C" fn _start(_hmod: u32, _flag: u32) -> u32 {
    1
}

pub const S_OK: u32 = 0;
pub const S_FALSE: u32 = 1;
pub const E_NOTIMPL: u32 = 0x8000_4001;
pub const E_OUTOFMEMORY: u32 = 0x8007_000e;
pub const E_INVALIDARG: u32 = 0x8007_0057;
pub const E_POINTER: u32 = 0x8000_4003;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.LocalAlloc"]
    pub fn LocalAlloc(flags: u32, n: u32) -> u32;
    #[link_name = "W32KERN.LocalReAlloc"]
    pub fn LocalReAlloc(h: u32, n: u32, flags: u32) -> u32;
    #[link_name = "W32KERN.LocalFree"]
    pub fn LocalFree(h: u32) -> u32;
    #[link_name = "W32KERN.LocalSize"]
    pub fn LocalSize(h: u32) -> u32;
}

const LMEM_ZEROINIT: u32 = 0x40;
const LMEM_MOVEABLE: u32 = 0x2;

/// `n` zeroed bytes (null if there is no memory).
pub fn alloc_zeroed(n: u32) -> *mut u8 {
    unsafe { LocalAlloc(LMEM_ZEROINIT, n.max(1)) as *mut u8 }
}

/// Resize a block from [`alloc_zeroed`] (its new bytes zeroed).
pub fn realloc(p: *mut u8, n: u32) -> *mut u8 {
    if p.is_null() {
        return alloc_zeroed(n);
    }
    unsafe { LocalReAlloc(p as u32, n.max(1), LMEM_MOVEABLE | LMEM_ZEROINIT) as *mut u8 }
}

pub fn free(p: *mut u8) {
    if !p.is_null() {
        unsafe { LocalFree(p as u32) };
    }
}

/// A COM object's IUnknown::AddRef (vtable slot 1) or Release (slot 2).
pub unsafe fn unknown_call(obj: u32, slot: usize) -> u32 {
    if obj == 0 {
        return 0;
    }
    unsafe {
        let vtbl = *(obj as *const *const u32);
        let f: unsafe extern "stdcall" fn(u32) -> u32 = core::mem::transmute(*vtbl.add(slot));
        f(obj)
    }
}

pub unsafe fn add_ref(obj: u32) {
    unsafe { unknown_call(obj, 1) };
}

pub unsafe fn release(obj: u32) {
    unsafe { unknown_call(obj, 2) };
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
