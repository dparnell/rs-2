//! VARIANTs: a 16-byte tagged value (vt at 0, the value at 8).
//! VariantChangeType converts between the empty, numeric, currency,
//! date (as its number), boolean, string and object types.

use alloc::vec::Vec;

use crate::{add_ref, at, bstr, release, safearray, PTR, E_INVALIDARG, E_OUTOFMEMORY, S_OK};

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
pub const VT_DECIMAL: u16 = 14;
pub const VT_I1: u16 = 16;
pub const VT_UI1: u16 = 17;
pub const VT_UI2: u16 = 18;
pub const VT_UI4: u16 = 19;
pub const VT_I8: u16 = 20;
pub const VT_UI8: u16 = 21;
pub const VT_INT: u16 = 22;
pub const VT_UINT: u16 = 23;
pub const VT_RECORD: u16 = 36;
pub const VT_ARRAY: u16 = 0x2000;
pub const VT_BYREF: u16 = 0x4000;

pub const DISP_E_BADVARTYPE: u32 = 0x8002_0008;
pub const DISP_E_TYPEMISMATCH: u32 = 0x8002_0005;
pub const DISP_E_OVERFLOW: u32 = 0x8002_000a;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Variant {
    pub vt: u16,
    pub r: [u16; 3],
    pub val: u64,
    /// (A VT_RECORD's IRecordInfo on x64: a VARIANT has 24 bytes there.)
    pub x: [usize; X],
}

/// How many words a VARIANT has after its value.
pub const X: usize = (PTR == 8) as usize;

impl Variant {
    fn ptr(&self) -> usize {
        self.val as usize
    }

    /// A VT_RECORD (or VT_RECORD | VT_BYREF): the record and its
    /// IRecordInfo.
    pub fn record(vt: u16, rec: usize, info: usize) -> Variant {
        let mut v = Variant { vt, r: [0; 3], x: [0; X], val: 0 };
        unsafe { (&raw mut v.val as *mut [usize; 2]).write([rec, info]) };
        v
    }
}

