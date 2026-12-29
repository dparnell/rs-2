//! IDispatch for every object: late binding (Delphi's OleVariant, VB,
//! scripts). GetIDsOfNames and Invoke go by disptab.rs's tables (MSXML's
//! own DISPIDs): Invoke turns the DISPPARAMS into the vtable method's
//! arguments, calls it through the object's vtable and makes its result a
//! VARIANT.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use crate::com::*;
use crate::disptab::*;
use crate::dom::*;
use crate::PTR;

const DISPATCH_METHOD: u32 = 1;
const DISPATCH_PROPERTYGET: u32 = 2;
const DISPATCH_PROPERTYPUT: u32 = 4;
const DISPATCH_PROPERTYPUTREF: u32 = 8;
const DISP_E_PARAMNOTFOUND: u32 = 0x8002_0004;

/// IXMLDOMDocument2's own.
static DOC2: &[E] = &[
    E("namespaces", 201, b'G', 76, b"", b"N"),
    E("schemas", 202, b'G', 77, b"", b"V"),
    E("schemas", 202, b'P', 78, b"V", b""),
    E("validate", 203, b'M', 79, b"", b"N"),
    E("setProperty", 204, b'M', 80, b"BV", b""),
    E("getProperty", 205, b'M', 81, b"B", b"V"),
];

/// IXMLDOMSchemaCollection.
static SCHEMA_COLLECTION: &[E] = &[
    E("add", 2, b'M', 7, b"BV", b""),
    E("get", 3, b'M', 8, b"B", b"N"),
    E("remove", 4, b'M', 9, b"B", b""),
    E("length", 5, b'G', 10, b"", b"I"),
    E("namespaceURI", 0, b'G', 11, b"I", b"B"),
    E("addCollection", 6, b'M', 12, b"N", b""),
    E("_newEnum", -4, b'G', 13, b"", b"N"),
];

fn tables(this: usize) -> [&'static [E]; 2] {
    let h = unsafe { &*(this as *const Hdr) };
    match h.tag {
        T_NODE => {
            let o = unsafe { &*(this as *const NodeObj) };
            let kind = unsafe { (&*o.doc).nodes[o.idx].kind };
            match kind {
                DOCUMENT => [DOM_DOCUMENT, DOC2],
                ELEMENT => [DOM_ELEMENT, &[]],
                ATTRIBUTE => [DOM_ATTRIBUTE, &[]],
                TEXT | CDATA => [DOM_TEXT, &[]],
                COMMENT => [DOM_CHARACTER_DATA, &[]],
                PI => [DOM_PROCESSING_INSTRUCTION, &[]],
                DOCTYPE => [DOM_DOCUMENT_TYPE, &[]],
                NOTATION => [DOM_NOTATION, &[]],
                ENTITY => [DOM_ENTITY, &[]],
                _ => [DOM_NODE, &[]],
            }
        }
        T_LIST => [DOM_NODE_LIST, &[]],
        T_MAP => [DOM_NAMED_NODE_MAP, &[]],
        T_ERR => [DOM_PARSE_ERROR, &[]],
        T_IMPL => [DOM_IMPLEMENTATION, &[]],
        T_HTTP => [HTTP_REQUEST, &[]],
        T_SCOLL => [SCHEMA_COLLECTION, &[]],
        _ => [&[], &[]],
    }
}

pub(crate) unsafe extern "C" fn get_ids(this: usize, _iid: usize, names: *const usize, n: u32, _lcid: u32, ids: *mut i32) -> u32 {
    if names.is_null() || ids.is_null() {
        return E_POINTER;
    }
    let t = tables(this);
    let mut r = S_OK;
    for k in 0..n as usize {
        let name = from_bstr(unsafe { *names.add(k) });
        let id = if k == 0 { t.iter().flat_map(|x| x.iter()).find(|e| e.0.eq_ignore_ascii_case(&name)).map(|e| e.1) } else { None };
        unsafe { *ids.add(k) = id.unwrap_or(-1) };
        if id.is_none() {
            r = DISP_E_UNKNOWNNAME;
        }
    }
    r
}

#[cfg(target_arch = "x86")]
core::arch::global_asm!(
    ".globl rs2x_call_std",
    "rs2x_call_std:",
    "push ebp",
    "mov ebp, esp",
    "push esi",
    "mov ecx, [ebp+16]",
    "mov esi, [ebp+12]",
    "lea eax, [esi+ecx*4]",
    "2:",
    "test ecx, ecx",
    "jz 3f",
    "sub eax, 4",
    "push dword ptr [eax]",
    "dec ecx",
    "jmp 2b",
    "3:",
    "call dword ptr [ebp+8]",
    "lea esp, [ebp-4]",
    "pop esi",
    "pop ebp",
    "ret",
);

#[cfg(target_arch = "x86")]
unsafe extern "C" {
    /// Calls a stdcall function with these dword arguments.
    fn rs2x_call_std(f: usize, args: *const usize, n: u32) -> u32;
}

#[cfg(target_arch = "x86")]
unsafe fn call_words(f: usize, args: &[usize]) -> u32 {
    unsafe { rs2x_call_std(f, args.as_ptr(), args.len() as u32) }
}

#[repr(C)]
pub(crate) struct DispParams {
    args: *const Variant,
    named: *const i32,
    n: u32,
    n_named: u32,
}

