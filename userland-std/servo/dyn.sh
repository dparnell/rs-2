#!/bin/sh
# Cargo for JSENGINE.DLL and the programs that share it, its std included
# (../dyn64.sh, docs/STD64.md "DLLs"): dyn.sh PACKAGE [ARGS of cargo]. Built
# in target/dyn.
cd "$(dirname "$0")" || exit
sys=$(../dyn64.sh --sysroot) || exit
pkg=$1
shift
exec ./cargo.sh rustc --release --target-dir target/dyn -p "$pkg" "$@" \
    --config "target.x86_64-unknown-linux-gnu.rustflags=['--sysroot', '$sys']" -- -C prefer-dynamic
