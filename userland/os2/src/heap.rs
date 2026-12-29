//! The program heap. Small blocks (up to [`SMALL`] bytes) come from a
//! free list for each size, filled a few KB at a time, and go back to it,
//! so taking and freeing one is quick however many there are; middling ones
//! (up to [`MIDDLE`]) likewise, with eight sizes from each power of two to
//! the next; others from an address-ordered free list over memory obtained
//! with DosAllocMem.
//! Large requests get their own memory object.

use core::alloc::{GlobalAlloc, Layout};
use core::ptr::{self, null_mut};
use core::sync::atomic::{AtomicBool, AtomicPtr, Ordering};

use crate::dos::*;

const CHUNK: usize = 1 << 20;
const LARGE: usize = 256 * 1024;
const MIN: usize = 16;
const SMALL: usize = 1024;
const MIDDLE: usize = 32 * 1024;
/// Up to 1024 by MIN; 8 each up to 2, 4, 8, 16 and 32 KB.
const BINS: usize = SMALL / MIN + 5 * 8;
/// What a bin takes from the general list at once, at least.
const FILL: usize = 4096;

#[repr(C)]
struct Free {
    size: usize,
    next: *mut Free,
}

struct Heap {
    head: *mut Free,
    /// Free blocks of a size each (`class`), linked by their first word.
    bins: [*mut *mut u8; BINS],
}

static LOCK: AtomicBool = AtomicBool::new(false);
static mut HEAP: Heap = Heap { head: null_mut(), bins: [null_mut(); BINS] };

/// `fn(i32)`, if set: called with 1 before the heap is locked and -1
/// after it is unlocked. W32KERN's thread suspension waits for a thread to
/// leave such places (a thread stopped in one would hold up the others).
pub static HOOK: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

#[inline]
fn hook(n: i32) {
    let f = HOOK.load(Ordering::Relaxed);
    if f != 0 {
        unsafe { core::mem::transmute::<usize, fn(i32)>(f)(n) };
    }
}

fn lock() {
    let mut turns = 0u32;
    hook(1);
    while LOCK.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
        // A thread of lower priority may have it: that one runs only while
        // this one sleeps.
        turns += 1;
        unsafe { DosSleep((turns % 32 == 0) as u32) };
    }
}

fn unlock() {
    LOCK.store(false, Ordering::Release);
    hook(-1);
}

/// The size a block of `size` bytes takes.
fn round(size: usize) -> usize {
    size.max(MIN).next_multiple_of(MIN)
}

/// The bin for blocks of `n` bytes (a multiple of MIN, up to MIDDLE), and
/// the size of its blocks.
fn class(n: usize) -> (usize, usize) {
    if n <= SMALL {
        return (n / MIN - 1, n);
    }
    // 2^k < n <= 2^(k+1), in steps of an eighth of 2^k.
    let k = (n - 1).ilog2() as usize;
    let step = 1usize << (k - 3);
    let i = (n - (1 << k)).div_ceil(step);
    (SMALL / MIN + (k - 10) * 8 + i - 1, (1 << k) + i * step)
}

impl Heap {
    unsafe fn take(&mut self, size: usize, align: usize) -> *mut u8 {
        let n = round(size);
        if n > MIDDLE || align > MIN {
            return unsafe { self.alloc(n, align) };
        }
        let (bin, n) = class(n);
        if self.bins[bin].is_null() {
            let count = if n <= SMALL { (FILL / n).max(4) } else { (2 * FILL / n).max(1) };
            let p = unsafe { self.alloc(n * count, MIN) };
            if p.is_null() {
                return p;
            }
            for i in (0..count).rev() {
                let b = unsafe { p.add(i * n) } as *mut *mut u8;
                unsafe { *b = self.bins[bin] as *mut u8 };
                self.bins[bin] = b;
            }
        }
        let b = self.bins[bin];
        self.bins[bin] = unsafe { *b } as *mut *mut u8;
        b as *mut u8
    }

    unsafe fn give(&mut self, p: *mut u8, size: usize, align: usize) {
        let n = round(size);
        if n > MIDDLE || align > MIN {
            return unsafe { self.insert(p as usize, n) };
        }
        let b = p as *mut *mut u8;
        let bin = class(n).0;
        unsafe { *b = self.bins[bin] as *mut u8 };
        self.bins[bin] = b;
    }

    unsafe fn insert(&mut self, addr: usize, size: usize) {
        unsafe {
            let mut prev: *mut Free = null_mut();
            let mut cur = self.head;
            while !cur.is_null() && (cur as usize) < addr {
                prev = cur;
                cur = (*cur).next;
            }
            let node = addr as *mut Free;
            (*node).size = size;
            (*node).next = cur;
            if !cur.is_null() && addr + size == cur as usize {
                (*node).size += (*cur).size;
                (*node).next = (*cur).next;
            }
            if prev.is_null() {
                self.head = node;
            } else if prev as usize + (*prev).size == addr {
                (*prev).size += (*node).size;
                (*prev).next = (*node).next;
            } else {
                (*prev).next = node;
            }
        }
    }

