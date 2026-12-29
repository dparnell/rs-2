#!/bin/sh
# Steel Bank Common Lisp for the developer disk (docs/LISP.md): the
# project's own Windows release (x64), which runs on rs2 as it is.
#
#   build.sh      (results in target/sbcl: sbcl.exe, sbcl.core, contrib, doc)
#
# The package comes from SourceForge into $SBCL_DIR (work/sbcl-dl), its
# licence from the sources of the same version.
set -e
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
dir=${SBCL_DIR:-$root/work/sbcl-dl}
ver=2.6.11
if command -v sha256sum > /dev/null; then sha=sha256sum; else sha="shasum -a 256"; fi
mkdir -p "$dir"
# get FILE URL SHA-256
get() {
    [ -f "$dir/$1" ] || { curl -fL -o "$dir/$1.part" "$2" && mv "$dir/$1.part" "$dir/$1"; }
    sum=$($sha < "$dir/$1")
    [ "${sum%% *}" = "$3" ] || { echo "build.sh: $dir/$1 does not have SHA-256 $3" >&2; exit 1; }
}
get "sbcl-$ver.msi" "https://downloads.sourceforge.net/project/sbcl/sbcl/$ver/sbcl-$ver-x86-64-windows-binary.msi" \
    6e95e95b6b86f479d91d72b58cd4d693d9cce734320f1875f8c88703364bc4e4
get "COPYING-$ver" "https://raw.githubusercontent.com/sbcl/sbcl/sbcl-$ver/COPYING" f59deef2f19f465e5fbcb46a89b9c446e34585241da62735f3ee09d041981488
get "CREDITS-$ver" "https://raw.githubusercontent.com/sbcl/sbcl/sbcl-$ver/CREDITS" 13882f53ed0966828a94a31865cea776f03758ac3f67da4eafe68ddfb78405dc
out=$root/target/sbcl
rm -rf "$out"
mkdir -p "$out/doc"
(cd "$root" && cargo run -q --release -p msi --example msix -- "$dir/sbcl-$ver.msi" "$out")
for f in COPYING CREDITS; do cp "$dir/$f-$ver" "$out/doc/$f"; done
for f in sbcl.exe sbcl.core contrib/asdf.fasl; do [ -f "$out/$f" ] || { echo "build.sh: no $f in the package" >&2; exit 1; }; done
du -sh "$out"