/// The bytes of a value of type `vt` (in a VARIANT, an array element or
/// behind a VT_BYREF pointer).
pub fn size_of(vt: u16) -> Option<u32> {
    if vt & VT_ARRAY != 0 {
        return Some(PTR as u32);
    }
    Some(match vt {
        VT_I1 | VT_UI1 => 1,
        VT_I2 | VT_UI2 | VT_BOOL => 2,
        VT_I4 | VT_UI4 | VT_R4 | VT_INT | VT_UINT | VT_ERROR => 4,
        VT_BSTR | VT_DISPATCH | VT_UNKNOWN => PTR as u32,
        VT_R8 | VT_CY | VT_DATE | VT_I8 | VT_UI8 => 8,
        VT_VARIANT => core::mem::size_of::<Variant>() as u32,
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
            safearray::SafeArrayDestroy(*(p as *const usize) as *mut safearray::SafeArray);
            return;
        }
        match vt {
            VT_BSTR => bstr::SysFreeString(*(p as *const *mut u16)),
            VT_DISPATCH | VT_UNKNOWN => release(*(p as *const usize)),
            VT_VARIANT => {
                VariantClear(p as *mut Variant);
            }
            VT_RECORD => {
                // (pvRecord, pRecInfo)
                let [rec, info] = *(p as *const [usize; 2]);
                if info != 0 {
                    if rec != 0 {
                        crate::call_method(info, 18, &[rec]);
                    }
                    release(info);
                }
                *(p as *mut [usize; 2]) = [0, 0];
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
            VT_DISPATCH | VT_UNKNOWN => add_ref(*(p as *const usize)),
            VT_VARIANT => {
                let src = *(p as *const Variant);
                (*(p as *mut Variant)).vt = VT_EMPTY;
                return VariantCopy(p as *mut Variant, &src);
            }
            VT_RECORD => {
                let [rec, info] = *(p as *const [usize; 2]);
                if info != 0 && rec != 0 {
                    let mut copy = 0usize;
                    let r = crate::call_method(info, 17, &[rec, &mut copy as *mut usize as usize]);
                    if r != S_OK {
                        *(p as *mut [usize; 2]) = [0, 0];
                        return r;
                    }
                    *(p as *mut usize) = copy;
                }
                add_ref(info);
            }
            _ => {}
        }
    }
    S_OK
}

/// Whether a VARIANT may have this type. (VariantClear refuses the
/// others, so one never set up isn't freed as an array.)
fn known(vt: u16) -> bool {
    matches!(vt & !(VT_ARRAY | VT_BYREF), 0..=14 | 16..=23 | VT_RECORD | 0x48)
}

/// What looks like return addresses on the stack, for traces.
fn callers() -> alloc::string::String {
    let mut s = alloc::string::String::new();
    let here = 0u32;
    for k in 0..160 {
        let a = unsafe { (&here as *const u32).add(k).read_volatile() };
        if (0x1a00_0000..0x1fff_0000).contains(&a) || (0x3000_0000..0x4000_0000).contains(&a) {
            let _ = core::fmt::write(&mut s, format_args!("{a:x} "));
        }
    }
    s
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VariantClear(v: *mut Variant) -> u32 {
    if v.is_null() {
        return E_INVALIDARG;
    }
    let vt = unsafe { (*v).vt };
    if !known(vt) {
        if crate::tracing() {
            crate::trace(format_args!("VariantClear: no type {vt:#x}, {}", callers()));
        }
        return DISP_E_BADVARTYPE;
    }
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
        let r = VariantClear(dst);
        if r != S_OK {
            return r;
        }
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
pub unsafe fn deref(v: &Variant) -> Result<Variant, u32> {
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
    if vt == VT_DECIMAL {
        return Ok(unsafe { dec_variant(p) });
    }
    let n = size_of(vt).ok_or(DISP_E_BADVARTYPE)?;
    let mut out = Variant { vt, r: [0; 3], x: [0; crate::variant::X], val: 0 };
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
pub enum Val {
    Empty,
    Null,
    Int(i128),
    Float(f64),
    Date(f64),
    Cy(i64),
    /// A DECIMAL: its signed 96-bit mantissa and scale (0..=28).
    Dec(i128, u8),
    Bool(bool),
    Str(Vec<u16>),
    Object(usize),
}

pub fn read(v: &Variant) -> Result<Val, u32> {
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
        VT_R8 => Val::Float(f64::from_bits(x)),
        VT_DATE => Val::Date(f64::from_bits(x)),
        VT_CY => Val::Cy(x as i64),
        VT_DECIMAL => {
            let m = (((v.r[1] as u32 | (v.r[2] as u32) << 16) as i128) << 64) | x as i128;
            let scale = (v.r[0] & 0xff) as u8;
            if scale > 28 {
                return Err(E_INVALIDARG);
            }
            Val::Dec(if v.r[0] & 0x8000 != 0 { -m } else { m }, scale)
        }
        VT_BOOL => Val::Bool(x as u16 != 0),
        VT_BSTR => Val::Str(unsafe { bstr::chars(v.ptr() as *const u16) }.to_vec()),
        VT_DISPATCH | VT_UNKNOWN => Val::Object(v.ptr() as usize),
        _ => return Err(DISP_E_BADVARTYPE),
    })
}

/// Round half to even, as OLE's conversions to integers do.
pub fn round_even(f: f64) -> f64 {
    let r = round_away(f);
    if (f - trunc(f)).abs() == 0.5 && r % 2.0 != 0.0 { r - f.signum() } else { r }
}

pub fn trunc(f: f64) -> f64 {
    if f.abs() >= 4503599627370496.0 { f } else { (f as i64) as f64 }
}

fn round_away(f: f64) -> f64 {
    let t = trunc(f);
    if (f - t).abs() >= 0.5 { t + f.signum() } else { t }
}

fn ascii(s: &[u16]) -> Option<Vec<u8>> {
    s.iter().map(|&c| u8::try_from(c).ok()).collect()
}

/// A number from a string ("12", " -3.5 ", "1e3"; also as Visual Basic
/// has it: "$1,234.50", "(5)", "5-", "&H1F", "&O17").
fn parse(s: &[u16]) -> Option<Val> {
    let a = ascii(s)?;
    let t = core::str::from_utf8(&a).ok()?.trim();
    if let Some(h) = t.strip_prefix("&H").or_else(|| t.strip_prefix("&h")) {
        // (Four digits or fewer are an Integer, eight a Long: signed.)
        let h = h.trim_end_matches('&');
        let i = u32::from_str_radix(h, 16).ok()?;
        return Some(Val::Int(if h.len() <= 4 { i as u16 as i16 as i128 } else { i as i32 as i128 }));
    }
    if let Some(o) = t.strip_prefix("&O").or_else(|| t.strip_prefix("&o")) {
        return Some(Val::Int(u32::from_str_radix(o, 8).ok()? as i32 as i128));
    }
    let (mut neg, mut t) = (false, t);
    if let Some(i) = t.strip_prefix('(').and_then(|i| i.strip_suffix(')')) {
        (neg, t) = (true, i.trim());
    }
    let mut d = alloc::string::String::new();
    let mut money = false;
    for (i, c) in t.char_indices() {
        match c {
            '0'..='9' | '.' => d.push(c),
            'e' | 'E' if !d.is_empty() => d.push('e'),
            '+' | '-' if d.ends_with('e') => d.push(c),
            '+' | '-' if d.is_empty() && !neg => neg = c == '-',
            '-' if !neg && i + 1 == t.len() => neg = true,
            // Group separators: in the whole part, after a digit.
            ',' if !d.is_empty() && !d.contains(['.', 'e']) => {}
            '$' if !money => money = true,
            ' ' if d.is_empty() => {}
            _ => return None,
        }
    }
    if !d.bytes().any(|c| c.is_ascii_digit()) {
        return None;
    }
    if let Ok(i) = d.parse::<i128>() {
        return Some(Val::Int(if neg { -i } else { i }));
    }
    let f = d.parse::<f64>().ok()?;
    Some(Val::Float(if neg { -f } else { f }))
}

fn wide(s: &str) -> Vec<u16> {
    s.bytes().map(|b| b as u16).collect()
}

/// A floating-point number's text: up to `digits` digits ("%.15G"), as
/// OLE makes it ("0.1", "1E+15", "1.5E-07").
pub fn float_text(f: f64, digits: usize) -> alloc::string::String {
    if f.is_nan() {
        return if f.is_sign_negative() { "-1.#IND" } else { "1.#QNAN" }.into();
    }
    if f.is_infinite() {
        return if f < 0.0 { "-1.#INF" } else { "1.#INF" }.into();
    }
    if f == 0.0 {
        return "0".into();
    }
    let s = alloc::format!("{:.*e}", digits - 1, f.abs());
    let (m, e) = s.split_once('e').unwrap_or((&s, "0"));
    let e: i32 = e.parse().unwrap_or(0);
    let mut d: alloc::string::String = m.chars().filter(|c| *c != '.').collect();
    while d.len() > 1 && d.ends_with('0') {
        d.pop();
    }
    let mut out = alloc::string::String::new();
    if f < 0.0 {
        out.push('-');
    }
    if e < -4 || e >= digits as i32 {
        out.push_str(&d[..1]);
        if d.len() > 1 {
            out.push('.');
            out.push_str(&d[1..]);
        }
        out.push_str(&alloc::format!("E{}{:02}", if e < 0 { '-' } else { '+' }, e.abs()));
    } else if e < 0 {
        out.push_str("0.");
        for _ in 0..-e - 1 {
            out.push('0');
        }
        out.push_str(&d);
    } else {
        let w = e as usize + 1;
        while d.len() < w {
            d.push('0');
        }
        out.push_str(&d[..w]);
        if d.len() > w {
            out.push('.');
            out.push_str(&d[w..]);
        }
    }
    out
}

/// A DECIMAL's text without zeros at the end of its fraction.
fn trim_dec(m: i128, sc: u8) -> alloc::string::String {
    let s = dec_string(m, sc);
    if s.contains('.') { s.trim_end_matches('0').trim_end_matches('.').into() } else { s }
}

pub fn to_string(v: &Val) -> Result<Vec<u16>, u32> {
    Ok(match v {
        Val::Empty => Vec::new(),
        Val::Int(i) => wide(&alloc::format!("{i}")),
        Val::Float(f) => wide(&float_text(*f, 15)),
        Val::Date(d) => crate::oledate::date_text(*d, 0).ok_or(E_INVALIDARG)?,
        Val::Cy(c) => wide(&trim_dec(*c as i128, 4)),
        Val::Dec(m, sc) => wide(&dec_string(*m, *sc)),
        Val::Bool(b) => wide(if *b { "True" } else { "False" }),
        Val::Str(s) => s.clone(),
        Val::Null | Val::Object(_) => return Err(DISP_E_TYPEMISMATCH),
    })
}

/// The value as a number: an integer (Ok(Int)) or a float.
pub fn to_number(v: &Val) -> Result<Val, u32> {
    Ok(match v {
        Val::Empty => Val::Int(0),
        Val::Int(i) => Val::Int(*i),
        Val::Float(f) | Val::Date(f) => Val::Float(*f),
        Val::Cy(c) => Val::Float(*c as f64 / 10000.0),
        Val::Dec(m, sc) => {
            let p = 10i128.pow(*sc as u32);
            if m % p == 0 { Val::Int(m / p) } else { Val::Float(*m as f64 / p as f64) }
        }
        Val::Bool(b) => Val::Int(if *b { -1 } else { 0 }),
        Val::Str(s) => {
            if let Some(a) = ascii(s) {
                let t = a.trim_ascii();
                if t.eq_ignore_ascii_case(b"true") || t == b"#TRUE#" {
                    return Ok(Val::Int(-1));
                }
                if t.eq_ignore_ascii_case(b"false") || t == b"#FALSE#" {
                    return Ok(Val::Int(0));
                }
            }
            parse(s).ok_or(DISP_E_TYPEMISMATCH)?
        }
        Val::Null | Val::Object(_) => return Err(DISP_E_TYPEMISMATCH),
    })
}

pub fn to_int(v: &Val, lo: i128, hi: i128) -> Result<i128, u32> {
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

pub fn to_float(v: &Val) -> Result<f64, u32> {
    Ok(match to_number(v)? {
        Val::Int(i) => i as f64,
        Val::Float(f) => f,
        _ => unreachable!(),
    })
}

/// The largest DECIMAL mantissa (96 bits).
pub const DEC_MAX: i128 = (1 << 96) - 1;

/// A DECIMAL's digits with its point.
fn dec_string(m: i128, sc: u8) -> alloc::string::String {
    let mut d = alloc::format!("{}", m.unsigned_abs());
    let sc = sc as usize;
    if sc > 0 {
        while d.len() <= sc {
            d.insert(0, '0');
        }
        d.insert(d.len() - sc, '.');
    }
    if m < 0 {
        d.insert(0, '-');
    }
    d
}

/// A decimal number's text exactly ("-12.50", "3", "1e3" by way of a
/// double) as a mantissa and scale.
fn dec_parse(t: &str) -> Option<(i128, u8)> {
    let t = t.trim();
    let (neg, t) = match t.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, t.strip_prefix('+').unwrap_or(t)),
    };
    if t.is_empty() || t.contains(['e', 'E']) {
        let f: f64 = t.parse().ok()?;
        return dec_from_f64(if neg { -f } else { f });
    }
    let (int, frac) = t.split_once('.').unwrap_or((t, ""));
    if !(int.bytes().all(|c| c.is_ascii_digit()) && frac.bytes().all(|c| c.is_ascii_digit())) || (int.is_empty() && frac.is_empty()) {
        return None;
    }
    let frac = &frac[..frac.len().min(28)];
    let mut m: i128 = 0;
    for c in int.bytes().chain(frac.bytes()) {
        m = m.checked_mul(10)?.checked_add((c - b'0') as i128)?;
        if m > DEC_MAX {
            return None;
        }
    }
    Some((if neg { -m } else { m }, frac.len() as u8))
}

/// A double as a DECIMAL: its shortest exact text.
pub fn dec_from_f64(f: f64) -> Option<(i128, u8)> {
    if !f.is_finite() {
        return None;
    }
    let s = alloc::format!("{f}");
    if s.contains(['e', 'E']) {
        return None;
    }
    dec_parse(&s)
}

pub fn to_dec(v: &Val) -> Result<(i128, u8), u32> {
    let d = match v {
        Val::Dec(m, sc) => Some((*m, *sc)),
        Val::Cy(c) => Some((*c as i128, 4)),
        Val::Str(s) => {
            let a = ascii(s).ok_or(DISP_E_TYPEMISMATCH)?;
            let t = core::str::from_utf8(&a).map_err(|_| DISP_E_TYPEMISMATCH)?;
            match dec_parse(t) {
                Some(d) => Some(d),
                None => return to_dec(&to_number(v)?),
            }
        }
        _ => match to_number(v)? {
            Val::Int(i) => Some((i, 0)),
            Val::Float(f) => dec_from_f64(f),
            _ => None,
        },
    };
    match d {
        Some((m, sc)) if m.abs() <= DEC_MAX => Ok((m, sc)),
        _ => Err(DISP_E_OVERFLOW),
    }
}

/// Convert `v` to type `vt`: the new variant (owning what it holds).
pub fn convert(v: &Val, vt: u16) -> Result<Variant, u32> {
    // A string's value ends at a NUL, whatever length it has (Access
    // reads numbers out of buffers with old text behind them).
    if let (Val::Str(s), true) = (v, vt != VT_BSTR) {
        if let Some(n) = s.iter().position(|&c| c == 0) {
            return convert(&Val::Str(s[..n].to_vec()), vt);
        }
    }
    let mut out = Variant { vt, r: [0; 3], x: [0; crate::variant::X], val: 0 };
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
        VT_R8 => to_float(v)?.to_bits(),
        VT_DATE => match v {
            Val::Str(s) => crate::oledate::parse_date(s, 0)?.to_bits(),
            _ => {
                let f = to_float(v)?;
                if !crate::oledate::in_range(f) {
                    return Err(DISP_E_OVERFLOW);
                }
                f.to_bits()
            }
        },
        VT_CY => match v {
            Val::Cy(c) => *c as u64,
            Val::Dec(..) => {
                let (m, sc) = to_dec(v)?;
                let m = if sc > 4 { crate::varmath::div_even(m, 10i128.pow(sc as u32 - 4)) } else { m * 10i128.pow(4 - sc as u32) };
                i64::try_from(m).map_err(|_| DISP_E_OVERFLOW)? as u64
            }
            _ => {
                let f = to_float(v)? * 10000.0;
                if f.abs() >= 9.2e18 {
                    return Err(DISP_E_OVERFLOW);
                }
                round_even(f) as i64 as u64
            }
        },
        VT_DECIMAL => {
            let (m, sc) = to_dec(v)?;
            let neg = m < 0;
            let a = m.unsigned_abs();
            out.r = [sc as u16 | if neg { 0x8000 } else { 0 }, (a >> 64) as u16, (a >> 80) as u16];
            a as u64
        }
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
                unsafe { add_ref((*p) as usize) };
                *p as u64
            }
            Val::Empty => 0,
            _ => return Err(DISP_E_TYPEMISMATCH),
        },
        _ => return Err(DISP_E_BADVARTYPE),
    };
    Ok(out)
}

