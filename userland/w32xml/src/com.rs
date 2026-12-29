//! COM plumbing: the objects' common header, IUnknown, GUIDs, BSTRs and
//! VARIANTs (W32OLE's), and the thunks a vtable's entries are.
//!
//! Windows programs call with the stack 4-byte aligned and Rust code for
//! i686 wants 16 (its SSE spills fault otherwise), so each method is
//! reached through a thunk (`thunks!`) that realigns the stack, copies the
//! arguments and calls the Rust function (cdecl), then returns popping
//! them as stdcall does.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use crate::dom::Doc;

pub type Fp = unsafe extern "C" fn();

#[repr(C)]
pub struct Vtbl<const N: usize>(pub [Fp; N]);
unsafe impl<const N: usize> Sync for Vtbl<N> {}

/// `thunks! { thunk_name => rust_fn, argument_bytes; ... }`: each thunk
/// realigns the stack, copies `argument_bytes` of arguments (`this`
/// included), calls `rust_fn` (an `extern "C" fn`) and returns as stdcall.
#[cfg(target_arch = "x86")]
#[macro_export]
macro_rules! com_thunks {
    ($($t:ident => $f:path, $n:expr;)*) => {
        $(
            core::arch::global_asm!(
                concat!(".globl ", stringify!($t)),
                concat!(stringify!($t), ":"),
                "push ebp",
                "mov ebp, esp",
                "push esi",
                "push edi",
                "sub esp, {n}",
                "and esp, -16",
                "lea esi, [ebp+8]",
                "mov edi, esp",
                "mov ecx, {w}",
                "cld",
                "rep movsd",
                "call {f}",
                "lea esp, [ebp-8]",
                "pop edi",
                "pop esi",
                "pop ebp",
                "ret {n}",
                f = sym $f,
                n = const $n,
                w = const ($n / 4),
            );
        )*
        unsafe extern "C" {
            $( pub fn $t(); )*
        }
    };
}

/// In Win64 a function can be called as it is; the thunk is its other name.
/// (`$n` counts the 32-bit stack's bytes.)
#[cfg(target_arch = "x86_64")]
#[macro_export]
macro_rules! com_thunks {
    ($($t:ident => $f:path, $n:expr;)*) => {
        $(
            core::arch::global_asm!(
                concat!(".globl ", stringify!($t)),
                concat!(stringify!($t), ":"),
                "jmp {f}",
                f = sym $f,
            );
        )*
        unsafe extern "C" {
            $( pub fn $t(); )*
        }
    };
}

pub const S_OK: u32 = 0;
pub const S_FALSE: u32 = 1;
pub const E_NOTIMPL: u32 = 0x8000_4001;
pub const E_NOINTERFACE: u32 = 0x8000_4002;
pub const E_POINTER: u32 = 0x8000_4003;
pub const E_FAIL: u32 = 0x8000_4005;
pub const E_INVALIDARG: u32 = 0x8007_0057;
pub const E_OUTOFMEMORY: u32 = 0x8007_000E;
pub const DISP_E_UNKNOWNNAME: u32 = 0x8002_0006;
pub const DISP_E_MEMBERNOTFOUND: u32 = 0x8002_0003;
pub const DISP_E_BADPARAMCOUNT: u32 = 0x8002_000E;
pub const DISP_E_TYPEMISMATCH: u32 = 0x8002_0005;
pub const DISP_E_EXCEPTION: u32 = 0x8002_0009;

// ---- GUIDs ----

pub type Guid = [u8; 16];

