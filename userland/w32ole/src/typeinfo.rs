//! ITypeLib(2) and ITypeInfo(2) over typelib.rs's model.
//!
//! A dual interface has two views, as on Windows: its TKIND_DISPATCH one
//! (what GetTypeInfo and GetTypeInfoOfGuid give: its functions as a
//! dispinterface's, a [retval] parameter becoming the result, inheriting
//! IDispatch) and its TKIND_INTERFACE one (GetRefTypeOfImplType(-1) and
//! GetRefTypeInfo: the vtable's functions as they are). ITypeInfo::Invoke
//! is in invoke.rs.
//!
//! The objects live as long as the process (so do their libraries):
//! AddRef and Release only count.

use alloc::vec::Vec;

use crate::com::{Guid, IID_ITYPEINFO, IID_ITYPEINFO2, IID_ITYPELIB, IID_ITYPELIB2, IID_IUNKNOWN};
use crate::typelib::*;
use crate::variant::Variant;
use crate::{alloc_zeroed, at, bstr, free, thunk, wstr, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, PTR, S_OK};

/// A PARAMDESCEX: its size, and a parameter's default at 8.
const PARAMDESCEX: usize = 8 + size_of::<Variant>();

pub const MEMBERID_NIL: i32 = -1;

/// TYPE_E_ELEMENTNOTFOUND, traced (SET W32OLE=1).
fn nf(what: &str) -> u32 {
    if crate::tracing() {
        crate::trace(format_args!("{what}: element not found"));
    }
    TYPE_E_ELEMENTNOTFOUND
}
const DISP_E_UNKNOWNNAME: u32 = 0x8002_0006;
const TYPE_E_BADMODULEKIND: u32 = 0x8002_80bd;

/// A type info object: (library, index, view).
#[repr(C)]
pub struct TInfo {
    vtbl: *const usize,
    pub lib: &'static TypeLib,
    pub index: u32,
    /// 1: a dual interface's TKIND_INTERFACE view.
    pub twin: u32,
}

impl TInfo {
    pub fn info(&self) -> &'static Info {
        &self.lib.infos[self.index as usize]
    }

    /// The kind this view shows.
    pub fn kind(&self) -> u32 {
        if self.twin != 0 { TKIND_INTERFACE } else { self.info().kind }
    }

    /// Whether functions are shown as a dispinterface's (a dual's
    /// TKIND_DISPATCH view).
    pub fn disp_view(&self) -> bool {
        self.twin == 0 && self.info().dual()
    }
}

/// The type info object of (lib, index, twin).
pub fn object(lib: &'static TypeLib, index: usize, twin: bool) -> usize {
    let twin = twin && lib.infos[index].dual();
    let key = (index as u32) << 1 | twin as u32;
    lib.objs.with(|v| {
        if let Some(&(_, o)) = v.iter().find(|e| e.0 == key) {
            return o;
        }
        let o = alloc::boxed::Box::leak(alloc::boxed::Box::new(TInfo { vtbl: TYPEINFO_VTBL.ptr(), lib, index: index as u32, twin: twin as u32 }))
            as *mut TInfo as usize;
        v.push((key, o));
        o
    })
}

/// A type info pointer as ours (W32OLE's own objects only).
pub unsafe fn from_itypeinfo(p: usize) -> Option<&'static TInfo> {
    if p == 0 {
        return None;
    }
    let t = p as *const TInfo;
    (unsafe { (*t).vtbl } == TYPEINFO_VTBL.ptr()).then(|| unsafe { &*t })
}

pub fn typelib_vtbl() -> *const usize {
    TYPELIB_VTBL.ptr()
}

pub fn eq_nocase(a: &[u16], b: &[u16]) -> bool {
    let up = |c: u16| if (b'a' as u16..=b'z' as u16).contains(&c) { c - 32 } else { c };
    a.len() == b.len() && a.iter().zip(b).all(|(&x, &y)| up(x) == up(y))
}

fn out_bstr(p: *mut *mut u16, s: &[u16]) {
    if !p.is_null() {
        unsafe { *p = bstr::from_slice(s) };
    }
}

// ---- Type descriptions as Windows' structures ----

/// A TYPEDESC's size (a pointer or HREFTYPE, then the type), and an
/// ELEMDESC's: it and a PARAMDESC (a pointer and the flags).
pub const TYPEDESC: usize = 2 * PTR;
pub const ELEMDESC: usize = 4 * PTR;
/// The sizes of the other descriptions.
pub const FUNCDESC: usize = at(52, 88);
pub const VARDESC: usize = at(36, 64);
const TYPEATTR: usize = at(76, 96);

/// An ARRAYDESC's size: its elements' TYPEDESC, the number of dimensions
/// and their bounds.
fn arraydesc(dims: usize) -> usize {
    (TYPEDESC + 4 + 8 * dims.max(1)).next_multiple_of(PTR)
}

/// The bytes the TYPEDESCs a description points to need (not its own).
fn tdesc_extra(t: &TDesc) -> usize {
    match t {
        TDesc::Ptr(i) | TDesc::SafeArray(i) => TYPEDESC + tdesc_extra(i),
        TDesc::CArray(e, b) => arraydesc(b.len()) + tdesc_extra(e),
        _ => 0,
    }
}

