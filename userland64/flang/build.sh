#!/bin/sh
# Flang, LLVM's Fortran compiler, for rs2 (docs/FORTRAN.md): cross-built with
# cc64.sh through userland64/cmake, as userland64/llvm/build.sh does clang.
#
#   build.sh      (results in target/flang64: bin/FLANG.EXE, the modules of
#                  the language in include/flang, lib/libflang_rt.runtime.a)
#   build.sh host only the first half: a Flang and tools for this machine, in
#                  $FLANG_DIR/host/bin; host/done there tells later runs so
#
# Needs CMake, Ninja, clang and about 15 GB; an hour or two on a fast
# computer: a Flang that runs here is built first, to compile the modules.
# LLVM's source comes from GitHub into $FLANG_DIR (work/flang).
# JOBS: how many compilers at once (all processors); FLANG_JOBS: how many for
# Flang's own files, which take up to 4 GB of memory each.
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
    -DLLVM_APPEND_VC_REV=OFF -DLLVM_FORCE_VC_REVISION=llvmorg-$ver -DLLVM_FORCE_VC_REPOSITORY=llvm -DLLVM_PARALLEL_LINK_JOBS=2
    -DCMAKE_DISABLE_PRECOMPILE_HEADERS=ON ${FLANG_JOBS:+-DFLANG_PARALLEL_COMPILE_JOBS=$FLANG_JOBS}"
if [ "$(cat "$dir/host/done" 2> /dev/null)" != "$patch" ]; then
    [ -f "$dir/host/build.ninja" ] || cmake $common -B "$dir/host" -DCMAKE_BUILD_TYPE=Release
    $ninja -C "$dir/host" llvm-tblgen llvm-min-tblgen clang-tblgen mlir-tblgen mlir-linalg-ods-yaml-gen llvm-ar flang
    echo "$patch" > "$dir/host/done"
fi
[ "$1" != host ] || exit 0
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

out=$root/target/flang64
rm -rf "$out"
mkdir -p "$out/bin" "$out/include/flang" "$out/lib" "$dir/rt"
flang="$dir/host/bin/flang --target=$triple"

# The language's modules (flang/tools/f18/CMakeLists.txt, which leaves them
# out when cross-compiling; the ones for PowerPC and CUDA are not taken).
# Flang looks for them in ../include/flang only, seen from its own directory.
mods=$src/flang/module
inc=$dir/host/include/flang
mkdir -p "$inc"
for m in __fortran_builtins __fortran_type_info __fortran_ieee_exceptions iso_fortran_env_impl iso_c_binding \
    ieee_exceptions ieee_arithmetic ieee_features iso_fortran_env; do
    $flang -cpp -fsyntax-only -module-dir "$inc" "$mods/$m.f90"
    cp "$inc/$m.mod" "$out/include/flang/"
done

# The runtime library (flang-rt/lib/runtime/CMakeLists.txt).
printf '#define HAVE_STRERROR_R 1\n' > "$dir/rt/config.h"
rt=$src/flang-rt/lib/runtime
rm -f "$dir"/rt/*.o
cat > "$dir/rtcc.sh" <<'E2'
# rtcc.sh CC64 OUTDIR SRC RS2BUILD FILE: one file of the runtime library.
b=$(basename "$5"); o=$2/${b%.*}.o
case $b in *.c) std= ;; *) std="-std=c++17 -fno-rtti -fno-exceptions" ;; esac
exec "$1" -c -o "$o" -O2 $std -DNDEBUG -w -I"$2" -I"$3/flang-rt/include" -I"$3/flang/include" -I"$3/llvm/include" \
    -I"$4/include" -I"$4/tools/flang/include" -idirafter "$3/clang/lib/Headers" "$5"
E2
ls "$rt"/*.cpp "$rt"/*.c "$src"/flang/lib/Decimal/*.cpp |
    xargs -P "${JOBS:-$(getconf _NPROCESSORS_ONLN)}" -n 1 sh "$dir/rtcc.sh" "$root/userland64/c/cc64.sh" "$dir/rt" "$src" "$dir/rs2"
$flang -cpp -O2 -c -module-dir "$dir/rt" -o "$dir/rt/iso_fortran_env_impl.o" "$mods/iso_fortran_env_impl.f90"
ar=${LLVM_AR:-$dir/host/bin/llvm-ar}
rm -f "$out/lib/libflang_rt.runtime.a"
"$ar" crs "$out/lib/libflang_rt.runtime.a" "$dir"/rt/*.o
cp "$src/flang/include/flang/ISO_Fortran_binding.h" "$out/include/flang/"
strip=$(ls -d "$(rustc --print sysroot)"/lib/rustlib/*/bin/llvm-objcopy | head -1)
"$strip" --strip-all "$dir/rs2/bin/flang.EXE" "$out/bin/FLANG.EXE"
cp "$src/flang/LICENSE.TXT" "$out/"
du -sh "$out"