pub const fn guid(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> Guid {
    let a = d1.to_le_bytes();
    let b = d2.to_le_bytes();
    let c = d3.to_le_bytes();
    [a[0], a[1], a[2], a[3], b[0], b[1], c[0], c[1], d4[0], d4[1], d4[2], d4[3], d4[4], d4[5], d4[6], d4[7]]
}

const MS: [u8; 8] = [0xB2, 0x0E, 0x00, 0xC0, 0x4F, 0x98, 0x3E, 0x60];
pub const fn dom_iid(d1: u32) -> Guid {
    guid(d1, 0x7B36, 0x11D2, MS)
}

pub const IID_IUNKNOWN: Guid = guid(0, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
pub const IID_IDISPATCH: Guid = guid(0x0002_0400, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
pub const IID_ICLASSFACTORY: Guid = guid(1, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
pub const IID_ISTREAM: Guid = guid(0xC, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);
pub const IID_ISEQSTREAM: Guid = guid(0x0C73_3A30, 0x2A1C, 0x11CE, [0xAD, 0xE5, 0x00, 0xAA, 0x00, 0x44, 0x77, 0x3D]);
pub const IID_NODE: Guid = dom_iid(0x2933_BF80);
pub const IID_DOCUMENT: Guid = dom_iid(0x2933_BF81);
pub const IID_NODELIST: Guid = dom_iid(0x2933_BF82);
pub const IID_NAMEDNODEMAP: Guid = dom_iid(0x2933_BF83);
pub const IID_CHARDATA: Guid = dom_iid(0x2933_BF84);
pub const IID_ATTRIBUTE: Guid = dom_iid(0x2933_BF85);
pub const IID_ELEMENT: Guid = dom_iid(0x2933_BF86);
pub const IID_TEXT: Guid = dom_iid(0x2933_BF87);
pub const IID_COMMENT: Guid = dom_iid(0x2933_BF88);
pub const IID_PI: Guid = dom_iid(0x2933_BF89);
pub const IID_CDATA: Guid = dom_iid(0x2933_BF8A);
pub const IID_DOCTYPE: Guid = dom_iid(0x2933_BF8B);
pub const IID_NOTATION: Guid = dom_iid(0x2933_BF8C);
pub const IID_ENTITY: Guid = dom_iid(0x2933_BF8D);
pub const IID_ENTITYREF: Guid = dom_iid(0x2933_BF8E);
pub const IID_IMPLEMENTATION: Guid = dom_iid(0x2933_BF8F);
pub const IID_DOCUMENT2: Guid = dom_iid(0x2933_BF95);
pub const IID_DOCUMENT3: Guid = dom_iid(0x2933_BF96);
pub const IID_FRAGMENT: Guid = guid(0x3EFA_A413, 0x272F, 0x11D2, [0x83, 0x6F, 0x00, 0x00, 0xF8, 0x7A, 0x77, 0x82]);
pub const IID_PARSEERROR: Guid = guid(0x3EFA_A426, 0x272F, 0x11D2, [0x83, 0x6F, 0x00, 0x00, 0xF8, 0x7A, 0x77, 0x82]);
pub const IID_SELECTION: Guid = guid(0xAA63_4FC7, 0x5888, 0x44A7, [0xA2, 0x57, 0x3A, 0x47, 0x15, 0x0D, 0x3A, 0x0E]);
pub const IID_XMLHTTP: Guid = guid(0xED8C_108D, 0x4349, 0x11D2, [0x91, 0xA4, 0x00, 0xC0, 0x4F, 0x79, 0x69, 0xE8]);
pub const IID_SUPPORTERRORINFO: Guid = guid(0xDF0B_3D60, 0x548F, 0x101B, [0x8E, 0x65, 0x08, 0x00, 0x2B, 0x2B, 0xD1, 0x19]);
pub const IID_ERRORINFO: Guid = guid(0x1CF2_B120, 0x547D, 0x101B, [0x8E, 0x65, 0x08, 0x00, 0x2B, 0x2B, 0xD1, 0x19]);
pub const IID_ENUMVARIANT: Guid = guid(0x0002_0404, 0, 0, [0xC0, 0, 0, 0, 0, 0, 0, 0x46]);

pub fn guid_eq(p: *const Guid, g: &Guid) -> bool {
    !p.is_null() && unsafe { *p } == *g
}

// ---- Imports ----

unsafe extern "stdcall" {
    #[link_name = "W32OLE.SysAllocStringLen"]
    fn SysAllocStringLen(s: *const u16, n: u32) -> usize;
    #[link_name = "W32OLE.SysFreeString"]
    pub fn SysFreeString(b: usize);
    #[link_name = "W32OLE.VariantClear"]
    pub fn VariantClear(v: *mut Variant) -> u32;
    #[link_name = "W32OLE.VariantChangeType"]
    fn VariantChangeType(dst: *mut Variant, src: *const Variant, flags: u16, vt: u16) -> u32;
    #[link_name = "W32OLE.VariantCopy"]
    pub fn VariantCopy(dst: *mut Variant, src: *const Variant) -> u32;
    #[link_name = "W32OLE.SafeArrayCreateVector"]
    pub fn SafeArrayCreateVector(vt: u16, lbound: i32, n: u32) -> usize;
    #[link_name = "W32OLE.CreateErrorInfo"]
    fn CreateErrorInfo(out: *mut usize) -> u32;
    #[link_name = "W32OLE.SetErrorInfo"]
    fn SetErrorInfo(res: u32, info: usize) -> u32;
    #[link_name = "W32OLE.GetErrorInfo"]
    fn GetErrorInfo(res: u32, out: *mut usize) -> u32;
    #[link_name = "W32KERN.OutputDebugStringA"]
    fn OutputDebugStringA(s: *const u8);
}

pub fn log(s: &str) {
    let mut v: Vec<u8> = s.bytes().collect();
    v.extend_from_slice(b"\r\n\0");
    unsafe { OutputDebugStringA(v.as_ptr()) };
}

// ---- BSTRs ----

pub fn bstr(s: &str) -> usize {
    let w: Vec<u16> = s.encode_utf16().collect();
    unsafe { SysAllocStringLen(w.as_ptr(), w.len() as u32) }
}

pub fn wide(p: usize) -> Vec<u16> {
    if p == 0 {
        return Vec::new();
    }
    // Up to the NUL, not by the length before it: programs pass plain
    // wide strings (L"...") too, which MSXML takes. XML has no U+0000.
    let mut n = 0;
    while unsafe { *(p as *const u16).add(n) } != 0 {
        n += 1;
    }
    unsafe { core::slice::from_raw_parts(p as *const u16, n) }.to_vec()
}

pub fn from_bstr(p: usize) -> String {
    char::decode_utf16(wide(p)).map(|r| r.unwrap_or('\u{fffd}')).collect()
}

pub fn from_wide(w: &[u16]) -> String {
    char::decode_utf16(w.iter().copied()).map(|r| r.unwrap_or('\u{fffd}')).collect()
}

/// Writes a BSTR result.
pub fn put_bstr(out: *mut usize, s: &str) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = bstr(s) };
    S_OK
}

pub fn put_bool(out: *mut i16, b: bool) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = if b { -1 } else { 0 } };
    S_OK
}

