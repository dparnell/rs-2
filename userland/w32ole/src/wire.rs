//! The bytes of a call between processes (rpc.rs): numbers, strings,
//! GUIDs, VARIANTs (by-reference ones with their values), SAFEARRAYs,
//! interface pointers (as object references: the other process gets a
//! proxy, proxy.rs) and parameters of the types invoke.rs's `Kind`
//! describes.

use alloc::{boxed::Box, vec::Vec};

use crate::com::Guid;
use crate::invoke::Kind;
use crate::safearray::{self, Bound, SafeArray};
use crate::variant::{self, Variant, VT_BSTR, VT_BYREF, VT_DISPATCH, VT_EMPTY, VT_UNKNOWN, VT_VARIANT};
use crate::{alloc_zeroed, bstr, free};

const VT_ARRAY: u16 = 0x2000;
const VT_DECIMAL: u16 = 14;
const VT_RECORD: u16 = 36;
pub const RPC_E_INVALID_DATA: u32 = 0x8001_0107;

#[derive(Default)]
pub struct W(pub Vec<u8>);

impl W {
    pub fn u8(&mut self, v: u8) {
        self.0.push(v);
    }
    pub fn u16(&mut self, v: u16) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn u32(&mut self, v: u32) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn u64(&mut self, v: u64) {
        self.0.extend_from_slice(&v.to_le_bytes());
    }
    pub fn guid(&mut self, g: &Guid) {
        self.0.extend_from_slice(&g.to_bytes());
    }
    pub fn bytes(&mut self, b: &[u8]) {
        self.u32(b.len() as u32);
        self.0.extend_from_slice(b);
    }
    /// A string (u32::MAX for none).
    pub fn wstr(&mut self, s: Option<&[u16]>) {
        match s {
            None => self.u32(u32::MAX),
            Some(s) => {
                self.u32(s.len() as u32);
                for &c in s {
                    self.u16(c);
                }
            }
        }
    }
    pub fn bstr(&mut self, b: *const u16) {
        if b.is_null() {
            self.wstr(None);
        } else {
            self.wstr(Some(unsafe { bstr::chars(b) }));
        }
    }
}

pub struct Rd<'a> {
    b: &'a [u8],
    p: usize,
}

pub type Res<T> = Result<T, u32>;

impl<'a> Rd<'a> {
    pub fn new(b: &'a [u8]) -> Self {
        Rd { b, p: 0 }
    }
    fn take(&mut self, n: usize) -> Res<&'a [u8]> {
        let s = self.b.get(self.p..self.p + n).ok_or(RPC_E_INVALID_DATA)?;
        self.p += n;
        Ok(s)
    }
    pub fn u8(&mut self) -> Res<u8> {
        Ok(self.take(1)?[0])
    }
    pub fn u16(&mut self) -> Res<u16> {
        let s = self.take(2)?;
        Ok(u16::from_le_bytes([s[0], s[1]]))
    }
    pub fn u32(&mut self) -> Res<u32> {
        let s = self.take(4)?;
        Ok(u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
    }
    pub fn u64(&mut self) -> Res<u64> {
        Ok(self.u32()? as u64 | (self.u32()? as u64) << 32)
    }
    pub fn guid(&mut self) -> Res<Guid> {
        Ok(Guid::from_bytes(self.take(16)?))
    }
    pub fn bytes(&mut self) -> Res<&'a [u8]> {
        let n = self.u32()? as usize;
        self.take(n)
    }
    pub fn wstr(&mut self) -> Res<Option<Vec<u16>>> {
        let n = self.u32()?;
        if n == u32::MAX {
            return Ok(None);
        }
        let s = self.take(n as usize * 2)?;
        Ok(Some(s.chunks(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect()))
    }
    /// A BSTR (allocated; null for none).
    pub fn bstr(&mut self) -> Res<*mut u16> {
        Ok(match self.wstr()? {
            None => core::ptr::null_mut(),
            Some(s) => bstr::from_slice(&s),
        })
    }
}

// ---- Interface pointers ----

/// An interface pointer: an object reference to the object's stub (rpc.rs
/// exports it), or none.
pub unsafe fn put_iface(w: &mut W, p: u32, iid: &Guid) -> Res<()> {
    if p == 0 {
        w.u8(0);
        return Ok(());
    }
    let r = unsafe { crate::rpc::export(p, iid)? };
    w.u8(1);
    r.write(w);
    Ok(())
}

