//! Arithmetic, logic and comparison on VARIANTs (VarAdd ... VarCmp),
//! CURRENCY, DECIMAL and string operands: what Visual Basic's operators
//! (VBE6, Jet's expression service) are made of.
//!
//! The result's type follows Visual Basic's rules: the more precise of
//! the two (Byte, Integer, Long, Single, Double, Currency, Decimal; Date
//! above them all), a string counting as a Double, Boolean and Empty as
//! an Integer; a whole number too big for its type goes to the next.

use alloc::vec::Vec;

use crate::variant::*;
use crate::{bstr, wstr, E_INVALIDARG, S_OK};

pub const DISP_E_DIVBYZERO: u32 = 0x8002_0012;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.CompareStringW"]
    fn CompareStringW(lcid: u32, flags: u32, a: *const u16, na: i32, b: *const u16, nb: i32) -> i32;
}

/// A type's class, least precise first.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug)]
enum K {
    Byte,
    Int,
    Long,
    Big,
    Single,
    Double,
    Cy,
    Dec,
    Date,
}

fn class(vt: u16) -> Result<K, u32> {
    Ok(match vt {
        VT_UI1 => K::Byte,
        VT_EMPTY | VT_I1 | VT_I2 | VT_BOOL => K::Int,
        VT_UI2 | VT_I4 | VT_UI4 | VT_INT | VT_UINT => K::Long,
        VT_I8 | VT_UI8 => K::Big,
        VT_R4 => K::Single,
        VT_R8 | VT_BSTR => K::Double,
        VT_CY => K::Cy,
        VT_DECIMAL => K::Dec,
        VT_DATE => K::Date,
        VT_ERROR | VT_DISPATCH | VT_UNKNOWN => return Err(DISP_E_TYPEMISMATCH),
        _ => return Err(DISP_E_BADVARTYPE),
    })
}

fn float(vt: u16, f: f64) -> Result<Variant, u32> {
    if !f.is_finite() {
        return Err(DISP_E_OVERFLOW);
    }
    if vt == VT_R4 {
        if f.abs() > f32::MAX as f64 {
            return Ok(val(VT_R8, f.to_bits()));
        }
        return Ok(val(VT_R4, (f as f32).to_bits() as u64));
    }
    Ok(val(vt, f.to_bits()))
}

fn val(vt: u16, v: u64) -> Variant {
    Variant { vt, r: [0; 3], x: [0; crate::variant::X], val: v }
}

/// A whole result in the smallest of its class and those above that
/// holds it.
fn whole(k: K, i: i128) -> Result<Variant, u32> {
    if k <= K::Byte && (0..=255).contains(&i) {
        return Ok(val(VT_UI1, i as u64));
    }
    if k <= K::Int && i16::try_from(i).is_ok() {
        return Ok(val(VT_I2, i as i16 as u16 as u64));
    }
    if k <= K::Long && i32::try_from(i).is_ok() {
        return Ok(val(VT_I4, i as i32 as u32 as u64));
    }
    if k == K::Big && i64::try_from(i).is_ok() {
        return Ok(val(VT_I8, i as i64 as u64));
    }
    float(VT_R8, i as f64)
}

fn cy(i: Option<i128>) -> Result<Variant, u32> {
    match i.and_then(|i| i64::try_from(i).ok()) {
        Some(i) => Ok(val(VT_CY, i as u64)),
        None => Err(DISP_E_OVERFLOW),
    }
}

fn dec(d: Option<(i128, u8)>) -> Result<Variant, u32> {
    let (m, s) = d.ok_or(DISP_E_OVERFLOW)?;
    convert(&Val::Dec(m, s), VT_DECIMAL)
}

fn to_cy(v: &Val) -> Result<i128, u32> {
    Ok(convert(v, VT_CY)?.val as i64 as i128)
}

/// `n / d` rounded to even.
pub fn div_even(n: i128, d: i128) -> i128 {
    let (q, r) = (n / d, n % d);
    let twice = r.unsigned_abs() * 2;
    let up = twice > d.unsigned_abs() || (twice == d.unsigned_abs() && q % 2 != 0);
    if up { q + if (n < 0) != (d < 0) { -1 } else { 1 } } else { q }
}

// DECIMALs: a mantissa of at most 96 bits and a scale.

/// Bring a mantissa and its scale into a DECIMAL's range.
fn dec_fit(mut m: i128, mut s: i32) -> Option<(i128, u8)> {
    while s < 0 {
        m = m.checked_mul(10)?;
        s += 1;
    }
    while (m.abs() > DEC_MAX || s > 28) && s > 0 {
        m = div_even(m, 10);
        s -= 1;
    }
    (m.abs() <= DEC_MAX).then_some((m, s as u8))
}

/// Two DECIMALs at one scale (the smaller one loses digits that no
/// DECIMAL could hold beside the larger).
fn dec_align(a: (i128, u8), b: (i128, u8)) -> (i128, i128, u8) {
    let ((mut ma, mut sa), (mut mb, mut sb)) = (a, b);
    const ROOM: i128 = i128::MAX / 20;
    while sa < sb && ma.abs() < ROOM {
        ma *= 10;
        sa += 1;
    }
    while sb < sa && mb.abs() < ROOM {
        mb *= 10;
        sb += 1;
    }
    while sa > sb {
        ma = div_even(ma, 10);
        sa -= 1;
    }
    while sb > sa {
        mb = div_even(mb, 10);
        sb -= 1;
    }
    (ma, mb, sa)
}

