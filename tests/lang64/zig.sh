#!/bin/sh
# Zig on rs2 (docs/ZIG.md; userland64/zig/build.sh and userland64/llvm/sdk.sh
# first), in two machines at once: programs (run, test, C, DLLs, the headers
# translated, messages) and projects (init, build). NET=1: HTTPS as well.
set -e
root=$(cd "$(dirname "$0")/../.." && pwd)
. "$root/tests/lang64/vm.sh"
w=$root/work/lang64
s=$root/tests/lang64/src/zig
mkdir -p "$w"
printf '@echo off\nE:\ncd \\src\nset PATH=E:\\zig;E:\\sdk\\bin;%%PATH%%\nset BEGINLIBPATH=E:\\src\nset ZIG_GLOBAL_CACHE_DIR=E:\\cache\n' > "$w/zig-a.cmd"
cp "$w/zig-a.cmd" "$w/zig-b.cmd"
cat >> "$w/zig-a.cmd" <<'C'
echo begin
zig version
zig build-exe hello.zig 2>&1
hello one "two three"
zig run hello.zig 2>&1
zig test hello.zig 2>&1
zig test tst.zig 2>&1
zig build-exe -OReleaseSafe basics.zig 2>&1
basics
zig build-exe usec.zig cpart.c -lc 2>&1
usec
zig translate-c -lc E:\sdk\include\os2.h > os2all.zig 2> err.txt
type err.txt
zig build-exe usetr.zig 2>&1
usetr
zig build-lib -dynamic mylib.zig 2>&1
zig build-exe usedll.zig mylib.dll 2>&1
usedll
zig build-exe -OReleaseSmall pmhello.zig 2>&1
start /C /PM pmhello.exe /T
if exist pmhello.exe echo pmhello made
zig build-exe bad.zig 2>&1
zig build-exe undef.zig 2>&1
if exist undef.exe echo undef made
zig fmt --check hello.zig os2.zig pmhello.zig 2>&1
zig build-exe -target x86_64-linux tst2.zig 2>&1
if exist tst2 echo linux made
C
[ -z "$NET" ] || echo 'zig run https.zig 2>&1' >> "$w/zig-a.cmd"
echo 'echo end' >> "$w/zig-a.cmd"
cat >> "$w/zig-b.cmd" <<'C'
md proj
cd proj
echo begin
zig init 2>&1
zig build 2>&1
zig-out\bin\proj
zig build test --summary all 2>&1
zig build run -- argument 2>&1
echo end
C
# (No progress display in the logs.)
sed -i.bak 's/^\(.*\) 2>&1$/\1 2> err.txt\
type err.txt/' "$w/zig-a.cmd" "$w/zig-b.cmd"
{
    tree "$root/target/zig64" zig
    cat "$root/target/sdk64.txt"
    tree "$root/userland64/devdisk/files/samples/zig" src
    tree "$s" src
} > "$w/zig.man"
[ -z "$NET" ] || RUN_ARGS=--virtio-net
( vm zig-b 1500 "$w/zig-b.cmd" < "$w/zig.man" ) &
vm zig-a 1500 "$w/zig-a.cmd" < "$w/zig.man" || true
cat "$t/out"
has '^0.17.1'
[ "$(grep -ac 'Hello from Zig 0.17.1 on OS/2 20.45: 5050' "$t/out")" = 2 ]
has '^Argument: two three'
has '^All 1 tests passed'
has '1 passed; 0 skipped; 1 failed'
has 'tst.zig:3:16: 0x'
has '^threads 84 8000 7'
has '^async 6'
has '^slept true'
has '^entry x.txt file'
has '^gone error.FileNotFound'
has '^child \["from cmd"\]'
has '^C: 24 on OS/2? 1'
has '^Zig: 42 1.25'
has '^translated: 0 20.45'
has '^dll: 42 2'
has '^pmhello made'
has "^bad.zig:1:36: error: type 'u8' cannot represent integer value '300'"
has 'undefined symbol: no_such_function'
has '^linux made'
! grep -a -e '^undef made' -e '^hello.zig$' -e '^pmhello.zig$' -e '^os2.zig$' "$t/out"     # (zig fmt names files)
[ -z "$NET" ] || has '^https 200, '
wait
t=$w/zig-b
cat "$t/out"
has 'created build.zig'
[ "$(grep -ac 'All your codebase are belong to us' "$t/out")" = 2 ]
has 'Build Summary: 5/5 steps succeeded; 3/3 tests passed'
has 'arg: argument'
echo "Zig: all passed"
