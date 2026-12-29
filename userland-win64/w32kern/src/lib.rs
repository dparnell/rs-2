//! The 64-bit W32KERN.DLL (KERNEL32) of stage 0 (docs/WIN64.md): what the
//! start-up code of a MinGW-w64 program and its C++ library call. Stage 1
//! replaces it with userland/w32kern built for x86-64.
//!
//! What is not here says so in the serial log and fails with
//! ERROR_CALL_NOT_IMPLEMENTED.

#![no_std]
#![allow(non_snake_case, clippy::missing_safety_doc)]

use core::arch::naked_asm;
use core::ffi::{CStr, c_void};
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use w64rt::{dos, last_error, set_last_error, teb};

const NOT_IMPLEMENTED: u32 = 120;
const INVALID_PARAMETER: u32 = 87;

mod nt {
    unsafe extern "system" {
        #[link_name = "W32NTDLL.RaiseException"]
        pub fn RaiseException();
        #[link_name = "W32NTDLL.RtlCaptureContext"]
        pub fn RtlCaptureContext();
        #[link_name = "W32NTDLL.RtlRestoreContext"]
        pub fn RtlRestoreContext();
        #[link_name = "W32NTDLL.RtlLookupFunctionEntry"]
        pub fn RtlLookupFunctionEntry();
        #[link_name = "W32NTDLL.RtlUnwindEx"]
        pub fn RtlUnwindEx();
        #[link_name = "W32NTDLL.RtlUnwind"]
        pub fn RtlUnwind();
        #[link_name = "W32NTDLL.RtlVirtualUnwind"]
        pub fn RtlVirtualUnwind();
        #[link_name = "W32NTDLL.Rs2W64SetFilter"]
        pub fn Rs2W64SetFilter(f: usize) -> usize;
        #[link_name = "W32NTDLL.Rs2W64Exit"]
        pub fn Rs2W64Exit(code: u32) -> !;
    }
}

/// NTDLL's functions of the same name: jumps, so that they see the
/// caller's frame.
macro_rules! forward {
    ($($name:ident)*) => {$(
        #[unsafe(no_mangle)]
        #[unsafe(naked)]
        pub unsafe extern "system" fn $name() {
            naked_asm!("jmp {}", sym nt::$name)
        }
    )*};
}
forward!(RaiseException RtlCaptureContext RtlRestoreContext RtlLookupFunctionEntry RtlUnwindEx RtlUnwind RtlVirtualUnwind);

macro_rules! missing {
    ($($name:ident)*) => {$(
        #[unsafe(no_mangle)]
        pub extern "system" fn $name() -> usize {
            const NAME: &str = concat!("64-bit W32KERN: ", stringify!($name), " is not implemented yet\0");
            w64rt::trace(unsafe { CStr::from_bytes_with_nul_unchecked(NAME.as_bytes()) });
            set_last_error(NOT_IMPLEMENTED);
            0
        }
    )*};
}
missing!(FormatMessageA GetProcessAffinityMask GetThreadContext OpenProcess ResumeThread SetProcessAffinityMask SetThreadContext SetThreadPriority SuspendThread VirtualProtect);

