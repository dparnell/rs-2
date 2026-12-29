//! Making type libraries: CreateTypeLib(2), ICreateTypeLib2 and
//! ICreateTypeInfo2, over typelib.rs's model (as Wine does it, the
//! library being made is also an ITypeLib, its types ITypeInfos), saved
//! as an MSFT file (msftw.rs). Delphi's IDE writes a project's .tlb this
//! way whenever it compiles one.
//!
//! As on Windows, an interface made dual (SetTypeFlags with
//! TYPEFLAG_FDUAL) becomes a TKIND_DISPATCH type whose TKIND_INTERFACE
//! view is the one its ICreateTypeInfo shows.

use alloc::{boxed::Box, vec::Vec};

use crate::com::{Guid, IID_IDISPATCH, IID_ITYPEINFO, IID_IUNKNOWN, LIBID_STDOLE};
use crate::typeinfo::{from_itypeinfo, object, Vtbl, ELEMDESC, TYPEDESC};
use crate::typelib::*;
use crate::variant::Variant;
use crate::{at, thunk, wstr, E_INVALIDARG, E_NOINTERFACE, E_POINTER, PTR, S_OK};

pub const IID_ICREATETYPEINFO: Guid = Guid::ole(0x0002_0405);
pub const IID_ICREATETYPELIB: Guid = Guid::ole(0x0002_0406);
pub const IID_ICREATETYPEINFO2: Guid = Guid::ole(0x0002_040e);
pub const IID_ICREATETYPELIB2: Guid = Guid::ole(0x0002_040f);

const TYPE_E_NAMECONFLICT: u32 = 0x8002_802d;
const TYPE_E_BADMODULEKIND: u32 = 0x8002_88bd;
const TYPE_E_WRONGTYPEKIND: u32 = 0x8002_802a;
const MEMBERID_NIL: i32 = -1;

/// The ICreateTypeLib2 object of a library being made.
#[repr(C)]
struct CLib {
    vtbl: *const usize,
    lib: *mut TypeLib,
}

/// The ICreateTypeInfo2 object of one of its types. (Its index is where
/// TInfo has its own, so DeleteTypeInfo can renumber both.)
#[repr(C)]
struct CInfo {
    vtbl: *const usize,
    lib: *mut TypeLib,
    index: u32,
}

impl CLib {
    fn lib(&self) -> &'static mut TypeLib {
        unsafe { &mut *self.lib }
    }
}

impl CInfo {
    fn lib(&self) -> &'static mut TypeLib {
        unsafe { &mut *self.lib }
    }
    fn info(&self) -> &'static mut Info {
        &mut self.lib().infos[self.index as usize]
    }
}

/// The library an ICreateTypeLib made, as a mutable one.
fn mutable(lib: &'static TypeLib) -> Option<*mut TypeLib> {
    let c = lib.create.get();
    (c != 0).then(|| unsafe { (*(c as *const CLib)).lib })
}

/// ITypeLib::QueryInterface's question for ICreateTypeLib(2).
pub fn query_lib(lib: &'static TypeLib, iid: &Guid) -> Option<usize> {
    (*iid == IID_ICREATETYPELIB || *iid == IID_ICREATETYPELIB2).then(|| lib.create.get()).filter(|&c| c != 0)
}

/// ITypeInfo::QueryInterface's question for ICreateTypeInfo(2).
pub fn query_info(lib: &'static TypeLib, index: u32, iid: &Guid) -> Option<usize> {
    if *iid != IID_ICREATETYPEINFO && *iid != IID_ICREATETYPEINFO2 {
        return None;
    }
    Some(cinfo(mutable(lib)?, index))
}

fn cinfo(lib: *mut TypeLib, index: u32) -> usize {
    let key = 0x8000_0000 | index;
    unsafe { &*lib }.objs.with(|v| {
        if let Some(&(_, o)) = v.iter().find(|e| e.0 == key) {
            return o;
        }
        let o = Box::leak(Box::new(CInfo { vtbl: CINFO_VTBL.ptr(), lib, index })) as *mut CInfo as usize;
        v.push((key, o));
        o
    })
}

unsafe fn put(out: *mut usize, v: usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = v };
    S_OK
}

/// CreateTypeLib2: a new, empty library that SaveAllChanges writes to
/// `file`.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateTypeLib2(syskind: u32, file: *const u16, out: *mut usize) -> u32 {
    if out.is_null() || file.is_null() {
        return E_INVALIDARG;
    }
    let mut lib = TypeLib::new();
    lib.syskind = syskind;
    lib.path = unsafe { wstr(file) }.to_vec();
    lib.vtbl = crate::typeinfo::typelib_vtbl();
    let lib = Box::leak(Box::new(lib)) as *mut TypeLib;
    let c = Box::leak(Box::new(CLib { vtbl: CLIB_VTBL.ptr(), lib })) as *mut CLib as usize;
    unsafe { (*lib).create.set(c) };
    if crate::tracing() {
        crate::trace(format_args!("CreateTypeLib2 {}", alloc::string::String::from_utf16_lossy(unsafe { &(*lib).path })));
    }
    unsafe { *out = c };
    S_OK
}

