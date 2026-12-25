/* The few compiler support routines clang may call: 128-bit division,
 * complex products and quotients. */
typedef unsigned __int128 u128;
typedef __int128 i128;

static int clz128(u128 x) {
    unsigned long long hi = (unsigned long long)(x >> 64);
    return hi ? __builtin_clzll(hi) : 64 + __builtin_clzll((unsigned long long)x);
}

static u128 udivmod(u128 n, u128 d, u128 *rem) {
    if (d == 0) {
        __builtin_trap();
    }
    if (n < d) {
        if (rem)
            *rem = n;
        return 0;
    }
    if (!(n >> 64) && !(d >> 64)) {
        unsigned long long a = (unsigned long long)n, b = (unsigned long long)d;
        if (rem)
            *rem = a % b;
        return a / b;
    }
    int shift = clz128(d) - clz128(n);
    u128 q = 0;
    d <<= shift;
    for (; shift >= 0; shift--) {
        q <<= 1;
        if (n >= d) {
            n -= d;
            q |= 1;
        }
        d >>= 1;
    }
    if (rem)
        *rem = n;
    return q;
}

u128 __udivti3(u128 a, u128 b) { return udivmod(a, b, 0); }
u128 __umodti3(u128 a, u128 b) { u128 r; udivmod(a, b, &r); return r; }

i128 __divti3(i128 a, i128 b) {
    int neg = (a < 0) != (b < 0);
    u128 q = udivmod(a < 0 ? -(u128)a : (u128)a, b < 0 ? -(u128)b : (u128)b, 0);
    return neg ? -(i128)q : (i128)q;
}

i128 __modti3(i128 a, i128 b) {
    u128 r;
    udivmod(a < 0 ? -(u128)a : (u128)a, b < 0 ? -(u128)b : (u128)b, &r);
    return a < 0 ? -(i128)r : (i128)r;
}

/* Complex products and quotients (C11 annex G), from (a + ib) and (c + id). */
#define COMPLEX_OPS(T, m, d, ABS, LOGB, SCALB, MAX, SIGN)                       \
    T _Complex m(T a, T b, T c, T d_) {                                        \
        T ac = a * c, bd = b * d_, ad = a * d_, bc = b * c;                      \
        T x = ac - bd, y = ad + bc;                                            \
        if (x != x && y != y) {                                                \
            int again = 0;                                                     \
            if (__builtin_isinf(a) || __builtin_isinf(b)) {                    \
                a = SIGN(__builtin_isinf(a) ? 1 : 0, a);                       \
                b = SIGN(__builtin_isinf(b) ? 1 : 0, b);                       \
                c = c != c ? SIGN(0, c) : c;                                   \
                d_ = d_ != d_ ? SIGN(0, d_) : d_;                              \
                again = 1;                                                     \
            }                                                                  \
            if (__builtin_isinf(c) || __builtin_isinf(d_)) {                   \
                c = SIGN(__builtin_isinf(c) ? 1 : 0, c);                       \
                d_ = SIGN(__builtin_isinf(d_) ? 1 : 0, d_);                    \
                a = a != a ? SIGN(0, a) : a;                                   \
                b = b != b ? SIGN(0, b) : b;                                   \
                again = 1;                                                     \
            }                                                                  \
            if (!again && (__builtin_isinf(ac) || __builtin_isinf(bd) ||       \
                           __builtin_isinf(ad) || __builtin_isinf(bc))) {      \
                a = a != a ? SIGN(0, a) : a;                                   \
                b = b != b ? SIGN(0, b) : b;                                   \
                c = c != c ? SIGN(0, c) : c;                                   \
                d_ = d_ != d_ ? SIGN(0, d_) : d_;                              \
                again = 1;                                                     \
            }                                                                  \
            if (again) {                                                       \
                x = (T)__builtin_inf() * (a * c - b * d_);                     \
                y = (T)__builtin_inf() * (a * d_ + b * c);                     \
            }                                                                  \
        }                                                                      \
        return __builtin_complex(x, y);                                        \
    }                                                                          \
    T _Complex d(T a, T b, T c, T d_) {                                        \
        int e = 0;                                                             \
        T w = MAX(ABS(c), ABS(d_));                                            \
        if (w != 0 && __builtin_isfinite(w)) {                                 \
            e = -LOGB(w);                                                      \
            c = SCALB(c, e);                                                   \
            d_ = SCALB(d_, e);                                                 \
        }                                                                      \
        T n = c * c + d_ * d_;                                                 \
        T x = SCALB((a * c + b * d_) / n, e), y = SCALB((b * c - a * d_) / n, e); \
        if (x != x && y != y) {                                                \
            if (n == 0 && (a == a || b == b)) {                                \
                x = SIGN((T)__builtin_inf(), c) * a;                           \
                y = SIGN((T)__builtin_inf(), c) * b;                           \
            } else if ((__builtin_isinf(a) || __builtin_isinf(b)) &&           \
                       __builtin_isfinite(c) && __builtin_isfinite(d_)) {      \
                a = SIGN(__builtin_isinf(a) ? 1 : 0, a);                       \
                b = SIGN(__builtin_isinf(b) ? 1 : 0, b);                       \
                x = (T)__builtin_inf() * (a * c + b * d_);                     \
                y = (T)__builtin_inf() * (b * c - a * d_);                     \
            } else if (__builtin_isinf(w) && w > 0 && __builtin_isfinite(a) && \
                       __builtin_isfinite(b)) {                                \
                c = SIGN(__builtin_isinf(c) ? 1 : 0, c);                       \
                d_ = SIGN(__builtin_isinf(d_) ? 1 : 0, d_);                    \
                x = 0 * (a * c + b * d_);                                      \
                y = 0 * (b * c - a * d_);                                      \
            }                                                                  \
        }                                                                      \
        return __builtin_complex(x, y);                                        \
    }

