//! Calling through type information: ITypeInfo::Invoke (IDispatch::Invoke
//! for a dual interface's object, with its arguments converted to what the
//! vtable function takes), DispCallFunc, and the helpers servers build
//! their IDispatch from (DispInvoke, DispGetIDsOfNames, DispGetParam,
//! CreateStdDispatch).

use alloc::{boxed::Box, vec::Vec};

use crate::com::{Guid, IID_IDISPATCH, IID_IUNKNOWN};
use crate::typeinfo::{find_func, from_itypeinfo, shown, TInfo};
use crate::typelib::*;
use crate::variant::{self, Variant, VT_BSTR, VT_BYREF, VT_DISPATCH, VT_EMPTY, VT_ERROR, VT_I4, VT_UNKNOWN, VT_VARIANT};
use crate::{bstr, call_method, query, release, thunk, wstr, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, S_OK};

pub const DISP_E_MEMBERNOTFOUND: u32 = 0x8002_0003;
pub const DISP_E_PARAMNOTFOUND: u32 = 0x8002_0004;
pub const DISP_E_TYPEMISMATCH: u32 = 0x8002_0005;
pub const DISP_E_BADVARTYPE: u32 = 0x8002_0008;
pub const DISP_E_EXCEPTION: u32 = 0x8002_0009;
pub const DISP_E_BADPARAMCOUNT: u32 = 0x8002_000e;
pub const DISP_E_PARAMNOTOPTIONAL: u32 = 0x8002_000f;
pub const DISPID_PROPERTYPUT: i32 = -3;
const VT_R4: u16 = 4;
const VT_R8: u16 = 5;
const VT_CY: u16 = 6;
const VT_DATE: u16 = 7;
const VT_DECIMAL: u16 = 14;
const VT_I8: u16 = 20;
const VT_UI8: u16 = 21;
const VT_INT: u16 = 22;
const VT_UINT: u16 = 23;
const VT_ARRAY: u16 = 0x2000;

core::arch::global_asm!(
    // u32 rs2_ole_call(f, args, n, *edx, float?, *f64): calls f with the
    // n dwords at args pushed (args[0] last pushed: the first argument);
    // stdcall or cdecl alike (ESP is restored from EBP).
    ".globl rs2_ole_call",
    "rs2_ole_call:",
    "push ebp",
    "mov ebp, esp",
    "push ebx",
    "push esi",
    "push edi",
    "mov ecx, [ebp+16]",
    "mov esi, [ebp+12]",
    "lea esi, [esi+ecx*4]",
    "2:",
    "test ecx, ecx",
    "jz 3f",
    "sub esi, 4",
    "push dword ptr [esi]",
    "dec ecx",
    "jmp 2b",
    "3:",
    "call dword ptr [ebp+8]",
    "mov ecx, [ebp+20]",
    "mov [ecx], edx",
    "cmp dword ptr [ebp+24], 0",
    "je 4f",
    "mov ecx, [ebp+28]",
    "fstp qword ptr [ecx]",
    "4:",
    "lea esp, [ebp-12]",
    "pop edi",
    "pop esi",
    "pop ebx",
    "pop ebp",
    "ret",
);

unsafe extern "C" {
    fn rs2_ole_call(f: u32, args: *const u32, n: u32, edx: *mut u32, float: u32, fp: *mut f64) -> u32;
}

/// Call `f` with `args` (dwords, the first argument first): (EAX, EDX).
pub unsafe fn call_stdcall(f: u32, args: &[u32]) -> (u32, u32) {
    let mut edx = 0;
    let mut fp = 0.0;
    let eax = unsafe { rs2_ole_call(f, args.as_ptr(), args.len() as u32, &mut edx, 0, &mut fp) };
    (eax, edx)
}

/// Call `f`, its result a floating point one (in ST0).
pub unsafe fn call_float(f: u32, args: &[u32]) -> f64 {
    let mut edx = 0;
    let mut fp = 0.0;
    unsafe { rs2_ole_call(f, args.as_ptr(), args.len() as u32, &mut edx, 1, &mut fp) };
    fp
}

/// The dwords a value of type `vt` takes on the stack.
pub fn stack_dwords(vt: u16) -> usize {
    match vt {
        VT_R8 | VT_CY | VT_DATE | VT_I8 | VT_UI8 => 2,
        VT_VARIANT | VT_DECIMAL => 4,
        _ => 1,
    }
}