/// The failed call's error info as an EXCEPINFO (the system's text for
/// `hr` when it set none).
fn fill_excep(excep: usize, hr: u32) {
    let info = take_err();
    if excep == 0 {
        return;
    }
    let (src, desc) = info.unwrap_or_else(|| {
        let t = match hr {
            E_INVALIDARG => "The parameter is incorrect.",
            E_NOTIMPL => "Not implemented",
            E_POINTER => "Invalid pointer",
            DISP_E_TYPEMISMATCH => "Type mismatch.",
            _ => "Unspecified error",
        };
        (String::from("msxml3.dll"), alloc::format!("{t}\r\n"))
    });
    // (wCode, two or three BSTRs, dwHelpContext, two pointers, scode: a
    // word each in both widths.)
    let p = excep as *mut usize;
    unsafe {
        for k in 0..8 {
            *p.add(k) = 0;
        }
        *p.add(1) = bstr(&src);
        *p.add(2) = bstr(&desc);
        *p.add(7) = hr as usize;
    }
}

/// The first pointer or number in `v`, taken as raw memory.
fn word(v: &Variant) -> usize {
    unsafe { *(v as *const Variant as *const usize) }
}

pub(crate) unsafe extern "C" fn invoke(this: usize, id: i32, _iid: usize, _lcid: u32, flags: u32, params: *const DispParams, result: *mut Variant, excep: usize, argerr: *mut u32) -> u32 {
    let flags = flags & 0xFFFF;
    let t = tables(this);
    let all = || t.iter().flat_map(|x| x.iter()).filter(move |e| e.1 == id);
    if all().next().is_none() {
        return DISP_E_MEMBERNOTFOUND;
    }
    let put = flags & (DISPATCH_PROPERTYPUT | DISPATCH_PROPERTYPUTREF) != 0;
    let e = if put {
        all().find(|e| e.2 == b'P')
    } else {
        all()
            .find(|e| (flags & DISPATCH_METHOD != 0 && e.2 == b'M') || (flags & DISPATCH_PROPERTYGET != 0 && e.2 == b'G'))
            .or_else(|| all().find(|e| e.2 != b'P'))
    };
    let Some(e) = e else { return DISP_E_MEMBERNOTFOUND };
    clear_err();
    let empty = DispParams { args: core::ptr::null(), named: core::ptr::null(), n: 0, n_named: 0 };
    let dp = if params.is_null() { &empty } else { unsafe { &*params } };
    // The arguments in order (DISPPARAMS has them last first).
    let n = dp.n as usize;
    let arg = |k: usize| -> Option<Variant> { if k < n { Some(unsafe { *dp.args.add(n - 1 - k) }) } else { None } };
    let mut words: Vec<usize> = alloc::vec![this];
    let mut temps: Vec<usize> = Vec::new();
    // (Win64 passes a VARIANT as the address of a copy.)
    let mut copies: Vec<Box<Variant>> = Vec::new();
    let mut fail = None;
    for (k, &ty) in e.4.iter().enumerate() {
        let a = arg(k);
        if a.is_none() && ty != b'V' {
            fail = Some((DISP_E_PARAMNOTFOUND, k));
            break;
        }
        let a = a.unwrap_or_default();
        match ty {
            b'B' => match a.to_string() {
                Some(s) => {
                    let b = bstr(&s);
                    temps.push(b);
                    words.push(b);
                }
                None => {
                    fail = Some((DISP_E_TYPEMISMATCH, k));
                    break;
                }
            },
            b'I' => match a.to_i32() {
                Some(v) => words.push(v as u32 as usize),
                None => {
                    fail = Some((DISP_E_TYPEMISMATCH, k));
                    break;
                }
            },
            b'Z' => match a.to_bool() {
                Some(v) => words.push(if v { 0xFFFF } else { 0 }),
                None => {
                    fail = Some((DISP_E_TYPEMISMATCH, k));
                    break;
                }
            },
            b'N' => words.push(a.unk()),
            _ => {
                let v = a.deref();
                if PTR == 8 {
                    copies.push(Box::new(v));
                    words.push(&**copies.last().unwrap() as *const Variant as usize);
                } else {
                    let w = &v as *const Variant as *const usize;
                    words.extend((0..4).map(|k| unsafe { *w.add(k) }));
                }
            }
        }
    }
    if let Some((hr, k)) = fail {
        for b in temps {
            unsafe { SysFreeString(b) };
        }
        if !argerr.is_null() {
            unsafe { *argerr = n.saturating_sub(1 + k) as u32 };
        }
        return hr;
    }
    let mut out = Variant::default();
    if !e.5.is_empty() {
        words.push(&mut out as *mut Variant as usize);
    }
    let hr = unsafe { call_words(vfn(this, e.3), &words) };
    for b in temps {
        unsafe { SysFreeString(b) };
    }
    if (hr as i32) < 0 {
        fill_excep(excep, hr);
        return if excep != 0 { DISP_E_EXCEPTION } else { hr };
    }
    // The result as a VARIANT (`out` holds the raw value for the rest).
    let v = match e.5.first() {
        None => Variant::default(),
        Some(b'V') => out,
        Some(b'B') => Variant { vt: VT_BSTR, lo: word(&out), ..Default::default() },
        Some(b'I') => Variant { vt: VT_I4, lo: word(&out), ..Default::default() },
        Some(b'Z') => Variant { vt: VT_BOOL, lo: out.vt as usize, ..Default::default() },
        Some(_) => {
            let p = word(&out);
            if p == 0 { Variant::null() } else { Variant { vt: VT_DISPATCH, lo: p, ..Default::default() } }
        }
    };
    if result.is_null() {
        let mut v = v;
        unsafe { VariantClear(&mut v) };
    } else {
        unsafe { *result = v };
    }
    S_OK
}