pub fn put_i32(out: *mut i32, v: i32) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = v };
    S_OK
}

/// Writes an interface result: S_FALSE and NULL for none.
pub fn put_obj(out: *mut usize, p: usize) -> u32 {
    if out.is_null() {
        if p != 0 {
            release(p);
        }
        return E_POINTER;
    }
    unsafe { *out = p };
    if p == 0 { S_FALSE } else { S_OK }
}

// ---- VARIANTs ----

pub const VT_EMPTY: u16 = 0;
pub const VT_NULL: u16 = 1;
pub const VT_I4: u16 = 3;
pub const VT_BSTR: u16 = 8;
pub const VT_DISPATCH: u16 = 9;
pub const VT_BOOL: u16 = 11;
pub const VT_VARIANT: u16 = 12;
pub const VT_UNKNOWN: u16 = 13;
pub const VT_UI1: u16 = 17;
pub const VT_ARRAY: u16 = 0x2000;
pub const VT_BYREF: u16 = 0x4000;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Variant {
    pub vt: u16,
    pub r1: u16,
    pub r2: u16,
    pub r3: u16,
    /// The value; `hi` is the upper half of an 8-byte one of the 32-bit
    /// VARIANT (Win64: `val64`).
    pub lo: usize,
    pub hi: usize,
}