    unsafe fn alloc(&mut self, size: usize, align: usize) -> *mut u8 {
        let size = size.max(MIN).next_multiple_of(MIN);
        let align = align.max(MIN);
        for _ in 0..2 {
            unsafe {
                let mut prev: *mut Free = null_mut();
                let mut cur = self.head;
                while !cur.is_null() {
                    let start = cur as usize;
                    let end = start + (*cur).size;
                    let mut a = start.next_multiple_of(align);
                    if a != start && a - start < MIN {
                        a = (start + MIN).next_multiple_of(align);
                    }
                    if a + size <= end {
                        let next = (*cur).next;
                        if prev.is_null() {
                            self.head = next;
                        } else {
                            (*prev).next = next;
                        }
                        if a > start {
                            self.insert(start, a - start);
                        }
                        if end - (a + size) >= MIN {
                            self.insert(a + size, end - (a + size));
                        }
                        return a as *mut u8;
                    }
                    prev = cur;
                    cur = (*cur).next;
                }
                // Grow by one chunk.
                let mut p: *mut u8 = null_mut();
                if DosAllocMem(&mut p, CHUNK as u32, PAG_READ | PAG_WRITE | PAG_COMMIT) != 0 {
                    return null_mut();
                }
                self.insert(p as usize, CHUNK);
            }
        }
        null_mut()
    }
}

/// A replacement for the heap (PMWIN keeps all it allocates in the
/// shared PM state).
pub struct Allocator {
    pub alloc: unsafe fn(Layout) -> *mut u8,
    pub dealloc: unsafe fn(*mut u8, Layout),
}

static REPLACEMENT: AtomicPtr<Allocator> = AtomicPtr::new(null_mut());

/// Send every allocation of this module (program or DLL) to `a`; call it
/// before anything is allocated.
pub fn set_allocator(a: &'static Allocator) {
    REPLACEMENT.store(a as *const Allocator as *mut Allocator, Ordering::Release);
}

/// A memory object for a large request: with tiles, as the 16-bit calls the
/// memory may be passed to need them; when the memory below 512 MB has no
/// such gap left, in the high memory.
unsafe fn object(size: usize) -> *mut u8 {
    for any in [0, OBJ_ANY] {
        let mut p: *mut u8 = null_mut();
        if unsafe { DosAllocMem(&mut p, size as u32, PAG_READ | PAG_WRITE | PAG_COMMIT | any) } == 0 {
            return p;
        }
    }
    null_mut()
}

/// Memory from the process's own heap even when the module's allocations
/// go elsewhere (PMWIN allocates container records, which belong to the
/// application, with it).
///
/// # Safety
/// Free it with [`free_private`] and the same size.
pub unsafe fn alloc_private(size: usize) -> *mut u8 {
    if size >= LARGE {
        return unsafe { object(size) };
    }
    lock();
    let p = unsafe { (*ptr::addr_of_mut!(HEAP)).take(size, 16) };
    unlock();
    p
}

/// # Safety
/// `p` and `size` as from [`alloc_private`].
pub unsafe fn free_private(p: *mut u8, size: usize) {
    if size >= LARGE {
        unsafe { DosFreeMem(p) };
        return;
    }
    lock();
    unsafe { (*ptr::addr_of_mut!(HEAP)).give(p, size, 16) };
    unlock();
}

pub struct Os2Heap;

unsafe impl GlobalAlloc for Os2Heap {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        let r = REPLACEMENT.load(Ordering::Acquire);
        if !r.is_null() {
            return unsafe { ((*r).alloc)(l) };
        }
        if l.size() >= LARGE && l.align() <= 4096 {
            return unsafe { object(l.size()) };
        }
        lock();
        let p = unsafe { (*ptr::addr_of_mut!(HEAP)).take(l.size(), l.align()) };
        unlock();
        p
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        let r = REPLACEMENT.load(Ordering::Acquire);
        if !r.is_null() {
            return unsafe { ((*r).dealloc)(p, l) };
        }
        if l.size() >= LARGE && l.align() <= 4096 {
            unsafe { DosFreeMem(p) };
            return;
        }
        lock();
        unsafe { (*ptr::addr_of_mut!(HEAP)).give(p, l.size(), l.align()) };
        unlock();
    }
}

/// Walk the general free list (debugging): false if a node is not where a heap
/// node can be (unaligned, or its size or next pointer broken).
pub fn check() -> bool {
    lock();
    let mut ok = true;
    unsafe {
        let mut cur = (*ptr::addr_of!(HEAP)).head;
        let mut n = 0;
        while !cur.is_null() {
            let a = cur as usize;
            if a % MIN != 0 || (*cur).size % MIN != 0 || (*cur).size == 0 || (*cur).size > 1 << 28 || n > 1_000_000 {
                ok = false;
                break;
            }
            let next = (*cur).next as usize;
            if next != 0 && (next % MIN != 0 || next <= a) {
                ok = false;
                break;
            }
            cur = (*cur).next;
            n += 1;
        }
    }
    unlock();
    ok
}
