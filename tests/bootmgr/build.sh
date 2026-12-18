#!/bin/sh
# Assemble the Boot Manager test boot sector (testvbr.S) into
# bin/TESTVBR.BIN (512 bytes, linked at 0x7C00): cargo xtask bmdisk puts
# it into the test disk's "other system" partition.
set -e
here=$(cd "$(dirname "$0")" && pwd)
objcopy=$(ls ~/.rustup/toolchains/*/lib/rustlib/*/bin/llvm-objcopy 2>/dev/null | head -1)
lld=$(ls ~/.rustup/toolchains/*/lib/rustlib/*/bin/rust-lld 2>/dev/null | head -1)
mkdir -p "$here/bin"
tmp=${TMPDIR:-/tmp}/rs2-bmtest.$$
mkdir -p "$tmp"
clang -target i386-unknown-none-elf -c "$here/testvbr.S" -o "$tmp/t.o"
"$lld" -flavor gnu -m elf_i386 --image-base=0 -Ttext=0x7C00 -e _start "$tmp/t.o" -o "$tmp/t.elf"
"$objcopy" -O binary "$tmp/t.elf" "$here/bin/TESTVBR.BIN"
rm -rf "$tmp"