/// Push a VARIANT's value of type `vt` as arguments.
fn push_value(args: &mut Vec<u32>, vt: u16, v: &Variant) {
    match stack_dwords(vt) {
        1 => args.push(v.val as u32),
        2 => {
            args.push(v.val as u32);
            args.push((v.val >> 32) as u32);
        }
        _ => {
            let p = v as *const Variant as *const u32;
            for k in 0..4 {
                args.push(unsafe { p.add(k).read() });
            }
        }
    }
}

/// Call a function (`inst`'s vtable at `ovft`, or the address `ovft`
/// with no instance): its result into `res` as `ret`.
unsafe fn call_into(inst: u32, ovft: u32, ret: u16, mut args: Vec<u32>, res: *mut Variant) -> u32 {
    let f = if inst != 0 { unsafe { *((*(inst as *const u32) + ovft) as *const u32) } } else { ovft };
    let mut head = Vec::new();
    if inst != 0 {
        head.push(inst);
    }
    // A VARIANT (or DECIMAL) result comes back through a hidden pointer.
    let hidden = matches!(ret, VT_VARIANT | VT_DECIMAL);
    if hidden {
        head.push(res as u32);
    }
    head.append(&mut args);
    let mut out = Variant { vt: ret, r: [0; 3], val: 0 };
    match ret {
        VT_R4 => out.val = (unsafe { call_float(f, &head) } as f32).to_bits() as u64,
        VT_R8 | VT_DATE => out.val = unsafe { call_float(f, &head) }.to_bits(),
        _ => {
            let (a, d) = unsafe { call_stdcall(f, &head) };
            out.val = a as u64 | if matches!(ret, VT_CY | VT_I8 | VT_UI8) { (d as u64) << 32 } else { 0 };
        }
    }
    if !res.is_null() && !hidden {
        if matches!(ret, VT_EMPTY | VT_VOID) {
            unsafe { (*res).vt = VT_EMPTY };
        } else {
            unsafe { *res = out };
        }
    }
    out.val as u32
}

/// DispCallFunc: call a function (a vtable's at offset `ovft` of
/// `inst`'s, or the address `ovft`) with arguments given as VARIANTs.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DispCallFunc(inst: u32, ovft: u32, _cc: u32, ret: u32, n: u32, vts: *const u16, vals: *const *const Variant, res: *mut Variant) -> u32 {
    if n > 0 && (vts.is_null() || vals.is_null()) {
        return E_INVALIDARG;
    }
    let mut args = Vec::new();
    for k in 0..n as usize {
        let vt = unsafe { *vts.add(k) };
        let v = unsafe { &**vals.add(k) };
        push_value(&mut args, vt, v);
    }
    unsafe { call_into(inst, ovft, ret as u16, args, res) };
    S_OK
}

// ---- What a parameter's type means for calling and marshaling ----

/// A type as the calling code sees it.
#[derive(Clone, PartialEq)]
pub enum Kind {
    /// A value of a VARIANT type (VT_I4, VT_BSTR, VT_BOOL...).
    Val(u16),
    /// A VARIANT, by value.
    Variant,
    /// An interface pointer: its IID, and whether it is an IDispatch.
    Iface(Guid, bool),
    /// A SAFEARRAY of elements of a type.
    Array(u16),
    /// A string as a C pointer (wide or not).
    CStr(bool),
    /// A structure (its size), passed as its bytes.
    Record(u32),
    /// A pointer to a type.
    Ptr(Box<Kind>),
    Void,
    Unsupported,
}

impl Kind {
    /// Its VARIANT type, when it has one.
    pub fn vt(&self) -> Option<u16> {
        Some(match self {
            Kind::Val(v) => *v,
            Kind::Variant => VT_VARIANT,
            Kind::Iface(_, d) => if *d { VT_DISPATCH } else { VT_UNKNOWN },
            Kind::Array(e) => VT_ARRAY | e,
            _ => return None,
        })
    }

    /// The dwords it takes on the stack.
    pub fn dwords(&self) -> usize {
        match self {
            Kind::Val(v) => stack_dwords(*v),
            Kind::Variant => 4,
            Kind::Record(n) => (*n as usize).div_ceil(4),
            _ => 1,
        }
    }
}