/* The exponent of a finite number that is not 0, and x * 2^e: here, as this
 * file is also in programs without the rest of the library. */
#define EXPONENT(T, f)                                                         \
    static int f(T w) {                                                        \
        int e = 0;                                                             \
        while (w >= 2) w /= 2, e++;                                            \
        while (w < 1) w *= 2, e--;                                             \
        return e;                                                              \
    }
EXPONENT(float, expf_)
static int exp_(double w) {
    union { double v; unsigned long long u; } b = {w};
    int e = (int)(b.u >> 52 & 0x7ff);
    if (e)
        return e - 1023;
    b.v = w * 0x1p64;
    return (int)(b.u >> 52 & 0x7ff) - 1023 - 64;
}
static int expl_(long double w) {
    union { long double v; struct { unsigned long long m; unsigned short e; } b; } b = {w};
    if (b.b.e & 0x7fff)
        return (b.b.e & 0x7fff) - 16383;
    b.v = w * 0x1p64L;
    return (b.b.e & 0x7fff) - 16383 - 64;
}
static long double scale_(long double x, int e) {
    long double r;
    __asm__("fscale" : "=t"(r) : "0"(x), "u"((long double)e));
    return r;
}
#define ABS_(x) ((x) < 0 ? -(x) : (x))
#define MAX_(a, b) ((a) > (b) || (b) != (b) ? (a) : (b))
#define SCALEF(x, e) ((float)scale_(x, e))
#define SCALE(x, e) ((double)scale_(x, e))
COMPLEX_OPS(float, __mulsc3, __divsc3, ABS_, expf_, SCALEF, MAX_, __builtin_copysignf)
COMPLEX_OPS(double, __muldc3, __divdc3, ABS_, exp_, SCALE, MAX_, __builtin_copysign)
COMPLEX_OPS(long double, __mulxc3, __divxc3, ABS_, expl_, scale_, MAX_, __builtin_copysignl)
