//! IWICStream: a stream over another, a part of another, a file or the
//! caller's memory.

use alloc::vec::Vec;

use crate::com::*;
use crate::com_thunks;

const IID_STREAM: Guid = guid(0x135ff860, 0x22b7, 0x4ddf, [0xb0, 0xf6, 0x21, 0x8f, 0x4f, 0x29, 0x9a, 0x43]);
const IID_ISTREAM: Guid = ole(12);
const IID_ISEQUENTIALSTREAM: Guid = guid(0x0c733a30, 0x2a1c, 0x11ce, [0xad, 0xe5, 0x00, 0xaa, 0x00, 0x44, 0x77, 0x3d]);
const INVALID: u32 = u32::MAX;
const STG_E_INVALIDFUNCTION: u32 = 0x8003_0001;
const STG_E_MEDIUMFULL: u32 = 0x8003_0070;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.CreateFileW"]
    fn CreateFileW(name: *const u16, access: u32, share: u32, sa: usize, how: u32, fl: u32, t: u32) -> u32;
    #[link_name = "W32KERN.ReadFile"]
    fn ReadFile(h: u32, p: *mut u8, n: u32, got: *mut u32, ov: usize) -> i32;
    #[link_name = "W32KERN.WriteFile"]
    fn WriteFile(h: u32, p: *const u8, n: u32, got: *mut u32, ov: usize) -> i32;
    #[link_name = "W32KERN.SetFilePointer"]
    fn SetFilePointer(h: u32, lo: i32, hi: *mut i32, how: u32) -> u32;
    #[link_name = "W32KERN.SetEndOfFile"]
    fn SetEndOfFile(h: u32) -> i32;
    #[link_name = "W32KERN.GetFileSize"]
    fn GetFileSize(h: u32, hi: *mut u32) -> u32;
    #[link_name = "W32KERN.GetLastError"]
    fn GetLastError() -> u32;
    #[link_name = "W32KERN.CloseHandle"]
    fn CloseHandle(h: u32) -> i32;
}

struct File(u32);

impl Drop for File {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.0) };
    }
}

fn open(name: *const u16, access: u32) -> Result<File, u32> {
    let h = unsafe { CreateFileW(name, access, 1, 0, if access & 0x4000_0000 != 0 { 2 } else { 3 }, 0x80, 0) };
    if h == INVALID { Err(0x8007_0000 | unsafe { GetLastError() }) } else { Ok(File(h)) }
}

/// What is left of an open file.
pub fn read_handle(h: u32) -> Result<Vec<u8>, u32> {
    let mut v: Vec<u8> = Vec::new();
    loop {
        let at = v.len();
        let n = (at / 2).clamp(1 << 16, 1 << 22);
        v.try_reserve(n).map_err(|_| E_OUTOFMEMORY)?;
        v.resize(at + n, 0);
        let mut got = 0u32;
        let ok = unsafe { ReadFile(h, v[at..].as_mut_ptr(), n as u32, &mut got, 0) };
        v.truncate(at + got as usize);
        if ok == 0 {
            return Err(STREAM_READ);
        }
        if got == 0 {
            return Ok(v);
        }
    }
}

pub fn read_file(name: *const u16) -> Result<Vec<u8>, u32> {
    if name.is_null() {
        return Err(E_INVALIDARG);
    }
    read_handle(open(name, 0x8000_0000)?.0)
}

enum On {
    Nothing,
    Memory { p: *mut u8, n: u32, at: u32 },
    Stream(Ref),
    Part { s: Ref, from: u64, n: u64, at: u64 },
    File(File),
}

pub struct Stream(On);
type S = Obj<Stream>;

pub fn new() -> usize {
    make(&STREAM_VTBL, Stream(On::Nothing))
}

fn seek_to(s: usize, at: u64) -> u32 {
    crate::com::seek(s, at as i64, 0, core::ptr::null_mut())
}

unsafe extern "C" fn qi(this: usize, iid: *const Guid, o: *mut usize) -> u32 {
    query_self(this, iid, o, &[IID_STREAM, IID_ISTREAM, IID_ISEQUENTIALSTREAM], "IWICStream")
}