/// A pointer to a class: to its default interface (the one marked, else
/// the first that isn't a source), an IDispatch if it names none.
/// (Access' form controls are such; Jet's expressions want IDispatch.)
fn default_iface(l: &'static TypeLib, i: usize) -> Kind {
    let impls = &l.infos[i].impls;
    let d = impls.iter().find(|f| f.1 & 3 == 1).or_else(|| impls.iter().find(|f| f.1 & 2 == 0));
    match d.and_then(|&(h, _)| l.resolve(h)) {
        Some((dl, di, _)) => {
            let info = &dl.infos[di];
            Kind::Iface(info.guid, info.kind == TKIND_DISPATCH || info.flags & TYPEFLAG_FDISPATCHABLE != 0)
        }
        None => Kind::Iface(IID_IDISPATCH, true),
    }
}

/// What a type description is.
pub fn kind_of(lib: &'static TypeLib, t: &TDesc) -> Kind {
    let (t, owner) = unalias(lib, t);
    match t {
        TDesc::Vt(v) => match v {
            VT_VARIANT => Kind::Variant,
            VT_UNKNOWN => Kind::Iface(IID_IUNKNOWN, false),
            VT_DISPATCH => Kind::Iface(IID_IDISPATCH, true),
            VT_INT | VT_HRESULT => Kind::Val(VT_I4),
            VT_UINT => Kind::Val(19),
            VT_LPWSTR => Kind::CStr(true),
            VT_LPSTR => Kind::CStr(false),
            VT_VOID => Kind::Void,
            v if variant::size_of(v).is_some() || v == VT_DECIMAL => Kind::Val(v),
            _ => Kind::Unsupported,
        },
        TDesc::Ptr(inner) => {
            // IFoo* is an interface pointer.
            if let TDesc::User(_) = *inner {
                if let (_, Some((l, i))) = unalias(lib, &inner) {
                    let info = &l.infos[i];
                    if matches!(info.kind, TKIND_INTERFACE | TKIND_DISPATCH) {
                        return Kind::Iface(info.guid, info.kind == TKIND_DISPATCH || info.flags & TYPEFLAG_FDISPATCHABLE != 0);
                    }
                    if info.kind == TKIND_COCLASS {
                        return default_iface(l, i);
                    }
                }
            }
            Kind::Ptr(Box::new(kind_of(lib, &inner)))
        }
        TDesc::SafeArray(e) => match kind_of(lib, &e).vt() {
            Some(v) => Kind::Array(v),
            None => Kind::Unsupported,
        },
        TDesc::User(_) => match owner {
            Some((l, i)) => {
                let info = &l.infos[i];
                match info.kind {
                    TKIND_ENUM => Kind::Val(VT_I4),
                    TKIND_RECORD | TKIND_UNION => Kind::Record(info.size),
                    TKIND_INTERFACE | TKIND_DISPATCH => Kind::Iface(info.guid, info.kind == TKIND_DISPATCH),
                    _ => Kind::Unsupported,
                }
            }
            None => Kind::Unsupported,
        },
        TDesc::CArray(..) => Kind::Unsupported,
    }
}

// ---- ITypeInfo::Invoke ----

/// A VARIANT without its VT_BYREF (a copy; the caller clears it).
unsafe fn deref(v: &Variant) -> Variant {
    let mut out = Variant { vt: VT_EMPTY, r: [0; 3], val: 0 };
    unsafe { variant::VariantCopyInd(&mut out, v) };
    out
}

/// `v` changed to type `vt` (a new VARIANT the caller clears).
pub unsafe fn coerce(v: &Variant, vt: u16) -> Result<Variant, u32> {
    let src = unsafe { deref(v) };
    if src.vt == vt {
        return Ok(src);
    }
    let mut out = Variant { vt: VT_EMPTY, r: [0; 3], val: 0 };
    let r = unsafe { variant::VariantChangeType(&mut out, &src, 0, vt as u32) };
    let mut s = src;
    unsafe { variant::VariantClear(&mut s) };
    if r != S_OK { Err(r) } else { Ok(out) }
}

/// An interface pointer of the IID asked for, from a VARIANT (a new
/// reference, or null).
unsafe fn iface_from(v: &Variant, iid: &Guid) -> Result<u32, u32> {
    let src = unsafe { deref(v) };
    let r = match src.vt {
        VT_EMPTY | 1 => Ok(0),
        VT_UNKNOWN | VT_DISPATCH => {
            let p = src.val as u32;
            if p == 0 {
                Ok(0)
            } else {
                let q = unsafe { query(p, iid) };
                if q == 0 { Err(DISP_E_TYPEMISMATCH) } else { Ok(q) }
            }
        }
        _ => Err(DISP_E_TYPEMISMATCH),
    };
    let mut s = src;
    unsafe { variant::VariantClear(&mut s) };
    r
}

