#!/bin/sh
# Mesa for rs2 (docs/GPU.md): OpenGL and OpenGL ES through EGL (EGL.DLL) and
# Vulkan (VULKAN.DLL, lavapipe; VNVK.DLL, venus, which VULKAN.DLL loads when
# the virtio-gpu host offers it; ANVVK.DLL, anv, which it loads on an Intel
# GPU; NVKVK.DLL, NVK, on an NVIDIA one), 64-bit DLLs cross-built with cc64 (rs2cc is Meson's compiler),
# rendering with llvmpipe (LLVM: userland64/llvm), or iris and anv on the
# Intel Gen9 GPU (docs/GPU.md).
#
#   build.sh            build; results in target/mesa64 (EGL.DLL, VULKAN.DLL,
#                       include/)
#   build.sh --save     write the changes made in $MESA_DIR's source tree
#                       back to rs2.patch (the tree is a git repository
#                       whose first commit is the release as unpacked)
#
# Needs Python 3, Ninja, clang, bison 3 and flex (Homebrew: `brew install
# bison`, keg-only, is found by itself). Meson and Mako are installed into
# a virtual environment in $MESA_DIR. Mesa's source comes from
# archive.mesa3d.org into $MESA_DIR (work/mesa), where the build goes too.
# iris and anv need Mesa's OpenCL kernels compiled on the build machine:
# mesa_clc and vtn_bindgen2 are built natively into $MESA_DIR/host-build
# from a host LLVM with clang, the SPIR-V/LLVM translator and libclc
# (Homebrew: `brew install llvm spirv-llvm-translator libclc pkgconf`;
# HOST_LLVM_DIR elsewhere).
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
PATH=$dir/venv/bin:$bisondir:$PATH
export PATH

sysroot=$(rustc --print sysroot)
cat > "$dir/cross.ini" << EOF
[binaries]
c = ['$here/rs2cc', 'c']
cpp = ['$here/rs2cc', 'cpp']
rust = ['$here/rs2rustc']
ar = '$(ls "$sysroot"/lib/rustlib/*/bin/llvm-ar | head -1)'
strip = 'true'
[host_machine]
system = 'rs2'
cpu_family = 'x86_64'
cpu = 'x86_64'
endian = 'little'
EOF

# LLVM for llvmpipe and lavapipe: the libraries userland64/llvm/build.sh
# builds (LLVM_DIR=$dir/llvm, the targets below), given to Meson as the
# "llvm" subproject Mesa falls back to when there is no llvm-config.
llvm=${MESA_LLVM_DIR:-$dir/llvm}
llvm_targets="LLVMExecutionEngine LLVMMCJIT LLVMRuntimeDyld LLVMOrcJIT LLVMX86CodeGen LLVMX86AsmParser
    LLVMX86Disassembler LLVMX86Desc LLVMX86Info LLVMPasses LLVMipo LLVMBitWriter LLVMBitReader
    LLVMMCDisassembler LLVMCoroutines LLVMLinker LLVMIRPrinter"
if [ ! -f "$llvm/rs2/lib/libLLVMMCJIT.a" ]; then
    # shellcheck disable=SC2086
    LLVM_DIR=$llvm "$root/userland64/llvm/build.sh" $llvm_targets
fi
llvm_src=$(ls -d "$llvm"/llvm-project-*.src | head -1)
mkdir -p "$src/subprojects/llvm"
grep -qx /subprojects/llvm/ "$src/.git/info/exclude" 2> /dev/null || echo /subprojects/llvm/ >> "$src/.git/info/exclude"
{
    echo "project('llvm', ['cpp'], version : '$(basename "$llvm_src" | sed 's/llvm-project-//; s/.src//')')"
    echo "dep_llvm = declare_dependency("
    echo "  include_directories : include_directories('$llvm_src/llvm/include', '$llvm/rs2/include', is_system : true),"
    echo "  link_args : ["
    for a in "$llvm"/rs2/lib/libLLVM*.a; do echo "    '$a',"; done
    echo "  ],"
    echo "  version : meson.project_version(),"
    echo ")"
    echo "has_rtti = false"
} > "$src/subprojects/llvm/meson.build"

# mesa_clc and vtn_bindgen2 for the build machine.
host=$dir/host-build
hostllvm=${HOST_LLVM_DIR:-$(brew --prefix llvm 2> /dev/null)}
hostpc=
for f in spirv-llvm-translator libclc; do
    p=$(brew --prefix "$f" 2> /dev/null) && hostpc=$hostpc:$p/lib/pkgconfig:$p/share/pkgconfig
