//! NTDLL's run-time functions that KERNEL32 forwards to or programs take
//! from NTDLL: interlocked lists, bitmaps, counted strings, the stack
//! walk, the version mask, and NtQuerySystemInformation's few classes.

use crate::back_trace;

unsafe extern "C" {
    #[link_name = "DOSCALLS.348"]
    fn DosQuerySysInfo(first: u32, last: u32, buf: *mut u32, n: u32) -> u32;
}

const STATUS_NOT_IMPLEMENTED: u32 = 0xC000_0002;
const STATUS_INVALID_INFO_CLASS: u32 = 0xC000_0003;
const STATUS_INVALID_HANDLE: u32 = 0xC000_0008;
const STATUS_INFO_LENGTH_MISMATCH: u32 = 0xC000_0004;

// ---- Interlocked singly linked lists ----
//
// SLIST_HEADER: the first entry, the depth (16 bits) and a count of changes
// that keeps a pop from taking a list that has changed and changed back.
// Eight bytes for i386; sixteen (aligned) for x86-64, the depth and the
// count in the first eight.

#[cfg(target_arch = "x86")]
mod head {
    use core::sync::atomic::{AtomicU64, Ordering};
    pub type Raw = u64;

    pub unsafe fn load(h: *mut Raw) -> Raw {
        unsafe { AtomicU64::from_ptr(h) }.load(Ordering::Acquire)
    }
    pub unsafe fn swap(h: *mut Raw, old: Raw, new: Raw) -> Result<Raw, Raw> {
        unsafe { AtomicU64::from_ptr(h) }.compare_exchange(old, new, Ordering::AcqRel, Ordering::Acquire)
    }
    pub fn first(v: Raw) -> usize {
        v as u32 as usize
    }
    pub fn depth(v: Raw) -> u16 {
        (v >> 32) as u16
    }
    /// The next state: this first entry and depth.
    pub fn next(v: Raw, first: usize, depth: u16) -> Raw {
        first as u64 | (depth as u64) << 32 | (((v >> 48) as u16).wrapping_add(1) as u64) << 48
    }
}

#[cfg(target_arch = "x86_64")]
mod head {
    #[repr(C, align(16))]
    #[derive(Clone, Copy)]
    pub struct Raw(u64, u64);

    pub unsafe fn load(h: *mut Raw) -> Raw {
        // (Two halves of different times: the swap then fails.)
        unsafe { (*h.cast::<core::sync::atomic::AtomicU64>()).load(core::sync::atomic::Ordering::Acquire); h.read_volatile() }
    }
    pub unsafe fn swap(h: *mut Raw, old: Raw, new: Raw) -> Result<Raw, Raw> {
        let (mut a, mut d, ok): (u64, u64, u8);
        // RBX is the compiler's, and it may give RBX or BL to an operand
        // that it chooses: so none of them is left to it.
        unsafe {
            core::arch::asm!(
                "xchg rsi, rbx", "lock cmpxchg16b [rdi]", "mov rbx, rsi", "sete r8b",
                inout("rsi") new.0 => _, in("rdi") h, out("r8b") ok,
                in("rcx") new.1, inout("rax") old.0 => a, inout("rdx") old.1 => d, options(nostack)
            );
        }
        if ok != 0 { Ok(old) } else { Err(Raw(a, d)) }
    }
    pub fn first(v: Raw) -> usize {
        v.1 as usize
    }
    pub fn depth(v: Raw) -> u16 {
        v.0 as u16
    }
    pub fn next(v: Raw, first: usize, depth: u16) -> Raw {
        Raw((v.0 >> 16).wrapping_add(1) << 16 | depth as u64, first as u64)
    }
}

