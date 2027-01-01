//! NTDLL's calls that Zig's library makes itself (IntelliJ's terminal,
//! libghostty-vt): virtual memory, opening files and asking about them,
//! waiting on an address, full paths, comparing counted strings. Each is
//! KERNEL32's, with NTSTATUS for its result.

use crate::rtl::Counted;

const STATUS_SUCCESS: u32 = 0;
const STATUS_TIMEOUT: u32 = 0x102;
const STATUS_INVALID_INFO_CLASS: u32 = 0xc000_0003;
const STATUS_INFO_LENGTH_MISMATCH: u32 = 0xc000_0004;
const STATUS_INVALID_HANDLE: u32 = 0xc000_0008;
const STATUS_INVALID_PARAMETER: u32 = 0xc000_000d;
const STATUS_NO_MEMORY: u32 = 0xc000_0017;
const STATUS_ACCESS_DENIED: u32 = 0xc000_0022;
const STATUS_BUFFER_OVERFLOW: u32 = 0x8000_0005;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.VirtualAllocEx"]
    fn VirtualAllocEx(h: u32, addr: usize, size: usize, ty: u32, prot: u32) -> usize;
    #[link_name = "W32KERN.VirtualFreeEx"]
    fn VirtualFreeEx(h: u32, addr: usize, size: usize, ty: u32) -> i32;
    #[link_name = "W32KERN.GetFileInformationByHandleEx"]
    fn GetFileInformationByHandleEx(h: u32, class: u32, buf: *mut u8, size: u32) -> i32;
    #[link_name = "W32KERN.SetFileInformationByHandle"]
    fn SetFileInformationByHandle(h: u32, class: u32, buf: *const u8, size: u32) -> i32;
    #[link_name = "W32KERN.SetFilePointerEx"]
    fn SetFilePointerEx(h: u32, to: i64, at: *mut i64, how: u32) -> i32;
    #[link_name = "W32KERN.SetNamedPipeHandleState"]
    fn SetNamedPipeHandleState(h: u32, mode: *const u32, count: *const u32, timeout: *const u32) -> i32;
    #[link_name = "W32KERN.GetFullPathNameW"]
    fn GetFullPathNameW(name: *const u16, size: u32, buf: *mut u16, part: *mut *mut u16) -> u32;
    #[link_name = "W32KERN.WaitOnAddress"]
    fn WaitOnAddress(addr: *const u8, compare: *const u8, size: usize, ms: u32) -> i32;
    #[link_name = "W32KERN.WakeByAddressSingle"]
    fn WakeByAddressSingle(addr: *const u8);
    #[link_name = "W32KERN.WakeByAddressAll"]
    fn WakeByAddressAll(addr: *const u8);
    #[link_name = "W32KERN.GetSystemTimeAsFileTime"]
    fn GetSystemTimeAsFileTime(t: *mut i64);
    #[link_name = "W32KERN.GetLastError"]
    fn GetLastError() -> u32;
    #[link_name = "W32KERN.GetFinalPathNameByHandleW"]
    fn GetFinalPathNameByHandleW(h: u32, buf: *mut u16, n: u32, flags: u32) -> u32;
    #[link_name = "W32KERN.DeleteFileW"]
    fn DeleteFileW(name: *const u16) -> i32;
    #[link_name = "W32KERN.MoveFileExW"]
    fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
    #[link_name = "W32KERN.CreateHardLinkW"]
    fn CreateHardLinkW(to: *const u16, from: *const u16, sa: usize) -> i32;
    #[link_name = "W32KERN.GetNamedPipeHandleStateW"]
    fn GetNamedPipeHandleStateW(h: u32, state: *mut u32, cur: *mut u32, max: *mut u32, timeout: *mut u32, user: usize, size: u32) -> i32;
    #[link_name = "W32KERN.GetNamedPipeInfo"]
    fn GetNamedPipeInfo(h: u32, flags: *mut u32, out: *mut u32, inb: *mut u32, max: *mut u32) -> i32;
    #[link_name = "W32KERN.PeekNamedPipe"]
    fn PeekNamedPipe(h: u32, buf: usize, n: u32, read: *mut u32, avail: *mut u32, left: *mut u32) -> i32;
    #[link_name = "W32KERN.Rs2W32PipeRoom"]
    fn Rs2W32PipeRoom(h: u32, room: *mut u32) -> i32;
    #[link_name = "W32KERN.Rs2W32NtOverlapped"]
    fn Rs2W32NtOverlapped(h: u32) -> i32;
}

