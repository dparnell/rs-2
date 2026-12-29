//! IRecordInfo: a structure's type for programs that hold its values
//! (VT_RECORD variants and SAFEARRAYs, Visual Basic's public Types),
//! from its type library (GetRecordInfoFromTypeInfo,
//! GetRecordInfoFromGuids).

use alloc::{boxed::Box, vec::Vec};

use crate::com::{Guid, IID_IUNKNOWN};
use crate::typeinfo::{self, Vtbl};
use crate::typelib::{self, TDesc, TypeLib};
use crate::variant::{self, Variant, VT_BYREF, VT_EMPTY, VT_RECORD};
use crate::{alloc_zeroed, bstr, free, thunk, wstr, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, PTR, S_OK};

const IID_IRECORDINFO: Guid = Guid { d1: 0x0000_002f, d2: 0, d3: 0, d4: [0xc0, 0, 0, 0, 0, 0, 0, 0x46] };
const TYPE_E_FIELDNOTFOUND: u32 = 0x8002_8017;
const TKIND_RECORD: u32 = 1;

struct Field {
    name: Vec<u16>,
    off: u32,
    /// Its VARIANT type (VT_RECORD: `rec`).
    vt: u16,
    rec: usize,
    /// The elements of an array in the record (1: no array).
    count: u32,
    size: u32,
}

#[repr(C)]
struct Rec {
    vtbl: *const usize,
    refs: u32,
    lib: &'static TypeLib,
    index: usize,
    size: u32,
    fields: Vec<Field>,
}

fn new_rec(lib: &'static TypeLib, index: usize) -> Result<usize, u32> {
    let info = &lib.infos[index];
    if info.kind != TKIND_RECORD {
        return Err(E_INVALIDARG);
    }
    let mut fields = Vec::new();
    for v in &info.vars {
        let mut f = Field { name: v.name.clone(), off: v.oinst, vt: VT_EMPTY, rec: 0, count: 1, size: 0 };
        describe(lib, &v.ty, &mut f, 0)?;
        fields.push(f);
    }
    Ok(Box::into_raw(Box::new(Rec { vtbl: VTBL.ptr(), refs: 1, lib, index, size: info.size, fields })) as usize)
}

fn describe(lib: &'static TypeLib, t: &TDesc, f: &mut Field, depth: u32) -> Result<(), u32> {
    if depth > 16 {
        return Err(E_INVALIDARG);
    }
    match t {
        TDesc::Vt(vt) => {
            f.vt = *vt;
            f.size = if *vt == variant::VT_DECIMAL { 16 } else { variant::size_of(*vt).unwrap_or(4) };
        }
        TDesc::Ptr(_) => {
            // An object's interface, or some other pointer.
            f.vt = if PTR == 8 { variant::VT_UI8 } else { variant::VT_UI4 };
            f.size = PTR as u32;
            if let TDesc::Ptr(p) = t {
                if let TDesc::User(h) = **p {
                    if lib.resolve(h).is_some_and(|(l, i, _)| matches!(l.infos[i].kind, 3 | 4 | 5)) {
                        f.vt = variant::VT_UNKNOWN;
                    }
                }
            }
        }
        TDesc::SafeArray(e) => {
            f.vt = variant::VT_ARRAY | if let TDesc::Vt(v) = **e { v } else { 0 };
            f.size = PTR as u32;
        }
        TDesc::CArray(e, dims) => {
            f.count = dims.iter().fold(1u32, |n, d| n.saturating_mul(d.0));
            describe(lib, e, f, depth + 1)?;
        }
        TDesc::User(h) => {
            let (l, i, _) = lib.resolve(*h).ok_or(E_INVALIDARG)?;
            let info = &l.infos[i];
            match (&info.alias, info.kind) {
                (Some(a), _) => describe(l, a, f, depth + 1)?,
                (None, TKIND_RECORD) => {
                    f.vt = VT_RECORD;
                    f.size = info.size;
                    f.rec = new_rec(l, i)?;
                }
                // An enumeration.
                (None, 0) => {
                    f.vt = variant::VT_I4;
                    f.size = 4;
                }
                _ => {
                    f.vt = variant::VT_UI4;
                    f.size = info.size.max(4);
                }
            }
        }
    }
    Ok(())
}

