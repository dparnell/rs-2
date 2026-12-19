//! malloc and friends: dlmalloc (the `dlmalloc` crate) taking its memory
//! from DosAllocMem in 1 MB steps (OS/2 memory objects start on 64 KB
//! boundaries, so small steps would waste address space). The objects stay,
//! but in 64-bit programs the pages of what is free in them go back to the
//! system now and then ([`trim`]). The memory is asked for with OBJ_ANY: above 512 MB when the system has high
//! memory (VIRTUALADDRESSLIMIT), so programs are not held to the 512 MB
//! of the low arena.
//!
//! In 64-bit programs OBJ_ANY means above 4 GB, where few API calls take
//! pointers (docs/API64.md): the heap fills [`LOW_LIMIT`] below first, so
//! that programs of ordinary size can hand any of their data to any call
//! (PM's, for one), and grows above 4 GB from there. Single blocks of
//! [`BIG`] and more go above 4 GB at once. What must be low (thread-local
//! storage, copies for the API: sys.rs) comes from a heap of its own.

use core::ffi::{c_int, c_void};
use core::ptr::null_mut;

use dlmalloc::{Allocator, Dlmalloc};
use libc::size_t;

use crate::spin::SpinLock;
use crate::sys::*;

#[cfg(target_arch = "x86")]
unsafe fn alloc_heap(p: &mut *mut u8, cb: u32) -> APIRET {
    unsafe { alloc_any(p, cb) }
}

#[cfg(target_arch = "x86_64")]
const LOW_LIMIT: u32 = 96 << 20;
#[cfg(target_arch = "x86_64")]
const BIG: u32 = 16 << 20;
#[cfg(target_arch = "x86_64")]
static LOW_USED: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

#[cfg(target_arch = "x86_64")]
unsafe fn alloc_heap(p: &mut *mut u8, cb: u32) -> APIRET {
    use core::sync::atomic::Ordering::Relaxed;
    const LOW: u32 = PAG_READ | PAG_WRITE | PAG_COMMIT;
    let low = cb < BIG && LOW_USED.load(Relaxed) + cb <= LOW_LIMIT;
    unsafe {
        if low && DosAllocMem(p, cb, LOW) == 0 {
            LOW_USED.fetch_add(cb, Relaxed);
            return 0;
        }
        let rc = DosAllocMem(p, cb, LOW | OBJ_ANY);
        if rc != 0 && !low { DosAllocMem(p, cb, LOW) } else { rc }
    }
}

/// Memory below 4 GB (x86-64): a heap of its own.
#[cfg(target_arch = "x86_64")]
struct LowSystem;

#[cfg(target_arch = "x86_64")]
unsafe impl Allocator for LowSystem {
    fn alloc(&self, size: usize) -> (*mut u8, usize, u32) {
        let size = (size + 0xffff) & !0xffff;
        let mut p = null_mut();
        if size > 1 << 28 || unsafe { DosAllocMem(&mut p, size as u32, PAG_READ | PAG_WRITE | PAG_COMMIT) } != 0 {
            return (null_mut(), 0, 0);
        }
        (p, size, 0)
    }
    fn remap(&self, _ptr: *mut u8, _old: usize, _new: usize, _can_move: bool) -> *mut u8 {
        null_mut()
    }
    fn free_part(&self, _ptr: *mut u8, _old: usize, _new: usize) -> bool {
        false
    }
    fn free(&self, ptr: *mut u8, _size: usize) -> bool {
        unsafe { DosFreeMem(ptr) == 0 }
    }
    fn can_release_part(&self, _flags: u32) -> bool {
        false
    }
    fn allocates_zeros(&self) -> bool {
        true
    }
    fn page_size(&self) -> usize {
        4096
    }
}

#[cfg(target_arch = "x86_64")]
static LOW_HEAP: SpinLock<Dlmalloc<LowSystem>> = SpinLock::new(Dlmalloc::new_with_allocator(LowSystem));