/// CreateTypeLib: the same (rs2 writes MSFT files for both).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateTypeLib(syskind: u32, file: *const u16, out: *mut usize) -> u32 {
    unsafe { CreateTypeLib2(syskind, file, out) }
}

// ---- ICreateTypeLib2 ----

unsafe extern "stdcall" fn cl_query(this: &CLib, iid: *const Guid, out: *mut usize) -> u32 {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let g = unsafe { &*iid };
    let lib = this.lib() as *const TypeLib as usize;
    let o = if *g == IID_IUNKNOWN || *g == IID_ICREATETYPELIB || *g == IID_ICREATETYPELIB2 {
        this as *const CLib as usize
    } else if *g == crate::com::IID_ITYPELIB || *g == crate::com::IID_ITYPELIB2 {
        lib
    } else {
        unsafe { *out = 0 };
        return E_NOINTERFACE;
    };
    unsafe { put(out, o) }
}

extern "stdcall" fn add_ref(_this: usize) -> u32 {
    2
}

extern "stdcall" fn release(_this: usize) -> u32 {
    1
}

unsafe extern "stdcall" fn cl_create_info(this: &CLib, name: *const u16, kind: u32, out: *mut usize) -> u32 {
    if name.is_null() || out.is_null() || kind > TKIND_UNION {
        return E_INVALIDARG;
    }
    let lib = this.lib();
    let n = unsafe { wstr(name) };
    if lib.infos.iter().any(|i| !i.dead && eq_nocase(&i.name, n)) {
        return TYPE_E_NAMECONFLICT;
    }
    let mut info = Info::new(kind);
    info.name = n.to_vec();
    if matches!(kind, TKIND_INTERFACE | TKIND_DISPATCH | TKIND_COCLASS) {
        info.size = PTR as u32;
    }
    if kind == TKIND_DISPATCH {
        // (Dispinterfaces are dispatchable, as Windows' type infos say.)
        info.vft = 7 * PTR as u16;
        info.flags |= TYPEFLAG_FDISPATCHABLE;
    }
    lib.infos.push(info);
    unsafe { put(out, cinfo(this.lib, lib.infos.len() as u32 - 1)) }
}

unsafe extern "stdcall" fn cl_set_name(this: &CLib, s: *const u16) -> u32 {
    this.lib().name = unsafe { opt(s) };
    S_OK
}

unsafe extern "stdcall" fn cl_set_version(this: &CLib, major: u16, minor: u16) -> u32 {
    let l = this.lib();
    l.major = major;
    l.minor = minor;
    S_OK
}

unsafe extern "stdcall" fn cl_set_guid(this: &CLib, g: *const Guid) -> u32 {
    if g.is_null() {
        return E_INVALIDARG;
    }
    this.lib().guid = unsafe { *g };
    S_OK
}

unsafe extern "stdcall" fn cl_set_doc(this: &CLib, s: *const u16) -> u32 {
    this.lib().doc = unsafe { opt(s) };
    S_OK
}

unsafe extern "stdcall" fn cl_set_helpfile(this: &CLib, s: *const u16) -> u32 {
    this.lib().helpfile = unsafe { opt(s) };
    S_OK
}

extern "stdcall" fn cl_set_helpctx(this: &CLib, ctx: u32) -> u32 {
    this.lib().helpctx = ctx;
    S_OK
}

extern "stdcall" fn cl_set_lcid(this: &CLib, lcid: u32) -> u32 {
    this.lib().lcid = lcid;
    S_OK
}

extern "stdcall" fn cl_set_flags(this: &CLib, flags: u32) -> u32 {
    this.lib().flags = flags as u16;
    S_OK
}

extern "stdcall" fn cl_save(this: &CLib) -> u32 {
    for i in 0..this.lib().infos.len() {
        layout(this.lib, i);
    }
    let lib = this.lib();
    let r = match lib.compact() {
        Some(l) => crate::msftw::save(&l),
        None => crate::msftw::save(lib),
    };
    if crate::tracing() {
        crate::trace(format_args!(
            "SaveAllChanges {} ({} types): {r:#x}",
            alloc::string::String::from_utf16_lossy(&lib.path),
            lib.infos.len()
        ));
    }
    r
}

unsafe extern "stdcall" fn cl_delete_info(this: &CLib, name: *const u16) -> u32 {
    if name.is_null() {
        return E_INVALIDARG;
    }
    let lib = this.lib();
    let n = unsafe { wstr(name) };
    let Some(k) = lib.infos.iter().position(|i| !i.dead && eq_nocase(&i.name, n)) else { return TYPE_E_ELEMENTNOTFOUND };
    lib.infos[k].dead = true;
    S_OK
}

extern "stdcall" fn ok2(_this: usize, _a: usize) -> u32 {
    S_OK
}

extern "stdcall" fn ok3(_this: usize, _a: usize, _b: usize) -> u32 {
    S_OK
}

