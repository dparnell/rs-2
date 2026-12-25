/* What FreeBSD's math library sources (j0.c, j1.c, jn.c) expect. */
#pragma clang diagnostic ignored "-Wunused-const-variable"
#include "libc.h"
#include <math.h>
#include <stdint.h>
typedef uint32_t u_int32_t;
#define EXTRACT_WORDS(hi, lo, d) do { union { double v; uint64_t u; } w_ = {d}; (hi) = (int32_t)(w_.u >> 32); (lo) = (int32_t)w_.u; } while (0)
#define GET_HIGH_WORD(hi, d) do { union { double v; uint64_t u; } w_ = {d}; (hi) = (int32_t)(w_.u >> 32); } while (0)
#define sincos(x, s, c) (*(s) = sin(x), *(c) = cos(x))
double j0(double), j1(double), jn(int, double), y0(double), y1(double), yn(int, double);
