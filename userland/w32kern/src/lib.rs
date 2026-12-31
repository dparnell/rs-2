//! W32KERN.DLL: KERNEL32 of rs2's Win32 layer (docs/WIN32.md). Windows
//! programs' imports of KERNEL32 come here (the kernel's PE loader maps
//! the name); every call is a Windows `stdcall` function on rs2's OS/2
//! API.
//!
//! - handles.rs: the handle table (files, events, mutexes, semaphores,
//!   threads, processes, searches);
//! - file.rs: files, directories and paths;
//! - mem.rs: VirtualAlloc and the heaps;
//! - sync.rs: threads, waits, events, mutexes, semaphores, critical
//!   sections, TLS slots, the Interlocked calls;
//! - process.rs: the command line, the environment, processes, modules;
//! - text.rs: code pages and strings;
//! - time.rs: times and clocks;
//! - datefmt.rs: dates and times as text (GetDateFormat, GetTimeFormat)
//!   and the calendar's information;
//! - console.rs: the console on VIO and KBD;
//! - res.rs: resources of PE modules;
//! - atom.rs: atoms (PM's atom tables);
//! - misc.rs: versions, system information, errors, the rest.
//!
//! Text is the process's OS/2 code page (GetACP says which); W calls
//! convert to and from UTF-16 with it.

#![no_std]
#![no_main]
#![allow(non_snake_case)]
#![allow(clippy::missing_safety_doc)]
#![allow(dead_code)]

extern crate alloc;
extern crate os2;

use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

mod actctx;
mod atom;
mod comm;
mod console;
mod cptab;
mod datefmt;
mod debug;
mod dup;
mod extra;
mod facade;
mod fiber;
mod file;
mod fonts;
mod handles;
mod ipc;
mod lz;
mod mapping;
mod mem;
mod dirwatch;
mod notify;
mod misc;
mod pool;
mod process;
mod pseudocon;
mod profile;
mod res;
mod shared;
mod shortname;
mod sync;
mod text;
mod time;
mod toolhelp;
mod version;
mod vista;
mod win8;
mod win10;
mod waitaddr;
#[cfg(target_arch = "x86")]
mod thunks;
#[path = "../../w32ntdll/src/pe.rs"]
mod pe;
mod xstate;
mod overlapped;

#[cfg(target_arch = "x86_64")]
include!(concat!(env!("OUT_DIR"), "/w64.rs"));

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.start")]
pub extern "C" fn _start(_hmod: u32, flag: u32) -> u32 {
    if flag == 0 {
        os2::heap::HOOK.store(busy as fn(i32) as usize, Ordering::Relaxed);
        process::init();
        handles::init();
        handles::inherited(&process::given_handles());
        console::init();
        process::parameters();
    }
    1
}

// ---- W32NTDLL ----

unsafe extern "C" {
    #[link_name = "W32NTDLL.Rs2W32ThreadAttach"]
    pub fn Rs2W32ThreadAttach();
    #[link_name = "W32NTDLL.Rs2W32ThreadDetach"]
    pub fn Rs2W32ThreadDetach();
    #[link_name = "W32NTDLL.Rs2W32ProcessDetach"]
    pub fn Rs2W32ProcessDetach();
    #[link_name = "W32NTDLL.Rs2W32InitModules"]
    pub fn Rs2W32InitModules() -> u32;
    #[link_name = "W32NTDLL.Rs2W32SetUnhandledFilter"]
    pub fn Rs2W32SetUnhandledFilter(f: usize) -> usize;
    #[link_name = "W32NTDLL.Rs2W32QueryUnhandledFilter"]
    pub fn Rs2W32QueryUnhandledFilter() -> usize;
    #[link_name = "W32NTDLL.Rs2W32HmteOfBase"]
    pub fn Rs2W32HmteOfBase(base: u32) -> u32;
    #[link_name = "W32NTDLL.Rs2W32BaseOfHmte"]
    pub fn Rs2W32BaseOfHmte(hmte: u32) -> u32;
    #[link_name = "RS2API.433"]
    pub fn Rs2W32Modules(buf: *mut u32, max: u32) -> u32;
    #[link_name = "RS2API.434"]
    pub fn Rs2W32AllocAt(addr: u32, size: u32, flags: u32) -> u32;
    /// Op 11: the handle of the module named at `value` if this process
    /// uses it, else 0.
    #[link_name = "RS2API.421"]
    pub fn Rs2Win16Selector(op: u32, sel: u32, value: u32) -> u32;
    #[link_name = "RS2API.4"]
    pub fn Rs2DebugTrace(psz: *const u8) -> u32;
}