/// Storage for an argument passed by reference (freed after the call).
struct Temp {
    v: Box<Variant>,
    /// What the storage holds: a VARIANT's value of this type (cleared
    /// after), or a whole VARIANT.
    vt: u16,
    whole: bool,
}

impl Drop for Temp {
    fn drop(&mut self) {
        unsafe {
            if self.whole {
                variant::VariantClear(&mut *self.v);
            } else {
                variant::clear_value(self.vt, &mut self.v.val as *mut u64 as *mut u8);
            }
        }
    }
}

/// A [retval] value as a VARIANT (taking its reference/string).
unsafe fn retval_variant(k: &Kind, t: &Temp) -> Variant {
    if t.whole {
        let v = *t.v;
        return v;
    }
    let mut out = *t.v;
    out.vt = match k {
        Kind::Iface(_, true) => VT_DISPATCH,
        Kind::Iface(_, false) => VT_UNKNOWN,
        _ => t.vt,
    };
    out
}

/// ITypeInfo::Invoke: call member `memid` of `inst` (an object with this
/// type's vtable) with DISPPARAMS' arguments.
pub unsafe fn invoke(t: &'static TInfo, inst: u32, memid: i32, flags: u16, params: u32, res: u32, exc: u32, argerr: u32) -> u32 {
    if inst == 0 {
        return E_INVALIDARG;
    }
    let res = res as *mut Variant;
    let inv = (flags & 0xf) as u32;
    let Some((owner, f)) = find_func(t, memid, inv) else {
        if crate::tracing() {
            crate::trace(format_args!("Invoke: member {memid:#x} kind {inv} not found"));
        }
        return DISP_E_MEMBERNOTFOUND;
    };
    // A dispinterface's function: the object's own IDispatch::Invoke.
    if f.funckind == FUNC_DISPATCH {
        let null = Guid::NULL;
        return unsafe { call_method(inst, 6, &[memid as u32, &null as *const Guid as u32, 0x400, flags as u32, params, res as u32, exc, argerr]) };
    }
    let (dp_args, dp_named, n_args, n_named) = if params == 0 {
        (0, 0, 0, 0)
    } else {
        let p = params as *const u32;
        unsafe { (p.read(), p.add(1).read(), p.add(2).read() as usize, p.add(3).read() as usize) }
    };
    let arg = |k: usize| unsafe { &*((dp_args as *const Variant).add(k)) };
    let named = |k: usize| unsafe { *((dp_named as *const i32).add(k)) };
    let lib = owner.lib;
    let (n_shown, _, _) = shown(f, true);
    let positional = n_args.saturating_sub(n_named);
    let put = inv & (INVOKE_PROPERTYPUT | INVOKE_PROPERTYPUTREF) != 0;
    // A property without parameters, read with some: they are for the
    // default member of the object it gives (Access' `Form!Name` reads
    // _Form's Controls with the name).
    if positional > 0 && n_shown == 0 && inv & INVOKE_PROPERTYGET != 0 && f.invkind == INVOKE_PROPERTYGET {
        let mut o = Variant { vt: VT_EMPTY, r: [0; 3], val: 0 };
        let none = [0u32; 4];
        let mut r = unsafe { invoke(t, inst, memid, INVOKE_PROPERTYGET as u16, none.as_ptr() as u32, &mut o as *mut Variant as u32, exc, argerr) };
        if r == S_OK {
            r = if o.vt == VT_DISPATCH && o.val as u32 != 0 {
                let null = Guid::NULL;
                unsafe { call_method(o.val as u32, 6, &[0, &null as *const Guid as u32, 0x400, flags as u32, params, res as u32, exc, argerr]) }
            } else {
                DISP_E_BADPARAMCOUNT
            };
        }
        unsafe { variant::VariantClear(&mut o) };
        return r;
    }
    if positional > n_shown {
        return DISP_E_BADPARAMCOUNT;
    }
    let set_argerr = |k: usize| {
        if argerr != 0 {
            unsafe { *(argerr as *mut u32) = k as u32 };
        }
    };
    let mut args: Vec<u32> = Vec::new();
    let mut temps: Vec<Temp> = Vec::new();
    let mut retval: Option<(Kind, usize)> = None;
    for (i, p) in f.params.iter().enumerate() {
        let k = kind_of(lib, &p.ty);
        if p.flags & PARAMFLAG_FLCID != 0 {
            args.push(0x400);
            continue;
        }
        if p.flags & PARAMFLAG_FRETVAL != 0 {
            let Kind::Ptr(inner) = k else { return DISP_E_BADVARTYPE };
            let vt = inner.vt().unwrap_or(VT_I4);
            let tmp = Temp { v: Box::new(Variant { vt: VT_EMPTY, r: [0; 3], val: 0 }), vt, whole: *inner == Kind::Variant };
            args.push(if tmp.whole { &*tmp.v as *const Variant as u32 } else { &tmp.v.val as *const u64 as u32 });
            retval = Some((*inner, temps.len()));
            temps.push(tmp);
            continue;
        }
        // Where its argument is: a named one, else by position (the
        // arguments are in reverse order); a property's new value is the
        // named DISPID_PROPERTYPUT one.
        let src: Option<usize> = if put && i + 1 == n_shown {
            (0..n_named).find(|&j| named(j) == DISPID_PROPERTYPUT).or((n_args > 0 && n_named == 0).then_some(0))
        } else {
            let pos = if put && n_named == 0 { positional.saturating_sub(1) } else { positional };
            (0..n_named).find(|&j| named(j) == i as i32).or((i < pos).then(|| n_args - 1 - i))
        };
        let missing = src.is_none() || (src.is_some_and(|s| arg(s).vt == VT_ERROR && arg(s).val as u32 == DISP_E_PARAMNOTFOUND));
        if missing && p.flags & (PARAMFLAG_FOPT | PARAMFLAG_FHASDEFAULT) == 0 && p.flags & PARAMFLAG_FOUT == 0 {
            return DISP_E_PARAMNOTOPTIONAL;
        }
        let none = Variant { vt: VT_ERROR, r: [0; 3], val: DISP_E_PARAMNOTFOUND as u64 };
        let dflt = p.default.as_ref().map(crate::typeinfo::value_variant);
        let given: Variant = match (src, &dflt) {
            (Some(s), _) if !missing => *arg(s),
            (_, Some(d)) => *d,
            _ => none,
        };
        let fail = |r: u32, s: Option<usize>| {
            set_argerr(s.unwrap_or(0));
            r
        };
        match &k {
            Kind::Variant => {
                let v = unsafe { deref(&given) };
                push_value(&mut args, VT_VARIANT, &v);
                temps.push(Temp { v: Box::new(v), vt: VT_VARIANT, whole: true });
            }
            Kind::Val(vt) => match unsafe { coerce(&given, *vt) } {
                Ok(v) => {
                    push_value(&mut args, *vt, &v);
                    temps.push(Temp { v: Box::new(v), vt: *vt, whole: true });
                }
                Err(r) => return fail(r, src),
            },
            Kind::Iface(iid, _) => match unsafe { iface_from(&given, iid) } {
                Ok(o) => {
                    args.push(o);
                    temps.push(Temp { v: Box::new(Variant { vt: VT_UNKNOWN, r: [0; 3], val: o as u64 }), vt: VT_UNKNOWN, whole: true });
                }
                Err(r) => return fail(r, src),
            },
            Kind::Array(e) => match unsafe { coerce(&given, VT_ARRAY | e) } {
                Ok(v) => {
                    args.push(v.val as u32);
                    temps.push(Temp { v: Box::new(v), vt: VT_ARRAY | e, whole: true });
                }
                Err(r) => return fail(r, src),
            },
            Kind::Ptr(inner) => {
                let Some(vt) = inner.vt() else { return fail(DISP_E_BADVARTYPE, src) };
                // A by-reference argument of the same type: its own
                // storage.
                if given.vt == VT_BYREF | vt {
                    args.push(given.val as u32);
                    continue;
                }
                if **inner == Kind::Variant && given.vt == VT_BYREF | VT_VARIANT {
                    args.push(given.val as u32);
                    continue;
                }
                let v = if missing || p.flags & (PARAMFLAG_FIN | PARAMFLAG_FOUT) == PARAMFLAG_FOUT {
                    Variant { vt, r: [0; 3], val: 0 }
                } else if **inner == Kind::Variant {
                    unsafe { deref(&given) }
                } else if let Kind::Iface(iid, _) = &**inner {
                    match unsafe { iface_from(&given, iid) } {
                        Ok(o) => Variant { vt, r: [0; 3], val: o as u64 },
                        Err(r) => return fail(r, src),
                    }
                } else {
                    match unsafe { coerce(&given, vt) } {
                        Ok(v) => v,
                        Err(r) => return fail(r, src),
                    }
                };
                let whole = **inner == Kind::Variant;
                let tmp = Temp { v: Box::new(v), vt, whole };
                args.push(if whole { &*tmp.v as *const Variant as u32 } else { &tmp.v.val as *const u64 as u32 });
                temps.push(tmp);
            }
            Kind::CStr(_) | Kind::Record(_) | Kind::Void | Kind::Unsupported => return fail(DISP_E_BADVARTYPE, src),
        }
    }
    let ret_vt = match kind_of(lib, &f.ret) {
        Kind::Void => VT_VOID,
        k => k.vt().unwrap_or(VT_I4),
    };
    let hresult = f.ret == TDesc::Vt(VT_HRESULT);
    if !res.is_null() {
        unsafe { (*res).vt = VT_EMPTY };
    }
    if crate::tracing() {
        let vt = unsafe { *(inst as *const u32) };
        let at = unsafe { *((vt + f.ovft as u32) as *const u32) };
        let u = |s: &[u16]| alloc::string::String::from_utf16_lossy(s);
        crate::trace(format_args!("Invoke {}.{} ({memid:#x}, kind {inv}) of {inst:#x}: vtable {vt:#x}+{:#x} = {at:#x}", u(&owner.info().name), u(&f.name), f.ovft));
    }
    let mut direct = Variant { vt: VT_EMPTY, r: [0; 3], val: 0 };
    let r = unsafe { call_into(inst, f.ovft as u32, if hresult { VT_I4 } else { ret_vt }, args, &mut direct) };
    if hresult && r & 0x8000_0000 != 0 {
        drop(temps);
        if exc != 0 {
            unsafe { crate::errinfo::fill_excepinfo(exc, r) };
            return DISP_E_EXCEPTION;
        }
        return r;
    }
    if let Some((k, at)) = retval {
        let v = unsafe { retval_variant(&k, &temps[at]) };
        if res.is_null() {
            let mut v = v;
            unsafe { variant::VariantClear(&mut v) };
        } else {
            unsafe { *res = v };
        }
        // Taken: nothing to clear.
        temps[at].v.vt = VT_EMPTY;
        temps[at].whole = true;
    } else if !hresult && !res.is_null() {
        unsafe { *res = direct };
    }
    drop(temps);
    S_OK
}