/// The interface pointer an object reference stands for (a new local
/// reference: the object itself if it lives here, else a proxy).
pub unsafe fn get_iface(r: &mut Rd) -> Res<u32> {
    if r.u8()? == 0 {
        return Ok(0);
    }
    let o = crate::rpc::ObjRef::read(r)?;
    unsafe { crate::rpc::import(&o) }
}

// ---- VARIANTs ----

/// A value of type `vt` (no VT_BYREF) at `p`.
pub unsafe fn put_value(w: &mut W, vt: u16, p: *const u8) -> Res<()> {
    unsafe {
        if vt & VT_ARRAY != 0 {
            return put_array(w, *(p as *const *mut SafeArray));
        }
        match vt {
            VT_EMPTY | 1 => {}
            VT_BSTR => w.bstr(*(p as *const *const u16)),
            VT_UNKNOWN => put_iface(w, *(p as *const u32), &crate::com::IID_IUNKNOWN)?,
            VT_DISPATCH => put_iface(w, *(p as *const u32), &crate::com::IID_IDISPATCH)?,
            VT_VARIANT => put_variant(w, &*(p as *const Variant))?,
            VT_DECIMAL => w.0.extend_from_slice(core::slice::from_raw_parts(p, 16)),
            _ => {
                let n = variant::size_of(vt).ok_or(crate::invoke::DISP_E_BADVARTYPE)?;
                w.0.extend_from_slice(core::slice::from_raw_parts(p, n as usize));
            }
        }
    }
    Ok(())
}

/// Read a value of type `vt` into `p` (which owns it after).
pub unsafe fn get_value(r: &mut Rd, vt: u16, p: *mut u8) -> Res<()> {
    unsafe {
        if vt & VT_ARRAY != 0 {
            *(p as *mut *mut SafeArray) = get_array(r)?;
            return Ok(());
        }
        match vt {
            VT_EMPTY | 1 => {}
            VT_BSTR => *(p as *mut *mut u16) = r.bstr()?,
            VT_UNKNOWN | VT_DISPATCH => *(p as *mut u32) = get_iface(r)?,
            VT_VARIANT => *(p as *mut Variant) = get_variant(r)?,
            VT_DECIMAL => core::ptr::copy_nonoverlapping(r.take(16)?.as_ptr(), p, 16),
            _ => {
                let n = variant::size_of(vt).ok_or(crate::invoke::DISP_E_BADVARTYPE)? as usize;
                core::ptr::copy_nonoverlapping(r.take(n)?.as_ptr(), p, n);
            }
        }
    }
    Ok(())
}

/// A VARIANT: its type, then its value (a VT_BYREF one's: the value it
/// points to).
pub unsafe fn put_variant(w: &mut W, v: &Variant) -> Res<()> {
    w.u16(v.vt);
    let base = v.vt & !VT_BYREF;
    if base == VT_RECORD {
        return Err(crate::invoke::DISP_E_BADVARTYPE);
    }
    if v.vt & VT_BYREF != 0 {
        let p = v.val as u32 as *const u8;
        w.u8(!p.is_null() as u8);
        if !p.is_null() {
            unsafe { put_value(w, base, p)? };
        }
        Ok(())
    } else if base == VT_DECIMAL {
        // The whole VARIANT is the DECIMAL (its type in the reserved
        // word).
        w.0.extend_from_slice(unsafe { core::slice::from_raw_parts(v as *const Variant as *const u8, 16) });
        Ok(())
    } else {
        unsafe { put_value(w, base, &v.val as *const u64 as *const u8) }
    }
}

/// Read a VARIANT. A VT_BYREF one gets storage for its value
/// ([`free_byref`] frees it).
pub unsafe fn get_variant(r: &mut Rd) -> Res<Variant> {
    let vt = r.u16()?;
    let mut v = Variant { vt, r: [0; 3], val: 0 };
    let base = vt & !VT_BYREF;
    if vt & VT_BYREF != 0 {
        if r.u8()? != 0 {
            let p = alloc_zeroed(16);
            unsafe { get_value(r, base, p)? };
            v.val = p as u32 as u64;
        }
    } else if base == VT_DECIMAL {
        unsafe { core::ptr::copy_nonoverlapping(r.take(16)?.as_ptr(), &mut v as *mut Variant as *mut u8, 16) };
        v.vt = VT_DECIMAL;
    } else {
        unsafe { get_value(r, base, &mut v.val as *mut u64 as *mut u8)? };
    }
    Ok(v)
}