fn dec_add(a: (i128, u8), b: (i128, u8)) -> Option<(i128, u8)> {
    let (x, y, s) = dec_align(a, b);
    dec_fit(x + y, s as i32)
}

fn dec_mul(a: (i128, u8), b: (i128, u8)) -> Option<(i128, u8)> {
    // 96 x 96 bits in 32-bit limbs.
    let neg = (a.0 < 0) != (b.0 < 0);
    let (x, y) = (a.0.unsigned_abs(), b.0.unsigned_abs());
    let limb = |v: u128, i: usize| (v >> (32 * i)) as u32 as u64;
    let mut l = [0u32; 6];
    for i in 0..3 {
        let mut carry = 0u64;
        for j in 0..3 {
            let t = limb(x, i) * limb(y, j) + l[i + j] as u64 + carry;
            l[i + j] = t as u32;
            carry = t >> 32;
        }
        l[i + 3] = carry as u32;
    }
    let mut s = a.1 as i32 + b.1 as i32;
    let (mut last, mut sticky) = (0u32, false);
    while (l[3] | l[4] | l[5]) != 0 || s > 28 {
        if s == 0 {
            return None;
        }
        sticky |= last != 0;
        let mut rem = 0u64;
        for d in l.iter_mut().rev() {
            let t = rem << 32 | *d as u64;
            *d = (t / 10) as u32;
            rem = t % 10;
        }
        last = rem as u32;
        s -= 1;
    }
    let mut m = l[0] as i128 | (l[1] as i128) << 32 | (l[2] as i128) << 64;
    if last > 5 || (last == 5 && (sticky || m & 1 == 1)) {
        m += 1;
    }
    dec_fit(if neg { -m } else { m }, s)
}

fn dec_div(a: (i128, u8), b: (i128, u8)) -> Result<(i128, u8), u32> {
    if b.0 == 0 {
        return Err(DISP_E_DIVBYZERO);
    }
    let neg = (a.0 < 0) != (b.0 < 0);
    let (n, d) = (a.0.abs(), b.0.abs());
    let (mut q, mut r) = (n / d, n % d);
    let mut s = a.1 as i32 - b.1 as i32;
    while (r != 0 || s < 0) && s < 28 {
        let next = q * 10 + r * 10 / d;
        if next > DEC_MAX {
            if s < 0 {
                return Err(DISP_E_OVERFLOW);
            }
            break;
        }
        q = next;
        r = r * 10 % d;
        s += 1;
    }
    if r * 2 > d || (r * 2 == d && q % 2 != 0) {
        q += 1;
    }
    // No zeros at the end that the division made.
    while s > 0 && q % 10 == 0 {
        q /= 10;
        s -= 1;
    }
    dec_fit(if neg { -q } else { q }, s).ok_or(DISP_E_OVERFLOW)
}

fn dec_cmp(a: (i128, u8), b: (i128, u8)) -> core::cmp::Ordering {
    let (x, y, _) = dec_align(a, b);
    x.cmp(&y)
}

/// The two operands' values: None when one is Null.
unsafe fn operands(l: *const Variant, r: *const Variant) -> Result<(Operand, Operand), u32> {
    if l.is_null() || r.is_null() {
        return Err(E_INVALIDARG);
    }
    unsafe { Ok((operand(&*l)?, operand(&*r)?)) }
}

/// An operand: its type and value (an object's: its default property's).
struct Operand {
    vt: u16,
    v: Val,
}

unsafe fn operand(v: &Variant) -> Result<Operand, u32> {
    let mut d = unsafe { deref(v)? };
    let mut own = false;
    if d.vt == VT_DISPATCH {
        d = unsafe { default_value(d.val as usize)? };
        own = true;
    }
    let r = read(&d).map(|v| Operand { vt: d.vt, v });
    if own {
        unsafe { VariantClear(&mut d) };
    }
    r
}

/// Put a result (or its error) out.
unsafe fn give(out: *mut Variant, r: Result<Variant, u32>) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    match r {
        Ok(v) => {
            unsafe { *out = v };
            S_OK
        }
        Err(e) => {
            unsafe { (*out).vt = VT_EMPTY };
            e
        }
    }
}

const NULL: Variant = Variant { vt: VT_NULL, r: [0; 3], x: [0; crate::variant::X], val: 0 };

#[derive(Clone, Copy, PartialEq)]
enum Op {
    Add,
    Sub,
    Mul,
}

