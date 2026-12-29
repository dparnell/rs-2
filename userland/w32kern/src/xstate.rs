//! The extended (AVX) part of a CONTEXT: InitializeContext and its
//! companions, and what the processor can do. The layout is the kernel's
//! (kernel/src/api/xstate.rs), Windows' own: a CONTEXT_EX right after the
//! CONTEXT, then at a multiple of 64 XSAVE's header and the upper halves
//! of the YMM registers.

use crate::{err, fail, FALSE, TRUE};

const SIZE: usize = if cfg!(target_arch = "x86_64") { 0x4d0 } else { 0x2cc };
/// ContextFlags, FXSAVE's area.
const FLAGS: usize = if cfg!(target_arch = "x86_64") { 0x30 } else { 0 };
const FX: usize = if cfg!(target_arch = "x86_64") { 0x100 } else { 0xcc };
const ARCH: u32 = if cfg!(target_arch = "x86_64") { 0x10_0000 } else { 0x1_0000 };
const XSTATE: u32 = 0x40;
/// CONTEXT_FLOATING_POINT (x64) or CONTEXT_EXTENDED_REGISTERS.
const FX_FLAG: u32 = if cfg!(target_arch = "x86_64") { 8 } else { 0x20 };
const EX_SIZE: usize = 0x18;
const AREA: usize = 64 + 256;
const ALIGN: usize = if cfg!(target_arch = "x86_64") { 16 } else { 4 };

#[cfg(target_arch = "x86")]
use core::arch::x86 as cpu;
#[cfg(target_arch = "x86_64")]
use core::arch::x86_64 as cpu;

fn cpuid(leaf: u32, sub: u32) -> [u32; 4] {
    let r = cpu::__cpuid_count(leaf, sub);
    [r.eax, r.ebx, r.ecx, r.edx]
}