done
[ -x "$hostllvm/bin/llvm-config" ] || { echo "build.sh: needs a host LLVM with clang (brew install llvm spirv-llvm-translator libclc pkgconf)" >&2; exit 1; }
if [ ! -f "$host/build.ninja" ]; then
    PATH=$hostllvm/bin:$PATH PKG_CONFIG_PATH=${hostpc#:} meson setup "$host" "$src" -Dbuildtype=release -Dplatforms= \
        -Dgallium-drivers= -Dvulkan-drivers= -Dglx=disabled -Degl=disabled -Dgbm=disabled -Dopengl=false \
        -Dgles1=disabled -Dgles2=disabled -Dmesa-clc=enabled -Dinstall-mesa-clc=true -Dllvm=enabled \
        -Dshared-llvm=enabled -Dzstd=disabled -Dxmlconfig=disabled -Dvalgrind=disabled -Dlibunwind=disabled \
        -Dvideo-codecs= -Dbuild-tests=false
fi
PATH=$hostllvm/bin:$PATH ninja -C "$host" src/compiler/clc/mesa_clc src/compiler/spirv/vtn_bindgen2
PATH=$host/src/compiler/clc:$host/src/compiler/spirv:$PATH
export PATH

# The C and C++ libraries first (Meson's checks link against them).
"$root/userland64/c/cc64.sh" --libcxx

# NVK (NVIDIA) is C and Rust: Rust's library for Linux, whose needs
# src/rs2rust and LIBC64.DLL meet, and the generators of the bindings
# between the two, which read the C headers with the host LLVM's libclang.
rustup target add x86_64-unknown-linux-gnu
for t in bindgen-cli@0.72.1 cbindgen@0.29.0; do
    b=${t%%@*}
    "$dir/tools/bin/${b%-cli}" --version 2> /dev/null | grep -qF "${t#*@}" || cargo install --locked --root "$dir/tools" "$t"
done
PATH=$dir/tools/bin:$PATH
LIBCLANG_PATH=$("$hostllvm/bin/llvm-config" --libdir)
BINDGEN_EXTRA_CLANG_ARGS="$("$root/userland64/c/cc64.sh" --flags C) -idirafter $("$hostllvm/bin/clang" -print-resource-dir)/include -fvisibility=default"
export PATH LIBCLANG_PATH BINDGEN_EXTRA_CLANG_ARGS
build=$dir/build
options="-Dbuildtype=release -Dplatforms=rs2 -Degl-native-platform=rs2 -Degl=enabled -Dglx=disabled
    -Dgbm=disabled -Dgles1=disabled -Dgles2=enabled -Dgallium-drivers=llvmpipe,softpipe,virgl,svga,iris,zink
    -Dvulkan-drivers=swrast,virtio,intel,nouveau -Dmesa-clc=system -Dprecomp-compiler=system -Dintel-rt=disabled
    -Dllvm=enabled -Dshared-llvm=disabled -Dcpp_rtti=false -Dzstd=disabled -Dzlib=disabled -Dexpat=disabled
    -Dvalgrind=disabled -Dlibunwind=disabled -Dxmlconfig=disabled -Dshader-cache=enabled -Dvideo-codecs=
    -Dbuild-tests=false"
# A new set of options is a new build directory.
if [ "$(cat "$build/.rs2-options" 2> /dev/null)" != "$options" ]; then
    rm -rf "$build"
fi
if [ ! -f "$build/build.ninja" ]; then
    # shellcheck disable=SC2086
    meson setup "$build" "$src" --cross-file "$dir/cross.ini" $options
    echo "$options" > "$build/.rs2-options"
fi
ninja -C "$build"

out=$root/target/mesa64
strip=$(ls "$sysroot"/lib/rustlib/*/bin/llvm-objcopy | head -1)
mkdir -p "$out"
"$strip" --strip-all "$build/src/egl/EGL.DLL" "$out/EGL.DLL"
"$strip" --strip-all "$build/src/gallium/targets/lavapipe/VULKAN.DLL" "$out/VULKAN.DLL"
"$strip" --strip-all "$build/src/virtio/vulkan/VNVK.DLL" "$out/VNVK.DLL"
"$strip" --strip-all "$build/src/intel/vulkan/ANVVK.DLL" "$out/ANVVK.DLL"
"$strip" --strip-all "$build/src/nouveau/vulkan/NVKVK.DLL" "$out/NVKVK.DLL"
# Headers for programs: cc64 -I target/mesa64/include.
rm -rf "$out/include"
mkdir -p "$out/include"
for d in EGL KHR GLES2 GLES3 vulkan vk_video; do
    cp -R "$src/include/$d" "$out/include/"
done
mkdir -p "$out/include/GL"
cp "$src/include/GL/gl.h" "$src/include/GL/glext.h" "$out/include/GL/"
cp "$src/docs/license.rst" "$out/LICENSE.rst"
ls -l "$out"
