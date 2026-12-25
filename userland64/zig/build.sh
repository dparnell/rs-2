#!/bin/sh
# Zig for rs2 (docs/ZIG.md): the official source release with rs2.patch. The
# official compiler for this machine makes a patched one, that makes the C
# source of the compiler for rs2, and cc64 its ZIG.EXE. (It has no LLVM in
# it: Zig's own x86-64 backend makes the code, the SDK's LLD.EXE links and
# its CLANG.EXE compiles C.)
#
#   build.sh            -> target/zig64/{zig.exe,lib,cacert.pem,LICENSE.TXT}
#                          and target/zig64.host, the cross compiler
#
# ZIG_WORK: where it is unpacked and built (work/zig).
set -e
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
work=${ZIG_WORK:-$root/work/zig}
out=$root/target/zig64
cc=$root/userland64/c/cc64.sh
v=0.17.1
src=$work/zig-$v
mkdir -p "$work" "$root/target"

get() {     # FILE SHA256 [URL]
    [ -f "$work/$1" ] || curl -fL --retry 3 -o "$work/$1" "${3:-https://ziglang.org/download/$v/$1}"
    [ "$( (shasum -a 256 "$work/$1" 2> /dev/null || sha256sum "$work/$1") | cut -d' ' -f1)" = "$2" ] || {
        echo "$work/$1 is not the file this was made for" >&2
        exit 1
    }
}
case $(uname -s)-$(uname -m) in
Darwin-arm64)  h=zig-aarch64-macos-$v sum=75f1bc7a1e9852f17ec9a0c1895f767c4ec56d46bc8a834920eece1d0359dd8d ;;
Linux-x86_64)  h=zig-x86_64-linux-$v sum=3581863e3cbcfd0fce0efc682ce7e9e93da96668a977791d356a26d2a7e9b17a ;;
Linux-aarch64) h=zig-aarch64-linux-$v sum=a1546d5646eb184437918d6635ca6b762a0e889eac09cef720ee7a1ed3fe7795 ;;
*) echo "No Zig compiler is known here for $(uname -s) $(uname -m)" >&2; exit 1 ;;
esac
get "$h.tar.xz" "$sum"
get "zig-$v.tar.xz" 1e89bf06610b769a8c77676c6c8d54b093a0db60f4891f2f91014829012f0e24
roots=webpki-roots-1.0.11
get "$roots.crate" f5f280bbb2b287bc8e7de7e3852945a0ff50d1bbcb5ed42b6c7a568c546df171 "https://static.crates.io/crates/webpki-roots/$roots.crate"
[ -x "$work/$h/zig" ] || tar xJf "$work/$h.tar.xz" -C "$work"

# Unpacked anew when the patch has changed (KEEP=1: the source as it is).
stamp=$work/patched
if [ -z "$KEEP" ] && ! cmp -s "$here/rs2.patch" "$stamp"; then
    rm -rf "$src"
    tar xJf "$work/zig-$v.tar.xz" -C "$work"
    (cd "$src" && patch -s -p1 < "$here/rs2.patch")
    cp "$here/rs2.patch" "$stamp"
fi

$cc --libc
b=$work/build
mkdir -p "$b"
cp "$here/config.zig" "$b/config.zig"
export ZIG_GLOBAL_CACHE_DIR="$work/cache" ZIG_LOCAL_CACHE_DIR="$work/cache"
zig="--dep build_options -Mroot=$src/src/main.zig -Mbuild_options=$b/config.zig"
echo "The cross compiler"
"$work/$h/zig" build-exe --zig-lib-dir "$src/lib" -lc -OReleaseFast --stack 67108864 --name zig2 -femit-bin="$b/zig2" $zig

# The C library's headers are all it needs of an SDK here.
export RS2SDK="$root/userland64"
own="$b/zig2"
flags="--zig-lib-dir $src/lib -target x86_64-rs2 -ofmt=c -OReleaseFast -lc"
cflags="-std=c99 -O2 -g0 -w -fbracket-depth=512 -fwrapv -fno-strict-aliasing -I $src/lib"
echo "ZIG.EXE"
"$own" build-exe $flags --name zig -femit-bin="$b/zig.c" $zig
"$own" build-obj $flags --name compiler_rt -femit-bin="$b/compiler_rt.c" -Mroot="$src/lib/compiler_rt.zig"
$cc -c -o "$b/compiler_rt.o" $cflags "$b/compiler_rt.c"
$cc -c -o "$b/zig.o" $cflags "$b/zig.c"

rm -rf "$out" "$out.host"
mkdir -p "$out/lib" "$out.host"
$cc -o "$out/zig.exe" "$b/zig.o" "$b/compiler_rt.o"
cp "$b/zig2" "$out.host/zig"
# Not the other systems' C libraries and LLVM's C++ library, whose sources
# take an LLVM in the compiler.
for f in build-web c c.zig compiler compiler_rt compiler_rt.zig docs fuzzer.zig include init std ubsan_rt.zig zig.h; do
    cp -R "$src/lib/$f" "$out/lib/"
done
cp "$src/LICENSE" "$out/LICENSE.TXT"
# (std.http's certificates, as there is no system's list of them.)
tar xzf "$work/$roots.crate" -O "$roots/src/lib.rs" |
    sed -n '/-----BEGIN CERTIFICATE-----/,/-----END CERTIFICATE-----/s/^ *\* //p' > "$out/cacert.pem"
[ "$(grep -c BEGIN "$out/cacert.pem")" -gt 100 ] || { echo "build.sh: no root certificates" >&2; exit 1; }
du -sh "$out"