extern "stdcall" fn ok4(_this: usize, _a: u32, _b: usize, _c: usize) -> u32 {
    S_OK
}

extern "stdcall" fn ok5(_this: usize, _a: u32, _b: u32, _c: usize, _d: usize) -> u32 {
    S_OK
}

thunk!(__cl_query, cl_query, 3);
thunk!(__cl_addref, add_ref, 1);
thunk!(__cl_release, release, 1);
thunk!(__cl_create_info, cl_create_info, 4);
thunk!(__cl_set_name, cl_set_name, 2);
thunk!(__cl_set_version, cl_set_version, 3);
thunk!(__cl_set_guid, cl_set_guid, 2);
thunk!(__cl_set_doc, cl_set_doc, 2);
thunk!(__cl_set_helpfile, cl_set_helpfile, 2);
thunk!(__cl_set_helpctx, cl_set_helpctx, 2);
thunk!(__cl_set_lcid, cl_set_lcid, 2);
thunk!(__cl_set_flags, cl_set_flags, 2);
thunk!(__cl_save, cl_save, 1);
thunk!(__cl_delete_info, cl_delete_info, 2);
thunk!(__ok2, ok2, 2);
thunk!(__ok3, ok3, 3);
thunk!(__ok4, ok4, 4);
thunk!(__ok5, ok5, 5);

static CLIB_VTBL: Vtbl<17> = Vtbl([
    __cl_query,
    __cl_addref,
    __cl_release,
    __cl_create_info,
    __cl_set_name,
    __cl_set_version,
    __cl_set_guid,
    __cl_set_doc,
    __cl_set_helpfile,
    __cl_set_helpctx,
    __cl_set_lcid,
    __cl_set_flags,
    __cl_save,
    // ICreateTypeLib2: DeleteTypeInfo, SetCustData, SetHelpStringContext,
    // SetHelpStringDll.
    __cl_delete_info,
    __ok3,
    __ok2,
    __ok2,
]);

// ---- ICreateTypeInfo2 ----

fn eq_nocase(a: &[u16], b: &[u16]) -> bool {
    let up = |c: u16| if (b'a' as u16..=b'z' as u16).contains(&c) { c - 32 } else { c };
    a.len() == b.len() && a.iter().zip(b).all(|(&x, &y)| up(x) == up(y))
}

unsafe fn opt(s: *const u16) -> Vec<u16> {
    if s.is_null() { Vec::new() } else { unsafe { wstr(s) }.to_vec() }
}

unsafe extern "stdcall" fn ci_query(this: &CInfo, iid: *const Guid, out: *mut usize) -> u32 {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let g = unsafe { &*iid };
    let o = if *g == IID_IUNKNOWN || *g == IID_ICREATETYPEINFO || *g == IID_ICREATETYPEINFO2 {
        this as *const CInfo as usize
    } else if *g == IID_ITYPEINFO || *g == crate::com::IID_ITYPEINFO2 {
        // A dual interface's: its TKIND_INTERFACE view.
        object(this.lib(), this.index as usize, true)
    } else {
        unsafe { *out = 0 };
        return E_NOINTERFACE;
    };
    unsafe { put(out, o) }
}

unsafe extern "stdcall" fn ci_set_guid(this: &CInfo, g: *const Guid) -> u32 {
    if g.is_null() {
        return E_INVALIDARG;
    }
    this.info().guid = unsafe { *g };
    S_OK
}

extern "stdcall" fn ci_set_flags(this: &CInfo, flags: u32) -> u32 {
    let info = this.info();
    let mut flags = flags as u16;
    if flags & TYPEFLAG_FDUAL != 0 {
        if !matches!(info.kind, TKIND_INTERFACE | TKIND_DISPATCH) {
            return TYPE_E_WRONGTYPEKIND;
        }
        // A dual interface: TKIND_DISPATCH, its functions the vtable's.
        flags |= TYPEFLAG_FOLEAUTOMATION | TYPEFLAG_FDISPATCHABLE;
        info.kind = TKIND_DISPATCH;
    }
    if info.kind == TKIND_DISPATCH {
        flags |= TYPEFLAG_FDISPATCHABLE;
    }
    info.flags = flags;
    S_OK
}

unsafe extern "stdcall" fn ci_set_doc(this: &CInfo, s: *const u16) -> u32 {
    this.info().doc = unsafe { opt(s) };
    S_OK
}

extern "stdcall" fn ci_set_helpctx(this: &CInfo, ctx: u32) -> u32 {
    this.info().helpctx = ctx;
    S_OK
}

extern "stdcall" fn ci_set_version(this: &CInfo, major: u16, minor: u16) -> u32 {
    let info = this.info();
    info.major = major;
    info.minor = minor;
    S_OK
}

