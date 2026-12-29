//! What rs2's 64-bit Win32 DLLs share (docs/WIN64.md).
//!
//! The kernel's calls are System V, Windows' are the target's own
//! convention (`extern "system"`).

#![no_std]

use core::alloc::{GlobalAlloc, Layout};
use core::arch::asm;
use core::cell::UnsafeCell;
use core::ffi::c_void;
use core::ptr::null_mut;
use core::sync::atomic::{AtomicBool, Ordering};

pub mod dos {
    use core::ffi::c_void;
    unsafe extern "sysv64" {
        #[link_name = "DOSCALLS.229"]
        pub fn DosSleep(ms: u32) -> u32;
        #[link_name = "DOSCALLS.234"]
        pub fn DosExit(action: u32, result: u32) -> !;
        #[link_name = "DOSCALLS.281"]
        pub fn DosRead(h: u32, buf: *mut c_void, n: u32, done: *mut u32) -> u32;
        #[link_name = "DOSCALLS.282"]
        pub fn DosWrite(h: u32, buf: *const c_void, n: u32, done: *mut u32) -> u32;
        #[link_name = "DOSCALLS.299"]
        pub fn DosAllocMem(pp: *mut *mut c_void, n: u32, flags: u32) -> u32;
        #[link_name = "DOSCALLS.312"]
        pub fn DosGetInfoBlocks(tib: *mut *mut c_void, pib: *mut *mut Pib) -> u32;
        #[link_name = "DOSCALLS.348"]
        pub fn DosQuerySysInfo(first: u32, last: u32, buf: *mut u32, n: u32) -> u32;
        /// The PE modules of the process, dependencies first: (image base,
        /// handle) pairs.
        #[link_name = "RS2API.433"]
        pub fn Rs2W32Modules(buf: *mut [u32; 2], max: u32) -> u32;
        #[link_name = "RS2API.448"]
        pub fn Rs2W64Init(dispatcher: *const c_void) -> u32;
        #[link_name = "RS2API.449"]
        pub fn Rs2W64Continue(context: *const c_void) -> u32;
        #[link_name = "RS2API.450"]
        pub fn Rs2W64Unhandled(record: *const c_void, context: *const c_void) -> u32;
        /// A line in the serial log.
        #[link_name = "RS2API.4"]
        pub fn Rs2DebugTrace(psz: *const u8) -> u32;
    }

    /// The 64-bit PIB (docs/API64.md).
    #[repr(C)]
    pub struct Pib {
        pub pid: u32,
        pub ppid: u32,
        pub hmte: u32,
        /// The program's name, a zero, its arguments.
        pub cmd: *const u8,
        pub env: *const u8,
        pub status: u32,
        pub ty: u32,
    }
}

/// TEB offsets.
pub mod teb {
    pub const STACK_BASE: usize = 0x08;
    pub const STACK_LIMIT: usize = 0x10;
    pub const SELF: usize = 0x30;
    pub const PID: usize = 0x40;
    pub const TID: usize = 0x48;
    pub const TLS_POINTER: usize = 0x58;
    pub const PEB: usize = 0x60;
    pub const LAST_ERROR: usize = 0x68;
    /// TlsAlloc's 64 slots.
    pub const TLS_SLOTS: usize = 0x1480;

    pub fn get() -> *mut u8 {
        let p;
        unsafe { core::arch::asm!("mov {}, gs:[0x30]", out(reg) p, options(nostack, readonly, preserves_flags)) };
        p
    }
    pub fn read(offset: usize) -> usize {
        unsafe { get().add(offset).cast::<usize>().read() }
    }
    pub fn write(offset: usize, v: usize) {
        unsafe { get().add(offset).cast::<usize>().write(v) }
    }
}

pub fn set_last_error(e: u32) {
    unsafe { teb::get().add(teb::LAST_ERROR).cast::<u32>().write(e) }
}

pub fn last_error() -> u32 {
    unsafe { teb::get().add(teb::LAST_ERROR).cast::<u32>().read() }
}

/// `s` (with a zero at its end) in the serial log.
pub fn trace(s: &core::ffi::CStr) {
    unsafe { dos::Rs2DebugTrace(s.as_ptr().cast()) };
}

pub fn write(h: u32, mut b: &[u8]) -> bool {
    while !b.is_empty() {
        let mut n = 0;
        if unsafe { dos::DosWrite(h, b.as_ptr().cast(), b.len() as u32, &mut n) } != 0 || n == 0 {
            return false;
        }
        b = &b[(n as usize).min(b.len())..];
    }
    true
}

pub struct Lock<T>(AtomicBool, UnsafeCell<T>);
unsafe impl<T: Send> Sync for Lock<T> {}

impl<T> Lock<T> {
    pub const fn new(v: T) -> Lock<T> {
        Lock(AtomicBool::new(false), UnsafeCell::new(v))
    }
    pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        while self.0.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            unsafe { dos::DosSleep(0) };
        }
        let r = f(unsafe { &mut *self.1.get() });
        self.0.store(false, Ordering::Release);
        r
    }
}

