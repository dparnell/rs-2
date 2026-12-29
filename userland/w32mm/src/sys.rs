//! The system calls, a process-wide lock, threads and strings.

pub use crate::kern::*;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

pub use os2::dos::*;

unsafe extern "C" {
    #[link_name = "RS2API.4"]
    fn Rs2DebugTrace(psz: *const u8) -> u32;
    #[link_name = "DOSCALLS.236"]
    fn DosSetPriority(scope: u32, class: u32, delta: i32, id: u32) -> u32;
    // The kernel's audio streams (kernel/src/api/audio.rs).
    #[link_name = "RS2API.300"]
    pub fn Rs2AudioQuery(devices: *mut u32) -> u32;
    #[link_name = "RS2API.301"]
    pub fn Rs2AudioOpen(rate: u32, channels: u32, bits: u32, h: *mut u32) -> u32;
    #[link_name = "RS2API.302"]
    pub fn Rs2AudioWrite(h: u32, data: *const u8, cb: u32) -> u32;
    #[link_name = "RS2API.303"]
    pub fn Rs2AudioQueryPos(h: u32, bytes: *mut u32) -> u32;
    #[link_name = "RS2API.305"]
    pub fn Rs2AudioStop(h: u32) -> u32;
    #[link_name = "RS2API.306"]
    pub fn Rs2AudioClose(h: u32) -> u32;
    #[link_name = "RS2API.307"]
    pub fn Rs2AudioSetVolume(h: u32, vol: u32) -> u32;
    #[link_name = "RS2API.308"]
    pub fn Rs2AudioPause(h: u32, pause: u32) -> u32;
    #[link_name = "RS2API.309"]
    pub fn Rs2AudioOpenInput(rate: u32, channels: u32, bits: u32, h: *mut u32) -> u32;
    #[link_name = "RS2API.310"]
    pub fn Rs2AudioRead(h: u32, buf: *mut u8, cb: u32, timeout: u32, read: *mut u32) -> u32;
    #[link_name = "RS2API.312"]
    pub fn Rs2AudioSetInput(source: u32, taken: *mut u32) -> u32;

    #[link_name = "PMSHAPI.115"]
    pub fn PrfQueryProfileString(hini: u32, app: *const u8, key: *const u8, def: *const u8, buf: *mut u8, cb: u32) -> u32;
    #[link_name = "PMSHAPI.116"]
    pub fn PrfWriteProfileString(hini: u32, app: *const u8, key: *const u8, val: *const u8) -> u32;
}

unsafe extern "stdcall" {
    /// To PM's code page and back.
    #[link_name = "W32USER.Rs2W32AnsiPm"]
    pub fn Rs2W32AnsiPm(p: *mut u8, n: u32, to_pm: u32) -> u32;
    #[link_name = "W32USER.PostMessageA"]
    pub fn PostMessageA(h: u32, m: u32, wp: usize, lp: usize) -> u32;
    #[link_name = "W32USER.PostThreadMessageA"]
    pub fn PostThreadMessageA(tid: u32, m: u32, wp: usize, lp: usize) -> u32;
    #[link_name = "W32USER.MessageBeep"]
    pub fn MessageBeep(t: u32) -> u32;
    #[link_name = "W32USER.IsWindow"]
    pub fn IsWindow(h: u32) -> u32;
    #[link_name = "W32USER.Rs2W32PmWindow"]
    pub fn Rs2W32PmWindow(h: u32, frame: u32) -> u32;
}

pub const FOREVER: u32 = u32::MAX;

/// SET W32MMTRACE=1: a line per call on the serial port.
pub fn tracing() -> bool {
    static ON: AtomicU32 = AtomicU32::new(0);
    match ON.load(Ordering::Relaxed) {
        0 => {
            let mut v = core::ptr::null();
            let on = unsafe { DosScanEnv(c"W32MMTRACE".as_ptr() as *const u8, &mut v) } == 0;
            ON.store(1 + on as u32, Ordering::Relaxed);
            on
        }
        v => v == 2,
    }
}

