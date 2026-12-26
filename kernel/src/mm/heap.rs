//! Kernel heap: an address-ordered free list with coalescing over a region
//! that grows on demand. Blocks of [`BIG`] bytes and more (a module's file
//! and image while it loads) get pages of their own instead, which go back
//! to the frame allocator when the block is freed: the region itself never
//! shrinks.

use core::alloc::{GlobalAlloc, Layout};
use core::ptr;

use super::paging::{self, NO_EXEC, WRITABLE, GLOBAL};
use super::phys;
use crate::sync::SpinLock;

pub const HEAP_BASE: u64 = 0xffff_c000_0000_0000;
pub const HEAP_MAX: u64 = 64 << 30;

#[repr(C)]
struct Free {
    size: usize,
    next: *mut Free,
}

struct Heap {
    head: *mut Free,
    top: u64,
    /// Freed blocks kept by size (see [`class`]), last in first out: what
    /// the kernel allocates all the time comes from here without a walk
    /// through the free list, whose length grows with the system's age.
    cache: [(*mut Free, u32); CLASSES],
}

/// Multiples of 16 bytes up to 1 KB, then powers of two up to 128 KB (page
/// and descriptor tables, kernel stacks).
const SMALL: usize = 1024 / MIN;
const CLASSES: usize = SMALL + 7;
/// At most this much is kept of a size (but two blocks of any); the rest
/// is merged with its neighbours in the free list.
const KEEP: usize = 64 << 10;

/// The class of blocks of exactly `size` bytes (a multiple of [`MIN`]).
fn class(size: usize) -> Option<usize> {
    if size <= 1024 {
        Some(size / MIN - 1)
    } else if size.is_power_of_two() && size <= 128 << 10 {
        Some(SMALL + size.trailing_zeros() as usize - 11)
    } else {
        None
    }
}

fn class_size(i: usize) -> usize {
    if i < SMALL { (i + 1) * MIN } else { 2048 << (i - SMALL) }
}

unsafe impl Send for Heap {}

static HEAP: SpinLock<Heap> = SpinLock::new(Heap { head: ptr::null_mut(), top: HEAP_BASE, cache: [(ptr::null_mut(), 0); CLASSES] });

const MIN: usize = core::mem::size_of::<Free>();

/// Blocks at least this big are mapped on their own (page aligned).
const BIG: usize = 1 << 20;
const BIG_BASE: u64 = HEAP_BASE + HEAP_MAX;
const BIG_MAX: u64 = 64 << 30;
/// Free address ranges of the big-block region, (start, size) by address.
const BIG_HOLES: usize = 64;

struct Big {
    top: u64,
    holes: [(u64, u64); BIG_HOLES],
    n: usize,
}

static BIG_AREA: SpinLock<Big> = SpinLock::new(Big { top: BIG_BASE, holes: [(0, 0); BIG_HOLES], n: 0 });

impl Big {
    fn take(&mut self, size: u64) -> Option<u64> {
        if let Some(i) = self.holes[..self.n].iter().position(|h| h.1 >= size) {
            let at = self.holes[i].0;
            self.holes[i].0 += size;
            self.holes[i].1 -= size;
            if self.holes[i].1 == 0 {
                self.holes.copy_within(i + 1..self.n, i);
                self.n -= 1;
            }
            return Some(at);
        }
        if self.top + size > BIG_BASE + BIG_MAX {
            return None;
        }
        self.top += size;
        Some(self.top - size)
    }

    fn give(&mut self, at: u64, size: u64) {
        if at + size == self.top {
            self.top = at;
            // (A hole that now ends at the top goes back too.)
            if self.n > 0 && self.holes[self.n - 1].0 + self.holes[self.n - 1].1 == self.top {
                self.n -= 1;
                self.top = self.holes[self.n].0;
            }
            return;
        }
        let i = self.holes[..self.n].iter().position(|h| h.0 > at).unwrap_or(self.n);
        let joins_prev = i > 0 && self.holes[i - 1].0 + self.holes[i - 1].1 == at;
        let joins_next = i < self.n && at + size == self.holes[i].0;
        match (joins_prev, joins_next) {
            (true, true) => {
                self.holes[i - 1].1 += size + self.holes[i].1;
                self.holes.copy_within(i + 1..self.n, i);
                self.n -= 1;
            }
            (true, false) => self.holes[i - 1].1 += size,
            (false, true) => {
                self.holes[i].0 = at;
                self.holes[i].1 += size;
            }
            // With no slot left the addresses are lost, not the memory.
            (false, false) if self.n < BIG_HOLES => {
                self.holes.copy_within(i..self.n, i + 1);
                self.holes[i] = (at, size);
                self.n += 1;
            }
            (false, false) => {}
        }
    }
}

