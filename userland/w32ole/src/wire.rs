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

/// The size of a SAFEARRAY without its bounds.
const ARRAY_HEAD: usize = crate::at(16, 24);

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
    pub fn take(&mut self, n: usize) -> Res<&'a [u8]> {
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

/// An interface pointer: none (0); an object reference to the object's
/// stub, rpc.rs exporting it (1); or, for an object that marshals itself
/// (IMarshal with an unmarshal class of its own: Office's balloon
/// manager), the interface's IID, that class and the object's marshal
/// data (2).
pub unsafe fn put_iface(w: &mut W, p: usize, iid: &Guid) -> Res<()> {
    unsafe { put_iface_ctx(w, p, iid, MSHCTX_LOCAL) }
}

/// put_iface in a marshaling context (MSHCTX_LOCAL for another process,
/// MSHCTX_INPROC for another thread here): an object that marshals
/// itself is asked in that context.
pub unsafe fn put_iface_ctx(w: &mut W, p: usize, iid: &Guid, ctx: u32) -> Res<()> {
    if p == 0 {
        w.u8(0);
        return Ok(());
    }
    if let Some((clsid, data)) = unsafe { custom_marshal(p, iid, ctx)? } {
        w.u8(2);
        w.guid(iid);
        w.guid(&clsid);
        w.bytes(&data);
        return Ok(());
    }
    let r = unsafe { crate::rpc::export(p, iid)? };
    w.u8(1);
    r.write(w);
    Ok(())
}

/// The interface pointer an object reference stands for (a new local
/// reference: the object itself if it lives here, else a proxy, or what
/// the object's unmarshal class makes of its marshal data).
pub unsafe fn get_iface(r: &mut Rd) -> Res<usize> {
    match r.u8()? {
        0 => Ok(0),
        2 => {
            let iid = r.guid()?;
            let clsid = r.guid()?;
            let data = r.bytes()?;
            unsafe { custom_unmarshal(&clsid, data, &iid) }
        }
        // A moniker by value, and a bind context (a new one): oleproxy.rs.
        3 => {
            let mut b = r.bytes()?;
            let mk = crate::moniker::read(&mut |n| {
                let (a, z) = (b.get(..n)?, b.get(n..)?);
                b = z;
                Some(a.to_vec())
            });
            mk.ok_or(crate::E_FAIL)
        }
        4 => {
            let mut bc = 0usize;
            unsafe { crate::moniker::CreateBindCtx(0, &mut bc) };
            Ok(bc)
        }
        _ => {
            let o = crate::rpc::ObjRef::read(r)?;
            unsafe { crate::rpc::import(&o) }
        }
    }
}

// ---- Custom marshaling (IMarshal) ----

const IID_IMARSHAL: Guid = Guid { d1: 0x0000_0003, d2: 0, d3: 0, d4: [0xc0, 0, 0, 0, 0, 0, 0, 0x46] };
const CLSID_STDMARSHAL: Guid = Guid { d1: 0x0000_0017, d2: 0, d3: 0, d4: [0xc0, 0, 0, 0, 0, 0, 0, 0x46] };
/// The free-threaded marshaler's in-process class (for another process
/// it marshals the standard way).
const CLSID_INPROCFREEMARSHALER: Guid = Guid { d1: 0x0000_033a, d2: 0, d3: 0, d4: [0xc0, 0, 0, 0, 0, 0, 0, 0x46] };
pub const MSHCTX_LOCAL: u32 = 0;
const MSHLFLAGS_NORMAL: usize = 0;

