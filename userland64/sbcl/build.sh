#!/bin/sh
# Steel Bank Common Lisp for rs2 (docs/LISP.md): SBCL with rs2.patch.
#
#   build.sh      (results in target/sbcl: sbcl.exe, sbcl.core, contrib, doc)
#
# The compiler is cross-built by this machine's SBCL. The rest of it (CLOS,
# the documentation strings, the modules in contrib) only the new SBCL itself
# can compile: rs2 is started for that, three times, in QEMU, for some ten
# minutes in all. So this needs sbcl, make, python3, a C compiler, QEMU with
# OVMF, and what building rs2 needs.
#
# The source comes into $SBCL_DIR (work/sbcl-build). RUN_ARGS: more for
# `cargo xtask run`; without work/modules.txt it is --dist, rs2's own files.
set -e
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
dir=${SBCL_DIR:-$root/work/sbcl-build}
ver=2.7.0
tarsha=e53a19dae911fd4071368b68701766cda4891c013fcbc1cc6ae0e72bc75a0d88
jobs=${JOBS:-$(getconf _NPROCESSORS_ONLN)}
mkdir -p "$dir" "$root/work/lang64"
dir=$(cd "$dir" && pwd)
src=$dir/sbcl-$ver
out=$root/target/sbcl
if command -v sha256sum > /dev/null; then sha=sha256sum; else sha="shasum -a 256"; fi
quiet() { # LOG COMMAND...
    log=$1
    shift
    "$@" > "$log" 2>&1 || { grep -nE "error|\*\*\*|undefined" "$log" | head -30 >&2; tail -15 "$log" >&2; exit 1; }
}
. "$root/tests/lang64/vm.sh"
[ -f "$root/work/modules.txt" ] || RUN_ARGS="${RUN_ARGS:-} --dist"

tar=$dir/sbcl-$ver-source.tar.bz2
[ -f "$tar" ] || { curl -fL -o "$tar.part" "https://downloads.sourceforge.net/project/sbcl/sbcl/$ver/sbcl-$ver-source.tar.bz2" && mv "$tar.part" "$tar"; }
sum=$($sha < "$tar")
[ "${sum%% *}" = "$tarsha" ] || { echo "build.sh: $tar does not have SHA-256 $tarsha" >&2; exit 1; }
rm -rf "$src"
tar xf "$tar" -C "$dir"
cd "$src"
patch -p1 -s < "$here/rs2.patch"
sh "$root/userland64/c/cc64.sh" --libc

# The compiler, the headers it makes for the C runtime, the runtime.
echo "SBCL: the cross-compiler and the runtime"
export SBCL_OS=rs2 SBCL_ARCH=x86-64
CC=${HOSTCC:-clang} quiet "$dir/config.log" sh make-config.sh --arch=x86-64 --xc-host="sbcl --no-userinit --no-sysinit" --without-sb-core-compression
# (SBCL would have this machine's and user's name in it.)
echo "\"rs2-$(date -u +%Y%m%d%H%M%S)\"" > output/build-id.inc
quiet "$dir/host1.log" sh make-host-1.sh
quiet "$dir/runtime.log" make -C src/runtime -j"$jobs" sbcl.exe CC="$here/cc.sh" NM="${NM:-nm}"

# What rs2's headers say. (In rs2 for the first time: the programs that print it.)
mkdir -p "$dir/gr"
sh "$here/cc.sh" -Isrc/runtime -DMSG_EOR=0 -DMSG_TRUNC=0 -o "$dir/gr/headers.exe" tools-for-build/grovel-headers.c
sbcl --script "$here/grovel.lisp" "$dir/gr"
for f in sb-posix sb-bsd-sockets; do sh "$here/cc.sh" -w -DMSG_EOR=0 -DMSG_TRUNC=0 -o "$dir/gr/$f.exe" "$dir/gr/$f.c"; done
printf 'E:\necho begin\nheaders.exe > headers.txt\necho end\n' > "$dir/gr.cmd"
echo "$dir/gr/headers.exe -> headers.exe" > "$dir/gr.man"
vm sbcl-gr 32 "$dir/gr.cmd" < "$dir/gr.man"
(cd "$root" && cargo xtask diskget "$t/d.img" headers.txt -o "$dir/gr") > /dev/null 2>&1 || true
[ -f "$dir/gr/headers.txt" ] && grep -q 'defconstant rtld-now' "$dir/gr/headers.txt" || { cat "$t/out" >&2; echo "build.sh: no constants from rs2's headers" >&2; exit 1; }
tr -d '\r' < "$dir/gr/headers.txt" > output/stuff-groveled-from-headers.lisp

echo "SBCL: cross-compiling it"
quiet "$dir/host2.log" sh make-host-2.sh < /dev/null
[ -f output/cold-sbcl.core ] || { tail -20 "$dir/host2.log" >&2; exit 1; }