unsafe extern "C" fn read(this: &mut S, p: *mut u8, n: u32, got: *mut u32) -> u32 {
    let mut g = 0u32;
    let r = match &mut this.v.0 {
        On::Nothing => return NOT_INITIALIZED,
        On::Memory { p: m, n: size, at } => {
            g = n.min(*size - *at);
            unsafe { core::ptr::copy_nonoverlapping(m.add(*at as usize), p, g as usize) };
            *at += g;
            S_OK
        }
        On::Stream(s) => return call(s.get(), 3, &[p as usize, n as usize, got as usize]),
        On::Part { s, from, n: size, at } => {
            seek_to(s.get(), *from + *at);
            let r = call(s.get(), 3, &[p as usize, (n as u64).min(*size - *at) as usize, addr(&mut g)]);
            *at += g as u64;
            r
        }
        On::File(f) => if unsafe { ReadFile(f.0, p, n, &mut g, 0) } != 0 { S_OK } else { STREAM_READ },
    };
    put(got, g);
    if r == S_OK && g < n { S_FALSE } else { r }
}

unsafe extern "C" fn write(this: &mut S, p: *const u8, n: u32, got: *mut u32) -> u32 {
    let mut g = 0u32;
    let r = match &mut this.v.0 {
        On::Nothing => return NOT_INITIALIZED,
        On::Memory { p: m, n: size, at } => {
            if n > *size - *at {
                put(got, 0);
                return STG_E_MEDIUMFULL;
            }
            unsafe { core::ptr::copy_nonoverlapping(p, m.add(*at as usize), n as usize) };
            *at += n;
            g = n;
            S_OK
        }
        On::Stream(s) => return call(s.get(), 4, &[p as usize, n as usize, got as usize]),
        On::Part { s, from, n: size, at } => {
            if n as u64 > *size - *at {
                put(got, 0);
                return STG_E_MEDIUMFULL;
            }
            seek_to(s.get(), *from + *at);
            let r = call(s.get(), 4, &[p as usize, n as usize, addr(&mut g)]);
            *at += g as u64;
            r
        }
        On::File(f) => if unsafe { WriteFile(f.0, p, n, &mut g, 0) } != 0 { S_OK } else { STREAM_WRITE },
    };
    put(got, g);
    r
}

unsafe extern "C" fn seek(this: &mut S, by: i64, how: u32, o: *mut u64) -> u32 {
    let within = |at: u64, n: u64| -> Option<u64> {
        let t = match how {
            0 => by,
            1 => at as i64 + by,
            2 => n as i64 + by,
            _ => return None,
        };
        (0..=n as i64).contains(&t).then_some(t as u64)
    };
    let t = match &mut this.v.0 {
        On::Nothing => return NOT_INITIALIZED,
        On::Memory { n, at, .. } => {
            let Some(t) = within(*at as u64, *n as u64) else { return E_INVALIDARG };
            *at = t as u32;
            t
        }
        On::Stream(s) => return crate::com::seek(s.get(), by, how, o),
        On::Part { n, at, .. } => {
            let Some(t) = within(*at, *n) else { return E_INVALIDARG };
            *at = t;
            t
        }
        On::File(f) => {
            let mut hi = (by >> 32) as i32;
            let lo = unsafe { SetFilePointer(f.0, by as i32, &mut hi, how) };
            if lo == INVALID && unsafe { GetLastError() } != 0 {
                return STG_E_INVALIDFUNCTION;
            }
            (hi as u32 as u64) << 32 | lo as u64
        }
    };
    if !o.is_null() {
        unsafe { o.write_unaligned(t) };
    }
    S_OK
}

unsafe extern "C" fn set_size(this: &mut S, n: u64) -> u32 {
    match &mut this.v.0 {
        On::Stream(s) => crate::com::set_size(s.get(), n),
        On::File(f) => unsafe {
            let mut hi = 0i32;
            let was = SetFilePointer(f.0, 0, &mut hi, 1);
            let mut h = (n >> 32) as i32;
            SetFilePointer(f.0, n as i32, &mut h, 0);
            SetEndOfFile(f.0);
            SetFilePointer(f.0, was as i32, &mut hi, 0);
            S_OK
        },
        _ => E_NOTIMPL,
    }
}

unsafe extern "C" fn copy_to(this: &mut S, to: usize, n: u64, r: *mut u64, w: *mut u64) -> u32 {
    let mut left = n;
    let mut done = 0u64;
    let mut b = alloc::vec![0u8; 1 << 16];
    while left > 0 {
        let mut g = 0u32;
        let e = unsafe { read(this, b.as_mut_ptr(), left.min(b.len() as u64) as u32, &mut g) };
        if failed(e) {
            return e;
        }
        if g == 0 {
            break;
        }
        let e = write_all(to, &b[..g as usize]);
        if failed(e) {
            return e;
        }
        left -= g as u64;
        done += g as u64;
    }
    for p in [r, w] {
        if !p.is_null() {
            unsafe { p.write_unaligned(done) };
        }
    }
    S_OK
}

