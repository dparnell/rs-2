//! C99's single precision functions, by way of the double ones, and the
//! rest of its double ones (fdim, logb, ilogb, remquo, scalbln, lgamma,
//! tgamma, nan). (Written out: the exports are taken from this text.)

use crate::math::*;

/// A float as a double. LLVM knows these functions by their names: seeing
/// that trunc's argument is a float and its result made one, it calls
/// truncf instead, which here would be itself.
fn wide(x: f32) -> f64 {
    core::hint::black_box(x as f64)
}

#[unsafe(no_mangle)]
pub extern "C" fn acosf(x: f32) -> f32 {
    acos(wide(x)) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn acoshf(x: f32) -> f32 {
    acosh(wide(x)) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn asinf(x: f32) -> f32 {
    asin(wide(x)) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn asinhf(x: f32) -> f32 {
    asinh(wide(x)) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn atanf(x: f32) -> f32 {
    atan(wide(x)) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn atanhf(x: f32) -> f32 {
    atanh(wide(x)) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn cbrtf(x: f32) -> f32 {
    cbrt(wide(x)) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn coshf(x: f32) -> f32 {
    cosh(wide(x)) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn erff(x: f32) -> f32 {
    erf(wide(x)) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn erfcf(x: f32) -> f32 {
    erfc(wide(x)) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn exp2f(x: f32) -> f32 {
    exp2(wide(x)) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn expm1f(x: f32) -> f32 {
    expm1(wide(x)) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn log10f(x: f32) -> f32 {
    log10(wide(x)) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn log1pf(x: f32) -> f32 {
    log1p(wide(x)) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn sinhf(x: f32) -> f32 {
    sinh(wide(x)) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn tanhf(x: f32) -> f32 {
    tanh(wide(x)) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn truncf(x: f32) -> f32 {
    trunc(wide(x)) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn rintf(x: f32) -> f32 {
    rint(wide(x)) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn nearbyintf(x: f32) -> f32 {
    nearbyint(wide(x)) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn logbf(x: f32) -> f32 {
    logb(wide(x)) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn lgammaf(x: f32) -> f32 {
    lgamma(wide(x)) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn tgammaf(x: f32) -> f32 {
    tgamma(wide(x)) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn fabsf(x: f32) -> f32 {
    f32::from_bits(x.to_bits() & 0x7fff_ffff)
}

#[unsafe(no_mangle)]
pub extern "C" fn copysignf(x: f32, y: f32) -> f32 {
    f32::from_bits(x.to_bits() & 0x7fff_ffff | y.to_bits() & 0x8000_0000)
}

#[unsafe(no_mangle)]
pub extern "C" fn hypotf(x: f32, y: f32) -> f32 {
    hypot(wide(x), y as f64) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn remainderf(x: f32, y: f32) -> f32 {
    remainder(wide(x), y as f64) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn fmaf(x: f32, y: f32, z: f32) -> f32 {
    // (The product is exact.)
    (x as f64 * y as f64 + z as f64) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn fmaxf(x: f32, y: f32) -> f32 {
    fmax(wide(x), y as f64) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn fminf(x: f32, y: f32) -> f32 {
    fmin(wide(x), y as f64) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn fdim(x: f64, y: f64) -> f64 {
    if x.is_nan() || y.is_nan() {
        f64::NAN
    } else if x > y {
        x - y
    } else {
        0.0
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn fdimf(x: f32, y: f32) -> f32 {
    fdim(x as f64, y as f64) as f32
}

/// The next float after x towards y.
fn step(x: f32, up: bool) -> f32 {
    if x == 0.0 {
        return if up { f32::from_bits(1) } else { -f32::from_bits(1) };
    }
    f32::from_bits(if up == (x > 0.0) { x.to_bits() + 1 } else { x.to_bits() - 1 })
}

#[unsafe(no_mangle)]
pub extern "C" fn nextafterf(x: f32, y: f32) -> f32 {
    nexttowardf(x, y as f64)
}

// (Microsoft's long double is a double.)
#[unsafe(no_mangle)]
pub extern "C" fn nexttowardf(x: f32, y: f64) -> f32 {
    if x.is_nan() || y.is_nan() {
        f32::NAN
    } else if x as f64 == y {
        y as f32
    } else {
        step(x, y > x as f64)
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn nexttoward(x: f64, y: f64) -> f64 {
    nextafter(x, y)
}

#[unsafe(no_mangle)]
pub extern "C" fn llrint(x: f64) -> i64 {
    rint(x) as i64
}

#[unsafe(no_mangle)]
pub extern "C" fn llrintf(x: f32) -> i64 {
    rint(wide(x)) as i64
}

#[unsafe(no_mangle)]
pub extern "C" fn llroundf(x: f32) -> i64 {
    round(wide(x)) as i64
}

/// The exponent of a number that is neither 0 nor infinite nor NaN.
fn exponent(x: f64) -> i32 {
    let e = (x.to_bits() >> 52 & 0x7ff) as i32;
    if e != 0 { e - 1023 } else { -1011 - (x.to_bits() << 12).leading_zeros() as i32 - 12 }
}

#[unsafe(no_mangle)]
pub extern "C" fn logb(x: f64) -> f64 {
    if x == 0.0 {
        f64::NEG_INFINITY
    } else if !x.is_finite() {
        x * x
    } else {
        exponent(x) as f64
    }
}

/// ilogb: FP_ILOGB0 and FP_ILOGBNAN are INT_MIN and INT_MAX.
#[unsafe(no_mangle)]
pub extern "C" fn ilogb(x: f64) -> i32 {
    if x == 0.0 {
        i32::MIN
    } else if !x.is_finite() {
        i32::MAX
    } else {
        exponent(x)
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn ilogbf(x: f32) -> i32 {
    ilogb(x as f64)
}

#[unsafe(no_mangle)]
pub extern "C" fn ldexpf(x: f32, e: i32) -> f32 {
    scalbn(wide(x), e) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn scalbnf(x: f32, e: i32) -> f32 {
    scalbn(wide(x), e) as f32
}

#[unsafe(no_mangle)]
pub extern "C" fn scalbln(x: f64, e: i32) -> f64 {
    scalbn(x, e)
}

#[unsafe(no_mangle)]
pub extern "C" fn scalblnf(x: f32, e: i32) -> f32 {
    scalbn(wide(x), e) as f32
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn frexpf(x: f32, e: *mut i32) -> f32 {
    let k = if x == 0.0 || !x.is_finite() { 0 } else { exponent(x as f64) + 1 };
    unsafe { *e = k };
    scalbn(wide(x), -k) as f32
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn modff(x: f32, whole: *mut f32) -> f32 {
    let t = trunc(wide(x)) as f32;
    unsafe { *whole = t };
    copysignf(if x.is_infinite() { 0.0 } else { x - t }, x)
}

/// remquo: the remainder, and the low bits of the quotient.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn remquo(x: f64, y: f64, quo: *mut i32) -> f64 {
    let r = remainder(x, y);
    // (x - r is a multiple of y; of 8 of them what is left.)
    let q = if x.is_finite() && y.is_finite() && y != 0.0 {
        let m = fmod(x, y * 8.0);
        rint((m - remainder(m, y)) / y) as i32 % 8
    } else {
        0
    };
    unsafe { *quo = q };
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn remquof(x: f32, y: f32, quo: *mut i32) -> f32 {
    unsafe { remquo(x as f64, y as f64, quo) as f32 }
}

#[unsafe(no_mangle)]
pub extern "C" fn nan(_tag: *const u8) -> f64 {
    f64::NAN
}

#[unsafe(no_mangle)]
pub extern "C" fn nanf(_tag: *const u8) -> f32 {
    f32::NAN
}

/// Lanczos' approximation (g = 7, nine terms): the sum, and x + g + 1/2.
fn lanczos(x: f64) -> (f64, f64) {
    const C: [f64; 9] = [
        0.99999999999980993, 676.5203681218851, -1259.1392167224028, 771.32342877765313, -176.61502916214059,
        12.507343278686905, -0.13857109526572012, 9.9843695780195716e-6, 1.5056327351493116e-7,
    ];
    let mut a = C[0];
    for (i, c) in C.iter().enumerate().skip(1) {
        a += c / (x + i as f64);
    }
    (a, x + 7.5)
}

const PI: f64 = core::f64::consts::PI;

#[unsafe(no_mangle)]
pub extern "C" fn tgamma(x: f64) -> f64 {
    if x.is_nan() || x == f64::INFINITY {
        return x;
    }
    if x == 0.0 {
        return 1.0 / x;
    }
    if x == trunc(x) {
        if x < 0.0 {
            return f64::NAN;
        }
        if x <= 171.0 {
            return (2..x as u64).map(|k| k as f64).product();
        }
    }
    if x < 0.5 {
        return PI / (sin(PI * x) * tgamma(1.0 - x));
    }
    if x > 171.7 {
        return f64::INFINITY;
    }
    let (a, t) = lanczos(x - 1.0);
    // (In halves: the power alone would overflow near the end.)
    let p = pow(t, (x - 0.5) / 2.0);
    sqrt(2.0 * PI) * p * exp(-t) * p * a
}

#[unsafe(no_mangle)]
pub extern "C" fn lgamma(x: f64) -> f64 {
    if x.is_nan() {
        return x;
    }
    if x.is_infinite() || (x <= 0.0 && x == trunc(x)) {
        return f64::INFINITY;
    }
    if x == 1.0 || x == 2.0 {
        return 0.0;
    }
    if x < 0.5 {
        return log(PI / fabs(sin(PI * x))) - lgamma(1.0 - x);
    }
    let (a, t) = lanczos(x - 1.0);
    0.5 * log(2.0 * PI) + (x - 0.5) * log(t) - t + log(a)
}
