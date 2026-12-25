#!/bin/sh
# <complex.h> and the Bessel functions on rs2 against this computer's C
# library (docs/LIBC64.md): tests/lang64/src/cmathtest.c on both.
set -e
root=$(cd "$(dirname "$0")/../.." && pwd)
. "$root/tests/lang64/vm.sh"
b=$root/work/lang64/cmath-src
rm -rf "$b"; mkdir -p "$b"
"$root/userland64/c/cc64.sh" -O2 -o "$b/CMATH.EXE" "$root/tests/lang64/src/cmathtest.c"
${CC:-cc} -O2 -o "$b.host" "$root/tests/lang64/src/cmathtest.c" -lm
"$b.host" > "$b.want"
printf 'echo begin\nE:\\src\\cmath\n' > "$b/t.cmd"
tree "$b" src > "$b.man"
vm cmath 64 "$b/t.cmd" < "$b.man"
python3 -I - "$b.want" "$t/out" <<'P'
import sys
a, b = [[l.split() for l in open(f, errors='replace')] for f in sys.argv[1:3]]
tags = {l[0] for l in a}        # (the log has the kernel's messages too)
b = [l for l in b if l and l[0] in tags]
bad = n = 0
z = None
for x, y in zip(a, b):
    if x[0] == 'z':
        z = x[1:]
    if x[0] != y[0] or len(x) != len(y):
        sys.exit(f'lines differ: {x} {y}')
    v, w = [[float(f) for f in l[1:]] for l in (x, y)]
    size = 1 if x[0] == 'bes' else max([abs(f) for f in v if f == f] + [1e-300])
    for f, g in zip(v, w):
        n += 1
        if f != f and g != g or f == g:
            continue
        if not abs(f - g) <= 1e-11 * max(size, 1e-3):
            bad += 1
            print('z =', *(z or []), ':', *x, '| rs2:', *y[1:])
            break
print(f'{n} values, {bad} lines differ')
sys.exit(bad > 0 or len(a) != len(b))
P