// ---- The TEB and errors ----

#[cfg(target_arch = "x86")]
mod teb_at {
    pub const TEB_LAST_ERROR: usize = 0x34;
    pub const TEB_TID: usize = 0x24;
    pub const TEB_PID: usize = 0x20;
    pub const TEB_PEB: usize = 0x30;
    pub const TEB_TLS_SLOTS: usize = 0xe10;
}
#[cfg(target_arch = "x86_64")]
mod teb_at {
    pub const TEB_LAST_ERROR: usize = 0x68;
    pub const TEB_TID: usize = 0x48;
    pub const TEB_PID: usize = 0x40;
    pub const TEB_PEB: usize = 0x60;
    pub const TEB_TLS_SLOTS: usize = 0x1480;
}
pub use teb_at::*;

/// rs2's own (in GdiTebBatch, which nothing here has): how many of
/// W32KERN's and W32NTDLL's locks the thread holds or waits for.
pub const TEB_BUSY: usize = 0x1e4;

/// Count a lock entered (1) or left (-1): SuspendThread lets a thread get
/// out of them all first.
#[inline]
pub fn busy(n: i32) {
    teb_set(TEB_BUSY, teb_get(TEB_BUSY).wrapping_add(n as u32));
}

#[inline]
pub fn teb() -> *mut u8 {
    let t: usize;
    #[cfg(target_arch = "x86")]
    unsafe {
        core::arch::asm!("mov {}, fs:[0x18]", out(reg) t, options(nostack, readonly, preserves_flags))
    };
    #[cfg(target_arch = "x86_64")]
    unsafe {
        core::arch::asm!("mov {}, gs:[0x30]", out(reg) t, options(nostack, readonly, preserves_flags))
    };
    t as *mut u8
}

/// The TEB of thread `tid`: the kernel's process area has them after the
/// PEB, a page each, for x86-64 two.
pub fn teb_of(tid: u32) -> usize {
    let peb = teb_ptr(TEB_PEB);
    if cfg!(target_arch = "x86") { peb + tid as usize * 0x1000 } else { peb + (2 * tid as usize - 1) * 0x1000 }
}

/// A pointer in the TEB.
pub fn teb_ptr(off: usize) -> usize {
    unsafe { (teb().add(off) as *const usize).read_volatile() }
}

pub fn teb_set_ptr(off: usize, v: usize) {
    unsafe { (teb().add(off) as *mut usize).write_volatile(v) }
}

/// A HANDLE to return: 64 bits, of which 32 count, sign-extended
/// (INVALID_HANDLE_VALUE is -1).
pub const fn handle(h: u32) -> usize {
    h as i32 as isize as usize
}

pub fn teb_get(off: usize) -> u32 {
    unsafe { (teb().add(off) as *const u32).read_volatile() }
}

pub fn teb_set(off: usize, v: u32) {
    unsafe { (teb().add(off) as *mut u32).write_volatile(v) }
}

pub fn set_error(e: u32) {
    teb_set(TEB_LAST_ERROR, e);
}

pub fn last_error() -> u32 {
    teb_get(TEB_LAST_ERROR)
}

/// Set the last error and return `v`.
///
/// W32FAIL=1 in the environment: every failure on the serial log, with
/// its error and the place in this DLL's source that failed (most are
/// expected, such as GetFileAttributes of a file that is not there, so
/// look for the ones near a program's trouble).
#[track_caller]
pub fn fail<T>(e: u32, v: T) -> T {
    set_error(e);
    if fail_trace() {
        let l = core::panic::Location::caller();
        let s = alloc::format!("w32fail: error {e} at {}:{}", l.file(), l.line()).into_bytes();
        trace(&s);
    }
    v
}

