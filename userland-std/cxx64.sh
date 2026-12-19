#!/bin/sh
# C++ compiler for C++ code in userland-std's 64-bit programs: cc64.sh with
# libc++'s headers; target/std64/libstdc++.a (the name the cc crate links) is
# libc++ and libc++abi, on Rust's unwinder.
dir=$(cd "$(dirname "$0")" && pwd)
cxx=$dir/../userland64/cxx
exec clang++ $(sh "$dir/cflags64.sh") -nostdinc++ -isystem "$cxx/config" -isystem "$cxx/llvm/libcxx/include" \
    -isystem "$cxx/llvm/libcxxabi/include" -isystem "$dir/include64" -isystem "$dir/../userland64/include" "$@"
