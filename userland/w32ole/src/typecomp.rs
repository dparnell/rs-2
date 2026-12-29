//! ITypeComp over typelib.rs's model: what compilers bind names with
//! (VBA and Jet's expression service find CStr, Left or a library's
//! constants so). A library's binds the members of its modules and
//! enumerations, those types' own names, and the members of the default
//! interface of its application object (TYPEFLAG_FAPPOBJECT); a type's
//! binds its own and inherited members.
//!
//! Like the type infos, the objects live as long as the process.

use crate::com::{Guid, IID_IUNKNOWN};
use crate::typeinfo::*;
use crate::typelib::*;
use crate::{alloc_zeroed, at, thunk, wstr, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, S_OK};

pub const IID_ITYPECOMP: Guid = Guid::ole(0x0002_0403);
const TYPE_E_TYPEMISMATCH: u32 = 0x8002_8ca0;
const TYPEFLAG_FAPPOBJECT: u16 = 1;

const DESCKIND_NONE: u32 = 0;
const DESCKIND_FUNCDESC: u32 = 1;
const DESCKIND_VARDESC: u32 = 2;
const DESCKIND_TYPECOMP: u32 = 3;
const DESCKIND_IMPLICITAPPOBJ: u32 = 4;

#[repr(C)]
struct TComp {
    vtbl: *const usize,
    lib: &'static TypeLib,
    /// The type, or None for the library's.
    info: Option<&'static TInfo>,
}

/// The ITypeComp of a library (`info` None) or of one of its types.
pub fn object(lib: &'static TypeLib, info: Option<&'static TInfo>) -> usize {
    let key = 0x4000_0000 | info.map_or(0x3fff_ffff, |i| i.index << 1 | i.twin);
    lib.objs.with(|v| {
        if let Some(&(_, o)) = v.iter().find(|e| e.0 == key) {
            return o;
        }
        let o = alloc::boxed::Box::leak(alloc::boxed::Box::new(TComp { vtbl: VTBL.ptr(), lib, info })) as *mut TComp as usize;
        v.push((key, o));
        o
    })
}

unsafe extern "stdcall" fn query(this: usize, iid: *const Guid, out: *mut usize) -> u32 {
    if iid.is_null() || out.is_null() {
        return E_POINTER;
    }
    let g = unsafe { &*iid };
    let ok = *g == IID_IUNKNOWN || *g == IID_ITYPECOMP;
    unsafe { *out = if ok { this } else { 0 } };
    if ok { S_OK } else { E_NOINTERFACE }
}

enum Bound {
    None,
    Func(&'static TInfo, &'static Func),
    Var(&'static TInfo, &'static Var),
    /// The name is there, but for another kind of use.
    Mismatch,
}

