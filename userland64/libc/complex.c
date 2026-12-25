/* <complex.h>. As in math.c, computed in 80-bit precision with the x87 unit;
 * the long double functions' results are little better than double. */
#include "libc.h"
#include <complex.h>

typedef long double ld;
typedef long double _Complex lc;
#define C(x, y) __builtin_complex((ld)(x), (ld)(y))
#define INF __builtin_infl()
#define LOG2E 1.4426950408889634073599246810019L

static ld ln(ld x) { ld r; __asm__("fldln2; fxch; fyl2x" : "=t"(r) : "0"(x)); return r; }
static ld lnp1(ld x) { ld r; __asm__("fldln2; fxch; fyl2xp1" : "=t"(r) : "0"(x)); return r; }
static ld at2(ld y, ld x) { ld r; __asm__("fpatan" : "=t"(r) : "0"(x), "u"(y) : "st(1)"); return r; }
static ld root(ld x) { ld r; __asm__("fsqrt" : "=t"(r) : "0"(x)); return r; }
static ld m1(ld x) { ld r; __asm__("f2xm1" : "=t"(r) : "0"(x)); return r; }
static ld scale(ld x, int e) { ld r; __asm__("fscale" : "=t"(r) : "0"(x), "u"((ld)e)); return r; }
#define absl_ __builtin_fabsl
#define sgn __builtin_copysignl
#define isinf_ __builtin_isinf

/* log(1 + x), accurate for small x. */
static ld log1(ld x) { return x > -0.29L && x < 0.29L ? lnp1(x) : ln(1 + x); }

static ld mag(ld x, ld y) {
    x = absl_(x), y = absl_(y);
    if (isinf_(x) || isinf_(y))
        return INF;
    if (x < y) { ld t = x; x = y; y = t; }
    if (x == 0 || x != x || y != y)
        return x + y;
    if (x > 0x1p8000L)
        return scale(root(scale(x, -9000) * scale(x, -9000) + scale(y, -9000) * scale(y, -9000)), 9000);
    if (x < 0x1p-8000L)
        return scale(root(scale(x, 8300) * scale(x, 8300) + scale(y, 8300) * scale(y, 8300)), -8300);
    return root(x * x + y * y);
}

/* sinh and cosh together. */
static void hyp(ld x, ld *s, ld *c) {
    ld a = absl_(x);
    if (a < 0.5L) {
        ld e = m1(a * LOG2E);
        *s = sgn((e + e / (e + 1)) / 2, x);
        *c = 1 + e * e / (2 * (1 + e));
        return;
    }
    ld e = _rs2_exp2l(a * LOG2E);
    *s = sgn((e - 1 / e) / 2, x);
    *c = (e + 1 / e) / 2;
}

static lc exp_(lc z) {
    ld x = __real__ z, y = __imag__ z;
    ld e = _rs2_exp2l(x * LOG2E);
    if (y == 0)
        return C(e, y);
    if (!__builtin_isfinite(y)) {
        if (x == -INF)
            return C(0, 0);
        return C(x == INF ? INF : __builtin_nanl(""), __builtin_nanl(""));
    }
    if (e == 0)
        return C(sgn(0, _rs2_cosl(y)), sgn(0, _rs2_sinl(y)));
    return C(e * _rs2_cosl(y), e * _rs2_sinl(y));
}

static lc log_(lc z) {
    ld x = absl_(__real__ z), y = absl_(__imag__ z), r;
    if (x < y) { ld t = x; x = y; y = t; }
    if (x > 0.5L && x < 2)          /* near |z| = 1: log1p(|z|^2 - 1) / 2 */
        r = log1((x - 1) * (x + 1) + y * y) / 2;
    else
        r = ln(mag(x, y));
    return C(r, at2(__imag__ z, __real__ z));
}