// ---- The Disp* helpers ----

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DispGetIDsOfNames(ti: u32, names: u32, n: u32, ids: u32) -> u32 {
    if ti == 0 {
        return E_INVALIDARG;
    }
    unsafe { call_method(ti, 10, &[names, n, ids]) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DispInvoke(this: u32, ti: u32, memid: i32, flags: u32, params: u32, res: u32, exc: u32, argerr: u32) -> u32 {
    if ti == 0 {
        return E_INVALIDARG;
    }
    unsafe { call_method(ti, 11, &[this, memid as u32, flags & 0xffff, params, res, exc, argerr]) }
}

/// DispGetParam: the argument at `pos` (counted from the first, as the
/// method declares them) changed to `vt`.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DispGetParam(params: u32, pos: u32, vt: u32, out: *mut Variant, argerr: *mut u32) -> u32 {
    if params == 0 || out.is_null() {
        return E_INVALIDARG;
    }
    let p = params as *const u32;
    let (args, named, n, nn) = unsafe { (p.read(), p.add(1).read(), p.add(2).read(), p.add(3).read()) };
    let mut at = None;
    for j in 0..nn {
        if unsafe { *((named as *const u32).add(j as usize)) } == pos {
            at = Some(j);
        }
    }
    if at.is_none() && pos < n - nn {
        at = Some(n - 1 - pos);
    }
    let Some(k) = at else { return DISP_E_PARAMNOTFOUND };
    match unsafe { coerce(&*((args as *const Variant).add(k as usize)), vt as u16) } {
        Ok(v) => {
            unsafe { *out = v };
            S_OK
        }
        Err(r) => {
            if !argerr.is_null() {
                unsafe { *argerr = k };
            }
            r
        }
    }
}

// ---- CreateStdDispatch: an IDispatch over a type info ----

#[repr(C)]
struct StdDisp {
    vtbl: *const u32,
    refs: u32,
    outer: u32,
    this: u32,
    ti: u32,
}

unsafe extern "stdcall" fn sd_query(this: *mut StdDisp, iid: *const Guid, out: *mut u32) -> u32 {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let g = unsafe { &*iid };
    if *g == IID_IUNKNOWN || *g == IID_IDISPATCH {
        unsafe {
            (*this).refs += 1;
            *out = this as u32;
        }
        return S_OK;
    }
    let outer = unsafe { (*this).outer };
    if outer != 0 {
        return unsafe { call_method(outer, 0, &[iid as u32, out as u32]) };
    }
    unsafe { *out = 0 };
    E_NOINTERFACE
}

unsafe extern "stdcall" fn sd_add_ref(this: *mut StdDisp) -> u32 {
    unsafe {
        (*this).refs += 1;
        (*this).refs
    }
}

unsafe extern "stdcall" fn sd_release(this: *mut StdDisp) -> u32 {
    unsafe {
        (*this).refs -= 1;
        let n = (*this).refs;
        if n == 0 {
            release((*this).ti);
            drop(Box::from_raw(this));
        }
        n
    }
}

unsafe extern "stdcall" fn sd_count(_this: *mut StdDisp, n: *mut u32) -> u32 {
    if n.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *n = 1 };
    S_OK
}

