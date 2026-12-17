//! Activation contexts. rs2 binds the DLLs programs' manifests ask for by
//! their names alone, so a context says nothing: it can be made, activated
//! and deactivated, and looking something up in one finds nothing.

use crate::{fail, FALSE, TRUE};

/// ERROR_SXS_KEY_NOT_FOUND
const KEY_NOT_FOUND: u32 = 14007;
const CONTEXT: u32 = 0x4143_5458; // "ACTX"
const COOKIE: u32 = 0x1000_0001;

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateActCtxW(_ctx: u32) -> u32 {
    CONTEXT
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateActCtxA(_ctx: u32) -> u32 {
    CONTEXT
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
pub unsafe extern "stdcall" fn ActivateActCtx(_h: u32, cookie: *mut u32) -> i32 {
    unsafe { *cookie = COOKIE };
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeactivateActCtx(_flags: u32, _cookie: u32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetCurrentActCtx(h: *mut u32) -> i32 {
    unsafe { *h = 0 };
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FindActCtxSectionStringW(_flags: u32, _ext: u32, _section: u32, _name: *const u16, _data: u32) -> i32 {
    fail(KEY_NOT_FOUND, FALSE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FindActCtxSectionStringA(_flags: u32, _ext: u32, _section: u32, _name: *const u8, _data: u32) -> i32 {
    fail(KEY_NOT_FOUND, FALSE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FindActCtxSectionGuid(_flags: u32, _ext: u32, _section: u32, _guid: u32, _data: u32) -> i32 {
    fail(KEY_NOT_FOUND, FALSE)
}

/// QueryActCtxW: only the basic information (class 1: the context and its
/// flags).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn QueryActCtxW(_flags: u32, h: u32, _sub: u32, class: u32, buf: *mut u32, n: u32, written: *mut u32) -> i32 {
    if class != 1 {
        return fail(KEY_NOT_FOUND, FALSE);
    }
    if !written.is_null() {
        unsafe { *written = 8 };
    }
    if n < 8 || buf.is_null() {
        return fail(crate::err::INSUFFICIENT_BUFFER, FALSE);
    }
    unsafe {
        *buf = h;
        *buf.add(1) = 0;
    }
    TRUE
}
