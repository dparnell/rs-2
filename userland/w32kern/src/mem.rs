//! Memory: VirtualAlloc and friends on DosAllocMem/DosSetMem/DosQueryMem
//! (and RS2API 434 for a reservation at a given address), and the heaps.
//!
//! Heaps are kept simple: every block comes from the DLL's allocator
//! (os2's heap) with a 16-byte header naming its heap and size; a heap
//! remembers its blocks so that HeapDestroy can free them. GlobalAlloc and
//! LocalAlloc are the process heap's blocks (handles are pointers).

use alloc::vec::Vec;
use core::alloc::Layout;

use os2::{PAG_BASE, PAG_COMMIT, PAG_DECOMMIT, PAG_EXECUTE, PAG_FREE, PAG_GUARD, PAG_READ, PAG_WRITE};

use crate::{err, fail, Global, FALSE, TRUE};

pub const MEM_COMMIT: u32 = 0x1000;
pub const MEM_RESERVE: u32 = 0x2000;
pub const MEM_DECOMMIT: u32 = 0x4000;
pub const MEM_RELEASE: u32 = 0x8000;
pub const MEM_FREE: u32 = 0x10000;
pub const MEM_PRIVATE: u32 = 0x20000;
pub const MEM_IMAGE: u32 = 0x100_0000;
pub const MEM_TOP_DOWN: u32 = 0x10_0000;

pub const PAGE_NOACCESS: u32 = 0x01;
pub const PAGE_READONLY: u32 = 0x02;
pub const PAGE_READWRITE: u32 = 0x04;
pub const PAGE_WRITECOPY: u32 = 0x08;
pub const PAGE_EXECUTE: u32 = 0x10;
pub const PAGE_EXECUTE_READ: u32 = 0x20;
pub const PAGE_EXECUTE_READWRITE: u32 = 0x40;
pub const PAGE_EXECUTE_WRITECOPY: u32 = 0x80;
pub const PAGE_GUARD: u32 = 0x100;

/// Windows page protection to OS/2's PAG_ flags. OS/2 has no "no access"
/// for allocated memory: PAGE_NOACCESS is readable, until `no_access`.
pub fn os2_prot(p: u32) -> u32 {
    let mut f = match p & 0xff {
        PAGE_READONLY => PAG_READ,
        PAGE_READWRITE | PAGE_WRITECOPY => PAG_READ | PAG_WRITE,
        PAGE_EXECUTE | PAGE_EXECUTE_READ => PAG_READ | PAG_EXECUTE,
        PAGE_EXECUTE_READWRITE | PAGE_EXECUTE_WRITECOPY => PAG_READ | PAG_WRITE | PAG_EXECUTE,
        _ => PAG_READ,
    };
    if p & PAGE_GUARD != 0 {
        f |= PAG_GUARD;
    }
    f
}

fn win_prot(f: u32) -> u32 {
    let p = match (f & PAG_WRITE != 0, f & PAG_EXECUTE != 0, f & PAG_READ != 0) {
        (true, true, _) => PAGE_EXECUTE_READWRITE,
        (true, false, _) => PAGE_READWRITE,
        (false, true, _) => PAGE_EXECUTE_READ,
        (false, false, true) => PAGE_READONLY,
        _ => PAGE_NOACCESS,
    };
    if f & PAG_GUARD != 0 { p | PAGE_GUARD } else { p }
}

unsafe extern "C" {
    /// Take all access to committed pages away (DosSetMem gives it back).
    #[link_name = "RS2API.462"]
    fn Rs2W32NoAccess(addr: usize, size: usize) -> u32;
}

/// Memory above 4 GB, which only 64-bit programs have.
#[cfg(target_arch = "x86_64")]
mod high {
    unsafe extern "C" {
        #[link_name = "RS2API.460"]
        fn Rs2W64Reserve(p: *mut usize, addr: usize, size: usize, flags: u32) -> u32;
        #[link_name = "RS2API.461"]
        fn Rs2W64QueryMem(addr: usize, info: *mut [u64; 4]) -> u32;
    }
    /// What is this large goes there at once: below, there is hardly room
    /// for it, and the program's DLLs and stacks need that.
    pub const LARGE: usize = 0x100_0000;
    pub fn reserve(addr: usize, size: usize, flags: u32) -> Option<usize> {
        let mut p = 0;
        (unsafe { Rs2W64Reserve(&mut p, addr, size, flags) } == 0).then_some(p)
    }
    /// Bytes from `a` on with the same flags, the flags, the allocation's
    /// base and the flags there.
    pub fn query(a: usize) -> Option<[usize; 4]> {
        let mut v = [0; 4];
        (a > u32::MAX as usize && unsafe { Rs2W64QueryMem(a, &mut v) } == 0).then(|| v.map(|x| x as usize))
    }
}
#[cfg(not(target_arch = "x86_64"))]
mod high {
    pub const LARGE: usize = usize::MAX;
    pub fn reserve(_addr: usize, _size: usize, _flags: u32) -> Option<usize> {
        None
    }
    pub fn query(_a: usize) -> Option<[usize; 4]> {
        None
    }
}