/// The status for the call that just failed.
pub fn status() -> u32 {
    match unsafe { GetLastError() } {
        5 => STATUS_ACCESS_DENIED,
        6 => STATUS_INVALID_HANDLE,
        8 | 14 => STATUS_NO_MEMORY,
        24 => STATUS_INFO_LENGTH_MISMATCH,
        87 => STATUS_INVALID_PARAMETER,
        234 => STATUS_BUFFER_OVERFLOW,
        487 => 0xc000_0018, // STATUS_CONFLICTING_ADDRESSES
        e => crate::security::status_of(e),
    }
}

/// What is asked for in whole pages: where they begin, and their size.
fn pages(addr: usize, size: usize) -> (usize, usize) {
    let at = addr & !4095;
    (at, (addr + size + 4095 & !4095) - at)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtAllocateVirtualMemory(process: u32, addr: *mut usize, _zero_bits: usize, size: *mut usize, ty: u32, prot: u32) -> u32 {
    let (want, n) = unsafe { (*addr, *size) };
    if n == 0 {
        return STATUS_INVALID_PARAMETER;
    }
    let p = unsafe { VirtualAllocEx(process, want, n, ty, prot) };
    if p == 0 {
        return status();
    }
    unsafe {
        *addr = p;
        *size = pages(if want == 0 { p } else { want }, n).1;
    }
    STATUS_SUCCESS
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtFreeVirtualMemory(process: u32, addr: *mut usize, size: *mut usize, ty: u32) -> u32 {
    let (at, n) = unsafe { (*addr, *size) };
    if unsafe { VirtualFreeEx(process, at, n, ty) } == 0 {
        return status();
    }
    if n != 0 {
        unsafe { (*addr, *size) = pages(at, n) };
    }
    STATUS_SUCCESS
}

/// NtOpenFile: NtCreateFile of what is there (FILE_OPEN).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtOpenFile(h: *mut usize, access: u32, attrs: *const usize, iosb: *mut usize, share: u32, options: u32) -> u32 {
    unsafe { crate::security::NtCreateFile(h, access, attrs, iosb, 0, 0, share, 1, options, 0, 0) }
}

pub unsafe fn done(iosb: *mut usize, status: u32, n: usize) -> u32 {
    if !iosb.is_null() {
        unsafe {
            *iosb.cast::<u32>() = status;
            *iosb.add(1) = n;
        }
    }
    status
}

/// FileBasicInformation, Standard, Internal, Name, Position, All,
/// NetworkOpen and AttributeTag.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtQueryInformationFile(h: u32, iosb: *mut usize, buf: *mut u8, size: u32, class: u32) -> u32 {
    let ex = |k: u32, at: usize, n: u32| match unsafe { GetFileInformationByHandleEx(h, k, buf.add(at), n) } {
        0 => status(),
        _ => STATUS_SUCCESS,
    };
    let need = match class {
        4 => 40,
        5 => 24,
        6 | 14 | 35 => 8,
        // Ea, Access, Mode, Alignment.
        7 | 8 | 16 | 17 => 4,
        9 => 6,
        18 => 104,
        23 => 8,
        24 => 40,
        34 => 56,
        _ => return unsafe { done(iosb, STATUS_INVALID_INFO_CLASS, 0) },
    };
    if size < need {
        return unsafe { done(iosb, STATUS_INFO_LENGTH_MISMATCH, 0) };
    }
    // The file's number: FileIdInfo's, after the volume's.
    let id = |at: usize| {
        let mut b = [0u8; 24];
        match unsafe { GetFileInformationByHandleEx(h, 18, b.as_mut_ptr(), 24) } {
            0 => status(),
            _ => {
                unsafe { core::ptr::copy_nonoverlapping(b.as_ptr().add(8), buf.add(at), 8) };
                STATUS_SUCCESS
            }
        }
    };
    let position = |at: usize| {
        let mut p = 0;
        match unsafe { SetFilePointerEx(h, 0, &mut p, 1) } {
            0 => status(),
            _ => {
                unsafe { buf.add(at).cast::<i64>().write_unaligned(p) };
                STATUS_SUCCESS
            }
        }
    };
    let name = |at: usize| ex(2, at, size - at as u32);
    let long = |at: usize| unsafe { buf.add(at).cast::<u32>().read_unaligned() } as usize;
    let mut n = need as usize;
    let r = match class {
        4 => ex(0, 0, 40),
        5 => ex(1, 0, 24),
        6 => id(0),
        7 | 17 => {
            unsafe { buf.cast::<u32>().write_unaligned(0) };
            STATUS_SUCCESS
        }
        8 => {
            let f = file_access(h);
            unsafe { buf.cast::<u32>().write_unaligned(if f == 0 { 0x001f_01ff } else { f }) };
            STATUS_SUCCESS
        }
        // FILE_SYNCHRONOUS_IO_NONALERT; a pipe for overlapped I/O has none.
        16 => {
            unsafe { buf.cast::<u32>().write_unaligned(if Rs2W32NtOverlapped(h) != 0 { 0 } else { 0x20 }) };
            STATUS_SUCCESS
        }
        23 | 24 => unsafe { pipe(h, class, buf) },
        9 => {
            let r = name(0);
            if r == STATUS_SUCCESS || r == STATUS_BUFFER_OVERFLOW {
                n = (4 + long(0)).min(size as usize);
            }
            r
        }
        14 => position(0),
        18 => {
            // (Then the size of extended attributes, access, position,
            // mode, alignment, name. A directory has no position.)
            unsafe { core::ptr::write_bytes(buf, 0, 104) };
            let r = [ex(0, 0, 40), ex(1, 40, 24), id(64)].into_iter().find(|&r| r != STATUS_SUCCESS);
            position(80);
            r.unwrap_or_else(|| {
                let r = name(96);
                n = (100 + long(96)).min(size as usize);
                r
            })
        }
        34 => {
            // The four times, the space taken, the size, the attributes.
            let mut b = [0u8; 40];
            let mut s = [0u8; 24];
            if unsafe { GetFileInformationByHandleEx(h, 0, b.as_mut_ptr(), 40) == 0 || GetFileInformationByHandleEx(h, 1, s.as_mut_ptr(), 24) == 0 } {
                status()
            } else {
                unsafe {
                    core::ptr::write_bytes(buf, 0, 56);
                    core::ptr::copy_nonoverlapping(b.as_ptr(), buf, 32);
                    core::ptr::copy_nonoverlapping(s.as_ptr(), buf.add(32), 16);
                    core::ptr::copy_nonoverlapping(b.as_ptr().add(32), buf.add(48), 4);
                }
                STATUS_SUCCESS
            }
        }
        _ => ex(9, 0, 8),
    };
    unsafe { done(iosb, r, if r & 0xc000_0000 == 0xc000_0000 { 0 } else { n }) }
}