/// AddRefTypeInfo: an HREFTYPE for a type (of this library, or of
/// another, which becomes an import).
unsafe extern "stdcall" fn ci_add_ref(this: &CInfo, ti: usize, out: *mut u32) -> u32 {
    if ti == 0 || out.is_null() {
        return E_INVALIDARG;
    }
    let lib = this.lib();
    let Some(t) = (unsafe { from_itypeinfo(ti) }) else {
        if crate::tracing() {
            crate::trace(format_args!("AddRefTypeInfo: not one of W32OLE's type infos"));
        }
        return E_INVALIDARG;
    };
    let twin = (t.twin != 0) as u32;
    let href = if core::ptr::eq(t.lib, lib) {
        t.index << 2 | twin << 1
    } else {
        let tl = t.lib;
        let import = match lib.imports.iter().position(|i| i.guid == tl.guid && i.major == tl.major && i.minor == tl.minor) {
            Some(k) => k,
            None => {
                lib.imports.push(Import { guid: tl.guid, major: tl.major, minor: tl.minor, lcid: tl.lcid });
                lib.import_paths.push(tl.path.clone());
                lib.imports.len() - 1
            }
        };
        let r = match lib.refs.iter().position(|r| r.import == import && r.index == t.index && r.guid.is_none()) {
            Some(r) => r,
            None => {
                lib.refs.push(Ref { import, index: t.index, guid: None });
                lib.refs.len() - 1
            }
        };
        let h = HREF_EXTERNAL | (r as u32) << 2 | 1;
        if tl.guid == LIBID_STDOLE && tl.infos[t.index as usize].guid == IID_IDISPATCH {
            lib.dispatch = h;
        }
        h | twin << 1
    };
    unsafe { *out = href };
    S_OK
}

/// A TYPEDESC (at `p`) as the model's.
unsafe fn read_tdesc(p: *const u8, depth: u32) -> TDesc {
    unsafe {
        let val = (p as *const usize).read_unaligned();
        let vt = (p.add(PTR) as *const u16).read_unaligned();
        if depth > 16 {
            return TDesc::Vt(vt);
        }
        match vt {
            VT_PTR => TDesc::Ptr(Box::new(read_tdesc(val as *const u8, depth + 1))),
            VT_SAFEARRAY => TDesc::SafeArray(Box::new(read_tdesc(val as *const u8, depth + 1))),
            VT_USERDEFINED => TDesc::User(val as u32),
            VT_CARRAY => {
                let ad = val as *const u8;
                let dims = (ad.add(TYPEDESC) as *const u16).read_unaligned() as usize;
                let b = (0..dims)
                    .map(|k| ((ad.add(TYPEDESC + 4 + 8 * k) as *const u32).read_unaligned(), (ad.add(TYPEDESC + 8 + 8 * k) as *const i32).read_unaligned()))
                    .collect();
                TDesc::CArray(Box::new(read_tdesc(ad, depth + 1)), b)
            }
            _ => TDesc::Vt(vt),
        }
    }
}

/// A VARIANT's value as a constant.
unsafe fn read_value(v: *const Variant) -> Option<Value> {
    let v = unsafe { &*v };
    let raw = v.val;
    Some(match v.vt {
        2 => Value::Int(raw as u16 as i16 as i32, 2),
        11 => Value::Int(raw as u16 as i16 as i32, 11),
        18 => Value::Int(raw as u16 as i32, 18),
        16 => Value::Int(raw as u8 as i8 as i32, 16),
        17 => Value::Int(raw as u8 as i32, 17),
        3 | 10 | 19 | 22 | 23 => Value::Int(raw as u32 as i32, v.vt),
        4 => Value::Real(f32::from_bits(raw as u32) as f64, 4),
        5 | 7 => Value::Real(f64::from_bits(raw), v.vt),
        8 => {
            let b = raw as usize as *const u16;
            Value::Str(if b.is_null() { Vec::new() } else { unsafe { crate::bstr::chars(b) }.to_vec() })
        }
        _ => return None,
    })
}

/// An ELEMDESC (at `p`): its type, PARAMFLAGs and default.
unsafe fn read_elem(p: *const u8) -> (TDesc, u16, Option<Value>) {
    unsafe {
        let ty = read_tdesc(p, 0);
        let ex = (p.add(TYPEDESC) as *const usize).read_unaligned();
        let flags = (p.add(TYPEDESC + PTR) as *const u16).read_unaligned();
        let default = if flags & PARAMFLAG_FHASDEFAULT != 0 && ex != 0 {
            read_value((ex + 8) as *const Variant)
        } else {
            None
        };
        (ty, flags, default)
    }
}

/// An ICreateTypeInfo call that fails: its error, traced with W32OLE=1.
fn failed(what: &str, r: u32) -> u32 {
    if crate::tracing() {
        crate::trace(format_args!("ICreateTypeInfo {what}: {r:#x}"));
    }
    r
}