/// DosSetMem for any size (its own is 32 bits).
fn set_mem(start: usize, end: usize, flags: u32) -> bool {
    let mut p = start;
    while p < end {
        let n = (end - p).min(0x4000_0000);
        if unsafe { os2::DosSetMem(p as *mut u8, n as u32, flags) } != 0 {
            return false;
        }
        p += n;
    }
    true
}

fn query(a: usize) -> Option<(u32, u32)> {
    let (mut size, mut flags) = (u32::MAX, 0u32);
    let rc = unsafe { os2::DosQueryMem(a as *mut u8, &mut size, &mut flags) };
    (rc == 0).then_some((size, flags))
}

/// The base of the Windows program or DLL whose image `a` is in.
pub fn image_of(a: usize) -> Option<usize> {
    // (None lies above 4 GB.)
    let a = u32::try_from(a).ok()?;
    let base = crate::process::pe_modules().into_iter().map(|m| m.0).filter(|&b| b <= a).max()?;
    // Within its SizeOfImage.
    let pe = base + unsafe { ((base + 0x3c) as *const u32).read() };
    (a - base < unsafe { ((pe + 0x50) as *const u32).read() }).then_some(base as usize)
}

/// The access Windows gives the page at `a` of an image, and where the
/// section it is in ends: the loader leaves all of an image readable,
/// writable and executable, and programs check what VirtualProtect says
/// the access was (Chromium ends if its data was not writable, no more).
fn section_prot(a: usize) -> Option<(u32, usize)> {
    let base = image_of(a)?;
    let rva = (a - base) as u32;
    let word = |o: usize| unsafe { ((base + o) as *const u32).read_unaligned() };
    let pe = word(0x3c) as usize;
    let table = pe + 24 + (word(pe + 20) & 0xffff) as usize;
    let mut next = usize::MAX;
    for i in 0..(word(pe + 6) & 0xffff) as usize {
        let s = table + 40 * i;
        let (size, at) = (word(s + 8).max(1).next_multiple_of(0x1000), word(s + 12));
        if rva >= at && rva - at < size {
            let c = word(s + 36);
            // IMAGE_SCN_MEM_EXECUTE, READ and WRITE.
            let p = match (c & 0x2000_0000 != 0, c & 0x8000_0000 != 0) {
                (true, true) => 0x40,
                (true, false) => 0x20,
                (false, true) => PAGE_READWRITE,
                _ => PAGE_READONLY,
            };
            return Some((p, base + (at + size) as usize));
        }
        if at > rva {
            next = next.min(base + at as usize);
        }
    }
    // The headers.
    (next != usize::MAX).then_some((PAGE_READONLY, next))
}

/// The base of the allocation `a` is in: down page by page to PAG_BASE.
fn allocation_base(a: usize) -> Option<usize> {
    allocation_base_in(a, &query)
}