/// An object that marshals itself: its unmarshal class and the data its
/// IMarshal::MarshalInterface writes, for another process on this
/// machine. None: the standard way.
pub unsafe fn custom_marshal(p: usize, iid: &Guid, ctx: u32) -> Res<Option<(Guid, Vec<u8>)>> {
    // A proxy of ours stands for an object in another process: passed on
    // by reference to it.
    if unsafe { crate::proxy::remote_of(p) }.is_some() {
        return Ok(None);
    }
    if crate::tracing() {
        crate::trace(format_args!("marshal {:#x} {}", p, alloc::string::String::from_utf16_lossy(&crate::com::guid_string(iid))));
    }
    let m = unsafe { crate::query(p, &IID_IMARSHAL) };
    if m == 0 {
        return Ok(None);
    }
    let ip = iid as *const Guid as usize;
    let mut clsid = Guid::NULL;
    let hr = unsafe { crate::call_method(m, 3, &[ip, p, ctx as usize, 0, MSHLFLAGS_NORMAL, &mut clsid as *mut Guid as usize]) };
    if hr != 0 || clsid == CLSID_STDMARSHAL || clsid == CLSID_INPROCFREEMARSHALER || clsid == Guid::NULL {
        unsafe { crate::call_method(m, 2, &[]) };
        return Ok(None);
    }
    let mut s = 0usize;
    let hr = unsafe { crate::ole2::CreateStreamOnHGlobal(0, 1, &mut s) };
    if hr != 0 {
        unsafe { crate::call_method(m, 2, &[]) };
        return Err(hr);
    }
    let hr = unsafe { crate::call_method(m, 5, &[s, ip, p, ctx as usize, 0, MSHLFLAGS_NORMAL]) };
    unsafe { crate::call_method(m, 2, &[]) };
    let data = if hr == 0 { unsafe { stream_bytes(s) } } else { Err(hr) };
    unsafe { crate::call_method(s, 2, &[]) };
    if crate::tracing() {
        crate::trace(format_args!("custom marshal {} by {}: {:#x}", alloc::string::String::from_utf16_lossy(&crate::com::guid_string(iid)), alloc::string::String::from_utf16_lossy(&crate::com::guid_string(&clsid)), hr));
    }
    Ok(Some((clsid, data?)))
}

/// Everything in a stream (from its start).
unsafe fn stream_bytes(s: usize) -> Res<Vec<u8>> {
    let mut end = [0u32; 2];
    // IStream::Seek(0, STREAM_SEEK_END) for the size, then from the start.
    let hr = unsafe { crate::ole2::seek(s, 0, 2, end.as_mut_ptr() as usize) };
    if hr != 0 {
        return Err(hr);
    }
    let n = end[0] as usize;
    unsafe { crate::ole2::seek(s, 0, 0, 0) };
    let mut b = alloc::vec![0u8; n];
    let mut got = 0u32;
    let hr = unsafe { crate::call_method(s, 3, &[b.as_mut_ptr() as usize, n, &mut got as *mut u32 as usize]) };
    if hr != 0 && hr != 1 {
        return Err(hr);
    }
    b.truncate(got as usize);
    Ok(b)
}

