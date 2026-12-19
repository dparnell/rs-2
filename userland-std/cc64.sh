#!/bin/sh
# C compiler for C code in userland-std's 64-bit programs (the cc crate, with
# .cargo/config.toml): clang, with headers that have rs2libc's layouts
# (include64, then LIBC64's). The functions are in rs2libc and, what it does
# not have, in target/std64/libc.a. (docs/STD64.md, "C and C++")
dir=$(cd "$(dirname "$0")" && pwd)
exec clang $(sh "$dir/cflags64.sh") -isystem "$dir/include64" -isystem "$dir/../userland64/include" "$@"
