#!/bin/sh
# The 64-bit API by name (src/nametest.c).
set -e
root=$(cd "$(dirname "$0")/../.." && pwd)
. "$root/tests/lang64/vm.sh"
mkdir -p "$root/work/lang64"
exe=$root/work/lang64/NAMETEST.EXE
sh "$root/userland64/c/cc64.sh" -o "$exe" -O1 -Wall "$root/tests/lang64/src/nametest.c"
printf 'E:\necho begin\nNAMETEST\necho end\n' > "$root/work/lang64/names.cmd"
echo "$exe -> NAMETEST.EXE" > "$root/work/lang64/names.txt"
vm names 32 "$root/work/lang64/names.cmd" < "$root/work/lang64/names.txt"
cat "$t/out"
has 'nametest done: 0 failure'
