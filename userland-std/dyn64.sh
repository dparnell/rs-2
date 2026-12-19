#!/bin/sh
# Programs that share a Rust DLL's std (docs/STD64.md):
#
#   dyn64.sh PACKAGE        (a program; built in target/dyn64)
#   dyn64.sh --sysroot      (only make the sysroot, and print its path)
#
# rustc takes std from a dylib the program uses only if std itself has no
# dylib: rustup's sysroot has a libstd.so (Linux's). This makes a sysroot
# without it, of links, and builds with it.
set -e
dir=$(cd "$(dirname "$0")" && pwd)
t=x86_64-unknown-linux-gnu
from=$(rustc --print sysroot)/lib/rustlib/$t/lib
sys=$dir/target/sysroot64
to=$sys/lib/rustlib/$t/lib
# (Kept while it is this toolchain's: builds may run at the same time.)
if [ "$(cat "$sys/from" 2>/dev/null)" != "$from $(rustc -V)" ]; then
    rm -rf "$sys"
    mkdir -p "$to"
    for f in "$from"/*.rlib "$from"/*.rmeta; do
        ln -s "$f" "$to/"
    done
    echo "$from $(rustc -V)" > "$sys/from"
fi
if [ "$1" = --sysroot ]; then
    echo "$sys"
    exit
fi
cd "$dir"
exec cargo rustc --release --target $t --target-dir target/dyn64 -p "$1" \
    --config "target.$t.rustflags=['--sysroot', '$sys']" -- -C prefer-dynamic