unsafe extern "C" fn commit(this: &mut S, fl: u32) -> u32 {
    match &this.v.0 {
        On::Stream(s) => call(s.get(), 8, &[fl as usize]),
        _ => S_OK,
    }
}

unsafe extern "C" fn revert(_this: usize) -> u32 {
    E_NOTIMPL
}

unsafe extern "C" fn region(_this: usize, _at: u64, _n: u64, _kind: u32) -> u32 {
    E_NOTIMPL
}

/// Stat: STATSTG (72 or 80 bytes) with the type and size.
unsafe extern "C" fn stat(this: &mut S, st: *mut u8, fl: u32) -> u32 {
    if st.is_null() {
        return E_INVALIDARG;
    }
    let n = match &this.v.0 {
        On::Nothing => return NOT_INITIALIZED,
        On::Memory { n, .. } => *n as u64,
        On::Stream(s) | On::Part { s, .. } => {
            let r = call(s.get(), 12, &[st as usize, fl as usize]);
            if let On::Part { n, .. } = &this.v.0 {
                unsafe { (st.add(crate::at(8, 16)) as *mut u64).write_unaligned(*n) };
            }
            return r;
        }
        On::File(f) => {
            let mut hi = 0;
            let lo = unsafe { GetFileSize(f.0, &mut hi) };
            (hi as u64) << 32 | lo as u64
        }
    };
    unsafe {
        core::ptr::write_bytes(st, 0, crate::at(72, 80));
        (st.add(crate::PTR) as *mut u32).write_unaligned(2);
        (st.add(crate::at(8, 16)) as *mut u64).write_unaligned(n);
    }
    S_OK
}

unsafe extern "C" fn clone(_this: usize, o: *mut usize) -> u32 {
    put(o, 0);
    E_NOTIMPL
}

fn set(this: &mut S, on: Result<On, u32>) -> u32 {
    if !matches!(this.v.0, On::Nothing) {
        return WRONG_STATE;
    }
    match on {
        Ok(o) => {
            this.v.0 = o;
            S_OK
        }
        Err(e) => e,
    }
}

unsafe extern "C" fn from_stream(this: &mut S, s: usize) -> u32 {
    set(this, Ref::of(s).map(On::Stream).ok_or(E_INVALIDARG))
}

unsafe extern "C" fn from_name(this: &mut S, name: *const u16, access: u32) -> u32 {
    set(this, open(name, access).map(On::File))
}

unsafe extern "C" fn from_memory(this: &mut S, p: *mut u8, n: u32) -> u32 {
    set(this, if p.is_null() { Err(E_INVALIDARG) } else { Ok(On::Memory { p, n, at: 0 }) })
}

unsafe extern "C" fn from_part(this: &mut S, s: usize, from: u64, n: u64) -> u32 {
    set(this, Ref::of(s).map(|s| On::Part { s, from, n, at: 0 }).ok_or(E_INVALIDARG))
}

com_thunks! {
    __wic_stm_qi => qi, 12;
    __wic_stm_addref => addref, 4;
    __wic_stm_unref => unref::<Stream>, 4;
    __wic_stm_read => read, 16;
    __wic_stm_write => write, 16;
    __wic_stm_seek => seek, 20;
    __wic_stm_size => set_size, 12;
    __wic_stm_copy => copy_to, 24;
    __wic_stm_commit => commit, 8;
    __wic_stm_revert => revert, 4;
    __wic_stm_region => region, 24;
    __wic_stm_stat => stat, 12;
    __wic_stm_clone => clone, 8;
    __wic_stm_stream => from_stream, 8;
    __wic_stm_name => from_name, 12;
    __wic_stm_memory => from_memory, 12;
    __wic_stm_part => from_part, 24;
}

static STREAM_VTBL: Vtbl<18> = Vtbl([
    __wic_stm_qi, __wic_stm_addref, __wic_stm_unref, __wic_stm_read, __wic_stm_write, __wic_stm_seek, __wic_stm_size, __wic_stm_copy, __wic_stm_commit, __wic_stm_revert, __wic_stm_region,
    __wic_stm_region, __wic_stm_stat, __wic_stm_clone, __wic_stm_stream, __wic_stm_name, __wic_stm_memory, __wic_stm_part,
]);