impl Variant {
    pub fn null() -> Variant {
        Variant { vt: VT_NULL, ..Default::default() }
    }
    pub fn str(s: &str) -> Variant {
        Variant { vt: VT_BSTR, lo: bstr(s), ..Default::default() }
    }
    /// An 8-byte value.
    pub fn long(vt: u16, v: u64) -> Variant {
        Variant { vt, lo: v as usize, hi: if crate::PTR == 4 { (v >> 32) as usize } else { 0 }, ..Default::default() }
    }
    pub fn val64(&self) -> u64 {
        self.lo as u64 | if crate::PTR == 4 { (self.hi as u64) << 32 } else { 0 }
    }
    /// Through VT_BYREF and VT_VARIANT|VT_BYREF.
    pub fn deref(&self) -> Variant {
        let mut v = *self;
        for _ in 0..4 {
            if v.vt == VT_VARIANT | VT_BYREF {
                if v.lo == 0 {
                    return Variant::default();
                }
                v = unsafe { *(v.lo as *const Variant) };
            } else if v.vt & VT_BYREF != 0 {
                if v.lo == 0 {
                    return Variant::default();
                }
                let base = v.vt & !VT_BYREF;
                v = if matches!(base, 5 | 6 | 7 | 20 | 21) {
                    Variant::long(base, unsafe { (v.lo as *const u64).read_unaligned() })
                } else if base & VT_ARRAY != 0 || matches!(base, VT_BSTR | VT_DISPATCH | VT_UNKNOWN) {
                    Variant { vt: base, lo: unsafe { *(v.lo as *const usize) }, ..Default::default() }
                } else {
                    Variant { vt: base, lo: unsafe { *(v.lo as *const u32) } as usize, ..Default::default() }
                };
            } else {
                break;
            }
        }
        v
    }
    pub fn is_null_or_empty(&self) -> bool {
        let v = self.deref();
        v.vt == VT_EMPTY || v.vt == VT_NULL || v.vt == 10
    }
    /// The interface it holds, if it is one.
    pub fn unk(&self) -> usize {
        let v = self.deref();
        if v.vt == VT_DISPATCH || v.vt == VT_UNKNOWN { v.lo } else { 0 }
    }
    pub fn to_string(&self) -> Option<String> {
        let v = self.deref();
        match v.vt {
            VT_BSTR => Some(from_bstr(v.lo)),
            VT_EMPTY | VT_NULL => Some(String::new()),
            _ => {
                let mut t = Variant::default();
                if unsafe { VariantChangeType(&mut t, &v, 0, VT_BSTR) } != 0 {
                    return None;
                }
                let s = from_bstr(t.lo);
                unsafe { VariantClear(&mut t) };
                Some(s)
            }
        }
    }
    pub fn to_i32(&self) -> Option<i32> {
        let v = self.deref();
        match v.vt {
            VT_I4 | 22 | 19 | 23 => Some(v.lo as i32),
            2 => Some(v.lo as u16 as i16 as i32),
            VT_UI1 => Some(v.lo as u8 as i32),
            _ => {
                let mut t = Variant::default();
                if unsafe { VariantChangeType(&mut t, &v, 0, VT_I4) } != 0 {
                    return None;
                }
                Some(t.lo as i32)
            }
        }
    }
    pub fn to_bool(&self) -> Option<bool> {
        let v = self.deref();
        if v.vt == VT_BOOL {
            return Some(v.lo as u16 != 0);
        }
        let mut t = Variant::default();
        if unsafe { VariantChangeType(&mut t, &v, 0, VT_BOOL) } != 0 {
            return None;
        }
        Some(t.lo as u16 != 0)
    }
}

pub fn put_var(out: *mut Variant, v: Variant) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = v };
    if v.vt == VT_NULL { S_FALSE } else { S_OK }
}

// ---- SAFEARRAYs of bytes: cDims, fFeatures, cbElements, cLocks, pvData,
// the bounds (cElements first) ----

pub unsafe fn array_data(sa: usize) -> *mut u8 {
    unsafe { *((sa + crate::at(12, 16)) as *const *mut u8) }
}

pub unsafe fn array_bytes<'a>(sa: usize) -> &'a [u8] {
    unsafe { core::slice::from_raw_parts(array_data(sa), *((sa + crate::at(16, 24)) as *const u32) as usize) }
}

// ---- Calling other objects ----

/// Calls a method: function `f` with these arguments (the object first).
#[cfg(target_arch = "x86_64")]
pub unsafe fn call_words(f: usize, args: &[usize]) -> u32 {
    // The caller takes the arguments off the stack: more of them than the
    // function has do no harm.
    let a: [usize; 8] = core::array::from_fn(|i| args.get(i).copied().unwrap_or(0));
    debug_assert!(args.len() <= 8);
    let f: unsafe extern "stdcall" fn(usize, usize, usize, usize, usize, usize, usize, usize) -> u32 = unsafe { core::mem::transmute(f) };
    unsafe { f(a[0], a[1], a[2], a[3], a[4], a[5], a[6], a[7]) }
}