/// Free a VARIANT from [`get_variant`]: its value, and a VT_BYREF one's
/// storage.
pub unsafe fn free_variant(v: &mut Variant) {
    unsafe {
        if v.vt & VT_BYREF != 0 {
            let p = v.val as u32 as *mut u8;
            if !p.is_null() {
                variant::clear_value(v.vt & !VT_BYREF, p);
                free(p);
            }
            v.vt = VT_EMPTY;
        } else {
            variant::VariantClear(v);
        }
    }
}

// ---- SAFEARRAYs ----

pub unsafe fn put_array(w: &mut W, a: *mut SafeArray) -> Res<()> {
    if a.is_null() {
        w.u8(0);
        return Ok(());
    }
    w.u8(1);
    unsafe {
        let mut vt = 0u16;
        safearray::SafeArrayGetVartype(a, &mut vt);
        let dims = (*a).dims as usize;
        w.u16(vt);
        w.u16(dims as u16);
        w.u32((*a).elem);
        let bounds = core::slice::from_raw_parts((a as *const u8).add(16) as *const Bound, dims);
        let mut count = 1usize;
        for b in bounds {
            w.u32(b.count);
            w.u32(b.lower as u32);
            count = count.saturating_mul(b.count as usize);
        }
        let data = (*a).data;
        let elem = (*a).elem as usize;
        match vt {
            VT_BSTR | VT_UNKNOWN | VT_DISPATCH | VT_VARIANT => {
                for i in 0..count {
                    put_value(w, vt, data.add(i * elem))?;
                }
            }
            _ => w.bytes(core::slice::from_raw_parts(data, count * elem)),
        }
    }
    Ok(())
}

pub unsafe fn get_array(r: &mut Rd) -> Res<*mut SafeArray> {
    if r.u8()? == 0 {
        return Ok(core::ptr::null_mut());
    }
    let vt = r.u16()?;
    let dims = r.u16()? as usize;
    let elem = r.u32()? as usize;
    let mut bounds = Vec::new();
    let mut count = 1usize;
    for _ in 0..dims {
        let b = Bound { count: r.u32()?, lower: r.u32()? as i32 };
        count = count.saturating_mul(b.count as usize);
        bounds.push(b);
    }
    // SafeArrayCreate takes the bounds first dimension first; the
    // descriptor keeps them last first.
    bounds.reverse();
    let a = if variant::size_of(vt).is_some() {
        unsafe { safearray::SafeArrayCreate(vt as u32, dims as u32, bounds.as_ptr()) }
    } else {
        let mut a = core::ptr::null_mut();
        unsafe {
            safearray::SafeArrayAllocDescriptor(dims as u32, &mut a);
            if !a.is_null() {
                (*a).elem = elem as u32;
                let d = core::slice::from_raw_parts_mut((a as *mut u8).add(16) as *mut Bound, dims);
                for (x, b) in d.iter_mut().zip(bounds.iter().rev()) {
                    *x = *b;
                }
                safearray::SafeArrayAllocData(a);
            }
        }
        a
    };
    if a.is_null() {
        return Err(crate::E_OUTOFMEMORY);
    }
    unsafe {
        let data = (*a).data;
        let el = (*a).elem as usize;
        match vt {
            VT_BSTR | VT_UNKNOWN | VT_DISPATCH | VT_VARIANT => {
                for i in 0..count {
                    get_value(r, vt, data.add(i * el))?;
                }
            }
            _ => {
                let b = r.bytes()?;
                core::ptr::copy_nonoverlapping(b.as_ptr(), data, b.len().min(count * el));
            }
        }
    }
    Ok(a)
}

// ---- Parameters by kind ----

/// The bytes storage for a value of a kind needs.
pub fn storage(k: &Kind) -> usize {
    match k {
        Kind::Val(v) => variant::size_of(*v).unwrap_or(16).max(4) as usize,
        Kind::Variant => 16,
        Kind::Record(n) => *n as usize,
        _ => 4,
    }
}

