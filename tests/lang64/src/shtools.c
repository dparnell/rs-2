/* What SBCL's tests start (../sbcl-tests.sh), in one program that goes by its
 * name: cat, echo, sleep, true, and sh, which passes `sh -c` on to CMD.EXE. A
 * C compiler there is none: for run-compiler.sh it is prebuilt\X.so (or .exe)
 * for X.c, made beforehand. */
#include <fcntl.h>
#include <io.h>
#include <stdio.h>
#include <stdlib.h>
#include <string.h>
#include <unistd.h>

static int copy(int from, int to) {
    char b[4096];
    long n;
    while ((n = read(from, b, sizeof b)) > 0)
        for (long at = 0; at < n;) {
            long w = write(to, b + at, n - at);
            if (w <= 0)
                return 1;
            at += w;
        }
    return n < 0;
}

static const char *base(const char *p) {
    for (const char *q = p; *q; q++)
        if (*q == '/' || *q == '\\' || *q == ':')
            p = q + 1;
    return p;
}

static int compiler(int n, char **a) {
    const char *out = "a.out", *in = 0;
    int shared = 0;
    for (int i = 0; i < n; i++) {
        if (!strcmp(a[i], "-o") && i + 1 < n)
            out = a[++i];
        else if (!strcmp(a[i], "-sbcl-shared"))
            shared = 1;
        else if (strlen(a[i]) > 2 && !strcmp(a[i] + strlen(a[i]) - 2, ".c"))
            in = base(a[i]);
    }
    if (!in)
        return 1;
    char p[300];
    snprintf(p, sizeof p, "E:/SBCL/tests/prebuilt/%.*s.%s", (int)strlen(in) - 2, in, shared ? "so" : "exe");
    int f = open(p, O_RDONLY), t = open(out, O_WRONLY | O_CREAT | O_TRUNC, 0777);
    if (f < 0 || t < 0) {
        fprintf(stderr, "%s -> %s: not there\n", p, out);
        return 1;
    }
    return copy(f, t);
}

int main(int n, char **a) {
    const char *me = base(a[0]);
    setmode(0, O_BINARY);
    setmode(1, O_BINARY);
    if (!strncmp(me, "cat", 3)) {
        int r = n < 2 ? copy(0, 1) : 0;
        for (int i = 1; i < n; i++) {
            int f = open(a[i], O_RDONLY);
            r |= f < 0 || copy(f, 1);
        }
        return r;
    }
    if (!strncmp(me, "echo", 4)) {
        for (int i = 1; i < n; i++)
            printf("%s%s", i > 1 ? " " : "", a[i]);
        printf("\n");
        return 0;
    }
    if (!strncmp(me, "sleep", 5)) {
        usleep((unsigned)(atof(n > 1 ? a[1] : "0") * 1e6));
        return 0;
    }
    if (!strncmp(me, "true", 4))
        return 0;
    if (!strncmp(me, "run-compiler", 12))
        return compiler(n - 1, a + 1);
    if (n > 2 && !strcmp(a[1], "-c")) {
        char *v[] = {"CMD.EXE", "/C", a[2], 0};
        execv("C:/OS2/CMD.EXE", v);
        return 127;
    }
    if (n > 1 && !strncmp(base(a[1]), "run-compiler", 12))
        return compiler(n - 2, a + 2);
    return 127;
}