/// Change a list with `f(first, depth)`: the first entry it had.
unsafe fn change(h: *mut head::Raw, mut f: impl FnMut(usize, u16) -> Option<(usize, u16)>) -> usize {
    let mut old = unsafe { head::load(h) };
    loop {
        let (first, depth) = (head::first(old), head::depth(old));
        let Some((n, d)) = f(first, depth) else { return first };
        match unsafe { head::swap(h, old, head::next(old, n, d)) } {
            Ok(_) => return first,
            Err(o) => old = o,
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlInitializeSListHead(h: *mut head::Raw) {
    unsafe { core::ptr::write_bytes(h, 0, 1) };
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlInterlockedPushEntrySList(h: *mut head::Raw, entry: *mut usize) -> usize {
    unsafe {
        change(h, |first, depth| {
            entry.write_volatile(first);
            Some((entry as usize, depth.wrapping_add(1)))
        })
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlInterlockedPopEntrySList(h: *mut head::Raw) -> usize {
    // (An entry another thread has popped and used is still readable; the
    // swap then fails.)
    unsafe { change(h, |first, depth| (first != 0).then(|| ((first as *const usize).read_volatile(), depth.wrapping_sub(1)))) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlInterlockedFlushSList(h: *mut head::Raw) -> usize {
    unsafe { change(h, |first, _| (first != 0).then_some((0, 0))) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlQueryDepthSList(h: *mut head::Raw) -> u32 {
    head::depth(unsafe { head::load(h) }) as u32
}

// ---- The stack ----

/// RtlCaptureStackBackTrace(skip, n, out, hash): the return addresses of
/// the callers.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RtlCaptureStackBackTrace(skip: u32, n: u32, out: *mut usize, hash: *mut u32) -> u32 {
    let (mut got, mut sum, mut i) = (0u32, 0u32, 0u32);
    if n != 0 {
        back_trace(|ret| {
            if i >= skip {
                unsafe { out.add(got as usize).write(ret) };
                sum = sum.wrapping_add(ret as u32);
                got += 1;
            }
            i += 1;
            got < n
        });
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
    text: usize,
}

impl Counted {
    pub fn new(len: usize, max: usize, text: usize) -> Self {
        Counted { len: len as u16, max: max.min(0xffff) as u16, text }
    }
    /// How many bytes its text has room for.
    pub fn room(&self) -> usize {
        self.max as usize
    }
    /// Where its text is.
    pub fn pointer(&self) -> usize {
        self.text
    }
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
    unsafe { s.write(Counted { len: n as u16 * 2, max, text: text as usize }) };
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
    unsafe { s.write(Counted { len: n as u16, max, text: text as usize }) };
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

/// NtQuerySystemInformation: the basic information (0), the time (3) and the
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
        // SystemTimeOfDayInformation: when the system started and what
        // time it is. (boost::interprocess names its files after the first:
        // it is the same for all who ask, the first process's start.)
        3 => {
            let mut t = [0i64; 4];
            let mut now = 0i64;
            unsafe {
                let h = OpenProcess(0x1000, 0, 1);
                GetProcessTimes(h, &mut t[0], &mut t[1], &mut t[2], &mut t[3]);
                CloseHandle(h);
                GetSystemTimeAsFileTime(&mut now);
            }
            for (i, v) in [t[0], now].iter().enumerate() {
                out[2 * i] = *v as u32;
                out[2 * i + 1] = (*v >> 32) as u32;
            }
            48.min(n)
        }
        // SystemProcessInformation: W32KERN's, which has the process list.
        5 => return unsafe { Rs2W32SystemProcesses(buf as *mut u8, n, ret) },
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

unsafe extern "stdcall" {
    #[link_name = "W32KERN.Rs2W32SystemProcesses"]
    fn Rs2W32SystemProcesses(buf: *mut u8, n: u32, ret: *mut u32) -> u32;
    #[link_name = "W32KERN.OpenProcess"]
    fn OpenProcess(access: u32, inherit: i32, pid: u32) -> usize;
    #[link_name = "W32KERN.GetProcessTimes"]
    fn GetProcessTimes(h: usize, start: *mut i64, end: *mut i64, kernel: *mut i64, user: *mut i64) -> i32;
    #[link_name = "W32KERN.CloseHandle"]
    fn CloseHandle(h: usize) -> i32;
    #[link_name = "W32KERN.GetSystemTimeAsFileTime"]
    fn GetSystemTimeAsFileTime(t: *mut i64);
    #[link_name = "W32KERN.Rs2W32ParentProcess"]
    fn Rs2W32ParentProcess(pid: u32) -> u32;
    #[link_name = "W32KERN.GetProcessId"]
    fn GetProcessId(h: u32) -> u32;
    #[link_name = "W32KERN.GetExitCodeProcess"]
    fn GetExitCodeProcess(h: u32, code: *mut u32) -> i32;
}

/// The calling process's PEB, from its TEB.
fn own_peb() -> usize {
    let p: usize;
    #[cfg(target_arch = "x86")]
    unsafe {
        core::arch::asm!("mov {}, fs:[0x30]", out(reg) p)
    };
    #[cfg(target_arch = "x86_64")]
    unsafe {
        core::arch::asm!("mov {}, gs:[0x60]", out(reg) p)
    };
    p
}

/// NtQueryInformationProcess: the basic information (0: exit status, PEB,
/// affinity, priority, the process's and its parent's id), the debug port
/// (7) and whether it is a Wow64 process (26), both none. Another
/// process's PEB is not known: 0.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn NtQueryInformationProcess(h: u32, class: u32, buf: *mut usize, n: u32, ret: *mut u32) -> u32 {
    let words = match class {
        0 => 6,
        7 | 26 => 1,
        _ => return STATUS_INVALID_INFO_CLASS,
    };
    let len = words * size_of::<usize>();
    if n as usize != len {
        return STATUS_INFO_LENGTH_MISMATCH;
    }
    let mut out = [0usize; 6];
    if class == 0 {
        let pid = unsafe { GetProcessId(h) };
        let mut code = 0;
        if pid == 0 || unsafe { GetExitCodeProcess(h, &mut code) } == 0 {
            return STATUS_INVALID_HANDLE;
        }
        let peb = if h == u32::MAX { own_peb() } else { 0 };
        let cpus = (1usize << sysinfo(26).clamp(1, 31)) - 1;
        out = [code as usize, peb, cpus, 8, pid as usize, unsafe { Rs2W32ParentProcess(pid) } as usize];
    }
    unsafe {
        core::ptr::copy_nonoverlapping(out.as_ptr() as *const u8, buf as *mut u8, len);
        if !ret.is_null() {
            *ret = len as u32;
        }
    }
    0
}

/// NtQueryInformationThread: nothing known.
#[unsafe(no_mangle)]
pub extern "stdcall" fn NtQueryInformationThread(_h: u32, _class: u32, _buf: usize, _n: u32, _ret: usize) -> u32 {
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
    fn HeapAlloc(heap: usize, flags: u32, n: usize) -> usize;
    #[link_name = "W32KERN.HeapReAlloc"]
    fn HeapReAlloc(heap: usize, flags: u32, p: usize, n: usize) -> usize;
    #[link_name = "W32KERN.HeapFree"]
    fn HeapFree(heap: usize, flags: u32, p: usize) -> i32;
    #[link_name = "W32KERN.HeapSize"]
    fn HeapSize(heap: usize, flags: u32, p: usize) -> usize;
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlAllocateHeap(heap: usize, flags: u32, n: usize) -> usize {
    unsafe { HeapAlloc(heap, flags, n) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlReAllocateHeap(heap: usize, flags: u32, p: usize, n: usize) -> usize {
    unsafe { HeapReAlloc(heap, flags, p, n) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlFreeHeap(heap: usize, flags: u32, p: usize) -> i32 {
    unsafe { HeapFree(heap, flags, p) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn RtlSizeHeap(heap: usize, flags: u32, p: usize) -> usize {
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