/// Write a TYPEDESC at `dst`, what it points to at `*extra` (advanced).
unsafe fn write_tdesc(t: &TDesc, dst: *mut u8, extra: &mut *mut u8) {
    unsafe {
        let set = |val: usize, vt: u16| {
            (dst as *mut usize).write_unaligned(val);
            (dst.add(PTR) as *mut u16).write_unaligned(vt);
        };
        match t {
            TDesc::Vt(v) => set(0, *v),
            TDesc::User(h) => set(*h as usize, VT_USERDEFINED),
            TDesc::Ptr(i) | TDesc::SafeArray(i) => {
                let sub = *extra;
                *extra = sub.add(TYPEDESC);
                set(sub as usize, if matches!(t, TDesc::Ptr(_)) { VT_PTR } else { VT_SAFEARRAY });
                write_tdesc(i, sub, extra);
            }
            TDesc::CArray(e, b) => {
                // ARRAYDESC: TYPEDESC tdescElem; USHORT cDims; SAFEARRAYBOUND rgbounds[].
                let ad = *extra;
                *extra = ad.add(arraydesc(b.len()));
                set(ad as usize, VT_CARRAY);
                (ad.add(TYPEDESC) as *mut u16).write_unaligned(b.len() as u16);
                for (k, &(n, lo)) in b.iter().enumerate() {
                    (ad.add(TYPEDESC + 4 + 8 * k) as *mut u32).write_unaligned(n);
                    (ad.add(TYPEDESC + 8 + 8 * k) as *mut i32).write_unaligned(lo);
                }
                write_tdesc(e, ad, extra);
            }
        }
    }
}

/// A constant as a VARIANT.
pub fn value_variant(v: &Value) -> Variant {
    let mut out = Variant { vt: 0, r: [0; 3], x: [0; crate::variant::X], val: 0 };
    match v {
        Value::Int(i, vt) => {
            out.vt = match *vt {
                0 | 22 => 3,
                x => x,
            };
            out.val = *i as u32 as u64;
            if out.vt == 11 {
                out.val = if *i != 0 { 0xffff } else { 0 };
            }
        }
        Value::Real(f, vt) => {
            out.vt = *vt;
            out.val = if *vt == 4 { (*f as f32).to_bits() as u64 } else { f.to_bits() };
        }
        Value::Str(s) => {
            out.vt = 8;
            out.val = bstr::from_slice(s) as usize as u64;
        }
    }
    out
}

/// A function as this view shows it: (function, its parameters shown,
/// return type, funckind).
pub fn shown(f: &Func, disp: bool) -> (usize, TDesc, u32) {
    let mut n = f.params.len();
    let mut ret = f.ret.clone();
    let mut kind = f.funckind;
    if disp && f.funckind != FUNC_DISPATCH {
        kind = FUNC_DISPATCH;
        if n > 0 && f.params[n - 1].flags & PARAMFLAG_FRETVAL != 0 {
            if let TDesc::Ptr(i) = &f.params[n - 1].ty {
                ret = (**i).clone();
            }
            n -= 1;
        } else if ret == TDesc::Vt(VT_HRESULT) {
            ret = TDesc::Vt(VT_VOID);
        }
        if n > 0 && f.params[n - 1].flags & PARAMFLAG_FLCID != 0 {
            n -= 1;
        }
    }
    (n, ret, kind)
}

/// The bits of an HREFTYPE that say how many bases up the type with the
/// reference is: in the description of a function that a dual interface's
/// dispatch view inherits.
const HREF_LEVEL: u32 = 26;

fn href_level(h: u32) -> u32 {
    // (Bit 30 is HREF_EXTERNAL; 15 is HREF_STDOLE_DISPATCH's.)
    let l = h >> HREF_LEVEL & 15;
    if h >> 31 == 0 && l < 15 { l } else { 0 }
}

/// `t` with its references marked as `level` bases up.
fn raised(t: &TDesc, level: u32) -> TDesc {
    let b = |e: &TDesc| alloc::boxed::Box::new(raised(e, level));
    match t {
        TDesc::User(h) if h >> 31 == 0 && h >> HREF_LEVEL & 15 == 0 => TDesc::User(h | level << HREF_LEVEL),
        TDesc::Ptr(e) => TDesc::Ptr(b(e)),
        TDesc::SafeArray(e) => TDesc::SafeArray(b(e)),
        TDesc::CArray(e, d) => TDesc::CArray(b(e), d.clone()),
        _ => t.clone(),
    }
}

/// How many functions a view has. A dual interface's dispatch view has
/// all its vtable's, the inherited ones first (Access makes its forms'
/// vtables as long as cFuncs says).
fn func_count(t: &TInfo) -> usize {
    if t.disp_view() { crate::create::vft_of(t.lib, t.index as usize, 0) as usize / PTR } else { t.info().funcs.len() }
}

/// A view's function `i`, and how many bases up it is.
fn func_at(t: &TInfo, i: usize) -> Option<(u32, &'static Func)> {
    let lib = t.lib;
    let own = &lib.infos[t.index as usize].funcs;
    if !t.disp_view() {
        return own.get(i).map(|f| (0, f));
    }
    let mut end = func_count(t);
    if i >= end {
        return None;
    }
    // From the interface itself up to IUnknown.
    let mut cur = unsafe { from_itypeinfo(object(lib, t.index as usize, true)) };
    for level in 0..15 {
        let ti = cur?;
        let funcs = &ti.lib.infos[ti.index as usize].funcs;
        let start = end.checked_sub(funcs.len())?;
        if i >= start {
            return funcs.get(i - start).map(|f| (level, f));
        }
        end = start;
        cur = base_of(ti);
    }
    None
}