/// Unmap `pages` pages at `va` and free their frames, once no CPU can
/// still reach them through its TLB. The entries first lose only their
/// present bit (keeping the frame's address); the mappings are not
/// global, so the shootdown's CR3 reload drops them from other CPUs.
fn free_big(va: u64, pages: u64) {
    let root = paging::kernel_root();
    for i in 0..pages {
        let at = va + i * 4096;
        if let Some(e) = paging::entry(root, at).filter(|e| e & paging::PRESENT != 0) {
            paging::set_entry(root, at, e & !paging::PRESENT);
            crate::arch::invlpg(at);
        }
    }
    crate::smp::tlb_shootdown(u64::MAX);
    for i in 0..pages {
        let at = va + i * 4096;
        if let Some(e) = paging::entry(root, at).filter(|&e| e != 0) {
            paging::set_entry(root, at, 0);
            phys::free(e & paging::ADDR_MASK);
        }
    }
}

/// A large block. When memory is short it waits, if the caller may, for
/// idle pages to go to the swap file, keeping what it has: programs take
/// what becomes free at the same time.
fn alloc_big(size: usize) -> *mut u8 {
    let size = size.next_multiple_of(4096) as u64;
    let Some(va) = BIG_AREA.lock().take(size) else { return ptr::null_mut() };
    let root = paging::kernel_root();
    // Tries in a row that brought less than a megabyte.
    let (mut i, mut tries, mut last) = (0, 0, 0);
    while i < size / 4096 {
        let ok = phys::alloc_spare().is_some_and(|f| {
            paging::map(root, va + i * 4096, f, WRITABLE | NO_EXEC) || {
                phys::free(f);
                false
            }
        });
        if ok {
            i += 1;
            continue;
        }
        tries = if i - last >= 256 { 1 } else { tries + 1 };
        last = i;
        if tries > 3 || !crate::swap::make_room_if_possible(size - i * 4096) {
            free_big(va, i);
            BIG_AREA.lock().give(va, size);
            return ptr::null_mut();
        }
    }
    va as *mut u8
}