fn fail_trace() -> bool {
    static ON: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(2);
    let v = ON.load(core::sync::atomic::Ordering::Relaxed);
    if v != 2 {
        return v == 1;
    }
    // (Not GetEnvironmentVariableA: it can fail, and its failure comes back here.)
    let mut p: *const u8 = core::ptr::null();
    let on = unsafe { os2::DosScanEnv(b"W32FAIL\0".as_ptr(), &mut p) } == 0 && !p.is_null() && unsafe { *p } != b'0';
    ON.store(on as u8, core::sync::atomic::Ordering::Relaxed);
    on
}

/// An OS/2 error as Windows reports it (most numbers are the same).
pub fn win_error(rc: u32) -> u32 {
    match rc {
        // ERROR_INVALID_EXE_SIGNATURE, ERROR_BAD_EXE_FORMAT
        191 | 193 => 193,
        // ERROR_MOD_NOT_FOUND
        126 => 126,
        // ERROR_FILENAME_EXCED_RANGE
        206 => 206,
        // ERROR_NO_MORE_FILES
        18 => 18,
        r => r,
    }
}

pub const TRUE: i32 = 1;
pub const FALSE: i32 = 0;

pub mod err {
    pub const HANDLE_EOF: u32 = 38;
    pub const SUCCESS: u32 = 0;
    pub const FILE_NOT_FOUND: u32 = 2;
    pub const PATH_NOT_FOUND: u32 = 3;
    pub const ACCESS_DENIED: u32 = 5;
    pub const INVALID_HANDLE: u32 = 6;
    pub const NOT_ENOUGH_MEMORY: u32 = 8;
    pub const NOT_LOCKED: u32 = 158;
    pub const INVALID_DATA: u32 = 13;
    pub const NOACCESS: u32 = 998;
    pub const OUTOFMEMORY: u32 = 14;
    pub const NO_MORE_FILES: u32 = 18;
    pub const NOT_SUPPORTED: u32 = 50;
    pub const FILE_EXISTS: u32 = 80;
    pub const INVALID_PARAMETER: u32 = 87;
    pub const GEN_FAILURE: u32 = 31;
    pub const CALL_NOT_IMPLEMENTED: u32 = 120;
    pub const INSUFFICIENT_BUFFER: u32 = 122;
    pub const INVALID_NAME: u32 = 123;
    pub const INVALID_FLAGS: u32 = 1004;
    pub const MOD_NOT_FOUND: u32 = 126;
    pub const PROC_NOT_FOUND: u32 = 127;
    pub const NEGATIVE_SEEK: u32 = 131;
    pub const ALREADY_EXISTS: u32 = 183;
    pub const ENVVAR_NOT_FOUND: u32 = 203;
    pub const MORE_DATA: u32 = 234;
    pub const NO_MORE_ITEMS: u32 = 259;
    pub const NOT_OWNER: u32 = 288;
    pub const MR_MID_NOT_FOUND: u32 = 317;
    pub const TOO_MANY_POSTS: u32 = 298;
    pub const INVALID_ADDRESS: u32 = 487;
    pub const RESOURCE_DATA_NOT_FOUND: u32 = 1812;
    pub const RESOURCE_TYPE_NOT_FOUND: u32 = 1813;
    pub const RESOURCE_NAME_NOT_FOUND: u32 = 1814;
}

// ---- Strings ----

/// The bytes of a NUL-terminated string (without the NUL).
pub unsafe fn cstr<'a>(p: *const u8) -> &'a [u8] {
    if p.is_null() {
        return &[];
    }
    let mut n = 0;
    while unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    unsafe { core::slice::from_raw_parts(p, n) }
}

/// The code units of a NUL-terminated UTF-16 string.
pub unsafe fn wstr<'a>(p: *const u16) -> &'a [u16] {
    if p.is_null() {
        return &[];
    }
    let mut n = 0;
    while unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    unsafe { core::slice::from_raw_parts(p, n) }
}

/// A NUL-terminated copy.
pub fn z(b: &[u8]) -> Vec<u8> {
    let mut v = Vec::with_capacity(b.len() + 1);
    v.extend_from_slice(b);
    v.push(0);
    v
}