pub unsafe fn funcdesc(t: &TInfo, f: &Func) -> usize {
    let disp = t.disp_view();
    let (n, ret, kind) = shown(f, disp);
    let mut size = FUNCDESC + ELEMDESC * n + tdesc_extra(&ret);
    for p in &f.params[..n] {
        size += tdesc_extra(&p.ty) + if p.default.is_some() { PARAMDESCEX } else { 0 };
    }
    let b = alloc_zeroed(size);
    if b.is_null() {
        return 0;
    }
    unsafe {
        let mut extra = b.add(FUNCDESC + ELEMDESC * n);
        let u = |o: usize, v: u32| (b.add(o) as *mut u32).write_unaligned(v);
        let s = |o: usize, v: u16| (b.add(o) as *mut u16).write_unaligned(v);
        u(0, f.memid as u32);
        (b.add(2 * PTR) as *mut usize).write_unaligned(if n > 0 { b.add(FUNCDESC) as usize } else { 0 });
        u(at(12, 24), kind);
        u(at(16, 28), f.invkind);
        u(at(20, 32), f.callconv);
        s(at(24, 36), n as u16);
        s(at(26, 38), f.nopt.max(0) as u16);
        s(at(28, 40), if kind == FUNC_DISPATCH && disp { f.ovft & 0xfffc } else { f.ovft });
        write_tdesc(&ret, b.add(at(32, 48)), &mut extra);
        s(at(48, 80), f.flags);
        for (k, p) in f.params[..n].iter().enumerate() {
            let e = b.add(FUNCDESC + ELEMDESC * k);
            write_tdesc(&p.ty, e, &mut extra);
            (e.add(TYPEDESC + PTR) as *mut u16).write_unaligned(p.flags);
            if let Some(d) = &p.default {
                // PARAMDESCEX: cBytes, then the VARIANT at 8.
                let px = extra;
                extra = px.add(PARAMDESCEX);
                (px as *mut u32).write_unaligned(PARAMDESCEX as u32);
                (px.add(8) as *mut Variant).write_unaligned(value_variant(d));
                (e.add(TYPEDESC) as *mut usize).write_unaligned(px as usize);
            }
        }
    }
    b as usize
}

pub unsafe fn vardesc(v: &Var) -> usize {
    let size = VARDESC + tdesc_extra(&v.ty) + if v.value.is_some() { size_of::<Variant>() } else { 0 };
    let b = alloc_zeroed(size);
    if b.is_null() {
        return 0;
    }
    unsafe {
        let mut extra = b.add(VARDESC);
        (b as *mut i32).write_unaligned(v.memid);
        write_tdesc(&v.ty, b.add(at(12, 24)), &mut extra);
        (b.add(at(28, 56)) as *mut u16).write_unaligned(v.flags);
        (b.add(at(32, 60)) as *mut u32).write_unaligned(v.kind);
        match &v.value {
            Some(val) => {
                let p = extra;
                (p as *mut Variant).write_unaligned(value_variant(val));
                (b.add(2 * PTR) as *mut usize).write_unaligned(p as usize);
            }
            None => (b.add(2 * PTR) as *mut u32).write_unaligned(v.oinst),
        }
    }
    b as usize
}

// ---- Looking members up ----

/// The type a view inherits from (its first implemented type), as a
/// type info. (A dual's dispatch view implements IDispatch, but has what
/// its interface inherits: `Form!Name` is _Form's member 0, asked of the
/// interface Access makes for each form.)
fn base_of(t: &TInfo) -> Option<&'static TInfo> {
    if t.disp_view() && t.info().dual() {
        let twin = unsafe { from_itypeinfo(object(t.lib, t.index as usize, true)) }?;
        return ref_info(twin, 0);
    }
    ref_info(t, 0)
}

/// The type a view implements or inherits from at `i`, as a type info.
pub fn ref_info(t: &TInfo, i: u32) -> Option<&'static TInfo> {
    let mut h = 0;
    if unsafe { ti_ref_impl(t, i, &mut h) } != S_OK {
        return None;
    }
    let mut o = 0;
    if unsafe { ti_ref_info(t, h, &mut o) } != S_OK {
        return None;
    }
    unsafe { from_itypeinfo(o) }
}

/// A function by member id (and invoke kind, 0 for any), searching the
/// inherited types too: the type info that has it and the function.
pub fn find_func(t: &'static TInfo, memid: i32, inv: u32) -> Option<(&'static TInfo, &'static Func)> {
    let mut cur = Some(t);
    for _ in 0..16 {
        let ti = cur?;
        if let Some(f) = ti.info().funcs.iter().find(|f| f.memid == memid && (inv == 0 || f.invkind & inv != 0)) {
            return Some((ti, f));
        }
        cur = base_of(ti);
    }
    None
}