static lc sqrt_(lc z) {
    ld x = __real__ z, y = __imag__ z;
    if (x == 0 && y == 0)
        return C(0, y);
    if (isinf_(y))
        return C(INF, y);
    if (isinf_(x))
        return x > 0 ? C(x, y != y ? y : sgn(0, y)) : C(y != y ? y : 0, sgn(INF, y));
    ld t = root((mag(x, y) + absl_(x)) / 2);
    return x >= 0 ? C(t, y / (2 * t)) : C(absl_(y) / (2 * t), sgn(t, y));
}

static lc cosh_(lc z) {
    ld s, c, y = __imag__ z;
    hyp(__real__ z, &s, &c);
    if (y == 0)
        return C(c, __real__ z == 0 || s != s ? y : y * s);
    return C(c * _rs2_cosl(y), s * _rs2_sinl(y));
}

static lc sinh_(lc z) {
    ld s, c, y = __imag__ z;
    hyp(__real__ z, &s, &c);
    if (y == 0)
        return C(s, y);
    return C(s * _rs2_cosl(y), c * _rs2_sinl(y));
}

/* tanh(x + iy) = (sinh x cosh x + i sin y cos y) / (sinh^2 x + cos^2 y) */
static lc tanh_(lc z) {
    ld s, c, x = __real__ z, y = __imag__ z;
    if (absl_(x) > 30) {
        ld e = _rs2_exp2l(-2 * absl_(x) * LOG2E);
        return C(sgn(1, x), 4 * _rs2_sinl(y) * _rs2_cosl(y) * e);
    }
    hyp(x, &s, &c);
    ld sy = _rs2_sinl(y), cy = _rs2_cosl(y), d = s * s + cy * cy;
    return C(s * c / d, sy * cy / d);
}

/* asinh and acosh by Hull, Fairgrieve and Tang's method for asin: r and s
 * are the distances to the branch points; no differences of close numbers. */
static void asin_acos(ld x, ld y, ld *as, ld *ac, ld *im) {
    ld ax = absl_(x), ay = absl_(y);
    if (ax > 0x1p60L || ay > 0x1p60L) {
        ld a = at2(ax, ay);
        *as = sgn(a, x);
        *ac = at2(ay, x);
        *im = ln(mag(ax / 2, ay / 2)) + 2 * 0.693147180559945309417232121458L;
        return;
    }
    ld r = mag(ax + 1, ay), s = mag(ax - 1, ay), a = (r + s) / 2, b = ax / a;
    ld yy = ay * ay, m;
    if (ay == 0)
        m = ax <= 1 ? 0 : ax - 1;
    else if (ax <= 1)
        m = (yy / (r + ax + 1) + yy / (s + 1 - ax)) / 2;
    else
        m = (yy / (r + ax + 1) + (s + ax - 1)) / 2;
    /* a - ax, without loss. */
    ld q = ay == 0 ? (ax <= 1 ? 1 - ax : 0)
         : ax <= 1 ? (yy / (r + ax + 1) + s + (1 - ax)) / 2
                   : (yy / (r + ax + 1) + yy / (s + ax - 1)) / 2;
    ld w = root(q * (a + ax));      /* sqrt(a^2 - x^2) */
    (void)b;
    *as = sgn(at2(ax, w), x);
    *ac = at2(w, x);
    *im = log1(m + root(m * (a + 1)));
}

static lc asin_(lc z) {
    ld as, ac, im;
    asin_acos(__real__ z, __imag__ z, &as, &ac, &im);
    return C(as, sgn(im, __imag__ z));
}

static lc acos_(lc z) {
    ld as, ac, im;
    asin_acos(__real__ z, __imag__ z, &as, &ac, &im);
    return C(ac, -sgn(im, __imag__ z));
}

static lc asinh_(lc z) {            /* -i asin(iz) */
    lc r = asin_(C(-__imag__ z, __real__ z));
    return C(__imag__ r, -__real__ r);
}