// ---- A heap: blocks of powers of two, each size's free ones in a list.

/// The size is kept in the 16 bytes before a block.
const HEADER: usize = 16;
const CHUNK: usize = 1 << 20;

struct Heap {
    free: [usize; 40],
    at: usize,
    end: usize,
}

static HEAP: Lock<Heap> = Lock::new(Heap { free: [0; 40], at: 0, end: 0 });

fn pages(n: usize) -> usize {
    // PAG_READ | PAG_WRITE | PAG_COMMIT: below 4 GB (no OBJ_ANY).
    let mut p = null_mut();
    let r = match u32::try_from(n) {
        Ok(n) => unsafe { dos::DosAllocMem(&mut p, n, 0x13) },
        Err(_) => 8,
    };
    if r == 0 { p as usize } else { 0 }
}

/// `n` bytes, aligned to 16; null when there are none left.
pub fn alloc(n: usize) -> *mut u8 {
    let Some(size) = n.checked_add(HEADER).and_then(usize::checked_next_power_of_two) else { return null_mut() };
    let size = size.max(32);
    let bin = size.trailing_zeros() as usize;
    if bin >= 32 {
        return null_mut();
    }
    let p = HEAP.with(|h| {
        let p = h.free[bin];
        if p != 0 {
            h.free[bin] = unsafe { *((p + HEADER) as *const usize) };
            return p;
        }
        if size >= CHUNK / 4 {
            return pages(size);
        }
        if h.at + size > h.end {
            let c = pages(CHUNK);
            if c == 0 {
                return 0;
            }
            (h.at, h.end) = (c, c + CHUNK);
        }
        h.at += size;
        h.at - size
    });
    if p == 0 {
        return null_mut();
    }
    unsafe {
        *(p as *mut usize) = bin;
        *((p + 8) as *mut usize) = n;
    }
    (p + HEADER) as *mut u8
}

/// The size a block was asked for with.
///
/// # Safety
/// `p` is a block of [`alloc`]'s.
pub unsafe fn size(p: *mut u8) -> usize {
    unsafe { *((p as usize - 8) as *const usize) }
}

/// # Safety
/// `p` is null or a block of [`alloc`]'s that is no longer used.
pub unsafe fn free(p: *mut u8) {
    if p.is_null() {
        return;
    }
    let b = p as usize - HEADER;
    HEAP.with(|h| unsafe {
        let bin = *(b as *const usize);
        *(p as *mut usize) = h.free[bin];
        h.free[bin] = b;
    });
}

pub struct Global;
unsafe impl GlobalAlloc for Global {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if l.align() > 16 { null_mut() } else { alloc(l.size()) }
    }
    unsafe fn dealloc(&self, p: *mut u8, _: Layout) {
        unsafe { free(p) }
    }
}
#[global_allocator]
static GLOBAL: Global = Global;

#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    trace(c"panic in a 64-bit Win32 DLL");
    unsafe { dos::DosExit(1, 255) }
}

/// What `core`'s functions name as their frames' handler. Nothing unwinds
/// through these DLLs' own panics: go on searching.
#[unsafe(no_mangle)]
pub extern "C" fn rust_eh_personality() -> i32 {
    1
}

/// Named by `alloc`'s cleanup code, which never runs: panics abort.
#[unsafe(no_mangle)]
pub extern "C" fn _Unwind_Resume() -> ! {
    unsafe { dos::DosExit(1, 255) }
}

// ---- What the compiler calls. (String instructions, so that these do
// not become calls of themselves.)

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcpy(d: *mut c_void, s: *const c_void, n: usize) -> *mut c_void {
    unsafe { asm!("rep movsb", inout("rcx") n => _, inout("rdi") d => _, inout("rsi") s => _, options(nostack, preserves_flags)) };
    d
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memmove(d: *mut c_void, s: *const c_void, n: usize) -> *mut c_void {
    if (d as usize).wrapping_sub(s as usize) >= n {
        return unsafe { memcpy(d, s, n) };
    }
    unsafe {
        asm!("std", "rep movsb", "cld", inout("rcx") n => _, inout("rdi") d.wrapping_add(n).wrapping_sub(1) => _,
            inout("rsi") s.wrapping_add(n).wrapping_sub(1) => _, options(nostack))
    };
    d
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memset(d: *mut c_void, v: i32, n: usize) -> *mut c_void {
    unsafe { asm!("rep stosb", inout("rcx") n => _, inout("rdi") d => _, in("al") v as u8, options(nostack, preserves_flags)) };
    d
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memcmp(a: *const c_void, b: *const c_void, n: usize) -> i32 {
    let (a, b) = (a.cast::<u8>(), b.cast::<u8>());
    for i in 0..n {
        let (x, y) = unsafe { (a.add(i).read_volatile(), b.add(i).read_volatile()) };
        if x != y {
            return x as i32 - y as i32;
        }
    }
    0
}