fn find_var(t: &'static TInfo, memid: i32) -> Option<&'static Var> {
    let mut cur = Some(t);
    for _ in 0..16 {
        let ti = cur?;
        if let Some(v) = ti.info().vars.iter().find(|v| v.memid == memid) {
            return Some(v);
        }
        cur = base_of(ti);
    }
    None
}

// ---- ITypeInfo ----

unsafe extern "stdcall" fn ti_query(this: usize, iid: *const Guid, out: *mut usize) -> u32 {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let g = unsafe { &*iid };
    let t = unsafe { &*(this as *const TInfo) };
    if *g == IID_IUNKNOWN || *g == IID_ITYPEINFO || *g == IID_ITYPEINFO2 {
        unsafe { *out = this };
        S_OK
    } else if *g == crate::typecomp::IID_ITYPECOMP {
        unsafe { ti_typecomp(&*(this as *const TInfo), out) }
    } else if let Some(c) = crate::create::query_info(t.lib, t.index, g) {
        unsafe { *out = c };
        S_OK
    } else {
        unsafe { *out = 0 };
        E_NOINTERFACE
    }
}

extern "stdcall" fn add_ref(_this: usize) -> u32 {
    2
}

extern "stdcall" fn release(_this: usize) -> u32 {
    1
}

unsafe extern "stdcall" fn ti_attr(this: &TInfo, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let info = this.info();
    let kind = this.kind();
    let alias = info.alias.as_ref();
    let b = alloc_zeroed(TYPEATTR + alias.map_or(0, tdesc_extra));
    if b.is_null() {
        return E_OUTOFMEMORY;
    }
    unsafe {
        let u = |o: usize, v: u32| (b.add(o) as *mut u32).write_unaligned(v);
        let s = |o: usize, v: u16| (b.add(o) as *mut u16).write_unaligned(v);
        core::ptr::copy_nonoverlapping(info.guid.to_bytes().as_ptr(), b, 16);
        u(16, this.lib.lcid);
        u(24, MEMBERID_NIL as u32);
        u(28, MEMBERID_NIL as u32);
        let size = if matches!(kind, TKIND_INTERFACE | TKIND_DISPATCH | TKIND_COCLASS) { PTR as u32 } else { info.size };
        u(at(36, 40), size);
        u(at(40, 44), kind);
        s(at(44, 48), func_count(this) as u16);
        s(at(46, 50), info.vars.len() as u16);
        s(at(48, 52), if kind == TKIND_DISPATCH { 1 } else { info.impls.len() as u16 });
        s(at(50, 54), if kind == TKIND_DISPATCH { 7 * PTR as u16 } else { info.vft });
        s(at(52, 56), if matches!(kind, TKIND_INTERFACE | TKIND_DISPATCH | TKIND_COCLASS) { PTR as u16 } else { info.align });
        s(at(54, 58), info.flags);
        s(at(56, 60), info.major);
        s(at(58, 62), info.minor);
        if let Some(a) = alias {
            let mut extra = b.add(TYPEATTR);
            write_tdesc(a, b.add(at(60, 64)), &mut extra);
        }
        *out = b as usize;
    }
    S_OK
}

unsafe extern "stdcall" fn ti_typecomp(this: &'static TInfo, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = crate::typecomp::object(this.lib, Some(this)) };
    S_OK
}

unsafe extern "stdcall" fn tl_typecomp(this: &'static TypeLib, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = crate::typecomp::object(this, None) };
    S_OK
}

unsafe extern "stdcall" fn ti_funcdesc(this: &TInfo, i: u32, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let d = match func_at(this, i as usize) {
        Some((0, f)) => unsafe { funcdesc(this, f) },
        Some((level, f)) => {
            let mut f = f.clone();
            f.ret = raised(&f.ret, level);
            for p in &mut f.params {
                p.ty = raised(&p.ty, level);
            }
            unsafe { funcdesc(this, &f) }
        }
        None => return nf("GetFuncDesc"),
    };
    unsafe { *out = d };
    if d == 0 { E_OUTOFMEMORY } else { S_OK }
}

unsafe extern "stdcall" fn ti_vardesc(this: &TInfo, i: u32, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let Some(v) = this.info().vars.get(i as usize) else { return nf("GetVarDesc") };
    let d = unsafe { vardesc(v) };
    unsafe { *out = d };
    if d == 0 { E_OUTOFMEMORY } else { S_OK }
}

unsafe extern "stdcall" fn ti_names(this: &'static TInfo, memid: i32, names: *mut *mut u16, max: u32, got: *mut u32) -> u32 {
    if names.is_null() || got.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *got = 0 };
    let mut list: Vec<&[u16]> = Vec::new();
    if let Some((owner, f)) = find_func(this, memid, 0) {
        let (n, _, _) = shown(f, this.disp_view() || owner.disp_view());
        list.push(&f.name);
        for p in &f.params[..n] {
            list.push(&p.name);
        }
    } else if let Some(v) = find_var(this, memid) {
        list.push(&v.name);
    } else {
        if crate::tracing() {
            crate::trace(format_args!("GetNames {memid:#x}"));
        }
        return nf("GetNames");
    }
    for (k, s) in list.iter().take(max as usize).enumerate() {
        out_bstr(unsafe { names.add(k) }, s);
        unsafe { *got = k as u32 + 1 };
    }
    S_OK
}

unsafe extern "stdcall" fn ti_ref_impl(this: &TInfo, i: u32, out: *mut u32) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let info = this.info();
    let h = if i == u32::MAX {
        if !info.dual() {
            return nf("GetRefTypeOfImplType(-1)");
        }
        // The other view: a dual's interface, or back its dispinterface.
        if this.twin != 0 { HREF_DISPATCH_VIEW } else { HREF_TWIN }
    } else if this.kind() == TKIND_DISPATCH && i == 0 {
        if this.lib.dispatch == u32::MAX { HREF_STDOLE_DISPATCH } else { this.lib.dispatch }
    } else {
        match info.impls.get(i as usize) {
            // The interface view's base is a dual interface's interface
            // view too.
            Some(&(h, _)) if h == u32::MAX => h,
            Some(&(h, _)) if this.kind() == TKIND_INTERFACE => h | 2,
            // A class's interfaces are their dispatch views.
            Some(&(h, _)) if this.kind() == TKIND_COCLASS => h & !2,
            Some(&(h, _)) => h,
            None => return nf("GetRefTypeOfImplType"),
        }
    };
    unsafe { *out = h };
    S_OK
}

unsafe extern "stdcall" fn ti_impl_flags(this: &TInfo, i: u32, out: *mut i32) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let f = if this.kind() == TKIND_DISPATCH && i == 0 {
        0
    } else {
        match this.info().impls.get(i as usize) {
            Some(&(_, f)) => f,
            None => return nf("GetImplTypeFlags"),
        }
    };
    unsafe { *out = f };
    S_OK
}

