//! mmio for 16-bit programs: their MMIOINFO (68 bytes, 16:16 addresses)
//! and their I/O procedures. The functions without either are WINMM's.

use crate::host::{far, flat, host16, HOST_IOPROC};
use crate::mmio::*;
use crate::sys::*;

/// Where each of the 32-bit double words is in the 16-bit one, and its
/// size: the error and the handles are words.
const PLACES: [(u32, bool); 18] = {
    let mut p = [(0, true); 18];
    let (mut i, mut at) = (0, 0);
    while i < 18 {
        let long = !(i == ERR || i == TASK || i == HMMIO);
        p[i] = (at, long);
        at += if long { 4 } else { 2 };
        i += 1;
    }
    p
};
/// The bytes of it all.
const SIZE: u32 = PLACES[17].0 + 2;

fn pointer(i: usize) -> bool {
    matches!(i, BUF | NEXT | END_READ | END_WRITE)
}

fn load(p: u32) -> [u32; 18] {
    core::array::from_fn(|i| {
        let (at, long) = PLACES[i];
        let v = if long { rd(p, at) } else { rd16(p, at) };
        if pointer(i) { flat(v) } else { v }
    })
}

fn store(p: u32, info: &[u32; 18]) {
    for (i, &(at, long)) in PLACES.iter().enumerate() {
        let v = if pointer(i) { far(info[i]) } else { info[i] };
        if long { wr(p, at, v) } else { wr16(p, at, v) }
    }
}

/// Memory a 16-bit procedure can reach, for one call.
struct Low(*mut u8);

impl Low {
    fn new(n: u32) -> Low {
        let mut p = core::ptr::null_mut();
        unsafe { DosAllocMem(&mut p, n, 0x13 | OBJ_TILE) };
        Low(p)
    }
}

impl Drop for Low {
    fn drop(&mut self) {
        unsafe { DosFreeMem(self.0) };
    }
}

/// Call a program's I/O procedure.
pub fn call(f: u32, info: &mut [u32; 18], m: u32, a: u32, b: u32) -> u32 {
    let data = matches!(m, MMIOM_READ | MMIOM_WRITE | MMIOM_WRITEFLUSH);
    let extra = if data { b } else { 0 };
    let low = Low::new(1024 + extra);
    if low.0.is_null() {
        return u32::MAX;
    }
    let p = low.0 as u32;
    store(p, info);
    let mut a16 = a;
    let mut b16 = b;
    match m {
        MMIOM_OPEN if a != 0 => {
            give(p + 128, 400, &text_a(a), false);
            a16 = far(p + 128);
        }
        MMIOM_RENAME => {
            give(p + 128, 400, &text_a(a), false);
            give(p + 528, 400, &text_a(b), false);
            (a16, b16) = (far(p + 128), far(p + 528));
        }
        // The data may be anywhere (the stack of a call from here).
        _ if data => {
            if m != MMIOM_READ {
                put(p + 1024, b, bytes(a, b));
            }
            a16 = far(p + 1024);
        }
        _ => {}
    }
    let r = host16(HOST_IOPROC, f, far(p), m, a16, b16, 0);
    if m == MMIOM_READ && r as i32 > 0 {
        put(a, r.min(b), bytes(p + 1024, b));
    }
    let i = load(p);
    info[DISK_AT] = i[DISK_AT];
    info[ADW..ADW + 3].copy_from_slice(&i[ADW..ADW + 3]);
    r
}

/// mmioOpen: `name` and `info` flat.
#[unsafe(no_mangle)]
pub extern "C" fn Rs2MmIoOpen16(name: u32, info: u32, fl: u32) -> u32 {
    let n = (name != 0).then(|| text_a(name));
    let mut i = (info != 0).then(|| load(info));
    let mut p = i.as_ref().map(|i| i[PROC]).filter(|&p| p != 0).map(Proc::Far);
    if let Some(i) = &i {
        // By a DOS handle of the program's.
        if n.is_none() && p.is_none() && i[FCC] == 0 {
            p = Some(Proc::Dos);
        }
    }
    let (h, full) = open(n.as_deref(), i.as_mut(), fl, p);
    if let Some(i) = i {
        wr16(info, PLACES[ERR].0, i[ERR]);
        wr16(info, PLACES[HMMIO].0, i[HMMIO]);
    }
    if let Some(f) = full {
        give(name, 128, &f, false);
    }
    h
}

#[unsafe(no_mangle)]
pub extern "C" fn Rs2MmIoGetInfo16(h: u32, p: u32) -> u32 {
    let Some(f) = file(h) else { return crate::err::INVALHANDLE };
    if p == 0 {
        return crate::err::INVALPARAM;
    }
    store(p, &f.info);
    0
}

#[unsafe(no_mangle)]
pub extern "C" fn Rs2MmIoSetInfo16(h: u32, p: u32) -> u32 {
    let Some(f) = file(h) else { return crate::err::INVALHANDLE };
    if p == 0 { crate::err::INVALPARAM } else { take_info(f, &load(p)) }
}

#[unsafe(no_mangle)]
pub extern "C" fn Rs2MmIoAdvance16(h: u32, p: u32, fl: u32) -> u32 {
    let Some(f) = file(h) else { return crate::err::INVALHANDLE };
    if p == 0 {
        return advance(f, None, fl);
    }
    let mut i = load(p);
    let e = advance(f, Some(&mut i), fl);
    if e == 0 {
        store(p, &i);
    }
    e
}

/// mmioInstallIOProc: the 16-bit procedure.
#[unsafe(no_mangle)]
pub extern "C" fn Rs2MmIoInstall16(fcc: u32, p: u32, fl: u32) -> u32 {
    match install(fcc, Proc::Far(p), fl) {
        Some(Proc::Far(p)) => p,
        _ => 0,
    }
}

const _: () = assert!(SIZE == 66);
