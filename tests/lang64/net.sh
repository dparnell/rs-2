#!/bin/sh
# The C library's sockets on rs2 (docs/LIBC64.md): tests/lang64/src/nettest.c;
# and the library's own test programs, CLIBTEST (the one of the system started).
set -e
root=$(cd "$(dirname "$0")/../.." && pwd)
. "$root/tests/lang64/vm.sh"
b=$root/work/lang64/net-src
rm -rf "$b"; mkdir -p "$b"
"$root/userland64/c/cc64.sh" -o "$b/NETTEST.EXE" "$root/tests/lang64/src/nettest.c"
cat > "$b/t.cmd" <<'C'
E:
cd \src
echo begin
nettest
C:\RS2\CLIBTEST.EXE
echo end
C
tree "$b" src > "$b.man"
vm net 64 "$b/t.cmd" < "$b.man"
cat "$t/out"
has 'nettest: .*: passed'
has '^clibtest: .* 0 failures'