/// GetIDsOfNames' work: a member's name, then its parameters' names.
pub fn ids_of_names(t: &'static TInfo, names: &[&[u16]], ids: &mut [i32]) -> u32 {
    for id in ids.iter_mut() {
        *id = MEMBERID_NIL;
    }
    let Some(first) = names.first() else { return S_OK };
    let mut cur = Some(t);
    let mut found: Option<(&'static TInfo, Option<&'static Func>, i32)> = None;
    for _ in 0..16 {
        let Some(ti) = cur else { break };
        if let Some(f) = ti.info().funcs.iter().find(|f| eq_nocase(&f.name, first)) {
            found = Some((ti, Some(f), f.memid));
            break;
        }
        if let Some(v) = ti.info().vars.iter().find(|v| eq_nocase(&v.name, first)) {
            found = Some((ti, None, v.memid));
            break;
        }
        cur = base_of(ti);
    }
    let Some((owner, f, memid)) = found else { return DISP_E_UNKNOWNNAME };
    ids[0] = memid;
    let mut r = S_OK;
    for (k, n) in names.iter().enumerate().skip(1) {
        let pos = f.and_then(|f| {
            let (shown_n, _, _) = shown(f, t.disp_view() || owner.disp_view());
            f.params[..shown_n].iter().position(|p| eq_nocase(&p.name, n))
        });
        match pos {
            Some(p) => ids[k] = p as i32,
            None => r = DISP_E_UNKNOWNNAME,
        }
    }
    r
}

unsafe extern "stdcall" fn ti_ids(this: &'static TInfo, names: *const *const u16, n: u32, ids: *mut i32) -> u32 {
    if names.is_null() || ids.is_null() {
        return E_INVALIDARG;
    }
    let list: Vec<&[u16]> = (0..n as usize).map(|k| unsafe { wstr(*names.add(k)) }).collect();
    let out = unsafe { core::slice::from_raw_parts_mut(ids, n as usize) };
    ids_of_names(this, &list, out)
}

unsafe extern "stdcall" fn ti_invoke(this: &'static TInfo, inst: usize, memid: i32, flags: u32, params: usize, res: usize, exc: usize, argerr: usize) -> u32 {
    unsafe { crate::invoke::invoke(this, inst, memid, flags as u16, params, res, exc, argerr) }
}

unsafe extern "stdcall" fn ti_doc(this: &'static TInfo, memid: i32, name: *mut *mut u16, doc: *mut *mut u16, ctx: *mut u32, file: *mut *mut u16) -> u32 {
    let info = this.info();
    let (n, d, c): (&[u16], &[u16], u32) = if memid == MEMBERID_NIL {
        (&info.name, &info.doc, info.helpctx)
    } else if let Some((_, f)) = find_func(this, memid, 0) {
        (&f.name, &f.doc, f.helpctx)
    } else if let Some(v) = find_var(this, memid) {
        (&v.name, &v.doc, v.helpctx)
    } else {
        return nf("GetDocumentation");
    };
    out_bstr(name, n);
    out_bstr(doc, d);
    if !ctx.is_null() {
        unsafe { *ctx = c };
    }
    if !file.is_null() {
        unsafe { *file = if this.lib.helpfile.is_empty() { core::ptr::null_mut() } else { bstr::from_slice(&this.lib.helpfile) } };
    }
    S_OK
}

/// A module's function, with its name or ordinal in the DLL.
fn dll_func(this: &'static TInfo, memid: i32, inv: u32) -> Result<(&'static [u16], &'static Entry), u32> {
    let info = this.info();
    if info.kind != TKIND_MODULE {
        return Err(TYPE_E_BADMODULEKIND);
    }
    let f = info.funcs.iter().find(|f| f.memid == memid && (inv == 0 || f.invkind & inv != 0)).ok_or(TYPE_E_ELEMENTNOTFOUND)?;
    Ok((&info.dll, f.entry.as_ref().ok_or(TYPE_E_ELEMENTNOTFOUND)?))
}

unsafe extern "stdcall" fn ti_dllentry(this: &'static TInfo, memid: i32, kind: u32, dll: *mut *mut u16, name: *mut *mut u16, ord: *mut u16) -> u32 {
    for p in [dll, name] {
        if !p.is_null() {
            unsafe { *p = core::ptr::null_mut() };
        }
    }
    if !ord.is_null() {
        unsafe { *ord = 0 };
    }
    let (d, e) = match dll_func(this, memid, kind) {
        Ok(x) => x,
        Err(r) => return r,
    };
    out_bstr(dll, d);
    match e {
        Entry::Name(n) => out_bstr(name, n),
        Entry::Ordinal(o) if !ord.is_null() => unsafe { *ord = *o },
        _ => {}
    }
    S_OK
}

/// stdole2's IDispatch, for a dispinterface whose library names none.
pub const HREF_STDOLE_DISPATCH: u32 = 0x3fff_fff0;

unsafe extern "stdcall" fn ti_ref_info(this: &TInfo, h: u32, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = 0 };
    let info = this.info();
    // An inherited function's reference: the base's own.
    let level = href_level(h);
    if level != 0 {
        let mut cur = unsafe { from_itypeinfo(object(this.lib, this.index as usize, true)) };
        for _ in 0..level {
            cur = cur.and_then(base_of);
        }
        return match cur {
            Some(t) => unsafe { ti_ref_info(t, h & !(15 << HREF_LEVEL), out) },
            None => nf("GetRefTypeInfo"),
        };
    }
    let o = match h {
        HREF_TWIN | HREF_DISPATCH_VIEW if info.dual() => object(this.lib, this.index as usize, h == HREF_TWIN),
        HREF_STDOLE_DISPATCH => object(stdole(), 4, false),
        _ => match this.lib.resolve(h) {
            Some((l, i, twin)) => object(l, i, twin),
            None => {
                if crate::tracing() {
                    crate::trace(format_args!("GetRefTypeInfo {h:#x} of {}", alloc::string::String::from_utf16_lossy(&info.name)));
                }
                return nf("GetRefTypeInfo");
            }
        },
    };
    unsafe { *out = o };
    S_OK
}