/// The access a file handle was opened with (0: not known).
fn file_access(h: u32) -> u32 {
    static SLOT: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
    match crate::security::lookup(&SLOT, b"W32KERN\0", b"Rs2W32FileAccess\0") {
        0 => 0,
        f => unsafe { core::mem::transmute::<usize, unsafe extern "stdcall" fn(u32) -> u32>(f)(h) },
    }
}

/// FilePipeInformation (23): the read mode, the completion mode.
/// FilePipeLocalInformation (24): type, access (duplex), the most
/// instances and how many there are, the buffer for coming data and how
/// much is there, the buffer for going data and how much room there is,
/// the state, which end.
unsafe fn pipe(h: u32, class: u32, buf: *mut u8) -> u32 {
    let (mut mode, mut count) = (0u32, 0u32);
    let none = core::ptr::null_mut();
    if unsafe { GetNamedPipeHandleStateW(h, &mut mode, &mut count, none, none, 0, 0) } == 0 {
        return status();
    }
    let out = buf.cast::<u32>();
    if class == 23 {
        unsafe { out.cast::<[u32; 2]>().write_unaligned([mode >> 1 & 1, mode & 1]) };
        return STATUS_SUCCESS;
    }
    let (mut flags, mut going, mut coming, mut max) = (0, 0, 0, 0);
    let (mut got, mut avail, mut left, mut room) = (0, 0, 0, 0);
    unsafe {
        GetNamedPipeInfo(h, &mut flags, &mut going, &mut coming, &mut max);
        // FILE_PIPE_CONNECTED_STATE; CLOSING once the other end has gone.
        let state = if PeekNamedPipe(h, 0, 0, &mut got, &mut avail, &mut left) != 0 {
            3
        } else {
            match GetLastError() {
                109 => 4,
                536 | 230 | 232 | 233 => 2,
                _ => 3,
            }
        };
        Rs2W32PipeRoom(h, &mut room);
        out.cast::<[u32; 10]>().write_unaligned([flags >> 2 & 1, 2, max, count, coming, avail, going, room.min(going), state, flags & 1]);
    }
    STATUS_SUCCESS
}

