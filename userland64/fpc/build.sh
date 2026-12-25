#!/bin/sh
# Free Pascal for the developer disk (docs/PASCAL.md): the project's own
# OS/2 release, a 32-bit compiler that runs on rs2 as it is.
#
#   build.sh      (results in target/fpc: bin/os2, dll, units, msg, doc)
#
# The archive comes from SourceForge into $FPC_DIR (work/fpc).
set -e
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
dir=${FPC_DIR:-$root/work/fpc}
zipsha=9166c12b09b8fdca20e0ad6ccb3ed6327bba0f7d11c75ac7f12c97b15bde87fa
zip=$dir/os2324full.zip
mkdir -p "$dir"
if command -v sha256sum > /dev/null; then sha=sha256sum; else sha="shasum -a 256"; fi
[ -f "$zip" ] || curl -fL -o "$zip" "https://downloads.sourceforge.net/project/freepascal/OS_2/3.2.4/os2324full.zip"
sum=$($sha < "$zip")
[ "${sum%% *}" = "$zipsha" ] || { echo "build.sh: $zip does not have SHA-256 $zipsha" >&2; exit 1; }
out=$root/target/fpc
tmp=$(mktemp -d "${TMPDIR:-/tmp}/fpc.XXXXXX")
trap 'rm -rf "$tmp"' EXIT
(cd "$tmp" && unzip -q "$zip" '*os2.zip')
rm -rf "$out"
mkdir -p "$out"
# (Archives of the release in which nothing is packed twice; make, cp, rm
# and GDB stay out: they would get in the way of others in PATH.)
for z in "$tmp"/*os2.zip; do
    case $z in
    */makeos2.zip | */gdbos2.zip) ;;
    *) (cd "$out" && unzip -q -o "$z") ;;
    esac
done
rm -rf "$out/book" "$out/fpmkinst" "$out/bin/os2/touch.exe"
cat > "$out/bin/os2/fpc.cfg" <<'C'
# Free Pascal's settings: options for every fpc call. The units of the
# run-time library are found by themselves; for the others the environment
# variable FPCDIR names Free Pascal's directory (the installer sets it).
-Sgic
-viwn
-l
-Xs
-Fu$FPCDIR$/units/$fpctarget/*
C
du -sh "$out"
ls "$out" "$out/bin/os2"
