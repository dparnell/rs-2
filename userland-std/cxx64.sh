#!/bin/sh
# C++ compiler for C++ code in userland-std's 64-bit programs: cc64.sh with
# libc++'s headers; target/std64/libstdc++.a (the name the cc crate links) is
# libc++ and libc++abi, on Rust's unwinder.
dir=$(cd "$(dirname "$0")" && pwd)
exec ${CLANG:-clang} --driver-mode=g++ $(sh "$dir/cflags64.sh" c++) "$@"