unsafe extern "stdcall" fn sd_typeinfo(this: *mut StdDisp, i: u32, _lcid: u32, out: *mut u32) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    if i != 0 {
        unsafe { *out = 0 };
        return 0x8002_000b; // DISP_E_BADINDEX
    }
    let ti = unsafe { (*this).ti };
    unsafe {
        crate::add_ref(ti);
        *out = ti;
    }
    S_OK
}

unsafe extern "stdcall" fn sd_ids(this: *mut StdDisp, _iid: u32, names: u32, n: u32, _lcid: u32, ids: u32) -> u32 {
    unsafe { DispGetIDsOfNames((*this).ti, names, n, ids) }
}

unsafe extern "stdcall" fn sd_invoke(this: *mut StdDisp, memid: i32, _iid: u32, _lcid: u32, flags: u32, params: u32, res: u32, exc: u32, argerr: u32) -> u32 {
    unsafe { DispInvoke((*this).this, (*this).ti, memid, flags, params, res, exc, argerr) }
}

thunk!(__sd_query, sd_query, 3);
thunk!(__sd_add_ref, sd_add_ref, 1);
thunk!(__sd_release, sd_release, 1);
thunk!(__sd_count, sd_count, 2);
thunk!(__sd_typeinfo, sd_typeinfo, 4);
thunk!(__sd_ids, sd_ids, 6);
thunk!(__sd_invoke, sd_invoke, 9);