unsafe extern "stdcall" fn ci_add_func(this: &CInfo, index: u32, fd: *const u8) -> u32 {
    if fd.is_null() {
        return failed("add_func", E_INVALIDARG);
    }
    let info = this.info();
    if index as usize > info.funcs.len() || matches!(info.kind, TKIND_ENUM | TKIND_RECORD | TKIND_UNION | TKIND_ALIAS | TKIND_COCLASS) {
        return failed("add_func", if index as usize > info.funcs.len() { TYPE_E_ELEMENTNOTFOUND } else { TYPE_E_WRONGTYPEKIND });
    }
    let f = unsafe {
        let r32 = |o: usize| (fd.add(o) as *const u32).read_unaligned();
        let r16 = |o: usize| (fd.add(o) as *const u16).read_unaligned();
        let nparams = r16(at(24, 36)) as usize;
        let pe = (fd.add(2 * PTR) as *const *const u8).read_unaligned();
        let mut params = Vec::new();
        for k in 0..nparams {
            if pe.is_null() {
                break;
            }
            let (ty, flags, default) = read_elem(pe.add(ELEMDESC * k));
            params.push(Param { name: Vec::new(), ty, flags, default });
        }
        let (ret, _, _) = read_elem(fd.add(at(32, 48)));
        Func {
            name: Vec::new(),
            memid: r32(0) as i32,
            funckind: r32(at(12, 24)),
            invkind: r32(at(16, 28)),
            callconv: r32(at(20, 32)),
            ovft: r16(at(28, 40)),
            flags: r16(at(48, 80)),
            ret,
            params,
            nopt: r16(at(26, 38)) as i16,
            doc: Vec::new(),
            helpctx: 0,
            entry: None,
        }
    };
    info.funcs.insert(index as usize, f);
    S_OK
}

extern "stdcall" fn ci_add_impl(this: &CInfo, index: u32, href: u32) -> u32 {
    let info = this.info();
    if index as usize > info.impls.len() {
        return failed("add_impl", TYPE_E_ELEMENTNOTFOUND);
    }
    if info.kind != TKIND_COCLASS && index != 0 {
        return failed("add_impl", TYPE_E_BADMODULEKIND); // (an interface has one base)
    }
    if info.kind != TKIND_COCLASS && !info.impls.is_empty() {
        info.impls[0] = (href, 0);
    } else {
        info.impls.insert(index as usize, (href, 0));
    }
    S_OK
}

extern "stdcall" fn ci_set_impl_flags(this: &CInfo, index: u32, flags: i32) -> u32 {
    match this.info().impls.get_mut(index as usize) {
        Some(e) => {
            e.1 = flags;
            S_OK
        }
        None => failed("set_impl_flags", TYPE_E_ELEMENTNOTFOUND),
    }
}

extern "stdcall" fn ci_set_align(this: &CInfo, align: u32) -> u32 {
    if align == 0 || align > 16 {
        return failed("set_align", E_INVALIDARG);
    }
    this.info().align = align as u16;
    S_OK
}

unsafe extern "stdcall" fn ci_add_var(this: &CInfo, index: u32, vd: *const u8) -> u32 {
    if vd.is_null() {
        return failed("add_var", E_INVALIDARG);
    }
    let info = this.info();
    if index as usize > info.vars.len() {
        return failed("add_var", TYPE_E_ELEMENTNOTFOUND);
    }
    let v = unsafe {
        let r32 = |o: usize| (vd.add(o) as *const u32).read_unaligned();
        let kind = r32(at(32, 60));
        let val = (vd.add(2 * PTR) as *const usize).read_unaligned();
        let (ty, _, _) = read_elem(vd.add(at(12, 24)));
        Var {
            name: Vec::new(),
            memid: r32(0) as i32,
            ty,
            flags: (vd.add(at(28, 56)) as *const u16).read_unaligned(),
            kind,
            value: if kind == VAR_CONST && val != 0 { read_value(val as *const Variant) } else { None },
            oinst: if kind == VAR_CONST { 0 } else { val as u32 },
            doc: Vec::new(),
            helpctx: 0,
        }
    };
    info.vars.insert(index as usize, v);
    S_OK
}

unsafe extern "stdcall" fn ci_set_names(this: &CInfo, index: u32, names: *const *const u16, n: u32) -> u32 {
    let info = this.info();
    let Some(f) = info.funcs.get_mut(index as usize) else { return TYPE_E_ELEMENTNOTFOUND };
    if names.is_null() || n == 0 || n as usize > f.params.len() + 1 {
        return failed("set_names", E_INVALIDARG);
    }
    for k in 0..n as usize {
        let s = unsafe { opt(*names.add(k)) };
        if k == 0 {
            f.name = s;
        } else {
            f.params[k - 1].name = s;
        }
    }
    S_OK
}

unsafe extern "stdcall" fn ci_set_var_name(this: &CInfo, index: u32, s: *const u16) -> u32 {
    match this.info().vars.get_mut(index as usize) {
        Some(v) => {
            v.name = unsafe { opt(s) };
            S_OK
        }
        None => failed("set_var_name", TYPE_E_ELEMENTNOTFOUND),
    }
}

unsafe extern "stdcall" fn ci_set_alias(this: &CInfo, t: *const u8) -> u32 {
    let info = this.info();
    if t.is_null() || info.kind != TKIND_ALIAS {
        return if t.is_null() { E_INVALIDARG } else { TYPE_E_WRONGTYPEKIND };
    }
    info.alias = Some(unsafe { read_tdesc(t, 0) });
    S_OK
}