#[unsafe(no_mangle)]
pub extern "system" fn DllMain(_: usize, _: u32, _: usize) -> i32 {
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn ExitProcess(code: u32) -> ! {
    unsafe { nt::Rs2W64Exit(code) }
}

#[unsafe(no_mangle)]
pub extern "system" fn SetUnhandledExceptionFilter(f: usize) -> usize {
    unsafe { nt::Rs2W64SetFilter(f) }
}

#[unsafe(no_mangle)]
pub extern "system" fn GetLastError() -> u32 {
    last_error()
}

#[unsafe(no_mangle)]
pub extern "system" fn SetLastError(e: u32) {
    set_last_error(e)
}

#[unsafe(no_mangle)]
pub extern "system" fn GetCurrentProcess() -> isize {
    -1
}

#[unsafe(no_mangle)]
pub extern "system" fn GetCurrentThread() -> isize {
    -2
}

#[unsafe(no_mangle)]
pub extern "system" fn GetCurrentProcessId() -> u32 {
    teb::read(teb::PID) as u32
}

#[unsafe(no_mangle)]
pub extern "system" fn GetCurrentThreadId() -> u32 {
    teb::read(teb::TID) as u32
}

#[unsafe(no_mangle)]
pub extern "system" fn GetThreadPriority(_: isize) -> i32 {
    0
}

// ---- Events and semaphores: objects of this process's heap (handles are
// their addresses); waits look again every millisecond. ----

const INVALID_HANDLE: u32 = 6;
const TIMEOUT: u32 = 258;
const FAILED: u32 = u32::MAX;

/// What tells an object from something else (a closed one has none).
const MAGIC: u32 = 0x3634_4A4F;

pub struct Object {
    magic: u32,
    refs: u32,
    /// An event: 0 or 1. A semaphore: its count. A thread: 0.
    count: u32,
    max: u32,
    /// A manual-reset event: a wait leaves it set.
    manual: bool,
}

static OBJECTS: w64rt::Lock<()> = w64rt::Lock::new(());

fn create(count: u32, max: u32, manual: bool) -> *mut Object {
    let p = w64rt::alloc(size_of::<Object>()).cast::<Object>();
    if p.is_null() {
        set_last_error(8);
    } else {
        unsafe { p.write(Object { magic: MAGIC, refs: 1, count, max, manual }) };
    }
    p
}

/// `f` with the object of a handle; None (ERROR_INVALID_HANDLE) if it is
/// none.
fn object<R>(h: *mut Object, f: impl FnOnce(&mut Object) -> R) -> Option<R> {
    let at = h as usize;
    let r = OBJECTS.with(|_| {
        if at < 0x1_0000 || at > u32::MAX as usize || at & 15 != 0 || unsafe { (*h).magic } != MAGIC {
            return None;
        }
        Some(f(unsafe { &mut *h }))
    });
    if r.is_none() {
        set_last_error(INVALID_HANDLE);
    }
    r
}

#[unsafe(no_mangle)]
pub extern "system" fn CreateEventA(_security: usize, manual: i32, set: i32, _name: *const u8) -> *mut Object {
    create((set != 0) as u32, 1, manual != 0)
}

#[unsafe(no_mangle)]
pub extern "system" fn CreateSemaphoreA(_security: usize, count: i32, max: i32, _name: *const u8) -> *mut Object {
    if max <= 0 || count < 0 || count > max {
        set_last_error(INVALID_PARAMETER);
        return core::ptr::null_mut();
    }
    create(count as u32, max as u32, false)
}

#[unsafe(no_mangle)]
pub extern "system" fn SetEvent(h: *mut Object) -> i32 {
    object(h, |o| o.count = 1).is_some() as i32
}

#[unsafe(no_mangle)]
pub extern "system" fn ResetEvent(h: *mut Object) -> i32 {
    object(h, |o| o.count = 0).is_some() as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn ReleaseSemaphore(h: *mut Object, n: i32, before: *mut i32) -> i32 {
    let old = object(h, |o| {
        let old = o.count;
        if n <= 0 || n as u32 > o.max - old {
            return None;
        }
        o.count += n as u32;
        Some(old)
    });
    match old {
        Some(Some(old)) => {
            if !before.is_null() {
                unsafe { *before = old as i32 };
            }
            1
        }
        Some(None) => {
            set_last_error(298); // ERROR_TOO_MANY_POSTS
            0
        }
        None => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn CloseHandle(h: *mut Object) -> i32 {
    let last = object(h, |o| {
        o.refs -= 1;
        if o.refs == 0 {
            o.magic = 0;
        }
        o.refs == 0
    });
    if last == Some(true) {
        unsafe { w64rt::free(h.cast()) };
    }
    last.is_some() as i32
}

/// DuplicateHandle within the process: an object's, or the current
/// thread's (which then is only something to close: nothing sets it).
#[unsafe(no_mangle)]
pub unsafe extern "system" fn DuplicateHandle(from: isize, h: *mut Object, to: isize, out: *mut *mut Object, _access: u32, _inherit: i32, options: u32) -> i32 {
    if from != -1 || to != -1 {
        set_last_error(NOT_IMPLEMENTED);
        return 0;
    }
    let copy = if h as isize == GetCurrentThread() {
        create(0, 0, true)
    } else {
        // DUPLICATE_CLOSE_SOURCE: the reference moves to the copy.
        match object(h, |o| o.refs += (options & 1 == 0) as u32) {
            Some(()) => h,
            None => return 0,
        }
    };
    if !out.is_null() {
        unsafe { *out = copy };
    }
    !copy.is_null() as i32
}

/// Take one from an object, if it has one.
fn take(h: *mut Object) -> Option<bool> {
    object(h, |o| {
        let ready = o.count > 0;
        if ready && !o.manual {
            o.count -= 1;
        }
        ready
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn WaitForMultipleObjects(n: u32, handles: *const *mut Object, all: i32, ms: u32) -> u32 {
    if n == 0 || n > 64 {
        set_last_error(INVALID_PARAMETER);
        return FAILED;
    }
    if all != 0 && n > 1 {
        w64rt::trace(c"64-bit W32KERN: waiting for all of several objects is not implemented yet");
        set_last_error(NOT_IMPLEMENTED);
        return FAILED;
    }
    let start = GetTickCount();
    loop {
        for i in 0..n {
            match take(unsafe { *handles.add(i as usize) }) {
                None => return FAILED,
                Some(true) => return i,
                Some(false) => {}
            }
        }
        if ms != u32::MAX && GetTickCount().wrapping_sub(start) >= ms {
            return TIMEOUT;
        }
        unsafe { dos::DosSleep(1) };
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn WaitForSingleObject(h: *mut Object, ms: u32) -> u32 {
    unsafe { WaitForMultipleObjects(1, &h, 0, ms) }
}

#[unsafe(no_mangle)]
pub extern "system" fn Sleep(ms: u32) {
    unsafe { dos::DosSleep(ms) };
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn OutputDebugStringA(s: *const u8) {
    unsafe { dos::Rs2DebugTrace(s) };
}

#[unsafe(no_mangle)]
pub extern "system" fn LocalFree(p: *mut c_void) -> *mut c_void {
    // Nothing here gives out local memory.
    p
}

/// The program's module only (a null name), or none.
#[unsafe(no_mangle)]
pub extern "system" fn GetModuleHandleA(name: *const u8) -> usize {
    if name.is_null() {
        return unsafe { *((teb::read(teb::PEB) + 0x10) as *const usize) };
    }
    set_last_error(126);
    0
}

#[unsafe(no_mangle)]
pub extern "system" fn GetProcAddress(_: usize, _: *const u8) -> usize {
    set_last_error(127);
    0
}

// ---- Time ----

/// Milliseconds since the start (QSV_MS_COUNT).
#[unsafe(no_mangle)]
pub extern "system" fn GetTickCount() -> u32 {
    let mut v = 0;
    unsafe { dos::DosQuerySysInfo(14, 14, &mut v, 4) };
    v
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn QueryPerformanceFrequency(p: *mut u64) -> i32 {
    unsafe { *p = 1000 };
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn QueryPerformanceCounter(p: *mut u64) -> i32 {
    unsafe { *p = GetTickCount() as u64 };
    1
}

/// 100 ns units since 1601 (QSV_TIME_LOW: seconds since 1970).
#[unsafe(no_mangle)]
pub unsafe extern "system" fn GetSystemTimeAsFileTime(p: *mut u64) {
    let mut s = 0;
    unsafe {
        dos::DosQuerySysInfo(20, 20, &mut s, 4);
        *p = (s as u64 + 11_644_473_600) * 10_000_000;
    }
}

// ---- Critical sections ----

#[repr(C)]
pub struct CriticalSection {
    debug: usize,
    lock: AtomicU32,
    recursion: u32,
    owner: AtomicU64,
    semaphore: usize,
    spin: usize,
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn InitializeCriticalSection(c: *mut CriticalSection) {
    unsafe { c.write(CriticalSection { debug: 0, lock: AtomicU32::new(0), recursion: 0, owner: AtomicU64::new(0), semaphore: 0, spin: 0 }) };
}

#[unsafe(no_mangle)]
pub extern "system" fn DeleteCriticalSection(_: *mut CriticalSection) {}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn TryEnterCriticalSection(c: *mut CriticalSection) -> i32 {
    let c = unsafe { &mut *c };
    let me = GetCurrentThreadId() as u64;
    if c.owner.load(Ordering::Relaxed) != me {
        if c.lock.compare_exchange(0, 1, Ordering::Acquire, Ordering::Relaxed).is_err() {
            return 0;
        }
        c.owner.store(me, Ordering::Relaxed);
    }
    c.recursion += 1;
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn EnterCriticalSection(c: *mut CriticalSection) {
    while unsafe { TryEnterCriticalSection(c) } == 0 {
        unsafe { dos::DosSleep(1) };
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "system" fn LeaveCriticalSection(c: *mut CriticalSection) {
    let c = unsafe { &mut *c };
    c.recursion -= 1;
    if c.recursion == 0 {
        c.owner.store(0, Ordering::Relaxed);
        c.lock.store(0, Ordering::Release);
    }
}

// ---- TLS slots: the TEB's 64 ----

static USED: AtomicU64 = AtomicU64::new(0);

#[unsafe(no_mangle)]
pub extern "system" fn TlsAlloc() -> u32 {
    loop {
        let u = USED.load(Ordering::Relaxed);
        let i = u.trailing_ones();
        if i == 64 {
            set_last_error(259);
            return u32::MAX;
        }
        if USED.compare_exchange(u, u | 1 << i, Ordering::Relaxed, Ordering::Relaxed).is_ok() {
            teb::write(teb::TLS_SLOTS + i as usize * 8, 0);
            return i;
        }
    }
}

#[unsafe(no_mangle)]
pub extern "system" fn TlsGetValue(i: u32) -> usize {
    if i >= 64 {
        set_last_error(INVALID_PARAMETER);
        return 0;
    }
    set_last_error(0);
    teb::read(teb::TLS_SLOTS + i as usize * 8)
}

#[unsafe(no_mangle)]
pub extern "system" fn TlsSetValue(i: u32, v: usize) -> i32 {
    if i >= 64 {
        set_last_error(INVALID_PARAMETER);
        return 0;
    }
    teb::write(teb::TLS_SLOTS + i as usize * 8, v);
    1
}

/// VirtualQuery of an image or anything else: committed, readable,
/// writable and executable, as the loader maps images.
#[unsafe(no_mangle)]
pub unsafe extern "system" fn VirtualQuery(p: usize, out: *mut [usize; 6], n: usize) -> usize {
    if n < 48 {
        set_last_error(24);
        return 0;
    }
    const RWX: usize = 0x40;
    const COMMIT_IMAGE: usize = 0x1000;
    let page = p & !0xfff;
    // Base, allocation base, allocation's protection, size, state and
    // protection, type.
    unsafe { *out = [page, page, RWX, 0x1000, COMMIT_IMAGE | RWX << 32, 0x100_0000] };
    48
}