unsafe extern "stdcall" {
    #[link_name = "W32KERN.LoadLibraryA"]
    fn LoadLibraryA(name: *const u8) -> usize;
    #[link_name = "W32KERN.GetProcAddress"]
    fn GetProcAddress(h: usize, name: *const u8) -> usize;
}

/// AddressOfMember: a module's function, its DLL loaded (by its name, or
/// from the library's own directory).
unsafe extern "stdcall" fn ti_address(this: &'static TInfo, memid: i32, kind: u32, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = 0 };
    let (d, e) = match dll_func(this, memid, kind) {
        Ok(x) => x,
        Err(r) => return r,
    };
    let z = |s: &[u16]| -> Vec<u8> { s.iter().map(|&c| c as u8).chain([0]).collect() };
    let mut h = unsafe { LoadLibraryA(z(d).as_ptr()) };
    if h == 0 {
        let path = &this.lib.path;
        let n = path.iter().rposition(|&c| c == b'\\' as u16).map_or(0, |i| i + 1);
        let mut full = path[..n].to_vec();
        full.extend_from_slice(d);
        h = unsafe { LoadLibraryA(z(&full).as_ptr()) };
    }
    if h == 0 {
        return 0x8002_9c4a; // TYPE_E_CANTLOADLIBRARY
    }
    let p = match e {
        Entry::Ordinal(o) => unsafe { GetProcAddress(h, *o as usize as *const u8) },
        Entry::Name(n) => unsafe { GetProcAddress(h, z(n).as_ptr()) },
    };
    if p == 0 {
        return 0x8002_802f; // TYPE_E_DLLFUNCTIONNOTFOUND
    }
    unsafe { *out = p };
    S_OK
}

unsafe extern "stdcall" fn ti_create(this: &TInfo, outer: usize, iid: *const Guid, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = 0 };
    if this.kind() != TKIND_COCLASS {
        return 0x8002_8027; // TYPE_E_WRONGTYPEKIND
    }
    unsafe { crate::com::CoCreateInstance(&this.info().guid, outer, 0x17, iid, out) }
}

unsafe extern "stdcall" fn ti_mops(_this: usize, _memid: i32, out: *mut *mut u16) -> u32 {
    if !out.is_null() {
        unsafe { *out = core::ptr::null_mut() };
    }
    S_OK
}

unsafe extern "stdcall" fn ti_lib(this: &TInfo, out: *mut usize, index: *mut u32) -> u32 {
    if !out.is_null() {
        unsafe { *out = this.lib as *const TypeLib as usize };
    }
    if !index.is_null() {
        unsafe { *index = this.lib.number(this.index as usize) };
    }
    S_OK
}

unsafe extern "stdcall" fn release_desc(_this: usize, p: *mut u8) -> u32 {
    free(p);
    0
}

unsafe extern "stdcall" fn ti_kind(this: &TInfo, out: *mut u32) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = this.kind() };
    S_OK
}

unsafe extern "stdcall" fn ti_flags(this: &TInfo, out: *mut u32) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = this.info().flags as u32 };
    S_OK
}

unsafe extern "stdcall" fn ti_func_index(this: &TInfo, memid: i32, inv: u32, out: *mut u32) -> u32 {
    // (The view's own function before an inherited one.)
    let n = func_count(this);
    let own = this.info().funcs.iter().position(|f| f.memid == memid && f.invkind & inv != 0);
    match own.map(|i| n - this.info().funcs.len() + i).or_else(|| (0..n).rev().find(|&i| func_at(this, i).is_some_and(|(_, f)| f.memid == memid && f.invkind & inv != 0))) {
        Some(i) if !out.is_null() => {
            unsafe { *out = i as u32 };
            S_OK
        }
        _ => TYPE_E_ELEMENTNOTFOUND,
    }
}

unsafe extern "stdcall" fn ti_var_index(this: &TInfo, memid: i32, out: *mut u32) -> u32 {
    match this.info().vars.iter().position(|v| v.memid == memid) {
        Some(i) if !out.is_null() => {
            unsafe { *out = i as u32 };
            S_OK
        }
        _ => TYPE_E_ELEMENTNOTFOUND,
    }
}

/// GetCustData and friends: there is none (an empty VARIANT).
unsafe extern "stdcall" fn cust3(_this: usize, _g: usize, v: *mut Variant) -> u32 {
    unsafe { crate::variant::VariantInit(v) };
    S_OK
}

unsafe extern "stdcall" fn cust4(_this: usize, _i: u32, _g: usize, v: *mut Variant) -> u32 {
    unsafe { crate::variant::VariantInit(v) };
    S_OK
}

unsafe extern "stdcall" fn cust5(_this: usize, _i: u32, _j: u32, _g: usize, v: *mut Variant) -> u32 {
    unsafe { crate::variant::VariantInit(v) };
    S_OK
}

/// GetAllCustData and friends: a CUSTDATA with none.
unsafe extern "stdcall" fn allcust2(_this: usize, p: *mut usize) -> u32 {
    if !p.is_null() {
        unsafe { p.write(0); p.add(1).write(0) };
    }
    S_OK
}

unsafe extern "stdcall" fn allcust3(_this: usize, _i: u32, p: *mut usize) -> u32 {
    unsafe { allcust2(0, p) }
}

