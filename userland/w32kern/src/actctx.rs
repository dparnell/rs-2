//! Activation contexts. rs2 binds the DLLs programs' manifests ask for by
//! their names alone, so a context says nothing: it can be made, activated
//! and deactivated, and looking something up in one finds nothing.

use crate::{fail, FALSE, TRUE};

/// ERROR_SXS_KEY_NOT_FOUND
const KEY_NOT_FOUND: u32 = 14007;
const CONTEXT: u32 = 0x4143_5458; // "ACTX"
const COOKIE: u32 = 0x1000_0001;

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateActCtxW(_ctx: usize) -> usize {
    crate::handle(CONTEXT)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateActCtxA(_ctx: usize) -> usize {
    crate::handle(CONTEXT)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AddRefActCtx(_h: u32) {}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ReleaseActCtx(_h: u32) {}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ZombifyActCtx(_h: u32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ActivateActCtx(_h: u32, cookie: *mut usize) -> i32 {
    unsafe { *cookie = COOKIE as usize };
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeactivateActCtx(_flags: u32, _cookie: usize) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetCurrentActCtx(h: *mut usize) -> i32 {
    unsafe { *h = 0 };
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FindActCtxSectionStringW(_flags: u32, _ext: usize, _section: u32, _name: *const u16, _data: usize) -> i32 {
    fail(KEY_NOT_FOUND, FALSE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FindActCtxSectionStringA(_flags: u32, _ext: usize, _section: u32, _name: *const u8, _data: usize) -> i32 {
    fail(KEY_NOT_FOUND, FALSE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FindActCtxSectionGuid(_flags: u32, _ext: usize, _section: u32, _guid: usize, _data: usize) -> i32 {
    fail(KEY_NOT_FOUND, FALSE)
}

/// QueryActCtxW: only the basic information (class 1: the context and its
/// flags).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn QueryActCtxW(_flags: u32, h: u32, _sub: usize, class: u32, buf: *mut usize, n: usize, written: *mut usize) -> i32 {
    if class != 1 {
        return fail(KEY_NOT_FOUND, FALSE);
    }
    if !written.is_null() {
        unsafe { *written = 2 * size_of::<usize>() };
    }
    if n < 2 * size_of::<usize>() || buf.is_null() {
        return fail(crate::err::INSUFFICIENT_BUFFER, FALSE);
    }
    unsafe {
        *buf = crate::handle(h);
        *buf.add(1) = 0;
    }
    TRUE
}
