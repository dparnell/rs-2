#!/bin/sh
# SBCL's own tests on rs2 (docs/LISP.md; userland64/sbcl/build.sh first, whose
# source tree has them): all *.pure.lisp and *.impure.lisp files in JOBS (5)
# machines at once, for up to TIMEOUT seconds (3000), or only the files named.
#
#   sbcl-tests.sh [FILE.lisp...]
#
# work/lang64/sbcl-tests-N/out is what they print; at the end here, what
# failed and is not in src/sbcl-known.txt (docs/LISP.md says why those do):
# 0 if nothing. The .sh tests want a Unix shell and are left out.
root=$(cd "$(dirname "$0")/../.." && pwd)
. "$root/tests/lang64/vm.sh"
ver=$(sed -n 's/^ver=//p' "$root/userland64/sbcl/build.sh")
src=${SBCL_DIR:-$root/work/sbcl-build}/sbcl-$ver
here=$root/tests/lang64/src
w=$root/work/lang64
b=$w/sbcl-tests-src
: "${TIMEOUT:=3000}"
[ -f "$src/tests/run-tests.lisp" ] && [ -f "$root/target/sbcl/sbcl.core" ] || { echo "sbcl-tests.sh: run userland64/sbcl/build.sh first" >&2; exit 1; }
rm -rf "$b"
mkdir -p "$b/tests/prebuilt" "$b/bin"
cp -R "$src/tests/." "$b/tests/"
python3 -I "$here/sbcl-tests.py" "$b/tests"
# What the tests start, and the C files they compile.
cc=$root/userland64/sbcl/cc.sh
sh "$cc" -O1 -o "$b/bin/cat.exe" "$here/shtools.c" || exit 1
for f in echo sleep true sh; do cp "$b/bin/cat.exe" "$b/bin/$f.exe"; done
cp "$b/bin/sh.exe" "$b/bin/sh"
cp "$b/bin/sh.exe" "$b/tests/run-compiler.sh"
(
    cd "$b/tests" || exit
    echo 'void loop_forever() { while (1) ; }' > threads-foreign.c
    # (setitimer is SBCL's own here, not the C library's.)
    printf '#include <sys/time.h>\n#ifndef ITIMER_REAL\n#define ITIMER_REAL 0\nstruct itimerval { struct timeval it_interval, it_value; };\n#define setitimer(a, b, c) ((void)(b))\n#endif\n' > prebuilt/timer.h
    for f in alien-struct-access alien-struct-by-value alien-128 callback fcb-threads stack-alignment-offset threads-foreign alloca signal-redirect; do
        # (With inlining the alignment comes out differently in each.)
        o=-O1; [ $f != stack-alignment-offset ] || o=-O0
        sh "$cc" -shared -fPIC -fvisibility=default $o -w -include prebuilt/timer.h -I"$src/src/runtime" -o "prebuilt/$f.so" $f.c || echo "sbcl-tests.sh: no $f.so"
    done
    sh "$cc" -O0 -w -o prebuilt/stack-alignment-offset.exe stack-alignment-offset.c
    rm threads-foreign.c
)
# shellcheck disable=SC2046
[ $# -gt 0 ] || set -- $(cd "$b/tests" && ls ./*.pure.lisp ./*.impure.lisp | sed 's|^\./||')
jobs=${JOBS:-5}
[ $# -ge "$jobs" ] || jobs=$#
base=$w/sbcl-tests.man
{
    tree "$b/bin" bin
    tree "$b/tests" SBCL/tests
    tree "$root/target/sbcl" SBCL
    echo "$src/output/stuff-groveled-from-headers.lisp -> SBCL/output/stuff-groveled-from-headers.lisp"
    tree "$root/target/sbcl/contrib" SBCL/obj/sbcl-home/contrib
    for d in src contrib tools-for-build; do tree "$src/$d" "SBCL/$d"; done
    echo "$src/output/build-config -> SBCL/output/build-config"
    for f in "$src"/*.lisp-expr; do echo "$f -> SBCL/${f##*/}"; done
} | sed ':a
s|\( -> .*\)/|\1\\|; ta' | grep -v '\.o -> \|\.a -> \|\.fasl-tmp -> \|\.\(fasl\|asd\) -> SBCL\\contrib\\[^\\]*$' > "$base"
rm -rf "$w/sbcl-tests-0"
i=0
while [ $i -lt "$jobs" ]; do
    n=0
    files=
    for f in "$@"; do
        [ $((n % jobs)) != $i ] || files="$files $f"
        n=$((n + 1))
    done
    # (CMD takes no line as long as all the names.)
    {
        echo '(with-compilation-unit () (load "run-tests.lisp"))'
        echo '(setf (cdr *posix-argv*) (quote ("--no-color"'
        for f in $files; do echo " \"$f\""; done
        echo ')))'
        echo '(run-tests::run-all)'
    } > "$w/sbcl-tests-$i.lisp"
    cat > "$w/sbcl-tests-$i.cmd" <<C
@echo off
E:
SET PATH=E:\\bin;%PATH%
SET HOME=E:\\
SET TMPDIR=E:/TMP
SET TEST_DIRECTORY=E:/TMP/
md E:\\TMP
SET SBCL_HOME=E:/SBCL/obj/sbcl-home
SET SBCL_RUNTIME=E:/SBCL/sbcl.exe
SET SBCL_CORE=E:/SBCL/sbcl.core
cd \\SBCL\\tests
echo begin
..\\sbcl.exe --noinform --no-sysinit --no-userinit --noprint --disable-debugger --load all.lisp < nul
echo end
C
    { cat "$base"; printf '%s\n' "$w/sbcl-tests-$i.lisp -> SBCL\\tests\\all.lisp"; } > "$w/sbcl-tests-$i.man"
    (vm "sbcl-tests-$i" 700 "$w/sbcl-tests-$i.cmd" < "$w/sbcl-tests-$i.man" > "$w/sbcl-tests-$i.err" 2>&1) &
    i=$((i + 1))
    # The first builds the system, which the others start too.
    while [ $i = 1 ] && [ "$jobs" != 1 ] && [ ! -s "$w/sbcl-tests-0/run/serial.log" ]; do
        sleep 1
        kill -0 $! || { cat "$w/sbcl-tests-0.err" >&2; exit 1; }
    done
    : "${RS2_BUILT:=$w/sbcl-tests-0/run}"
    export RS2_BUILT
done
wait
i=0
: > "$w/sbcl-tests.failed"
: > "$w/sbcl-tests.out"
while [ $i -lt "$jobs" ]; do
    tr -d '\r' < "$w/sbcl-tests-$i/log" | sed -n '/^begin/,$p' > "$w/sbcl-tests-$i/out"
    cat "$w/sbcl-tests-$i/out" >> "$w/sbcl-tests.out"
    sed -n '/^Status:/,/^end/p' "$w/sbcl-tests-$i/out" | grep -a '^ *\(Failure\|Unhandled\|Invalid\|Unexpected\)' | sed 's/^ *//; s/  */ /g' >> "$w/sbcl-tests.failed"
    grep -aq '^Finished running tests' "$w/sbcl-tests-$i/out" || echo "Stopped in $(grep -a '^// Running [^i]' "$w/sbcl-tests-$i/out" | tail -1 | cut -d' ' -f3)" >> "$w/sbcl-tests.failed"
    i=$((i + 1))
done
echo "$(grep -ac '^::: Success' "$w/sbcl-tests.out") tests succeeded; failed and not in tests/lang64/src/sbcl-known.txt:"
if grep -v '^#' "$here/sbcl-known.txt" | grep -v '^$' | grep -vFf - "$w/sbcl-tests.failed"; then exit 1; fi
echo "nothing"
