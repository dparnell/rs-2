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

#[cfg(target_arch = "x86")]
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

#[cfg(target_arch = "x86_64")]
core::arch::global_asm!(
    // usize rs2_ole_call64(f, args, n, fp): calls f with the n arguments
    // at args; the four numbers at fp go to XMM0 to XMM3, where the first
    // four arguments are if they are floating point ones. What XMM0 has
    // after the call goes to *fp.
    ".globl rs2_ole_call64",
    ".def rs2_ole_call64; .scl 2; .type 32; .endef",
    ".seh_proc rs2_ole_call64",
    "rs2_ole_call64:",
    "push rbp",
    ".seh_pushreg rbp",
    "push rsi",
    ".seh_pushreg rsi",
    "push rdi",
    ".seh_pushreg rdi",
    "push rbx",
    ".seh_pushreg rbx",
    "sub rsp, 8",
    ".seh_stackalloc 8",
    "mov rbp, rsp",
    ".seh_setframe rbp, 0",
    ".seh_endprologue",
    "mov r10, rcx",
    "mov rbx, r9",
    // Four slots at least, an even number of them.
    "mov eax, 4",
    "cmp r8, rax",
    "cmova rax, r8",
    "inc rax",
    "and rax, -2",
    "shl rax, 3",
    "sub rsp, rax",
    "mov rcx, r8",
    "mov rsi, rdx",
    "mov rdi, rsp",
    "cld",
    "rep movsq",
    "mov rcx, [rsp]",
    "mov rdx, [rsp + 8]",
    "mov r8, [rsp + 16]",
    "mov r9, [rsp + 24]",
    "movsd xmm0, [rbx]",
    "movsd xmm1, [rbx + 8]",
    "movsd xmm2, [rbx + 16]",
    "movsd xmm3, [rbx + 24]",
    "call r10",
    "movsd [rbx], xmm0",
    "lea rsp, [rbp + 8]",
    "pop rbx",
    "pop rdi",
    "pop rsi",
    "pop rbp",
    "ret",
    ".seh_endproc",
);

#[cfg(target_arch = "x86")]
unsafe extern "C" {
    fn rs2_ole_call(f: usize, args: *const usize, n: u32, edx: *mut u32, float: u32, fp: *mut f64) -> usize;
}

#[cfg(target_arch = "x86_64")]
unsafe extern "C" {
    fn rs2_ole_call64(f: usize, args: *const usize, n: usize, fp: *mut u64) -> usize;
}

/// `call_method` with a 64-bit number first (a ULARGE_INTEGER): two words
/// of the 32-bit stack, one register of Win64.
pub unsafe fn u64_call(obj: usize, slot: usize, v: u64, rest: &[usize]) -> u32 {
    let mut args = Vec::new();
    push_u64(&mut args, v);
    args.extend_from_slice(rest);
    unsafe { call_method(obj, slot, &args) }
}

/// Call `f` with `args` (the stack's words, the first argument first;
/// `push_value` makes them of values): (EAX, EDX), or RAX and its upper
/// half.
pub unsafe fn call_stdcall(f: usize, args: &[usize]) -> (usize, u32) {
    #[cfg(target_arch = "x86")]
    unsafe {
        let mut fp = 0.0;
        let mut edx = 0;
        let eax = rs2_ole_call(f, args.as_ptr(), args.len() as u32, &mut edx, 0, &mut fp);
        (eax, edx)
    }
    #[cfg(target_arch = "x86_64")]
    unsafe {
        let rax = call_fp(f, args, &mut fp_args(args));
        (rax, (rax >> 32) as u32)
    }
}

/// Call `f`, its result a floating point one: its bits, a float's or a
/// double's.
pub unsafe fn call_float(f: usize, args: &[usize], double: bool) -> u64 {
    #[cfg(target_arch = "x86")]
    unsafe {
        // (ST0 has either as a double.)
        let (mut edx, mut fp) = (0, 0.0);
        rs2_ole_call(f, args.as_ptr(), args.len() as u32, &mut edx, 1, &mut fp);
        if double { fp.to_bits() } else { (fp as f32).to_bits() as u64 }
    }
    #[cfg(target_arch = "x86_64")]
    unsafe {
        let mut fp = fp_args(args);
        call_fp(f, args, &mut fp);
        if double { fp[0] } else { fp[0] & 0xffff_ffff }
    }
}

/// The first four arguments, for the registers for floating point ones.
#[cfg(target_arch = "x86_64")]
fn fp_args(args: &[usize]) -> [u64; 4] {
    core::array::from_fn(|i| args.get(i).map_or(0, |v| *v as u64))
}