static STDDISP_VTBL: crate::typeinfo::Vtbl<7> = crate::typeinfo::Vtbl([__sd_query, __sd_add_ref, __sd_release, __sd_count, __sd_typeinfo, __sd_ids, __sd_invoke]);

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateStdDispatch(outer: u32, this: u32, ti: u32, out: *mut u32) -> u32 {
    if out.is_null() || this == 0 || ti == 0 {
        return E_INVALIDARG;
    }
    unsafe { crate::add_ref(ti) };
    let o = Box::into_raw(Box::new(StdDisp { vtbl: STDDISP_VTBL.ptr(), refs: 1, outer, this, ti }));
    unsafe { *out = o as u32 };
    S_OK
}

/// CreateDispTypeInfo (INTERFACEDATA): not supported.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateDispTypeInfo(_data: u32, _lcid: u32, out: *mut u32) -> u32 {
    if !out.is_null() {
        unsafe { *out = 0 };
    }
    E_OUTOFMEMORY
}

/// A string argument's text (for tracing).
#[allow(dead_code)]
pub fn bstr_text(b: *const u16) -> alloc::string::String {
    alloc::string::String::from_utf16_lossy(unsafe { wstr(b) })
}

#[allow(dead_code)]
fn _unused() {
    let _ = (VT_BSTR, bstr::byte_len, from_itypeinfo);
}
