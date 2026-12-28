//! Metafiles. A Win16 HMETAFILE is a global block with the metafile's
//! bits (programs make one with SetMetaFileBits, or put a METAFILEPICT
//! with it on the clipboard: clip.rs), so each call here gives W32USER
//! the bits for as long as it takes.

use alloc::vec;
use alloc::vec::Vec;
use thunk16::{flat, Pascal, PascalCall};

use crate::kernel::{global_alloc, global_free, global_size, is_global};
use crate::user::str32;
use crate::w32::*;

fn seg(h: u16) -> u32 {
    ((h | 7) as u32) << 16
}

/// A metafile's bits (none for a handle that is no metafile).
fn bits(h: u16) -> &'static [u8] {
    let n = if is_global(h) { global_size(h) as usize } else { 0 };
    let p = flat(seg(h));
    if n < 18 || p.is_null() {
        return &[];
    }
    unsafe { core::slice::from_raw_parts(p, n) }
}

/// The metafile as one of W32USER's, for `f`; 0 if it is none.
fn with(h: u16, f: impl FnOnce(u32) -> u32) -> u32 {
    let b = bits(h);
    let m = if b.is_empty() { 0 } else { unsafe { SetMetaFileBitsEx(b.len() as u32, b.as_ptr() as u32) } };
    if m == 0 {
        return 0;
    }
    let r = f(m);
    unsafe { DeleteMetaFile(m) };
    r
}

/// W32USER's metafile as a global block; it is deleted.
fn take(m: u32) -> u32 {
    if m == 0 {
        return 0;
    }
    let n = unsafe { GetMetaFileBitsEx(m, 0, 0) };
    let h = global_alloc(2, n);
    if h != 0 {
        unsafe { GetMetaFileBitsEx(m, n, flat(seg(h)) as u32) };
    }
    unsafe { DeleteMetaFile(m) };
    h as u32
}

/// EnumMetaFile(hdc, hmf, proc, data): proc(hdc, HANDLETABLE, METARECORD,
/// nObjects, data) for each record until it returns 0. The table and the
/// record are in global blocks.
fn enumerate(hdc: u16, hmf: u16, f: u32, data: u32) -> u32 {
    let b = bits(hmf).to_vec();
    if b.is_empty() || f == 0 {
        return 0;
    }
    let w = |o: usize| b.get(o..o + 2).map_or(0, |x| u16::from_le_bytes([x[0], x[1]]));
    let l = |o: usize| (w(o) as u32 | (w(o + 2) as u32) << 16) as usize;
    let objects = w(10);
    let table = global_alloc(2, 2 * objects.max(1) as u32);
    // The largest record, from the header.
    let largest = (2 * l(12)).clamp(6, b.len());
    let record = global_alloc(2, largest as u32);
    let mut r = (table != 0 && record != 0) as u32;
    let mut at = 18;
    while r != 0 && at + 6 <= b.len() {
        let n = l(at).saturating_mul(2);
        if n < 6 || n > largest || at + n > b.len() || w(at + 4) == 0 {
            break;
        }
        unsafe { core::ptr::copy_nonoverlapping(b[at..].as_ptr(), flat(seg(record)), n) };
        r = PascalCall::new().w(hdc).l(seg(table)).l(seg(record)).w(objects).l(data).call(f) & 0xffff;
        at += n;
    }
    if table != 0 {
        for i in 0..objects as usize {
            let o = unsafe { (flat(seg(table)) as *const u16).add(i).read_unaligned() };
            if o != 0 {
                unsafe { DeleteObject(o as u32) };
            }
        }
        global_free(table);
    }
    if record != 0 {
        global_free(record);
    }
    r
}

pub fn call(ord: u32, a: &mut Pascal) -> u32 {
    match ord {
        // PlayMetaFile(hdc, hmf)
        123 => {
            let (hdc, h) = (a.w(), a.w());
            with(h, |m| unsafe { PlayMetaFile(hdc as u32, m) })
        }
        // GetMetaFile(file)
        124 => take(unsafe { GetMetaFileA(str32(a.l())) }),
        // CreateMetaFile(file or NULL): a DC.
        125 => unsafe { CreateMetaFileA(str32(a.l())) & 0xffff },
        // CloseMetaFile(hdc)
        126 => take(unsafe { CloseMetaFile(a.w() as u32) }),
        // DeleteMetaFile(hmf)
        127 => {
            let h = a.w();
            (!bits(h).is_empty() && global_free(h)) as u32
        }
        // CopyMetaFile(hmf, file or NULL)
        151 => {
            let (h, file) = (a.w(), a.l());
            with(h, |m| take(unsafe { CopyMetaFileA(m, str32(file)) }))
        }
        // GetMetaFileBits(hmf), SetMetaFileBits(hglobal),
        // SetMetaFileBitsBetter(hglobal): the block is the metafile.
        159 | 160 | 196 => {
            let h = a.w();
            if bits(h).is_empty() { 0 } else { h as u32 }
        }
        175 => {
            let (hdc, h, f, data) = (a.w(), a.w(), a.l(), a.l());
            enumerate(hdc, h, f, data)
        }
        // PlayMetaFileRecord(hdc, HANDLETABLE, METARECORD, nObjects)
        176 => {
            let (hdc, table, record, n) = (a.w(), a.l(), a.l(), a.w());
            let t = flat(table) as *mut u16;
            let mut wide: Vec<u32> = vec![0; n as usize];
            if !t.is_null() {
                for (i, o) in wide.iter_mut().enumerate() {
                    *o = unsafe { t.add(i).read_unaligned() } as u32;
                }
            }
            unsafe { PlayMetaFileRecord(hdc as u32, wide.as_mut_ptr() as u32, flat(record) as u32, n as u32) };
            if !t.is_null() {
                for (i, &o) in wide.iter().enumerate() {
                    unsafe { t.add(i).write_unaligned(o as u16) };
                }
            }
            0
        }
        _ => 0,
    }
}
