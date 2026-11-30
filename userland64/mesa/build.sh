#!/bin/sh
# Mesa for rs2 (docs/GPU.md): OpenGL and OpenGL ES through EGL, as a 64-bit
# DLL (EGL.DLL), cross-built with cc64 (rs2cc is Meson's compiler).
#
#   build.sh            build; results in target/mesa64 (EGL.DLL, include/)
#   build.sh --save     write the changes made in $MESA_DIR's source tree
#                       back to rs2.patch (the tree is a git repository
#                       whose first commit is the release as unpacked)
#
# Needs Python 3, Ninja, clang, bison 3 and flex (Homebrew: `brew install
# bison`, keg-only, is found by itself). Meson and Mako are installed into
# a virtual environment in $MESA_DIR. Mesa's source comes from
# archive.mesa3d.org into $MESA_DIR (work/mesa), where the build goes too.
set -e
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
dir=${MESA_DIR:-$root/work/mesa}
ver=26.3.1
tarsha=4e4e438eac7b840a9383988cbb7c08dad8041da544b9319fc26d319fa7348961
src=$dir/mesa-$ver
if command -v sha256sum > /dev/null; then sha=sha256sum; else sha="shasum -a 256"; fi

if [ "$1" = --save ]; then
    grep -qx /.rs2-patched "$src/.git/info/exclude" 2> /dev/null || echo /.rs2-patched >> "$src/.git/info/exclude"
    (cd "$src" && git add -A && git diff --cached > "$here/rs2.patch")
    patch=$($sha < "$here/rs2.patch")
    echo "$patch" > "$src/.rs2-patched"
    echo "build.sh: $here/rs2.patch saved"
    exit 0
fi

mkdir -p "$dir"
# The source is unpacked again when the patch changes (build.sh --save
# first, to keep edits made in the tree).
patch=$($sha < "$here/rs2.patch")
if [ "$(cat "$src/.rs2-patched" 2> /dev/null)" != "$patch" ]; then
    # Edits in the tree that rs2.patch lacks would be lost.
    if [ -d "$src/.git" ] && [ -f "$src/.rs2-patched" ] &&
        [ "$(cd "$src" && git add -A && git diff --cached | $sha)" != "$(cat "$src/.rs2-patched")" ]; then
        echo "build.sh: $src has changes that rs2.patch lacks: run build.sh --save first" >&2
        exit 1
    fi
    tar=$dir/mesa-$ver.tar.xz
    [ -f "$tar" ] || curl -fL -o "$tar" "https://archive.mesa3d.org/mesa-$ver.tar.xz"
    sum=$($sha < "$tar")
    [ "${sum%% *}" = "$tarsha" ] || { echo "build.sh: $tar does not have SHA-256 $tarsha" >&2; exit 1; }
    rm -rf "$src"
    (cd "$dir" && tar xf "mesa-$ver.tar.xz")
    (cd "$src" && git init -q && echo /.rs2-patched > .git/info/exclude && git add -A && git -c user.name=rs2 -c user.email=rs2@localhost commit -qm "Mesa $ver" &&
        git apply "$here/rs2.patch" && echo "$patch" > .rs2-patched)
fi

# Meson and Mako.
if [ ! -x "$dir/venv/bin/meson" ]; then
    python3 -m venv "$dir/venv"
    "$dir/venv/bin/python" -m pip install -q meson mako pyyaml packaging
fi
# bison 3 (macOS has 2.3).
for b in "$BISON" /opt/homebrew/opt/bison/bin/bison /usr/local/opt/bison/bin/bison bison; do
    [ -n "$b" ] && command -v "$b" > /dev/null || continue
    case $("$b" --version | head -1) in
    *" 2."* | *" 1."*) ;;
    *) bisondir=$(dirname "$(command -v "$b")"); break ;;
    esac
done
[ -n "$bisondir" ] || { echo "build.sh: needs bison 3 or later" >&2; exit 1; }
PATH=$bisondir:$dir/venv/bin:$PATH
export PATH

sysroot=$(rustc --print sysroot)
cat > "$dir/cross.ini" << EOF
[binaries]
c = ['$here/rs2cc', 'c']
cpp = ['$here/rs2cc', 'cpp']
ar = '$(ls "$sysroot"/lib/rustlib/*/bin/llvm-ar | head -1)'
strip = 'true'
[host_machine]
system = 'rs2'
cpu_family = 'x86_64'
cpu = 'x86_64'
endian = 'little'
EOF

# The C and C++ libraries first (Meson's checks link against them).
"$root/userland64/c/cc64.sh" --libcxx
build=$dir/build
if [ ! -f "$build/build.ninja" ]; then
    meson setup "$build" "$src" --cross-file "$dir/cross.ini" -Dbuildtype=release \
        -Dplatforms=rs2 -Degl-native-platform=rs2 -Degl=enabled -Dglx=disabled -Dgbm=disabled \
        -Dgles1=disabled -Dgles2=enabled -Dgallium-drivers=softpipe -Dvulkan-drivers= -Dllvm=disabled \
        -Dzstd=disabled -Dzlib=disabled -Dexpat=disabled -Dvalgrind=disabled -Dlibunwind=disabled \
        -Dxmlconfig=disabled -Dshader-cache=disabled -Dvideo-codecs= -Dbuild-tests=false
fi
ninja -C "$build"

out=$root/target/mesa64
strip=$(ls "$sysroot"/lib/rustlib/*/bin/llvm-objcopy | head -1)
mkdir -p "$out"
"$strip" --strip-all "$build/src/egl/EGL.DLL" "$out/EGL.DLL"
# Headers for programs: cc64 -I target/mesa64/include.
rm -rf "$out/include"
mkdir -p "$out/include"
for d in EGL KHR GLES2 GLES3; do
    cp -R "$src/include/$d" "$out/include/"
done
mkdir -p "$out/include/GL"
cp "$src/include/GL/gl.h" "$src/include/GL/glext.h" "$out/include/GL/"
cp "$src/docs/license.rst" "$out/LICENSE.rst"
ls -l "$out"
