#!/bin/sh
# The C library's sockets on rs2 (docs/LIBC64.md): tests/lang64/src/nettest.c;
# and the library's own test program, CLIBTEST, with the DLL and with --static.
set -e
root=$(cd "$(dirname "$0")/../.." && pwd)
. "$root/tests/lang64/vm.sh"
b=$root/work/lang64/net-src
rm -rf "$b"; mkdir -p "$b"
"$root/userland64/c/cc64.sh" -o "$b/NETTEST.EXE" "$root/tests/lang64/src/nettest.c"
"$root/userland64/c/cc64.sh" -o "$b/CLIBTEST.EXE" "$root/userland64/c/samples/clibtest.c"
"$root/userland64/c/cc64.sh" --static -o "$b/CLIBTSTS.EXE" "$root/userland64/c/samples/clibtest.c"
cat > "$b/t.cmd" <<'C'
rem A bare test image has neither ETC nor rs2's CMD.EXE as COMSPEC.
set ETC=C:\MPTN\ETC
set COMSPEC=C:\OS2\CMD.EXE
E:
cd \src
echo begin
nettest
E:\src\CLIBTEST.EXE
E:\src\CLIBTSTS.EXE
echo end
C
tree "$b" src > "$b.man"
vm net 64 "$b/t.cmd" < "$b.man"
cat "$t/out"
has 'nettest: .*: passed'
[ "$(grep -ac '^clibtest: .* 0 failures' "$t/out")" = 2 ]
