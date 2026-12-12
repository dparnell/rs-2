//! VARIANTs: a 16-byte tagged value (vt at 0, the value at 8).
//! VariantChangeType converts between the empty, numeric, currency,
//! date (as its number), boolean, string and object types.

use alloc::vec::Vec;

use crate::{add_ref, bstr, release, safearray, E_INVALIDARG, E_OUTOFMEMORY, S_OK};

pub const VT_EMPTY: u16 = 0;
pub const VT_NULL: u16 = 1;
pub const VT_I2: u16 = 2;
pub const VT_I4: u16 = 3;
pub const VT_R4: u16 = 4;
pub const VT_R8: u16 = 5;
pub const VT_CY: u16 = 6;
pub const VT_DATE: u16 = 7;
pub const VT_BSTR: u16 = 8;
pub const VT_DISPATCH: u16 = 9;
pub const VT_ERROR: u16 = 10;
pub const VT_BOOL: u16 = 11;
pub const VT_VARIANT: u16 = 12;
pub const VT_UNKNOWN: u16 = 13;
pub const VT_I1: u16 = 16;
pub const VT_UI1: u16 = 17;
pub const VT_UI2: u16 = 18;
pub const VT_UI4: u16 = 19;
pub const VT_I8: u16 = 20;
pub const VT_UI8: u16 = 21;
pub const VT_INT: u16 = 22;
pub const VT_UINT: u16 = 23;
pub const VT_ARRAY: u16 = 0x2000;
pub const VT_BYREF: u16 = 0x4000;

const DISP_E_BADVARTYPE: u32 = 0x8002_0008;
const DISP_E_TYPEMISMATCH: u32 = 0x8002_0005;
const DISP_E_OVERFLOW: u32 = 0x8002_000a;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Variant {
    pub vt: u16,
    pub r: [u16; 3],
    pub val: u64,
}

impl Variant {
    fn ptr(&self) -> u32 {
        self.val as u32
    }
}

