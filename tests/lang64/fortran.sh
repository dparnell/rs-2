#!/bin/sh
# Flang on rs2 (docs/FORTRAN.md; userland64/flang/build.sh and
# userland64/llvm/build.sh first): the samples, compiled there and run.
set -e
root=$(cd "$(dirname "$0")/../.." && pwd)
. "$root/tests/lang64/vm.sh"
sdk=$root/work/lang64/sdk
b=$root/work/lang64/fortran-src
rm -rf "$b"; mkdir -p "$b"
"$root/userland64/llvm/sdk.sh" "$sdk" > /dev/null
cp "$root"/userland64/devdisk/files/samples/fortran/* "$b/"
cat > "$b/fixed.f" <<'C'
C     Fixed form, COMMON, FORMAT, a computed GO TO: FORTRAN 77.
      PROGRAM OLD
      COMMON /BLK/ X, N
      DO 10 I = 1, 3
      GO TO (1, 2, 3), I
    1 X = 1.5
      GO TO 10
    2 N = 7
      GO TO 10
    3 CALL SHOW
   10 CONTINUE
      WRITE (*, 100) BESSEL_J0(1.0D0), GAMMA(5.0)
  100 FORMAT (' J0(1) =', F10.6, ', 4! =', F5.1)
      STOP 4
      END
      SUBROUTINE SHOW
      COMMON /BLK/ X, N
      WRITE (*, '(A,F4.1,I3)') ' COMMON', X, N
      END
C
printf 'program bad\n  implicit none\n  x = 1\nend program\n' > "$b/bad.f90"
cat > "$b/t.cmd" <<'C'
E:
cd \src
echo begin
set PATH=E:\sdk\bin;%PATH%
flang --version
flang -O2 hello.f90 -o HELLO.EXE
HELLO one two
flang fixed.f -o FIXED.EXE
FIXED
if errorlevel 4 echo status 4
flang -c bad.f90
if errorlevel 1 echo bad is bad
flang -O2 pmhello.f90 -o PMHELLO.EXE
PMHELLO /T
if not errorlevel 1 echo pmhello went well
echo end
C
{ tree "$sdk" sdk | grep -v 'sdk\\include\\c++\|CLANG.EXE\|LLVM-AR\|sdk\\lib\\clang'; tree "$b" src; } > "$b.man"
vm fortran 250 "$b/t.cmd" < "$b.man"
cat "$t/out"
has '^Hello from Fortran: flang'
has '^OS/2 20.45'
has '^Sum 1..100 = 5050'
has '^Area 12.5664'
has '^A x =   4.00  10.00  14.00'
has '^e^(i pi) =-1.000+0.000i'
has '^Read back: line    1'
has '^Argument 2: two'
has 'COMMON 1.5  7'
has 'J0(1) =  0.765198, 4! = 24.0'
has '^status 4'
has 'No explicit type declared for .x'
has '^bad is bad'
has '^pmhello went well'
echo "Fortran: all passed"