/// A coclass's default (not source) interface.
fn default_interface(t: &'static TInfo) -> Option<&'static TInfo> {
    let impls = &t.info().impls;
    let i = impls.iter().position(|x| x.1 & 3 == 1).or_else(|| impls.iter().position(|x| x.1 & 2 == 0))?;
    ref_info(t, i as u32)
}

/// A type's member by name.
fn bind_type(t: &'static TInfo, name: &[u16], flags: u16) -> Bound {
    let mut cur = if t.kind() == TKIND_COCLASS { default_interface(t) } else { Some(t) };
    let mut mismatch = false;
    for _ in 0..16 {
        let Some(ti) = cur else { break };
        for f in ti.info().funcs.iter().filter(|f| eq_nocase(&f.name, name)) {
            if flags == 0 || f.invkind & flags as u32 != 0 {
                return Bound::Func(ti, f);
            }
            mismatch = true;
        }
        if let Some(v) = ti.info().vars.iter().find(|v| eq_nocase(&v.name, name)) {
            return Bound::Var(ti, v);
        }
        cur = if matches!(ti.kind(), TKIND_INTERFACE | TKIND_DISPATCH) { ref_info(ti, 0) } else { None };
    }
    if mismatch { Bound::Mismatch } else { Bound::None }
}

unsafe extern "stdcall" fn bind(this: &'static TComp, name: *const u16, _hash: u32, flags: u32, out_ti: *mut usize, out_kind: *mut u32, out_ptr: *mut usize) -> u32 {
    if name.is_null() || out_ti.is_null() || out_kind.is_null() || out_ptr.is_null() {
        return E_INVALIDARG;
    }
    let set = |ti: usize, kind: u32, p: usize| unsafe {
        *out_ti = ti;
        *out_kind = kind;
        *out_ptr = p;
    };
    set(0, DESCKIND_NONE, 0);
    let n = unsafe { wstr(name) };
    // A found member's description; None if there is none.
    let done = |b: Bound| -> Option<u32> {
        let (ti, kind, p) = match b {
            Bound::Func(ti, f) => (ti, DESCKIND_FUNCDESC, unsafe { funcdesc(ti, f) }),
            Bound::Var(ti, v) => (ti, DESCKIND_VARDESC, unsafe { vardesc(v) }),
            _ => return None,
        };
        if p == 0 {
            return Some(E_OUTOFMEMORY);
        }
        set(ti as *const TInfo as usize, kind, p);
        Some(S_OK)
    };
    let mut mismatch = false;
    if let Some(t) = this.info {
        let b = bind_type(t, n, flags as u16);
        mismatch = matches!(b, Bound::Mismatch);
        if let Some(r) = done(b) {
            return r;
        }
    } else {
        for (i, info) in this.lib.infos.iter().enumerate().filter(|e| !e.1.dead) {
            let app = info.flags & TYPEFLAG_FAPPOBJECT != 0 && info.kind == TKIND_COCLASS;
            if !app && !matches!(info.kind, TKIND_ENUM | TKIND_MODULE) {
                continue;
            }
            let Some(t) = (unsafe { from_itypeinfo(crate::typeinfo::object(this.lib, i, false)) }) else { continue };
            if !app && eq_nocase(&info.name, n) {
                set(0, DESCKIND_TYPECOMP, object(this.lib, Some(t)));
                return S_OK;
            }
            let b = bind_type(t, n, flags as u16);
            mismatch |= matches!(b, Bound::Mismatch);
            if app && matches!(b, Bound::Func(..) | Bound::Var(..)) {
                // The member belongs to the application object: a
                // VARDESC of that object's type, with the coclass; the
                // caller binds the name again in it.
                let d = alloc_zeroed(VARDESC);
                if d.is_null() {
                    return E_OUTOFMEMORY;
                }
                unsafe {
                    (d as *mut i32).write_unaligned(MEMBERID_NIL);
                    (d.add(at(12, 24)) as *mut u32).write_unaligned((i as u32) << 2);
                    (d.add(at(16, 32)) as *mut u16).write_unaligned(VT_USERDEFINED);
                    (d.add(at(32, 60)) as *mut u32).write_unaligned(1); // VAR_STATIC
                }
                set(t as *const TInfo as usize, DESCKIND_IMPLICITAPPOBJ, d as usize);
                return S_OK;
            }
            if let Some(r) = done(b) {
                return r;
            }
        }
    }
    if crate::tracing() {
        crate::trace(format_args!("ITypeComp::Bind {} {flags:#x}: {}", alloc::string::String::from_utf16_lossy(n), if mismatch { "another kind" } else { "not found" }));
    }
    if mismatch { TYPE_E_TYPEMISMATCH } else { S_OK }
}

/// BindType: a type of the library by name (a type has none).
unsafe extern "stdcall" fn bind_type_name(this: &'static TComp, name: *const u16, _hash: u32, out_ti: *mut usize, out_tc: *mut usize) -> u32 {
    if name.is_null() || out_ti.is_null() || out_tc.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        *out_ti = 0;
        *out_tc = 0;
    }
    if this.info.is_none() {
        let n = unsafe { wstr(name) };
        if let Some(i) = this.lib.infos.iter().position(|x| !x.dead && eq_nocase(&x.name, n)) {
            unsafe { *out_ti = crate::typeinfo::object(this.lib, i, false) };
        }
    }
    S_OK
}

extern "stdcall" fn add_ref(_this: usize) -> u32 {
    2
}

extern "stdcall" fn release(_this: usize) -> u32 {
    1
}

thunk!(__tc_query, query, 3);
thunk!(__tc_addref, add_ref, 1);
thunk!(__tc_release, release, 1);
thunk!(__tc_bind, bind, 7);
thunk!(__tc_bind_type, bind_type_name, 5);

static VTBL: Vtbl<5> = Vtbl([__tc_query, __tc_addref, __tc_release, __tc_bind, __tc_bind_type]);
