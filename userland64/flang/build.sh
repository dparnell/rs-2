#!/bin/sh
# Flang, LLVM's Fortran compiler, for rs2 (docs/FORTRAN.md): cross-built with
# cc64.sh through userland64/cmake, as userland64/llvm/build.sh does clang.
#
#   build.sh      (results in target/flang64: bin/FLANG.EXE, the modules of
#                  the language in include/flang, lib/libflang_rt.runtime.a)
#
# Needs CMake, Ninja, clang and about 15 GB; an hour or two on a fast
# computer: a Flang that runs here is built first, to compile the modules.
# LLVM's source comes from GitHub into $FLANG_DIR (work/flang).
# JOBS: how many compilers at once (all processors).
set -e
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
dir=${FLANG_DIR:-$root/work/flang}
ver=21.1.8
tarsha=4633a23617fa31a3ea51242586ea7fb1da7140e426bd62fc164261fe036aa142
src=$dir/llvm-project-$ver.src
ninja="ninja ${JOBS:+-j $JOBS}"
mkdir -p "$dir"
if command -v sha256sum > /dev/null; then sha=sha256sum; else sha="shasum -a 256"; fi
patch=$(cat "$root/userland64/llvm/rs2.patch" "$here/rs2.patch" | $sha)
if [ "$(cat "$src/.rs2-patched" 2> /dev/null)" != "$patch" ]; then
    tar=$dir/llvm.tar.xz
    [ -f "$tar" ] || [ ! -f "$root/work/llvm/llvm.tar.xz" ] || tar=$root/work/llvm/llvm.tar.xz
    [ -f "$tar" ] || curl -fL -o "$tar" "https://github.com/llvm/llvm-project/releases/download/llvmorg-$ver/llvm-project-$ver.src.tar.xz"
    sum=$($sha < "$tar")
    [ "${sum%% *}" = "$tarsha" ] || { echo "build.sh: $tar does not have SHA-256 $tarsha" >&2; exit 1; }
    rm -rf "$src"
    parts=
    for p in llvm lld clang cmake libunwind third-party mlir flang flang-rt runtimes openmp; do parts="$parts llvm-project-$ver.src/$p"; done
    (cd "$dir" && tar xf "$tar" $parts)
    (cd "$src" && patch -s -p1 < "$root/userland64/llvm/rs2.patch" && patch -s -p1 < "$here/rs2.patch" && echo "$patch" > .rs2-patched)
fi
common="-G Ninja -S $src/llvm -DLLVM_TARGETS_TO_BUILD=X86 -DLLVM_ENABLE_PROJECTS=clang;mlir;flang
    -DLLVM_INCLUDE_TESTS=OFF -DFLANG_INCLUDE_TESTS=OFF -DMLIR_INCLUDE_TESTS=OFF -DLLVM_INCLUDE_BENCHMARKS=OFF
    -DLLVM_INCLUDE_EXAMPLES=OFF -DLLVM_INCLUDE_DOCS=OFF -DLLVM_ENABLE_ZLIB=OFF -DLLVM_ENABLE_ZSTD=OFF -DLLVM_ENABLE_LIBXML2=OFF
    -DLLVM_APPEND_VC_REV=OFF -DLLVM_FORCE_VC_REVISION=llvmorg-$ver -DLLVM_FORCE_VC_REPOSITORY=llvm -DLLVM_PARALLEL_LINK_JOBS=2"
[ -f "$dir/host/build.ninja" ] || cmake $common -B "$dir/host" -DCMAKE_BUILD_TYPE=Release
$ninja -C "$dir/host" llvm-tblgen llvm-min-tblgen clang-tblgen mlir-tblgen mlir-linalg-ods-yaml-gen flang
"$root/userland64/c/cc64.sh" --libcxx
triple=x86_64-unknown-rs2
[ -f "$dir/rs2/build.ninja" ] || cmake $common -B "$dir/rs2" -DCMAKE_TOOLCHAIN_FILE="$root/userland64/cmake/rs2.cmake" \
    -DCMAKE_BUILD_TYPE=MinSizeRel -DLLVM_HOST_TRIPLE=$triple -DLLVM_DEFAULT_TARGET_TRIPLE=$triple \
    -DLLVM_NATIVE_TOOL_DIR="$dir/host/bin" -DLLVM_TABLEGEN="$dir/host/bin/llvm-tblgen" -DCLANG_TABLEGEN="$dir/host/bin/clang-tblgen" \
    -DMLIR_TABLEGEN="$dir/host/bin/mlir-tblgen" -DMLIR_LINALG_ODS_YAML_GEN="$dir/host/bin/mlir-linalg-ods-yaml-gen" \
    -DLLVM_INCLUDE_UTILS=OFF -DLLVM_BUILD_TOOLS=OFF -DLLVM_ENABLE_LIBEDIT=OFF -DLLVM_ENABLE_LIBPFM=OFF -DLLVM_ENABLE_PLUGINS=OFF \
    -DLLVM_ENABLE_BACKTRACES=OFF -DLLVM_ENABLE_CRASH_OVERRIDES=OFF -DLLVM_ENABLE_BINDINGS=OFF -DLLVM_ENABLE_WARNINGS=OFF \
    -DCLANG_ENABLE_STATIC_ANALYZER=OFF -DCLANG_PLUGIN_SUPPORT=OFF
$ninja -C "$dir/rs2" flang
