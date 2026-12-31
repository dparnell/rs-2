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

const STATUS_INVALID_PARAMETER: u32 = 0xc000_000d;
const STATUS_OBJECT_NAME_NOT_FOUND: u32 = 0xc000_0034;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.CreateFileW"]
    fn CreateFileW(name: *const u16, access: u32, share: u32, sa: usize, disposition: u32, flags: u32, template: u32) -> usize;
    #[link_name = "W32KERN.CreateNamedPipeW"]
    fn CreateNamedPipeW(name: *const u16, open: u32, mode: u32, max: u32, outsize: u32, insize: u32, timeout: u32, sa: usize) -> usize;
    #[link_name = "W32KERN.GetFinalPathNameByHandleW"]
    fn GetFinalPathNameByHandleW(h: u32, buf: *mut u16, n: u32, flags: u32) -> u32;
    #[link_name = "W32KERN.SetFileInformationByHandle"]
    fn SetFileInformationByHandle(h: u32, class: u32, buf: *const u8, len: u32) -> i32;
    #[link_name = "W32KERN.SetFilePointerEx"]
    fn SetFilePointerEx(h: u32, to: i64, new: *mut i64, how: u32) -> i32;
    #[link_name = "W32KERN.SetNamedPipeHandleState"]
    fn SetNamedPipeHandleState(h: u32, mode: *const u32, count: *const u32, timeout: *const u32) -> i32;
    #[link_name = "W32KERN.GetFileType"]
    fn GetFileType(h: u32) -> u32;
    #[link_name = "W32KERN.GetCurrentProcessId"]
    fn GetCurrentProcessId() -> u32;
    #[link_name = "W32KERN.GetLastError"]
    fn GetLastError() -> u32;
    #[link_name = "W32KERN.SetEvent"]
    fn SetEvent(h: u32) -> i32;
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
    // The file's place in its string.
    let mut at = 4;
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
        at = 0;
    }
    // OBJ_INHERIT
    let sa = [3 * core::mem::size_of::<usize>(), 0, 1];
    let sa = if flags & 2 != 0 { sa.as_ptr() as usize } else { 0 };
    let r = if root == 0 && (is(&n, "\\Device\\Afd") || is(&n, "\\Device\\NamedPipe\\") && n.len() == 19) {
        // A handle of its own that a completion port takes: NUL's. (The
        // pipes' file system is only a root for NtCreateNamedPipeFile.)
        let nul = [b'N' as u16, b'U' as u16, b'L' as u16, 0];
        unsafe { CreateFileW(nul.as_ptr(), 0xc000_0000, 3, sa, 3, 0, 0) }
    } else if root != 0 || is(&n, "\\??\\") {
        // FILE_SUPERSEDE, OPEN, CREATE, OPEN_IF, OVERWRITE, OVERWRITE_IF.
        let how = [2, 3, 1, 4, 5, 2].get(disposition as usize).copied().unwrap_or(3);
        let dir = if options & 0x40 == 0 { 0x0200_0000 } else { 0 };
        let gone = if options & 0x1000 != 0 { 0x0400_0000 } else { 0 };
        unsafe { CreateFileW(n.as_ptr().add(at), access, share, sa, how, fattr | dir | gone, 0) }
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
            *iosb.add(1) = 1;
        }
    }
    STATUS_SUCCESS
}

/// NtOpenFile: NtCreateFile of a file that is there (Rust's
/// remove_dir_all, by names in an open directory, and its pipes to
/// children).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtOpenFile(h: *mut usize, access: u32, attrs: *const usize, iosb: *mut usize, share: u32, options: u32) -> u32 {
    unsafe { NtCreateFile(h, access, attrs, iosb, 0, 0, share, 1, options, 0, 0) }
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
fn status_of(e: u32) -> u32 {
    match e {
        2 => STATUS_OBJECT_NAME_NOT_FOUND,
        3 => 0xc000_003a,
        5 => 0xc000_0022,
        6 => STATUS_INVALID_HANDLE,
        32 | 33 => 0xc000_0043,
        80 | 183 => 0xc000_0035,
        87 => STATUS_INVALID_PARAMETER,
        123 => 0xc000_0033,
        231 => 0xc000_00ac, // STATUS_PIPE_NOT_AVAILABLE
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

/// NtCreateNamedPipeFile of a pipe without a name (its root is
/// `\Device\NamedPipe\`), one instance, bytes or messages.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtCreateNamedPipeFile(h: *mut usize, access: u32, attrs: *const usize, iosb: *mut usize, _share: u32, _disposition: u32, options: u32, ty: u32, mode: u32, nowait: u32, max: u32, insize: u32, outsize: u32, timeout: *const i64) -> u32 {
    if h.is_null() || attrs.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let (name, flags) = unsafe { (attrs.add(2).read() as *const crate::rtl::Counted, attrs.add(3).read() as u32) };
    if !name.is_null() && unsafe { (*name).wide() }.len() > 1 {
        return 0xc000_00bb; // STATUS_NOT_SUPPORTED
    }
    static NEXT: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(1);
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    let n = pipe_name(id);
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
    {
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

/// NtSetInformationFile: the classes SetFileInformationByHandle has, the
/// position and a pipe's mode.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtSetInformationFile(h: u32, iosb: *mut usize, buf: *const u8, len: u32, class: u32) -> u32 {
    let ok = unsafe {
        match class {
            // FileBasicInformation, FileDispositionInformation,
            // FileAllocationInformation, FileEndOfFileInformation.
            4 => SetFileInformationByHandle(h, 0, buf, len),
            13 => SetFileInformationByHandle(h, 4, buf, len),
            19 => SetFileInformationByHandle(h, 5, buf, len),
            20 => SetFileInformationByHandle(h, 6, buf, len),
            // FileDispositionInformationEx: FILE_DISPOSITION_DELETE is bit 0.
            64 if len >= 4 => {
                let gone = buf.read() & 1;
                SetFileInformationByHandle(h, 4, &gone, 1)
            }
            // FilePositionInformation
            14 if len >= 8 => SetFilePointerEx(h, (buf as *const i64).read_unaligned(), core::ptr::null_mut(), 0),
            // FilePipeInformation: the read mode, the completion mode.
            23 if len >= 8 => {
                let p = buf as *const u32;
                let mode = (p.read_unaligned() & 1) << 1 | p.add(1).read_unaligned() & 1;
                SetNamedPipeHandleState(h, &mode, core::ptr::null(), core::ptr::null())
            }
            _ => return 0xc000_0003, // STATUS_INVALID_INFO_CLASS
        }
    };
    let r = if ok != 0 { STATUS_SUCCESS } else { status_of(unsafe { GetLastError() }) };
    if !iosb.is_null() {
        unsafe {
            *iosb = r as usize;
            *iosb.add(1) = 0;
        }
    }
    r
}

/// NtQueryVolumeInformationFile: FileFsDeviceInformation (4), the kind of
/// device a handle is for.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtQueryVolumeInformationFile(h: u32, iosb: *mut usize, buf: *mut u32, len: u32, class: u32) -> u32 {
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
