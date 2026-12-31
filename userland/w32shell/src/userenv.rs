//! USERENV: where the users' profiles are, and a user's environment. rs2
//! has one user, whose profile is `pidl::profile()`; Go's os/user asks for
//! it (IntelliJ IDEA's jetbrainsd ended without an answer).

use alloc::vec::Vec;

use crate::{pidl, put_a, put_w, SetLastError};

unsafe extern "stdcall" {
    #[link_name = "W32KERN.LocalAlloc"]
    fn LocalAlloc(flags: u32, n: usize) -> *mut u8;
    #[link_name = "W32KERN.LocalFree"]
    fn LocalFree(p: usize) -> usize;
    #[link_name = "W32KERN.GetEnvironmentStringsW"]
    fn GetEnvironmentStringsW() -> *const u16;
    #[link_name = "W32KERN.ExpandEnvironmentStringsA"]
    fn ExpandEnvironmentStringsA(src: *const u8, dst: *mut u8, n: u32) -> u32;
    #[link_name = "W32KERN.ExpandEnvironmentStringsW"]
    fn ExpandEnvironmentStringsW(src: *const u16, dst: *mut u16, n: u32) -> u32;
}

const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_INSUFFICIENT_BUFFER: u32 = 122;

fn fail(e: u32) -> i32 {
    unsafe { SetLastError(e) };
    0
}

/// A path for a caller whose `n` is the room in characters, and becomes
/// what the path needs with its 0.
unsafe fn give(len: usize, n: *mut u32, put: impl FnOnce(usize) -> bool, null: bool) -> i32 {
    if n.is_null() {
        return fail(ERROR_INVALID_PARAMETER);
    }
    let room = unsafe { *n } as usize;
    unsafe { *n = len as u32 + 1 };
    if null || room <= len || !put(room) {
        return fail(ERROR_INSUFFICIENT_BUFFER);
    }
    1
}

unsafe fn give_a(p: &[u8], buf: *mut u8, n: *mut u32) -> i32 {
    unsafe { give(p.len(), n, |room| put_a(p, buf, room), buf.is_null()) }
}

unsafe fn give_w(p: &[u8], buf: *mut u16, n: *mut u32) -> i32 {
    unsafe { give(crate::to_wide(p).len(), n, |room| put_w(p, buf, room), buf.is_null()) }
}

/// The folder the profiles are in; a profile that has none is there itself.
fn profiles() -> Vec<u8> {
    let p = pidl::profile();
    let n = p.iter().rposition(|&c| c == b'\\').filter(|&i| i > 2).unwrap_or(p.len());
    p[..n].to_vec()
}

/// The folder all users share, as ALLUSERSPROFILE has it.
fn all_users() -> Vec<u8> {
    pidl::env(b"ALLUSERSPROFILE").unwrap_or_else(pidl::profile)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetUserProfileDirectoryA(_token: u32, buf: *mut u8, n: *mut u32) -> i32 {
    unsafe { give_a(&pidl::profile(), buf, n) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetUserProfileDirectoryW(_token: u32, buf: *mut u16, n: *mut u32) -> i32 {
    unsafe { give_w(&pidl::profile(), buf, n) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetProfilesDirectoryA(buf: *mut u8, n: *mut u32) -> i32 {
    unsafe { give_a(&profiles(), buf, n) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetProfilesDirectoryW(buf: *mut u16, n: *mut u32) -> i32 {
    unsafe { give_w(&profiles(), buf, n) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetAllUsersProfileDirectoryA(buf: *mut u8, n: *mut u32) -> i32 {
    unsafe { give_a(&all_users(), buf, n) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetAllUsersProfileDirectoryW(buf: *mut u16, n: *mut u32) -> i32 {
    unsafe { give_w(&all_users(), buf, n) }
}

/// Its kind: 0, a local one (not PT_TEMPORARY, PT_ROAMING).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetProfileType(flags: *mut u32) -> i32 {
    if flags.is_null() {
        return fail(ERROR_INVALID_PARAMETER);
    }
    unsafe { *flags = 0 };
    1
}

/// The environment of the user: this process's own, in Unicode.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateEnvironmentBlock(out: *mut usize, _token: u32, _inherit: i32) -> i32 {
    if out.is_null() {
        return fail(ERROR_INVALID_PARAMETER);
    }
    unsafe {
        let p = GetEnvironmentStringsW();
        let mut n = 0;
        while *p.add(n) != 0 || *p.add(n + 1) != 0 {
            n += 1;
        }
        let b = LocalAlloc(0, (n + 2) * 2);
        if b.is_null() {
            return fail(8);
        }
        core::ptr::copy_nonoverlapping(p as *const u8, b, (n + 2) * 2);
        *out = b as usize;
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DestroyEnvironmentBlock(p: usize) -> i32 {
    unsafe { LocalFree(p) };
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ExpandEnvironmentStringsForUserA(_token: u32, src: *const u8, dst: *mut u8, n: u32) -> i32 {
    let need = unsafe { ExpandEnvironmentStringsA(src, dst, n) };
    if need != 0 && need <= n { 1 } else { fail(ERROR_INSUFFICIENT_BUFFER) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ExpandEnvironmentStringsForUserW(_token: u32, src: *const u16, dst: *mut u16, n: u32) -> i32 {
    let need = unsafe { ExpandEnvironmentStringsW(src, dst, n) };
    if need != 0 && need <= n { 1 } else { fail(ERROR_INSUFFICIENT_BUFFER) }
}
