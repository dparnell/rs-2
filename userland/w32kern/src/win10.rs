//! What a current Chromium takes from KERNEL32 for granted: the
//! processors' layout, cycle times, locales by name, power requests, hints
//! about memory.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::text::to_wide;
use crate::vista::GetActiveProcessorCount;
use crate::{err, fail, handles, FALSE, TRUE};

// ---- Processors ----

/// Every processor's bit (one group).
fn all() -> usize {
    let n = unsafe { GetActiveProcessorCount(0) };
    if n >= usize::BITS { usize::MAX } else { (1 << n) - 1 }
}

/// (Level, size, shared by all) of the caches told of: usual ones, since a
/// program only sizes its blocks and threads by them.
const CACHES: [(u8, u32, u32, bool); 4] = [(1, 32 << 10, 1, false), (1, 32 << 10, 2, false), (2, 1 << 20, 0, false), (3, 8 << 20, 0, true)];

/// The list, or the size it needs with ERROR_INSUFFICIENT_BUFFER.
unsafe fn give(v: &[u8], buf: *mut u8, len: *mut u32) -> i32 {
    unsafe {
        let room = *len as usize;
        *len = v.len() as u32;
        if room < v.len() || buf.is_null() {
            return fail(err::INSUFFICIENT_BUFFER, FALSE);
        }
        core::ptr::copy_nonoverlapping(v.as_ptr(), buf, v.len());
    }
    TRUE
}

/// SYSTEM_LOGICAL_PROCESSOR_INFORMATION: the mask, the relationship and 16
/// bytes about it. Every processor is a core.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetLogicalProcessorInformation(buf: *mut u8, len: *mut u32) -> i32 {
    let mut v: Vec<u8> = Vec::new();
    let mut put = |mask: usize, rel: u32, about: [u32; 4]| {
        v.extend_from_slice(&mask.to_le_bytes());
        v.extend_from_slice(&rel.to_le_bytes());
        v.resize(v.len().next_multiple_of(8), 0);
        about.iter().for_each(|w| v.extend_from_slice(&w.to_le_bytes()));
    };
    let n = all().count_ones();
    let cache = |c: &(u8, u32, u32, bool)| [c.0 as u32 | 8 << 8 | 64 << 16, c.1, c.2, 0];
    for i in 0..n {
        put(1 << i, 0, [0; 4]);
        CACHES.iter().filter(|c| !c.3).for_each(|c| put(1 << i, 2, cache(c)));
    }
    CACHES.iter().filter(|c| c.3).for_each(|c| put(all(), 2, cache(c)));
    put(all(), 1, [0; 4]);
    put(all(), 3, [0; 4]);
    unsafe { give(&v, buf, len) }
}