/// Copy `s` and a NUL into a buffer of `size` bytes, Windows' way for
/// calls returning a length: the length copied (without the NUL), or the
/// size needed (with the NUL) if it does not fit.
pub unsafe fn put_str(s: &[u8], buf: *mut u8, size: u32) -> u32 {
    if buf.is_null() || (size as usize) < s.len() + 1 {
        return s.len() as u32 + 1;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(s.as_ptr(), buf, s.len());
        *buf.add(s.len()) = 0;
    }
    s.len() as u32
}

/// As [`put_str`] for UTF-16 (sizes in characters).
pub unsafe fn put_wstr(s: &[u16], buf: *mut u16, size: u32) -> u32 {
    if buf.is_null() || (size as usize) < s.len() + 1 {
        return s.len() as u32 + 1;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(s.as_ptr(), buf, s.len());
        *buf.add(s.len()) = 0;
    }
    s.len() as u32
}

// ---- A lock ----

pub struct Lock(AtomicBool);

impl Lock {
    pub fn addr(&self) -> usize {
        self.0.as_ptr() as usize
    }

    pub const fn new() -> Lock {
        Lock(AtomicBool::new(false))
    }

    pub fn lock(&self) -> LockGuard<'_> {
        let mut spins = 0;
        busy(1);
        while self.0.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            spins += 1;
            if spins > 64 {
                // (DosSleep(0) gives way only to threads of at least this
                // one's priority: the owner may be below that.)
                unsafe { os2::DosSleep((spins > 256) as u32) };
            }
            core::hint::spin_loop();
        }
        LockGuard(self)
    }
}

pub struct LockGuard<'a>(&'a Lock);

impl Drop for LockGuard<'_> {
    fn drop(&mut self) {
        (self.0).0.store(false, Ordering::Release);
        busy(-1);
    }
}

/// Process-wide data guarded by a [`Lock`].
pub struct Global<T> {
    lock: Lock,
    v: core::cell::UnsafeCell<T>,
}

unsafe impl<T> Sync for Global<T> {}

impl<T> Global<T> {
    pub const fn new(v: T) -> Self {
        Global { lock: Lock::new(), v: core::cell::UnsafeCell::new(v) }
    }

    /// Where the data is (and is in other processes: dup.rs).
    pub fn addr(&self) -> usize {
        self.v.get() as usize
    }

    pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        let _g = self.lock.lock();
        f(unsafe { &mut *self.v.get() })
    }
}

/// Write a line to the kernel's log (OutputDebugString, traces).
pub fn trace(s: &[u8]) {
    let b = z(s);
    unsafe { Rs2DebugTrace(b.as_ptr()) };
}

/// Call Windows code (cdecl or stdcall) with four arguments.
#[cfg(target_arch = "x86")]
pub fn call(f: usize, a: usize, b: usize, c: usize, d: usize) -> u32 {
    unsafe { rs2_call4(f as u32, a as u32, b as u32, c as u32, d as u32) }
}

#[cfg(target_arch = "x86_64")]
pub fn call(f: usize, a: usize, b: usize, c: usize, d: usize) -> u32 {
    let f: unsafe extern "C" fn(usize, usize, usize, usize) -> usize = unsafe { core::mem::transmute(f) };
    unsafe { f(a, b, c, d) as u32 }
}

#[cfg(target_arch = "x86")]
core::arch::global_asm!(
    ".globl rs2_call4",
    "rs2_call4:",
    "push ebp",
    "mov ebp, esp",
    "push ebx",
    "push esi",
    "push edi",
    // (Rust's own thread functions want 16 bytes, SSE.)
    "and esp, -16",
    "push dword ptr [ebp+24]",
    "push dword ptr [ebp+20]",
    "push dword ptr [ebp+16]",
    "push dword ptr [ebp+12]",
    "call dword ptr [ebp+8]",
    "lea esp, [ebp-12]",
    "pop edi",
    "pop esi",
    "pop ebx",
    "pop ebp",
    "ret",
);

#[cfg(target_arch = "x86")]
unsafe extern "C" {
    fn rs2_call4(f: u32, a: u32, b: u32, c: u32, d: u32) -> u32;
}
