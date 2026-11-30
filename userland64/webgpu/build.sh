#!/bin/sh
# WEBGPU.DLL for rs2 (docs/GPU.md): webgpu.h for C and C++ programs, from
# wgpu-native (a Rust cdylib on wgpu) built as a 64-bit rs2 DLL with
# userland-std's toolchain (rs2libc, docs/STD64.md). It draws through
# wgpu's Vulkan backend on VULKAN.DLL (userland64/mesa).
#
#   build.sh            build; results in target/webgpu64 (WEBGPU.DLL,
#                       include/webgpu/{webgpu.h,wgpu.h})
#   build.sh --save     write the changes made in work/webgpu/wgpu-native
#                       back to rs2.patch
#
# wgpu-native comes from GitHub (tag below) into work/webgpu, with the
# wgpu-hal it uses from crates.io; rs2's change to wgpu-hal is
# userland-std/vendor/wgpu-hal-rs2.py. Needs git, curl, Python 3 and the
# host's libclang (bindgen reads webgpu.h): macOS's Command Line Tools
# have it, or set LIBCLANG_PATH.
set -e
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
dir=$root/work/webgpu
src=$dir/wgpu-native
tag=v29.0.1.1
commit=6aed50955d934ac36049ba8d002034841633ae02
if command -v sha256sum > /dev/null; then sha=sha256sum; else sha="shasum -a 256"; fi

if [ "$1" = --save ]; then
    (cd "$src" && git diff > "$here/rs2.patch")
    $sha < "$here/rs2.patch" > "$src/.rs2-patched"
    echo "build.sh: $here/rs2.patch saved"
    exit 0
fi

mkdir -p "$dir"
patch=$($sha < "$here/rs2.patch")
if [ "$(cat "$src/.rs2-patched" 2> /dev/null)" != "$patch" ]; then
    if [ -d "$src/.git" ] && [ -f "$src/.rs2-patched" ] &&
        [ "$(cd "$src" && git diff | $sha)" != "$(cat "$src/.rs2-patched")" ]; then
        echo "build.sh: $src has changes that rs2.patch lacks: run build.sh --save first" >&2
        exit 1
    fi
    rm -rf "$src"
    git clone -q --depth 1 --branch "$tag" --recurse-submodules --shallow-submodules \
        https://github.com/gfx-rs/wgpu-native "$src"
    [ "$(cd "$src" && git rev-parse HEAD)" = "$commit" ] || { echo "build.sh: $tag is not $commit" >&2; exit 1; }
    (cd "$src" && echo /.rs2-patched >> .git/info/exclude && git apply "$here/rs2.patch" && echo "$patch" > .rs2-patched)
fi

# wgpu-native's wgpu-hal with rs2's change (PM window surfaces).
hal=$(grep -A1 '^name = "wgpu-hal"$' "$src/Cargo.lock" | sed -n 's/^version = "\(.*\)"$/\1/p')
if [ "$(cat "$dir/wgpu-hal/.rs2-version" 2> /dev/null)" != "$hal" ]; then
    rm -rf "$dir/wgpu-hal" "$dir/wgpu-hal-$hal"
    curl -fsSL "https://static.crates.io/crates/wgpu-hal/wgpu-hal-$hal.crate" | (cd "$dir" && tar xzf -)
    mv "$dir/wgpu-hal-$hal" "$dir/wgpu-hal"
    python3 "$root/userland-std/vendor/wgpu-hal-rs2.py" "$dir/wgpu-hal"
    echo "$hal" > "$dir/wgpu-hal/.rs2-version"
fi

# bindgen: the host's libclang, the target's headers.
if [ -z "$LIBCLANG_PATH" ]; then
    for d in /Library/Developer/CommandLineTools/usr/lib "$(xcode-select -p 2> /dev/null)/Toolchains/XcodeDefault.xctoolchain/usr/lib"; do
        [ -f "$d/libclang.dylib" ] && LIBCLANG_PATH=$d && break
    done
fi
export LIBCLANG_PATH
BINDGEN_EXTRA_CLANG_ARGS="-isystem $root/userland64/include -D__RS2__"
export BINDGEN_EXTRA_CLANG_ARGS

# Built from userland-std, whose .cargo/config.toml links rs2 modules.
(cd "$root/userland-std" && cargo build --release --target x86_64-unknown-linux-gnu --manifest-path "$src/Cargo.toml")

out=$root/target/webgpu64
strip=$(ls "$(rustc --print sysroot)"/lib/rustlib/*/bin/llvm-objcopy | head -1)
mkdir -p "$out/include/webgpu"
"$strip" --strip-debug "$src/target/x86_64-unknown-linux-gnu/release/libwebgpu.so" "$out/WEBGPU.DLL"
cp "$src/ffi/webgpu-headers/webgpu.h" "$src/ffi/wgpu.h" "$out/include/webgpu/"
cp "$src/LICENSE.MIT" "$out/LICENSE.MIT"
cp "$src/LICENSE.APACHE" "$out/LICENSE.APACHE"
ls -l "$out"
