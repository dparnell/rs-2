#!/bin/sh
# clang's flags for cc64.sh and, with the argument c++, cxx64.sh.
# __linux__ is defined (it is std's target), and so are __RS2__ and
# __OS2__; __GLIBC__ is not.
dir=$(cd "$(dirname "$0")" && pwd)
cxx=$dir/../userland64/cxx
echo --target=x86_64-unknown-linux-gnu -D__RS2__ -D__OS2__ -D_RS2_STD -nostdlibinc -fno-stack-protector \
    -U_FORTIFY_SOURCE -fPIC -fno-plt -Xclang -fstack-clash-protection -B"$dir/bin"
[ "$1" = c++ ] && echo -nostdinc++ -isystem "$cxx/config" -isystem "$cxx/llvm/libcxx/include" -isystem "$cxx/llvm/libcxxabi/include"
echo -isystem "$dir/include64" -isystem "$dir/../userland64/include"
