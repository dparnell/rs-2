#!/bin/sh
# cargo for this workspace: servo/cargo.sh build --release. bindgen has its
# own clang, which gets our headers from the environment.
dir=$(cd "$(dirname "$0")" && pwd)
export BINDGEN_EXTRA_CLANG_ARGS_x86_64_unknown_linux_gnu="$(sh "$dir/../cflags64.sh" c++ | tr '\n' ' ')"
# freetype-sys wants the system's zlib.h: libz-sys has one (its code is in
# the program too).
cd "$dir" || exit
zlib=$(sed -n '/^name = "libz-sys"$/{n;s/^version = "\(.*\)"$/\1/p;}' Cargo.lock)
h=$(ls -d "${CARGO_HOME:-$HOME/.cargo}"/registry/src/*/libz-sys-"$zlib"/src/zlib 2>/dev/null | head -1)
[ -n "$h" ] || { cargo fetch && h=$(ls -d "${CARGO_HOME:-$HOME/.cargo}"/registry/src/*/libz-sys-"$zlib"/src/zlib | head -1); } || exit
export CFLAGS_x86_64_unknown_linux_gnu="-idirafter $h"
exec cargo "$@"
