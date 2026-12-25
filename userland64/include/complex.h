#ifndef _COMPLEX_H
#define _COMPLEX_H
#include "_rs2libc.h"
_RS2_BEGIN
#define complex _Complex
#define _Complex_I (__extension__ (0.0f + 1.0fi))
#define I _Complex_I
#define CMPLX(x, y) __builtin_complex((double)(x), (double)(y))
#define CMPLXF(x, y) __builtin_complex((float)(x), (float)(y))
#define CMPLXL(x, y) __builtin_complex((long double)(x), (long double)(y))
#define __RS2_C1(n) double _Complex n(double _Complex); float _Complex n##f(float _Complex); long double _Complex n##l(long double _Complex);
#define __RS2_CR(n) double n(double _Complex); float n##f(float _Complex); long double n##l(long double _Complex);
__RS2_C1(cacos)
__RS2_C1(casin)
__RS2_C1(catan)
__RS2_C1(ccos)
__RS2_C1(csin)
__RS2_C1(ctan)
__RS2_C1(cacosh)
__RS2_C1(casinh)
__RS2_C1(catanh)
__RS2_C1(ccosh)
__RS2_C1(csinh)
__RS2_C1(ctanh)
__RS2_C1(cexp)
__RS2_C1(clog)
__RS2_C1(csqrt)
__RS2_C1(cproj)
__RS2_C1(conj)
__RS2_CR(cabs)
__RS2_CR(carg)
__RS2_CR(creal)
__RS2_CR(cimag)
#undef __RS2_C1
#undef __RS2_CR
double _Complex cpow(double _Complex, double _Complex);
float _Complex cpowf(float _Complex, float _Complex);
long double _Complex cpowl(long double _Complex, long double _Complex);
_RS2_END
#endif
