#!/bin/sh
# cargo for this workspace: servo/cargo.sh build --release. bindgen has its
# own clang, which gets our headers from the environment.
dir=$(cd "$(dirname "$0")" && pwd)
export BINDGEN_EXTRA_CLANG_ARGS_x86_64_unknown_linux_gnu="$(sh "$dir/../cflags64.sh" c++ | tr '\n' ' ')"
cd "$dir" && exec cargo "$@"