pub fn trace(a: core::fmt::Arguments) {
    let mut s = alloc::format!("w32mm: {a}").into_bytes();
    s.push(0);
    unsafe { Rs2DebugTrace(s.as_ptr()) };
}

#[macro_export]
macro_rules! trace {
    ($($a:tt)*) => { if $crate::sys::tracing() { $crate::sys::trace(format_args!($($a)*)) } };
}

/// Data behind a mutex semaphore, made on first use. Nothing of the
/// program's is ever called while one is held.
pub struct Global<T> {
    hmtx: AtomicU32,
    v: core::cell::UnsafeCell<T>,
}

unsafe impl<T> Sync for Global<T> {}

impl<T> Global<T> {
    pub const fn new(v: T) -> Self {
        Global { hmtx: AtomicU32::new(0), v: core::cell::UnsafeCell::new(v) }
    }

    pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        let mut h = self.hmtx.load(Ordering::Acquire);
        if h == 0 {
            unsafe { DosCreateMutexSem(core::ptr::null(), &mut h, 0, 0) };
            if let Err(other) = self.hmtx.compare_exchange(0, h, Ordering::AcqRel, Ordering::Acquire) {
                unsafe { DosCloseMutexSem(h) };
                h = other;
            }
        }
        unsafe { DosRequestMutexSem(h, FOREVER) };
        let r = f(unsafe { &mut *self.v.get() });
        unsafe { DosReleaseMutexSem(h) };
        r
    }
}

/// An event semaphore that lets one wait through for each post before it.
#[derive(Clone, Copy)]
pub struct Event(pub u32);

impl Event {
    pub fn new() -> Event {
        let mut h = 0;
        unsafe { DosCreateEventSem(core::ptr::null(), &mut h, 0, 0) };
        Event(h)
    }

    pub fn post(&self) {
        unsafe { DosPostEventSem(self.0) };
    }

    /// Wait up to `ms`; whether it was posted.
    pub fn wait(&self, ms: u32) -> bool {
        let mut n = 0;
        let ok = unsafe { DosWaitEventSem(self.0, ms) } == 0;
        if ok {
            unsafe { DosResetEventSem(self.0, &mut n) };
        }
        ok
    }

    pub fn close(self) {
        unsafe { DosCloseEventSem(self.0) };
    }
}

// A Win32 thread's stack is 4-byte aligned, as Windows'; Rust's code
// needs 16.
#[cfg(target_arch = "x86")]
core::arch::global_asm!(
    ".globl rs2_mm_thread",
    "rs2_mm_thread:",
    "push ebp",
    "mov ebp, esp",
    "and esp, -16",
    "sub esp, 16",
    "mov eax, [ebp+8]",
    "mov [esp], eax",
    "call rs2_mm_start",
    "mov esp, ebp",
    "pop ebp",
    "ret 4",
);

#[cfg(target_arch = "x86")]
unsafe extern "stdcall" {
    #[link_name = "rs2_mm_thread"]
    safe fn rs2_mm_thread(p: usize) -> u32;
}

#[cfg(target_arch = "x86_64")]
extern "stdcall" fn rs2_mm_thread(p: usize) -> u32 {
    rs2_mm_start(p as *mut _)
}

type Thread = extern "stdcall" fn(usize) -> u32;

#[unsafe(no_mangle)]
extern "C" fn rs2_mm_start(p: *mut (Thread, usize)) -> u32 {
    let b = unsafe { alloc::boxed::Box::from_raw(p) };
    let (f, param) = *b;
    f(param)
}