unsafe extern "stdcall" fn allcust4(_this: usize, _i: u32, _j: u32, p: *mut usize) -> u32 {
    unsafe { allcust2(0, p) }
}

unsafe extern "stdcall" fn ti_doc2(this: &'static TInfo, memid: i32, _lcid: u32, s: *mut *mut u16, ctx: *mut u32, dll: *mut *mut u16) -> u32 {
    if !dll.is_null() {
        unsafe { *dll = core::ptr::null_mut() };
    }
    unsafe { ti_doc(this, memid, core::ptr::null_mut(), s, ctx, core::ptr::null_mut()) }
}

thunk!(__ti_query, ti_query, 3);
thunk!(__ti_addref, add_ref, 1);
thunk!(__ti_release, release, 1);
thunk!(__ti_attr, ti_attr, 2);
thunk!(__ti_typecomp, ti_typecomp, 2);
thunk!(__tl_typecomp, tl_typecomp, 2);
thunk!(__ti_funcdesc, ti_funcdesc, 3);
thunk!(__ti_vardesc, ti_vardesc, 3);
thunk!(__ti_names, ti_names, 5);
thunk!(__ti_ref_impl, ti_ref_impl, 3);
thunk!(__ti_impl_flags, ti_impl_flags, 3);
thunk!(__ti_ids, ti_ids, 4);
thunk!(__ti_invoke, ti_invoke, 8);
thunk!(__ti_doc, ti_doc, 6);
thunk!(__ti_dllentry, ti_dllentry, 6);
thunk!(__ti_ref_info, ti_ref_info, 3);
thunk!(__ti_address, ti_address, 4);
thunk!(__ti_create, ti_create, 4);
thunk!(__ti_mops, ti_mops, 3);
thunk!(__ti_lib, ti_lib, 3);
thunk!(__ti_release_desc, release_desc, 2);
thunk!(__ti_kind, ti_kind, 2);
thunk!(__ti_flags, ti_flags, 2);
thunk!(__ti_func_index, ti_func_index, 4);
thunk!(__ti_var_index, ti_var_index, 3);
thunk!(__ti_cust3, cust3, 3);
thunk!(__ti_cust4, cust4, 4);
thunk!(__ti_cust5, cust5, 5);
thunk!(__ti_doc2, ti_doc2, 6);
thunk!(__ti_allcust2, allcust2, 2);
thunk!(__ti_allcust3, allcust3, 3);
thunk!(__ti_allcust4, allcust4, 4);

/// A vtable: thunks' addresses.
#[repr(C)]
pub struct Vtbl<const N: usize>(pub [unsafe extern "C" fn(); N]);

impl<const N: usize> Vtbl<N> {
    pub fn ptr(&'static self) -> *const usize {
        self.0.as_ptr() as *const usize
    }
}

static TYPEINFO_VTBL: Vtbl<37> = Vtbl([
            __ti_query,
            __ti_addref,
            __ti_release,
            __ti_attr,
            __ti_typecomp,
            __ti_funcdesc,
            __ti_vardesc,
            __ti_names,
            __ti_ref_impl,
            __ti_impl_flags,
            __ti_ids,
            __ti_invoke,
            __ti_doc,
            __ti_dllentry,
            __ti_ref_info,
            __ti_address,
            __ti_create,
            __ti_mops,
            __ti_lib,
            __ti_release_desc,
            __ti_release_desc,
            __ti_release_desc,
            __ti_kind,
            __ti_flags,
            __ti_func_index,
            __ti_var_index,
            __ti_cust3,
            __ti_cust4,
            __ti_cust5,
            __ti_cust4,
            __ti_cust4,
            __ti_doc2,
            __ti_allcust2,
            __ti_allcust3,
            __ti_allcust4,
            __ti_allcust3,
            __ti_allcust3,
        ]);

static TYPELIB_VTBL: Vtbl<17> = Vtbl([
            __tl_query,
            __ti_addref,
            __ti_release,
            __tl_count,
            __tl_info,
            __tl_info_type,
            __tl_info_guid,
            __tl_attr,
            __tl_typecomp,
            __tl_doc,
            __tl_isname,
            __tl_findname,
            __ti_release_desc,
            __ti_cust3,
            __tl_stats,
            __tl_doc2,
            __ti_allcust2,
        ]);

// ---- ITypeLib ----

unsafe extern "stdcall" fn tl_query(this: usize, iid: *const Guid, out: *mut usize) -> u32 {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let g = unsafe { &*iid };
    if *g == IID_IUNKNOWN || *g == IID_ITYPELIB || *g == IID_ITYPELIB2 {
        unsafe { *out = this };
        S_OK
    } else if *g == crate::typecomp::IID_ITYPECOMP {
        unsafe { tl_typecomp(&*(this as *const TypeLib), out) }
    } else if let Some(c) = crate::create::query_lib(unsafe { &*(this as *const TypeLib) }, g) {
        unsafe { *out = c };
        S_OK
    } else {
        unsafe { *out = 0 };
        E_NOINTERFACE
    }
}

extern "stdcall" fn tl_count(this: &TypeLib) -> u32 {
    this.live().count() as u32
}

unsafe extern "stdcall" fn tl_info(this: &'static TypeLib, i: u32, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let Some(i) = this.live().nth(i as usize) else {
        unsafe { *out = 0 };
        return nf("ITypeLib::GetTypeInfo");
    };
    unsafe { *out = object(this, i, false) };
    S_OK
}