unsafe fn rec<'a>(p: usize) -> &'a mut Rec {
    unsafe { &mut *(p as *mut Rec) }
}

unsafe fn clear(r: &Rec, p: *mut u8) {
    for f in &r.fields {
        for i in 0..f.count {
            let q = unsafe { p.add((f.off + i * f.size) as usize) };
            if f.vt == VT_RECORD {
                unsafe { clear(rec(f.rec), q) };
            } else {
                unsafe {
                    variant::clear_value(f.vt, q);
                    core::ptr::write_bytes(q, 0, f.size as usize);
                }
            }
        }
    }
}

/// Make a bitwise copy its own.
unsafe fn own(r: &Rec, p: *mut u8) -> u32 {
    for f in &r.fields {
        for i in 0..f.count {
            let q = unsafe { p.add((f.off + i * f.size) as usize) };
            let e = if f.vt == VT_RECORD { unsafe { own(rec(f.rec), q) } } else { unsafe { variant::own_value(f.vt, q) } };
            if e != S_OK {
                return e;
            }
        }
    }
    S_OK
}

unsafe extern "stdcall" fn query(this: usize, iid: *const Guid, out: *mut usize) -> u32 {
    if iid.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let g = unsafe { &*iid };
    if *g == IID_IUNKNOWN || *g == IID_IRECORDINFO {
        unsafe {
            add_ref(this);
            *out = this;
        }
        return S_OK;
    }
    unsafe { *out = 0 };
    E_NOINTERFACE
}

unsafe extern "stdcall" fn add_ref(this: usize) -> u32 {
    let r = unsafe { &*(&raw const rec(this).refs as *const core::sync::atomic::AtomicU32) };
    r.fetch_add(1, core::sync::atomic::Ordering::Relaxed) + 1
}

unsafe extern "stdcall" fn release(this: usize) -> u32 {
    let r = unsafe { &*(&raw const rec(this).refs as *const core::sync::atomic::AtomicU32) };
    let n = r.fetch_sub(1, core::sync::atomic::Ordering::AcqRel) - 1;
    if n == 0 {
        let b = unsafe { Box::from_raw(this as *mut Rec) };
        for f in &b.fields {
            if f.rec != 0 {
                unsafe { release(f.rec) };
            }
        }
    }
    n
}

unsafe extern "stdcall" fn record_init(this: usize, p: *mut u8) -> u32 {
    if p.is_null() {
        return E_INVALIDARG;
    }
    unsafe { core::ptr::write_bytes(p, 0, rec(this).size as usize) };
    S_OK
}

unsafe extern "stdcall" fn record_clear(this: usize, p: *mut u8) -> u32 {
    if p.is_null() {
        return E_INVALIDARG;
    }
    unsafe { clear(rec(this), p) };
    S_OK
}

unsafe extern "stdcall" fn record_copy(this: usize, src: *const u8, dst: *mut u8) -> u32 {
    if src.is_null() || dst.is_null() {
        return E_INVALIDARG;
    }
    if core::ptr::eq(src, dst) {
        return S_OK;
    }
    let r = unsafe { rec(this) };
    unsafe {
        clear(r, dst);
        core::ptr::copy_nonoverlapping(src, dst, r.size as usize);
        own(r, dst)
    }
}

unsafe extern "stdcall" fn get_guid(this: usize, out: *mut Guid) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let r = unsafe { rec(this) };
    unsafe { *out = r.lib.infos[r.index].guid };
    S_OK
}

unsafe extern "stdcall" fn get_name(this: usize, out: *mut *mut u16) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let r = unsafe { rec(this) };
    unsafe { *out = bstr::from_slice(&r.lib.infos[r.index].name) };
    S_OK
}

unsafe extern "stdcall" fn get_size(this: usize, out: *mut u32) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = rec(this).size };
    S_OK
}

unsafe extern "stdcall" fn get_typeinfo(this: usize, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let r = unsafe { rec(this) };
    unsafe { *out = typeinfo::object(r.lib, r.index, false) };
    S_OK
}

