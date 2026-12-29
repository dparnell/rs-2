//! NTDLL's security descriptor, ACL and token calls (Rtl*, Nt*), as
//! MSTask.dll (IE 5's Task Scheduler) imports them: W32ADV's ADVAPI32
//! calls, looked up when first used (W32NTDLL is loaded before W32ADV),
//! with NTSTATUS for BOOL. RtlNtStatusToDosError maps the common codes.

use core::sync::atomic::{AtomicUsize, Ordering};

const STATUS_SUCCESS: u32 = 0;
const STATUS_UNSUCCESSFUL: u32 = 0xC000_0001;
const STATUS_INVALID_HANDLE: u32 = 0xC000_0008;
const STATUS_NO_TOKEN: u32 = 0xC000_007C;
const STATUS_PROCEDURE_NOT_FOUND: u32 = 0xC000_007A;
/// W32ADV's one token.
const TOKEN: u32 = 0x7ead_0001;

/// The address of `module`.`name` (zero-terminated), kept in `slot`.
fn lookup(slot: &AtomicUsize, module: &[u8], name: &[u8]) -> usize {
    let p = slot.load(Ordering::Relaxed);
    if p != 0 {
        return p;
    }
    let mut h = 0u32;
    let mut fail = [0u8; 16];
    let mut p = 0usize;
    unsafe {
        if crate::DosLoadModule(fail.as_mut_ptr(), 16, module.as_ptr(), &mut h) != 0 || crate::DosQueryProcAddr(h, 0, name.as_ptr(), &mut p) != 0 {
            return 0;
        }
    }
    slot.store(p, Ordering::Relaxed);
    p
}

