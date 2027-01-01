//! SECUR32 (the kernel maps it here): the names of the user, and the
//! security support providers' functions. There is one provider, SChannel
//! (schannel.rs); NTLM and Kerberos are not there.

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

/// What no provider here does.
const NO: u32 = 0x8009_0302; // SEC_E_UNSUPPORTED_FUNCTION

#[unsafe(no_mangle)]
pub extern "stdcall" fn QueryCredentialsAttributesA(_cred: usize, _what: u32, _out: usize) -> u32 {
    NO
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn QueryCredentialsAttributesW(_cred: usize, _what: u32, _out: usize) -> u32 {
    NO
}
/// (A server's half.)
#[unsafe(no_mangle)]
pub extern "stdcall" fn AcceptSecurityContext(_cred: usize, _ctx: usize, _input: usize, _req: u32, _rep: u32, _new: usize, _out: usize, _attr: usize, _expiry: usize) -> u32 {
    NO
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn CompleteAuthToken(_ctx: usize, _token: usize) -> u32 {
    NO
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn ImpersonateSecurityContext(_ctx: usize) -> u32 {
    NO
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn RevertSecurityContext(_ctx: usize) -> u32 {
    NO
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn MakeSignature(_ctx: usize, _qop: u32, _message: usize, _seq: u32) -> u32 {
    NO
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn VerifySignature(_ctx: usize, _message: usize, _seq: u32, _qop: usize) -> u32 {
    NO
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn ExportSecurityContext(_ctx: usize, _flags: u32, _packed: usize, _token: usize) -> u32 {
    NO
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn ImportSecurityContextA(_package: usize, _packed: usize, _token: usize, _ctx: usize) -> u32 {
    NO
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn ImportSecurityContextW(_package: usize, _packed: usize, _token: usize, _ctx: usize) -> u32 {
    NO
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn AddCredentialsA(_cred: usize, _who: usize, _package: usize, _uses: u32, _data: usize, _f: usize, _arg: usize, _expiry: usize) -> u32 {
    NO
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn AddCredentialsW(_cred: usize, _who: usize, _package: usize, _uses: u32, _data: usize, _f: usize, _arg: usize, _expiry: usize) -> u32 {
    NO
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn QuerySecurityContextToken(_ctx: usize, _token: usize) -> u32 {
    NO
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetContextAttributesA(_ctx: usize, _what: u32, _d: usize, _n: u32) -> u32 {
    NO
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetContextAttributesW(_ctx: usize, _what: u32, _d: usize, _n: u32) -> u32 {
    NO
}

/// SecurityFunctionTable, version 1.
#[repr(C)]
pub struct Functions(u32, [usize; 27]);

unsafe extern "stdcall" {
    #[link_name = "W32KERN.LoadLibraryA"]
    fn LoadLibraryA(name: *const u8) -> usize;
    #[link_name = "W32KERN.GetProcAddress"]
    fn GetProcAddress(h: usize, name: *const u8) -> usize;
}

/// The functions in the table's order; those that end in * are there for
/// both kinds of text.
const NAMES: [&str; 27] = [
    "EnumerateSecurityPackages*",
    "QueryCredentialsAttributes*",
    "AcquireCredentialsHandle*",
    "FreeCredentialsHandle",
    "",
    "InitializeSecurityContext*",
    "AcceptSecurityContext",
    "CompleteAuthToken",
    "DeleteSecurityContext",
    "ApplyControlToken",
    "QueryContextAttributes*",
    "ImpersonateSecurityContext",
    "RevertSecurityContext",
    "MakeSignature",
    "VerifySignature",
    "FreeContextBuffer",
    "QuerySecurityPackageInfo*",
    "",
    "",
    "ExportSecurityContext",
    "ImportSecurityContext*",
    "AddCredentials*",
    "",
    "QuerySecurityContextToken",
    "EncryptMessage",
    "DecryptMessage",
    "",
];

/// Made on the first call. The addresses are those the DLL exports, not
/// the functions' here: what stands before these sees to the stack Rust
/// wants (thunks.rs, and the 64-bit DLL's stubs).
unsafe fn table(table: *mut Functions, kind: char) -> *const Functions {
    unsafe {
        let h = LoadLibraryA(c"SECUR32.DLL".as_ptr() as *const u8);
        let all = NAMES.map(|n| if n.is_empty() { 0 } else { GetProcAddress(h, alloc::format!("{}\0", n.replace('*', kind.encode_utf8(&mut [0; 4]))).as_ptr()) });
        table.write(Functions(1, all));
        table
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn InitSecurityInterfaceA() -> *const Functions {
    static mut TABLE: Functions = Functions(1, [0; 27]);
    unsafe { table(&raw mut TABLE, 'A') }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn InitSecurityInterfaceW() -> *const Functions {
    static mut TABLE: Functions = Functions(1, [0; 27]);
    unsafe { table(&raw mut TABLE, 'W') }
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
