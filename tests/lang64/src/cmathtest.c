#include <complex.h>
#include <stdio.h>
#include <math.h>
#include <string.h>
static void p(const char *n, double _Complex z) { printf("%s %.13g %.13g\n", n, creal(z) + 0.0, cimag(z) + 0.0); }
int main(void) {
    static const double v[] = {0, 0.5, -0.5, 1, -1, 2.25, -3.5, 1e-9, 0.99999, 12, 40};
    int k = sizeof v / sizeof *v;
    for (int i = 0; i < k; i++) for (int j = 0; j < k; j++) {
        double _Complex z = CMPLX(v[i], v[j]), w = CMPLX(v[(i + 3) % k], v[(j + 5) % k]);
        printf("z %g %g\n", v[i], v[j]);
        p("exp", cexp(z)); p("sqrt", csqrt(z)); p("sin", csin(z)); p("cos", ccos(z)); p("tan", ctan(z));
        p("sinh", csinh(z)); p("cosh", ccosh(z)); p("tanh", ctanh(z));
        p("asin", casin(z)); p("acos", cacos(z)); p("asinh", casinh(z)); p("acosh", cacosh(z));
        if (z != 0) { p("log", clog(z)); p("pow", cpow(z, w)); p("div", w / z); }
        if (!(v[j] == 0 && fabs(v[i]) == 1)) p("atanh", catanh(z));
        if (!(v[i] == 0 && fabs(v[j]) == 1)) p("atan", catan(z));
        p("mul", z * w); printf("abs %.13g %.13g\n", cabs(z), carg(z));
        double x = v[i]; if (x > 0) printf("bes %.12g %.12g %.12g %.12g %.12g %.12g\n", j0(x), j1(x), jn(3, x), y0(x), y1(x), yn(3, x));
    }
    double _Complex big = CMPLX(1e300, 1e300), t = CMPLX(3e-310, 1e-310);
    p("bigdiv", big / big); p("bigabs", cabs(CMPLX(3e200, 4e200))); p("infmul", CMPLX(INFINITY, 1) * CMPLX(1, 1)); p("tiny", t / t);
    puts("end");
}