/// Start a thread of the DLL's: a Win32 thread in a Win32 program, as
/// the program's functions may run on it. The DLL stays loaded from then
/// on.
pub fn spawn(f: Thread, param: usize) -> bool {
    static KEPT: AtomicU32 = AtomicU32::new(0);
    if KEPT.swap(1, Ordering::Relaxed) == 0 {
        #[cfg(target_arch = "x86")]
        unsafe {
            let (mut h, mut b) = (0, [0u8; 64]);
            DosLoadModule(b.as_mut_ptr(), 64, c"W32MM".as_ptr() as *const u8, &mut h)
        };
        #[cfg(target_arch = "x86_64")]
        unsafe {
            LoadLibraryA(c"WINMM.DLL".as_ptr() as *const u8)
        };
    }
    let p = alloc::boxed::Box::into_raw(alloc::boxed::Box::new((f, param)));
    #[cfg(target_arch = "x86")]
    let task = || {
        extern "C" fn start(p: u32) {
            rs2_mm_start(p as *mut _);
        }
        let mut tid = 0;
        // CREATE_READY, STACK_COMMITTED.
        unsafe { DosCreateThread(&mut tid, start, p as u32, 2, 0x2_0000) == 0 }
    };
    #[cfg(target_arch = "x86_64")]
    let task = || false;
    let ok = if crate::host::win16() {
        task()
    } else {
        let h = unsafe { CreateThread(0, 0, rs2_mm_thread, p as usize, 0, core::ptr::null_mut()) };
        h != 0 && unsafe { CloseHandle(h) } != 0
    };
    if !ok {
        drop(unsafe { alloc::boxed::Box::from_raw(p) });
    }
    ok
}

/// A thread that keeps sound flowing: above the program's own.
pub fn urgent() {
    // PRTYS_THREAD, PRTYC_FOREGROUNDSERVER.
    unsafe { DosSetPriority(2, 4, 0, 0) };
}

pub fn rd(p: usize, off: usize) -> u32 {
    unsafe { ((p + off) as *const u32).read_unaligned() }
}

pub fn rd16(p: usize, off: usize) -> u32 {
    unsafe { ((p + off) as *const u16).read_unaligned() as u32 }
}

pub fn wr(p: usize, off: usize, v: u32) {
    unsafe { ((p + off) as *mut u32).write_unaligned(v) }
}

pub fn wr16(p: usize, off: usize, v: u32) {
    unsafe { ((p + off) as *mut u16).write_unaligned(v as u16) }
}

/// An address, handle or DWORD_PTR.
pub fn rdp(p: usize, off: usize) -> usize {
    unsafe { ((p + off) as *const usize).read_unaligned() }
}

pub fn wrp(p: usize, off: usize, v: usize) {
    unsafe { ((p + off) as *mut usize).write_unaligned(v) }
}

pub fn bytes<'a>(p: usize, n: u32) -> &'a [u8] {
    if p == 0 || n == 0 { &[] } else { unsafe { core::slice::from_raw_parts(p as *const u8, n as usize) } }
}

/// Copy `v` to `p`, at most `cb` bytes.
pub fn put(p: usize, cb: u32, v: &[u8]) {
    let n = v.len().min(cb as usize);
    unsafe { core::ptr::copy_nonoverlapping(v.as_ptr(), p as *mut u8, n) };
}

// Text inside the DLL is a `String` of the ANSI code page's bytes, a
// character each. The file system's is another (`file_name`).

/// The string at `p`, in the ANSI code page.
pub fn text_a(p: usize) -> String {
    let mut s = String::new();
    let mut i = p;
    while p != 0 {
        let b = unsafe { *(i as *const u8) };
        if b == 0 {
            break;
        }
        s.push(b as char);
        i += 1;
    }
    s
}

/// The UTF-16 string at `p`.
pub fn text_w(p: usize) -> String {
    if p == 0 {
        return String::new();
    }
    let n = unsafe { WideCharToMultiByte(0, 0, p as *const u16, -1, core::ptr::null_mut(), 0, 0, 0) } as i32;
    let mut v = alloc::vec![0u8; n.max(1) as usize];
    unsafe { WideCharToMultiByte(0, 0, p as *const u16, -1, v.as_mut_ptr(), n, 0, 0) };
    v.iter().take_while(|&&b| b != 0).map(|&b| b as char).collect()
}

