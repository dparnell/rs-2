//! PROPVARIANTs (the property set types of structured storage):
//! PropVariantClear, PropVariantCopy and FreePropVariantArray.
//!
//! A PROPVARIANT is a VARIANT's 16 bytes with more types: strings in
//! task memory (VT_LPSTR, VT_LPWSTR), a CLSID, a BLOB, clipboard data
//! (VT_CF), streams and storages, and counted vectors (VT_VECTOR | type:
//! a count and a task-memory array).

use crate::com::{CoTaskMemAlloc, CoTaskMemFree};
use crate::variant::*;
use crate::{add_ref, bstr, release, E_INVALIDARG, E_OUTOFMEMORY, S_OK};

const VT_FILETIME: u16 = 64;
const VT_BLOB: u16 = 65;
const VT_STREAM: u16 = 66;
const VT_STORAGE: u16 = 67;
const VT_STREAMED_OBJECT: u16 = 68;
const VT_STORED_OBJECT: u16 = 69;
const VT_BLOB_OBJECT: u16 = 70;
const VT_CF: u16 = 71;
const VT_CLSID: u16 = 72;
const VT_LPSTR: u16 = 30;
const VT_LPWSTR: u16 = 31;
const VT_VECTOR: u16 = 0x1000;

/// An element's size in a vector (VT_VECTOR | vt), for the types that
/// are values (or pointers this file knows how to own).
fn elem_size(vt: u16) -> Option<usize> {
    Some(match vt {
        VT_I1 | VT_UI1 => 1,
        VT_I2 | VT_UI2 | VT_BOOL => 2,
        VT_I4 | VT_UI4 | VT_R4 | VT_ERROR | VT_INT | VT_UINT => 4,
        VT_I8 | VT_UI8 | VT_R8 | VT_CY | VT_DATE | VT_FILETIME => 8,
        VT_BSTR | VT_LPSTR | VT_LPWSTR | VT_CLSID => 4,
        VT_CF => 4,
        VT_VARIANT => 16,
        _ => return None,
    })
}

fn tm_copy(p: *const u8, n: usize) -> *mut u8 {
    if p.is_null() {
        return core::ptr::null_mut();
    }
    let d = CoTaskMemAlloc(n.max(1) as u32);
    if !d.is_null() {
        unsafe { core::ptr::copy_nonoverlapping(p, d, n) };
    }
    d
}

unsafe fn cstr_len(p: *const u8) -> usize {
    let mut n = 0;
    while unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    n
}

unsafe fn wstr_len(p: *const u16) -> usize {
    let mut n = 0;
    while unsafe { p.add(n).read_unaligned() } != 0 {
        n += 1;
    }
    n
}

/// Free what a value of type `vt` at `p` owns (one element or the
/// union of a PROPVARIANT).
unsafe fn free_one(vt: u16, p: *mut u8) {
    unsafe {
        let ptr = *(p as *const u32);
        match vt {
            VT_BSTR => bstr::SysFreeString(ptr as *mut u16),
            VT_LPSTR | VT_LPWSTR | VT_CLSID => CoTaskMemFree(ptr as *mut u8),
            VT_UNKNOWN | VT_DISPATCH | VT_STREAM | VT_STORAGE | VT_STREAMED_OBJECT | VT_STORED_OBJECT => {
                if ptr != 0 {
                    release(ptr)
                }
            }
            VT_BLOB | VT_BLOB_OBJECT => CoTaskMemFree(*(p.add(4) as *const u32) as *mut u8),
            VT_CF => {
                if ptr != 0 {
                    // CLIPDATA: cbSize, ulClipFmt, pClipData.
                    CoTaskMemFree(*((ptr + 8) as *const u32) as *mut u8);
                    CoTaskMemFree(ptr as *mut u8);
                }
            }
            VT_VARIANT => {
                PropVariantClear(p);
            }
            _ => {}
        }
    }
}