/// FileBasicInformation, Rename and Link (and Ex), Disposition (and Ex),
/// Position, Allocation, EndOfFile and Pipe.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtSetInformationFile(h: u32, iosb: *mut usize, buf: *const u8, size: u32, class: u32) -> u32 {
    let set = |k: u32, p: *const u8, n: u32| match unsafe { SetFileInformationByHandle(h, k, p, n) } {
        0 => status(),
        _ => STATUS_SUCCESS,
    };
    let need = match class {
        4 => 40,
        10 | 11 | 65 | 72 => 2 * size_of::<usize>() as u32 + 4,
        13 => 1,
        14 | 19 | 20 | 23 => 8,
        64 => 4,
        _ => return unsafe { done(iosb, STATUS_INVALID_INFO_CLASS, 0) },
    };
    if size < need {
        return unsafe { done(iosb, STATUS_INFO_LENGTH_MISMATCH, 0) };
    }
    let r = match class {
        4 => set(0, buf, size),
        10 | 11 | 65 | 72 => unsafe { rename(h, buf, matches!(class, 11 | 72)) },
        13 => set(4, buf, size),
        14 => match unsafe { SetFilePointerEx(h, buf.cast::<i64>().read_unaligned(), core::ptr::null_mut(), 0) } {
            0 => status(),
            _ => STATUS_SUCCESS,
        },
        19 => set(5, buf, size),
        20 => set(6, buf, size),
        // FilePipeInformation: the read mode, the completion mode.
        23 => {
            let p = buf.cast::<u32>();
            let mode = unsafe { (p.read_unaligned() & 1) << 1 | p.add(1).read_unaligned() & 1 };
            match unsafe { SetNamedPipeHandleState(h, &mode, core::ptr::null(), core::ptr::null()) } {
                0 => status(),
                _ => STATUS_SUCCESS,
            }
        }
        // FILE_DISPOSITION_DELETE; the others say how.
        _ => {
            let gone = [unsafe { *buf } & 1];
            set(4, gone.as_ptr(), 1)
        }
    };
    unsafe { done(iosb, r, 0) }
}