unsafe extern "stdcall" fn ci_dll_entry(this: &CInfo, index: u32, dll: *const u16, _proc: *const u16) -> u32 {
    let info = this.info();
    if index as usize >= info.funcs.len() {
        return TYPE_E_ELEMENTNOTFOUND;
    }
    info.dll = unsafe { opt(dll) };
    S_OK
}

unsafe extern "stdcall" fn ci_func_doc(this: &CInfo, index: u32, s: *const u16) -> u32 {
    match this.info().funcs.get_mut(index as usize) {
        Some(f) => {
            f.doc = unsafe { opt(s) };
            S_OK
        }
        None => TYPE_E_ELEMENTNOTFOUND,
    }
}

unsafe extern "stdcall" fn ci_var_doc(this: &CInfo, index: u32, s: *const u16) -> u32 {
    match this.info().vars.get_mut(index as usize) {
        Some(v) => {
            v.doc = unsafe { opt(s) };
            S_OK
        }
        None => TYPE_E_ELEMENTNOTFOUND,
    }
}

extern "stdcall" fn ci_func_ctx(this: &CInfo, index: u32, ctx: u32) -> u32 {
    match this.info().funcs.get_mut(index as usize) {
        Some(f) => {
            f.helpctx = ctx;
            S_OK
        }
        None => TYPE_E_ELEMENTNOTFOUND,
    }
}

extern "stdcall" fn ci_var_ctx(this: &CInfo, index: u32, ctx: u32) -> u32 {
    match this.info().vars.get_mut(index as usize) {
        Some(v) => {
            v.helpctx = ctx;
            S_OK
        }
        None => TYPE_E_ELEMENTNOTFOUND,
    }
}

extern "stdcall" fn ci_layout(this: &CInfo) -> u32 {
    layout(this.lib, this.index as usize);
    S_OK
}

extern "stdcall" fn ci_delete_func(this: &CInfo, index: u32) -> u32 {
    let info = this.info();
    if (index as usize) < info.funcs.len() {
        info.funcs.remove(index as usize);
        S_OK
    } else {
        TYPE_E_ELEMENTNOTFOUND
    }
}

extern "stdcall" fn ci_delete_func_id(this: &CInfo, memid: i32, inv: u32) -> u32 {
    let info = this.info();
    match info.funcs.iter().position(|f| f.memid == memid && f.invkind & inv != 0) {
        Some(i) => {
            info.funcs.remove(i);
            S_OK
        }
        None => TYPE_E_ELEMENTNOTFOUND,
    }
}

extern "stdcall" fn ci_delete_var(this: &CInfo, index: u32) -> u32 {
    let info = this.info();
    if (index as usize) < info.vars.len() {
        info.vars.remove(index as usize);
        S_OK
    } else {
        TYPE_E_ELEMENTNOTFOUND
    }
}

extern "stdcall" fn ci_delete_var_id(this: &CInfo, memid: i32) -> u32 {
    let info = this.info();
    match info.vars.iter().position(|v| v.memid == memid) {
        Some(i) => {
            info.vars.remove(i);
            S_OK
        }
        None => TYPE_E_ELEMENTNOTFOUND,
    }
}

extern "stdcall" fn ci_delete_impl(this: &CInfo, index: u32) -> u32 {
    let info = this.info();
    if (index as usize) < info.impls.len() {
        info.impls.remove(index as usize);
        S_OK
    } else {
        TYPE_E_ELEMENTNOTFOUND
    }
}

unsafe extern "stdcall" fn ci_set_name(this: &CInfo, s: *const u16) -> u32 {
    if s.is_null() {
        return E_INVALIDARG;
    }
    this.info().name = unsafe { wstr(s) }.to_vec();
    S_OK
}

extern "stdcall" fn ci_invalidate(_this: usize) -> u32 {
    crate::E_NOTIMPL
}

// ---- LayOut ----

/// The size and alignment of a value of a type.
fn value_size(lib: &'static TypeLib, t: &TDesc, depth: u32) -> (u32, u32) {
    match t {
        TDesc::Vt(v) => match *v {
            16 | 17 => (1, 1),
            2 | 11 | 18 => (2, 2),
            5 | 6 | 7 | 20 | 21 => (8, 8),
            12 => (size_of::<Variant>() as u32, 8),
            14 => (16, 8),
            // Pointers: a BSTR, an object, a pointer-sized integer.
            8 | 9 | 13 | 37 | 38 | 30 | 31 => (PTR as u32, PTR as u32),
            _ => (4, 4),
        },
        TDesc::CArray(e, b) => {
            let (s, a) = value_size(lib, e, depth + 1);
            (s * b.iter().map(|&(n, _)| n.max(1)).product::<u32>(), a)
        }
        TDesc::User(h) if depth < 16 => match lib.resolve(*h) {
            Some((l, i, _)) => {
                let info = &l.infos[i];
                match info.kind {
                    TKIND_ALIAS => info.alias.as_ref().map_or((4, 4), |a| value_size(l, a, depth + 1)),
                    TKIND_RECORD | TKIND_UNION => (info.size, info.align.max(1) as u32),
                    _ => (4, 4),
                }
            }
            None => (4, 4),
        },
        // Pointers and arrays.
        _ => (PTR as u32, PTR as u32),
    }
}

