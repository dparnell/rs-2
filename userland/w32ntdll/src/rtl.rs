//! NTDLL's run-time functions that KERNEL32 forwards to or programs take
//! from NTDLL: interlocked lists, bitmaps, counted strings, the stack
//! walk, the version mask, and NtQuerySystemInformation's few classes.

use core::sync::atomic::{AtomicU64, Ordering};

use crate::{teb, teb_u32};

unsafe extern "C" {
    #[link_name = "DOSCALLS.348"]
    fn DosQuerySysInfo(first: u32, last: u32, buf: *mut u32, n: u32) -> u32;
}

const STATUS_NOT_IMPLEMENTED: u32 = 0xC000_0002;
const STATUS_INVALID_INFO_CLASS: u32 = 0xC000_0003;
const STATUS_INFO_LENGTH_MISMATCH: u32 = 0xC000_0004;

// ---- Interlocked singly linked lists ----
//
// SLIST_HEADER is eight bytes: the first entry, the depth (16 bits) and a
// count of pushes (16 bits) that keeps a pop from taking a list that has
// changed and changed back.

fn slist<'a>(h: *mut u64) -> &'a AtomicU64 {
    unsafe { AtomicU64::from_ptr(h) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlInitializeSListHead(h: *mut u64) {
    slist(h).store(0, Ordering::Release);
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlInterlockedPushEntrySList(h: *mut u64, entry: *mut u32) -> u32 {
    let l = slist(h);
    let mut old = l.load(Ordering::Acquire);
    loop {
        unsafe { entry.write_volatile(old as u32) };
        let depth = (old >> 32) as u16;
        let seq = (old >> 48) as u16;
        let new = entry as u32 as u64 | (depth.wrapping_add(1) as u64) << 32 | (seq.wrapping_add(1) as u64) << 48;
        match l.compare_exchange_weak(old, new, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return old as u32,
            Err(o) => old = o,
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlInterlockedPopEntrySList(h: *mut u64) -> u32 {
    let l = slist(h);
    let mut old = l.load(Ordering::Acquire);
    loop {
        let first = old as u32;
        if first == 0 {
            return 0;
        }
        // (An entry another thread has popped and used is still readable;
        // the exchange then fails.)
        let next = unsafe { (first as *const u32).read_volatile() };
        let depth = (old >> 32) as u16;
        let new = next as u64 | (depth.wrapping_sub(1) as u64) << 32 | old & 0xffff_0000_0000_0000;
        match l.compare_exchange_weak(old, new, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return first,
            Err(o) => old = o,
        }
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlInterlockedFlushSList(h: *mut u64) -> u32 {
    let l = slist(h);
    let mut old = l.load(Ordering::Acquire);
    loop {
        match l.compare_exchange_weak(old, old & 0xffff_0000_0000_0000, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return old as u32,
            Err(o) => old = o,
        }
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlQueryDepthSList(h: *mut u64) -> u32 {
    (slist(h).load(Ordering::Acquire) >> 32) as u16 as u32
}

// ---- The stack ----

/// RtlCaptureStackBackTrace(skip, n, out, hash): the return addresses of
/// the callers, along the EBP chain.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlCaptureStackBackTrace(skip: u32, n: u32, out: *mut u32, hash: *mut u32) -> u32 {
    let mut ebp: u32;
    unsafe { core::arch::asm!("mov {}, ebp", out(reg) ebp, options(nomem, nostack)) };
    let base = unsafe { teb_u32(teb::STACK_BASE) };
    let (mut got, mut sum, mut i) = (0u32, 0u32, 0u32);
    while got < n && ebp & 3 == 0 && ebp != 0 && ebp < base.saturating_sub(8) {
        let (next, ret) = unsafe { ((ebp as *const u32).read(), (ebp as *const u32).add(1).read()) };
        if ret < 0x10000 {
            break;
        }
        if i >= skip {
            unsafe { out.add(got as usize).write(ret) };
            sum = sum.wrapping_add(ret);
            got += 1;
        }
        i += 1;
        if next <= ebp {
            break;
        }
        ebp = next;
    }
    if !hash.is_null() {
        unsafe { *hash = sum };
    }
    got
}

// ---- Versions ----

/// VerSetConditionMask: three bits of condition per type bit.
#[unsafe(no_mangle)]
pub extern "stdcall" fn VerSetConditionMask(mask: u64, ty: u32, cond: u32) -> u64 {
    let cond = (cond & 7) as u64;
    (0..8).filter(|i| ty & (1 << i) != 0).fold(mask, |m, i| m | cond << (i * 3)) | 1 << 63
}

// ---- Counted strings ----

/// UNICODE_STRING and ANSI_STRING: length and size in bytes, the text.
#[repr(C)]
pub struct Counted {
    len: u16,
    max: u16,
    text: u32,
}

impl Counted {
    /// The text of a UNICODE_STRING, with a NUL after it.
    pub unsafe fn wide(&self) -> alloc::vec::Vec<u16> {
        let p = self.text as *const u16;
        (0..self.len as usize / 2).map(|i| unsafe { p.add(i).read_unaligned() }).chain([0]).collect()
    }
    /// An ANSI_STRING's.
    pub unsafe fn bytes(&self) -> alloc::vec::Vec<u8> {
        let p = self.text as *const u8;
        (0..self.len as usize).map(|i| unsafe { p.add(i).read() }).chain([0]).collect()
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlInitUnicodeString(s: *mut Counted, text: *const u16) {
    let mut n = 0usize;
    if !text.is_null() {
        while n < 0x7ffe && unsafe { text.add(n).read_unaligned() } != 0 {
            n += 1;
        }
    }
    let max = if text.is_null() { 0 } else { n as u16 * 2 + 2 };
    unsafe { s.write(Counted { len: n as u16 * 2, max, text: text as u32 }) };
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlInitAnsiString(s: *mut Counted, text: *const u8) {
    let mut n = 0usize;
    if !text.is_null() {
        while n < 0xfffe && unsafe { text.add(n).read() } != 0 {
            n += 1;
        }
    }
    let max = if text.is_null() { 0 } else { n as u16 + 1 };
    unsafe { s.write(Counted { len: n as u16, max, text: text as u32 }) };
}

// ---- Bitmaps ----

/// RTL_BITMAP.
#[repr(C)]
pub struct Bitmap {
    bits: u32,
    buf: *mut u32,
}

impl Bitmap {
    fn get(&self, i: u32) -> bool {
        unsafe { self.buf.add(i as usize / 32).read() >> (i % 32) & 1 != 0 }
    }
    fn put(&self, i: u32, v: bool) {
        unsafe {
            let p = self.buf.add(i as usize / 32);
            if v {
                *p |= 1 << (i % 32);
            } else {
                *p &= !(1 << (i % 32));
            }
        }
    }
    fn find(&self, n: u32, hint: u32, v: bool) -> Option<u32> {
        if n == 0 {
            return Some(hint & !7);
        }
        let from = |start: u32, end: u32| {
            let mut run = 0;
            for i in start..end {
                run = if self.get(i) == v { run + 1 } else { 0 };
                if run == n {
                    return Some(i + 1 - n);
                }
            }
            None
        };
        let hint = if hint < self.bits { hint } else { 0 };
        from(hint, self.bits).or_else(|| from(0, (hint + n).min(self.bits)))
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlInitializeBitMap(m: *mut Bitmap, buf: *mut u32, bits: u32) {
    unsafe { m.write(Bitmap { bits, buf }) };
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlSetBits(m: &Bitmap, start: u32, n: u32) {
    (start..start + n).for_each(|i| m.put(i, true));
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlClearBits(m: &Bitmap, start: u32, n: u32) {
    (start..start + n).for_each(|i| m.put(i, false));
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlSetAllBits(m: &Bitmap) {
    (0..m.bits.div_ceil(32)).for_each(|i| unsafe { m.buf.add(i as usize).write(u32::MAX) });
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlClearAllBits(m: &Bitmap) {
    (0..m.bits.div_ceil(32)).for_each(|i| unsafe { m.buf.add(i as usize).write(0) });
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlFindClearBits(m: &Bitmap, n: u32, hint: u32) -> u32 {
    m.find(n, hint, false).unwrap_or(u32::MAX)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlFindClearBitsAndSet(m: &Bitmap, n: u32, hint: u32) -> u32 {
    let at = m.find(n, hint, false).unwrap_or(u32::MAX);
    if at != u32::MAX {
        (at..at + n).for_each(|i| m.put(i, true));
    }
    at
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlAreBitsSet(m: &Bitmap, start: u32, n: u32) -> u32 {
    (n != 0 && start + n <= m.bits && (start..start + n).all(|i| m.get(i))) as u32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlAreBitsClear(m: &Bitmap, start: u32, n: u32) -> u32 {
    (n != 0 && start + n <= m.bits && (start..start + n).all(|i| !m.get(i))) as u32
}

// ---- The system ----

fn sysinfo(i: u32) -> u32 {
    let mut v = 0;
    unsafe { DosQuerySysInfo(i, i, &mut v, 4) };
    v
}

/// NtQuerySystemInformation: the basic information (0) and the
/// processors' times (8: idle all the time, which rs2 does not count).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtQuerySystemInformation(class: u32, buf: *mut u32, n: u32, ret: *mut u32) -> u32 {
    // QSV_NUMPROCESSORS 26, QSV_TOTPHYSMEM 17, QSV_MS_COUNT 14
    let cpus = sysinfo(26).clamp(1, 32);
    let mut out = [0u32; 12 * 32];
    let len = match class {
        0 => {
            let pages = sysinfo(17) / 0x1000;
            out[..11].copy_from_slice(&[0, 156_250, 0x1000, pages, 1, pages, 0x10000, 0x10000, 0x7ffe_ffff, (1u64 << cpus).wrapping_sub(1) as u32, cpus]);
            44
        }
        8 => {
            let t = sysinfo(14) as u64 * 10_000;
            for c in out.chunks_exact_mut(12).take(cpus as usize) {
                c[..4].copy_from_slice(&[t as u32, (t >> 32) as u32, t as u32, (t >> 32) as u32]);
            }
            (48 * cpus).min(if n >= 48 { n / 48 * 48 } else { u32::MAX })
        }
        _ => return STATUS_INVALID_INFO_CLASS,
    };
    if !ret.is_null() {
        unsafe { *ret = len };
    }
    if n < len {
        return STATUS_INFO_LENGTH_MISMATCH;
    }
    unsafe { core::ptr::copy_nonoverlapping(out.as_ptr() as *const u8, buf as *mut u8, len as usize) };
    0
}

/// NtQueryInformationProcess, NtQueryInformationThread: nothing known.
#[unsafe(no_mangle)]
pub extern "stdcall" fn NtQueryInformationProcess(_h: u32, _class: u32, _buf: u32, _n: u32, _ret: u32) -> u32 {
    STATUS_NOT_IMPLEMENTED
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn NtQueryInformationThread(_h: u32, _class: u32, _buf: u32, _n: u32, _ret: u32) -> u32 {
    STATUS_NOT_IMPLEMENTED
}

// ---- Debugging ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn DbgBreakPoint() {
    unsafe { core::arch::asm!("int3") };
}

/// DbgPrint, DbgPrintEx: the format alone to the kernel log.
#[unsafe(no_mangle)]
pub extern "C" fn DbgPrint(format: *const u8) -> u32 {
    unsafe { crate::Rs2DebugTrace(format) };
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn DbgPrintEx(_component: u32, _level: u32, format: *const u8) -> u32 {
    unsafe { crate::Rs2DebugTrace(format) };
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DbgPrompt(_prompt: *const u8, _response: *mut u8, _n: u32) -> u32 {
    0
}

// ---- The heap (KERNEL32's) ----

unsafe extern "stdcall" {
    #[link_name = "W32KERN.HeapAlloc"]
    fn HeapAlloc(heap: u32, flags: u32, n: u32) -> u32;
    #[link_name = "W32KERN.HeapReAlloc"]
    fn HeapReAlloc(heap: u32, flags: u32, p: u32, n: u32) -> u32;
    #[link_name = "W32KERN.HeapFree"]
    fn HeapFree(heap: u32, flags: u32, p: u32) -> i32;
    #[link_name = "W32KERN.HeapSize"]
    fn HeapSize(heap: u32, flags: u32, p: u32) -> u32;
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlAllocateHeap(heap: u32, flags: u32, n: u32) -> u32 {
    unsafe { HeapAlloc(heap, flags, n) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlReAllocateHeap(heap: u32, flags: u32, p: u32, n: u32) -> u32 {
    unsafe { HeapReAlloc(heap, flags, p, n) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlFreeHeap(heap: u32, flags: u32, p: u32) -> i32 {
    unsafe { HeapFree(heap, flags, p) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlSizeHeap(heap: u32, flags: u32, p: u32) -> u32 {
    unsafe { HeapSize(heap, flags, p) }
}

// ---- Calls for the system's shutdown (setup engines): not done here ----

const STATUS_ACCESS_DENIED: u32 = 0xC000_0022;

/// Programs do not shut rs2 down so.
#[unsafe(no_mangle)]
pub extern "stdcall" fn NtShutdownSystem(_action: u32) -> u32 {
    STATUS_ACCESS_DENIED
}

/// The one user has every privilege.
#[unsafe(no_mangle)]
pub extern "stdcall" fn NtAdjustPrivilegesToken(_token: u32, _all: u32, _new: u32, _n: u32, _old: u32, _need: u32) -> u32 {
    0
}
