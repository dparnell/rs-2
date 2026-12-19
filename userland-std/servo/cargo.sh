#!/bin/sh
# cargo for this workspace: servo/cargo.sh build --release. bindgen has its
# own clang, which gets our headers from the environment.
dir=$(cd "$(dirname "$0")" && pwd)
export BINDGEN_EXTRA_CLANG_ARGS_x86_64_unknown_linux_gnu="$(sh "$dir/../cflags64.sh" c++ | tr '\n' ' ')"
cd "$dir" || exit

# Crates with changes of ours (patches/NAME-VERSION.patch): the registry's
# source, or the same file from crates.io, patched, in target/patched
# (Cargo.toml's [patch.crates-io]). Made again when the patch changes.
for p in patches/*.patch; do
    crate=$(basename "$p" .patch)
    to=target/patched/$crate
    cmp -s "$p" "$to/rs2.patch" && continue
    rm -rf "$to" "$to.new"
    mkdir -p "$to.new"
    from=$(ls -d "${CARGO_HOME:-$HOME/.cargo}"/registry/src/*/"$crate" 2>/dev/null | head -1)
    if [ -n "$from" ]; then
        cp -R "$from/." "$to.new/"
    else
        curl -sSfL "https://static.crates.io/crates/${crate%-*}/$crate.crate" -o "$to.crate" || exit
        echo "$(sed -n 's/^sha256: //p' "$p")  $to.crate" | shasum -a 256 -c - || exit
        tar -xzf "$to.crate" -C "$to.new" --strip-components 1 || exit
    fi
    patch -s -p1 -d "$to.new" < "$p" || exit
    cp "$p" "$to.new/rs2.patch"
    mv "$to.new" "$to"
done
# freetype-sys wants the system's zlib.h: libz-sys has one (its code is in
# the program too). (After the patches, without which cargo cannot read the
# workspace.)
zlib=$(sed -n '/^name = "libz-sys"$/{n;s/^version = "\(.*\)"$/\1/p;}' Cargo.lock)
h=$(ls -d "${CARGO_HOME:-$HOME/.cargo}"/registry/src/*/libz-sys-"$zlib"/src/zlib 2>/dev/null | head -1)
[ -n "$h" ] || { cargo fetch && h=$(ls -d "${CARGO_HOME:-$HOME/.cargo}"/registry/src/*/libz-sys-"$zlib"/src/zlib | head -1); } || exit
export CFLAGS_x86_64_unknown_linux_gnu="-idirafter $h"
exec cargo "$@"
