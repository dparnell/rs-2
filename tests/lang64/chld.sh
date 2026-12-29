#!/bin/sh
# SIGCHLD in the C library (src/chldtest.c).
set -e
root=$(cd "$(dirname "$0")/../.." && pwd)
. "$root/tests/lang64/vm.sh"
mkdir -p "$root/work/lang64"
exe=$root/work/lang64/CHLDTEST.EXE
sh "$root/userland64/c/cc64.sh" -o "$exe" -O1 -Wall "$root/tests/lang64/src/chldtest.c"
printf 'E:\necho begin\nCHLDTEST\necho end\n' > "$root/work/lang64/chld.cmd"
echo "$exe -> CHLDTEST.EXE" > "$root/work/lang64/chld.txt"
vm chld 32 "$root/work/lang64/chld.cmd" < "$root/work/lang64/chld.txt"
cat "$t/out"
has 'chldtest done: 0 failure'
