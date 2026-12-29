//! BSTRs: a length-prefixed UTF-16 string. The block is the byte length
//! (u32), the characters and a NUL character; a BSTR points at the
//! characters.

use crate::{alloc_zeroed, free, wstr};

/// A new BSTR of `bytes` bytes, a copy of `src` if not null.
pub unsafe fn alloc_bytes(src: *const u8, bytes: u32) -> *mut u16 {
    let Some(size) = bytes.checked_add(6) else { return core::ptr::null_mut() };
    let p = alloc_zeroed(size as usize);
    if p.is_null() {
        return core::ptr::null_mut();
    }
    unsafe {
        (p as *mut u32).write(bytes);
        if !src.is_null() {
            core::ptr::copy(src, p.add(4), bytes as usize);
        }
        p.add(4) as *mut u16
    }
}

/// The byte length of a BSTR (0 for NULL).
pub unsafe fn byte_len(b: *const u16) -> u32 {
    if b.is_null() { 0 } else { unsafe { *(b as *const u32).sub(1) } }
}

/// A BSTR's characters.
pub unsafe fn chars<'a>(b: *const u16) -> &'a [u16] {
    unsafe { core::slice::from_raw_parts(b, byte_len(b) as usize / 2) }
}

/// A new BSTR of the characters `s`.
pub fn from_slice(s: &[u16]) -> *mut u16 {
    unsafe { alloc_bytes(s.as_ptr() as *const u8, s.len() as u32 * 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SysAllocString(s: *const u16) -> *mut u16 {
    if s.is_null() {
        return core::ptr::null_mut();
    }
    from_slice(unsafe { wstr(s) })
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SysAllocStringLen(s: *const u16, n: u32) -> *mut u16 {
    let Some(bytes) = n.checked_mul(2) else { return core::ptr::null_mut() };
    unsafe { alloc_bytes(s as *const u8, bytes) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SysAllocStringByteLen(s: *const u8, n: u32) -> *mut u16 {
    unsafe { alloc_bytes(s, n) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SysFreeString(b: *mut u16) {
    if !b.is_null() {
        free(unsafe { (b as *mut u8).sub(4) });
    }
}

/// Replace `*pb` with a new BSTR of `bytes` bytes copied from `src`
/// (which may point into the old one).
unsafe fn replace(pb: *mut *mut u16, src: *const u8, bytes: u32) -> i32 {
    if pb.is_null() {
        return 0;
    }
    let new = unsafe { alloc_bytes(src, bytes) };
    if new.is_null() {
        return 0;
    }
    unsafe {
        SysFreeString(*pb);
        *pb = new;
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SysReAllocString(pb: *mut *mut u16, s: *const u16) -> i32 {
    let w = unsafe { wstr(s) };
    unsafe { replace(pb, w.as_ptr() as *const u8, w.len() as u32 * 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SysReAllocStringLen(pb: *mut *mut u16, s: *const u16, n: u32) -> i32 {
    let Some(bytes) = n.checked_mul(2) else { return 0 };
    unsafe { replace(pb, s as *const u8, bytes) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SysStringLen(b: *const u16) -> u32 {
    unsafe { byte_len(b) / 2 }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SysStringByteLen(b: *const u16) -> u32 {
    unsafe { byte_len(b) }
}