/// FILE_RENAME_INFORMATION and FILE_LINK_INFORMATION: replace what is
/// there, the directory the name is in (0: none), the name's length, it.
unsafe fn rename(h: u32, buf: *const u8, link: bool) -> u32 {
    let w = size_of::<usize>();
    let path = |h: u32| {
        let mut p = alloc::vec![0u16; 1024];
        let n = unsafe { GetFinalPathNameByHandleW(h, p.as_mut_ptr(), 1024, 0) } as usize;
        p.truncate(n + 1);
        (n != 0 && n < 1024).then_some(p)
    };
    let Some(from) = path(h) else { return STATUS_INVALID_HANDLE };
    unsafe {
        let replace = *buf & 1;
        let root = buf.add(w).cast::<usize>().read_unaligned() as u32;
        let n = buf.add(2 * w).cast::<u32>().read_unaligned() as usize / 2;
        let name = buf.add(2 * w + 4).cast::<u16>();
        let name: alloc::vec::Vec<u16> = (0..n).map(|i| name.add(i).read_unaligned()).chain([0]).collect();
        // A name alone: in the directory the file is in.
        let mut dir = if root != 0 {
            let Some(mut d) = path(root) else { return STATUS_INVALID_HANDLE };
            d.pop();
            d.push(b'\\' as u16);
            d
        } else if !name.contains(&(b'\\' as u16)) {
            from[..from.iter().rposition(|&c| c == b'\\' as u16).map_or(0, |i| i + 1)].to_vec()
        } else {
            alloc::vec::Vec::new()
        };
        let to = if dir.is_empty() {
            crate::security::dos_name(name)
        } else {
            dir.extend(name);
            dir
        };
        let ok = if link {
            if replace != 0 {
                DeleteFileW(to.as_ptr());
            }
            CreateHardLinkW(to.as_ptr(), from.as_ptr(), 0)
        } else {
            MoveFileExW(from.as_ptr(), to.as_ptr(), replace as u32)
        };
        if ok == 0 { status() } else { STATUS_SUCCESS }
    }
}

/// NtSetEaFile: no extended attributes (NT's are not OS/2's; Git keeps
/// Unix modes in them where WSL would look).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtSetEaFile(_h: u32, iosb: *mut usize, _buf: usize, _size: u32) -> u32 {
    unsafe { done(iosb, 0xc000_004f, 0) } // STATUS_EAS_NOT_SUPPORTED
}

/// RtlWaitOnAddress(address, compare, size, timeout): the time in 100 ns,
/// from now if negative, for ever if there is none.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlWaitOnAddress(addr: *const u8, compare: *const u8, size: usize, timeout: *const i64) -> u32 {
    let ms = if timeout.is_null() {
        u32::MAX
    } else {
        let mut t = unsafe { timeout.read_unaligned() };
        if t > 0 {
            let mut now = 0;
            unsafe { GetSystemTimeAsFileTime(&mut now) };
            t = (now - t).min(0);
        }
        (t.unsigned_abs().div_ceil(10_000)).min(u32::MAX as u64 - 1) as u32
    };
    if unsafe { WaitOnAddress(addr, compare, size, ms) } != 0 { STATUS_SUCCESS } else { STATUS_TIMEOUT }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlWakeAddressSingle(addr: *const u8) {
    unsafe { WakeByAddressSingle(addr) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlWakeAddressAll(addr: *const u8) {
    unsafe { WakeByAddressAll(addr) }
}

/// RtlGetFullPathName_U: GetFullPathName, in bytes.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlGetFullPathName_U(name: *const u16, size: u32, buf: *mut u16, part: *mut *mut u16) -> u32 {
    unsafe { GetFullPathNameW(name, size / 2, buf, part) * 2 }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlEqualUnicodeString(a: *const Counted, b: *const Counted, any_case: u8) -> u8 {
    let (a, b) = unsafe { ((*a).wide(), (*b).wide()) };
    let up = |c: u16| match char::from_u32(c as u32).map(|c| c.to_uppercase()) {
        Some(mut u) if any_case != 0 && u.len() == 1 => u.next().map_or(c, |u| u as u32 as u16),
        _ => c,
    };
    (a.len() == b.len() && a.iter().zip(&b).all(|(&x, &y)| x == y || up(x) == up(y))) as u8
}