pub unsafe fn vfn(obj: usize, slot: usize) -> usize {
    unsafe { *((*(obj as *const *const usize)).add(slot)) }
}

pub fn query(obj: usize, iid: &Guid) -> usize {
    if obj == 0 {
        return 0;
    }
    let mut out = 0usize;
    let f: unsafe extern "stdcall" fn(usize, *const Guid, *mut usize) -> u32 = unsafe { core::mem::transmute(vfn(obj, 0)) };
    if unsafe { f(obj, iid, &mut out) } != 0 { 0 } else { out }
}

pub fn add_ref(obj: usize) {
    if obj != 0 {
        let f: unsafe extern "stdcall" fn(usize) -> u32 = unsafe { core::mem::transmute(vfn(obj, 1)) };
        unsafe { f(obj) };
    }
}

pub fn release(obj: usize) {
    if obj != 0 {
        let f: unsafe extern "stdcall" fn(usize) -> u32 = unsafe { core::mem::transmute(vfn(obj, 2)) };
        unsafe { f(obj) };
    }
}

// ---- Error info ----

/// Fails with `hr`: `msg` (MSXML's wording) is the thread's error info,
/// which Delphi's safecall wrappers and IDispatch's EXCEPINFO report.
pub fn err(hr: u32, msg: &str) -> u32 {
    log(&alloc::format!("w32xml: {msg}"));
    unsafe {
        let mut cei = 0usize;
        if CreateErrorInfo(&mut cei) != S_OK || cei == 0 {
            return hr;
        }
        let set: unsafe extern "stdcall" fn(usize, usize) -> u32 = core::mem::transmute(vfn(cei, 4));
        let src = bstr("msxml3.dll");
        set(cei, src);
        SysFreeString(src);
        let set: unsafe extern "stdcall" fn(usize, usize) -> u32 = core::mem::transmute(vfn(cei, 5));
        let mut text = String::from(msg);
        text.push_str("\r\n");
        let desc = bstr(&text);
        set(cei, desc);
        SysFreeString(desc);
        let ei = query(cei, &IID_ERRORINFO);
        SetErrorInfo(0, ei);
        release(ei);
        release(cei);
    }
    hr
}

/// Drops the thread's error info (a call starts without one).
pub fn clear_err() {
    unsafe { SetErrorInfo(0, 0) };
}

/// Takes the thread's error info: (source, description).
pub fn take_err() -> Option<(String, String)> {
    let mut ei = 0usize;
    if unsafe { GetErrorInfo(0, &mut ei) } != S_OK || ei == 0 {
        return None;
    }
    let get = |slot: usize| -> String {
        let mut b = 0usize;
        let f: unsafe extern "stdcall" fn(usize, *mut usize) -> u32 = unsafe { core::mem::transmute(vfn(ei, slot)) };
        unsafe { f(ei, &mut b) };
        let s = from_bstr(b);
        unsafe { SysFreeString(b) };
        s
    };
    let r = (get(4), get(5));
    release(ei);
    Some(r)
}

/// ISupportErrorInfo: a tear-off (every error comes with its info).
#[repr(C)]
struct Sei {
    vtbl: *const Fp,
    refs: u32,
    outer: usize,
}

unsafe extern "C" fn sei_qi(this: *mut Sei, iid: *const Guid, out: *mut usize) -> u32 {
    if !iid.is_null() && !out.is_null() && unsafe { *iid } == IID_SUPPORTERRORINFO {
        unsafe {
            (*this).refs += 1;
            *out = this as usize;
        }
        return S_OK;
    }
    let outer = unsafe { (*this).outer };
    let f: unsafe extern "stdcall" fn(usize, *const Guid, *mut usize) -> u32 = unsafe { core::mem::transmute(vfn(outer, 0)) };
    unsafe { f(outer, iid, out) }
}

unsafe extern "C" fn sei_addref(this: *mut Sei) -> u32 {
    unsafe {
        (*this).refs += 1;
        (*this).refs
    }
}