/// Make the value of type `vt` at `p` (a bitwise copy) own its data.
unsafe fn own_one(vt: u16, p: *mut u8) -> u32 {
    unsafe {
        let pp = p as *mut u32;
        let ptr = *pp;
        match vt {
            VT_BSTR => {
                if ptr != 0 {
                    let c = bstr::alloc_bytes(ptr as *const u8, bstr::byte_len(ptr as *const u16));
                    *pp = c as u32;
                    if c.is_null() {
                        return E_OUTOFMEMORY;
                    }
                }
            }
            VT_LPSTR => {
                if ptr != 0 {
                    *pp = tm_copy(ptr as *const u8, cstr_len(ptr as *const u8) + 1) as u32;
                }
            }
            VT_LPWSTR => {
                if ptr != 0 {
                    *pp = tm_copy(ptr as *const u8, (wstr_len(ptr as *const u16) + 1) * 2) as u32;
                }
            }
            VT_CLSID => *pp = tm_copy(ptr as *const u8, 16) as u32,
            VT_UNKNOWN | VT_DISPATCH | VT_STREAM | VT_STORAGE | VT_STREAMED_OBJECT | VT_STORED_OBJECT => {
                if ptr != 0 {
                    add_ref(ptr)
                }
            }
            VT_BLOB | VT_BLOB_OBJECT => {
                let q = p.add(4) as *mut u32;
                *q = tm_copy(*q as *const u8, ptr as usize) as u32;
            }
            VT_CF => {
                if ptr != 0 {
                    let cd = tm_copy(ptr as *const u8, 12) as u32;
                    let size = *(ptr as *const u32);
                    let data = *((ptr + 8) as *const u32);
                    // cbSize counts ulClipFmt's 4 bytes.
                    *((cd + 8) as *mut u32) = tm_copy(data as *const u8, size.saturating_sub(4) as usize) as u32;
                    *pp = cd;
                }
            }
            VT_VARIANT => {
                let src = core::ptr::read(p as *const [u8; 16]);
                core::ptr::write_bytes(p, 0, 16);
                return PropVariantCopy(p, src.as_ptr());
            }
            _ => {}
        }
    }
    S_OK
}

/// PropVariantClear(PROPVARIANT*): free what it holds, VT_EMPTY.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn PropVariantClear(pv: *mut u8) -> u32 {
    if pv.is_null() {
        return S_OK;
    }
    unsafe {
        let vt = *(pv as *const u16);
        let val = pv.add(8);
        if vt & VT_VECTOR != 0 {
            let base = vt & 0xfff;
            let n = *(val as *const u32) as usize;
            let arr = *(val.add(4) as *const u32) as *mut u8;
            if let Some(sz) = elem_size(base)
                && !arr.is_null()
            {
                for i in 0..n {
                    free_one(base, arr.add(i * sz));
                }
            }
            CoTaskMemFree(arr);
        } else if vt & (VT_ARRAY | VT_BYREF) == 0 {
            free_one(vt, val);
        } else if vt & VT_ARRAY != 0 {
            let mut v = core::ptr::read(pv as *const Variant);
            VariantClear(&mut v);
        }
        core::ptr::write_bytes(pv, 0, 16);
    }
    S_OK
}

/// PropVariantCopy(PROPVARIANT* dst, const PROPVARIANT* src): a deep
/// copy (dst is not cleared first, as Windows').
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn PropVariantCopy(dst: *mut u8, src: *const u8) -> u32 {
    if dst.is_null() || src.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        core::ptr::copy(src, dst, 16);
        let vt = *(dst as *const u16);
        let val = dst.add(8);
        if vt & VT_VECTOR != 0 {
            let base = vt & 0xfff;
            let Some(sz) = elem_size(base) else {
                core::ptr::write_bytes(dst, 0, 16);
                return 0x8002_0008; // DISP_E_BADVARTYPE
            };
            let n = *(val as *const u32) as usize;
            let arr = *(val.add(4) as *const u32) as *const u8;
            let c = tm_copy(arr, n * sz);
            *(val.add(4) as *mut u32) = c as u32;
            if !c.is_null() {
                for i in 0..n {
                    let r = own_one(base, c.add(i * sz));
                    if r != S_OK {
                        return r;
                    }
                }
            }
            return S_OK;
        }
        if vt & VT_ARRAY != 0 {
            core::ptr::write_bytes(dst, 0, 16);
            let mut d = Variant { vt: VT_EMPTY, r: [0; 3], val: 0 };
            let r = VariantCopy(&mut d, src as *const Variant);
            core::ptr::write(dst as *mut Variant, d);
            return r;
        }
        if vt & VT_BYREF != 0 {
            return S_OK;
        }
        let r = own_one(vt, val);
        if r != S_OK {
            core::ptr::write_bytes(dst, 0, 16);
        }
        r
    }
}

/// FreePropVariantArray(count, PROPVARIANT*).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn FreePropVariantArray(n: u32, pv: *mut u8) -> u32 {
    if pv.is_null() {
        return E_INVALIDARG;
    }
    for i in 0..n as usize {
        unsafe { PropVariantClear(pv.add(i * 16)) };
    }
    S_OK
}