unsafe fn arith(op: Op, l: *const Variant, r: *const Variant) -> Result<Variant, u32> {
    let (a, b) = unsafe { operands(l, r)? };
    if a.vt == VT_NULL || b.vt == VT_NULL {
        return Ok(NULL);
    }
    if op == Op::Add && a.vt == VT_BSTR && b.vt == VT_BSTR {
        return concat(&a, &b);
    }
    let (ka, kb) = (class(a.vt)?, class(b.vt)?);
    let mut k = ka.max(kb);
    // Single with a Long is more than a Single holds.
    if k == K::Single && matches!(ka.min(kb), K::Long | K::Big) {
        k = K::Double;
    }
    if op == Op::Mul && (k == K::Date || (k == K::Cy && ka.min(kb) == K::Double)) {
        k = K::Double;
    }
    if op == Op::Sub && ka == K::Date && kb == K::Date {
        k = K::Double;
    }
    match k {
        K::Byte | K::Int | K::Long | K::Big => {
            let (x, y) = (to_int(&a.v, i64::MIN as i128, u64::MAX as i128)?, to_int(&b.v, i64::MIN as i128, u64::MAX as i128)?);
            whole(k, match op {
                Op::Add => x + y,
                Op::Sub => x - y,
                Op::Mul => x * y,
            })
        }
        K::Cy => {
            let (x, y) = (to_cy(&a.v)?, to_cy(&b.v)?);
            cy(Some(match op {
                Op::Add => x + y,
                Op::Sub => x - y,
                Op::Mul => div_even(x * y, 10000),
            }))
        }
        K::Dec => {
            let (x, y) = (to_dec(&a.v)?, to_dec(&b.v)?);
            dec(match op {
                Op::Add => dec_add(x, y),
                Op::Sub => dec_add(x, (-y.0, y.1)),
                Op::Mul => dec_mul(x, y),
            })
        }
        K::Single | K::Double | K::Date => {
            let (x, y) = (to_float(&a.v)?, to_float(&b.v)?);
            let f = match op {
                Op::Add => x + y,
                Op::Sub => x - y,
                Op::Mul => x * y,
            };
            float(
                match k {
                    K::Single => VT_R4,
                    K::Date => VT_DATE,
                    _ => VT_R8,
                },
                f,
            )
        }
    }
}