macro_rules! adv {
    ($module:literal, $name:literal, ($($a:ident: $t:ty),*)) => {{
        static SLOT: AtomicUsize = AtomicUsize::new(0);
        let f = lookup(&SLOT, concat!($module, "\0").as_bytes(), concat!($name, "\0").as_bytes());
        if f == 0 {
            STATUS_PROCEDURE_NOT_FOUND
        } else {
            let f: unsafe extern "stdcall" fn($($t),*) -> i32 = unsafe { core::mem::transmute(f) };
            if unsafe { f($($a),*) } != 0 { STATUS_SUCCESS } else { STATUS_UNSUCCESSFUL }
        }
    }};
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlCreateSecurityDescriptor(sd: usize, rev: u32) -> u32 {
    adv!("W32ADV", "InitializeSecurityDescriptor", (sd: usize, rev: u32))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlCreateAcl(acl: usize, len: u32, rev: u32) -> u32 {
    adv!("W32ADV", "InitializeAcl", (acl: usize, len: u32, rev: u32))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlAddAccessAllowedAce(acl: usize, rev: u32, mask: u32, sid: usize) -> u32 {
    adv!("W32ADV", "AddAccessAllowedAce", (acl: usize, rev: u32, mask: u32, sid: usize))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlSetDaclSecurityDescriptor(sd: usize, present: u32, acl: usize, defaulted: u32) -> u32 {
    let (present, defaulted) = (present & 0xff, defaulted & 0xff);
    adv!("W32ADV", "SetSecurityDescriptorDacl", (sd: usize, present: u32, acl: usize, defaulted: u32))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlSetOwnerSecurityDescriptor(sd: usize, sid: usize, defaulted: u32) -> u32 {
    let defaulted = defaulted & 0xff;
    adv!("W32ADV", "SetSecurityDescriptorOwner", (sd: usize, sid: usize, defaulted: u32))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlSetGroupSecurityDescriptor(sd: usize, sid: usize, defaulted: u32) -> u32 {
    let defaulted = defaulted & 0xff;
    adv!("W32ADV", "SetSecurityDescriptorGroup", (sd: usize, sid: usize, defaulted: u32))
}

/// RtlLengthSid: 8 bytes and 4 per subauthority.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlLengthSid(sid: *const u8) -> u32 {
    if sid.is_null() { 0 } else { 8 + 4 * unsafe { *sid.add(1) } as u32 }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn NtOpenProcessToken(process: u32, access: u32, h: usize) -> u32 {
    adv!("W32ADV", "OpenProcessToken", (process: u32, access: u32, h: usize))
}

/// A thread has no token of its own.
#[unsafe(no_mangle)]
pub extern "stdcall" fn NtOpenThreadToken(_thread: u32, _access: u32, _self: u32, _h: u32) -> u32 {
    STATUS_NO_TOKEN
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn NtClose(h: u32) -> u32 {
    if h == TOKEN {
        return STATUS_SUCCESS;
    }
    match adv!("W32KERN", "CloseHandle", (h: u32)) {
        STATUS_UNSUCCESSFUL => STATUS_INVALID_HANDLE,
        s => s,
    }
}

/// NtAccessCheck: everything asked for is granted (rs2 has one user, an
/// administrator), generic rights mapped through `mapping`.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtAccessCheck(_sd: u32, _token: u32, desired: u32, mapping: *const u32, _privs: u32, _privs_len: u32, granted: *mut u32, status: *mut u32) -> u32 {
    let mut want = desired;
    if !mapping.is_null() {
        let m = unsafe { core::slice::from_raw_parts(mapping, 4) };
        for (bit, i) in [(0x8000_0000u32, 0), (0x4000_0000, 1), (0x2000_0000, 2), (0x1000_0000, 3)] {
            if want & bit != 0 {
                want = (want & !bit) | m[i];
            }
        }
        // MAXIMUM_ALLOWED: all of the object's rights.
        if want & 0x0200_0000 != 0 {
            want = (want & !0x0200_0000) | m[3];
        }
    }
    unsafe {
        if !granted.is_null() {
            *granted = want;
        }
        if !status.is_null() {
            *status = STATUS_SUCCESS;
        }
    }
    STATUS_SUCCESS
}

/// RtlNtStatusToDosError: the Win32 error for an NTSTATUS.
#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlNtStatusToDosError(s: u32) -> u32 {
    match s {
        0 => 0,
        0x103 => 997,          // STATUS_PENDING: ERROR_IO_PENDING
        0x8000_0005 => 234,    // BUFFER_OVERFLOW: ERROR_MORE_DATA
        0x8000_001A => 259,    // NO_MORE_ENTRIES: ERROR_NO_MORE_ITEMS
        0xC000_0001 => 31,     // UNSUCCESSFUL: ERROR_GEN_FAILURE
        0xC000_0002 => 1,      // NOT_IMPLEMENTED: ERROR_INVALID_FUNCTION
        0xC000_0005 => 998,    // ACCESS_VIOLATION: ERROR_NOACCESS
        0xC000_0008 => 6,      // INVALID_HANDLE
        0xC000_000D => 87,     // INVALID_PARAMETER
        0xC000_000F => 2,      // NO_SUCH_FILE
        0xC000_0017 => 8,      // NO_MEMORY: ERROR_NOT_ENOUGH_MEMORY
        0xC000_0022 => 5,      // ACCESS_DENIED
        0xC000_0023 => 122,    // BUFFER_TOO_SMALL: ERROR_INSUFFICIENT_BUFFER
        0xC000_0033 => 123,    // OBJECT_NAME_INVALID: ERROR_INVALID_NAME
        0xC000_0034 => 2,      // OBJECT_NAME_NOT_FOUND: ERROR_FILE_NOT_FOUND
        0xC000_0035 => 183,    // OBJECT_NAME_COLLISION: ERROR_ALREADY_EXISTS
        0xC000_003A => 3,      // OBJECT_PATH_NOT_FOUND
        0xC000_0043 => 32,     // SHARING_VIOLATION
        0xC000_0061 => 1314,   // PRIVILEGE_NOT_HELD
        0xC000_007A => 127,    // PROCEDURE_NOT_FOUND
        0xC000_007C => 1008,   // NO_TOKEN
        0xC000_009A => 1450,   // INSUFFICIENT_RESOURCES: ERROR_NO_SYSTEM_RESOURCES
        0xC000_00BB => 50,     // NOT_SUPPORTED
        0xC000_0135 => 126,    // DLL_NOT_FOUND: ERROR_MOD_NOT_FOUND
        // HRESULT_FROM_WIN32 and FACILITY_NTWIN32 carry the error.
        s if s & 0xFFFF_0000 == 0x8007_0000 || s & 0xFFFF_0000 == 0xC007_0000 => s & 0xFFFF,
        _ => 317, // ERROR_MR_MID_NOT_FOUND
    }
}

// ---- Files, as Rust's library reads and writes them ----

unsafe fn transfer(ok: u32, n: u32, iosb: *mut usize) -> u32 {
    // (End of file: STATUS_END_OF_FILE; a closed pipe: STATUS_PIPE_BROKEN.)
    unsafe extern "stdcall" {
        #[link_name = "W32KERN.GetLastError"]
        fn GetLastError() -> u32;
    }
    let status = if ok == STATUS_SUCCESS {
        ok
    } else {
        match unsafe { GetLastError() } {
            38 => 0xc000_0011,
            109 | 232 | 233 => 0xc000_014b,
            997 => 0x103,
            5 => 0xc000_0022,
            6 => STATUS_INVALID_HANDLE,
            112 => 0xc000_007f,
            _ => STATUS_UNSUCCESSFUL,
        }
    };
    unsafe {
        *iosb.cast::<u32>() = status;
        *iosb.add(1) = n as usize;
    }
    status
}

/// An OVERLAPPED's place in the file, for calls that give one.
unsafe fn place(offset: *const u64) -> [usize; 4] {
    let mut ov = [0usize; 4];
    if !offset.is_null() {
        // (Offset and OffsetHigh, after Internal and InternalHigh.)
        unsafe { ov.as_mut_ptr().add(2).cast::<u64>().write_unaligned(*offset) };
    }
    ov
}

/// NtReadFile without an event or procedure call: at the end of a file no
/// bytes and STATUS_END_OF_FILE.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtReadFile(h: u32, _event: u32, _apc: usize, _cx: usize, iosb: *mut usize, buf: usize, n: u32, offset: *const u64, _key: usize) -> u32 {
    let mut got = 0u32;
    let mut ov = unsafe { place(offset) };
    let (g, o) = (&raw mut got as usize, if offset.is_null() { 0 } else { ov.as_mut_ptr() as usize });
    let r = adv!("W32KERN", "ReadFile", (h: u32, buf: usize, n: u32, g: usize, o: usize));
    if r == STATUS_SUCCESS && got == 0 && n != 0 {
        unsafe {
            *iosb.cast::<u32>() = 0xc000_0011;
            *iosb.add(1) = 0;
        }
        return 0xc000_0011;
    }
    unsafe { transfer(r, got, iosb) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtWriteFile(h: u32, _event: u32, _apc: usize, _cx: usize, iosb: *mut usize, buf: usize, n: u32, offset: *const u64, _key: usize) -> u32 {
    let mut put = 0u32;
    let mut ov = unsafe { place(offset) };
    let (p, o) = (&raw mut put as usize, if offset.is_null() { 0 } else { ov.as_mut_ptr() as usize });
    let r = adv!("W32KERN", "WriteFile", (h: u32, buf: usize, n: u32, p: usize, o: usize));
    unsafe { transfer(r, put, iosb) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlDllShutdownInProgress() -> u8 {
    0
}