impl Heap {
    /// Insert a free block, keeping address order and merging neighbours.
    unsafe fn insert(&mut self, addr: usize, size: usize) {
        unsafe {
            let mut prev: *mut Free = ptr::null_mut();
            let mut cur = self.head;
            while !cur.is_null() && (cur as usize) < addr {
                prev = cur;
                cur = (*cur).next;
            }
            // A block freed twice, or with the wrong size.
            debug_assert!(
                (prev.is_null() || prev as usize + (*prev).size <= addr) && (cur.is_null() || addr + size <= cur as usize),
                "heap block {addr:#x} ({size} bytes) freed twice"
            );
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

    fn grow(&mut self, bytes: usize) -> bool {
        let pages = bytes.div_ceil(4096).max(64);
        let start = self.top;
        while self.top < start + pages as u64 * 4096 {
            if self.top >= HEAP_BASE + HEAP_MAX {
                break;
            }
            let Some(f) = phys::alloc() else { break };
            if !paging::map(paging::kernel_root(), self.top, f, WRITABLE | NO_EXEC | GLOBAL) {
                phys::free(f);
                break;
            }
            self.top += 4096;
        }
        // Too little: the pages it did get are the heap's all the same (a
        // smaller block may still fit), not lost.
        if self.top > start {
            unsafe { self.insert(start as usize, (self.top - start) as usize) };
        }
        self.top == start + pages as u64 * 4096
    }

    /// Take a freed block back: kept for the next one of its size, or
    /// merged into the free list.
    unsafe fn free(&mut self, addr: usize, size: usize) {
        unsafe {
            if let Some(i) = class(size).filter(|&i| (self.cache[i].1 as usize) < (KEEP / size).max(2)) {
                let b = addr as *mut Free;
                if cfg!(debug_assertions) {
                    let mut x = self.cache[i].0;
                    while !x.is_null() {
                        assert!(x != b, "heap block {addr:#x} ({size} bytes) freed twice");
                        x = (*x).next;
                    }
                }
                (*b).next = self.cache[i].0;
                self.cache[i] = (b, self.cache[i].1 + 1);
                return;
            }
            self.insert(addr, size);
        }
    }

    /// Everything kept goes to the free list; false if nothing was.
    unsafe fn flush(&mut self) -> bool {
        let mut any = false;
        for i in 0..CLASSES {
            let mut b = core::mem::replace(&mut self.cache[i], (ptr::null_mut(), 0)).0;
            while !b.is_null() {
                any = true;
                unsafe {
                    let next = (*b).next;
                    self.insert(b as usize, class_size(i));
                    b = next;
                }
            }
        }
        any
    }

    unsafe fn alloc(&mut self, layout: Layout) -> *mut u8 {
        let size = layout.size().max(MIN).next_multiple_of(MIN);
        let align = layout.align().max(MIN);
        if let Some(i) = class(size) {
            let b = self.cache[i].0;
            if !b.is_null() && b as usize % align == 0 {
                self.cache[i] = (unsafe { (*b).next }, self.cache[i].1 - 1);
                return b as *mut u8;
            }
        }
        loop {
            unsafe {
                let mut prev: *mut Free = ptr::null_mut();
                let mut cur = self.head;
                while !cur.is_null() {
                    let start = cur as usize;
                    let end = start + (*cur).size;
                    let aligned = start.next_multiple_of(align);
                    // A leading gap must be big enough to stay a free block.
                    let aligned = if aligned != start && aligned - start < MIN {
                        (start + MIN).next_multiple_of(align)
                    } else {
                        aligned
                    };
                    if aligned + size <= end {
                        let next = (*cur).next;
                        if prev.is_null() {
                            self.head = next;
                        } else {
                            (*prev).next = next;
                        }
                        if aligned > start {
                            self.insert(start, aligned - start);
                        }
                        let tail = end - (aligned + size);
                        if tail >= MIN {
                            self.insert(aligned + size, tail);
                        } else if tail > 0 {
                            // Too small to track: hand it out with the block.
                            return self.finish(aligned, size + tail);
                        }
                        return self.finish(aligned, size);
                    }
                    prev = cur;
                    cur = (*cur).next;
                }
            }
            if !self.grow(size + align) && !unsafe { self.flush() } {
                return ptr::null_mut();
            }
        }
    }

    fn finish(&mut self, addr: usize, _size: usize) -> *mut u8 {
        addr as *mut u8
    }
}

/// The frames of a block with pages of its own, `n` of them, instead of a
/// copy of its contents (a DLL's object, which would be in memory twice).
/// Gives the block back if it is a small one.
pub fn into_frames(v: alloc::vec::Vec<u8>, n: usize) -> Result<alloc::vec::Vec<u64>, alloc::vec::Vec<u8>> {
    let size = v.capacity();
    let mut frames = alloc::vec::Vec::new();
    if size < BIG || v.len() < n * 4096 || frames.try_reserve_exact(n).is_err() {
        return Err(v);
    }
    let va = core::mem::ManuallyDrop::new(v).as_ptr() as u64;
    let (root, pages) = (paging::kernel_root(), size.div_ceil(4096) as u64);
    for i in 0..n as u64 {
        // (A block's pages are always all there.)
        let at = va + i * 4096;
        frames.push(paging::entry(root, at).unwrap_or(0) & paging::ADDR_MASK);
        paging::set_entry(root, at, 0);
        crate::arch::invlpg(at);
    }
    // This flushes the other CPUs' TLBs, for the pages above too.
    free_big(va + n as u64 * 4096, pages - n as u64);
    BIG_AREA.lock().give(va, pages * 4096);
    USED.fetch_sub(size.next_multiple_of(MIN), core::sync::atomic::Ordering::Relaxed);
    Ok(frames)
}

/// A block made in advance by [`prepare`]: its address and pages.
static PREPARED: SpinLock<(u64, u64)> = SpinLock::new((0, 0));

/// Make sure that the next allocation of `size` bytes succeeds, for types
/// that cannot say that theirs failed (`Arc<[u8]>`, a file's contents).
/// False: there is not enough memory.
pub fn prepare(size: usize) -> bool {
    if size < BIG {
        return true;
    }
    let p = alloc_big(size) as u64;
    if p == 0 {
        return false;
    }
    let old = core::mem::replace(&mut *PREPARED.lock(), (p, size.div_ceil(4096) as u64));
    if old.0 != 0 {
        // Another thread's, not yet taken: it allocates its own.
        free_big(old.0, old.1);
        BIG_AREA.lock().give(old.0, old.1 * 4096);
    }
    true
}

fn take_prepared(size: usize) -> Option<*mut u8> {
    let mut g = PREPARED.lock();
    (g.0 != 0 && g.1 == size.div_ceil(4096) as u64).then(|| core::mem::replace(&mut *g, (0, 0)).0 as *mut u8)
}

/// Bytes handed out (leak checks).
static USED: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);

pub fn used() -> usize {
    USED.load(core::sync::atomic::Ordering::Relaxed)
}

pub struct KernelAllocator;

unsafe impl GlobalAlloc for KernelAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = if layout.size() >= BIG && layout.align() <= 4096 {
            take_prepared(layout.size()).unwrap_or_else(|| alloc_big(layout.size()))
        } else {
            unsafe { HEAP.lock().alloc(layout) }
        };
        if !p.is_null() {
            USED.fetch_add(layout.size().max(MIN).next_multiple_of(MIN), core::sync::atomic::Ordering::Relaxed);
        }
        p
    }

    /// Large blocks are made of freshly zeroed frames (`phys::alloc_spare`):
    /// they need no second pass.
    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { self.alloc(layout) };
        if !p.is_null() && !(layout.size() >= BIG && layout.align() <= 4096) {
            unsafe { p.write_bytes(0, layout.size()) };
        }
        p
    }

    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        let size = layout.size().max(MIN).next_multiple_of(MIN);
        USED.fetch_sub(size, core::sync::atomic::Ordering::Relaxed);
        if layout.size() >= BIG && layout.align() <= 4096 {
            let pages = layout.size().div_ceil(4096) as u64;
            free_big(p as u64, pages);
            BIG_AREA.lock().give(p as u64, pages * 4096);
            return;
        }
        // Blocks that absorbed a tiny tail are freed without it; the few
        // bytes are recovered when neighbours coalesce.
        unsafe { HEAP.lock().free(p as usize, size) };
    }
}

#[global_allocator]
static ALLOCATOR: KernelAllocator = KernelAllocator;