/// An interface's vtable size in bytes (with what it inherits).
pub fn vft_of(lib: &'static TypeLib, index: usize, depth: u32) -> u16 {
    let info = &lib.infos[index];
    if lib.create.get() == 0 || depth > 16 {
        return info.vft;
    }
    if info.kind == TKIND_DISPATCH && !info.dual() {
        return 7 * PTR as u16;
    }
    let base = match info.impls.first().and_then(|&(h, _)| lib.resolve(h)) {
        Some((l, i, _)) if core::ptr::eq(l, lib) && i == index => 0,
        Some((l, i, _)) => vft_of(l, i, depth + 1),
        None => 0,
    };
    base + (PTR * info.funcs.len()) as u16
}

/// A library read from a file for the other pointer size (a 32-bit
/// program's, in a 64-bit one, or the other way round): make its vtable
/// offsets, structures and sizes this program's.
pub fn to_native(lib: *mut TypeLib) {
    let l: &'static mut TypeLib = unsafe { &mut *lib };
    let from = file_ptr(l.syskind);
    if from == PTR {
        return;
    }
    let scale = |v: u16| (v as usize / from * PTR) as u16;
    for i in &mut l.infos {
        for f in i.funcs.iter_mut().filter(|f| f.funckind != FUNC_DISPATCH) {
            f.ovft = scale(f.ovft);
        }
        i.vft = if i.kind == TKIND_DISPATCH && !i.dual() { 7 * PTR as u16 } else { scale(i.vft) };
        if matches!(i.kind, TKIND_INTERFACE | TKIND_DISPATCH | TKIND_COCLASS) {
            i.size = PTR as u32;
        }
        // (The alignment of a structure that isn't packed: its pointers'
        // is what the layout below finds.)
        if matches!(i.kind, TKIND_RECORD | TKIND_UNION) && i.align >= 4 {
            i.align = 8;
        }
    }
    // The structures and typedefs, until those they have in them are
    // right too.
    let n = l.infos.len();
    let packing: Vec<u16> = l.infos.iter().map(|i| i.align).collect();
    for _ in 0..16 {
        let mut changed = false;
        for k in 0..n {
            let i = unsafe { &mut (&mut *lib).infos[k] };
            if !matches!(i.kind, TKIND_RECORD | TKIND_UNION | TKIND_ALIAS) {
                continue;
            }
            let before = i.size;
            i.align = packing[k];
            layout(lib, k);
            changed |= unsafe { &*lib }.infos[k].size != before;
        }
        if !changed {
            break;
        }
    }
}

/// The size of pointers in a library of this SYSKIND (SYS_WIN64).
pub fn file_ptr(syskind: u32) -> usize {
    if syskind == 3 { 8 } else { 4 }
}

/// What LayOut works out: vtable offsets and member IDs of an interface's
/// functions, a structure's offsets, size and alignment.
fn layout(lib: *mut TypeLib, index: usize) {
    let shared: &'static TypeLib = unsafe { &*lib };
    let lib: &'static mut TypeLib = unsafe { &mut *lib };
    let kind = lib.infos[index].kind;
    let dual = lib.infos[index].dual();
    match kind {
        TKIND_INTERFACE | TKIND_DISPATCH => {
            let base = if kind == TKIND_DISPATCH && !dual {
                7 * PTR as u16
            } else {
                match lib.infos[index].impls.first().and_then(|&(h, _)| shared.resolve(h)) {
                    Some((l, i, _)) if !(core::ptr::eq(l, shared) && i == index) => vft_of(l, i, 1),
                    _ => 0,
                }
            };
            let info = &mut lib.infos[index];
            let first_id = if kind == TKIND_DISPATCH { 0x6002_0000 } else { 0x6000_0000 };
            let mut slot = base;
            for (k, f) in info.funcs.iter_mut().enumerate() {
                if f.funckind == FUNC_DISPATCH {
                    f.ovft = 0;
                } else {
                    f.ovft = slot;
                    slot += PTR as u16;
                }
                if f.memid == MEMBERID_NIL {
                    f.memid = first_id + k as i32;
                }
                if f.nopt < 0 {
                    f.nopt = 0;
                }
            }
            info.vft = if kind == TKIND_DISPATCH && !dual { 7 * PTR as u16 } else { slot };
            info.size = PTR as u32;
            let first_var = 0x4000_0000;
            for (k, v) in info.vars.iter_mut().enumerate() {
                if v.memid == MEMBERID_NIL {
                    v.memid = first_var + k as i32;
                }
            }
        }
        TKIND_RECORD | TKIND_UNION => {
            let max_align = lib.infos[index].align.max(1) as u32;
            let mut off = 0u32;
            let mut size = 0u32;
            let mut align = 1u32;
            let sizes: Vec<(u32, u32)> = lib.infos[index].vars.iter().map(|v| value_size(shared, &v.ty, 0)).collect();
            let info = &mut lib.infos[index];
            for (k, v) in info.vars.iter_mut().enumerate() {
                let (s, a) = sizes[k];
                let a = a.min(max_align).max(1);
                align = align.max(a);
                if kind == TKIND_UNION {
                    v.oinst = 0;
                    size = size.max(s);
                } else {
                    off = (off + a - 1) & !(a - 1);
                    v.oinst = off;
                    off += s;
                    size = off;
                }
                if v.memid == MEMBERID_NIL {
                    v.memid = 0x4000_0000 + k as i32;
                }
            }
            info.size = (size + align - 1) & !(align - 1);
            info.align = align as u16;
        }
        TKIND_ENUM => {
            let info = &mut lib.infos[index];
            info.size = 4;
            for (k, v) in info.vars.iter_mut().enumerate() {
                if v.memid == MEMBERID_NIL {
                    v.memid = 0x4000_0000 + k as i32;
                }
            }
        }
        TKIND_ALIAS => {
            let (s, a) = lib.infos[index].alias.as_ref().map_or((4, 4), |t| value_size(shared, t, 0));
            let info = &mut lib.infos[index];
            info.size = s;
            info.align = a as u16;
        }
        TKIND_MODULE => {
            let info = &mut lib.infos[index];
            for (k, f) in info.funcs.iter_mut().enumerate() {
                if f.memid == MEMBERID_NIL {
                    f.memid = 0x6000_0000 + k as i32;
                }
            }
        }
        _ => {}
    }
}