# The tree for the disk: sources and what was made here, not for whom.
disk() { (cd "$src" && find src contrib tlsf-bsd tools-for-build output ./*.lisp ./*.lisp-expr -type f ! -name '*.o' ! -name '*.a' ! -name '*.map' ! -name '*.fasl*' ! -path 'src/runtime/sbcl*' "$@" | sed 's|^\./||') |
    while read -r f; do printf '%s -> SBCL\\%s\n' "$src/$f" "$(echo "$f" | tr / '\\')"; done; echo "$src/src/runtime/sbcl.exe -> SBCL\\sbcl.exe"; }

echo "SBCL: the rest of it, compiled in rs2"
cat > warm1.lisp <<'L'
(sb-fasl::!warm-load "src/cold/warm.lisp")
(sb-ext:exit)
L
cat > warm2.lisp <<'L'
(sb-fasl::!warm-load "make-target-2-load.lisp")
(setf (extern-alien "gc_coalesce_string_literals" char) 2)
(setf sb-c::*merge-pathnames* t)
(setq sb-c::*name-context-file-path-selector* 'truename)
(setq sb-c::*check-consistency* nil)
(let ((sb-ext:*invoke-debugger-hook* (prog1 sb-ext:*invoke-debugger-hook* (sb-ext:enable-debugger))))
 (sb-ext:save-lisp-and-die "output/sbcl.core"))
L
o='--core output/cold-sbcl.core --lose-on-corruption --no-sysinit --no-userinit'
cat > "$dir/warm.cmd" <<C
E:
SET HOME=E:\\
SET SBCL_HOME=E:\\SBCL\\
cd \\SBCL
echo begin
sbcl.exe $o --disable-debugger < warm1.lisp
if not exist obj\\from-self\\warm-vop-usage.txt goto x
sbcl.exe --noinform $o --noprint < warm2.lisp
if exist output\\sbcl.core echo the core is made
:x
echo.
echo end
C
disk > "$dir/warm.man"
TIMEOUT=${SBCL_TIMEOUT:-3600} vm sbcl-warm 600 "$dir/warm.cmd" < "$dir/warm.man"
grep -aq 'the core is made' "$t/out" || { tail -60 "$t/out" >&2; exit 1; }
(cd "$root" && cargo xtask diskget "$t/d.img" 'SBCL\output\sbcl.core' -o "$src/output") > /dev/null

echo "SBCL: its modules"
mods='sb-rt
sb-cltl2
sb-introspect
sb-rotate-byte
sb-md5 sb-rotate-byte.fasl
sb-grovel asdf.fasl
sb-posix
sb-bsd-sockets
sb-concurrency
sb-queue sb-concurrency.fasl
sb-cover sb-md5.fasl
sb-sprof
sb-aclrepl
sb-executable
sb-gmp
sb-mpfr sb-gmp.fasl
sb-capstone
sb-simple-streams sb-posix.fasl sb-bsd-sockets.fasl
sb-simd
sb-manual sb-cltl2.fasl sb-introspect.fasl'
for m in sb-aclrepl sb-bsd-sockets sb-concurrency sb-cover sb-grovel sb-introspect sb-md5 sb-posix sb-queue sb-rotate-byte sb-simd sb-simple-streams sb-sprof; do
    mods="$mods
$m-manual $m.fasl sb-manual.fasl"
done
s='..\..\sbcl.exe --noinform --core ..\..\output\sbcl.core --lose-on-corruption --disable-debugger --no-sysinit --no-userinit'
{
    printf 'E:\nSET HOME=E:/\nSET SBCL_HOME=E:/SBCL/obj/sbcl-home\nSET SBCL_TOP=../../\nSET SBCL_GROVELERS=E:/gr\n'
    printf 'md \\SBCL\\obj\nmd \\SBCL\\obj\\sbcl-home\nmd \\SBCL\\obj\\sbcl-home\\contrib\ncd \\SBCL\\contrib\\asdf\necho begin\n'
    for f in uiop asdf; do
        printf '%s' "$s --eval \"(setf (sb-ext:readtable-base-char-preference *readtable*) :both)\""
        echo " --eval \"(compile-file (parse-namestring \\\"SYS:CONTRIB;ASDF;$f.LISP\\\") :print nil :output-file \\\"E:/SBCL/obj/sbcl-home/contrib/$f.fasl\\\")\" --quit < nul"
    done
    echo "$mods" | while read -r c deps; do
        case $c in sb-manual) d=$c ;; *) d=${c%-manual} ;; esac
        printf 'cd \\SBCL\\contrib\\%s\n%s --load ../make-contrib.lisp %s %s < nul\n' "$d" "$s" "$c" "$deps"
    done
    printf 'echo.\necho end\n' # (The last prompt leaves the line open.)
} > "$dir/contrib.cmd"
{ disk; for f in sb-posix sb-bsd-sockets; do echo "$dir/gr/$f.exe -> gr\\$f.exe"; done; } > "$dir/contrib.man"
TIMEOUT=${SBCL_TIMEOUT:-3600} vm sbcl-contrib 600 "$dir/contrib.cmd" < "$dir/contrib.man"
rm -rf "$out"
mkdir -p "$out/contrib" "$out/doc"
set --
for f in uiop.fasl asdf.fasl $(echo "$mods" | sed 's/ .*//; s/.*/&.fasl &.asd/'); do set -- "$@" "SBCL\\obj\\sbcl-home\\contrib\\$f"; done
(cd "$root" && cargo xtask diskget "$t/d.img" "$@" -o "$out/contrib") > "$dir/get.log" 2>&1 || true
for f in "$@"; do [ -f "$out/contrib/${f##*\\}" ] || { cat "$dir/get.log" "$t/out" | tail -60 >&2; echo "build.sh: no ${f##*\\} was made" >&2; exit 1; }; done
cp src/runtime/sbcl.exe output/sbcl.core "$out/"
cp COPYING CREDITS "$out/doc/"
du -sh "$out"