fn concat(a: &Operand, b: &Operand) -> Result<Variant, u32> {
    let text = |o: &Operand| match o.vt {
        VT_NULL => Ok(Vec::new()),
        _ => to_string(&o.v),
    };
    let mut s = text(a)?;
    s.extend(text(b)?);
    let p = bstr::from_slice(&s);
    if p.is_null() { Err(crate::E_OUTOFMEMORY) } else { Ok(val(VT_BSTR, p as usize as u64)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarAdd(l: *const Variant, r: *const Variant, out: *mut Variant) -> u32 {
    unsafe { give(out, arith(Op::Add, l, r)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarSub(l: *const Variant, r: *const Variant, out: *mut Variant) -> u32 {
    unsafe { give(out, arith(Op::Sub, l, r)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarMul(l: *const Variant, r: *const Variant, out: *mut Variant) -> u32 {
    unsafe { give(out, arith(Op::Mul, l, r)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCat(l: *const Variant, r: *const Variant, out: *mut Variant) -> u32 {
    let res = unsafe { operands(l, r) }.and_then(|(a, b)| if a.vt == VT_NULL && b.vt == VT_NULL { Ok(NULL) } else { concat(&a, &b) });
    unsafe { give(out, res) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDiv(l: *const Variant, r: *const Variant, out: *mut Variant) -> u32 {
    let f = || -> Result<Variant, u32> {
        let (a, b) = unsafe { operands(l, r)? };
        if a.vt == VT_NULL || b.vt == VT_NULL {
            return Ok(NULL);
        }
        let (ka, kb) = (class(a.vt)?, class(b.vt)?);
        if ka.max(kb) == K::Dec {
            return dec_div(to_dec(&a.v)?, to_dec(&b.v)?).and_then(|d| dec(Some(d)));
        }
        let (x, y) = (to_float(&a.v)?, to_float(&b.v)?);
        if y == 0.0 {
            return Err(if x == 0.0 { DISP_E_OVERFLOW } else { DISP_E_DIVBYZERO });
        }
        let single = ka.max(kb) == K::Single && ka.min(kb) != K::Long && ka.min(kb) != K::Big;
        float(if single { VT_R4 } else { VT_R8 }, x / y)
    };
    unsafe { give(out, f()) }
}

/// The operands of `\` and Mod: whole numbers, and the result's class.
unsafe fn whole_pair(l: *const Variant, r: *const Variant) -> Result<Option<(i128, i128, K)>, u32> {
    let (a, b) = unsafe { operands(l, r)? };
    if a.vt == VT_NULL || b.vt == VT_NULL {
        return Ok(None);
    }
    let k = match class(a.vt)?.max(class(b.vt)?) {
        k if k <= K::Big => k,
        _ => K::Long,
    };
    let (lo, hi) = if k == K::Big { (i64::MIN as i128, u64::MAX as i128) } else { (i32::MIN as i128, u32::MAX as i128) };
    let (x, y) = (to_int(&a.v, lo, hi)?, to_int(&b.v, lo, hi)?);
    if y == 0 {
        return Err(DISP_E_DIVBYZERO);
    }
    Ok(Some((x, y, k)))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarIdiv(l: *const Variant, r: *const Variant, out: *mut Variant) -> u32 {
    let res = unsafe { whole_pair(l, r) }.and_then(|p| p.map_or(Ok(NULL), |(x, y, k)| whole(k, x / y)));
    unsafe { give(out, res) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarMod(l: *const Variant, r: *const Variant, out: *mut Variant) -> u32 {
    let res = unsafe { whole_pair(l, r) }.and_then(|p| p.map_or(Ok(NULL), |(x, y, k)| whole(k, x % y)));
    unsafe { give(out, res) }
}

macro_rules! x87_exp2 {
    () => {
        // 2 to the st(0): the whole part by FSCALE, the rest by F2XM1.
        concat!("fld st(0)\n", "frndint\n", "fsub st(1), st(0)\n", "fxch st(1)\n", "f2xm1\n", "fld1\n", "faddp st(1), st(0)\n", "fscale\n", "fstp st(1)\n")
    };
}

/// x to the y (as VB has it: an error for a root of a negative number
/// or a negative power of 0).
fn power(x: f64, y: f64) -> Result<f64, u32> {
    if y == 0.0 {
        return Ok(1.0);
    }
    if x == 0.0 {
        return if y < 0.0 { Err(DISP_E_DIVBYZERO) } else { Ok(0.0) };
    }
    let int = trunc(y) == y;
    if x < 0.0 && !int {
        return Err(E_INVALIDARG);
    }
    if int && y.abs() <= 64.0 {
        let (mut n, mut b, mut r) = (y.abs() as u32, x, 1.0f64);
        while n > 0 {
            if n & 1 == 1 {
                r *= b;
            }
            b *= b;
            n >>= 1;
        }
        return Ok(if y < 0.0 { 1.0 / r } else { r });
    }
    let mut v = x.abs();
    unsafe {
        core::arch::asm!(
            "fld qword ptr [{q}]",
            "fld qword ptr [{p}]",
            "fyl2x",
            x87_exp2!(),
            "fstp qword ptr [{p}]",
            p = in(reg) &mut v,
            q = in(reg) &y,
            out("st(0)") _, out("st(1)") _, out("st(2)") _, out("st(3)") _,
            out("st(4)") _, out("st(5)") _, out("st(6)") _, out("st(7)") _,
        )
    };
    Ok(if x < 0.0 && y.abs() < 9e15 && (y as i64) % 2 != 0 { -v } else { v })
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarPow(l: *const Variant, r: *const Variant, out: *mut Variant) -> u32 {
    let f = || -> Result<Variant, u32> {
        let (a, b) = unsafe { operands(l, r)? };
        if a.vt == VT_NULL || b.vt == VT_NULL {
            return Ok(NULL);
        }
        float(VT_R8, power(to_float(&a.v)?, to_float(&b.v)?)?)
    };
    unsafe { give(out, f()) }
}

#[derive(Clone, Copy, PartialEq)]
enum Logic {
    And,
    Or,
    Xor,
    Eqv,
    Imp,
}

unsafe fn logic(op: Logic, l: *const Variant, r: *const Variant) -> Result<Variant, u32> {
    let (a, b) = unsafe { operands(l, r)? };
    let bits = |o: &Operand| to_int(&o.v, i64::MIN as i128, u64::MAX as i128).map(|i| i as i64);
    let (na, nb) = (a.vt == VT_NULL, b.vt == VT_NULL);
    let copy = |o: &Operand| -> Result<Variant, u32> {
        match o.vt {
            VT_BOOL | VT_UI1 | VT_I2 | VT_I4 | VT_I8 => convert(&o.v, o.vt),
            VT_EMPTY => Ok(val(VT_I2, 0)),
            _ => convert(&o.v, VT_I4),
        }
    };
    if na || nb {
        if na && nb {
            return Ok(NULL);
        }
        // What the other operand settles alone.
        let o = if na { &b } else { &a };
        let x = bits(o)?;
        return match op {
            Logic::And if x == 0 => copy(o),
            Logic::Or if x != 0 => copy(o),
            Logic::Imp if na && x != 0 => copy(o),
            Logic::Imp if nb && x == 0 => Ok(if o.vt == VT_BOOL { val(VT_BOOL, 0xffff) } else { val(VT_I2, 0xffff) }),
            _ => Ok(NULL),
        };
    }
    let (ka, kb) = (class(a.vt)?, class(b.vt)?);
    let (x, y) = (bits(&a)?, bits(&b)?);
    let z = match op {
        Logic::And => x & y,
        Logic::Or => x | y,
        Logic::Xor => x ^ y,
        Logic::Eqv => !(x ^ y),
        Logic::Imp => !x | y,
    };
    Ok(match ka.max(kb) {
        _ if a.vt == VT_BOOL && b.vt == VT_BOOL => val(VT_BOOL, z as u16 as u64),
        K::Byte => val(VT_UI1, z as u8 as u64),
        K::Int => val(VT_I2, z as u16 as u64),
        K::Big => val(VT_I8, z as u64),
        _ => {
            if i32::try_from(x).is_err() || i32::try_from(y).is_err() {
                return Err(DISP_E_OVERFLOW);
            }
            val(VT_I4, z as u32 as u64)
        }
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarAnd(l: *const Variant, r: *const Variant, out: *mut Variant) -> u32 {
    unsafe { give(out, logic(Logic::And, l, r)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarOr(l: *const Variant, r: *const Variant, out: *mut Variant) -> u32 {
    unsafe { give(out, logic(Logic::Or, l, r)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarXor(l: *const Variant, r: *const Variant, out: *mut Variant) -> u32 {
    unsafe { give(out, logic(Logic::Xor, l, r)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarEqv(l: *const Variant, r: *const Variant, out: *mut Variant) -> u32 {
    unsafe { give(out, logic(Logic::Eqv, l, r)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarImp(l: *const Variant, r: *const Variant, out: *mut Variant) -> u32 {
    unsafe { give(out, logic(Logic::Imp, l, r)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarNot(v: *const Variant, out: *mut Variant) -> u32 {
    let f = || -> Result<Variant, u32> {
        let o = one(v)?;
        if o.vt == VT_NULL {
            return Ok(NULL);
        }
        let z = |lo, hi| to_int(&o.v, lo, hi).map(|i| !(i as i64));
        Ok(match o.vt {
            VT_BOOL => val(VT_BOOL, z(-1, 0)? as u16 as u64),
            VT_UI1 => val(VT_UI1, z(0, 255)? as u8 as u64),
            VT_EMPTY | VT_I1 | VT_I2 => val(VT_I2, z(i16::MIN as i128, i16::MAX as i128)? as u16 as u64),
            VT_I8 | VT_UI8 => val(o.vt, z(i64::MIN as i128, u64::MAX as i128)? as u64),
            _ => {
                class(o.vt)?;
                val(VT_I4, z(i32::MIN as i128, u32::MAX as i128)? as u32 as u64)
            }
        })
    };
    unsafe { give(out, f()) }
}

fn one(v: *const Variant) -> Result<Operand, u32> {
    if v.is_null() { Err(E_INVALIDARG) } else { unsafe { operand(&*v) } }
}

#[derive(Clone, Copy, PartialEq)]
enum Un {
    Neg,
    Abs,
    Fix,
    Int,
    Round(i32),
}

fn floor(f: f64) -> f64 {
    let t = trunc(f);
    if t > f { t - 1.0 } else { t }
}

/// Keep `n` decimals, halves to even (as VB's Round).
fn round_to(f: f64, n: i32) -> f64 {
    if n > 15 || f.abs() >= 1e15 {
        return f;
    }
    // By its decimal digits: 2.675 is a half although its double is not.
    match dec_from_f64(f) {
        Some((m, s)) if s as i32 > n => {
            let m = div_even(m, 10i128.pow(s as u32 - n as u32));
            m as f64 / pow10(n)
        }
        _ => f,
    }
}

fn scaled(op: Un, m: i128, s: u32) -> (i128, u32) {
    let p = 10i128.pow(s);
    match op {
        Un::Neg => (-m, s),
        Un::Abs => (m.abs(), s),
        Un::Fix => (m / p, 0),
        Un::Int => (m.div_euclid(p), 0),
        Un::Round(n) if (n as u32) < s => (div_even(m, 10i128.pow(s - n as u32)), n as u32),
        Un::Round(_) => (m, s),
    }
}

fn unary(op: Un, v: *const Variant) -> Result<Variant, u32> {
    let o = one(v)?;
    if o.vt == VT_NULL {
        return Ok(NULL);
    }
    if let Un::Round(n) = op {
        if n < 0 {
            return Err(E_INVALIDARG);
        }
    }
    let k = class(o.vt)?;
    match k {
        K::Byte | K::Int | K::Long | K::Big => {
            let i = to_int(&o.v, i64::MIN as i128, u64::MAX as i128)?;
            let i = match op {
                Un::Neg => -i,
                Un::Abs => i.abs(),
                _ => i,
            };
            // (A Byte's negative is an Integer.)
            whole(if k == K::Byte && op == Un::Neg { K::Int } else { k }, i)
        }
        K::Cy => {
            let (m, s) = scaled(op, to_cy(&o.v)?, 4);
            cy(Some(m * 10i128.pow(4 - s)))
        }
        K::Dec => {
            let (m, s) = to_dec(&o.v)?;
            let (m, s) = scaled(op, m, s as u32);
            dec(Some((m, s as u8)))
        }
        K::Single | K::Double | K::Date => {
            let f = to_float(&o.v)?;
            float(
                if o.vt == VT_BSTR { VT_R8 } else { o.vt },
                match op {
                    Un::Neg => -f,
                    Un::Abs => f.abs(),
                    Un::Fix => trunc(f),
                    Un::Int => floor(f),
                    Un::Round(n) => round_to(f, n),
                },
            )
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarNeg(v: *const Variant, out: *mut Variant) -> u32 {
    unsafe { give(out, unary(Un::Neg, v)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarAbs(v: *const Variant, out: *mut Variant) -> u32 {
    unsafe { give(out, unary(Un::Abs, v)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarFix(v: *const Variant, out: *mut Variant) -> u32 {
    unsafe { give(out, unary(Un::Fix, v)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarInt(v: *const Variant, out: *mut Variant) -> u32 {
    unsafe { give(out, unary(Un::Int, v)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarRound(v: *const Variant, n: i32, out: *mut Variant) -> u32 {
    unsafe { give(out, unary(Un::Round(n), v)) }
}

// ---- Comparison: VARCMP_LT, EQ, GT and NULL.

const CMP_NULL: u32 = 3;

fn ord(o: core::cmp::Ordering) -> u32 {
    (o as i32 + 1) as u32
}

fn ordf(a: f64, b: f64) -> u32 {
    a.partial_cmp(&b).map_or(CMP_NULL, ord)
}

/// Two strings as VarBstrCmp has it: by their words with no locale (and
/// no flags), else as CompareString.
fn cmp_text(a: &[u16], b: &[u16], lcid: u32, flags: u32) -> u32 {
    if lcid == 0 && flags == 0 {
        return ord(a.cmp(b));
    }
    if a.is_empty() || b.is_empty() {
        return ord(a.len().cmp(&b.len()));
    }
    match unsafe { CompareStringW(lcid, flags, a.as_ptr(), a.len() as i32, b.as_ptr(), b.len() as i32) } {
        0 => E_INVALIDARG,
        n => n as u32 - 1,
    }
}

/// VarCmp. A vt with 0x8000 is a "hard" type (a typed variable, not a
/// Variant): a string is then taken as a number beside one.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCmp(l: *const Variant, r: *const Variant, lcid: u32, flags: u32) -> u32 {
    const HARD: u16 = 0x8000;
    if l.is_null() || r.is_null() {
        return E_INVALIDARG;
    }
    let (mut lv, mut rv) = unsafe { (*l, *r) };
    let hard = (lv.vt | rv.vt) & HARD != 0;
    lv.vt &= !HARD;
    rv.vt &= !HARD;
    let f = || -> Result<u32, u32> {
        let (a, b) = unsafe { operands(&lv, &rv)? };
        if a.vt == VT_NULL || b.vt == VT_NULL {
            return Ok(CMP_NULL);
        }
        match (a.vt == VT_BSTR, b.vt == VT_BSTR) {
            (true, true) => return Ok(cmp_text(&to_string(&a.v)?, &to_string(&b.v)?, lcid, flags)),
            (true, false) if b.vt == VT_EMPTY => return Ok(cmp_text(&to_string(&a.v)?, &[], lcid, flags)),
            (false, true) if a.vt == VT_EMPTY => return Ok(cmp_text(&[], &to_string(&b.v)?, lcid, flags)),
            // Between Variants a string is above any number.
            (true, false) if !hard => return Ok(ord(core::cmp::Ordering::Greater)),
            (false, true) if !hard => return Ok(ord(core::cmp::Ordering::Less)),
            _ => {}
        }
        let (ka, kb) = (class(a.vt)?, class(b.vt)?);
        Ok(match ka.max(kb) {
            K::Byte | K::Int | K::Long | K::Big => {
                let x = |v: &Val| to_int(v, i64::MIN as i128, u64::MAX as i128);
                ord(x(&a.v)?.cmp(&x(&b.v)?))
            }
            K::Cy | K::Dec => ord(dec_cmp(to_dec(&a.v)?, to_dec(&b.v)?)),
            // A Single beside a Double: as Singles.
            K::Double if ka.min(kb) == K::Single => ordf(to_float(&a.v)? as f32 as f64, to_float(&b.v)? as f32 as f64),
            _ => ordf(to_float(&a.v)?, to_float(&b.v)?),
        })
    };
    f().unwrap_or_else(|e| e)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBstrCmp(l: *const u16, r: *const u16, lcid: u32, flags: u32) -> u32 {
    unsafe { cmp_text(bstr::chars(l), bstr::chars(r), lcid, flags) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBstrCat(l: *const u16, r: *const u16, out: *mut *mut u16) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    unsafe {
        // (By bytes: a BSTR can hold an odd number of them.)
        let (nl, nr) = (bstr::byte_len(l), bstr::byte_len(r));
        let p = bstr::alloc_bytes(core::ptr::null(), nl + nr);
        if p.is_null() {
            return crate::E_OUTOFMEMORY;
        }
        core::ptr::copy_nonoverlapping(l as *const u8, p as *mut u8, nl as usize);
        core::ptr::copy_nonoverlapping(r as *const u8, (p as *mut u8).add(nl as usize), nr as usize);
        *out = p;
    }
    S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR4CmpR8(a: f32, b: f64) -> u32 {
    ordf(a as f64, b as f32 as f64)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR8Pow(a: f64, b: f64, out: *mut f64) -> u32 {
    match power(a, b) {
        Ok(f) if f.is_finite() && !out.is_null() => {
            unsafe { *out = f };
            S_OK
        }
        Ok(_) => DISP_E_OVERFLOW,
        Err(e) => e,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarR8Round(f: f64, n: i32, out: *mut f64) -> u32 {
    if n < 0 || out.is_null() {
        return E_INVALIDARG;
    }
    unsafe { *out = round_to(f, n) };
    S_OK
}

// ---- CURRENCY (1/10000ths in 64 bits).

unsafe fn give_cy(v: i128, out: *mut i64) -> u32 {
    match i64::try_from(v) {
        Ok(v) if !out.is_null() => {
            unsafe { *out = v };
            S_OK
        }
        Ok(_) => E_INVALIDARG,
        Err(_) => DISP_E_OVERFLOW,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCyAdd(a: i64, b: i64, out: *mut i64) -> u32 {
    unsafe { give_cy(a as i128 + b as i128, out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCySub(a: i64, b: i64, out: *mut i64) -> u32 {
    unsafe { give_cy(a as i128 - b as i128, out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCyMul(a: i64, b: i64, out: *mut i64) -> u32 {
    unsafe { give_cy(div_even(a as i128 * b as i128, 10000), out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCyMulI4(a: i64, b: i32, out: *mut i64) -> u32 {
    unsafe { give_cy(a as i128 * b as i128, out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCyMulI8(a: i64, b: i64, out: *mut i64) -> u32 {
    unsafe { give_cy(a as i128 * b as i128, out) }
}

unsafe fn cy_un(op: Un, a: i64, out: *mut i64) -> u32 {
    let (m, s) = scaled(op, a as i128, 4);
    unsafe { give_cy(m * 10i128.pow(4 - s), out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCyAbs(a: i64, out: *mut i64) -> u32 {
    unsafe { cy_un(Un::Abs, a, out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCyFix(a: i64, out: *mut i64) -> u32 {
    unsafe { cy_un(Un::Fix, a, out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCyInt(a: i64, out: *mut i64) -> u32 {
    unsafe { cy_un(Un::Int, a, out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCyNeg(a: i64, out: *mut i64) -> u32 {
    unsafe { cy_un(Un::Neg, a, out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCyRound(a: i64, n: i32, out: *mut i64) -> u32 {
    if n < 0 {
        return E_INVALIDARG;
    }
    unsafe { cy_un(Un::Round(n), a, out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCyCmp(a: i64, b: i64) -> u32 {
    ord(a.cmp(&b))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarCyCmpR8(a: i64, b: f64) -> u32 {
    ordf(a as f64 / 10000.0, b)
}

// ---- DECIMAL.

unsafe fn get_dec(p: *const u8) -> Result<(i128, u8), u32> {
    if p.is_null() {
        return Err(E_INVALIDARG);
    }
    to_dec(&read(&unsafe { dec_variant(p) })?)
}

unsafe fn put_dec(r: Result<(i128, u8), u32>, out: *mut u8) -> u32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    match r.and_then(|d| dec(Some(d))) {
        Ok(v) => {
            unsafe {
                // (The reserved first word is left alone.)
                core::ptr::copy_nonoverlapping((&v as *const Variant as *const u8).add(2), out.add(2), 14);
            }
            S_OK
        }
        Err(e) => e,
    }
}

macro_rules! dec_two {
    ($name:ident, $f:expr) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "stdcall" fn $name(a: *const u8, b: *const u8, out: *mut u8) -> u32 {
            let f: fn((i128, u8), (i128, u8)) -> Result<(i128, u8), u32> = $f;
            unsafe { put_dec(get_dec(a).and_then(|a| f(a, get_dec(b)?)), out) }
        }
    };
}

dec_two!(VarDecAdd, |a, b| dec_add(a, b).ok_or(DISP_E_OVERFLOW));
dec_two!(VarDecSub, |a, b| dec_add(a, (-b.0, b.1)).ok_or(DISP_E_OVERFLOW));
dec_two!(VarDecMul, |a, b| dec_mul(a, b).ok_or(DISP_E_OVERFLOW));
dec_two!(VarDecDiv, dec_div);

unsafe fn dec_un(op: Un, a: *const u8, out: *mut u8) -> u32 {
    let r = unsafe { get_dec(a) }.map(|(m, s)| {
        let (m, s) = scaled(op, m, s as u32);
        (m, s as u8)
    });
    unsafe { put_dec(r, out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDecAbs(a: *const u8, out: *mut u8) -> u32 {
    unsafe { dec_un(Un::Abs, a, out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDecFix(a: *const u8, out: *mut u8) -> u32 {
    unsafe { dec_un(Un::Fix, a, out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDecInt(a: *const u8, out: *mut u8) -> u32 {
    unsafe { dec_un(Un::Int, a, out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDecNeg(a: *const u8, out: *mut u8) -> u32 {
    unsafe { dec_un(Un::Neg, a, out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDecRound(a: *const u8, n: i32, out: *mut u8) -> u32 {
    if n < 0 {
        return E_INVALIDARG;
    }
    unsafe { dec_un(Un::Round(n), a, out) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDecCmp(a: *const u8, b: *const u8) -> u32 {
    match unsafe { (get_dec(a), get_dec(b)) } {
        (Ok(a), Ok(b)) => ord(dec_cmp(a, b)),
        (Err(e), _) | (_, Err(e)) => e,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarDecCmpR8(a: *const u8, b: f64) -> u32 {
    match unsafe { get_dec(a) } {
        Ok((m, s)) => match dec_from_f64(b) {
            Some(b) => ord(dec_cmp((m, s), b)),
            None => ordf(m as f64 / pow10(s as i32), b),
        },
        Err(e) => e,
    }
}

// ---- 64-bit integers to and from the other types, by number.

macro_rules! from_i8 {
    ($($name:ident $src:ident $vt:ident $n:expr;)*) => {$(
        #[unsafe(no_mangle)]
        pub unsafe extern "stdcall" fn $name(x: i64, out: *mut u8) -> u32 {
            unsafe { var_from(val($src, x as u64), $vt, out, $n) }
        }
    )*};
}

from_i8! {
    VarI2FromI8 VT_I8 VT_I2 2; VarI2FromUI8 VT_UI8 VT_I2 2;
    VarI4FromI8 VT_I8 VT_I4 4; VarI4FromUI8 VT_UI8 VT_I4 4;
    VarR4FromI8 VT_I8 VT_R4 4; VarR4FromUI8 VT_UI8 VT_R4 4;
    VarR8FromI8 VT_I8 VT_R8 8; VarR8FromUI8 VT_UI8 VT_R8 8;
    VarDateFromI8 VT_I8 VT_DATE 8; VarDateFromUI8 VT_UI8 VT_DATE 8;
    VarCyFromI8 VT_I8 VT_CY 8; VarCyFromUI8 VT_UI8 VT_CY 8;
    VarBoolFromI8 VT_I8 VT_BOOL 2; VarBoolFromUI8 VT_UI8 VT_BOOL 2;
    VarUI1FromI8 VT_I8 VT_UI1 1; VarUI1FromUI8 VT_UI8 VT_UI1 1;
    VarDecFromI8 VT_I8 VT_DECIMAL 16; VarDecFromUI8 VT_UI8 VT_DECIMAL 16;
    VarI1FromI8 VT_I8 VT_I1 1; VarI1FromUI8 VT_UI8 VT_I1 1;
    VarUI2FromI8 VT_I8 VT_UI2 2; VarUI2FromUI8 VT_UI8 VT_UI2 2;
    VarUI4FromI8 VT_I8 VT_UI4 4; VarUI4FromUI8 VT_UI8 VT_UI4 4;
    VarI8FromUI8 VT_UI8 VT_I8 8; VarUI8FromI8 VT_I8 VT_UI8 8;
    VarI8FromCy VT_CY VT_I8 8; VarUI8FromCy VT_CY VT_UI8 8;
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBstrFromI8(x: i64, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from(val(VT_I8, x as u64), VT_BSTR, out, crate::PTR) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn VarBstrFromUI8(x: u64, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
    unsafe { var_from(val(VT_UI8, x), VT_BSTR, out, crate::PTR) }
}

/// The 64-bit integer of a 4-byte argument (`$conv` gives its VARIANT).
macro_rules! to_i8 {
    ($($a:ident $b:ident $vt:ident $ty:ty, $conv:expr;)*) => {$(
        #[unsafe(no_mangle)]
        pub unsafe extern "stdcall" fn $a(x: $ty, out: *mut u8) -> u32 {
            let c: fn($ty) -> u64 = $conv;
            unsafe { var_from(val($vt, c(x)), VT_I8, out, 8) }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "stdcall" fn $b(x: $ty, out: *mut u8) -> u32 {
            let c: fn($ty) -> u64 = $conv;
            unsafe { var_from(val($vt, c(x)), VT_UI8, out, 8) }
        }
    )*};
}

to_i8! {
    VarI8FromUI1 VarUI8FromUI1 VT_UI1 u32, |x| x as u8 as u64;
    VarI8FromI2 VarUI8FromI2 VT_I2 u32, |x| x as u16 as u64;
    VarI8FromR4 VarUI8FromR4 VT_R4 f32, |x| x.to_bits() as u64;
    VarI8FromR8 VarUI8FromR8 VT_R8 f64, |x| x.to_bits();
    VarI8FromDate VarUI8FromDate VT_DATE f64, |x| x.to_bits();
    VarI8FromBool VarUI8FromBool VT_BOOL u32, |x| x as u16 as u64;
    VarI8FromI1 VarUI8FromI1 VT_I1 u32, |x| x as u8 as u64;
    VarI8FromUI2 VarUI8FromUI2 VT_UI2 u32, |x| x as u16 as u64;
    VarI8FromUI4 VarUI8FromUI4 VT_UI4 u32, |x| x as u64;
}

macro_rules! to_i8_text {
    ($s:ident $d:ident $m:ident $vt:ident) => {
        #[unsafe(no_mangle)]
        pub unsafe extern "stdcall" fn $s(s: *const u16, _lcid: u32, _flags: u32, out: *mut u8) -> u32 {
            if s.is_null() {
                return DISP_E_TYPEMISMATCH;
            }
            unsafe { give_value(convert(&Val::Str(wstr(s).to_vec()), $vt), out) }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "stdcall" fn $d(d: u32, _lcid: u32, out: *mut u8) -> u32 {
            unsafe { var_from(val(VT_DISPATCH, d as u64), $vt, out, 8) }
        }
        #[unsafe(no_mangle)]
        pub unsafe extern "stdcall" fn $m(p: *const u8, out: *mut u8) -> u32 {
            unsafe { var_from(dec_variant(p), $vt, out, 8) }
        }
    };
}

to_i8_text!(VarI8FromStr VarI8FromDisp VarI8FromDec VT_I8);
to_i8_text!(VarUI8FromStr VarUI8FromDisp VarUI8FromDec VT_UI8);

unsafe fn give_value(r: Result<Variant, u32>, out: *mut u8) -> u32 {
    match r {
        Ok(v) if !out.is_null() => {
            unsafe { (out as *mut u64).write_unaligned(v.val) };
            S_OK
        }
        Ok(_) => E_INVALIDARG,
        Err(e) => e,
    }
}