#[cfg(target_arch = "x86_64")]
pub fn low_memalign(align: usize, size: usize) -> *mut u8 {
    unsafe { LOW_HEAP.lock().c_memalign(align, size) }
}
#[cfg(target_arch = "x86_64")]
pub unsafe fn low_free(p: *mut u8) {
    unsafe { LOW_HEAP.lock().c_free(p) }
}
#[cfg(target_arch = "x86")]
pub fn low_memalign(align: usize, size: usize) -> *mut u8 {
    unsafe { memalign_raw(align, size) }
}
#[cfg(target_arch = "x86")]
pub unsafe fn low_free(p: *mut u8) {
    unsafe { free_raw(p) }
}

pub struct Os2System;

unsafe impl Allocator for Os2System {
    fn alloc(&self, size: usize) -> (*mut u8, usize, u32) {
        #[cfg(target_arch = "x86_64")]
        if TRIMMING.load(core::sync::atomic::Ordering::Relaxed) {
            return (null_mut(), 0, 0);
        }
        let size = (size + 0xffff) & !0xffff;
        let Ok(cb) = u32::try_from(size) else { return (null_mut(), 0, 0) };
        let mut p = null_mut();
        let rc = unsafe { alloc_heap(&mut p, cb) };
        if rc != 0 {
            return (null_mut(), 0, 0);
        }
        (p, size, 0)
    }
    fn remap(&self, _ptr: *mut u8, _old: usize, _new: usize, _can_move: bool) -> *mut u8 {
        null_mut()
    }
    fn free_part(&self, _ptr: *mut u8, _old: usize, _new: usize) -> bool {
        false
    }
    fn free(&self, ptr: *mut u8, _size: usize) -> bool {
        unsafe { DosFreeMem(ptr) == 0 }
    }
    fn can_release_part(&self, _flags: u32) -> bool {
        false
    }
    fn allocates_zeros(&self) -> bool {
        true
    }
    fn page_size(&self) -> usize {
        4096
    }
}

static HEAP: SpinLock<Dlmalloc<Os2System>> = SpinLock::new({
    let mut d = Dlmalloc::new_with_allocator(Os2System);
    d.set_granularity(1 << 20);
    d
});

/// The heap (locked) must not grow: [`trim`] is collecting what is free.
#[cfg(target_arch = "x86_64")]
static TRIMMING: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);
/// Bytes freed since the last [`trim`], and how many there must be for the
/// next.
#[cfg(target_arch = "x86_64")]
static FREED: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
#[cfg(target_arch = "x86_64")]
static TRIM_AT: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(TRIM_MIN);
#[cfg(target_arch = "x86_64")]
const TRIM_MIN: usize = 64 << 20;

/// Give the memory of free blocks of 64 KB and more back to the system
/// (above 4 GB); their addresses stay the heap's, and the pages are there
/// again when they are touched. A browser frees hundreds of MB with a page
/// but hardly ever a whole memory object. dlmalloc has no such call:
/// the free blocks are allocated, emptied and freed again. Returns the
/// bytes that were free.
#[cfg(target_arch = "x86_64")]
unsafe fn trim(heap: &mut Dlmalloc<Os2System>) -> usize {
    use core::sync::atomic::Ordering::Relaxed;
    const SMALLEST: usize = 64 << 10;
    const PAGE: usize = 4096;
    let mut list: *mut u8 = null_mut();
    let (mut size, mut total) = (1usize << 30, 0);
    TRIMMING.store(true, Relaxed);
    while size >= SMALLEST {
        let p = unsafe { heap.c_malloc(size) };
        if p.is_null() {
            size /= 2;
            continue;
        }
        unsafe { *p.cast::<*mut u8>() = list };
        list = p;
        // The pages wholly inside, after the link.
        let from = (p as usize + size_of::<usize>()).next_multiple_of(PAGE);
        let to = (p as usize + size) & !(PAGE - 1);
        if p as usize >= 1 << 32 && from < to {
            unsafe { Rs2VmDiscard(from, to - from) };
            total += to - from;
        }
    }
    while !list.is_null() {
        let next = unsafe { *list.cast::<*mut u8>() };
        unsafe { heap.c_free(list) };
        list = next;
    }
    TRIMMING.store(false, Relaxed);
    FREED.store(0, Relaxed);
    // The more there was to look through, the longer until the next time.
    TRIM_AT.store((total / 8).clamp(TRIM_MIN, 2 * TRIM_MIN), Relaxed);
    total
}