/// Call `f` with what XMM0 to XMM3 are to have; XMM0 comes back in `fp`.
#[cfg(target_arch = "x86_64")]
pub unsafe fn call_fp(f: usize, args: &[usize], fp: &mut [u64; 4]) -> usize {
    unsafe { rs2_ole_call64(f, args.as_ptr(), args.len(), fp.as_mut_ptr()) }
}

/// The words a value of `n` bytes takes among the arguments.
pub const fn words(n: usize) -> usize {
    if crate::PTR == 8 { 1 } else { n.div_ceil(4) }
}

/// Is a value of `n` bytes passed as the address of a copy? (Win64 does
/// so with what does not fit a register.)
pub const fn by_address(n: usize) -> bool {
    crate::PTR == 8 && !matches!(n, 1 | 2 | 4 | 8)
}

/// The bytes a value of type `vt` has.
fn value_size(vt: u16) -> usize {
    match vt {
        VT_R8 | VT_CY | VT_DATE | VT_I8 | VT_UI8 => 8,
        VT_VARIANT => size_of::<Variant>(),
        VT_DECIMAL => 16,
        _ => crate::PTR,
    }
}

/// The words a value of type `vt` takes among the arguments.
pub fn stack_words(vt: u16) -> usize {
    words(value_size(vt))
}

/// Push an 8-byte number.
pub fn push_u64(args: &mut Vec<usize>, v: u64) {
    args.push(v as usize);
    if crate::PTR == 4 {
        args.push((v >> 32) as usize);
    }
}

/// Push a VARIANT's value of type `vt` as arguments. (In Win64 a VARIANT
/// goes as the address of `v`, which has to stay there for the call.)
fn push_value(args: &mut Vec<usize>, vt: u16, v: &Variant) {
    let n = value_size(vt);
    if by_address(n) {
        return args.push(v as *const Variant as usize);
    }
    let from = if n > 8 { v as *const Variant as *const usize } else { &v.val as *const u64 as *const usize };
    for k in 0..words(n) {
        args.push(unsafe { from.add(k).read() });
    }
}