fn allocation_base_in(a: usize, query: &dyn Fn(usize) -> Option<(u32, u32)>) -> Option<usize> {
    let mut p = a & !0xfff;
    for _ in 0..0x10_0000 {
        let (_, f) = query(p)?;
        if f & PAG_FREE != 0 {
            return None;
        }
        if f & PAG_BASE != 0 {
            return Some(p);
        }
        p = p.checked_sub(0x1000)?;
    }
    None
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn VirtualAlloc(addr: usize, size: usize, ty: u32, prot: u32) -> usize {
    if size == 0 {
        return fail(err::INVALID_PARAMETER, 0);
    }
    let flags = os2_prot(prot);
    let none = prot & 0xff == PAGE_NOACCESS;
    if ty & MEM_RESERVE != 0 || addr == 0 {
        let commit = if ty & MEM_COMMIT != 0 { PAG_COMMIT } else { 0 };
        // (Above 4 GB a reservation can say that it has no access.)
        let high_flags = if none && commit == 0 { 0 } else { flags | commit };
        let a = if addr == 0 && size >= high::LARGE {
            let Some(p) = high::reserve(0, size, high_flags) else { return fail(err::NOT_ENOUGH_MEMORY, 0) };
            p
        } else if addr == 0 {
            let mut p: *mut u8 = core::ptr::null_mut();
            // Large reservations may go above 512 MB.
            let any = if size >= 0x100_0000 { os2::OBJ_ANY } else { 0 };
            let mut rc = unsafe { os2::DosAllocMem(&mut p, size as u32, flags | commit | any) };
            if rc != 0 && any != 0 {
                rc = unsafe { os2::DosAllocMem(&mut p, size as u32, flags | commit) };
            }
            // (A 64-bit program has more room, if need be above 4 GB.)
            #[cfg(target_arch = "x86_64")]
            if rc != 0 {
                rc = unsafe { os2::DosAllocMem(&mut p, size as u32, flags | commit | os2::OBJ_ANY) };
            }
            if rc != 0 {
                let Some(p) = high::reserve(0, size, high_flags) else { return fail(err::NOT_ENOUGH_MEMORY, 0) };
                p
            } else {
                p as usize
            }
        } else {
            let base = addr & !0xffff;
            let Some(end) = addr.checked_add(size).and_then(|e| e.checked_next_multiple_of(0x1000)) else { return fail(err::INVALID_PARAMETER, 0) };
            let len = end - base;
            let ok = if end as u64 <= u32::MAX as u64 {
                unsafe { crate::Rs2W32AllocAt(base as u32, len as u32, flags | commit) == 0 }
            } else {
                high::reserve(base, len, high_flags).is_some()
            };
            if !ok {
                return fail(err::INVALID_ADDRESS, 0);
            }
            base
        };
        if none && commit != 0 {
            unsafe { Rs2W32NoAccess(a, size) };
        }
        return a;
    }
    // Commit pages of a reservation.
    let start = addr & !0xfff;
    let end = (addr + size).next_multiple_of(0x1000);
    let mut p = start;
    while p < end {
        let Some((n, f)) = query(p) else { return fail(err::INVALID_ADDRESS, 0) };
        if f & PAG_FREE != 0 {
            return fail(err::INVALID_ADDRESS, 0);
        }
        // (A run is told as at most 4 GB less a page.)
        let n = (n as usize).min(end - p).min(0xffff_f000).max(0x1000) as u32;
        let rc = if f & PAG_COMMIT != 0 {
            unsafe { os2::DosSetMem(p as *mut u8, n, flags) }
        } else {
            unsafe { os2::DosSetMem(p as *mut u8, n, flags | PAG_COMMIT) }
        };
        if rc != 0 {
            return fail(err::INVALID_ADDRESS, 0);
        }
        p += n as usize;
    }
    if none {
        unsafe { Rs2W32NoAccess(start, end - start) };
    }
    start
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn VirtualFree(addr: usize, size: usize, ty: u32) -> i32 {
    if ty & MEM_RELEASE != 0 {
        if size != 0 {
            return fail(err::INVALID_PARAMETER, FALSE);
        }
        if unsafe { os2::DosFreeMem(addr as *mut u8) } != 0 {
            return fail(err::INVALID_ADDRESS, FALSE);
        }
        return TRUE;
    }
    if ty & MEM_DECOMMIT != 0 {
        let start = addr & !0xfff;
        let len = if size == 0 {
            let Some(b) = allocation_base(addr) else { return fail(err::INVALID_ADDRESS, FALSE) };
            let Some((n, _)) = query(b) else { return fail(err::INVALID_ADDRESS, FALSE) };
            b + n as usize - start
        } else {
            (addr + size).next_multiple_of(0x1000) - start
        };
        let mut p = start;
        while p < start + len {
            let Some((n, f)) = query(p) else { break };
            let n = (n as usize).min(start + len - p).min(0xffff_f000) as u32;
            if f & PAG_COMMIT != 0 {
                unsafe { os2::DosSetMem(p as *mut u8, n, PAG_DECOMMIT) };
            }
            p += n.max(0x1000) as usize;
        }
        return TRUE;
    }
    fail(err::INVALID_PARAMETER, FALSE)
}

/// MEMORY_BASIC_INFORMATION.
#[repr(C)]
pub struct MemoryBasicInformation {
    pub base: usize,
    pub allocation_base: usize,
    /// (On x64 a PartitionId and a gap follow.)
    pub allocation_protect: u32,
    pub region_size: usize,
    pub state: u32,
    pub protect: u32,
    pub ty: u32,
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VirtualQuery(addr: usize, info: *mut MemoryBasicInformation, len: usize) -> usize {
    if (len as usize) < core::mem::size_of::<MemoryBasicInformation>() {
        return fail(err::INSUFFICIENT_BUFFER, 0);
    }
    let m = unsafe { &mut *info };
    if !describe(addr, m, &query, &|base| u32::try_from(base).is_ok_and(|b| crate::debug::pe_image(crate::process::GetCurrentProcessId(), b))) {
        return fail(err::INVALID_PARAMETER, 0);
    }
    if m.ty == MEM_IMAGE
        && m.protect == 0x40
        && let Some((p, end)) = section_prot(m.base)
    {
        m.protect = p;
        m.region_size = m.region_size.min(end - m.base);
    }
    (core::mem::size_of::<MemoryBasicInformation>() as u32) as usize
}

/// MEMORY_BASIC_INFORMATION for `addr` from `query` (DosQueryMem, of this
/// process or another); `image` tells a PE image's base.
pub fn describe(addr: usize, m: &mut MemoryBasicInformation, query: &dyn Fn(usize) -> Option<(u32, u32)>, image: &dyn Fn(usize) -> bool) -> bool {
    let page = addr & !0xfff;
    // (Only this process's: other ones' calls take 32-bit addresses.)
    #[cfg(target_arch = "x86_64")]
    if let Some([size, flags, base, first]) = high::query(page) {
        let free = flags as u32 & PAG_FREE != 0;
        let committed = !free && flags as u32 & PAG_COMMIT != 0;
        m.base = page;
        m.region_size = size;
        m.allocation_base = base;
        m.allocation_protect = if free { 0 } else { win_prot(first as u32) };
        m.state = if free { MEM_FREE } else if committed { MEM_COMMIT } else { MEM_RESERVE };
        m.protect = if free { PAGE_NOACCESS } else if committed { win_prot(flags as u32) } else { 0 };
        m.ty = if free { 0 } else { MEM_PRIVATE };
        // A file's view is a part of the kernel's object.
        if let Some((base, end, write)) = crate::mapping::high_view(page) {
            let of = |p: u32| match p {
                PAGE_READWRITE | 0x40 if !write => PAGE_READONLY,
                0x40 => PAGE_READWRITE,
                0x20 => PAGE_READONLY,
                p => p,
            };
            m.region_size = m.region_size.min(end - page);
            m.allocation_base = base;
            m.allocation_protect = of(m.allocation_protect);
            m.protect = of(m.protect);
            m.ty = 0x4_0000; // MEM_MAPPED
        }
        return true;
    }
    let Some((size, flags)) = query(page) else { return false };
    m.base = page;
    m.region_size = size as usize;
    if flags & PAG_FREE != 0 {
        m.allocation_base = 0;
        m.allocation_protect = 0;
        m.state = MEM_FREE;
        m.protect = PAGE_NOACCESS;
        m.ty = 0;
    } else {
        let base = allocation_base_in(page, query).unwrap_or(page);
        m.allocation_base = base;
        m.allocation_protect = query(base).map_or(PAGE_READWRITE, |(_, f)| win_prot(f));
        m.state = if flags & PAG_COMMIT != 0 { MEM_COMMIT } else { MEM_RESERVE };
        m.protect = if flags & PAG_COMMIT != 0 { win_prot(flags) } else { 0 };
        // An image: the loader's region with PE headers (read only if
        // its first page is there).
        let readable = query(base).is_some_and(|(_, f)| f & PAG_COMMIT != 0 && f & PAG_READ != 0);
        m.ty = if readable && image(base) { MEM_IMAGE } else { MEM_PRIVATE };
    }
    true
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VirtualProtect(addr: usize, size: usize, prot: u32, old: *mut u32) -> i32 {
    let start = addr & !0xfff;
    let end = (addr + size.max(1)).next_multiple_of(0x1000);
    let Some((_, f)) = query(start) else { return fail(err::INVALID_ADDRESS, FALSE) };
    if !old.is_null() {
        let p = win_prot(f);
        unsafe { *old = if p == 0x40 { section_prot(start).map_or(p, |s| s.0) } else { p } };
    }
    if prot & 0xff == PAGE_NOACCESS {
        return if unsafe { Rs2W32NoAccess(start, end - start) } == 0 { TRUE } else { fail(err::INVALID_ADDRESS, FALSE) };
    }
    // A system DLL's code: the process gets its own copy to patch.
    if f & (PAG_WRITE | PAG_EXECUTE) == PAG_EXECUTE && start as u64 <= u32::MAX as u64 && unsafe { Rs2W32PatchCode(start as u32, (end - start) as u32, (os2_prot(prot) & PAG_WRITE != 0) as u32) } == 0 {
        return TRUE;
    }
    if set_mem(start, end, os2_prot(prot)) { TRUE } else { fail(err::INVALID_ADDRESS, FALSE) }
}

unsafe extern "C" {
    #[link_name = "RS2API.443"]
    fn Rs2W32PatchCode(addr: u32, size: u32, write: u32) -> u32;
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn VirtualLock(_a: usize, _n: usize) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn VirtualUnlock(_a: usize, _n: usize) -> i32 {
    TRUE
}

/// Is [a, a + n) committed memory with `need` access?
fn accessible(a: usize, n: usize, need: u32) -> bool {
    if n == 0 {
        return true;
    }
    if a == 0 {
        return false;
    }
    let mut p = a & !0xfff;
    let end = a.saturating_add(n);
    while p < end {
        let Some((size, f)) = query(p) else { return false };
        if f & PAG_FREE != 0 || f & PAG_COMMIT == 0 || f & need != need {
            return false;
        }
        p = p.saturating_add(size.max(0x1000) as usize);
    }
    true
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsBadReadPtr(a: usize, n: usize) -> i32 {
    (!accessible(a, n, PAG_READ)) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsBadWritePtr(a: usize, n: usize) -> i32 {
    (!accessible(a, n, PAG_WRITE)) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsBadCodePtr(a: usize) -> i32 {
    (!accessible(a, 1, PAG_READ)) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsBadStringPtrA(a: usize, max: usize) -> i32 {
    let mut p = a;
    let mut n = 0;
    while n < max {
        if !accessible(p, 1, PAG_READ) {
            return TRUE;
        }
        if unsafe { *(p as *const u8) } == 0 {
            return FALSE;
        }
        p += 1;
        n += 1;
    }
    FALSE
}

// ---- Heaps ----

const HEAP_NO_SERIALIZE: u32 = 0x01;
const HEAP_GENERATE_EXCEPTIONS: u32 = 0x04;
const HEAP_ZERO_MEMORY: u32 = 0x08;
const HEAP_REALLOC_IN_PLACE_ONLY: u32 = 0x10;
const HEAP_CREATE_ENABLE_EXECUTE: u32 = 0x4_0000;
const HDR: usize = 16;
/// A block's header: this and its heap's index, its place in the heap's
/// list, its size and what was allocated (HeapReAlloc shrinks a block in
/// place).
const HEAP_MAGIC: u32 = 0x5048_0000; // "HP"

/// A heap: its blocks (for HeapDestroy). Heap handles are 1-based
/// indexes with a tag, the process heap is the first.
/// (Those made with HEAP_CREATE_ENABLE_EXECUTE are in EXEC_HEAPS too.)
static EXEC_HEAPS: Global<Vec<usize>> = Global::new(Vec::new());
static HEAPS: Global<Vec<Option<Vec<usize>>>> = Global::new(Vec::new());

fn heap_handle(i: usize) -> u32 {
    0x4850_0000 | (i as u32 + 1)
}

fn heap_index(h: u32) -> Option<usize> {
    (h & 0xffff_0000 == 0x4850_0000 && h & 0xffff != 0).then(|| (h & 0xffff) as usize - 1)
}

fn layout(n: usize) -> Layout {
    Layout::from_size_align(n + HDR, 16).unwrap()
}

/// Allocate a block of heap `i`.
fn heap_alloc(i: usize, n: usize, zero: bool) -> usize {
    // More than any block can be (a size that overflowed): no memory.
    if n >= 0x7fff_0000 {
        return 0;
    }
    let lay = layout(n);
    let p = unsafe { if zero { alloc::alloc::alloc_zeroed(lay) } else { alloc::alloc::alloc(lay) } };
    if p.is_null() {
        return 0;
    }
    unsafe {
        (p as *mut u32).write(HEAP_MAGIC | i as u32);
        (p as *mut u32).add(2).write(n as u32);
        (p as *mut u32).add(3).write(n as u32);
    }
    let user = p as usize + HDR;
    if EXEC_HEAPS.with(|e| e.contains(&i)) {
        // The CLR's debugger steps over its breakpoints in such blocks.
        let start = p as usize & !0xfff;
        unsafe { os2::DosSetMem(start as *mut u8, ((user + n - start + 0xfff) & !0xfff) as u32, PAG_READ | PAG_WRITE | PAG_EXECUTE) };
    }
    HEAPS.with(|hs| {
        if let Some(Some(b)) = hs.get_mut(i) {
            unsafe { (p as *mut u32).add(1).write(b.len() as u32) };
            b.push(user);
        }
    });
    user
}

/// A block's (heap, size), if `p` is one.
fn block(p: usize) -> Option<(usize, usize)> {
    if p < HDR {
        return None;
    }
    let h = (p - HDR) as *const u32;
    unsafe { (h.read() & 0xffff_0000 == HEAP_MAGIC).then(|| (h.read() as usize & 0xffff, h.add(2).read() as usize)) }
}

/// The bytes allocated for a block (its size, or more after a shrinking
/// HeapReAlloc).
fn capacity(p: usize) -> usize {
    unsafe { ((p - HDR) as *const u32).add(3).read() as usize }
}

fn heap_free(p: usize) -> bool {
    let Some((i, _)) = block(p) else { return false };
    let n = capacity(p);
    // Its place in the list is in its header, and the last block takes it.
    // (Programs have hundreds of thousands of blocks: Sublime Text.)
    let mine = HEAPS.with(|hs| {
        let Some(Some(b)) = hs.get_mut(i) else { return false };
        let k = unsafe { ((p - HDR) as *const u32).add(1).read() } as usize;
        if b.get(k) != Some(&p) {
            return false;
        }
        b.swap_remove(k);
        if let Some(&moved) = b.get(k) {
            unsafe { ((moved - HDR) as *mut u32).add(1).write(k as u32) };
        }
        true
    });
    if !mine {
        return false;
    }
    unsafe {
        ((p - HDR) as *mut u32).write(0);
        alloc::alloc::dealloc((p - HDR) as *mut u8, layout(n));
    }
    true
}

static PROCESS_HEAP: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetProcessHeap() -> usize {
    let h = PROCESS_HEAP.load(core::sync::atomic::Ordering::Acquire);
    if h != 0 {
        return crate::handle(h);
    }
    let h = HeapCreate(0, 0, 0);
    match PROCESS_HEAP.compare_exchange(0, h as u32, core::sync::atomic::Ordering::AcqRel, core::sync::atomic::Ordering::Acquire) {
        Ok(_) => h,
        Err(x) => crate::handle(x),
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetProcessHeaps(n: u32, out: *mut usize) -> u32 {
    if n >= 1 && !out.is_null() {
        unsafe { *out = GetProcessHeap() };
    }
    1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn HeapCreate(flags: u32, _initial: usize, _max: usize) -> usize {
    let h = HEAPS.with(|hs| {
        let i = match hs.iter().position(|x| x.is_none()) {
            Some(i) => {
                hs[i] = Some(Vec::new());
                i
            }
            None => {
                hs.push(Some(Vec::new()));
                hs.len() - 1
            }
        };
        heap_handle(i)
    });
    if flags & HEAP_CREATE_ENABLE_EXECUTE != 0 {
        EXEC_HEAPS.with(|e| e.extend(heap_index(h)));
    }
    crate::handle(h)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn HeapDestroy(h: u32) -> i32 {
    let Some(i) = heap_index(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    if h == PROCESS_HEAP.load(core::sync::atomic::Ordering::Acquire) {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let blocks = HEAPS.with(|hs| hs.get_mut(i).and_then(|x| x.take()));
    let Some(blocks) = blocks else { return fail(err::INVALID_HANDLE, FALSE) };
    EXEC_HEAPS.with(|e| e.retain(|&x| x != i));
    for p in blocks {
        if block(p).is_some() {
            let n = capacity(p);
            unsafe {
                ((p - HDR) as *mut u32).write(0);
                alloc::alloc::dealloc((p - HDR) as *mut u8, layout(n));
            }
        }
    }
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn HeapAlloc(h: u32, flags: u32, n: usize) -> usize {
    let Some(i) = heap_index(h) else { return fail(err::INVALID_HANDLE, 0) };
    let p = heap_alloc(i, n as usize, flags & HEAP_ZERO_MEMORY != 0);
    if p == 0 {
        let _ = HEAP_GENERATE_EXCEPTIONS;
        return fail(err::NOT_ENOUGH_MEMORY, 0);
    }
    p
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn HeapFree(_h: u32, _flags: u32, p: usize) -> i32 {
    if p == 0 {
        return TRUE;
    }
    if heap_free(p) { TRUE } else { fail(err::INVALID_PARAMETER, FALSE) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn HeapReAlloc(h: u32, flags: u32, p: usize, n: usize) -> usize {
    let Some((_, old)) = block(p) else { return fail(err::INVALID_PARAMETER, 0) };
    // A block that still fits stays where it is, as on Windows: Office
    // 97's MSSETUP shrinks its INF buffer with GlobalReAlloc and keeps
    // its end pointer.
    if n as usize <= capacity(p) {
        if flags & HEAP_ZERO_MEMORY != 0 && n as usize > old {
            unsafe { core::ptr::write_bytes((p as usize + old) as *mut u8, 0, n as usize - old) };
        }
        unsafe { ((p - HDR) as *mut u32).add(2).write(n as u32) };
        return p;
    }
    if flags & HEAP_REALLOC_IN_PLACE_ONLY != 0 {
        return fail(err::NOT_ENOUGH_MEMORY, 0);
    }
    let q = HeapAlloc(h, flags, n);
    if q == 0 {
        return 0;
    }
    unsafe { core::ptr::copy_nonoverlapping(p as *const u8, q as *mut u8, old.min(n as usize)) };
    heap_free(p);
    q
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn HeapSize(_h: u32, _flags: u32, p: usize) -> usize {
    match block(p) {
        Some((_, n)) => (n as u32) as usize,
        None => fail(err::INVALID_PARAMETER, usize::MAX),
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn HeapValidate(_h: u32, _flags: u32, p: usize) -> i32 {
    (p == 0 || block(p).is_some()) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn HeapCompact(_h: u32, _flags: u32) -> usize {
    0x10_0000
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn HeapLock(_h: u32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn HeapUnlock(_h: u32) -> i32 {
    TRUE
}

// GlobalAlloc / LocalAlloc: GMEM_ZEROINIT (0x40) = LMEM_ZEROINIT.
//
// A fixed block's handle is its address. A moveable one's
// (GMEM_MOVEABLE) is the address of a 16-byte cell plus 4 (heap blocks
// are 16-aligned, so it is never one): the cell holds the block's
// address, which GlobalReAlloc may change while the handle stays, and
// its lock count. A moveable block of 0 bytes has no memory (a
// discarded one, as on Windows) until GlobalReAlloc gives it some.

const GMEM_MOVEABLE: u32 = 0x02;
const GMEM_MODIFY: u32 = 0x80;
const MOVE_MAGIC: u32 = 0x4d48_3257; // "W2HM"

/// The moveable blocks' handles.
static MOVEABLE: Global<Vec<usize>> = Global::new(Vec::new());

/// A moveable block's cell: its handle is the cell's address plus 4.
#[repr(C)]
struct Cell {
    magic: u32,
    locks: u32,
    data: usize,
}

fn cell(h: usize) -> Option<*mut Cell> {
    if h & 0xf != 4 || !MOVEABLE.with(|m| m.contains(&h)) {
        return None;
    }
    let c = (h - 4) as *mut Cell;
    (unsafe { (*c).magic } == MOVE_MAGIC).then_some(c)
}

fn zero_flag(flags: u32) -> u32 {
    if flags & 0x40 != 0 { HEAP_ZERO_MEMORY } else { 0 }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GlobalAlloc(flags: u32, n: usize) -> usize {
    if flags & GMEM_MOVEABLE == 0 {
        return HeapAlloc(GetProcessHeap() as u32, zero_flag(flags), n.max(1));
    }
    let data = if n == 0 { 0 } else { HeapAlloc(GetProcessHeap() as u32, zero_flag(flags), n) };
    if n != 0 && data == 0 {
        return 0;
    }
    let c = unsafe { alloc::alloc::alloc_zeroed(Layout::from_size_align(16, 16).unwrap()) } as *mut Cell;
    if c.is_null() {
        if data != 0 {
            heap_free(data);
        }
        return fail(err::NOT_ENOUGH_MEMORY, 0);
    }
    unsafe {
        c.write(Cell { magic: MOVE_MAGIC, locks: 0, data });
    }
    let h = c as usize + 4;
    MOVEABLE.with(|m| m.push(h));
    h
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GlobalReAlloc(h: usize, n: usize, flags: u32) -> usize {
    // GMEM_MODIFY: only the flags change.
    if flags & GMEM_MODIFY != 0 {
        return h;
    }
    if let Some(c) = cell(h) {
        let data = unsafe { (*c).data };
        let nd = match (data, n) {
            (0, 0) => 0,
            (0, _) => HeapAlloc(GetProcessHeap() as u32, zero_flag(flags), n),
            (d, 0) => {
                heap_free(d);
                0
            }
            (d, _) => HeapReAlloc(GetProcessHeap() as u32, zero_flag(flags), d, n),
        };
        if n != 0 && nd == 0 {
            return 0;
        }
        unsafe { (*c).data = nd };
        return h;
    }
    HeapReAlloc(GetProcessHeap() as u32, zero_flag(flags), h, n.max(1))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GlobalFree(h: usize) -> usize {
    if let Some(c) = cell(h) {
        let data = unsafe { (*c).data };
        if data != 0 {
            heap_free(data);
        }
        MOVEABLE.with(|m| m.retain(|&x| x != h));
        unsafe {
            (*c).magic = 0;
            alloc::alloc::dealloc(c as *mut u8, Layout::from_size_align(16, 16).unwrap());
        }
        return 0;
    }
    if h == 0 || heap_free(h) { 0 } else { fail(err::INVALID_HANDLE, h) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GlobalLock(h: usize) -> usize {
    match cell(h) {
        Some(c) => unsafe {
            let data = (*c).data;
            if data != 0 {
                (*c).locks += 1;
            }
            data
        },
        None => h,
    }
}

/// GlobalUnlock: TRUE while a moveable block stays locked, else FALSE
/// (with no error, as Windows' when the count reaches 0).
#[unsafe(no_mangle)]
pub extern "stdcall" fn GlobalUnlock(h: usize) -> i32 {
    match cell(h) {
        Some(c) => unsafe {
            let n = (*c).locks;
            if n == 0 {
                return fail(err::NOT_LOCKED, FALSE);
            }
            (*c).locks = n - 1;
            crate::set_error(0);
            if n > 1 { TRUE } else { FALSE }
        },
        None => TRUE,
    }
}

/// GlobalHandle: the handle of a block's address (a moveable block's
/// handle for its address).
#[unsafe(no_mangle)]
pub extern "stdcall" fn GlobalHandle(p: usize) -> usize {
    if p != 0 {
        let h = MOVEABLE.with(|m| m.iter().copied().find(|&h| unsafe { (*((h - 4) as *const Cell)).data } == p));
        if let Some(h) = h {
            return h;
        }
    }
    p
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GlobalSize(h: usize) -> usize {
    let p = match cell(h) {
        Some(c) => unsafe { (*c).data },
        None => h,
    };
    block(p).map_or(0, |(_, n)| (n as u32) as usize)
}

/// GlobalFlags: a moveable block's lock count, GMEM_DISCARDED (0x4000)
/// for one with no memory.
#[unsafe(no_mangle)]
pub extern "stdcall" fn GlobalFlags(h: usize) -> u32 {
    match cell(h) {
        Some(c) => unsafe {
            let locks = (*c).locks.min(0xff);
            locks | if (*c).data == 0 { 0x4000 } else { 0 }
        },
        None => 0,
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LocalAlloc(flags: u32, n: usize) -> usize {
    GlobalAlloc(flags, n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LocalReAlloc(h: usize, n: usize, flags: u32) -> usize {
    GlobalReAlloc(h, n, flags)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LocalFree(h: usize) -> usize {
    GlobalFree(h)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LocalLock(h: usize) -> usize {
    GlobalLock(h)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LocalUnlock(h: usize) -> i32 {
    GlobalUnlock(h)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LocalSize(h: usize) -> usize {
    GlobalSize(h)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LocalHandle(p: usize) -> usize {
    GlobalHandle(p)
}

/// MEMORYSTATUS.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GlobalMemoryStatus(m: *mut u32) {
    let s = memory_status();
    unsafe {
        *m = (8 + 6 * size_of::<usize>()) as u32;
        *m.add(1) = s[1];
        for (i, &v) in s[2..].iter().enumerate() {
            *(m.add(2) as *mut usize).add(i) = v as usize;
        }
    }
}

/// MEMORYSTATUS as a 32-bit program has it.
pub fn memory_status() -> [u32; 8] {
    let mut v = [0u32; 3];
    // QSV_TOTPHYSMEM 17, QSV_TOTRESMEM 18, QSV_TOTAVAILMEM 19.
    unsafe { os2::DosQuerySysInfo(17, 19, v.as_mut_ptr(), 12) };
    let total = v[0];
    let avail = v[2].min(total);
    let _ = (HEAP_NO_SERIALIZE, PAG_COMMIT);
    let load = if total != 0 { 100 - (avail as u64 * 100 / total as u64) as u32 } else { 0 };
    [32, load, total, avail, total, avail, 0x7ffe_0000, 0x6000_0000]
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsBadStringPtrW(a: usize, max: usize) -> i32 {
    let mut p = a;
    let mut n = 0;
    while n < max {
        if !accessible(p, 2, PAG_READ) {
            return TRUE;
        }
        if unsafe { (p as *const u16).read_unaligned() } == 0 {
            return FALSE;
        }
        p += 2;
        n += 1;
    }
    FALSE
}

/// The "huge" forms (16-bit Windows' over 64K) are the same on Win32.
#[unsafe(no_mangle)]
pub extern "stdcall" fn IsBadHugeReadPtr(a: usize, n: usize) -> i32 {
    IsBadReadPtr(a, n)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsBadHugeWritePtr(a: usize, n: usize) -> i32 {
    IsBadWritePtr(a, n)
}