thunk!(__ci_query, ci_query, 3);
thunk!(__ci_addref, add_ref, 1);
thunk!(__ci_release, release, 1);
thunk!(__ci_set_guid, ci_set_guid, 2);
thunk!(__ci_set_flags, ci_set_flags, 2);
thunk!(__ci_set_doc, ci_set_doc, 2);
thunk!(__ci_set_helpctx, ci_set_helpctx, 2);
thunk!(__ci_set_version, ci_set_version, 3);
thunk!(__ci_add_ref, ci_add_ref, 3);
thunk!(__ci_add_func, ci_add_func, 3);
thunk!(__ci_add_impl, ci_add_impl, 3);
thunk!(__ci_set_impl_flags, ci_set_impl_flags, 3);
thunk!(__ci_set_align, ci_set_align, 2);
thunk!(__ci_add_var, ci_add_var, 3);
thunk!(__ci_set_names, ci_set_names, 4);
thunk!(__ci_set_var_name, ci_set_var_name, 3);
thunk!(__ci_set_alias, ci_set_alias, 2);
thunk!(__ci_dll_entry, ci_dll_entry, 4);
thunk!(__ci_func_doc, ci_func_doc, 3);
thunk!(__ci_var_doc, ci_var_doc, 3);
thunk!(__ci_func_ctx, ci_func_ctx, 3);
thunk!(__ci_var_ctx, ci_var_ctx, 3);
thunk!(__ci_layout, ci_layout, 1);
thunk!(__ci_delete_func, ci_delete_func, 2);
thunk!(__ci_delete_func_id, ci_delete_func_id, 3);
thunk!(__ci_delete_var, ci_delete_var, 2);
thunk!(__ci_delete_var_id, ci_delete_var_id, 2);
thunk!(__ci_delete_impl, ci_delete_impl, 2);
thunk!(__ci_set_name, ci_set_name, 2);
thunk!(__ci_invalidate, ci_invalidate, 1);

static CINFO_VTBL: Vtbl<41> = Vtbl([
    __ci_query,
    __ci_addref,
    __ci_release,
    __ci_set_guid,
    __ci_set_flags,
    __ci_set_doc,
    __ci_set_helpctx,
    __ci_set_version,
    __ci_add_ref,
    __ci_add_func,
    __ci_add_impl,
    __ci_set_impl_flags,
    __ci_set_align,
    __ok2, // SetSchema
    __ci_add_var,
    __ci_set_names,
    __ci_set_var_name,
    __ci_set_alias,
    __ci_dll_entry,
    __ci_func_doc,
    __ci_var_doc,
    __ci_func_ctx,
    __ci_var_ctx,
    __ok3, // SetMops
    __ok2, // SetTypeIdldesc
    __ci_layout,
    // ICreateTypeInfo2
    __ci_delete_func,
    __ci_delete_func_id,
    __ci_delete_var,
    __ci_delete_var_id,
    __ci_delete_impl,
    __ok3, // SetCustData
    __ok4, // SetFuncCustData
    __ok5, // SetParamCustData
    __ok4, // SetVarCustData
    __ok4, // SetImplTypeCustData
    __ok2, // SetHelpStringContext
    __ok3, // SetFuncHelpStringContext
    __ok3, // SetVarHelpStringContext
    __ci_invalidate,
    __ci_set_name,
]);