/// `malloc_trim`: 1 if memory was given back.
#[cfg(target_arch = "x86_64")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn malloc_trim(_pad: size_t) -> c_int {
    (unsafe { trim(&mut HEAP.lock()) } != 0) as c_int
}

pub unsafe fn memalign_raw(align: usize, size: usize) -> *mut u8 {
    unsafe { HEAP.lock().c_memalign(align, size) }
}

#[cfg(target_arch = "x86")]
pub unsafe fn free_raw(p: *mut u8) {
    unsafe { HEAP.lock().c_free(p) }
}

#[cfg(target_arch = "x86_64")]
pub unsafe fn free_raw(p: *mut u8) {
    use core::sync::atomic::Ordering::Relaxed;
    let size = unsafe { malloc_usable_size(p.cast()) };
    let mut heap = HEAP.lock();
    unsafe { heap.c_free(p) };
    // (Counted under the lock.)
    let freed = FREED.load(Relaxed) + size;
    FREED.store(freed, Relaxed);
    if freed >= TRIM_AT.load(Relaxed) {
        unsafe { trim(&mut heap) };
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn malloc(size: size_t) -> *mut c_void {
    let p = unsafe { HEAP.lock().c_malloc(size) };
    if p.is_null() {
        crate::errno::set_errno(libc::ENOMEM);
    }
    p as *mut c_void
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn calloc(n: size_t, size: size_t) -> *mut c_void {
    let Some(total) = n.checked_mul(size) else {
        crate::errno::set_errno(libc::ENOMEM);
        return null_mut();
    };
    let p = unsafe { malloc(total) };
    if !p.is_null() {
        unsafe { core::ptr::write_bytes(p as *mut u8, 0, total) };
    }
    p
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn realloc(p: *mut c_void, size: size_t) -> *mut c_void {
    let r = unsafe { HEAP.lock().c_realloc(p as *mut u8, size) };
    if r.is_null() && size != 0 {
        crate::errno::set_errno(libc::ENOMEM);
    }
    r as *mut c_void
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn free(p: *mut c_void) {
    unsafe { free_raw(p as *mut u8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn posix_memalign(out: *mut *mut c_void, align: size_t, size: size_t) -> c_int {
    if !align.is_power_of_two() || align < 4 {
        return libc::EINVAL;
    }
    let p = unsafe { memalign_raw(align, size) };
    if p.is_null() {
        return libc::ENOMEM;
    }
    unsafe { *out = p as *mut c_void };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn memalign(align: size_t, size: size_t) -> *mut c_void {
    unsafe { memalign_raw(align.next_power_of_two(), size) as *mut c_void }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn aligned_alloc(align: size_t, size: size_t) -> *mut c_void {
    unsafe { memalign(align, size) }
}

/// What `malloc` really gave: dlmalloc's chunk header is the word before
/// the block (its size, with flags in the low three bits; a block with
/// neither "in use" flag is an object of its own, with a footer word).
#[cfg(target_arch = "x86_64")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn malloc_usable_size(p: *const c_void) -> size_t {
    if p.is_null() {
        return 0;
    }
    let head = unsafe { *(p as *const usize).sub(1) };
    (head & !7) - if head & 3 == 0 { 16 } else { 8 }
}

/// No numbers are kept: all zero.
#[cfg(target_arch = "x86_64")]
#[unsafe(no_mangle)]
pub extern "C" fn mallinfo() -> libc::mallinfo {
    unsafe { core::mem::zeroed() }
}
