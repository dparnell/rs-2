//! The 64-bit W32OLE.DLL (docs/WIN64.md), as far as console programs need
//! it: OLEAUT32's BSTRs (userland/w32ole's bstr.rs) and simple VARIANTs,
//! OLE32's task memory, and what is in com.rs. No classes yet: the rest
//! is W32STUB's polite stubs.

#![no_std]
#![no_main]
#![allow(non_snake_case)]
#![allow(clippy::missing_safety_doc)]

extern crate alloc;
extern crate os2;

include!(concat!(env!("OUT_DIR"), "/w64.rs"));

#[path = "../../../userland/w32ole/src/bstr.rs"]
mod bstr;
mod com;

#[unsafe(no_mangle)]
pub extern "C" fn _start(_hmod: u32, _flag: u32) -> u32 {
    1
}

unsafe extern "C" {
    #[link_name = "W32KERN.GetProcessHeap"]
    fn GetProcessHeap() -> usize;
    #[link_name = "W32KERN.HeapAlloc"]
    fn HeapAlloc(heap: usize, fl: u32, n: usize) -> *mut u8;
    #[link_name = "W32KERN.HeapReAlloc"]
    fn HeapReAlloc(heap: usize, fl: u32, p: *mut u8, n: usize) -> *mut u8;
    #[link_name = "W32KERN.HeapSize"]
    fn HeapSize(heap: usize, fl: u32, p: *const u8) -> usize;
    #[link_name = "W32KERN.HeapFree"]
    fn HeapFree(heap: usize, fl: u32, p: *mut u8) -> i32;
}

const HEAP_ZERO_MEMORY: u32 = 8;

pub fn alloc_zeroed(n: u32) -> *mut u8 {
    unsafe { HeapAlloc(GetProcessHeap(), HEAP_ZERO_MEMORY, n.max(1) as usize) }
}

pub fn free(p: *mut u8) {
    if !p.is_null() {
        unsafe { HeapFree(GetProcessHeap(), 0, p) };
    }
}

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

// ---- OLE32 ----

#[unsafe(no_mangle)]
pub unsafe extern "C" fn CoTaskMemAlloc(n: usize) -> *mut u8 {
    unsafe { HeapAlloc(GetProcessHeap(), 0, n) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn CoTaskMemRealloc(p: *mut u8, n: usize) -> *mut u8 {
    if p.is_null() {
        return unsafe { CoTaskMemAlloc(n) };
    }
    if n == 0 {
        free(p);
        return core::ptr::null_mut();
    }
    unsafe { HeapReAlloc(GetProcessHeap(), 0, p, n) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn CoTaskMemFree(p: *mut u8) {
    free(p);
}

// ---- VARIANTs ----

/// 24 bytes: a record's two pointers make the value 16.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Variant {
    vt: u16,
    reserved: [u16; 3],
    val: [usize; 2],
}

const _: () = assert!(size_of::<Variant>() == 24);

const S_OK: u32 = 0;
const DISP_E_BADVARTYPE: u32 = 0x8002_0008;
const E_OUTOFMEMORY: u32 = 0x8007_000e;
const E_INVALIDARG: u32 = 0x8007_0057;

const VT_BSTR: u16 = 8;
const VT_DISPATCH: u16 = 9;
const VT_UNKNOWN: u16 = 13;
const VT_BYREF: u16 = 0x4000;

/// The types a VARIANT may have here: all but arrays (their functions are
/// not there yet), records and VARIANTs by value.
fn known(vt: u16) -> bool {
    matches!(vt, 0..=11 | 13 | 14 | 16..=23) || (vt & VT_BYREF != 0 && vt & 0x9000 == 0)
}

/// IUnknown's AddRef (1) or Release (2).
unsafe fn unknown_call(obj: usize, slot: usize) {
    if obj != 0 {
        unsafe {
            let f = *(*(obj as *const *const usize)).add(slot);
            core::mem::transmute::<usize, extern "C" fn(usize) -> u32>(f)(obj);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn VariantInit(v: *mut Variant) {
    if !v.is_null() {
        unsafe { (*v).vt = 0 };
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn VariantClear(v: *mut Variant) -> u32 {
    if v.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        let Variant { vt, val, .. } = *v;
        if !known(vt) {
            return DISP_E_BADVARTYPE;
        }
        // (First: an object's Release may look at it.)
        (*v).vt = 0;
        match vt {
            VT_BSTR => bstr::SysFreeString(val[0] as *mut u16),
            VT_DISPATCH | VT_UNKNOWN => unknown_call(val[0], 2),
            _ => {}
        }
    }
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn VariantCopy(dst: *mut Variant, src: *const Variant) -> u32 {
    if dst.is_null() || src.is_null() {
        return E_INVALIDARG;
    }
    if core::ptr::eq(dst, src) {
        return S_OK;
    }
    unsafe {
        let mut new = *src;
        if !known(new.vt) {
            return DISP_E_BADVARTYPE;
        }
        match new.vt {
            VT_BSTR if new.val[0] != 0 => {
                let b = new.val[0] as *const u16;
                let copy = bstr::alloc_bytes(b as *const u8, bstr::byte_len(b));
                if copy.is_null() {
                    return E_OUTOFMEMORY;
                }
                new.val[0] = copy as usize;
            }
            VT_DISPATCH | VT_UNKNOWN => unknown_call(new.val[0], 1),
            _ => {}
        }
        let r = VariantClear(dst);
        if r != S_OK {
            VariantClear(&mut new);
            return r;
        }
        *dst = new;
    }
    S_OK
}