/// The object custom marshal data stands for: the unmarshal class's
/// IMarshal::UnmarshalInterface (in-process) reads it.
pub unsafe fn custom_unmarshal(clsid: &Guid, data: &[u8], iid: &Guid) -> Res<usize> {
    let mut m = 0usize;
    let hr = unsafe { crate::com::CoCreateInstance(clsid, 0, 1, &IID_IMARSHAL, &mut m) };
    if hr != 0 || m == 0 {
        if crate::tracing() {
            crate::trace(format_args!("custom unmarshal: no {}: {:#x}", alloc::string::String::from_utf16_lossy(&crate::com::guid_string(clsid)), hr));
        }
        return Err(if hr != 0 { hr } else { crate::E_NOINTERFACE });
    }
    let mut s = 0usize;
    let hr = unsafe { crate::ole2::CreateStreamOnHGlobal(0, 1, &mut s) };
    if hr != 0 {
        unsafe { crate::call_method(m, 2, &[]) };
        return Err(hr);
    }
    let mut put = 0u32;
    unsafe { crate::call_method(s, 4, &[data.as_ptr() as usize, data.len(), &mut put as *mut u32 as usize]) };
    unsafe { crate::ole2::seek(s, 0, 0, 0) };
    let mut out = 0usize;
    let hr = unsafe { crate::call_method(m, 6, &[s, iid as *const Guid as usize, &mut out as *mut usize as usize]) };
    unsafe { crate::call_method(s, 2, &[]) };
    unsafe { crate::call_method(m, 2, &[]) };
    if crate::tracing() {
        crate::trace(format_args!("custom unmarshal {} by {}: {:#x}", alloc::string::String::from_utf16_lossy(&crate::com::guid_string(iid)), alloc::string::String::from_utf16_lossy(&crate::com::guid_string(clsid)), hr));
    }
    if hr != 0 {
        return Err(hr);
    }
    Ok(out)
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
            VT_UNKNOWN => put_iface(w, *(p as *const usize), &crate::com::IID_IUNKNOWN)?,
            VT_DISPATCH => put_iface(w, *(p as *const usize), &crate::com::IID_IDISPATCH)?,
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
            VT_UNKNOWN | VT_DISPATCH => *(p as *mut usize) = get_iface(r)?,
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
        let p = v.val as usize as *const u8;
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
    let mut v = Variant { vt, r: [0; 3], x: [0; variant::X], val: 0 };
    let base = vt & !VT_BYREF;
    if vt & VT_BYREF != 0 {
        if r.u8()? != 0 {
            let p = alloc_zeroed(size_of::<Variant>());
            unsafe { get_value(r, base, p)? };
            v.val = p as u64;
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
            let p = v.val as usize as *mut u8;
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
        let bounds = core::slice::from_raw_parts((a as *const u8).add(ARRAY_HEAD) as *const Bound, dims);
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
                let d = core::slice::from_raw_parts_mut((a as *mut u8).add(ARRAY_HEAD) as *mut Bound, dims);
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
        Kind::Val(v) => (variant::size_of(*v).unwrap_or(16) as usize).max(crate::PTR),
        Kind::Variant => size_of::<Variant>(),
        Kind::Record(n) => *n as usize,
        _ => crate::PTR,
    }
}

/// A value of a kind at `p`.
pub unsafe fn put_kind(w: &mut W, k: &Kind, p: *const u8) -> Res<()> {
    unsafe {
        match k {
            Kind::Val(vt) => put_value(w, *vt, p),
            Kind::Variant => put_variant(w, &*(p as *const Variant)),
            Kind::Iface(iid, _) => put_iface(w, *(p as *const usize), iid),
            Kind::Array(_) => put_array(w, *(p as *const *mut SafeArray)),
            Kind::CStr(wide) => {
                let s = *(p as *const usize);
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
                let q = *(p as *const usize) as *const u8;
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
                *(p as *mut usize) = get_iface(r)?;
                Ok(())
            }
            Kind::Array(_) => {
                *(p as *mut *mut SafeArray) = get_array(r)?;
                Ok(())
            }
            Kind::CStr(wide) => {
                let s = r.wstr()?;
                *(p as *mut usize) = match s {
                    None => 0,
                    Some(s) => {
                        let q = alloc_zeroed((s.len() + 1) * 2);
                        for (i, &c) in s.iter().enumerate() {
                            if *wide {
                                *(q as *mut u16).add(i) = c;
                            } else {
                                *q.add(i) = c as u8;
                            }
                        }
                        q as usize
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
                    *(p as *mut usize) = 0;
                    return Ok(());
                }
                let q = alloc_zeroed(storage(inner));
                *(p as *mut usize) = q as usize;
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
                crate::release(*(p as *const usize));
                *(p as *mut usize) = 0;
            }
            Kind::Array(_) => {
                safearray::SafeArrayDestroy(*(p as *const *mut SafeArray));
                *(p as *mut usize) = 0;
            }
            Kind::CStr(_) => {
                free(*(p as *const usize) as *mut u8);
                *(p as *mut usize) = 0;
            }
            Kind::Ptr(inner) => {
                let q = *(p as *const usize) as *mut u8;
                if !q.is_null() {
                    free_kind(inner, q);
                    free(q);
                }
                *(p as *mut usize) = 0;
            }
            _ => {}
        }
    }
}

/// Storage for a value of a kind, zeroed (a VARIANT empty).
pub fn new_storage(k: &Kind) -> Box<[u8]> {
    alloc::vec![0u8; storage(k).max(size_of::<Variant>())].into_boxed_slice()
}