/// The bytes of a value of type `vt` (in a VARIANT, an array element or
/// behind a VT_BYREF pointer).
pub fn size_of(vt: u16) -> Option<u32> {
    if vt & VT_ARRAY != 0 {
        return Some(4);
    }
    Some(match vt {
        VT_I1 | VT_UI1 => 1,
        VT_I2 | VT_UI2 | VT_BOOL => 2,
        VT_I4 | VT_UI4 | VT_R4 | VT_INT | VT_UINT | VT_ERROR | VT_BSTR | VT_DISPATCH | VT_UNKNOWN => 4,
        VT_R8 | VT_CY | VT_DATE | VT_I8 | VT_UI8 => 8,
        VT_VARIANT => 16,
        _ => return None,
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VariantInit(v: *mut Variant) {
    if !v.is_null() {
        unsafe { (*v).vt = VT_EMPTY };
    }
}

/// Free what a value of type `vt` at `p` owns (a BSTR, an object's
/// reference, an array).
pub unsafe fn clear_value(vt: u16, p: *mut u8) {
    unsafe {
        if vt & VT_ARRAY != 0 {
            safearray::SafeArrayDestroy(*(p as *const u32) as *mut safearray::SafeArray);
            return;
        }
        match vt {
            VT_BSTR => bstr::SysFreeString(*(p as *const *mut u16)),
            VT_DISPATCH | VT_UNKNOWN => release(*(p as *const u32)),
            VT_VARIANT => {
                VariantClear(p as *mut Variant);
            }
            _ => {}
        }
    }
}

/// Make the value of type `vt` at `p` (a bitwise copy) its own: copy its
/// string or array, add a reference to its object.
pub unsafe fn own_value(vt: u16, p: *mut u8) -> u32 {
    unsafe {
        if vt & VT_ARRAY != 0 {
            let a = p as *mut *mut safearray::SafeArray;
            if !(*a).is_null() {
                let mut c = core::ptr::null_mut();
                let r = safearray::SafeArrayCopy(*a, &mut c);
                *a = c;
                return r;
            }
            return S_OK;
        }
        match vt {
            VT_BSTR => {
                let b = p as *mut *mut u16;
                if !(*b).is_null() {
                    let c = bstr::alloc_bytes(*b as *const u8, bstr::byte_len(*b));
                    if c.is_null() {
                        *b = core::ptr::null_mut();
                        return E_OUTOFMEMORY;
                    }
                    *b = c;
                }
            }
            VT_DISPATCH | VT_UNKNOWN => add_ref(*(p as *const u32)),
            VT_VARIANT => {
                let src = *(p as *const Variant);
                (*(p as *mut Variant)).vt = VT_EMPTY;
                return VariantCopy(p as *mut Variant, &src);
            }
            _ => {}
        }
    }
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VariantClear(v: *mut Variant) -> u32 {
    if v.is_null() {
        return E_INVALIDARG;
    }
    let vt = unsafe { (*v).vt };
    if vt & VT_BYREF == 0 {
        unsafe { clear_value(vt, &mut (*v).val as *mut u64 as *mut u8) };
    }
    unsafe { (*v).vt = VT_EMPTY };
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VariantCopy(dst: *mut Variant, src: *const Variant) -> u32 {
    if dst.is_null() || src.is_null() {
        return E_INVALIDARG;
    }
    if core::ptr::eq(dst, src) {
        return S_OK;
    }
    let s = unsafe { *src };
    unsafe {
        VariantClear(dst);
        *dst = s;
        if s.vt & VT_BYREF != 0 {
            return S_OK;
        }
        let r = own_value(s.vt, &mut (*dst).val as *mut u64 as *mut u8);
        if r != S_OK {
            (*dst).vt = VT_EMPTY;
        }
        r
    }
}

/// The value a VT_BYREF variant points at, as a variant of its own
/// (not owning it).
unsafe fn deref(v: &Variant) -> Result<Variant, u32> {
    if v.vt & VT_BYREF == 0 {
        return Ok(*v);
    }
    let vt = v.vt & !VT_BYREF;
    let p = v.ptr() as *const u8;
    if p.is_null() {
        return Err(E_INVALIDARG);
    }
    if vt == VT_VARIANT {
        return Ok(unsafe { *(p as *const Variant) });
    }
    let n = size_of(vt).ok_or(DISP_E_BADVARTYPE)?;
    let mut out = Variant { vt, r: [0; 3], val: 0 };
    unsafe { core::ptr::copy_nonoverlapping(p, &mut out.val as *mut u64 as *mut u8, n as usize) };
    Ok(out)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VariantCopyInd(dst: *mut Variant, src: *const Variant) -> u32 {
    if dst.is_null() || src.is_null() {
        return E_INVALIDARG;
    }
    let s = match unsafe { deref(&*src) } {
        Ok(s) => s,
        Err(e) => return e,
    };
    unsafe { VariantCopy(dst, &s) }
}

/// A value read from a variant, for conversions.
enum Val {
    Empty,
    Null,
    Int(i128),
    Float(f64),
    Cy(i64),
    Bool(bool),
    Str(Vec<u16>),
    Object(u32),
}

fn read(v: &Variant) -> Result<Val, u32> {
    let x = v.val;
    Ok(match v.vt {
        VT_EMPTY => Val::Empty,
        VT_NULL => Val::Null,
        VT_I1 => Val::Int(x as u8 as i8 as i128),
        VT_UI1 => Val::Int(x as u8 as i128),
        VT_I2 => Val::Int(x as u16 as i16 as i128),
        VT_UI2 => Val::Int(x as u16 as i128),
        VT_I4 | VT_INT | VT_ERROR => Val::Int(x as u32 as i32 as i128),
        VT_UI4 | VT_UINT => Val::Int(x as u32 as i128),
        VT_I8 => Val::Int(x as i64 as i128),
        VT_UI8 => Val::Int(x as i128),
        VT_R4 => Val::Float(f32::from_bits(x as u32) as f64),
        VT_R8 | VT_DATE => Val::Float(f64::from_bits(x)),
        VT_CY => Val::Cy(x as i64),
        VT_BOOL => Val::Bool(x as u16 != 0),
        VT_BSTR => Val::Str(unsafe { bstr::chars(v.ptr() as *const u16) }.to_vec()),
        VT_DISPATCH | VT_UNKNOWN => Val::Object(v.ptr()),
        _ => return Err(DISP_E_BADVARTYPE),
    })
}

/// Round half to even, as OLE's conversions to integers do.
fn round_even(f: f64) -> f64 {
    let r = round_away(f);
    if (f - trunc(f)).abs() == 0.5 && r % 2.0 != 0.0 { r - f.signum() } else { r }
}

fn trunc(f: f64) -> f64 {
    if f.abs() >= 4503599627370496.0 { f } else { (f as i64) as f64 }
}

fn round_away(f: f64) -> f64 {
    let t = trunc(f);
    if (f - t).abs() >= 0.5 { t + f.signum() } else { t }
}

fn ascii(s: &[u16]) -> Option<Vec<u8>> {
    s.iter().map(|&c| u8::try_from(c).ok()).collect()
}

/// A number from a string ("12", " -3.5 ", "1e3").
fn parse(s: &[u16]) -> Option<Val> {
    let a = ascii(s)?;
    let t = core::str::from_utf8(&a).ok()?.trim();
    if let Ok(i) = t.parse::<i128>() {
        return Some(Val::Int(i));
    }
    t.parse::<f64>().ok().map(Val::Float)
}

fn wide(s: &str) -> Vec<u16> {
    s.bytes().map(|b| b as u16).collect()
}

fn to_string(v: &Val) -> Result<Vec<u16>, u32> {
    Ok(match v {
        Val::Empty => Vec::new(),
        Val::Int(i) => wide(&alloc::format!("{i}")),
        Val::Float(f) => wide(&alloc::format!("{f}")),
        Val::Cy(c) => {
            let s = alloc::format!("{}", *c as f64 / 10000.0);
            wide(&s)
        }
        Val::Bool(b) => wide(if *b { "True" } else { "False" }),
        Val::Str(s) => s.clone(),
        Val::Null | Val::Object(_) => return Err(DISP_E_TYPEMISMATCH),
    })
}

/// The value as a number: an integer (Ok(Int)) or a float.
fn to_number(v: &Val) -> Result<Val, u32> {
    Ok(match v {
        Val::Empty => Val::Int(0),
        Val::Int(i) => Val::Int(*i),
        Val::Float(f) => Val::Float(*f),
        Val::Cy(c) => Val::Float(*c as f64 / 10000.0),
        Val::Bool(b) => Val::Int(if *b { -1 } else { 0 }),
        Val::Str(s) => {
            if let Some(a) = ascii(s) {
                let t = a.trim_ascii();
                if t.eq_ignore_ascii_case(b"true") {
                    return Ok(Val::Int(-1));
                }
                if t.eq_ignore_ascii_case(b"false") {
                    return Ok(Val::Int(0));
                }
            }
            parse(s).ok_or(DISP_E_TYPEMISMATCH)?
        }
        Val::Null | Val::Object(_) => return Err(DISP_E_TYPEMISMATCH),
    })
}

fn to_int(v: &Val, lo: i128, hi: i128) -> Result<i128, u32> {
    let i = match to_number(v)? {
        Val::Int(i) => i,
        Val::Float(f) => {
            let r = round_even(f);
            if !(lo as f64..=hi as f64).contains(&r) {
                return Err(DISP_E_OVERFLOW);
            }
            r as i128
        }
        _ => unreachable!(),
    };
    if i < lo || i > hi { Err(DISP_E_OVERFLOW) } else { Ok(i) }
}

fn to_float(v: &Val) -> Result<f64, u32> {
    Ok(match to_number(v)? {
        Val::Int(i) => i as f64,
        Val::Float(f) => f,
        _ => unreachable!(),
    })
}

/// Convert `v` to type `vt`: the new variant (owning what it holds).
fn convert(v: &Val, vt: u16) -> Result<Variant, u32> {
    let mut out = Variant { vt, r: [0; 3], val: 0 };
    let int = |lo: i128, hi: i128| to_int(v, lo, hi).map(|i| i as u64);
    out.val = match vt {
        VT_EMPTY => 0,
        VT_NULL => match v {
            Val::Null | Val::Empty => 0,
            _ => return Err(DISP_E_TYPEMISMATCH),
        },
        VT_I1 => int(i8::MIN as i128, i8::MAX as i128)? & 0xff,
        VT_UI1 => int(0, u8::MAX as i128)?,
        VT_I2 => int(i16::MIN as i128, i16::MAX as i128)? & 0xffff,
        VT_UI2 => int(0, u16::MAX as i128)?,
        VT_I4 | VT_INT | VT_ERROR => int(i32::MIN as i128, i32::MAX as i128)? & 0xffff_ffff,
        VT_UI4 | VT_UINT => int(0, u32::MAX as i128)?,
        VT_I8 => int(i64::MIN as i128, i64::MAX as i128)?,
        VT_UI8 => int(0, u64::MAX as i128)?,
        VT_R4 => (to_float(v)? as f32).to_bits() as u64,
        VT_R8 | VT_DATE => to_float(v)?.to_bits(),
        VT_CY => match v {
            Val::Cy(c) => *c as u64,
            _ => {
                let f = to_float(v)? * 10000.0;
                if f.abs() >= 9.2e18 {
                    return Err(DISP_E_OVERFLOW);
                }
                round_even(f) as i64 as u64
            }
        },
        VT_BOOL => {
            let b = match v {
                Val::Bool(b) => *b,
                _ => match to_number(v)? {
                    Val::Int(i) => i != 0,
                    Val::Float(f) => f != 0.0,
                    _ => unreachable!(),
                },
            };
            if b { 0xffff } else { 0 }
        }
        VT_BSTR => {
            let b = bstr::from_slice(&to_string(v)?);
            if b.is_null() {
                return Err(E_OUTOFMEMORY);
            }
            b as u64
        }
        VT_DISPATCH | VT_UNKNOWN => match v {
            Val::Object(p) => {
                // An IDispatch is an IUnknown; the other way would need
                // QueryInterface.
                unsafe { add_ref(*p) };
                *p as u64
            }
            Val::Empty => 0,
            _ => return Err(DISP_E_TYPEMISMATCH),
        },
        _ => return Err(DISP_E_BADVARTYPE),
    };
    Ok(out)
}

unsafe fn change_type(dst: *mut Variant, src: *const Variant, vt: u16) -> u32 {
    if dst.is_null() || src.is_null() {
        return E_INVALIDARG;
    }
    let s = match unsafe { deref(&*src) } {
        Ok(s) => s,
        Err(e) => return e,
    };
    // To the same type: a copy.
    if s.vt == vt {
        let mut c = Variant { vt: VT_EMPTY, r: [0; 3], val: 0 };
        let r = unsafe { VariantCopy(&mut c, &s) };
        if r == S_OK {
            unsafe {
                VariantClear(dst);
                *dst = c;
            }
        }
        return r;
    }
    let new = match read(&s).and_then(|v| convert(&v, vt)) {
        Ok(n) => n,
        Err(e) => return e,
    };
    unsafe {
        VariantClear(dst);
        *dst = new;
    }
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VariantChangeType(dst: *mut Variant, src: *const Variant, _flags: u32, vt: u32) -> u32 {
    unsafe { change_type(dst, src, vt as u16) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VariantChangeTypeEx(dst: *mut Variant, src: *const Variant, _lcid: u32, _flags: u32, vt: u32) -> u32 {
    unsafe { change_type(dst, src, vt as u16) }
}

/// A number from a string, as the VarXxFromStr functions read it
/// (spaces around it, a sign, &H hex).
unsafe fn str_number(s: *const u16) -> Option<i64> {
    if s.is_null() {
        return None;
    }
    let mut n = 0;
    while unsafe { *s.add(n) } != 0 {
        n += 1;
    }
    let t = alloc::string::String::from_utf16_lossy(unsafe { core::slice::from_raw_parts(s, n) });
    let t = t.trim();
    if let Some(h) = t.strip_prefix("&H").or_else(|| t.strip_prefix("&h")) {
        return i64::from_str_radix(h, 16).ok();
    }
    if let Ok(i) = t.parse::<i64>() {
        return Some(i);
    }
    // A decimal number: rounded to even, as VariantChangeType does.
    let f = t.parse::<f64>().ok()?;
    let r = libm_round_even(f);
    Some(r as i64)
}

fn libm_round_even(f: f64) -> f64 {
    let fl = f - (f % 1.0 + 1.0) % 1.0;
    let d = f - fl;
    if d > 0.5 || (d == 0.5 && (fl as i64) % 2 != 0) { fl + 1.0 } else { fl }
}


#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI4FromStr(s: *const u16, _lcid: u32, _flags: u32, out: *mut u32) -> u32 {
    match unsafe { str_number(s) } {
        None => DISP_E_TYPEMISMATCH,
        Some(v) if !(0..=u32::MAX as i64).contains(&v) => DISP_E_OVERFLOW,
        Some(v) => {
            unsafe { *out = v as u32 };
            0
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI4FromStr(s: *const u16, _lcid: u32, _flags: u32, out: *mut i32) -> u32 {
    match unsafe { str_number(s) } {
        None => DISP_E_TYPEMISMATCH,
        Some(v) if !(i32::MIN as i64..=i32::MAX as i64).contains(&v) => DISP_E_OVERFLOW,
        Some(v) => {
            unsafe { *out = v as i32 };
            0
        }
    }
}

// ---- VarXxFromYy: OLEAUT32's conversions between two types, by
// number (MSJET35 imports them so), each as VariantChangeType does it.

/// Convert `src` to `vt` and put the value's `size` bytes at `out`.
unsafe fn var_from(src: Variant, vt: u16, out: *mut u8, size: usize) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let mut d = Variant { vt: VT_EMPTY, r: [0; 3], val: 0 };
    let r = unsafe { change_type(&mut d, &src, vt) };
    if r == S_OK {
        // The value moves to `out` (a BSTR with it: not cleared here).
        unsafe { core::ptr::copy_nonoverlapping(&d.val as *const u64 as *const u8, out, size) };
    }
    r
}

/// A string's value as `vt` (the string copied into a BSTR first).
unsafe fn var_from_str(s: *const u16, vt: u16, out: *mut u8, size: usize) -> u32 {
    if s.is_null() {
        return E_INVALIDARG;
    }
    let b = unsafe { crate::bstr::SysAllocString(s) };
    let r = unsafe { var_from(Variant { vt: VT_BSTR, r: [0; 3], val: b as u32 as u64 }, vt, out, size) };
    unsafe { crate::bstr::SysFreeString(b) };
    r
}

/// An object's value (its default property, DISPID_VALUE) as `vt`.
unsafe fn var_from_disp(d: u32, vt: u16, out: *mut u8, size: usize) -> u32 {
    unsafe { var_from(Variant { vt: VT_DISPATCH, r: [0; 3], val: d as u64 }, vt, out, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI2FromUI1(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI1, r: [0; 3], val: x as u8 as u64 }, VT_I2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI2FromI4(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I4, r: [0; 3], val: x as u32 as u64 }, VT_I2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI2FromR4(x: f32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R4, r: [0; 3], val: x.to_bits() as u64 }, VT_I2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI2FromR8(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R8, r: [0; 3], val: x.to_bits() }, VT_I2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI2FromCy(x: i64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_CY, r: [0; 3], val: x as u64 }, VT_I2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI2FromDate(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_DATE, r: [0; 3], val: x.to_bits() }, VT_I2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI2FromStr(s: *const u16, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from_str(s, VT_I2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI2FromDisp(d: u32, _lcid: u32, out: *mut u8) -> u32 {
    unsafe { var_from_disp(d, VT_I2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI2FromBool(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_BOOL, r: [0; 3], val: x as u16 as u64 }, VT_I2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI4FromUI1(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI1, r: [0; 3], val: x as u8 as u64 }, VT_I4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI4FromI2(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I2, r: [0; 3], val: x as u16 as u64 }, VT_I4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI4FromR4(x: f32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R4, r: [0; 3], val: x.to_bits() as u64 }, VT_I4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI4FromR8(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R8, r: [0; 3], val: x.to_bits() }, VT_I4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI4FromCy(x: i64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_CY, r: [0; 3], val: x as u64 }, VT_I4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI4FromDate(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_DATE, r: [0; 3], val: x.to_bits() }, VT_I4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI4FromDisp(d: u32, _lcid: u32, out: *mut u8) -> u32 {
    unsafe { var_from_disp(d, VT_I4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI4FromBool(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_BOOL, r: [0; 3], val: x as u16 as u64 }, VT_I4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR4FromUI1(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI1, r: [0; 3], val: x as u8 as u64 }, VT_R4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR4FromI2(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I2, r: [0; 3], val: x as u16 as u64 }, VT_R4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR4FromI4(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I4, r: [0; 3], val: x as u32 as u64 }, VT_R4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR4FromR8(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R8, r: [0; 3], val: x.to_bits() }, VT_R4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR4FromCy(x: i64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_CY, r: [0; 3], val: x as u64 }, VT_R4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR4FromDate(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_DATE, r: [0; 3], val: x.to_bits() }, VT_R4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR4FromStr(s: *const u16, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from_str(s, VT_R4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR4FromDisp(d: u32, _lcid: u32, out: *mut u8) -> u32 {
    unsafe { var_from_disp(d, VT_R4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR4FromBool(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_BOOL, r: [0; 3], val: x as u16 as u64 }, VT_R4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR8FromUI1(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI1, r: [0; 3], val: x as u8 as u64 }, VT_R8, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR8FromI2(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I2, r: [0; 3], val: x as u16 as u64 }, VT_R8, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR8FromI4(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I4, r: [0; 3], val: x as u32 as u64 }, VT_R8, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR8FromR4(x: f32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R4, r: [0; 3], val: x.to_bits() as u64 }, VT_R8, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR8FromCy(x: i64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_CY, r: [0; 3], val: x as u64 }, VT_R8, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR8FromDate(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_DATE, r: [0; 3], val: x.to_bits() }, VT_R8, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR8FromStr(s: *const u16, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from_str(s, VT_R8, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR8FromDisp(d: u32, _lcid: u32, out: *mut u8) -> u32 {
    unsafe { var_from_disp(d, VT_R8, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR8FromBool(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_BOOL, r: [0; 3], val: x as u16 as u64 }, VT_R8, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDateFromUI1(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI1, r: [0; 3], val: x as u8 as u64 }, VT_DATE, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDateFromI2(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I2, r: [0; 3], val: x as u16 as u64 }, VT_DATE, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDateFromI4(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I4, r: [0; 3], val: x as u32 as u64 }, VT_DATE, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDateFromR4(x: f32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R4, r: [0; 3], val: x.to_bits() as u64 }, VT_DATE, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDateFromR8(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R8, r: [0; 3], val: x.to_bits() }, VT_DATE, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDateFromCy(x: i64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_CY, r: [0; 3], val: x as u64 }, VT_DATE, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDateFromStr(s: *const u16, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from_str(s, VT_DATE, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDateFromDisp(d: u32, _lcid: u32, out: *mut u8) -> u32 {
    unsafe { var_from_disp(d, VT_DATE, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDateFromBool(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_BOOL, r: [0; 3], val: x as u16 as u64 }, VT_DATE, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCyFromUI1(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI1, r: [0; 3], val: x as u8 as u64 }, VT_CY, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCyFromI2(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I2, r: [0; 3], val: x as u16 as u64 }, VT_CY, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCyFromI4(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I4, r: [0; 3], val: x as u32 as u64 }, VT_CY, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCyFromR4(x: f32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R4, r: [0; 3], val: x.to_bits() as u64 }, VT_CY, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCyFromR8(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R8, r: [0; 3], val: x.to_bits() }, VT_CY, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCyFromDate(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_DATE, r: [0; 3], val: x.to_bits() }, VT_CY, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCyFromStr(s: *const u16, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from_str(s, VT_CY, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCyFromDisp(d: u32, _lcid: u32, out: *mut u8) -> u32 {
    unsafe { var_from_disp(d, VT_CY, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCyFromBool(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_BOOL, r: [0; 3], val: x as u16 as u64 }, VT_CY, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBstrFromUI1(x: u32, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI1, r: [0; 3], val: x as u8 as u64 }, VT_BSTR, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBstrFromI2(x: u32, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I2, r: [0; 3], val: x as u16 as u64 }, VT_BSTR, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBstrFromI4(x: i32, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I4, r: [0; 3], val: x as u32 as u64 }, VT_BSTR, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBstrFromR4(x: f32, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R4, r: [0; 3], val: x.to_bits() as u64 }, VT_BSTR, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBstrFromR8(x: f64, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R8, r: [0; 3], val: x.to_bits() }, VT_BSTR, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBstrFromCy(x: i64, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_CY, r: [0; 3], val: x as u64 }, VT_BSTR, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBstrFromDate(x: f64, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_DATE, r: [0; 3], val: x.to_bits() }, VT_BSTR, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBstrFromDisp(d: u32, _lcid: u32, out: *mut u8) -> u32 {
    unsafe { var_from_disp(d, VT_BSTR, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBstrFromBool(x: u32, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_BOOL, r: [0; 3], val: x as u16 as u64 }, VT_BSTR, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBoolFromUI1(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI1, r: [0; 3], val: x as u8 as u64 }, VT_BOOL, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBoolFromI2(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I2, r: [0; 3], val: x as u16 as u64 }, VT_BOOL, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBoolFromI4(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I4, r: [0; 3], val: x as u32 as u64 }, VT_BOOL, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBoolFromR4(x: f32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R4, r: [0; 3], val: x.to_bits() as u64 }, VT_BOOL, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBoolFromR8(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R8, r: [0; 3], val: x.to_bits() }, VT_BOOL, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBoolFromDate(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_DATE, r: [0; 3], val: x.to_bits() }, VT_BOOL, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBoolFromCy(x: i64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_CY, r: [0; 3], val: x as u64 }, VT_BOOL, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBoolFromStr(s: *const u16, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from_str(s, VT_BOOL, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBoolFromDisp(d: u32, _lcid: u32, out: *mut u8) -> u32 {
    unsafe { var_from_disp(d, VT_BOOL, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI1FromI2(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I2, r: [0; 3], val: x as u16 as u64 }, VT_UI1, out, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI1FromI4(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I4, r: [0; 3], val: x as u32 as u64 }, VT_UI1, out, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI1FromR4(x: f32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R4, r: [0; 3], val: x.to_bits() as u64 }, VT_UI1, out, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI1FromR8(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R8, r: [0; 3], val: x.to_bits() }, VT_UI1, out, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI1FromCy(x: i64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_CY, r: [0; 3], val: x as u64 }, VT_UI1, out, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI1FromDate(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_DATE, r: [0; 3], val: x.to_bits() }, VT_UI1, out, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI1FromStr(s: *const u16, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from_str(s, VT_UI1, out, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI1FromDisp(d: u32, _lcid: u32, out: *mut u8) -> u32 {
    unsafe { var_from_disp(d, VT_UI1, out, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI1FromBool(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_BOOL, r: [0; 3], val: x as u16 as u64 }, VT_UI1, out, 1) }
}