unsafe extern "C" fn sei_release(this: *mut Sei) -> u32 {
    unsafe {
        (*this).refs -= 1;
        let r = (*this).refs;
        if r == 0 {
            let b = Box::from_raw(this);
            release(b.outer);
        }
        r
    }
}

unsafe extern "C" fn sei_supports(_this: *mut Sei, _iid: *const Guid) -> u32 {
    S_OK
}

com_thunks! {
    __sei_qi => sei_qi, 12;
    __sei_addref => sei_addref, 4;
    __sei_release => sei_release, 4;
    __sei_supports => sei_supports, 8;
}

static SEI_VTBL: Vtbl<4> = Vtbl([__sei_qi, __sei_addref, __sei_release, __sei_supports]);

fn new_sei(outer: usize) -> usize {
    add_ref(outer);
    Box::into_raw(Box::new(Sei { vtbl: SEI_VTBL.0.as_ptr(), refs: 1, outer })) as usize
}

// ---- Our objects ----

pub const T_NODE: u32 = 1;
pub const T_LIST: u32 = 2;
pub const T_MAP: u32 = 3;
pub const T_ERR: u32 = 4;
pub const T_IMPL: u32 = 5;
pub const T_FACTORY: u32 = 6;
pub const T_HTTP: u32 = 7;
pub const T_ENUM: u32 = 8;
pub const T_SCOLL: u32 = 9;
pub const T_SAX: u32 = 10;
pub const T_SAX_LOC: u32 = 11;
pub const T_SAX_ATTRS: u32 = 12;

/// Every object of ours starts so.
#[repr(C)]
pub struct Hdr {
    pub vtbl: *const Fp,
    pub refs: u32,
    pub tag: u32,
}

pub fn is_ours(p: usize) -> bool {
    p != 0 && crate::node::is_node_vtbl(unsafe { (*(p as *const Hdr)).vtbl })
}

/// A node's object: one per node (Node::com), holding its document.
#[repr(C)]
pub struct NodeObj {
    pub h: Hdr,
    pub doc: *mut Doc,
    pub idx: usize,
}

pub fn new_doc() -> *mut Doc {
    Box::into_raw(Box::new(Doc::new()))
}

pub fn doc_hold(d: *mut Doc) {
    unsafe { (*d).refs += 1 };
}

pub fn doc_release(d: *mut Doc) {
    unsafe {
        (*d).refs -= 1;
        if (*d).refs == 0 {
            let cb = core::mem::replace(&mut (*d).onready, 0);
            let sc = core::mem::replace(&mut (*d).schemas, 0);
            drop(Box::from_raw(d));
            release(cb);
            release(sc);
        }
    }
}

/// The node's object, referenced once more (made when it has none).
pub fn node_obj(d: *mut Doc, idx: usize) -> usize {
    if idx == crate::dom::NONE {
        return 0;
    }
    let doc = unsafe { &mut *d };
    let c = doc.nodes[idx].com;
    if c != 0 {
        unsafe { (*(c as *mut Hdr)).refs += 1 };
        return c;
    }
    let vtbl = crate::node::vtbl_for(doc.nodes[idx].kind);
    let o = Box::into_raw(Box::new(NodeObj { h: Hdr { vtbl, refs: 1, tag: T_NODE }, doc: d, idx })) as usize;
    doc.nodes[idx].com = o;
    doc_hold(d);
    o
}

/// The (doc, node) of one of our node objects.
pub fn node_of(p: usize) -> Option<(*mut Doc, usize)> {
    if !is_ours(p) {
        return None;
    }
    let o = unsafe { &*(p as *const NodeObj) };
    Some((o.doc, o.idx))
}

// IUnknown for every object of ours.

