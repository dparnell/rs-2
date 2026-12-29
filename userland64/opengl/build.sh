#!/bin/sh
# OGL64.DLL for rs2 (docs/GPU.md, "PGL"): what 32-bit OS/2 programs reach
# through OPENGL.DLL (userland/opengl), in long mode: GL from Mesa's
# EGL.DLL, GLU (Mesa's GLU 9.0.3, built in) and PGL (pgl.c, on EGL).
#
#   build.sh        build; result in target/opengl64/OGL64.DLL
#
# Needs target/mesa64 (userland64/mesa/build.sh) first. GLU's source comes
# from archive.mesa3d.org into work/opengl; tools/scripts/gen_opengl.py
# reads its glu.h when it regenerates dispatch.c and dispatch64.c.
set -e
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
dir=$root/work/opengl
glu=$dir/dl/glu-9.0.3
mesa=$root/target/mesa64
out=$root/target/opengl64
sha_glu=bd43fe12f374b1192eb15fe20e45ff456b9bc26ab57f0eee919f96ca0f8a330f
if command -v sha256sum > /dev/null; then sha=sha256sum; else sha="shasum -a 256"; fi

[ -f "$mesa/EGL.DLL" ] || { echo "build.sh: no $mesa/EGL.DLL: run userland64/mesa/build.sh first" >&2; exit 1; }

if [ ! -f "$glu/meson.build" ]; then
    mkdir -p "$dir/dl"
    curl -fsSL -o "$dir/dl/glu-9.0.3.tar.xz" https://archive.mesa3d.org/glu/glu-9.0.3.tar.xz
    [ "$($sha < "$dir/dl/glu-9.0.3.tar.xz" | cut -d' ' -f1)" = "$sha_glu" ] || { echo "build.sh: GLU's checksum differs" >&2; exit 1; }
    (cd "$dir/dl" && tar xJf glu-9.0.3.tar.xz)
fi

cc64() { (cd "$root" && cargo run -q --release -p cc64 -- "$@"); }
obj=$dir/obj
mkdir -p "$obj" "$out"
flags="-O2 -DNDEBUG -DLIBRARYBUILD -I $mesa/include -I $glu/include -Wno-everything"
srcs=$(grep -o "'[^']*\.c[c]*'" "$glu/src/meson.build" | tr -d "'")
objs=
for s in $srcs; do
    o=$obj/$(echo "$s" | tr / _).o
    d=$(dirname "$glu/src/$s")
    if [ ! -f "$o" ] || [ "$glu/src/$s" -nt "$o" ]; then
        # (GLU's sources include their neighbours' headers by bare name.)
        cc64 -c $flags -I "$glu/src/include" -I "$glu/src/libnurbs/internals" -I "$glu/src/libnurbs/interface" \
            -I "$glu/src/libnurbs/nurbtess" -I "$d" "$glu/src/$s" -o "$o"
    fi
    objs="$objs $o"
done
for s in ogl64.c dispatch.c dispatch64.c pgl.c wgl.c glucb.c ci.c; do
    o=$obj/$s.o
    cc64 -c -O2 -Wall -I "$mesa/include" -I "$glu/include" "$here/$s" -o "$o"
    objs="$objs $o"
done
cc64 -o "$out/OGL64.DLL" --dll --cxx $objs "$mesa/EGL.DLL"
ls -l "$out/OGL64.DLL"