/// A value of a kind at `p`.
pub unsafe fn put_kind(w: &mut W, k: &Kind, p: *const u8) -> Res<()> {
    unsafe {
        match k {
            Kind::Val(vt) => put_value(w, *vt, p),
            Kind::Variant => put_variant(w, &*(p as *const Variant)),
            Kind::Iface(iid, _) => put_iface(w, *(p as *const u32), iid),
            Kind::Array(_) => put_array(w, *(p as *const *mut SafeArray)),
            Kind::CStr(wide) => {
                let s = *(p as *const u32);
                if s == 0 {
                    w.wstr(None);
                } else if *wide {
                    w.wstr(Some(crate::wstr(s as *const u16)));
                } else {
                    let mut v = Vec::new();
                    let mut q = s as *const u8;
                    while *q != 0 {
                        v.push(*q as u16);
                        q = q.add(1);
                    }
                    w.wstr(Some(&v));
                }
                Ok(())
            }
            Kind::Record(n) => {
                w.bytes(core::slice::from_raw_parts(p, *n as usize));
                Ok(())
            }
            Kind::Ptr(inner) => {
                let q = *(p as *const u32) as *const u8;
                w.u8(!q.is_null() as u8);
                if !q.is_null() {
                    put_kind(w, inner, q)?;
                }
                Ok(())
            }
            Kind::Void | Kind::Unsupported => Err(crate::invoke::DISP_E_BADVARTYPE),
        }
    }
}

/// Read a value of a kind into `p` (owned after; a pointer gets storage
/// that [`free_kind`] frees).
pub unsafe fn get_kind(r: &mut Rd, k: &Kind, p: *mut u8) -> Res<()> {
    unsafe {
        match k {
            Kind::Val(vt) => get_value(r, *vt, p),
            Kind::Variant => {
                *(p as *mut Variant) = get_variant(r)?;
                Ok(())
            }
            Kind::Iface(..) => {
                *(p as *mut u32) = get_iface(r)?;
                Ok(())
            }
            Kind::Array(_) => {
                *(p as *mut *mut SafeArray) = get_array(r)?;
                Ok(())
            }
            Kind::CStr(wide) => {
                let s = r.wstr()?;
                *(p as *mut u32) = match s {
                    None => 0,
                    Some(s) => {
                        let q = alloc_zeroed((s.len() as u32 + 1) * 2);
                        for (i, &c) in s.iter().enumerate() {
                            if *wide {
                                *(q as *mut u16).add(i) = c;
                            } else {
                                *q.add(i) = c as u8;
                            }
                        }
                        q as u32
                    }
                };
                Ok(())
            }
            Kind::Record(n) => {
                let b = r.bytes()?;
                core::ptr::copy_nonoverlapping(b.as_ptr(), p, b.len().min(*n as usize));
                Ok(())
            }
            Kind::Ptr(inner) => {
                if r.u8()? == 0 {
                    *(p as *mut u32) = 0;
                    return Ok(());
                }
                let q = alloc_zeroed(storage(inner) as u32);
                *(p as *mut u32) = q as u32;
                get_kind(r, inner, q)
            }
            Kind::Void | Kind::Unsupported => Err(crate::invoke::DISP_E_BADVARTYPE),
        }
    }
}

/// Free what a value of a kind at `p` owns (and a pointer's storage from
/// [`get_kind`]).
pub unsafe fn free_kind(k: &Kind, p: *mut u8) {
    unsafe {
        match k {
            Kind::Val(vt) => variant::clear_value(*vt, p),
            Kind::Variant => free_variant(&mut *(p as *mut Variant)),
            Kind::Iface(..) => {
                crate::release(*(p as *const u32));
                *(p as *mut u32) = 0;
            }
            Kind::Array(_) => {
                safearray::SafeArrayDestroy(*(p as *const *mut SafeArray));
                *(p as *mut u32) = 0;
            }
            Kind::CStr(_) => {
                free(*(p as *const u32) as *mut u8);
                *(p as *mut u32) = 0;
            }
            Kind::Ptr(inner) => {
                let q = *(p as *const u32) as *mut u8;
                if !q.is_null() {
                    free_kind(inner, q);
                    free(q);
                }
                *(p as *mut u32) = 0;
            }
            _ => {}
        }
    }
}

/// Storage for a value of a kind, zeroed (a VARIANT empty).
pub fn new_storage(k: &Kind) -> Box<[u8]> {
    alloc::vec![0u8; storage(k).max(16)].into_boxed_slice()
}