/// Call a function (`inst`'s vtable at `ovft`, or the address `ovft`
/// with no instance): its result into `res` as `ret`.
unsafe fn call_into(inst: usize, ovft: usize, ret: u16, mut args: Vec<usize>, res: *mut Variant) -> u32 {
    let f = if inst != 0 { unsafe { *((*(inst as *const usize) + ovft) as *const usize) } } else { ovft };
    let mut head = Vec::new();
    if inst != 0 {
        head.push(inst);
    }
    // A VARIANT (or DECIMAL) result comes back through a hidden pointer.
    let hidden = matches!(ret, VT_VARIANT | VT_DECIMAL);
    if hidden {
        head.push(res as usize);
    }
    head.append(&mut args);
    let mut out = Variant { vt: ret, r: [0; 3], x: [0; variant::X], val: 0 };
    match ret {
        VT_R4 => out.val = unsafe { call_float(f, &head, false) },
        VT_R8 | VT_DATE => out.val = unsafe { call_float(f, &head, true) },
        _ => {
            let (a, d) = unsafe { call_stdcall(f, &head) };
            out.val = a as u32 as u64 | if crate::PTR == 8 || matches!(ret, VT_CY | VT_I8 | VT_UI8) { (d as u64) << 32 } else { 0 };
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
pub unsafe extern "stdcall" fn DispCallFunc(inst: usize, ovft: usize, _cc: u32, ret: u32, n: u32, vts: *const u16, vals: *const *const Variant, res: *mut Variant) -> u32 {
    if n > 0 && (vts.is_null() || vals.is_null()) {
        return E_INVALIDARG;
    }
    let mut args = Vec::new();
    // (Copies: what is passed by address the function may write to.)
    let copies: Vec<Variant> = (0..n as usize).map(|k| unsafe { **vals.add(k) }).collect();
    for (k, v) in copies.iter().enumerate() {
        push_value(&mut args, unsafe { *vts.add(k) }, v);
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

    /// The words it takes among the arguments.
    pub fn words(&self) -> usize {
        match self {
            Kind::Val(v) => stack_words(*v),
            Kind::Variant => stack_words(VT_VARIANT),
            Kind::Record(n) => words(*n as usize),
            _ => 1,
        }
    }

    /// Whether those are the address of the value.
    pub fn by_address(&self) -> bool {
        match self {
            Kind::Val(v) => by_address(value_size(*v)),
            Kind::Variant => by_address(size_of::<Variant>()),
            Kind::Record(n) => by_address(*n as usize),
            _ => false,
        }
    }

    /// Whether it is a floating point number, which Win64 has in a
    /// register of its own: Some(is it a double).
    pub fn float(&self) -> Option<bool> {
        match self {
            Kind::Val(VT_R4) => Some(false),
            Kind::Val(VT_R8 | VT_DATE) => Some(true),
            _ => None,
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
    let mut out = Variant { vt: VT_EMPTY, r: [0; 3], x: [0; variant::X], val: 0 };
    unsafe { variant::VariantCopyInd(&mut out, v) };
    out
}

/// `v` changed to type `vt` (a new VARIANT the caller clears).
pub unsafe fn coerce(v: &Variant, vt: u16) -> Result<Variant, u32> {
    let src = unsafe { deref(v) };
    if src.vt == vt {
        return Ok(src);
    }
    let mut out = Variant { vt: VT_EMPTY, r: [0; 3], x: [0; variant::X], val: 0 };
    let r = unsafe { variant::VariantChangeType(&mut out, &src, 0, vt as u32) };
    let mut s = src;
    unsafe { variant::VariantClear(&mut s) };
    if r != S_OK { Err(r) } else { Ok(out) }
}

/// An interface pointer of the IID asked for, from a VARIANT (a new
/// reference, or null).
unsafe fn iface_from(v: &Variant, iid: &Guid) -> Result<usize, u32> {
    let src = unsafe { deref(v) };
    let r = match src.vt {
        VT_EMPTY | 1 => Ok(0),
        VT_UNKNOWN | VT_DISPATCH => {
            let p = src.val as usize;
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
pub unsafe fn invoke(t: &'static TInfo, inst: usize, memid: i32, flags: u16, params: usize, res: usize, exc: usize, argerr: usize) -> u32 {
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
        return unsafe { call_method(inst, 6, &[memid as usize, &null as *const Guid as usize, 0x400, flags as usize, params, res as usize, exc, argerr]) };
    }
    let (dp_args, dp_named, n_args, n_named) = if params == 0 {
        (0, 0, 0, 0)
    } else {
        unsafe { dispparams(params) }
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
        let mut o = Variant { vt: VT_EMPTY, r: [0; 3], x: [0; variant::X], val: 0 };
        let none = [0usize; 4];
        let mut r = unsafe { invoke(t, inst, memid, INVOKE_PROPERTYGET as u16, none.as_ptr() as usize, &mut o as *mut Variant as usize, exc, argerr) };
        if r == S_OK {
            r = if o.vt == VT_DISPATCH && o.val != 0 {
                let null = Guid::NULL;
                unsafe { call_method(o.val as usize, 6, &[0, &null as *const Guid as usize, 0x400, flags as usize, params, res as usize, exc, argerr]) }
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
    let mut args: Vec<usize> = Vec::new();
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
            let tmp = Temp { v: Box::new(Variant { vt: VT_EMPTY, r: [0; 3], x: [0; variant::X], val: 0 }), vt, whole: *inner == Kind::Variant };
            args.push(if tmp.whole { &*tmp.v as *const Variant as usize } else { &tmp.v.val as *const u64 as usize });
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
        let none = Variant { vt: VT_ERROR, r: [0; 3], x: [0; variant::X], val: DISP_E_PARAMNOTFOUND as u64 };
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
                let v = Box::new(v);
                push_value(&mut args, VT_VARIANT, &v);
                temps.push(Temp { v, vt: VT_VARIANT, whole: true });
            }
            Kind::Val(vt) => match unsafe { coerce(&given, *vt) } {
                Ok(v) => {
                    let v = Box::new(v);
                    push_value(&mut args, *vt, &v);
                    temps.push(Temp { v, vt: *vt, whole: true });
                }
                Err(r) => return fail(r, src),
            },
            Kind::Iface(iid, _) => match unsafe { iface_from(&given, iid) } {
                Ok(o) => {
                    args.push(o);
                    temps.push(Temp { v: Box::new(Variant { vt: VT_UNKNOWN, r: [0; 3], x: [0; variant::X], val: o as u64 }), vt: VT_UNKNOWN, whole: true });
                }
                Err(r) => return fail(r, src),
            },
            Kind::Array(e) => match unsafe { coerce(&given, VT_ARRAY | e) } {
                Ok(v) => {
                    args.push(v.val as usize);
                    temps.push(Temp { v: Box::new(v), vt: VT_ARRAY | e, whole: true });
                }
                Err(r) => return fail(r, src),
            },
            Kind::Ptr(inner) => {
                let Some(vt) = inner.vt() else { return fail(DISP_E_BADVARTYPE, src) };
                // A by-reference argument of the same type: its own
                // storage.
                if given.vt == VT_BYREF | vt {
                    args.push(given.val as usize);
                    continue;
                }
                if **inner == Kind::Variant && given.vt == VT_BYREF | VT_VARIANT {
                    args.push(given.val as usize);
                    continue;
                }
                let v = if missing || p.flags & (PARAMFLAG_FIN | PARAMFLAG_FOUT) == PARAMFLAG_FOUT {
                    Variant { vt, r: [0; 3], x: [0; variant::X], val: 0 }
                } else if **inner == Kind::Variant {
                    unsafe { deref(&given) }
                } else if let Kind::Iface(iid, _) = &**inner {
                    match unsafe { iface_from(&given, iid) } {
                        Ok(o) => Variant { vt, r: [0; 3], x: [0; variant::X], val: o as u64 },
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
                args.push(if whole { &*tmp.v as *const Variant as usize } else { &tmp.v.val as *const u64 as usize });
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
        let vt = unsafe { *(inst as *const usize) };
        let at = unsafe { *((vt + f.ovft as usize) as *const usize) };
        let u = |s: &[u16]| alloc::string::String::from_utf16_lossy(s);
        crate::trace(format_args!("Invoke {}.{} ({memid:#x}, kind {inv}) of {inst:#x}: vtable {vt:#x}+{:#x} = {at:#x}", u(&owner.info().name), u(&f.name), f.ovft));
    }
    let mut direct = Variant { vt: VT_EMPTY, r: [0; 3], x: [0; variant::X], val: 0 };
    let r = unsafe { call_into(inst, f.ovft as usize, if hresult { VT_I4 } else { ret_vt }, args, &mut direct) };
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
pub unsafe extern "stdcall" fn DispGetIDsOfNames(ti: usize, names: usize, n: u32, ids: usize) -> u32 {
    if ti == 0 {
        return E_INVALIDARG;
    }
    unsafe { call_method(ti, 10, &[names, n as usize, ids]) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DispInvoke(this: usize, ti: usize, memid: i32, flags: u32, params: usize, res: usize, exc: usize, argerr: usize) -> u32 {
    if ti == 0 {
        return E_INVALIDARG;
    }
    unsafe { call_method(ti, 11, &[this, memid as usize, (flags & 0xffff) as usize, params, res, exc, argerr]) }
}

/// DISPPARAMS.
#[repr(C)]
pub struct DispParams {
    pub args: usize,
    pub named: usize,
    pub count: u32,
    pub named_count: u32,
}

/// DISPPARAMS: the arguments, the named ones' DISPIDs, how many of each.
pub unsafe fn dispparams(p: usize) -> (usize, usize, usize, usize) {
    let (w, n) = (p as *const usize, (p + 2 * crate::PTR) as *const u32);
    unsafe { (w.read(), w.add(1).read(), n.read() as usize, n.add(1).read() as usize) }
}

/// DispGetParam: the argument at `pos` (counted from the first, as the
/// method declares them) changed to `vt`.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DispGetParam(params: usize, pos: u32, vt: u32, out: *mut Variant, argerr: *mut u32) -> u32 {
    if params == 0 || out.is_null() {
        return E_INVALIDARG;
    }
    let (args, named, n, nn) = unsafe { dispparams(params) };
    let (n, nn) = (n as u32, nn as u32);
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
    vtbl: *const usize,
    refs: u32,
    outer: usize,
    this: usize,
    ti: usize,
}

unsafe extern "stdcall" fn sd_query(this: *mut StdDisp, iid: *const Guid, out: *mut usize) -> u32 {
    if out.is_null() || iid.is_null() {
        return E_POINTER;
    }
    let g = unsafe { &*iid };
    if *g == IID_IUNKNOWN || *g == IID_IDISPATCH {
        unsafe {
            (*this).refs += 1;
            *out = this as usize;
        }
        return S_OK;
    }
    let outer = unsafe { (*this).outer };
    if outer != 0 {
        return unsafe { call_method(outer, 0, &[iid as usize, out as usize]) };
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

unsafe extern "stdcall" fn sd_typeinfo(this: *mut StdDisp, i: u32, _lcid: u32, out: *mut usize) -> u32 {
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

unsafe extern "stdcall" fn sd_ids(this: *mut StdDisp, _iid: usize, names: usize, n: u32, _lcid: u32, ids: usize) -> u32 {
    unsafe { DispGetIDsOfNames((*this).ti, names, n, ids) }
}

unsafe extern "stdcall" fn sd_invoke(this: *mut StdDisp, memid: i32, _iid: usize, _lcid: u32, flags: u32, params: usize, res: usize, exc: usize, argerr: usize) -> u32 {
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
pub unsafe extern "stdcall" fn CreateStdDispatch(outer: usize, this: usize, ti: usize, out: *mut usize) -> u32 {
    if out.is_null() || this == 0 || ti == 0 {
        return E_INVALIDARG;
    }
    unsafe { crate::add_ref(ti) };
    let o = Box::into_raw(Box::new(StdDisp { vtbl: STDDISP_VTBL.ptr(), refs: 1, outer, this, ti }));
    unsafe { *out = o as usize };
    S_OK
}

/// CreateDispTypeInfo (INTERFACEDATA): not supported.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateDispTypeInfo(_data: usize, _lcid: u32, out: *mut usize) -> u32 {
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