static lc acosh_(lc z) {            /* i acos(z) or -i acos(z), real part >= 0 */
    ld as, ac, im;
    asin_acos(__real__ z, __imag__ z, &as, &ac, &im);
    return C(im, sgn(ac, __imag__ z));
}

static lc atanh_(lc z) {
    ld x = __real__ z, y = __imag__ z, ax = absl_(x);
    if (ax > 0x1p60L || absl_(y) > 0x1p60L) {
        ld m = mag(x, y);
        return C(isinf_(m) ? sgn(0, x) : x / m / m, sgn(1.57079632679489661923132169163975L, y));
    }
    ld d = (1 - ax) * (1 - ax) + y * y;
    ld re = log1(4 * ax / d) / 4;
    ld im = at2(2 * y, (1 - ax) * (1 + ax) - y * y) / 2;
    return C(sgn(re, x), im);
}

static lc sin_(lc z) { lc r = sinh_(C(-__imag__ z, __real__ z)); return C(__imag__ r, -__real__ r); }
static lc cos_(lc z) { return cosh_(C(-__imag__ z, __real__ z)); }
static lc tan_(lc z) { lc r = tanh_(C(-__imag__ z, __real__ z)); return C(__imag__ r, -__real__ r); }
static lc atan_(lc z) { lc r = atanh_(C(-__imag__ z, __real__ z)); return C(__imag__ r, -__real__ r); }

static lc pow_(lc a, lc b) {
    if (__real__ b == 0 && __imag__ b == 0)
        return C(1, 0);
    if (__real__ a == 0 && __imag__ a == 0)
        return C(__real__ b > 0 ? 0 : INF, 0);
    lc l = log_(a);
    ld x = __real__ l, y = __imag__ l, p = __real__ b, q = __imag__ b;
    if (q == 0) {
        /* Small whole powers by multiplication: exact where that is. */
        if (p == (ld)(int)p && absl_(p) <= 64) {
            int n = (int)absl_(p);
            lc r = C(1, 0), s = a;
            for (; n; n >>= 1, s *= s)
                if (n & 1)
                    r *= s;
            return p < 0 ? 1 / r : r;
        }
        return exp_(C(p * x, p * y));
    }
    return exp_(C(p * x - q * y, p * y + q * x));
}

static lc proj_(lc z) { return isinf_(__real__ z) || isinf_(__imag__ z) ? C(INF, sgn(0, __imag__ z)) : z; }
static lc conj_(lc z) { return C(__real__ z, -__imag__ z); }

#define F(n)                                                                   \
    double _Complex c##n(double _Complex z) { return (double _Complex)n##_(z); } \
    float _Complex c##n##f(float _Complex z) { return (float _Complex)n##_(z); } \
    long double _Complex c##n##l(long double _Complex z) { return n##_(z); }
F(acos) F(asin) F(atan) F(cos) F(sin) F(tan)
F(acosh) F(asinh) F(atanh) F(cosh) F(sinh) F(tanh)
F(exp) F(log) F(sqrt) F(proj)
double _Complex conj(double _Complex z) { return (double _Complex)conj_(z); }
float _Complex conjf(float _Complex z) { return (float _Complex)conj_(z); }
long double _Complex conjl(long double _Complex z) { return conj_(z); }
double _Complex cpow(double _Complex a, double _Complex b) { return (double _Complex)pow_(a, b); }
float _Complex cpowf(float _Complex a, float _Complex b) { return (float _Complex)pow_(a, b); }
long double _Complex cpowl(long double _Complex a, long double _Complex b) { return pow_(a, b); }

#define R(n, e)                                                                \
    double n(double _Complex z) { return (double)(e); }                        \
    float n##f(float _Complex z) { return (float)(e); }                        \
    long double n##l(long double _Complex z) { return e; }
R(cabs, mag(__real__ z, __imag__ z))
R(carg, at2(__imag__ z, __real__ z))
R(creal, __real__ z)
R(cimag, __imag__ z)