pub fn text(p: usize, wide: bool) -> String {
    if wide { text_w(p) } else { text_a(p) }
}

/// The bytes of a text, with the 0 at the end.
pub fn z(s: &str) -> Vec<u8> {
    s.chars().map(|c| c as u32 as u8).chain([0]).collect()
}

/// Put a text in a buffer of `cc` characters, cut short to fit, with the
/// 0 at the end; false if it was cut.
pub fn give(p: usize, cc: u32, s: &str, wide: bool) -> bool {
    if p == 0 || cc == 0 {
        return false;
    }
    let b = z(s);
    if !wide {
        let n = b.len().min(cc as usize);
        put(p, n as u32, &b);
        unsafe { *((p + n - 1) as *mut u8) = 0 };
        return n == b.len();
    }
    let mut w = alloc::vec![0u16; b.len()];
    let n = unsafe { MultiByteToWideChar(0, 0, b.as_ptr(), -1, w.as_mut_ptr(), w.len() as i32) }.max(1) as usize;
    let m = n.min(cc as usize);
    unsafe {
        core::ptr::copy_nonoverlapping(w.as_ptr(), p as *mut u16, m);
        *((p as *mut u16).add(m - 1)) = 0;
    }
    m == n
}

/// A whole file.
pub fn read_file(name: &str) -> Option<Vec<u8>> {
    let n = file_name(name);
    let (mut h, mut act) = (0u32, 0u32);
    // OPEN_ACTION_OPEN_IF_EXISTS; OPEN_SHARE_DENYNONE, read only.
    if unsafe { DosOpen(n.as_ptr(), &mut h, &mut act, 0, 0, 1, 0x40, core::ptr::null_mut()) } != 0 {
        return None;
    }
    let mut out = Vec::new();
    let mut buf = alloc::vec![0u8; 32768];
    loop {
        let mut n = 0;
        if unsafe { DosRead(h, buf.as_mut_ptr(), buf.len() as u32, &mut n) } != 0 || n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n as usize]);
    }
    unsafe { DosClose(h) };
    Some(out)
}

/// Whether there is sound hardware. The first time, the mixer gets the
/// master volume Volume Control keeps (OS2.INI, `MMPM2`), as MDM does.
pub fn have_sound() -> bool {
    let mut n = 0;
    let ok = unsafe { Rs2AudioQuery(&mut n) } == 0 && n != 0;
    static DONE: AtomicU32 = AtomicU32::new(0);
    if ok && DONE.swap(1, Ordering::Relaxed) == 0 {
        if let Some(v) = ini_number(c"MasterVolume") {
            let v = if ini_number(c"Mute") == Some(1) { 0 } else { v.min(100) };
            unsafe { Rs2AudioSetVolume(0, v) };
        }
    }
    ok
}

/// A number of OS2.INI's MMPM2.
pub fn ini_number(key: &core::ffi::CStr) -> Option<u32> {
    let mut b = [0u8; 16];
    // HINI_USERPROFILE.
    let n = unsafe { PrfQueryProfileString(1, c"MMPM2".as_ptr() as _, key.as_ptr() as _, core::ptr::null(), b.as_mut_ptr(), 16) };
    (n > 1).then(|| b.iter().take_while(|c| c.is_ascii_digit()).fold(0u32, |v, &c| v.wrapping_mul(10).wrapping_add((c - b'0') as u32)))
}

pub fn set_ini_number(key: &core::ffi::CStr, v: u32) {
    let s = z(&alloc::format!("{v}"));
    unsafe { PrfWriteProfileString(1, c"MMPM2".as_ptr() as _, key.as_ptr() as _, s.as_ptr()) };
}
