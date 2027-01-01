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
pub fn lookup(slot: &AtomicUsize, module: &[u8], name: &[u8]) -> usize {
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

/// Call a function that returns an NTSTATUS itself.
macro_rules! nt {
    ($module:literal, $name:literal, ($($a:ident: $t:ty),*)) => {{
        static SLOT: AtomicUsize = AtomicUsize::new(0);
        let f = lookup(&SLOT, concat!($module, "\0").as_bytes(), concat!($name, "\0").as_bytes());
        if f == 0 {
            STATUS_PROCEDURE_NOT_FOUND
        } else {
            let f: unsafe extern "stdcall" fn($($t),*) -> u32 = unsafe { core::mem::transmute(f) };
            unsafe { f($($a),*) }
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
    if let Some(s) = crate::ntreg::close(h) {
        return s;
    }
    crate::ntobj::closed(h);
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
        0x102 => 258,          // STATUS_TIMEOUT: WAIT_TIMEOUT
        0x8000_0006 => 18,     // NO_MORE_FILES
        0xC000_0003 => 87,     // INVALID_INFO_CLASS
        0xC000_0004 => 24,     // INFO_LENGTH_MISMATCH: ERROR_BAD_LENGTH
        0xC000_0010 => 1,      // INVALID_DEVICE_REQUEST
        0xC000_0018 => 487,    // CONFLICTING_ADDRESSES: ERROR_INVALID_ADDRESS
        0xC000_0024 => 6,      // OBJECT_TYPE_MISMATCH
        0xC000_0056 => 5,      // DELETE_PENDING
        0xC000_007F => 112,    // DISK_FULL
        0xC000_00B0 => 233,    // PIPE_DISCONNECTED: ERROR_PIPE_NOT_CONNECTED
        0xC000_00B1 => 232,    // PIPE_CLOSING: ERROR_NO_DATA
        0xC000_00BA => 5,      // FILE_IS_A_DIRECTORY
        0xC000_00D4 => 17,     // NOT_SAME_DEVICE
        0xC000_0101 => 145,    // DIRECTORY_NOT_EMPTY
        0xC000_0103 => 267,    // NOT_A_DIRECTORY
        0xC000_0120 => 995,    // CANCELLED: ERROR_OPERATION_ABORTED
        0xC000_0121 => 5,      // CANNOT_DELETE
        0xC000_0275 => 4390,   // NOT_A_REPARSE_POINT
        0x8000_001A => 259,    // NO_MORE_ENTRIES: ERROR_NO_MORE_ITEMS
        0xC000_0001 => 31,     // UNSUCCESSFUL: ERROR_GEN_FAILURE
        0xC000_0002 => 1,      // NOT_IMPLEMENTED: ERROR_INVALID_FUNCTION
        0xC000_0005 => 998,    // ACCESS_VIOLATION: ERROR_NOACCESS
        0xC000_0008 => 6,      // INVALID_HANDLE
        0xC000_000D => 87,     // INVALID_PARAMETER
        0xC000_000F => 2,      // NO_SUCH_FILE
        0xC000_0011 => 38,     // END_OF_FILE: ERROR_HANDLE_EOF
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
        0xC000_00AC => 231,    // PIPE_NOT_AVAILABLE: ERROR_PIPE_BUSY
        0xC000_009A => 1450,   // INSUFFICIENT_RESOURCES: ERROR_NO_SYSTEM_RESOURCES
        0xC000_00BB => 50,     // NOT_SUPPORTED
        0xC000_014B => 109,    // PIPE_BROKEN: ERROR_BROKEN_PIPE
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

/// A transfer of a pipe for overlapped I/O: its status (STATUS_PENDING
/// while it has not ended; `event` is told). None: another file.
fn overlapped(h: u32, what: u32, event: u32, iosb: *mut usize, buf: usize, n: u32) -> Option<u32> {
    let r = nt!("W32KERN", "Rs2W32NtTransfer", (h: u32, what: u32, event: u32, iosb: *mut usize, buf: usize, n: u32));
    (r != u32::MAX).then_some(r)
}

/// NtReadFile, without a procedure call: at the end of a file no bytes and
/// STATUS_END_OF_FILE.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtReadFile(h: u32, event: u32, _apc: usize, _cx: usize, iosb: *mut usize, buf: usize, n: u32, offset: *const u64, _key: usize) -> u32 {
    if let Some(r) = overlapped(h, 1, event, iosb, buf, n) {
        return r;
    }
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
    if event != 0 {
        unsafe { SetEvent(event) };
    }
    unsafe { transfer(r, got, iosb) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtWriteFile(h: u32, event: u32, _apc: usize, _cx: usize, iosb: *mut usize, buf: usize, n: u32, offset: *const u64, _key: usize) -> u32 {
    if let Some(r) = overlapped(h, 2, event, iosb, buf, n) {
        return r;
    }
    let mut put = 0u32;
    // FILE_WRITE_TO_END_OF_FILE and FILE_USE_FILE_POINTER_POSITION.
    let special = if offset.is_null() { 0 } else { unsafe { offset.read_unaligned() } };
    if special == u64::MAX {
        unsafe { SetFilePointerEx(h, 0, core::ptr::null_mut(), 2) };
    }
    let offset = if special >= u64::MAX - 1 { core::ptr::null() } else { offset };
    let mut ov = unsafe { place(offset) };
    let (p, o) = (&raw mut put as usize, if offset.is_null() { 0 } else { ov.as_mut_ptr() as usize });
    let r = adv!("W32KERN", "WriteFile", (h: u32, buf: usize, n: u32, p: usize, o: usize));
    if event != 0 {
        unsafe { SetEvent(event) };
    }
    unsafe { transfer(r, put, iosb) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlDllShutdownInProgress() -> u8 {
    0
}

const STATUS_INVALID_PARAMETER: u32 = 0xc000_000d;
const STATUS_OBJECT_NAME_NOT_FOUND: u32 = 0xc000_0034;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.CreateFileW"]
    fn CreateFileW(name: *const u16, access: u32, share: u32, sa: usize, disposition: u32, flags: u32, template: u32) -> usize;
    #[link_name = "W32KERN.CreateNamedPipeW"]
    fn CreateNamedPipeW(name: *const u16, open: u32, mode: u32, max: u32, outsize: u32, insize: u32, timeout: u32, sa: usize) -> usize;
    #[link_name = "W32KERN.GetFinalPathNameByHandleW"]
    fn GetFinalPathNameByHandleW(h: u32, buf: *mut u16, n: u32, flags: u32) -> u32;
    #[link_name = "W32KERN.GetFileType"]
    fn GetFileType(h: u32) -> u32;
    #[link_name = "W32KERN.GetCurrentProcessId"]
    fn GetCurrentProcessId() -> u32;
    #[link_name = "W32KERN.GetLastError"]
    fn GetLastError() -> u32;
    #[link_name = "W32KERN.SetEvent"]
    fn SetEvent(h: u32) -> i32;
    #[link_name = "W32KERN.SetFilePointerEx"]
    fn SetFilePointerEx(h: u32, to: i64, at: *mut i64, how: u32) -> i32;
    #[link_name = "W32KERN.GetVolumeInformationW"]
    fn GetVolumeInformationW(root: *const u16, name: *mut u16, nsize: u32, serial: *mut u32, maxlen: *mut u32, flags: *mut u32, fsname: *mut u16, fssize: u32) -> i32;
    #[link_name = "W32KERN.GetDiskFreeSpaceExW"]
    fn GetDiskFreeSpaceExW(root: *const u16, avail: *mut u64, total: *mut u64, free: *mut u64) -> i32;
    #[link_name = "W32KERN.GetFileAttributesExW"]
    fn GetFileAttributesExW(name: *const u16, level: u32, info: *mut u32) -> i32;
    #[link_name = "W32KERN.DeleteFileW"]
    fn DeleteFileW(name: *const u16) -> i32;
    #[link_name = "W32KERN.CreateDirectoryW"]
    fn CreateDirectoryW(name: *const u16, sa: usize) -> i32;
    #[link_name = "W32KERN.RemoveDirectoryW"]
    fn RemoveDirectoryW(name: *const u16) -> i32;
    #[link_name = "W32KERN.PeekNamedPipe"]
    fn PeekNamedPipe(h: u32, buf: usize, n: u32, read: *mut u32, avail: *mut u32, left: *mut u32) -> i32;
    #[link_name = "W32KERN.ConnectNamedPipe"]
    fn ConnectNamedPipe(h: u32, ov: usize) -> i32;
    #[link_name = "W32KERN.DisconnectNamedPipe"]
    fn DisconnectNamedPipe(h: u32) -> i32;
    #[link_name = "W32KERN.WaitNamedPipeW"]
    fn WaitNamedPipeW(name: *const u16, ms: u32) -> i32;
}

/// NT's name of a file as KERNEL32's, with a NUL: without `\??\`; for
/// `\??\UNC\`, and for pipes, the usual names; `\Device\Null`.
pub fn dos_name(n: alloc::vec::Vec<u16>) -> alloc::vec::Vec<u16> {
    let after = |p: &str| (n.len() >= p.len() && p.bytes().zip(&n).all(|(a, &b)| b < 128 && a.eq_ignore_ascii_case(&(b as u8)))).then(|| &n[p.len()..]);
    let with = |p: &str, rest: &[u16]| p.encode_utf16().chain(rest.iter().copied()).collect();
    if let Some(r) = after("\\??\\UNC\\") {
        return with("\\\\", r);
    }
    for p in ["\\??\\pipe\\", "\\Device\\NamedPipe\\"] {
        if let Some(r) = after(p) {
            return with("\\\\.\\pipe\\", r);
        }
    }
    if after("\\Device\\Null").is_some_and(|r| r == [0]) {
        return with("NUL", &[0]);
    }
    match after("\\??\\") {
        Some(r) => r.to_vec(),
        None => n,
    }
}

/// The path in an OBJECT_ATTRIBUTES, as KERNEL32 takes it, with a NUL.
unsafe fn dos_path(attrs: *const usize) -> Result<alloc::vec::Vec<u16>, u32> {
    let (root, name) = unsafe { (attrs.add(1).read() as u32, attrs.add(2).read() as *const crate::rtl::Counted) };
    if name.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let n = unsafe { (*name).wide() };
    if root == 0 {
        return Ok(dos_name(n));
    }
    let Some(mut dir) = path_of(root) else { return Err(STATUS_INVALID_HANDLE) };
    if n.len() > 1 {
        dir.pop();
        if dir.last() != Some(&(b'\\' as u16)) {
            dir.push(b'\\' as u16);
        }
        dir.extend_from_slice(&n);
    }
    Ok(dir)
}

/// NtQueryAttributesFile: FILE_BASIC_INFORMATION.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtQueryAttributesFile(attrs: *const usize, out: *mut u32) -> u32 {
    let p = match unsafe { dos_path(attrs) } {
        Ok(p) => p,
        Err(e) => return e,
    };
    let mut b = [0u32; 9];
    if unsafe { GetFileAttributesExW(p.as_ptr(), 0, b.as_mut_ptr()) } == 0 {
        return status_of(unsafe { GetLastError() });
    }
    // Attributes, created, read, written; changed is as written.
    for (i, x) in [b[1], b[2], b[3], b[4], b[5], b[6], b[5], b[6], b[0], 0].into_iter().enumerate() {
        unsafe { out.add(i).write_unaligned(x) };
    }
    STATUS_SUCCESS
}

/// NtDeleteFile: a file or an empty directory.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtDeleteFile(attrs: *const usize) -> u32 {
    match unsafe { dos_path(attrs) } {
        Ok(p) if unsafe { DeleteFileW(p.as_ptr()) != 0 || RemoveDirectoryW(p.as_ptr()) != 0 } => STATUS_SUCCESS,
        Ok(_) => status_of(unsafe { GetLastError() }),
        Err(e) => e,
    }
}

/// NtCreateFile of the socket driver (`\Device\Afd...`, for
/// IOCTL_AFD_POLL) and of files by their DOS names (`\??\C:\...`) or by
/// their names in an open directory.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtCreateFile(h: *mut usize, access: u32, attrs: *const usize, iosb: *mut usize, _size: usize, fattr: u32, share: u32, disposition: u32, options: u32, _ea: usize, _ealen: u32) -> u32 {
    // OBJECT_ATTRIBUTES: length, root, name, attributes.
    if h.is_null() || attrs.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let (root, name, flags) = unsafe { (attrs.add(1).read() as u32, attrs.add(2).read() as *const crate::rtl::Counted, attrs.add(3).read() as u32) };
    if name.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut n = unsafe { (*name).wide() };
    let is = |n: &[u16], p: &str| n.len() >= p.len() && p.bytes().zip(n).all(|(a, &b)| b < 128 && a.eq_ignore_ascii_case(&(b as u8)));
    let mut root = root;
    if root != 0 && crate::ntobj::is_directory(root) {
        // The pipes' file system.
        match unsafe { crate::ntobj::attributes(attrs) } {
            Ok((_, Some(p))) => n = p,
            _ => return STATUS_INVALID_HANDLE,
        }
        n.push(0);
        root = 0;
    }
    if root != 0 {
        // No name: the other end of a pipe NtCreateNamedPipeFile made.
        if n.len() == 1 {
            match pipe_of(root) {
                Some(id) if unsafe { GetFileType(root) } == 3 => n = pipe_name(id),
                // Any other: the file or directory itself once more.
                _ => match path_of(root) {
                    Some(p) => n = p,
                    None => return STATUS_INVALID_HANDLE,
                },
            }
        } else {
            let Some(mut dir) = path_of(root) else { return STATUS_INVALID_HANDLE };
            dir.pop();
            if dir.last() != Some(&(b'\\' as u16)) {
                dir.push(b'\\' as u16);
            }
            dir.extend_from_slice(&n);
            n = dir;
        }
    }
    // OBJ_INHERIT
    let sa = [3 * core::mem::size_of::<usize>(), 0, 1];
    let sa = if flags & 2 != 0 { sa.as_ptr() as usize } else { 0 };
    if root == 0 && is(&n, "\\Device\\NamedPipe\\") && n.len() == 19 {
        n.truncate(17);
        let r = crate::ntobj::directory_at(n);
        return match r {
            Some(r) => unsafe {
                *h = r;
                if !iosb.is_null() {
                    *iosb = 0;
                    *iosb.add(1) = 1;
                }
                STATUS_SUCCESS
            },
            None => STATUS_UNSUCCESSFUL,
        };
    }
    let mut what = 1usize;
    let r = if root == 0 && is(&n, "\\Device\\Afd") {
        // A handle of its own that a completion port takes: NUL's.
        let nul = [b'N' as u16, b'U' as u16, b'L' as u16, 0];
        unsafe { CreateFileW(nul.as_ptr(), 0xc000_0000, 3, sa, 3, 0, 0) }
    } else if root != 0 || is(&n, "\\??\\") || is(&n, "\\Device\\Null\0") || is(&n, "\\Device\\NamedPipe\\") {
        if root == 0 {
            n = dos_name(n);
        }
        // FILE_SUPERSEDE, OPEN, CREATE, OPEN_IF, OVERWRITE, OVERWRITE_IF.
        let how = [2, 3, 1, 4, 5, 2].get(disposition as usize).copied().unwrap_or(3);
        let dir = if options & 0x40 == 0 { 0x0200_0000 } else { 0 };
        let gone = if options & 0x1000 != 0 { 0x0400_0000 } else { 0 };
        // Neither FILE_SYNCHRONOUS_IO_ALERT nor _NONALERT (for pipes).
        let ovl = if options & 0x30 == 0 { 0x4000_0000 } else { 0 };
        let attr = (fattr & 0x27) | dir | gone | ovl;
        // FILE_DIRECTORY_FILE: made when it is not there.
        let mut how = how;
        if options & 1 != 0 {
            if matches!(disposition, 2 | 3) {
                if unsafe { CreateDirectoryW(n.as_ptr(), 0) } != 0 {
                    what = 2;
                } else if disposition == 2 || !matches!(unsafe { GetLastError() }, 80 | 183 | 5) {
                    return status_of(unsafe { GetLastError() });
                }
            }
            how = 3;
        }
        let there = if options & 0x41 != 0 || matches!(disposition, 0 | 3 | 5) {
            let mut b = [0u32; 9];
            (unsafe { GetFileAttributesExW(n.as_ptr(), 0, b.as_mut_ptr()) } != 0).then_some(b[0])
        } else {
            None
        };
        match there {
            Some(a) if options & 0x40 != 0 && a & 0x10 != 0 => return 0xc000_00ba, // STATUS_FILE_IS_A_DIRECTORY
            Some(a) if options & 1 != 0 && a & 0x10 == 0 => return 0xc000_0103, // STATUS_NOT_A_DIRECTORY
            _ => {}
        }
        // FILE_SUPERSEDED 0, OPENED 1, CREATED 2, OVERWRITTEN 3.
        if options & 1 == 0 {
            what = match disposition {
                2 => 2,
                0 if there.is_some() => 0,
                0 | 3 | 5 if there.is_none() => 2,
                4 | 5 => 3,
                _ => 1,
            };
        }
        // DELETE alone, attributes alone: no access to the data.
        unsafe { CreateFileW(n.as_ptr(), access, share, sa, how, attr, 0) }
    } else {
        return STATUS_OBJECT_NAME_NOT_FOUND;
    };
    if r == usize::MAX || r == u32::MAX as usize {
        return status_of(unsafe { GetLastError() });
    }
    unsafe {
        *h = r;
        if !iosb.is_null() {
            *iosb = 0;
            *iosb.add(1) = what;
        }
    }
    STATUS_SUCCESS
}

/// The path of an open file, with a NUL.
fn path_of(h: u32) -> Option<alloc::vec::Vec<u16>> {
    let mut p = alloc::vec![0u16; 1024];
    let len = unsafe { GetFinalPathNameByHandleW(h, p.as_mut_ptr(), 1024, 0) } as usize;
    if len == 0 || len >= p.len() {
        return None;
    }
    p.truncate(len);
    p.push(0);
    Some(p)
}

/// The NTSTATUS for a Win32 error of opening a file.
pub fn status_of(e: u32) -> u32 {
    match e {
        2 => STATUS_OBJECT_NAME_NOT_FOUND,
        3 => 0xc000_003a,
        5 => 0xc000_0022,
        6 => STATUS_INVALID_HANDLE,
        32 | 33 => 0xc000_0043,
        80 | 183 => 0xc000_0035,
        87 => STATUS_INVALID_PARAMETER,
        123 => 0xc000_0033,
        109 => 0xc000_014b, // STATUS_PIPE_BROKEN
        112 => 0xc000_007f, // STATUS_DISK_FULL
        121 => 0xc000_00b5, // STATUS_IO_TIMEOUT
        122 => 0xc000_0023,
        145 => 0xc000_0101, // STATUS_DIRECTORY_NOT_EMPTY
        230 | 232 => 0xc000_00b0, // STATUS_PIPE_DISCONNECTED
        231 => 0xc000_00ac, // STATUS_PIPE_NOT_AVAILABLE
        535 => 0xc000_00b2, // STATUS_PIPE_CONNECTED
        536 => 0xc000_00b3, // STATUS_PIPE_LISTENING
        _ => STATUS_UNSUCCESSFUL,
    }
}

// Pipes without a name: rs2's have one, made of the process and a number.

static PIPES: crate::Lock = crate::Lock::new();
/// The latest such pipes: their server's handle and their number.
static mut ENDS: [(u32, u32); 64] = [(0, 0); 64];

fn pipe_of(h: u32) -> Option<u32> {
    let _g = PIPES.lock();
    unsafe { (*(&raw const ENDS)).iter().filter(|e| e.0 == h).map(|e| e.1).max() }
}

/// `\\.\pipe\rs2nt.PID.ID`, with a NUL.
fn pipe_name(id: u32) -> alloc::vec::Vec<u16> {
    alloc::format!("\\\\.\\pipe\\rs2nt.{:x}.{id:x}\0", unsafe { GetCurrentProcessId() }).encode_utf16().collect()
}

/// NtCreateNamedPipeFile: a pipe without a name (its root is
/// `\Device\NamedPipe\`), one instance, or one with a name there.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtCreateNamedPipeFile(h: *mut usize, access: u32, attrs: *const usize, iosb: *mut usize, _share: u32, _disposition: u32, options: u32, ty: u32, mode: u32, nowait: u32, max: u32, insize: u32, outsize: u32, timeout: *const i64) -> u32 {
    if h.is_null() || attrs.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let (name, flags) = unsafe { (attrs.add(2).read() as *const crate::rtl::Counted, attrs.add(3).read() as u32) };
    let named = !name.is_null() && unsafe { (*name).wide() }.len() > 1;
    static NEXT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let n = if named {
        match unsafe { crate::ntobj::attributes(attrs) } {
            Ok((_, Some(mut p))) => {
                p.push(0);
                dos_name(p)
            }
            _ => return STATUS_INVALID_HANDLE,
        }
    } else {
        pipe_name(id)
    };
    // GENERIC_READ or FILE_READ_DATA: inbound; writing: outbound.
    let mut open = (access & 0x8000_0001 != 0) as u32 | ((access & 0x4000_0002 != 0) as u32) << 1;
    // Neither FILE_SYNCHRONOUS_IO_ALERT nor _NONALERT: overlapped.
    if options & 0x30 == 0 {
        open |= 0x4000_0000;
    }
    let pm = (ty & 1) << 2 | (mode & 1) << 1 | nowait & 1;
    let ms = if timeout.is_null() { 50 } else { (-unsafe { timeout.read_unaligned() }).clamp(0, 0x7fff_ffff_0000) / 10_000 } as u32;
    let sa = [3 * core::mem::size_of::<usize>(), 0, 1];
    let sa = if flags & 2 != 0 { sa.as_ptr() as usize } else { 0 };
    let r = unsafe { CreateNamedPipeW(n.as_ptr(), open, pm, max.min(255), outsize, insize, ms, sa) };
    if r == usize::MAX || r == u32::MAX as usize {
        return status_of(unsafe { GetLastError() });
    }
    if !named {
        let _g = PIPES.lock();
        unsafe { (*(&raw mut ENDS))[id as usize % 64] = (r as u32, id) };
    }
    unsafe {
        *h = r;
        if !iosb.is_null() {
            *iosb = 0;
            *iosb.add(1) = 2; // FILE_CREATED
        }
    }
    STATUS_SUCCESS
}

/// What FileFsVolume- (1), Size- (3), Attribute- (5), FullSize- (7) and
/// SectorSizeInformation (11) say of the volume a file is on.
unsafe fn volume(h: u32, class: u32) -> Result<alloc::vec::Vec<u8>, u32> {
    let mut v = alloc::vec::Vec::new();
    let mut put = |x: &[u8]| v.extend_from_slice(x);
    if class == 11 {
        for x in [512u32, 4096, 4096, 4096, 3, 0, 0] {
            put(&x.to_le_bytes());
        }
        return Ok(v);
    }
    let mut root = path_of(h).ok_or(STATUS_INVALID_HANDLE)?;
    root.truncate(2);
    root.extend([b'\\' as u16, 0]);
    if class == 3 || class == 7 {
        let (mut avail, mut total, mut free) = (0u64, 0u64, 0u64);
        if unsafe { GetDiskFreeSpaceExW(root.as_ptr(), &mut avail, &mut total, &mut free) } == 0 {
            return Err(status_of(unsafe { GetLastError() }));
        }
        put(&(total / 4096).to_le_bytes());
        put(&(avail / 4096).to_le_bytes());
        if class == 7 {
            put(&(free / 4096).to_le_bytes());
        }
        put(&8u32.to_le_bytes());
        put(&512u32.to_le_bytes());
        return Ok(v);
    }
    let (mut name, mut fs) = ([0u16; 64], [0u16; 64]);
    let (mut serial, mut longest, mut flags) = (0u32, 0u32, 0u32);
    if unsafe { GetVolumeInformationW(root.as_ptr(), name.as_mut_ptr(), 64, &mut serial, &mut longest, &mut flags, fs.as_mut_ptr(), 64) } == 0 {
        return Err(status_of(unsafe { GetLastError() }));
    }
    let text = |s: &[u16]| s.iter().take_while(|&&c| c != 0).flat_map(|c| c.to_le_bytes()).collect::<alloc::vec::Vec<u8>>();
    if class == 1 {
        // Made when, serial number, the label's length, has object ids.
        let n = text(&name);
        put(&[0; 8]);
        put(&serial.to_le_bytes());
        put(&(n.len() as u32).to_le_bytes());
        put(&[0, 0]);
        put(&n);
    } else {
        let n = text(&fs);
        put(&flags.to_le_bytes());
        put(&longest.to_le_bytes());
        put(&(n.len() as u32).to_le_bytes());
        put(&n);
    }
    Ok(v)
}

/// NtFsControlFile: a named pipe's peek, listen, disconnect and wait. A
/// file has no reparse point; the others are not known.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtFsControlFile(h: u32, event: u32, _apc: usize, _cx: usize, iosb: *mut usize, code: u32, inb: usize, inlen: u32, out: usize, outlen: u32) -> u32 {
    let mut n = 0;
    let r = match code {
        // FSCTL_PIPE_PEEK: state (connected), bytes there, messages, the
        // message's length; then the bytes.
        0x0011_400c if outlen >= 16 => {
            let (mut got, mut avail, mut left) = (0, 0, 0);
            if unsafe { PeekNamedPipe(h, if outlen > 16 { out + 16 } else { 0 }, outlen - 16, &mut got, &mut avail, &mut left) } == 0 {
                status_of(unsafe { GetLastError() })
            } else {
                unsafe { (out as *mut [u32; 4]).write_unaligned([3, avail, 0, 0]) };
                n = 16 + got as usize;
                STATUS_SUCCESS
            }
        }
        // FSCTL_PIPE_LISTEN
        0x0011_0008 => {
            if let Some(r) = overlapped(h, 0, event, iosb, 0, 0) {
                return r;
            }
            match unsafe { ConnectNamedPipe(h, 0) } {
                0 => status_of(unsafe { GetLastError() }),
                _ => STATUS_SUCCESS,
            }
        }
        // FSCTL_PIPE_DISCONNECT
        0x0011_0004 => match unsafe { DisconnectNamedPipe(h) } {
            0 => status_of(unsafe { GetLastError() }),
            _ => STATUS_SUCCESS,
        },
        // FSCTL_PIPE_WAIT: the time (negative, 100 ns), the name's length,
        // whether a time is given, the name.
        0x0011_0018 if inlen >= 14 => {
            let (t, len, given) = unsafe { ((inb as *const i64).read_unaligned(), ((inb + 8) as *const u32).read_unaligned() as usize / 2, *((inb + 12) as *const u8)) };
            let name: alloc::vec::Vec<u16> = "\\\\.\\pipe\\".encode_utf16().chain((0..len).map(|i| unsafe { ((inb + 14) as *const u16).add(i).read_unaligned() })).chain([0]).collect();
            let ms = if given == 0 { 0 } else { ((-t).max(0) / 10_000).clamp(1, 0x7fff_ffff) as u32 };
            match unsafe { WaitNamedPipeW(name.as_ptr(), ms) } {
                0 => status_of(unsafe { GetLastError() }),
                _ => STATUS_SUCCESS,
            }
        }
        0x0009_00a8 => 0xc000_0275, // STATUS_NOT_A_REPARSE_POINT
        _ => 0xc000_0010,           // STATUS_INVALID_DEVICE_REQUEST
    };
    if event != 0 {
        unsafe { SetEvent(event) };
    }
    unsafe { crate::ntfile::done(iosb, r, n) }
}

/// NtQueryVolumeInformationFile: FileFsDeviceInformation (4), the kind of
/// device a handle is for, and what [`volume`] says.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtQueryVolumeInformationFile(h: u32, iosb: *mut usize, buf: *mut u32, len: u32, class: u32) -> u32 {
    if matches!(class, 1 | 3 | 5 | 7 | 11) {
        let v = match unsafe { volume(h, class) } {
            Ok(v) => v,
            Err(e) => return unsafe { crate::ntfile::done(iosb, e, 0) },
        };
        let n = v.len().min(len as usize);
        unsafe { core::ptr::copy_nonoverlapping(v.as_ptr(), buf.cast(), n) };
        return unsafe { crate::ntfile::done(iosb, if n < v.len() { 0x8000_0005 } else { 0 }, n) };
    }
    if class != 4 {
        return 0xc000_0003; // STATUS_INVALID_INFO_CLASS
    }
    if buf.is_null() || len < 8 {
        return 0xc000_0004; // STATUS_INFO_LENGTH_MISMATCH
    }
    // FILE_DEVICE_DISK, _CONSOLE, _NAMED_PIPE.
    let ty = match unsafe { GetFileType(h) } {
        1 => 7,
        2 => 0x50,
        3 => 0x11,
        _ => return STATUS_INVALID_HANDLE,
    };
    unsafe {
        *buf = ty;
        *buf.add(1) = 0;
        if !iosb.is_null() {
            *iosb = 0;
            *iosb.add(1) = 8;
        }
    }
    STATUS_SUCCESS
}

/// NtDeviceIoControlFile: IOCTL_AFD_POLL.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtDeviceIoControlFile(h: u32, event: u32, _apc: usize, cx: usize, iosb: usize, code: u32, inb: usize, inlen: u32, out: usize, _outlen: u32) -> u32 {
    if code != 0x0001_2024 {
        return 0xc000_0010; // STATUS_INVALID_DEVICE_REQUEST
    }
    let r = nt!("W32SOCK", "Rs2W32AfdPoll", (h: u32, cx: usize, iosb: usize, inb: usize, inlen: u32, out: usize));
    if event != 0 && r != 0x103 {
        unsafe { SetEvent(event) };
    }
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtCancelIoFileEx(h: u32, which: usize, iosb: *mut usize) -> u32 {
    let r = nt!("W32SOCK", "Rs2W32AfdCancel", (h: u32, which: usize));
    if !iosb.is_null() {
        unsafe {
            *iosb.cast::<u32>() = r;
            *iosb.add(1) = 0;
        }
    }
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtCancelIoFile(h: u32, iosb: *mut usize) -> u32 {
    unsafe { NtCancelIoFileEx(h, 0, iosb) }
}

// Keyed events: a release waits until somebody waits with its key.

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtCreateKeyedEvent(h: *mut usize, _access: u32, _attrs: usize, _flags: u32) -> u32 {
    adv!("W32ADV", "OpenProcessToken", (_access: u32, _flags: u32, h: *mut usize))
}

fn keyed(key: usize, timeout: *const i64, release: u32) -> u32 {
    // In 100 ns, negative: from now on.
    let ms = if timeout.is_null() { u32::MAX } else { ((-unsafe { *timeout }).max(0).min(0x7fff_ffff_ffff) as u64).div_ceil(10_000).min(0xffff_fffe) as u32 };
    nt!("W32KERN", "Rs2W32Keyed", (key: usize, ms: u32, release: u32))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn NtWaitForKeyedEvent(_h: u32, key: usize, _alertable: u32, timeout: *const i64) -> u32 {
    keyed(key, timeout, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn NtReleaseKeyedEvent(_h: u32, key: usize, _alertable: u32, timeout: *const i64) -> u32 {
    keyed(key, timeout, 1)
}
