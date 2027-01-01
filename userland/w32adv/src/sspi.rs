//! SECUR32 (the kernel maps it here): the names of the user, and the
//! security support providers' table of functions. rs2 has no providers
//! (no SChannel, NTLM or Kerberos): what needs one is told so, which lets a
//! program that only might use them start (curl's library, Git's, asks for
//! the table in any case).

use alloc::vec::Vec;


use crate::{err, fail, to_wide, FALSE, TRUE};

unsafe extern "stdcall" {
    #[link_name = "W32KERN.GetComputerNameA"]
    fn GetComputerNameA(buf: *mut u8, n: *mut u32) -> i32;
}

/// GetUserNameEx(format, buffer, its size in characters): only
/// NameSamCompatible (2), "COMPUTER\user"; the others are a domain's.
fn full_name(format: u32) -> Option<Vec<u8>> {
    if format != 2 {
        return None;
    }
    let mut b = [0u8; 64];
    let mut n = b.len() as u32;
    unsafe { GetComputerNameA(b.as_mut_ptr(), &mut n) };
    let mut v = b.iter().copied().take_while(|&c| c != 0).collect::<Vec<u8>>();
    v.push(b'\\');
    v.extend_from_slice(&crate::security::user_name());
    Some(v)
}

unsafe fn put<T: Copy + Default>(s: &[T], buf: *mut T, size: *mut u32) -> i32 {
    unsafe {
        if buf.is_null() || (*size as usize) <= s.len() {
            *size = s.len() as u32 + 1;
            return fail(234, FALSE); // ERROR_MORE_DATA
        }
        core::ptr::copy_nonoverlapping(s.as_ptr(), buf, s.len());
        buf.add(s.len()).write(T::default());
        *size = s.len() as u32;
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetUserNameExA(format: u32, buf: *mut u8, size: *mut u32) -> i32 {
    if size.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    match full_name(format) {
        Some(n) => unsafe { put(&n, buf, size) },
        None => fail(1332, FALSE), // ERROR_NONE_MAPPED
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetUserNameExW(format: u32, buf: *mut u16, size: *mut u32) -> i32 {
    if size.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    match full_name(format) {
        Some(n) => unsafe { put(&to_wide(&n), buf, size) },
        None => fail(1332, FALSE),
    }
}

const SEC_E_UNSUPPORTED_FUNCTION: u32 = 0x8009_0302;
const SEC_E_SECPKG_NOT_FOUND: u32 = 0x8009_0305;

/// Functions of the table that fail, by their number of arguments (the
/// callee takes them off the stack in 32-bit programs).
macro_rules! none {
    ($($name:ident $code:ident ($($a:ident)*);)*) => {
        $(extern "stdcall" fn $name($(_: none!(@ $a)),*) -> u32 { $code })*
    };
    (@ $a:ident) => { usize };
}
none! {
    none1 SEC_E_UNSUPPORTED_FUNCTION (a);
    none2 SEC_E_UNSUPPORTED_FUNCTION (a b);
    none3 SEC_E_UNSUPPORTED_FUNCTION (a b c);
    none4 SEC_E_UNSUPPORTED_FUNCTION (a b c d);
    none8 SEC_E_UNSUPPORTED_FUNCTION (a b c d e f g h);
    none9 SEC_E_UNSUPPORTED_FUNCTION (a b c d e f g h i);
    none12 SEC_E_UNSUPPORTED_FUNCTION (a b c d e f g h i j k l);
    no_credentials SEC_E_SECPKG_NOT_FOUND (a b c d e f g h i);
    no_package SEC_E_SECPKG_NOT_FOUND (a b);
}

/// EnumerateSecurityPackages: there are none.
unsafe extern "stdcall" fn no_packages(count: *mut u32, list: *mut usize) -> u32 {
    unsafe {
        *count = 0;
        *list = 0;
    }
    0
}

extern "stdcall" fn free_buffer(_p: usize) -> u32 {
    0
}

/// SecurityFunctionTable, version 1.
#[repr(C)]
pub struct Functions(u32, [usize; 27]);

/// Made on the first call (addresses of functions are no constants).
fn table() -> *const Functions {
    static mut TABLE: Functions = Functions(1, [0; 27]);
    let t: [usize; 27] = [
        no_packages as *const () as usize,
        none3 as *const () as usize,          // QueryCredentialsAttributes
        no_credentials as *const () as usize, // AcquireCredentialsHandle
        none1 as *const () as usize,          // FreeCredentialsHandle
        0,
        none12 as *const () as usize, // InitializeSecurityContext
        none9 as *const () as usize,  // AcceptSecurityContext
        none2 as *const () as usize,  // CompleteAuthToken
        none1 as *const () as usize,  // DeleteSecurityContext
        none2 as *const () as usize,  // ApplyControlToken
        none3 as *const () as usize,  // QueryContextAttributes
        none1 as *const () as usize,  // ImpersonateSecurityContext
        none1 as *const () as usize,  // RevertSecurityContext
        none4 as *const () as usize,  // MakeSignature
        none4 as *const () as usize,  // VerifySignature
        free_buffer as *const () as usize,
        no_package as *const () as usize, // QuerySecurityPackageInfo
        0,
        0,
        none4 as *const () as usize, // ExportSecurityContext
        none4 as *const () as usize, // ImportSecurityContext
        none8 as *const () as usize, // AddCredentials
        0,
        none2 as *const () as usize, // QuerySecurityContextToken
        none4 as *const () as usize, // EncryptMessage
        none4 as *const () as usize, // DecryptMessage
        0,
    ];
    unsafe {
        (&raw mut TABLE.1).write(t);
        &raw const TABLE
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn InitSecurityInterfaceA() -> *const Functions {
    table()
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn InitSecurityInterfaceW() -> *const Functions {
    table()
}

// ---- AUTHZ (the kernel maps it here): what Cygwin and MSYS2 ask a file's
// or a terminal's access by. rs2 has one user, who may do everything. ----

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn AuthzInitializeResourceManager(_flags: u32, _check: usize, _groups: usize, _free: usize, _name: *const u16, out: *mut usize) -> i32 {
    unsafe { context(out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn AuthzInitializeContextFromSid(_flags: u32, _sid: *const u8, _manager: usize, _ends: *const u64, _id: u64, _args: usize, out: *mut usize) -> i32 {
    unsafe { context(out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn AuthzInitializeContextFromToken(_flags: u32, _token: u32, _manager: usize, _ends: *const u64, _id: u64, _args: usize, out: *mut usize) -> i32 {
    unsafe { context(out) }
}

unsafe fn context(out: *mut usize) -> i32 {
    if out.is_null() {
        return fail(87, FALSE);
    }
    unsafe { *out = 1 };
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AuthzFreeContext(_cx: usize) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AuthzFreeResourceManager(_manager: usize) -> i32 {
    TRUE
}

/// AUTHZ_ACCESS_REPLY: the results wanted, then arrays of the rights
/// given, of audit results (may be none) and of errors.
#[repr(C)]
pub struct AccessReply {
    n: u32,
    granted: *mut u32,
    audit: *mut u32,
    error: *mut u32,
}

/// AuthzAccessCheck(flags, context, request (the rights wanted first), ...,
/// reply, results to keep).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn AuthzAccessCheck(_flags: u32, _cx: usize, request: *const u32, _audit: usize, _sd: *const u8, _more: usize, _count: u32, reply: *mut AccessReply, results: *mut usize) -> i32 {
    if request.is_null() || reply.is_null() {
        return fail(87, FALSE);
    }
    unsafe {
        let want = *request;
        // MAXIMUM_ALLOWED: all a file or directory has.
        let give = if want & 0x0200_0000 != 0 { want & !0x0200_0000 | 0x001f_01ff } else { want };
        for i in 0..(*reply).n as usize {
            (*reply).granted.add(i).write(give);
            (*reply).error.add(i).write(0);
            if !(*reply).audit.is_null() {
                (*reply).audit.add(i).write(0);
            }
        }
        if !results.is_null() {
            *results = 0;
        }
    }
    TRUE
}
