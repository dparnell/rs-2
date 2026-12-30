#!/bin/sh
# Exception stacks and thread signals of 64-bit programs (src/xcpttest.c).
set -e
root=$(cd "$(dirname "$0")/../.." && pwd)
. "$root/tests/lang64/vm.sh"
mkdir -p "$root/work/lang64"
exe=$root/work/lang64/XCPTTEST.EXE
sh "$root/userland64/c/cc64.sh" -o "$exe" -O1 -Wall "$root/tests/lang64/src/xcpttest.c"
printf 'E:\necho begin\nXCPTTEST\necho end\n' > "$root/work/lang64/xcpt.cmd"
echo "$exe -> XCPTTEST.EXE" > "$root/work/lang64/xcpt.txt"
vm xcpt 32 "$root/work/lang64/xcpt.cmd" < "$root/work/lang64/xcpt.txt"
cat "$t/out"
has 'xcpttest done: 0 failure'
