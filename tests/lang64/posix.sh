#!/bin/sh
# mmap, semaphores and /dev/null in the C library (src/posixtest.c).
set -e
root=$(cd "$(dirname "$0")/../.." && pwd)
. "$root/tests/lang64/vm.sh"
mkdir -p "$root/work/lang64"
exe=$root/work/lang64/POSIXT.EXE
sh "$root/userland64/c/cc64.sh" -o "$exe" -O1 -Wall "$root/tests/lang64/src/posixtest.c"
printf 'E:\necho begin\nPOSIXT\necho end\n' > "$root/work/lang64/posix.cmd"
echo "$exe -> POSIXT.EXE" > "$root/work/lang64/posix.txt"
vm posix 32 "$root/work/lang64/posix.cmd" < "$root/work/lang64/posix.txt"
cat "$t/out"
has 'posixtest: ok'
