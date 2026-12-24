#!/bin/sh
# mkpatch.sh NAME-VERSION: write patches/NAME-VERSION.patch anew from
# target/patched/NAME-VERSION, where the changes were made; what stands
# before the first file in the patch stays (for a new one: say what it is
# for, and the crate's sha256 as in Cargo.lock).
cd "$(dirname "$0")" || exit
crate=$1
from=$(ls -d "${CARGO_HOME:-$HOME/.cargo}"/registry/src/*/"$crate" | head -1)
to=target/patched/$crate
p=patches/$crate.patch
work=$(mktemp -d) || exit
ln -s "$from" "$work/a"
ln -s "$PWD/$to" "$work/b"
head=$(sed '/^--- a\//,$d' "$p")
(cd "$work" && diff -ruN -x rs2.patch -x .cargo-ok a/ b/ | grep -v '^diff -ruN' | sed -E 's/^((---|\+\+\+) [ab]\/)\/*([^	]*).*/\1\3/') > "$work/diff"
{ printf '%s\n\n' "$head"; cat "$work/diff"; } > "$p"
cp "$p" "$to/rs2.patch"
rm -r "$work"