/// XCR0: the register parts the kernel saves (3 without XSAVE).
fn enabled() -> u64 {
    if cpuid(1, 0)[2] & 1 << 27 == 0 {
        return 3;
    }
    let (lo, hi): (u32, u32);
    unsafe { core::arch::asm!("xgetbv", in("ecx") 0, out("eax") lo, out("edx") hi, options(nomem, nostack)) };
    lo as u64 | (hi as u64) << 32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn IsProcessorFeaturePresent(f: u32) -> i32 {
    let one = cpuid(1, 0);
    let ecx = |b: u32| one[2] >> b & 1 != 0;
    let seven = || if cpuid(0, 0)[0] >= 7 { cpuid(7, 0)[1] } else { 0 };
    let avx = || enabled() & 4 != 0;
    (match f {
        // CMPXCHG8B, MMX, SSE, RDTSC, SSE2. (0: a Pentium's FDIV, no.)
        2 | 3 | 6 | 8 | 10 => true,
        13 => ecx(0),
        // CMPXCHG16B, for 64-bit code.
        14 => cfg!(target_arch = "x86_64") && ecx(13),
        17 => ecx(27),
        28 => ecx(30),
        36 => ecx(9),
        37 => ecx(19),
        38 => ecx(20),
        39 => avx(),
        40 => avx() && seven() & 1 << 5 != 0,
        _ => false,
    }) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetEnabledXStateFeatures() -> u64 {
    enabled()
}

fn get(p: usize, o: usize) -> u32 {
    unsafe { ((p + o) as *const u32).read_unaligned() }
}

fn put(p: usize, o: usize, v: u32) {
    unsafe { ((p + o) as *mut u32).write_unaligned(v) }
}

/// The area of a CONTEXT made with CONTEXT_XSTATE.
fn area(cx: usize) -> Option<usize> {
    (get(cx, FLAGS) & (ARCH | XSTATE) == ARCH | XSTATE).then(|| (cx + SIZE).wrapping_add(get(cx, SIZE + 16) as i32 as usize))
}

/// InitializeContext(Buffer, ContextFlags, ppContext, pLength): room for a
/// CONTEXT with what its flags name.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn InitializeContext(buf: usize, flags: u32, out: *mut usize, len: *mut u32) -> i32 {
    if len.is_null() || flags & ARCH == 0 || flags & XSTATE != 0 && enabled() & 4 == 0 {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let ext = flags & XSTATE != 0;
    let need = SIZE + ALIGN - 1 + if ext { EX_SIZE + 63 + AREA } else { 0 };
    let have = unsafe { len.replace(need as u32) } as usize;
    if buf == 0 || out.is_null() || have < need {
        return fail(err::INSUFFICIENT_BUFFER, FALSE);
    }
    let cx = (buf + ALIGN - 1) & !(ALIGN - 1);
    unsafe { core::ptr::write_bytes(cx as *mut u8, 0, buf + need - cx) };
    put(cx, FLAGS, flags);
    if ext {
        let ex = cx + SIZE;
        let at = ((ex + EX_SIZE + 63) & !63) - ex;
        for (i, v) in [-(SIZE as i32), (SIZE + at + AREA) as i32, -(SIZE as i32), SIZE as i32, at as i32, AREA as i32].into_iter().enumerate() {
            put(ex, i * 4, v as u32);
        }
    }
    unsafe { *out = cx };
    TRUE
}

/// LocateXStateFeature(Context, id, pLength): the x87 (0) and SSE (1)
/// parts of FXSAVE's area, or the upper halves (2).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LocateXStateFeature(cx: usize, id: u32, len: *mut u32) -> usize {
    let (at, n) = match id {
        0 => (cx + FX, 160),
        1 => (cx + FX + 160, if cfg!(target_arch = "x86_64") { 256 } else { 128 }),
        2 => match area(cx) {
            Some(a) => (a + 64, 256),
            None => return 0,
        },
        _ => return 0,
    };
    if !len.is_null() {
        unsafe { *len = n };
    }
    at
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetXStateFeaturesMask(cx: usize, mask: u64) -> i32 {
    if mask & !enabled() != 0 {
        return FALSE;
    }
    if mask & 3 != 0 {
        put(cx, FLAGS, get(cx, FLAGS) | ARCH | FX_FLAG);
    }
    match area(cx) {
        Some(a) => put(a, 0, mask as u32 & !3),
        None if mask & !3 != 0 => return FALSE,
        None => {}
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetXStateFeaturesMask(cx: usize, mask: *mut u64) -> i32 {
    if get(cx, FLAGS) & ARCH == 0 {
        return FALSE;
    }
    let fx = if get(cx, FLAGS) & FX_FLAG != 0 { 3 } else { 0 };
    unsafe { *mask = fx | area(cx).map_or(0, |a| get(a, 0) as u64) };
    TRUE
}

/// CopyContext(Destination, ContextFlags, Source): the parts named.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CopyContext(to: usize, flags: u32, from: usize) -> i32 {
    if flags & ARCH == 0 || get(to, FLAGS) & ARCH == 0 || get(from, FLAGS) & ARCH == 0 {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let copy = |a: usize, b: usize| unsafe { core::ptr::copy((from + a) as *const u8, (to + a) as *mut u8, b - a) };
    let f = flags & get(from, FLAGS) & 0xffff;
    // Each part's fields, by flag.
    let parts: &[(u32, usize, usize)] = if cfg!(target_arch = "x86_64") {
        &[(1, 0x38, 0x3a), (1, 0x42, 0x48), (1, 0x98, 0xa0), (1, 0xf8, 0x100), (2, 0x78, 0x98), (2, 0xa0, 0xf8), (4, 0x3a, 0x42), (8, 0x34, 0x38), (8, 0x100, 0x300), (16, 0x48, 0x78)]
    } else {
        &[(1, 0xb4, 0xcc), (2, 0x9c, 0xb4), (4, 0x8c, 0x9c), (8, 0x1c, 0x8c), (16, 4, 0x1c), (0x20, 0xcc, 0x2cc)]
    };
    for &(bit, a, b) in parts {
        if f & bit != 0 {
            copy(a, b);
        }
    }
    let ext = flags & XSTATE != 0;
    if let (true, Some(a), Some(b)) = (ext, area(to), area(from)) {
        unsafe { core::ptr::copy(b as *const u8, a as *mut u8, AREA) };
    }
    put(to, FLAGS, get(to, FLAGS) | ARCH | f & !XSTATE);
    TRUE
}