const VARIANT_ALPHABOOL: u32 = 2;
const VARIANT_LOCALBOOL: u32 = 16;

/// An object's default property (DISPID_VALUE, IDispatch::Invoke): the
/// caller clears it.
pub unsafe fn default_value(d: usize) -> Result<Variant, u32> {
    if d == 0 {
        return Err(DISP_E_TYPEMISMATCH);
    }
    let null = crate::com::Guid::NULL;
    let params = [0usize; 4];
    let mut v = Variant { vt: VT_EMPTY, r: [0; 3], x: [0; crate::variant::X], val: 0 };
    // DISPATCH_PROPERTYGET | DISPATCH_METHOD, as programs ask.
    let r = unsafe { crate::call_method(d, 6, &[0, &null as *const crate::com::Guid as usize, 0x400, 3, params.as_ptr() as usize, &mut v as *mut Variant as usize, 0, 0]) };
    if r != S_OK || v.vt == VT_DISPATCH {
        unsafe { VariantClear(&mut v) };
        return Err(DISP_E_TYPEMISMATCH);
    }
    Ok(v)
}

unsafe fn change_type(dst: *mut Variant, src: *const Variant, flags: u32, vt: u16) -> u32 {
    if dst.is_null() || src.is_null() {
        return E_INVALIDARG;
    }
    let s = match unsafe { deref(&*src) } {
        Ok(s) => s,
        Err(e) => return e,
    };
    // To the same type: a copy.
    if s.vt == vt {
        let mut c = Variant { vt: VT_EMPTY, r: [0; 3], x: [0; crate::variant::X], val: 0 };
        let r = unsafe { VariantCopy(&mut c, &s) };
        if r == S_OK {
            unsafe {
                let r = VariantClear(dst);
                if r != S_OK {
                    VariantClear(&mut c);
                    return r;
                }
                *dst = c;
            }
        }
        return r;
    }
    // An object's value is its default property's.
    if s.vt == VT_DISPATCH && vt != VT_UNKNOWN && vt != VT_EMPTY {
        let mut d = match unsafe { default_value(s.val as usize) } {
            Ok(d) => d,
            Err(e) => return e,
        };
        let r = unsafe { change_type(dst, &d, flags, vt) };
        unsafe { VariantClear(&mut d) };
        return r;
    }
    let mut new = match read(&s).and_then(|v| {
        // "-1" and "0", unless asked for words.
        if vt == VT_BSTR && flags & (VARIANT_ALPHABOOL | VARIANT_LOCALBOOL) == 0 {
            if let Val::Bool(b) = v {
                return convert(&Val::Int(-(b as i128)), vt);
            }
        }
        if let (VT_R4, VT_BSTR, Val::Float(f)) = (s.vt, vt, &v) {
            return convert(&Val::Str(wide(&float_text(*f, 7))), vt);
        }
        convert(&v, vt)
    }) {
        Ok(n) => n,
        Err(e) => return e,
    };
    unsafe {
        let r = VariantClear(dst);
        if r != S_OK {
            VariantClear(&mut new);
            return r;
        }
        *dst = new;
    }
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VariantChangeType(dst: *mut Variant, src: *const Variant, flags: u32, vt: u32) -> u32 {
    unsafe { change_type(dst, src, flags, vt as u16) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VariantChangeTypeEx(dst: *mut Variant, src: *const Variant, _lcid: u32, flags: u32, vt: u32) -> u32 {
    unsafe { change_type(dst, src, flags, vt as u16) }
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
pub unsafe fn var_from(src: Variant, vt: u16, out: *mut u8, size: usize) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let mut d = Variant { vt: VT_EMPTY, r: [0; 3], x: [0; crate::variant::X], val: 0 };
    let r = unsafe { change_type(&mut d, &src, VARIANT_ALPHABOOL, vt) };
    if r == S_OK {
        if vt == VT_DECIMAL {
            // A DECIMAL is the whole variant, its first word reserved and
            // left alone: Jet has the type in it already.
            unsafe { core::ptr::copy_nonoverlapping((&d as *const Variant as *const u8).add(2), out.add(2), 14) };
        } else {
            // The value moves to `out` (a BSTR with it: not cleared here).
            unsafe { core::ptr::copy_nonoverlapping(&d.val as *const u64 as *const u8, out, size) };
        }
    }
    r
}

/// A DECIMAL at `p` as a variant.
pub unsafe fn dec_variant(p: *const u8) -> Variant {
    let mut v = Variant { vt: VT_EMPTY, r: [0; 3], x: [0; crate::variant::X], val: 0 };
    if !p.is_null() {
        unsafe { core::ptr::copy_nonoverlapping(p, &mut v as *mut Variant as *mut u8, 16) };
        v.vt = VT_DECIMAL;
    }
    v
}

/// A string's value as `vt` (the string copied into a BSTR first).
unsafe fn var_from_str(s: *const u16, vt: u16, out: *mut u8, size: usize) -> u32 {
    if s.is_null() {
        return E_INVALIDARG;
    }
    let b = unsafe { crate::bstr::SysAllocString(s) };
    let r = unsafe { var_from(Variant { vt: VT_BSTR, r: [0; 3], x: [0; crate::variant::X], val: b as usize as u64 }, vt, out, size) };
    unsafe { crate::bstr::SysFreeString(b) };
    r
}

/// An object's value (its default property, DISPID_VALUE) as `vt`.
unsafe fn var_from_disp(d: usize, vt: u16, out: *mut u8, size: usize) -> u32 {
    unsafe { var_from(Variant { vt: VT_DISPATCH, r: [0; 3], x: [0; crate::variant::X], val: d as u64 }, vt, out, size) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI2FromUI1(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI1, r: [0; 3], x: [0; crate::variant::X], val: x as u8 as u64 }, VT_I2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI2FromI4(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I4, r: [0; 3], x: [0; crate::variant::X], val: x as u32 as u64 }, VT_I2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI2FromR4(x: f32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R4, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() as u64 }, VT_I2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI2FromR8(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R8, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() }, VT_I2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI2FromCy(x: i64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_CY, r: [0; 3], x: [0; crate::variant::X], val: x as u64 }, VT_I2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI2FromDate(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_DATE, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() }, VT_I2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI2FromStr(s: *const u16, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from_str(s, VT_I2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI2FromDisp(d: usize, _lcid: u32, out: *mut u8) -> u32 {
    unsafe { var_from_disp(d, VT_I2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI2FromBool(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_BOOL, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_I2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI4FromUI1(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI1, r: [0; 3], x: [0; crate::variant::X], val: x as u8 as u64 }, VT_I4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI4FromI2(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I2, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_I4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI4FromR4(x: f32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R4, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() as u64 }, VT_I4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI4FromR8(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R8, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() }, VT_I4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI4FromCy(x: i64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_CY, r: [0; 3], x: [0; crate::variant::X], val: x as u64 }, VT_I4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI4FromDate(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_DATE, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() }, VT_I4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI4FromDisp(d: usize, _lcid: u32, out: *mut u8) -> u32 {
    unsafe { var_from_disp(d, VT_I4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI4FromBool(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_BOOL, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_I4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR4FromUI1(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI1, r: [0; 3], x: [0; crate::variant::X], val: x as u8 as u64 }, VT_R4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR4FromI2(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I2, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_R4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR4FromI4(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I4, r: [0; 3], x: [0; crate::variant::X], val: x as u32 as u64 }, VT_R4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR4FromR8(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R8, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() }, VT_R4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR4FromCy(x: i64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_CY, r: [0; 3], x: [0; crate::variant::X], val: x as u64 }, VT_R4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR4FromDate(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_DATE, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() }, VT_R4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR4FromStr(s: *const u16, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from_str(s, VT_R4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR4FromDisp(d: usize, _lcid: u32, out: *mut u8) -> u32 {
    unsafe { var_from_disp(d, VT_R4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR4FromBool(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_BOOL, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_R4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR8FromUI1(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI1, r: [0; 3], x: [0; crate::variant::X], val: x as u8 as u64 }, VT_R8, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR8FromI2(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I2, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_R8, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR8FromI4(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I4, r: [0; 3], x: [0; crate::variant::X], val: x as u32 as u64 }, VT_R8, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR8FromR4(x: f32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R4, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() as u64 }, VT_R8, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR8FromCy(x: i64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_CY, r: [0; 3], x: [0; crate::variant::X], val: x as u64 }, VT_R8, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR8FromDate(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_DATE, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() }, VT_R8, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR8FromStr(s: *const u16, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from_str(s, VT_R8, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR8FromDisp(d: usize, _lcid: u32, out: *mut u8) -> u32 {
    unsafe { var_from_disp(d, VT_R8, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR8FromBool(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_BOOL, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_R8, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDateFromUI1(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI1, r: [0; 3], x: [0; crate::variant::X], val: x as u8 as u64 }, VT_DATE, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDateFromI2(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I2, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_DATE, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDateFromI4(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I4, r: [0; 3], x: [0; crate::variant::X], val: x as u32 as u64 }, VT_DATE, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDateFromR4(x: f32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R4, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() as u64 }, VT_DATE, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDateFromR8(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R8, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() }, VT_DATE, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDateFromCy(x: i64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_CY, r: [0; 3], x: [0; crate::variant::X], val: x as u64 }, VT_DATE, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDateFromStr(s: *const u16, _lcid: u32, flags: u32, out: *mut u8) -> u32 {
    if s.is_null() || out.is_null() {
        return DISP_E_TYPEMISMATCH;
    }
    match crate::oledate::parse_date(unsafe { crate::wstr(s) }, flags) {
        Ok(d) => {
            unsafe { (out as *mut f64).write_unaligned(d) };
            S_OK
        }
        Err(e) => e,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDateFromDisp(d: usize, _lcid: u32, out: *mut u8) -> u32 {
    unsafe { var_from_disp(d, VT_DATE, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDateFromBool(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_BOOL, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_DATE, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCyFromUI1(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI1, r: [0; 3], x: [0; crate::variant::X], val: x as u8 as u64 }, VT_CY, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCyFromI2(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I2, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_CY, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCyFromI4(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I4, r: [0; 3], x: [0; crate::variant::X], val: x as u32 as u64 }, VT_CY, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCyFromR4(x: f32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R4, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() as u64 }, VT_CY, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCyFromR8(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R8, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() }, VT_CY, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCyFromDate(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_DATE, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() }, VT_CY, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCyFromStr(s: *const u16, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from_str(s, VT_CY, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCyFromDisp(d: usize, _lcid: u32, out: *mut u8) -> u32 {
    unsafe { var_from_disp(d, VT_CY, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCyFromBool(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_BOOL, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_CY, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBstrFromUI1(x: u32, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI1, r: [0; 3], x: [0; crate::variant::X], val: x as u8 as u64 }, VT_BSTR, out, PTR) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBstrFromI2(x: u32, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I2, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_BSTR, out, PTR) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBstrFromI4(x: i32, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I4, r: [0; 3], x: [0; crate::variant::X], val: x as u32 as u64 }, VT_BSTR, out, PTR) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBstrFromR4(x: f32, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R4, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() as u64 }, VT_BSTR, out, PTR) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBstrFromR8(x: f64, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R8, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() }, VT_BSTR, out, PTR) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBstrFromCy(x: i64, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_CY, r: [0; 3], x: [0; crate::variant::X], val: x as u64 }, VT_BSTR, out, PTR) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBstrFromDate(x: f64, _lcid: u32, flags: u32, out: *mut u8) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let Some(t) = crate::oledate::date_text(x, flags) else { return E_INVALIDARG };
    let b = bstr::from_slice(&t);
    unsafe { (out as *mut *mut u16).write_unaligned(b) };
    if b.is_null() { E_OUTOFMEMORY } else { S_OK }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBstrFromDisp(d: usize, _lcid: u32, out: *mut u8) -> u32 {
    unsafe { var_from_disp(d, VT_BSTR, out, PTR) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBstrFromBool(x: u32, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_BOOL, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_BSTR, out, PTR) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBoolFromUI1(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI1, r: [0; 3], x: [0; crate::variant::X], val: x as u8 as u64 }, VT_BOOL, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBoolFromI2(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I2, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_BOOL, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBoolFromI4(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I4, r: [0; 3], x: [0; crate::variant::X], val: x as u32 as u64 }, VT_BOOL, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBoolFromR4(x: f32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R4, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() as u64 }, VT_BOOL, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBoolFromR8(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R8, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() }, VT_BOOL, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBoolFromDate(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_DATE, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() }, VT_BOOL, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBoolFromCy(x: i64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_CY, r: [0; 3], x: [0; crate::variant::X], val: x as u64 }, VT_BOOL, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBoolFromStr(s: *const u16, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from_str(s, VT_BOOL, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBoolFromDisp(d: usize, _lcid: u32, out: *mut u8) -> u32 {
    unsafe { var_from_disp(d, VT_BOOL, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI1FromI2(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I2, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_UI1, out, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI1FromI4(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I4, r: [0; 3], x: [0; crate::variant::X], val: x as u32 as u64 }, VT_UI1, out, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI1FromR4(x: f32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R4, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() as u64 }, VT_UI1, out, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI1FromR8(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R8, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() }, VT_UI1, out, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI1FromCy(x: i64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_CY, r: [0; 3], x: [0; crate::variant::X], val: x as u64 }, VT_UI1, out, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI1FromDate(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_DATE, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() }, VT_UI1, out, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI1FromStr(s: *const u16, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from_str(s, VT_UI1, out, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI1FromDisp(d: usize, _lcid: u32, out: *mut u8) -> u32 {
    unsafe { var_from_disp(d, VT_UI1, out, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI1FromBool(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_BOOL, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_UI1, out, 1) }
}

// ---- The conversions to and from VT_I1, VT_UI2, VT_UI4 and VT_DECIMAL
// (OLEAUT32 2.20's numbers 190-282; Jet 4 and OLE DB import them).

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDecFromUI1(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI1, r: [0; 3], x: [0; crate::variant::X], val: x as u8 as u64 }, VT_DECIMAL, out, 16) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDecFromI2(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I2, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_DECIMAL, out, 16) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDecFromI4(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I4, r: [0; 3], x: [0; crate::variant::X], val: x as u32 as u64 }, VT_DECIMAL, out, 16) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDecFromR4(x: f32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R4, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() as u64 }, VT_DECIMAL, out, 16) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDecFromR8(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R8, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() }, VT_DECIMAL, out, 16) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDecFromDate(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_DATE, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() }, VT_DECIMAL, out, 16) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDecFromCy(x: i64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_CY, r: [0; 3], x: [0; crate::variant::X], val: x as u64 }, VT_DECIMAL, out, 16) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDecFromStr(s: *const u16, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from_str(s, VT_DECIMAL, out, 16) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDecFromDisp(d: usize, _lcid: u32, out: *mut u8) -> u32 {
    unsafe { var_from_disp(d, VT_DECIMAL, out, 16) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDecFromBool(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_BOOL, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_DECIMAL, out, 16) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI2FromI1(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I1, r: [0; 3], x: [0; crate::variant::X], val: x as u8 as u64 }, VT_I2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI2FromUI2(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI2, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_I2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI2FromUI4(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI4, r: [0; 3], x: [0; crate::variant::X], val: x as u64 }, VT_I2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI2FromDec(x: *const u8, out: *mut u8) -> u32 {
    unsafe { var_from(dec_variant(x), VT_I2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI4FromI1(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I1, r: [0; 3], x: [0; crate::variant::X], val: x as u8 as u64 }, VT_I4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI4FromUI2(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI2, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_I4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI4FromUI4(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI4, r: [0; 3], x: [0; crate::variant::X], val: x as u64 }, VT_I4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI4FromDec(x: *const u8, out: *mut u8) -> u32 {
    unsafe { var_from(dec_variant(x), VT_I4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR4FromI1(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I1, r: [0; 3], x: [0; crate::variant::X], val: x as u8 as u64 }, VT_R4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR4FromUI2(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI2, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_R4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR4FromUI4(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI4, r: [0; 3], x: [0; crate::variant::X], val: x as u64 }, VT_R4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR4FromDec(x: *const u8, out: *mut u8) -> u32 {
    unsafe { var_from(dec_variant(x), VT_R4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR8FromI1(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I1, r: [0; 3], x: [0; crate::variant::X], val: x as u8 as u64 }, VT_R8, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR8FromUI2(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI2, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_R8, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR8FromUI4(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI4, r: [0; 3], x: [0; crate::variant::X], val: x as u64 }, VT_R8, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR8FromDec(x: *const u8, out: *mut u8) -> u32 {
    unsafe { var_from(dec_variant(x), VT_R8, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDateFromI1(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I1, r: [0; 3], x: [0; crate::variant::X], val: x as u8 as u64 }, VT_DATE, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDateFromUI2(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI2, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_DATE, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDateFromUI4(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI4, r: [0; 3], x: [0; crate::variant::X], val: x as u64 }, VT_DATE, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDateFromDec(x: *const u8, out: *mut u8) -> u32 {
    unsafe { var_from(dec_variant(x), VT_DATE, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCyFromI1(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I1, r: [0; 3], x: [0; crate::variant::X], val: x as u8 as u64 }, VT_CY, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCyFromUI2(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI2, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_CY, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCyFromUI4(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI4, r: [0; 3], x: [0; crate::variant::X], val: x as u64 }, VT_CY, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCyFromDec(x: *const u8, out: *mut u8) -> u32 {
    unsafe { var_from(dec_variant(x), VT_CY, out, 8) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBstrFromI1(x: i32, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I1, r: [0; 3], x: [0; crate::variant::X], val: x as u8 as u64 }, VT_BSTR, out, PTR) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBstrFromUI2(x: u32, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI2, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_BSTR, out, PTR) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBstrFromUI4(x: u32, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI4, r: [0; 3], x: [0; crate::variant::X], val: x as u64 }, VT_BSTR, out, PTR) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBstrFromDec(x: *const u8, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from(dec_variant(x), VT_BSTR, out, PTR) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBoolFromI1(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I1, r: [0; 3], x: [0; crate::variant::X], val: x as u8 as u64 }, VT_BOOL, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBoolFromUI2(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI2, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_BOOL, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBoolFromUI4(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI4, r: [0; 3], x: [0; crate::variant::X], val: x as u64 }, VT_BOOL, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBoolFromDec(x: *const u8, out: *mut u8) -> u32 {
    unsafe { var_from(dec_variant(x), VT_BOOL, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI1FromI1(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I1, r: [0; 3], x: [0; crate::variant::X], val: x as u8 as u64 }, VT_UI1, out, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI1FromUI2(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI2, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_UI1, out, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI1FromUI4(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI4, r: [0; 3], x: [0; crate::variant::X], val: x as u64 }, VT_UI1, out, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI1FromDec(x: *const u8, out: *mut u8) -> u32 {
    unsafe { var_from(dec_variant(x), VT_UI1, out, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDecFromI1(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I1, r: [0; 3], x: [0; crate::variant::X], val: x as u8 as u64 }, VT_DECIMAL, out, 16) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDecFromUI2(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI2, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_DECIMAL, out, 16) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDecFromUI4(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI4, r: [0; 3], x: [0; crate::variant::X], val: x as u64 }, VT_DECIMAL, out, 16) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI1FromUI1(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI1, r: [0; 3], x: [0; crate::variant::X], val: x as u8 as u64 }, VT_I1, out, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI1FromI2(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I2, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_I1, out, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI1FromI4(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I4, r: [0; 3], x: [0; crate::variant::X], val: x as u32 as u64 }, VT_I1, out, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI1FromR4(x: f32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R4, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() as u64 }, VT_I1, out, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI1FromR8(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R8, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() }, VT_I1, out, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI1FromDate(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_DATE, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() }, VT_I1, out, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI1FromCy(x: i64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_CY, r: [0; 3], x: [0; crate::variant::X], val: x as u64 }, VT_I1, out, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI1FromStr(s: *const u16, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from_str(s, VT_I1, out, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI1FromDisp(d: usize, _lcid: u32, out: *mut u8) -> u32 {
    unsafe { var_from_disp(d, VT_I1, out, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI1FromBool(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_BOOL, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_I1, out, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI1FromUI2(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI2, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_I1, out, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI1FromUI4(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI4, r: [0; 3], x: [0; crate::variant::X], val: x as u64 }, VT_I1, out, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarI1FromDec(x: *const u8, out: *mut u8) -> u32 {
    unsafe { var_from(dec_variant(x), VT_I1, out, 1) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI2FromUI1(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI1, r: [0; 3], x: [0; crate::variant::X], val: x as u8 as u64 }, VT_UI2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI2FromI2(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I2, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_UI2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI2FromI4(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I4, r: [0; 3], x: [0; crate::variant::X], val: x as u32 as u64 }, VT_UI2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI2FromR4(x: f32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R4, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() as u64 }, VT_UI2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI2FromR8(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R8, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() }, VT_UI2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI2FromDate(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_DATE, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() }, VT_UI2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI2FromCy(x: i64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_CY, r: [0; 3], x: [0; crate::variant::X], val: x as u64 }, VT_UI2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI2FromStr(s: *const u16, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from_str(s, VT_UI2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI2FromDisp(d: usize, _lcid: u32, out: *mut u8) -> u32 {
    unsafe { var_from_disp(d, VT_UI2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI2FromBool(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_BOOL, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_UI2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI2FromI1(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I1, r: [0; 3], x: [0; crate::variant::X], val: x as u8 as u64 }, VT_UI2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI2FromUI4(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI4, r: [0; 3], x: [0; crate::variant::X], val: x as u64 }, VT_UI2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI2FromDec(x: *const u8, out: *mut u8) -> u32 {
    unsafe { var_from(dec_variant(x), VT_UI2, out, 2) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI4FromUI1(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI1, r: [0; 3], x: [0; crate::variant::X], val: x as u8 as u64 }, VT_UI4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI4FromI2(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I2, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_UI4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI4FromI4(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I4, r: [0; 3], x: [0; crate::variant::X], val: x as u32 as u64 }, VT_UI4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI4FromR4(x: f32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R4, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() as u64 }, VT_UI4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI4FromR8(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_R8, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() }, VT_UI4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI4FromDate(x: f64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_DATE, r: [0; 3], x: [0; crate::variant::X], val: x.to_bits() }, VT_UI4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI4FromCy(x: i64, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_CY, r: [0; 3], x: [0; crate::variant::X], val: x as u64 }, VT_UI4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI4FromDisp(d: usize, _lcid: u32, out: *mut u8) -> u32 {
    unsafe { var_from_disp(d, VT_UI4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI4FromBool(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_BOOL, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_UI4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI4FromI1(x: i32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_I1, r: [0; 3], x: [0; crate::variant::X], val: x as u8 as u64 }, VT_UI4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI4FromUI2(x: u32, out: *mut u8) -> u32 {
    unsafe { var_from(Variant { vt: VT_UI2, r: [0; 3], x: [0; crate::variant::X], val: x as u16 as u64 }, VT_UI4, out, 4) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarUI4FromDec(x: *const u8, out: *mut u8) -> u32 {
    unsafe { var_from(dec_variant(x), VT_UI4, out, 4) }
}

/// ClearCustData: a CUSTDATA's items (GUID and VARIANT each) cleared and
/// freed.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ClearCustData(cd: *mut [usize; 2]) {
    if cd.is_null() {
        return;
    }
    let [n, items] = unsafe { *cd };
    if items != 0 {
        for i in 0..n as u32 as usize {
            unsafe { VariantClear((items + i * at(32, 40) + 16) as *mut Variant) };
        }
        crate::com::CoTaskMemFree(items as *mut u8);
    }
    unsafe { *cd = [0, 0] };
}

// ---- The NDR user-marshal routines MIDL proxies call. BSTRs: an aligned
// header (characters, bytes or 0xffffffff for NULL, characters again)
// and the characters. VARIANTs and SAFEARRAYs go between processes by
// rs2's own proxies (wire.rs); a MIDL proxy's call with one raises
// RPC_S_CANNOT_SUPPORT.

const RPC_S_CANNOT_SUPPORT: u32 = 1764;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.RaiseException"]
    fn RaiseException(code: u32, flags: u32, n: u32, args: *const usize);
}

fn align4(n: u32) -> u32 {
    (n + 3) & !3
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn BSTR_UserSize(_flags: *mut u32, start: u32, b: *const *mut u16) -> u32 {
    let bytes = if b.is_null() || unsafe { *b }.is_null() { 0 } else { unsafe { bstr::byte_len(*b) } };
    align4(start) + 12 + (bytes + 1) / 2 * 2
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn BSTR_UserMarshal(_flags: *mut u32, buf: *mut u8, b: *const *mut u16) -> *mut u8 {
    let p = ((buf as usize + 3) & !3) as *mut u8;
    let s = if b.is_null() { core::ptr::null_mut() } else { unsafe { *b } };
    let bytes = if s.is_null() { 0 } else { unsafe { bstr::byte_len(s) } };
    let chars = (bytes + 1) / 2;
    unsafe {
        let h = p as *mut u32;
        *h = chars;
        *h.add(1) = if s.is_null() { u32::MAX } else { bytes };
        *h.add(2) = chars;
        if !s.is_null() {
            core::ptr::copy_nonoverlapping(s as *const u8, p.add(12), chars as usize * 2);
        }
        p.add(12 + chars as usize * 2)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn BSTR_UserUnmarshal(_flags: *mut u32, buf: *mut u8, b: *mut *mut u16) -> *mut u8 {
    let p = ((buf as usize + 3) & !3) as *mut u8;
    unsafe {
        let h = p as *const u32;
        let chars = *h.add(2);
        let bytes = *h.add(1);
        if !b.is_null() {
            if !(*b).is_null() {
                bstr::SysFreeString(*b);
            }
            *b = if bytes == u32::MAX { core::ptr::null_mut() } else { bstr::alloc_bytes(p.add(12), bytes) };
        }
        p.add(12 + chars as usize * 2)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn BSTR_UserFree(_flags: *mut u32, b: *mut *mut u16) {
    if !b.is_null() && !unsafe { *b }.is_null() {
        unsafe {
            bstr::SysFreeString(*b);
            *b = core::ptr::null_mut();
        }
    }
}

fn cannot_marshal() -> ! {
    unsafe { RaiseException(RPC_S_CANNOT_SUPPORT, 1, 0, core::ptr::null()) };
    loop {}
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn VARIANT_UserSize(_flags: *mut u32, _start: u32, _v: *const Variant) -> u32 {
    cannot_marshal()
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn VARIANT_UserMarshal(_flags: *mut u32, _buf: *mut u8, _v: *const Variant) -> *mut u8 {
    cannot_marshal()
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn VARIANT_UserUnmarshal(_flags: *mut u32, _buf: *mut u8, _v: *mut Variant) -> *mut u8 {
    cannot_marshal()
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VARIANT_UserFree(_flags: *mut u32, v: *mut Variant) {
    unsafe { VariantClear(v) };
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LPSAFEARRAY_UserSize(_flags: *mut u32, _start: u32, _a: *const usize) -> u32 {
    cannot_marshal()
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LPSAFEARRAY_UserMarshal(_flags: *mut u32, _buf: *mut u8, _a: *const usize) -> *mut u8 {
    cannot_marshal()
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn LPSAFEARRAY_UserUnmarshal(_flags: *mut u32, _buf: *mut u8, _a: *mut usize) -> *mut u8 {
    cannot_marshal()
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LPSAFEARRAY_UserFree(_flags: *mut u32, a: *mut *mut safearray::SafeArray) {
    if !a.is_null() && !unsafe { *a }.is_null() {
        unsafe {
            safearray::SafeArrayDestroy(*a);
            *a = core::ptr::null_mut();
        }
    }
}

// ---- VarParseNumFromStr and VarNumFromParseNum: a number's text as
// digits and a power of ten (NUMPARSE), then as the smallest type
// allowed that holds it.

const NUMPRS_LEADING_WHITE: u32 = 0x1;
const NUMPRS_TRAILING_WHITE: u32 = 0x2;
const NUMPRS_LEADING_PLUS: u32 = 0x4;
const NUMPRS_LEADING_MINUS: u32 = 0x10;
const NUMPRS_HEX_OCT: u32 = 0x40;
const NUMPRS_DECIMAL: u32 = 0x100;
const NUMPRS_THOUSANDS: u32 = 0x200;
const NUMPRS_EXPONENT: u32 = 0x800;
const NUMPRS_USE_ALL: u32 = 0x1000;
const NUMPRS_NEG: u32 = 0x1_0000;
const NUMPRS_INEXACT: u32 = 0x2_0000;

/// NUMPARSE.
#[repr(C)]
pub struct NumParse {
    c_dig: i32,
    in_flags: u32,
    out_flags: u32,
    cch_used: i32,
    base_shift: i32,
    pwr10: i32,
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarParseNumFromStr(s: *const u16, _lcid: u32, _flags: u32, np: *mut NumParse, dig: *mut u8) -> u32 {
    if s.is_null() || np.is_null() || dig.is_null() {
        return E_INVALIDARG;
    }
    let np = unsafe { &mut *np };
    let text: &[u16] = unsafe {
        let mut n = 0;
        while *s.add(n) != 0 {
            n += 1;
        }
        core::slice::from_raw_parts(s, n)
    };
    let fl = np.in_flags;
    let max = np.c_dig.max(0) as usize;
    let (mut out, mut i, mut n, mut pwr, mut shift) = (0u32, 0usize, 0usize, 0i32, 0i32);
    let at = |i: usize| text.get(i).copied().unwrap_or(0);
    let white = |c: u16| c == b' ' as u16 || c == 9;
    if fl & NUMPRS_LEADING_WHITE != 0 && white(at(i)) {
        out |= NUMPRS_LEADING_WHITE;
        while white(at(i)) {
            i += 1;
        }
    }
    if fl & NUMPRS_LEADING_PLUS != 0 && at(i) == b'+' as u16 {
        out |= NUMPRS_LEADING_PLUS;
        i += 1;
    } else if fl & NUMPRS_LEADING_MINUS != 0 && at(i) == b'-' as u16 {
        out |= NUMPRS_LEADING_MINUS | NUMPRS_NEG;
        i += 1;
    }
    let mut any = false;
    let push = |d: u8, frac: bool, n: &mut usize, pwr: &mut i32, out: &mut u32| {
        if *n == 0 && d == 0 && shift == 0 {
            if frac {
                *pwr -= 1;
            }
            return;
        }
        if *n < max {
            unsafe { *dig.add(*n) = d };
            *n += 1;
            if frac {
                *pwr -= 1;
            }
        } else {
            *out |= NUMPRS_INEXACT;
            if !frac {
                *pwr += 1;
            }
        }
    };
    if fl & NUMPRS_HEX_OCT != 0 && at(i) == b'&' as u16 && matches!(at(i + 1) | 0x20, 0x68 | 0x6f) {
        shift = if at(i + 1) | 0x20 == 0x68 { 4 } else { 3 };
        out |= NUMPRS_HEX_OCT;
        i += 2;
        loop {
            let c = at(i);
            let d = match c {
                0x30..=0x37 => c - 0x30,
                0x38..=0x39 if shift == 4 => c - 0x30,
                _ if shift == 4 && (0x61..=0x66).contains(&(c | 0x20)) => (c | 0x20) - 0x61 + 10,
                _ => break,
            } as u8;
            any = true;
            if !(n == 0 && d == 0) && n < max {
                unsafe { *dig.add(n) = d };
                n += 1;
            }
            i += 1;
        }
    } else {
        loop {
            let c = at(i);
            if (0x30..=0x39).contains(&c) {
                any = true;
                push((c - 0x30) as u8, false, &mut n, &mut pwr, &mut out);
            } else if c == b',' as u16 && fl & NUMPRS_THOUSANDS != 0 && any {
                out |= NUMPRS_THOUSANDS;
            } else {
                break;
            }
            i += 1;
        }
        if fl & NUMPRS_DECIMAL != 0 && at(i) == b'.' as u16 {
            out |= NUMPRS_DECIMAL;
            i += 1;
            while (0x30..=0x39).contains(&at(i)) {
                any = true;
                push((at(i) - 0x30) as u8, true, &mut n, &mut pwr, &mut out);
                i += 1;
            }
        }
        if any && fl & NUMPRS_EXPONENT != 0 && at(i) | 0x20 == b'e' as u16 {
            let mut j = i + 1;
            let neg = at(j) == b'-' as u16;
            if neg || at(j) == b'+' as u16 {
                j += 1;
            }
            if (0x30..=0x39).contains(&at(j)) {
                let mut e = 0i32;
                while (0x30..=0x39).contains(&at(j)) {
                    e = (e * 10 + (at(j) - 0x30) as i32).min(100_000);
                    j += 1;
                }
                pwr += if neg { -e } else { e };
                out |= NUMPRS_EXPONENT;
                i = j;
            }
        }
    }
    if !any {
        return DISP_E_TYPEMISMATCH;
    }
    // Trailing zeros of the digits go into the power.
    while shift == 0 && n > 1 && unsafe { *dig.add(n - 1) } == 0 {
        n -= 1;
        pwr += 1;
    }
    if fl & NUMPRS_TRAILING_WHITE != 0 && white(at(i)) {
        out |= NUMPRS_TRAILING_WHITE;
        while white(at(i)) {
            i += 1;
        }
    }
    if fl & NUMPRS_USE_ALL != 0 && i < text.len() {
        return DISP_E_TYPEMISMATCH;
    }
    np.c_dig = n as i32;
    np.out_flags = out;
    np.cch_used = i as i32;
    np.base_shift = shift;
    np.pwr10 = pwr;
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarNumFromParseNum(np: *const NumParse, dig: *const u8, bits: u32, out: *mut Variant) -> u32 {
    if np.is_null() || dig.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let np = unsafe { &*np };
    let digits = unsafe { core::slice::from_raw_parts(dig, np.c_dig.max(0) as usize) };
    let neg = np.out_flags & NUMPRS_NEG != 0;
    let base: i128 = if np.base_shift > 0 { 1 << np.base_shift } else { 10 };
    let mut m: i128 = 0;
    let mut big = false;
    for &d in digits {
        match m.checked_mul(base).and_then(|v| v.checked_add(d as i128)) {
            Some(v) if v < 1 << 100 => m = v,
            _ => big = true,
        }
    }
    let bit = |vt: u16| bits & (1 << vt) != 0;
    // A whole number: the first integer type allowed that holds it.
    let mut whole = None;
    if !big && np.pwr10 >= 0 && np.pwr10 < 30 {
        if let Some(v) = m.checked_mul(10i128.pow(np.pwr10 as u32)) {
            whole = Some(if neg { -v } else { v });
        }
    }
    if let Some(v) = whole {
        let types: [(u16, i128, i128); 8] = [
            (VT_I1, i8::MIN as i128, i8::MAX as i128),
            (VT_UI1, 0, u8::MAX as i128),
            (VT_I2, i16::MIN as i128, i16::MAX as i128),
            (VT_UI2, 0, u16::MAX as i128),
            (VT_I4, i32::MIN as i128, i32::MAX as i128),
            (VT_UI4, 0, u32::MAX as i128),
            (VT_I8, i64::MIN as i128, i64::MAX as i128),
            (VT_UI8, 0, u64::MAX as i128),
        ];
        for (vt, lo, hi) in types {
            if bit(vt) && (lo..=hi).contains(&v) {
                let val = match vt {
                    VT_I1 | VT_UI1 => v as u8 as u64,
                    VT_I2 | VT_UI2 => v as u16 as u64,
                    VT_I4 | VT_UI4 => v as u32 as u64,
                    _ => v as u64,
                };
                unsafe { *out = Variant { vt, r: [0; 3], x: [0; crate::variant::X], val } };
                return S_OK;
            }
        }
    }
    let f = {
        let mut x = 0f64;
        for &d in digits {
            x = x * base as f64 + d as f64;
        }
        let x = x * pow10(np.pwr10);
        if neg { -x } else { x }
    };
    if bit(VT_R8) || bit(VT_DATE) {
        let vt = if bit(VT_R8) { VT_R8 } else { VT_DATE };
        unsafe { *out = Variant { vt, r: [0; 3], x: [0; crate::variant::X], val: f.to_bits() } };
        return S_OK;
    }
    if bit(VT_R4) && f.abs() <= f32::MAX as f64 {
        unsafe { *out = Variant { vt: VT_R4, r: [0; 3], x: [0; crate::variant::X], val: (f as f32).to_bits() as u64 } };
        return S_OK;
    }
    if bit(VT_CY) && f.abs() < 9.2e14 {
        unsafe { *out = Variant { vt: VT_CY, r: [0; 3], x: [0; crate::variant::X], val: round_even(f * 10000.0) as i64 as u64 } };
        return S_OK;
    }
    if bit(VT_DECIMAL) && !big && np.base_shift == 0 {
        let (mut mm, mut sc) = (if neg { -m } else { m }, -np.pwr10);
        while sc < 0 {
            match mm.checked_mul(10) {
                Some(v) if v.abs() <= DEC_MAX => mm = v,
                _ => return DISP_E_OVERFLOW,
            }
            sc += 1;
        }
        while sc > 28 {
            mm /= 10;
            sc -= 1;
        }
        if let Ok(v) = convert(&Val::Dec(mm, sc as u8), VT_DECIMAL) {
            unsafe { *out = v };
            return S_OK;
        }
    }
    DISP_E_OVERFLOW
}

pub fn pow10(e: i32) -> f64 {
    let mut x = 1.0;
    let mut k = e.unsigned_abs().min(400);
    let mut b = 10.0f64;
    while k > 0 {
        if k & 1 != 0 {
            x *= b;
        }
        b *= b;
        k >>= 1;
    }
    if e < 0 { 1.0 / x } else { x }
}
