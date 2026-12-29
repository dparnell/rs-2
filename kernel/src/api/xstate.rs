//! The upper halves of the YMM registers in exception contexts.
//!
//! An exception handler may use AVX itself (a `memcpy` that does is
//! enough), so what the interrupted code had in the upper halves goes with
//! the context, which has room for the XMM registers only. As on Windows it
//! follows the CONTEXT: a CONTEXT_EX (three pairs of an offset from itself
//! and a length: all, the CONTEXT, the extended state), then, aligned to 64
//! bytes, XSAVE's header and the upper halves. ContextFlags has
//! CONTEXT_XSTATE's bit then. The contexts of 64-bit OS/2 programs
//! (exceptions64.rs) have it too, after their 704 bytes.

use alloc::vec::Vec;

use crate::arch;
use crate::task::thread::ThreadFpu;

/// CONTEXT_XSTATE without the architecture's bit.
pub const FLAG: u32 = 0x40;
const EX_SIZE: usize = 0x18;
const HEADER: usize = 64;
/// XSAVE's header and the upper halves.
const AREA: usize = HEADER + 256;

/// Bytes to leave above a CONTEXT for what follows it.
pub fn room() -> usize {
    if arch::has_avx() { (EX_SIZE + 63 + AREA + 15) & !15 } else { 0 }
}

/// Where the area of a CONTEXT_EX at `ex` is.
fn area_at(ex: u64) -> u64 {
    (ex + EX_SIZE as u64 + 63) & !63
}

/// The running thread's registers, as they are.
fn live() -> alloc::boxed::Box<ThreadFpu> {
    let mut s = ThreadFpu::initial();
    arch::fpu_save(&mut s);
    s
}

/// What follows a CONTEXT of `size` bytes at `context` (at its end): the
/// running thread's upper halves. Empty without AVX.
pub fn save(context: u64, size: usize) -> Vec<u8> {
    if !arch::has_avx() {
        return Vec::new();
    }
    let ex = context + size as u64;
    let at = (area_at(ex) - ex) as usize;
    let mut b = alloc::vec![0u8; at + AREA];
    let total = size + b.len();
    for (i, v) in [-(size as i32), total as i32, -(size as i32), size as i32, at as i32, AREA as i32].into_iter().enumerate() {
        b[i * 4..i * 4 + 4].copy_from_slice(&v.to_le_bytes());
    }
    put(&mut b[at..], &live());
    b
}

/// The area from a thread's saved state.
fn put(area: &mut [u8], s: &ThreadFpu) {
    area[..8].copy_from_slice(&(s.used() & 4).to_le_bytes());
    area[HEADER..AREA].copy_from_slice(&s.ymm);
}

/// The area of the CONTEXT at `context`, if it is one that has it: a
/// program may have copied the CONTEXT alone, with its flags.
fn find(context: u64, size: usize, read: &mut dyn FnMut(u64, &mut [u8]) -> bool) -> Option<u64> {
    if !arch::has_avx() {
        return None;
    }
    let ex = context + size as u64;
    let mut b = [0u8; EX_SIZE];
    if !read(ex, &mut b) {
        return None;
    }
    let v = |i: usize| i32::from_le_bytes([b[i * 4], b[i * 4 + 1], b[i * 4 + 2], b[i * 4 + 3]]);
    let at = v(4) as i64;
    let ok = v(0) == -(size as i32) && v(2) == -(size as i32) && v(3) == size as i32 && v(5) as usize >= AREA && (EX_SIZE as i64..0x1000).contains(&at);
    let area = ex.wrapping_add(at as u64);
    (ok && area & 63 == 0).then_some(area)
}

/// Load the area's upper halves into `s`.
fn take(area: &[u8; AREA], s: &mut ThreadFpu) {
    let have = area[0] & 4 != 0;
    if have {
        s.ymm.copy_from_slice(&area[HEADER..]);
    } else {
        s.ymm = [0; 256];
    }
    s.set_used(4);
}

/// The CONTEXT at `context` (its flags have FLAG) goes into the running
/// thread: the upper halves with it.
pub fn load(context: u64, size: usize, read: &mut dyn FnMut(u64, &mut [u8]) -> bool) {
    let Some(at) = find(context, size, read) else { return };
    let mut a = [0u8; AREA];
    if read(at, &mut a) {
        let mut s = live();
        take(&a, &mut s);
        arch::fpu_restore(&s);
    }
}

/// SetThreadContext of a stopped thread, whose saved state is `s`.
pub fn set(context: u64, size: usize, s: &mut ThreadFpu, read: &mut dyn FnMut(u64, &mut [u8]) -> bool) {
    let Some(at) = find(context, size, read) else { return };
    let mut a = [0u8; AREA];
    if read(at, &mut a) {
        take(&a, s);
    }
}

/// GetThreadContext of one: where its area goes, and the area.
pub fn get(context: u64, size: usize, s: &ThreadFpu, read: &mut dyn FnMut(u64, &mut [u8]) -> bool) -> Option<(u64, [u8; AREA])> {
    let at = find(context, size, read)?;
    let mut a = [0u8; AREA];
    put(&mut a, s);
    Some((at, a))
}