fn find<'a>(r: &'a Rec, name: *const u16) -> Option<&'a Field> {
    let n = unsafe { wstr(name) };
    let low = |c: u16| if c < 0x80 { (c as u8).to_ascii_lowercase() as u16 } else { c };
    r.fields.iter().find(|f| f.name.len() == n.len() && f.name.iter().zip(n).all(|(&a, &b)| low(a) == low(b)))
}

/// A field as a VARIANT that points at it (VT_BYREF).
fn field_ref(f: &Field, p: *mut u8) -> Variant {
    let q = unsafe { p.add(f.off as usize) } as usize;
    if f.vt == VT_RECORD {
        Variant::record(VT_RECORD | VT_BYREF, q, f.rec)
    } else {
        Variant { vt: f.vt | VT_BYREF, r: [0; 3], x: [0; variant::X], val: q as u64 }
    }
}

unsafe extern "stdcall" fn get_field(this: usize, data: *mut u8, name: *const u16, out: *mut Variant) -> u32 {
    if data.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let Some(f) = find(unsafe { rec(this) }, name) else { return TYPE_E_FIELDNOTFOUND };
    if f.vt == VT_RECORD {
        let v = Variant::record(VT_RECORD, data as usize + f.off as usize, f.rec);
        return unsafe { variant::VariantCopy(out, &v) };
    }
    unsafe { variant::VariantCopyInd(out, &field_ref(f, data)) }
}

unsafe extern "stdcall" fn get_field_nocopy(this: usize, data: *mut u8, name: *const u16, out: *mut Variant, ppv: *mut usize) -> u32 {
    if data.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let Some(f) = find(unsafe { rec(this) }, name) else { return TYPE_E_FIELDNOTFOUND };
    let v = field_ref(f, data);
    unsafe {
        variant::VariantClear(out);
        if v.vt == VT_RECORD | VT_BYREF {
            crate::add_ref(f.rec);
        }
        *out = v;
        if !ppv.is_null() {
            *ppv = v.val as usize;
        }
    }
    S_OK
}

unsafe extern "stdcall" fn put_field(this: usize, _flags: u32, data: *mut u8, name: *const u16, v: *const Variant) -> u32 {
    if data.is_null() || v.is_null() {
        return E_INVALIDARG;
    }
    let Some(f) = find(unsafe { rec(this) }, name) else { return TYPE_E_FIELDNOTFOUND };
    let p = unsafe { data.add(f.off as usize) };
    if f.vt == VT_RECORD {
        let v = unsafe { &*v };
        if v.vt & !VT_BYREF != VT_RECORD {
            return variant::DISP_E_TYPEMISMATCH;
        }
        return unsafe { record_copy(f.rec, v.val as usize as *const u8, p) };
    }
    let mut t = Variant { vt: VT_EMPTY, r: [0; 3], x: [0; variant::X], val: 0 };
    let r = unsafe { variant::VariantChangeType(&mut t, v, 2, f.vt as u32) };
    if r != S_OK {
        return r;
    }
    unsafe {
        variant::clear_value(f.vt, p);
        if f.vt == variant::VT_DECIMAL || f.vt == variant::VT_VARIANT {
            core::ptr::copy_nonoverlapping(&t as *const Variant as *const u8, p, f.size as usize);
        } else {
            core::ptr::copy_nonoverlapping(&t.val as *const u64 as *const u8, p, f.size as usize);
        }
    }
    S_OK
}

unsafe extern "stdcall" fn get_field_names(this: usize, n: *mut u32, names: *mut *mut u16) -> u32 {
    if n.is_null() {
        return E_INVALIDARG;
    }
    let r = unsafe { rec(this) };
    if names.is_null() {
        unsafe { *n = r.fields.len() as u32 };
        return S_OK;
    }
    let want = (unsafe { *n } as usize).min(r.fields.len());
    for (i, f) in r.fields[..want].iter().enumerate() {
        unsafe { *names.add(i) = bstr::from_slice(&f.name) };
    }
    unsafe { *n = want as u32 };
    S_OK
}