/// The same as SYSTEM_LOGICAL_PROCESSOR_INFORMATION_EX of a relationship,
/// or of all (0xffff).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetLogicalProcessorInformationEx(which: u32, buf: *mut u8, len: *mut u32) -> i32 {
    let mut v: Vec<u8> = Vec::new();
    let n = all().count_ones();
    // The relationship and size, what is said of it, then the group's mask.
    let mut put = |rel: u32, about: &[u8], mask: usize| {
        if which != rel && which != 0xffff {
            return;
        }
        let at = v.len();
        v.extend_from_slice(&rel.to_le_bytes());
        v.extend_from_slice(&[0; 4]);
        v.extend_from_slice(about);
        v.extend_from_slice(&mask.to_le_bytes());
        if rel != 4 {
            v.extend_from_slice(&[0; 8]);
        }
        let size = (v.len() - at) as u32;
        v[at + 4..at + 8].copy_from_slice(&size.to_le_bytes());
    };
    let mut one = [0u8; 24];
    one[22] = 1; // GroupCount
    for i in 0..n {
        put(0, &one, 1 << i);
    }
    put(1, &one, all());
    let cache = |c: &(u8, u32, u32, bool)| {
        let mut b = [0u8; 32];
        b[0] = c.0;
        b[1] = 8;
        b[2] = 64;
        b[4..8].copy_from_slice(&c.1.to_le_bytes());
        b[8] = c.2 as u8;
        b[30] = 1;
        b
    };
    for c in &CACHES {
        if c.3 {
            put(2, &cache(c), all());
        } else {
            (0..n).for_each(|i| put(2, &cache(c), 1 << i));
        }
    }
    put(3, &one, all());
    // GROUP_RELATIONSHIP and its one PROCESSOR_GROUP_INFO.
    let mut g = [0u8; 64];
    (g[0], g[2], g[24], g[25]) = (1, 1, n as u8, n as u8);
    put(4, &g, all());
    unsafe { give(&v, buf, len) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetMaximumProcessorCount(group: u32) -> u32 {
    unsafe { GetActiveProcessorCount(group) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetMaximumProcessorGroupCount() -> u16 {
    1
}

/// GROUP_AFFINITY: every processor, group 0.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetThreadGroupAffinity(_h: u32, a: *mut [usize; 2]) -> i32 {
    unsafe { core::ptr::write_bytes(a.cast::<u8>(), 0, size_of::<usize>() + 8) };
    unsafe { *a.cast::<usize>() = all() };
    TRUE
}

/// (The scheduler's boost is not the program's to turn off.)
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetThreadPriorityBoost(_h: u32, off: *mut i32) -> i32 {
    unsafe { *off = FALSE };
    TRUE
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetThreadPriorityBoost(_h: u32, _off: i32) -> i32 {
    TRUE
}

/// Cycles of the time stamp counter in `t` (100 ns).
fn cycles(t: u64) -> u64 {
    // Per 1024 * 100 ns.
    static RATE: AtomicU64 = AtomicU64::new(0);
    let mut r = RATE.load(Ordering::Relaxed);
    if r == 0 {
        #[cfg(target_arch = "x86")]
        use core::arch::x86::_rdtsc;
        #[cfg(target_arch = "x86_64")]
        use core::arch::x86_64::_rdtsc;
        let now = || {
            let mut t = 0u64;
            unsafe { crate::win8::QueryUnbiasedInterruptTime(&mut t) };
            (t, unsafe { _rdtsc() })
        };
        let from = now();
        let mut to = now();
        while to.0 - from.0 < 20_000 {
            to = now();
        }
        r = ((to.1.wrapping_sub(from.1) as u128 * 1024 / (to.0 - from.0) as u128) as u64).max(1);
        RATE.store(r, Ordering::Relaxed);
    }
    (t as u128 * r as u128 / 1024) as u64
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn QueryThreadCycleTime(h: u32, c: *mut u64) -> i32 {
    let tid = crate::win8::GetThreadId(h);
    match (tid != 0).then(|| crate::win8::thread_time(crate::shared::pid(), tid)).flatten() {
        Some(t) => unsafe {
            *c = cycles(t);
            TRUE
        },
        None => fail(err::INVALID_HANDLE, FALSE),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn QueryProcessCycleTime(h: u32, c: *mut u64) -> i32 {
    match crate::win8::times_of(crate::process::GetProcessId(h)) {
        Some((_, t)) => unsafe {
            *c = cycles(t);
            TRUE
        },
        None => fail(err::INVALID_HANDLE, FALSE),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn QueryUnbiasedInterruptTimePrecise(t: *mut u64) {
    unsafe { crate::win8::QueryUnbiasedInterruptTime(t) };
}

// ---- Processes, power ----

/// Nothing set is told: all zero.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetProcessInformation(_h: u32, _class: u32, buf: *mut u8, n: u32) -> i32 {
    unsafe { core::ptr::write_bytes(buf, 0, n as usize) };
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CheckRemoteDebuggerPresent(_h: u32, p: *mut i32) -> i32 {
    unsafe { *p = FALSE };
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn QueryFullProcessImageNameA(h: u32, native: u32, buf: *mut u8, n: *mut u32) -> i32 {
    let mut w = [0u16; 520];
    let mut got = 520;
    unsafe {
        if crate::win8::QueryFullProcessImageNameW(h, native, w.as_mut_ptr(), &mut got) == FALSE {
            return FALSE;
        }
        let r = crate::text::WideCharToMultiByte(0, 0, w.as_ptr(), got as i32 + 1, buf, *n as i32, core::ptr::null(), core::ptr::null_mut());
        if r <= 0 {
            return FALSE;
        }
        *n = r as u32 - 1;
    }
    TRUE
}

/// Whether two handles are of one object.
#[unsafe(no_mangle)]
pub extern "stdcall" fn CompareObjectHandles(a: u32, b: u32) -> i32 {
    let same = a == b
        || match (handles::waitable(a), handles::waitable(b)) {
            (Some(x), Some(y)) => alloc::sync::Arc::ptr_eq(&x, &y),
            _ => false,
        };
    if same { TRUE } else { FALSE }
}

/// A power request keeps nothing awake here; it is an object to close.
#[unsafe(no_mangle)]
pub extern "stdcall" fn PowerCreateRequest(_reason: usize) -> usize {
    crate::sync::CreateEventW(0, TRUE, FALSE, core::ptr::null())
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn PowerSetRequest(_h: u32, _what: u32) -> i32 {
    TRUE
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn PowerClearRequest(_h: u32, _what: u32) -> i32 {
    TRUE
}
/// The state before: ES_CONTINUOUS.
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetThreadExecutionState(_flags: u32) -> u32 {
    0x8000_0000
}

/// FirmwareTypeUnknown.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetFirmwareType(t: *mut u32) -> i32 {
    unsafe { *t = 0 };
    TRUE
}

/// The session of the user at the screen: every process's.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WTSGetActiveConsoleSessionId() -> u32 {
    let mut s = 0;
    unsafe { crate::extra::ProcessIdToSessionId(crate::shared::pid(), &mut s) };
    s
}

// ---- Memory ----

/// Hints: the pages stay as they are.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DiscardVirtualMemory(_p: usize, _n: usize) -> u32 {
    0
}
#[unsafe(no_mangle)]
pub extern "stdcall" fn PrefetchVirtualMemory(_h: u32, _n: usize, _ranges: usize, _flags: u32) -> i32 {
    TRUE
}

/// PSAPI_WORKING_SET_EX_INFORMATION: every page asked about is there.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn K32QueryWorkingSetEx(_h: u32, pages: *mut [usize; 2], n: u32) -> i32 {
    for i in 0..n as usize / size_of::<[usize; 2]>() {
        unsafe { (*pages.add(i))[1] = 1 };
    }
    TRUE
}

/// PERFORMANCE_INFORMATION: ten sizes in pages, then the numbers of
/// handles, processes and threads.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn K32GetPerformanceInfo(p: *mut u8, cb: u32) -> i32 {
    const W: usize = size_of::<usize>();
    if (cb as usize) < 11 * W + 12 {
        return fail(err::INSUFFICIENT_BUFFER, FALSE);
    }
    // MEMORYSTATUSEX: length, load, then physical, page file: total, free.
    let mut m = [0u64; 8];
    m[0] = 64;
    unsafe {
        crate::extra::GlobalMemoryStatusEx(m.as_mut_ptr().cast());
        core::ptr::write_bytes(p, 0, cb as usize);
        *p.cast::<u32>() = cb;
        let v = p.add(W).cast::<usize>();
        let pages = |b: u64| (b >> 12) as usize;
        for (i, x) in [pages(m[3] - m[4].min(m[3])), pages(m[3]), pages(m[3] - m[4].min(m[3])), pages(m[1]), pages(m[2]), 0, 0, 0, 0, 0x1000].into_iter().enumerate() {
            v.add(i).write(x);
        }
    }
    TRUE
}

// ---- Locales by name ----
//
// The one locale is English (United States), as by number (text.rs).

unsafe fn name(buf: *mut u16, n: i32) -> i32 {
    let mut w = to_wide(b"en-US");
    w.push(0);
    if n != 0 {
        if buf.is_null() || (n as usize) < w.len() {
            return fail(err::INSUFFICIENT_BUFFER, 0);
        }
        unsafe { core::ptr::copy_nonoverlapping(w.as_ptr(), buf, w.len()) };
    }
    w.len() as i32
}

/// Whether a locale's name is English, or none (the user's).
unsafe fn english(p: *const u16) -> bool {
    if p.is_null() {
        return true;
    }
    unsafe { *p | 32 == b'e' as u16 && *p.add(1) | 32 == b'n' as u16 && matches!(*p.add(2), 0 | 0x2d) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LCIDToLocaleName(_lcid: u32, buf: *mut u16, n: i32, _flags: u32) -> i32 {
    unsafe { name(buf, n) }
}

/// LOCALE_INVARIANT for "", LOCALE_CUSTOM_UNSPECIFIED for what is not
/// English.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LocaleNameToLCID(p: *const u16, _flags: u32) -> u32 {
    match unsafe { (english(p), !p.is_null() && *p == 0) } {
        (true, _) => 0x409,
        (_, true) => 0x7f,
        _ => 0x1000,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn IsValidLocaleName(p: *const u16) -> i32 {
    if unsafe { !p.is_null() && (*p == 0 || english(p)) } { TRUE } else { FALSE }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ResolveLocaleName(_p: *const u16, buf: *mut u16, n: i32) -> i32 {
    unsafe { name(buf, n) }
}

/// The callback gets the name, flags (LOCALE_WINDOWS) and its parameter.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn EnumSystemLocalesEx(f: usize, _flags: u32, param: usize, _reserved: usize) -> i32 {
    if f == 0 {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let mut w = to_wide(b"en-US");
    w.push(0);
    let f: unsafe extern "stdcall" fn(*const u16, u32, usize) -> i32 = unsafe { core::mem::transmute(f) };
    unsafe { f(w.as_ptr(), 1, param) };
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetDateFormatEx(_l: usize, flags: u32, date: *const crate::time::SystemTime, pic: *const u16, buf: *mut u16, n: i32, _calendar: usize) -> i32 {
    unsafe { crate::datefmt::GetDateFormatW(0x409, flags, date, pic, buf, n) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetTimeFormatEx(_l: usize, flags: u32, time: *const crate::time::SystemTime, pic: *const u16, buf: *mut u16, n: i32) -> i32 {
    unsafe { crate::datefmt::GetTimeFormatW(0x409, flags, time, pic, buf, n) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetNumberFormatEx(_l: usize, flags: u32, v: *const u16, f: *const u32, buf: *mut u16, n: i32) -> i32 {
    unsafe { crate::datefmt::GetNumberFormatW(0x409, flags, v, f, buf, n) }
}
