//! RPCRT4's NDR engine: calls written out and read back as MIDL's format
//! strings (the "-Oicf" ones) describe their parameters.
//!
//! Both ends of a call are always this engine (the only transport is
//! local, rpcrt.rs), so the bytes need not be NDR's own: values go as
//! they are in memory, unaligned; a pointer is a word telling whether it
//! is null, the size of what it points to and that, written right where
//! the pointer comes in the type's layout; an array has its counts in
//! front. What is laid out flat (structures, arrays of simple things)
//! is copied whole, then its embedded pointers are followed.
//!
//! In here `at` is always the address of an object itself: for a pointer
//! that of the variable holding it.

use alloc::{boxed::Box, vec::Vec};

use crate::com::Guid;
use crate::invoke::call_stdcall;
use crate::wire::{Rd, Res, W};

pub const RPC_X_BAD_STUB_DATA: u32 = 1783;
const RPC_X_NULL_REF_POINTER: u32 = 1780;
const RPC_S_OUT_OF_MEMORY: u32 = 14;
const RPC_S_INVALID_TAG: u32 = 1733;

const FC_END: u8 = 0x5b;
const FC_PAD: u8 = 0x5c;
const FC_STRING_SIZED: u8 = 0x44;
const FC_EMBEDDED_COMPLEX: u8 = 0x4c;

pub unsafe fn u8at(p: u32) -> u8 {
    unsafe { *(p as *const u8) }
}
pub unsafe fn u16at(p: u32) -> u32 {
    unsafe { (p as *const u16).read_unaligned() as u32 }
}
pub unsafe fn i16at(p: u32) -> i32 {
    unsafe { (p as *const i16).read_unaligned() as i32 }
}
pub unsafe fn u32at(p: u32) -> u32 {
    unsafe { (p as *const u32).read_unaligned() }
}
pub unsafe fn put32(p: u32, v: u32) {
    unsafe { (p as *mut u32).write_unaligned(v) }
}

/// The address `rel` (a signed 16-bit offset at `p`) is from `p`.
unsafe fn rel(p: u32) -> u32 {
    p.wrapping_add(unsafe { i16at(p) } as u32)
}

/// What a context handle parameter is on this side (rpcrt.rs).
pub trait Contexts {
    /// Write the handle in the variable at `at`.
    unsafe fn put(&mut self, at: u32, desc: u32, w: &mut W) -> Res<()>;
    /// Read one into the variable at `at`.
    unsafe fn get(&mut self, at: u32, desc: u32, r: &mut Rd) -> Res<()>;
}

/// A call being written or read.
pub struct Call<'a> {
    /// The MIDL_STUB_DESC.
    pub stub: u32,
    /// The call's arguments.
    pub stack: u32,
    /// Correlation descriptors have their two bytes of flags (/robust).
    pub robust: bool,
    /// What is read is the server's: pointees come from `arena`, freed
    /// with the call; the client's come from the stub's allocator.
    pub server: bool,
    pub arena: Vec<Box<[u64]>>,
    /// Pointers found in memory are garbage ([out] only parameters).
    pub fresh: bool,
    pub ctx: &'a mut dyn Contexts,
    /// Nothing is sent: each variable with an interface pointer is only
    /// told of (its address, the interface), for inproc.rs.
    pub visit: Option<&'a mut dyn FnMut(u32, &Guid)>,
}

/// A simple type's size in memory (None: not a simple type).
pub fn simple(t: u8) -> Option<u32> {
    Some(match t {
        0x01..=0x04 => 1,
        0x05..=0x07 => 2,
        0x08..=0x0a | 0x0d | 0x0e | 0x10 | 0xb8 | 0xb9 => 4,
        0x0b | 0x0c => 8,
        _ => return None,
    })
}

/// May an object of type `t` have interface pointers in it (or behind
/// its pointers)? Strings and simple things do not.
pub unsafe fn has_pointers(t: u32) -> bool {
    unsafe {
        match u8at(t) {
            0x11..=0x14 if u8at(t + 1) & 8 != 0 => false,
            0x11..=0x14 => has_pointers(rel(t + 2)),
            // BSTRs and the like: VARIANTs are 16 bytes.
            0xb4 => u16at(t + 4) == 16,
            0x15 | 0x1d | 0x1e | 0x22..=0x29 | 0x30 | 0xb7 => false,
            k => simple(k).is_none(),
        }
    }
}