unsafe extern "stdcall" fn tl_info_type(this: &TypeLib, i: u32, out: *mut u32) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    match this.live().nth(i as usize) {
        Some(k) => {
            unsafe { *out = this.infos[k].kind };
            S_OK
        }
        None => nf("GetTypeInfoType"),
    }
}

unsafe extern "stdcall" fn tl_info_guid(this: &'static TypeLib, g: *const Guid, out: *mut usize) -> u32 {
    if out.is_null() || g.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = 0 };
    match this.find_guid(unsafe { &*g }) {
        Some(i) => {
            unsafe { *out = object(this, i, false) };
            S_OK
        }
        None => nf("GetTypeInfoOfGuid"),
    }
}

unsafe extern "stdcall" fn tl_attr(this: &TypeLib, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let b = alloc_zeroed(32);
    if b.is_null() {
        return E_OUTOFMEMORY;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(this.guid.to_bytes().as_ptr(), b, 16);
        (b.add(16) as *mut u32).write(this.lcid);
        (b.add(20) as *mut u32).write(this.syskind);
        (b.add(24) as *mut u16).write(this.major);
        (b.add(26) as *mut u16).write(this.minor);
        (b.add(28) as *mut u16).write(this.flags | 8); // LIBFLAG_FHASDISKIMAGE
        *out = b as usize;
    }
    S_OK
}

unsafe extern "stdcall" fn tl_doc(this: &'static TypeLib, i: i32, name: *mut *mut u16, doc: *mut *mut u16, ctx: *mut u32, file: *mut *mut u16) -> u32 {
    if i == -1 {
        out_bstr(name, &this.name);
        out_bstr(doc, &this.doc);
        if !ctx.is_null() {
            unsafe { *ctx = this.helpctx };
        }
        if !file.is_null() {
            unsafe { *file = if this.helpfile.is_empty() { core::ptr::null_mut() } else { bstr::from_slice(&this.helpfile) } };
        }
        return S_OK;
    }
    let Some(i) = (i >= 0).then(|| this.live().nth(i as usize)).flatten() else {
        return nf("ITypeLib::GetDocumentation");
    };
    let t = unsafe { &*(object(this, i, false) as *const TInfo) };
    unsafe { ti_doc(t, MEMBERID_NIL, name, doc, ctx, file) }
}

/// The library's names (types and their members) that match `n`.
fn names_matching(lib: &'static TypeLib, n: &[u16]) -> Vec<(usize, i32, &'static [u16])> {
    let mut out = Vec::new();
    for (i, info) in lib.infos.iter().enumerate().filter(|e| !e.1.dead) {
        if eq_nocase(&info.name, n) {
            out.push((i, MEMBERID_NIL, &info.name[..]));
        }
        for f in &info.funcs {
            if eq_nocase(&f.name, n) {
                out.push((i, f.memid, &f.name[..]));
            }
        }
        for v in &info.vars {
            if eq_nocase(&v.name, n) {
                out.push((i, v.memid, &v.name[..]));
            }
        }
    }
    out
}

unsafe extern "stdcall" fn tl_isname(this: &'static TypeLib, name: *mut u16, _hash: u32, found: *mut i32) -> u32 {
    if name.is_null() || found.is_null() {
        return E_INVALIDARG;
    }
    let n = unsafe { wstr(name) }.to_vec();
    let m = names_matching(this, &n);
    unsafe { *found = !m.is_empty() as i32 };
    if let Some((_, _, s)) = m.first() {
        // The name as the library spells it.
        unsafe { core::ptr::copy_nonoverlapping(s.as_ptr(), name, s.len().min(n.len())) };
    }
    S_OK
}

unsafe extern "stdcall" fn tl_findname(this: &'static TypeLib, name: *mut u16, _hash: u32, infos: *mut usize, ids: *mut i32, count: *mut u16) -> u32 {
    if name.is_null() || infos.is_null() || ids.is_null() || count.is_null() {
        return E_INVALIDARG;
    }
    let n = unsafe { wstr(name) }.to_vec();
    let max = unsafe { *count } as usize;
    let m = names_matching(this, &n);
    let mut k = 0;
    for &(i, memid, _) in m.iter().take(max) {
        unsafe {
            *infos.add(k) = object(this, i, false);
            *ids.add(k) = memid;
        }
        k += 1;
    }
    unsafe { *count = k as u16 };
    S_OK
}

unsafe extern "stdcall" fn tl_stats(this: &TypeLib, unique: *mut u32, chars: *mut u32) -> u32 {
    if !unique.is_null() {
        unsafe { *unique = this.live().count() as u32 };
    }
    if !chars.is_null() {
        unsafe { *chars = this.infos.iter().map(|i| i.name.len() as u32).sum() };
    }
    S_OK
}

unsafe extern "stdcall" fn tl_doc2(this: &'static TypeLib, i: i32, _lcid: u32, s: *mut *mut u16, ctx: *mut u32, dll: *mut *mut u16) -> u32 {
    if !dll.is_null() {
        unsafe { *dll = core::ptr::null_mut() };
    }
    unsafe { tl_doc(this, i, core::ptr::null_mut(), s, ctx, core::ptr::null_mut()) }
}

thunk!(__tl_query, tl_query, 3);
thunk!(__tl_count, tl_count, 1);
thunk!(__tl_info, tl_info, 3);
thunk!(__tl_info_type, tl_info_type, 3);
thunk!(__tl_info_guid, tl_info_guid, 3);
thunk!(__tl_attr, tl_attr, 2);
thunk!(__tl_doc, tl_doc, 6);
thunk!(__tl_isname, tl_isname, 4);
thunk!(__tl_findname, tl_findname, 6);
thunk!(__tl_stats, tl_stats, 3);
thunk!(__tl_doc2, tl_doc2, 6);