pub(crate) unsafe extern "C" fn unk_qi(this: *mut Hdr, iid: *const Guid, out: *mut usize) -> u32 {
    if out.is_null() {
        return E_POINTER;
    }
    unsafe { *out = 0 };
    if iid.is_null() {
        return E_INVALIDARG;
    }
    let g = unsafe { *iid };
    let h = unsafe { &*this };
    if g == IID_SUPPORTERRORINFO && h.tag != T_FACTORY && h.tag != T_ENUM {
        unsafe { *out = new_sei(this as usize) };
        return S_OK;
    }
    let ok = g == IID_IUNKNOWN
        || match h.tag {
            T_NODE => {
                let o = unsafe { &*(this as *const NodeObj) };
                let kind = unsafe { (&*o.doc).nodes[o.idx].kind };
                g == IID_IDISPATCH || g == IID_NODE || crate::node::kind_iids(kind).contains(&g)
            }
            T_LIST => g == IID_IDISPATCH || g == IID_NODELIST || g == IID_SELECTION,
            T_MAP => g == IID_IDISPATCH || g == IID_NAMEDNODEMAP,
            T_ERR => g == IID_IDISPATCH || g == IID_PARSEERROR,
            T_IMPL => g == IID_IDISPATCH || g == IID_IMPLEMENTATION,
            T_FACTORY => g == IID_ICLASSFACTORY,
            T_HTTP => g == IID_IDISPATCH || g == IID_XMLHTTP,
            T_ENUM => g == IID_ENUMVARIANT,
            T_SCOLL => g == IID_IDISPATCH || g == crate::scoll::IID_SCHEMACOLL,
            T_SAX => g == crate::sax::IID_SAXXMLREADER,
            T_SAX_LOC => g == crate::sax::IID_SAXLOCATOR,
            T_SAX_ATTRS => g == crate::sax::IID_SAXATTRIBUTES,
            _ => false,
        };
    if !ok {
        return E_NOINTERFACE;
    }
    unsafe {
        // The class factories are static (read-only).
        if h.tag != T_FACTORY {
            (*this).refs += 1;
        }
        *out = this as usize;
    }
    S_OK
}

pub(crate) unsafe extern "C" fn unk_addref(this: *mut Hdr) -> u32 {
    if unsafe { (*this).tag } == T_FACTORY {
        return 2;
    }
    unsafe {
        (*this).refs += 1;
        (*this).refs
    }
}

pub(crate) unsafe extern "C" fn unk_release(this: *mut Hdr) -> u32 {
    let h = unsafe { &mut *this };
    if h.tag == T_FACTORY {
        return 1;
    }
    h.refs -= 1;
    if h.refs != 0 {
        return h.refs;
    }
    unsafe {
        match h.tag {
            T_NODE => {
                let o = Box::from_raw(this as *mut NodeObj);
                (&mut *o.doc).nodes[o.idx].com = 0;
                doc_release(o.doc);
            }
            T_LIST => crate::lists::free_list(this as *mut crate::lists::ListObj),
            T_MAP => crate::lists::free_map(this as *mut crate::lists::MapObj),
            T_ERR => drop(Box::from_raw(this as *mut crate::lists::ErrObj)),
            T_IMPL => drop(Box::from_raw(this as *mut Hdr)),
            T_HTTP => crate::http::free(this),
            T_ENUM => crate::lists::free_enum(this),
            T_SCOLL => crate::scoll::free(this),
            T_SAX | T_SAX_LOC | T_SAX_ATTRS => crate::sax::free(this),
            _ => {}
        }
    }
    0
}

// IDispatch's first two for everything: no type information.

pub(crate) unsafe extern "C" fn disp_count(_this: usize, n: *mut u32) -> u32 {
    if !n.is_null() {
        unsafe { *n = 0 };
    }
    S_OK
}

pub(crate) unsafe extern "C" fn disp_typeinfo(_this: usize, _i: u32, _lcid: u32, out: *mut usize) -> u32 {
    if !out.is_null() {
        unsafe { *out = 0 };
    }
    E_NOTIMPL
}

pub(crate) unsafe extern "C" fn not_impl(_this: usize) -> u32 {
    E_NOTIMPL
}

com_thunks! {
    __x_qi => unk_qi, 12;
    __x_addref => unk_addref, 4;
    __x_release => unk_release, 4;
    __x_disp_count => disp_count, 8;
    __x_disp_typeinfo => disp_typeinfo, 16;
    __x_disp_ids => crate::disp::get_ids, 24;
    __x_disp_invoke => crate::disp::invoke, 36;
    __x_ni4 => not_impl, 4;
    __x_ni8 => not_impl, 8;
    __x_ni12 => not_impl, 12;
    __x_ni16 => not_impl, 16;
    __x_ni20 => not_impl, 20;
    __x_ni24 => not_impl, 24;
}