/// An integer of the simple type `t`, sign extended if signed.
unsafe fn integer(t: u8, p: u32) -> u32 {
    unsafe {
        match t {
            1 | 2 | 4 => u8at(p) as u32,
            3 => u8at(p) as i8 as u32,
            5 | 7 | 0x0d => u16at(p),
            6 => i16at(p) as u32,
            _ => u32at(p),
        }
    }
}

impl Call<'_> {
    fn alloc(&mut self, n: u32) -> Res<u32> {
        if self.server {
            let b = alloc::vec![0u64; (n as usize).div_ceil(8) + 1].into_boxed_slice();
            let p = b.as_ptr() as u32;
            self.arena.push(b);
            return Ok(p);
        }
        let p = unsafe { call_stdcall(u32at(self.stub + 4), &[n.max(1)]).0 };
        if p == 0 {
            return Err(RPC_S_OUT_OF_MEMORY);
        }
        unsafe { core::ptr::write_bytes(p as *mut u8, 0, n as usize) };
        Ok(p)
    }

    /// Memory for what a reference parameter points to.
    pub fn block(&mut self, n: u32) -> Res<u32> {
        self.alloc(n)
    }

    /// The bytes the object of type `t` at `at` takes.
    pub unsafe fn size_of(&self, t: u32, at: u32) -> Res<u32> {
        unsafe { self.size(t, at, at) }
    }

    fn own(&self, p: u32) -> bool {
        self.arena.iter().any(|b| (b.as_ptr() as u32..b.as_ptr() as u32 + b.len() as u32 * 8).contains(&p))
    }

    /// A correlation descriptor's length.
    fn corr_len(&self) -> u32 {
        if self.robust { 6 } else { 4 }
    }

    /// The value (a count, a union's tag) the correlation descriptor at
    /// `d` describes, for an array at `array` in the structure at `st`:
    /// (value, offset).
    unsafe fn corr(&self, d: u32, st: u32, array: u32) -> Res<(u32, u32)> {
        unsafe {
            let (kind, op, off) = (u8at(d), u8at(d + 1), i16at(d + 2));
            let base = match kind & 0xf0 {
                0x00 => array,
                0x10 => st,
                0x20 | 0x80 => self.stack,
                // FC_CONSTANT_CONFORMANCE
                0x40 => return Ok(((op as u32) << 16 | off as u16 as u32, 0)),
                _ => return Err(RPC_X_BAD_STUB_DATA),
            };
            if op == 0x59 {
                // FC_CALLBACK: an expression evaluation routine, which
                // gets a MIDL_STUB_MESSAGE.
                let mut m = [0u32; 64];
                m[0x50 / 4] = base;
                m[0x1c / 4] = st;
                let f = u32at(u32at(self.stub + 0x18) + off as u32 * 4);
                call_stdcall(f, &[m.as_mut_ptr() as u32]);
                let m = core::hint::black_box(&m);
                return Ok((m[0x3c / 4], m[0x40 / 4]));
            }
            let mut p = base.wrapping_add(off as u32);
            if op == 0x54 {
                p = u32at(p);
                if p == 0 {
                    return Ok((0, 0));
                }
            }
            let v = integer(kind & 0xf, p);
            Ok((
                match op {
                    0x55 => (v as i32 / 2) as u32,
                    0x56 => v.wrapping_mul(2),
                    0x57 => v.wrapping_add(1),
                    0x58 => v.wrapping_sub(1),
                    _ => v,
                },
                0,
            ))
        }
    }

    /// Past the pointer layout at `p`, if there is one.
    unsafe fn skip_layout(p: u32) -> u32 {
        unsafe {
            if u8at(p) != 0x4b {
                return p;
            }
            let mut q = p + 2;
            loop {
                match u8at(q) {
                    0x46 => q += 10,
                    0x47 => q += 10 + 8 * u16at(q + 8),
                    0x48 => q += 8 + 8 * u16at(q + 6),
                    _ => return q + 1,
                }
            }
        }
    }

    /// The element type in an array's tail (its pointer layout skipped).
    unsafe fn element(p: u32) -> u32 {
        unsafe {
            let p = Self::skip_layout(p);
            if u8at(p) == FC_EMBEDDED_COMPLEX { rel(p + 2) } else { p }
        }
    }

    /// The bytes the object of type `t` at `at` takes in memory, its
    /// conformant part included.
    unsafe fn size(&self, t: u32, at: u32, st: u32) -> Res<u32> {
        unsafe {
            let k = u8at(t);
            if let Some(n) = simple(k) {
                return Ok(n);
            }
            let c = self.corr_len();
            Ok(match k {
                0x11..=0x14 | 0x2f | 0x30 => 4,
                0x15 | 0x16 => u16at(t + 2),
                0x17..=0x19 => {
                    let n = u16at(t + 2);
                    n + self.size(rel(t + 4), at + n, at)?
                }
                0x1a => {
                    let n = u16at(t + 2);
                    let tail = if i16at(t + 4) != 0 { self.size(rel(t + 4), at + n, at)? } else { 0 };
                    n + tail
                }
                0x1b | 0x1c => u16at(t + 2).wrapping_mul(self.corr(t + 4, st, at)?.0),
                0x1d => u16at(t + 2),
                0x1e => u32at(t + 2),
                0x1f => u16at(t + 2),
                0x20 => u32at(t + 2),
                0x21 => {
                    let n = if u32at(t + 4) == u32::MAX { u16at(t + 2) } else { self.corr(t + 4, st, at)?.0 };
                    n.wrapping_mul(self.complex_size(t + 4 + 2 * c, at)?)
                }
                0x22 | 0x25 => {
                    let w = if k == 0x25 { 2 } else { 1 };
                    if u8at(t + 1) == FC_STRING_SIZED {
                        self.corr(t + 2, st, at)?.0.wrapping_mul(w)
                    } else {
                        self.length(at, w) * w
                    }
                }
                0x24 => u8at(t + 1) as u32 * self.length(at, u8at(t + 1) as u32),
                0x26 | 0x27 => u16at(t + 2),
                0x28 => u8at(t + 1) as u32 * u16at(t + 2),
                0x29 => 2 * u16at(t + 2),
                0x2a => u16at(t + 2) + (u8at(t + 1) >> 4) as u32,
                0x2b => u16at(rel(t + 2 + c)),
                0xb4 => u16at(t + 4),
                0xb7 => simple(u8at(t + 1) & 0xf).unwrap_or(4),
                _ => return Err(RPC_X_BAD_STUB_DATA),
            })
        }
    }

    /// A string's length in characters of `w` bytes, its end included.
    unsafe fn length(&self, at: u32, w: u32) -> u32 {
        let mut n = 0;
        while unsafe { core::slice::from_raw_parts((at + n * w) as *const u8, w as usize) }.iter().any(|b| *b != 0) {
            n += 1;
        }
        n + 1
    }

    /// The size of what the member layout at `m` describes.
    unsafe fn complex_size(&self, mut m: u32, at: u32) -> Res<u32> {
        let mut o = 0;
        unsafe {
            loop {
                let k = u8at(m);
                match k {
                    FC_END => return Ok(o),
                    FC_PAD => {}
                    0x36 => o += 4,
                    0x37 => o = (o + 1) & !1,
                    0x38 => o = (o + 3) & !3,
                    0x39 => o = (o + 7) & !7,
                    0x3d..=0x43 => o += (k - 0x3c) as u32,
                    FC_EMBEDDED_COMPLEX => {
                        o += u8at(m + 1) as u32;
                        o += self.size(rel(m + 2), at + o, at)?;
                        m += 3;
                    }
                    _ => o += simple(k).ok_or(RPC_X_BAD_STUB_DATA)?,
                }
                m += 1;
            }
        }
    }

    /// Each pointer of the pointer layout at `p` (if it is one), for the
    /// object at `at` (`count` elements in its array): its place, its
    /// type, and the structure it is in (the array's element).
    unsafe fn layout(p: u32, at: u32, count: u32, f: &mut dyn FnMut(u32, u32, u32) -> Res<()>) -> Res<()> {
        unsafe {
            if u8at(p) != 0x4b {
                return Ok(());
            }
            let mut q = p + 2;
            loop {
                match u8at(q) {
                    0x46 => {
                        f(at + u16at(q + 2), q + 6, at)?;
                        q += 10;
                    }
                    k @ (0x47 | 0x48) => {
                        let (n, h) = if k == 0x47 { (u16at(q + 2), q + 4) } else { (count, q + 2) };
                        let (inc, array, np) = (u16at(h), at + u16at(h + 2), u16at(h + 4));
                        for i in 0..n {
                            for j in 0..np {
                                let d = h + 6 + 8 * j;
                                f(at + i * inc + u16at(d), d + 4, array + i * inc)?;
                            }
                        }
                        q = h + 6 + 8 * np;
                    }
                    _ => return Ok(()),
                }
            }
        }
    }

    /// What the pointer type at `t` points to.
    unsafe fn pointee(t: u32) -> u32 {
        unsafe { if u8at(t + 1) & 8 != 0 { t + 2 } else { rel(t + 2) } }
    }

    /// The union arm for `tag` of the arms at `d`: its type's address, 0
    /// for an empty one.
    unsafe fn arm(d: u32, tag: u32) -> Res<u32> {
        unsafe {
            let n = u16at(d + 2) & 0xfff;
            let at = (0..n).map(|i| d + 4 + 6 * i).find(|&p| u32at(p) == tag).map_or(d + 4 + 6 * n, |p| p + 4);
            match u16at(at) {
                0xffff => Err(RPC_S_INVALID_TAG),
                0 => Ok(0),
                // A simple type's code: its low byte is the type.
                v if v >> 8 == 0x80 => Ok(at),
                _ => Ok(rel(at)),
            }
        }
    }

    /// Write the object at `at` (in the structure at `st`).
    pub unsafe fn put(&mut self, t: u32, at: u32, st: u32, w: &mut W) -> Res<()> {
        unsafe {
            let k = u8at(t);
            if let Some(n) = simple(k) {
                w.0.extend_from_slice(core::slice::from_raw_parts(at as *const u8, n as usize));
                return Ok(());
            }
            let c = self.corr_len();
            let flat = |w: &mut W, at: u32, n: u32| w.0.extend_from_slice(core::slice::from_raw_parts(at as *const u8, n as usize));
            match k {
                0x11..=0x14 => {
                    let p = u32at(at);
                    if p == 0 {
                        w.u8(0);
                        return if k == 0x11 { Err(RPC_X_NULL_REF_POINTER) } else { Ok(()) };
                    }
                    let to = Self::pointee(t);
                    w.u8(1);
                    // (An array's count may be in the structure that has
                    // the pointer.)
                    let n = self.size(to, p, st)?;
                    w.u32(n);
                    self.put(to, p, st, w)?;
                    // What the server's routine allocated goes now.
                    if self.server && u8at(t + 1) & 2 == 0 && !self.own(p) {
                        call_stdcall(u32at(self.stub + 8), &[p]);
                    }
                }
                0x15 | 0x16 => {
                    flat(w, at, u16at(t + 2));
                    if k == 0x16 {
                        Self::layout(t + 4, at, 0, &mut |p, d, e| self.put(d, p, e, w))?;
                    }
                }
                0x17..=0x19 => {
                    let n = u16at(t + 2);
                    flat(w, at, n);
                    let a = rel(t + 4);
                    if k == 0x18 {
                        Self::layout(t + 6, at, 0, &mut |p, d, e| self.put(d, p, e, w))?;
                    }
                    self.put(a, at + n, at, w)?;
                }
                0x1a => {
                    self.put_members(t + 8, at, w)?;
                    if i16at(t + 4) != 0 {
                        self.put(rel(t + 4), at + u16at(t + 2), at, w)?;
                    }
                }
                0x1b | 0x1c => {
                    let es = u16at(t + 2);
                    let max = self.corr(t + 4, st, at)?.0;
                    let (mut n, mut first, mut tail) = (max, 0, t + 4 + c);
                    if k == 0x1c {
                        (n, first) = self.corr(tail, st, at)?;
                        tail += c;
                    }
                    if n > max || first > max - n {
                        return Err(1734); // RPC_S_INVALID_BOUND
                    }
                    w.u32(first);
                    w.u32(n);
                    let from = at + first * es;
                    if simple(u8at(Self::element(tail))).is_some() || u8at(tail) == 0x4b || matches!(u8at(Self::element(tail)), 0x15 | 0x1d) {
                        flat(w, from, n * es);
                        Self::layout(tail, from, n, &mut |p, d, e| self.put(d, p, e, w))?;
                    } else {
                        let e = Self::element(tail);
                        for i in 0..n {
                            self.put(e, from + i * es, from + i * es, w)?;
                        }
                    }
                }
                0x1d..=0x20 => {
                    flat(w, at, self.size(t, at, st)?);
                    let p = t + [4, 6, 8 + c, 12 + c][(k - 0x1d) as usize];
                    Self::layout(p, at, 0, &mut |p, d, e| self.put(d, p, e, w))?;
                }
                0x21 => {
                    let m = t + 4 + 2 * c;
                    let max = if u32at(t + 4) == u32::MAX { u16at(t + 2) } else { self.corr(t + 4, st, at)?.0 };
                    let (n, first) = if u32at(t + 4 + c) == u32::MAX { (max, 0) } else { self.corr(t + 4 + c, st, at)? };
                    w.u32(first);
                    w.u32(n);
                    let es = self.complex_size(m, at)?;
                    for i in first..first + n {
                        self.put_members(m, at + i * es, w)?;
                    }
                }
                0x22 | 0x24 | 0x25..=0x29 => {
                    let cw = match k {
                        0x25 | 0x29 => 2,
                        0x24 | 0x28 => u8at(t + 1) as u32,
                        _ => 1,
                    };
                    let n = self.length(at, cw) * cw;
                    w.u32(n);
                    flat(w, at, n);
                }
                0x2a => {
                    let st_ = u8at(t + 1);
                    let tag = integer(st_ & 0xf, at);
                    w.u32(tag);
                    let a = Self::arm(t + 2, tag)?;
                    if a != 0 {
                        let o = at + (st_ >> 4) as u32;
                        self.put(a, o, o, w)?;
                    }
                }
                0x2b => {
                    let tag = self.corr(t + 2, st, at)?.0;
                    w.u32(tag);
                    let a = Self::arm(rel(t + 2 + c), tag)?;
                    if a != 0 {
                        self.put(a, at, at, w)?;
                    }
                }
                0x2f => {
                    let p = u32at(at);
                    let iid = if p != 0 { self.iid(t, st, at)? } else { Guid::NULL };
                    if let Some(f) = &mut self.visit {
                        f(at, &iid);
                        return Ok(());
                    }
                    crate::wire::put_iface(w, p, &iid)?;
                    if self.server && p != 0 {
                        crate::release(p);
                    }
                }
                0x30 => self.ctx.put(at, t, w)?,
                0xb4 if self.visit.is_some() => {
                    // A VARIANT may have one (VT_DISPATCH, VT_UNKNOWN).
                    if let (Some(f), 16, vt @ (9 | 13)) = (&mut self.visit, u16at(t + 4), u16at(at)) {
                        if u32at(at + 8) != 0 {
                            f(at + 8, &if vt == 9 { crate::com::IID_IDISPATCH } else { crate::com::IID_IUNKNOWN });
                        }
                    }
                }
                0xb4 => {
                    let q = u32at(self.stub + 0x38) + 16 * u16at(t + 2);
                    let mut cb = self.user_cb();
                    let cb = &mut cb as *mut _ as u32;
                    let n = call_stdcall(u32at(q), &[cb, 0, at]).0;
                    let buf = alloc::vec![0u64; n as usize / 8 + 2];
                    let b = buf.as_ptr() as u32;
                    let end = call_stdcall(u32at(q + 4), &[cb, b, at]).0;
                    w.bytes(core::slice::from_raw_parts(b as *const u8, end.wrapping_sub(b).min(n + 8) as usize));
                    if self.server {
                        call_stdcall(u32at(q + 12), &[cb, at]);
                    }
                }
                0xb7 => {
                    let n = simple(u8at(t + 1) & 0xf).unwrap_or(4);
                    flat(w, at, n);
                }
                _ => return Err(RPC_X_BAD_STUB_DATA),
            }
            Ok(())
        }
    }

    /// A USER_MARSHAL_CB: flags (the local context), the stub message.
    fn user_cb(&self) -> [u32; 8] {
        [2, 0, 0, 0x5552_4d43, 0, 0, 0, 0]
    }

    /// The interface an FC_IP pointer is of.
    unsafe fn iid(&self, t: u32, st: u32, at: u32) -> Res<Guid> {
        unsafe {
            if u8at(t + 1) == 0x5a {
                return Ok(((t + 2) as *const Guid).read_unaligned());
            }
            // iid_is: the correlation names the pointer to the IID.
            let p = self.corr(t + 2, st, at)?.0;
            if p == 0 { Err(RPC_X_NULL_REF_POINTER) } else { Ok((p as *const Guid).read_unaligned()) }
        }
    }

    /// Each member of the member layout at `m` of the structure at `at`:
    /// `f(type, place)`; 0 for a pointer, whose type comes from the
    /// structure's pointer list behind the layout.
    unsafe fn put_members(&mut self, m: u32, at: u32, w: &mut W) -> Res<()> {
        unsafe { self.members(m, at, &mut |s, t, p| s.put(t, p, at, w)) }
    }

    unsafe fn members(&mut self, m: u32, at: u32, f: &mut dyn FnMut(&mut Self, u32, u32) -> Res<()>) -> Res<()> {
        unsafe {
            // The pointers' descriptions follow the layout's end, at an
            // even address.
            let mut e = m;
            while u8at(e) != FC_END {
                e += if u8at(e) == FC_EMBEDDED_COMPLEX { 4 } else { 1 };
            }
            let mut ptrs = (e + 2) & !1;
            let (mut m, mut o) = (m, 0);
            loop {
                let k = u8at(m);
                match k {
                    FC_END => return Ok(()),
                    FC_PAD => {}
                    0x36 => {
                        f(self, ptrs, at + o)?;
                        ptrs += 4;
                        o += 4;
                    }
                    0x37 => o = (o + 1) & !1,
                    0x38 => o = (o + 3) & !3,
                    0x39 => o = (o + 7) & !7,
                    0x3d..=0x43 => o += (k - 0x3c) as u32,
                    FC_EMBEDDED_COMPLEX => {
                        o += u8at(m + 1) as u32;
                        let t = rel(m + 2);
                        f(self, t, at + o)?;
                        o += self.size(t, at + o, at)?;
                        m += 3;
                    }
                    _ => {
                        f(self, m, at + o)?;
                        o += simple(k).ok_or(RPC_X_BAD_STUB_DATA)?;
                    }
                }
                m += 1;
            }
        }
    }

    /// Read an object into its memory at `at`.
    pub unsafe fn get(&mut self, t: u32, at: u32, st: u32, r: &mut Rd) -> Res<()> {
        unsafe {
            let k = u8at(t);
            let flat = |r: &mut Rd, at: u32, n: u32| -> Res<()> {
                let b = r.take(n as usize)?;
                core::ptr::copy_nonoverlapping(b.as_ptr(), at as *mut u8, b.len());
                Ok(())
            };
            if let Some(n) = simple(k) {
                return flat(r, at, n);
            }
            let c = self.corr_len();
            match k {
                0x11..=0x14 => {
                    let old = if self.fresh { 0 } else { u32at(at) };
                    return self.get_pointer(t, at, old, r);
                }
                0x15 | 0x16 => {
                    let old = self.keep(at, u16at(t + 2));
                    flat(r, at, u16at(t + 2))?;
                    if k == 0x16 {
                        self.get_layout(t + 4, at, 0, at, &old, r)?;
                    }
                }
                0x17..=0x19 => {
                    let n = u16at(t + 2);
                    let old = self.keep(at, n);
                    flat(r, at, n)?;
                    if k == 0x18 {
                        self.get_layout(t + 6, at, 0, at, &old, r)?;
                    }
                    self.get(rel(t + 4), at + n, at, r)?;
                }
                0x1a => {
                    self.members(t + 8, at, &mut |s, t, p| s.get(t, p, at, r))?;
                    if i16at(t + 4) != 0 {
                        self.get(rel(t + 4), at + u16at(t + 2), at, r)?;
                    }
                }
                0x1b | 0x1c => {
                    let es = u16at(t + 2);
                    let (first, n) = (r.u32()?, r.u32()?);
                    let tail = t + 4 + if k == 0x1c { 2 * c } else { c };
                    let to = at + first * es;
                    if simple(u8at(Self::element(tail))).is_some() || u8at(tail) == 0x4b || matches!(u8at(Self::element(tail)), 0x15 | 0x1d) {
                        let old = if u8at(tail) == 0x4b { self.keep(to, n * es) } else { Vec::new() };
                        flat(r, to, n * es)?;
                        self.get_layout(tail, to, n, at, &old, r)?;
                    } else {
                        let e = Self::element(tail);
                        for i in 0..n {
                            self.get(e, to + i * es, to + i * es, r)?;
                        }
                    }
                }
                0x1d..=0x20 => {
                    let n = self.size(t, at, st)?;
                    let old = self.keep(at, n);
                    flat(r, at, n)?;
                    let p = t + [4, 6, 8 + c, 12 + c][(k - 0x1d) as usize];
                    self.get_layout(p, at, 0, at, &old, r)?;
                }
                0x21 => {
                    let m = t + 4 + 2 * c;
                    let (first, n) = (r.u32()?, r.u32()?);
                    let es = self.complex_size(m, at)?;
                    for i in first..first + n {
                        let e = at + i * es;
                        self.members(m, e, &mut |s, t, p| s.get(t, p, e, r))?;
                    }
                }
                0x22 | 0x24 | 0x25..=0x29 => {
                    let n = r.u32()?;
                    flat(r, at, n)?;
                }
                0x2a => {
                    let d = u8at(t + 1);
                    let tag = r.u32()?;
                    match simple(d & 0xf) {
                        Some(1) => *(at as *mut u8) = tag as u8,
                        Some(2) => (at as *mut u16).write_unaligned(tag as u16),
                        _ => put32(at, tag),
                    }
                    let a = Self::arm(t + 2, tag)?;
                    if a != 0 {
                        let o = at + (d >> 4) as u32;
                        self.get(a, o, o, r)?;
                    }
                }
                0x2b => {
                    let tag = r.u32()?;
                    let a = Self::arm(rel(t + 2 + c), tag)?;
                    if a != 0 {
                        self.get(a, at, at, r)?;
                    }
                }
                0x2f => {
                    put32(at, 0);
                    put32(at, crate::wire::get_iface(r)?);
                }
                0x30 => self.ctx.get(at, t, r)?,
                0xb4 => {
                    let q = u32at(self.stub + 0x38) + 16 * u16at(t + 2);
                    let n = r.u32()? as usize;
                    let b = r.take(n)?;
                    let mut buf = alloc::vec![0u64; n / 8 + 1];
                    core::ptr::copy_nonoverlapping(b.as_ptr(), buf.as_mut_ptr() as *mut u8, n);
                    if self.server || self.fresh {
                        core::ptr::write_bytes(at as *mut u8, 0, u16at(t + 4) as usize);
                    }
                    let mut cb = self.user_cb();
                    call_stdcall(u32at(q + 8), &[&mut cb as *mut _ as u32, buf.as_ptr() as u32, at]);
                }
                0xb7 => {
                    let n = simple(u8at(t + 1) & 0xf).unwrap_or(4);
                    flat(r, at, n)?;
                }
                _ => return Err(RPC_X_BAD_STUB_DATA),
            }
            Ok(())
        }
    }

    /// The bytes at `at` before they are read over (the pointers in them
    /// tell where their objects go).
    unsafe fn keep(&self, at: u32, n: u32) -> Vec<u8> {
        if self.fresh || self.server {
            return Vec::new();
        }
        unsafe { core::slice::from_raw_parts(at as *const u8, n as usize) }.to_vec()
    }

    unsafe fn get_layout(&mut self, p: u32, at: u32, count: u32, _st: u32, old: &[u8], r: &mut Rd) -> Res<()> {
        unsafe {
            Self::layout(p, at, count, &mut |place, d, _| {
                let o = (place - at) as usize;
                let was = old.get(o..o + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()));
                // (The old flat bytes may be garbage only for [out] ones,
                // which are `fresh`.)
                self.get_pointer(d, place, was, r)
            })
        }
    }

    unsafe fn get_pointer(&mut self, t: u32, at: u32, old: u32, r: &mut Rd) -> Res<()> {
        unsafe {
            if r.u8()? == 0 {
                put32(at, 0);
                return Ok(());
            }
            let n = r.u32()?;
            let p = if old != 0 && !self.server { old } else { self.alloc(n)? };
            put32(at, p);
            self.get(Self::pointee(t), p, p, r)
        }
    }

    /// The server's memory for what an [out] reference points to.
    pub unsafe fn out(&mut self, t: u32) -> Res<u32> {
        // (A conformant structure's size cannot be known before it is
        // filled in: MIDL has no such parameters.)
        let blank = [0u64; 32];
        let n = unsafe { self.size(t, blank.as_ptr() as u32, blank.as_ptr() as u32) }?;
        self.alloc(n)
    }
}
