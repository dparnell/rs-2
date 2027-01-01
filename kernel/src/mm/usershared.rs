//! Windows' KUSER_SHARED_DATA: the page every Windows process has at
//! 0x7ffe0000, which the system writes and programs read without a call.
//! The Cygwin and MSYS2 runtime takes the time's bias from it, Go's runtime
//! the time itself. One page for all; a PE program gets it at its first
//! use of the address (task::user_exception).

use core::ptr::write_volatile;
use core::sync::atomic::{AtomicU64, Ordering};

use super::phys::{self, phys_to_virt};
use crate::loader::Format;
use crate::task::Process;

pub const BASE: u64 = 0x7ffe_0000;

/// The page's address, once there is one.
static PAGE: AtomicU64 = AtomicU64::new(0);

/// 1970 in FILETIME's units, 100 ns since 1601.
const UNIX: u64 = 116_444_736_000_000_000;

fn put<T>(p: u64, at: usize, v: T) {
    unsafe { write_volatile((phys_to_virt(p) as *mut u8).add(at) as *mut T, v) };
}

/// A KSYSTEM_TIME: a reader takes High1Time, LowPart and High2Time in this
/// order until both highs are the same.
fn time(p: u64, at: usize, v: u64) {
    put(p, at + 8, (v >> 32) as u32);
    put(p, at, v as u32);
    put(p, at + 4, (v >> 32) as u32);
}

fn make() -> Option<u64> {
    let p = phys::alloc()?;
    // TickCountMultiplier: a tick is a millisecond.
    put(p, 0x004, 1u32 << 24);
    // ImageNumberLow, ImageNumberHigh: AMD64.
    put(p, 0x02c, 0x8664_8664u32);
    for (i, c) in "C:\\WIN32".bytes().enumerate() {
        put(p, 0x030 + 2 * i, c as u16);
    }
    // NtBuildNumber, NtProductType (a workstation), valid,
    // NativeProcessorArchitecture, NtMajorVersion, NtMinorVersion.
    put(p, 0x260, 19045u32);
    put(p, 0x264, 1u32);
    put(p, 0x268, 1u8);
    put(p, 0x26a, 9u16);
    put(p, 0x26c, 10u32);
    // ProcessorFeatures: CMPXCHG8B, MMX, SSE, RDTSC, NX, SSE2.
    for f in [2, 3, 6, 8, 10, 12] {
        put(p, 0x274 + f, 1u8);
    }
    // SuiteMask: one user; NumberOfPhysicalPages; QpcFrequency.
    put(p, 0x2d0, 0x100u32);
    put(p, 0x2e8, phys::total_frames().min(u32::MAX as u64) as u32);
    put(p, 0x300, 10_000_000u64);
    // ActiveProcessorCount, ActiveGroupCount.
    put(p, 0x3c0, crate::smp::online().count() as u32);
    put(p, 0x3c4, 1u8);
    Some(p)
}

/// The times, at each tick of the clock (one processor's interrupt).
pub fn tick() {
    let p = PAGE.load(Ordering::Acquire);
    if p != 0 {
        update(p);
    }
}

fn update(p: u64) {
    let ms = crate::rtc::mono_ms();
    // InterruptTime, SystemTime, TickCount (its low part also at 0, for
    // old programs).
    time(p, 0x008, crate::rtc::mono_scaled(10_000_000));
    time(p, 0x014, UNIX + crate::rtc::utc_ms() * 10_000);
    time(p, 0x320, ms);
    put(p, 0x000, ms as u32);
}

/// Give the process the page, if `addr` is in it, the process runs a
/// Windows program and has nothing else there.
pub fn fault(p: &Process, addr: u64, write: bool) -> bool {
    if write || addr & !0xfff != BASE || !matches!(p.exe().format, Format::Pe | Format::Pe64) {
        return false;
    }
    let sp = p.space.lock();
    if sp.region(addr as u32).is_some() {
        return false;
    }
    let mut page = PAGE.load(Ordering::Acquire);
    if page == 0 {
        let Some(new) = make() else { return false };
        update(new);
        page = match PAGE.compare_exchange(0, new, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => new,
            Err(there) => {
                phys::free(new);
                there
            }
        };
    }
    // (Its tables go with the address space, the page itself stays.)
    super::paging::map(sp.root, BASE, page, super::paging::PRESENT | super::paging::USER | super::paging::NO_EXEC)
}