unsafe extern "stdcall" fn is_matching(this: usize, other: usize) -> i32 {
    if other == 0 {
        return 0;
    }
    if unsafe { *(other as *const *const usize) } != VTBL.ptr() {
        let mut g = Guid::NULL;
        let mine = unsafe { rec(this) };
        unsafe { crate::call_method(other, 6, &[&mut g as *mut Guid as usize]) };
        return (g == mine.lib.infos[mine.index].guid) as i32;
    }
    let (a, b) = unsafe { (rec(this), rec(other)) };
    (a.lib.infos[a.index].guid == b.lib.infos[b.index].guid && a.size == b.size) as i32
}

unsafe extern "stdcall" fn record_create(this: usize) -> usize {
    alloc_zeroed(unsafe { rec(this).size } as usize) as usize
}

unsafe extern "stdcall" fn record_create_copy(this: usize, src: *const u8, out: *mut usize) -> u32 {
    if src.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let p = unsafe { record_create(this) };
    unsafe { *out = p };
    if p == 0 {
        return E_OUTOFMEMORY;
    }
    unsafe { record_copy(this, src, p as *mut u8) }
}

unsafe extern "stdcall" fn record_destroy(this: usize, p: *mut u8) -> u32 {
    if !p.is_null() {
        unsafe { clear(rec(this), p) };
        free(p);
    }
    S_OK
}

thunk!(__ri_query, query, 3);
thunk!(__ri_addref, add_ref, 1);
thunk!(__ri_release, release, 1);
thunk!(__ri_init, record_init, 2);
thunk!(__ri_clear, record_clear, 2);
thunk!(__ri_copy, record_copy, 3);
thunk!(__ri_guid, get_guid, 2);
thunk!(__ri_name, get_name, 2);
thunk!(__ri_size, get_size, 2);
thunk!(__ri_info, get_typeinfo, 2);
thunk!(__ri_get, get_field, 4);
thunk!(__ri_getnc, get_field_nocopy, 5);
thunk!(__ri_put, put_field, 5);
thunk!(__ri_names, get_field_names, 3);
thunk!(__ri_match, is_matching, 2);
thunk!(__ri_create, record_create, 1);
thunk!(__ri_createcopy, record_create_copy, 3);
thunk!(__ri_destroy, record_destroy, 2);

/// (PutFieldNoCopy here copies, too.)
static VTBL: Vtbl<19> = Vtbl([
    __ri_query,
    __ri_addref,
    __ri_release,
    __ri_init,
    __ri_clear,
    __ri_copy,
    __ri_guid,
    __ri_name,
    __ri_size,
    __ri_info,
    __ri_get,
    __ri_getnc,
    __ri_put,
    __ri_put,
    __ri_names,
    __ri_match,
    __ri_create,
    __ri_createcopy,
    __ri_destroy,
]);

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetRecordInfoFromTypeInfo(info: usize, out: *mut usize) -> u32 {
    if info == 0 || out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = 0 };
    let Some(t) = (unsafe { typeinfo::from_itypeinfo(info) }) else { return E_INVALIDARG };
    // (A typedef's structure.)
    let (mut lib, mut index) = (t.lib, t.index as usize);
    for _ in 0..16 {
        let Some(TDesc::User(h)) = &lib.infos[index].alias else { break };
        let Some((l, i, _)) = lib.resolve(*h) else { break };
        (lib, index) = (l, i);
    }
    match new_rec(lib, index) {
        Ok(p) => {
            unsafe { *out = p };
            S_OK
        }
        Err(e) => e,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetRecordInfoFromGuids(libid: *const Guid, major: u32, minor: u32, _lcid: u32, guid: *const Guid, out: *mut usize) -> u32 {
    if libid.is_null() || guid.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = 0 };
    let lib = match typelib::load_reg(unsafe { &*libid }, major as u16, minor as u16) {
        Ok(l) => l,
        Err(e) => return e,
    };
    let Some(i) = lib.find_guid(unsafe { &*guid }) else { return 0x8002_802b };
    match new_rec(lib, i) {
        Ok(p) => {
            unsafe { *out = p };
            S_OK
        }
        Err(e) => e,
    }
}
