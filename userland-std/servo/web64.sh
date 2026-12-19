#!/bin/sh
# web64.sh: build rs2's web browser (docs/SERVO.md) and the JavaScript engine
# it shares with other programs (docs/JAVASCRIPT.md), and leave them, without
# their symbols, as target/web64/WEB64.EXE and JSENGINE.DLL, where xtask takes
# them for the live ISO and installed disks. They belong together: always
# copy both. Further arguments go to cargo (--offline).
set -e
cd "$(dirname "$0")"
root=$(cd ../.. && pwd)
./dyn.sh web64 "$@"
host=$(rustc -vV | sed -n 's/^host: //p')
strip="$(rustc --print sysroot)/lib/rustlib/$host/bin/llvm-objcopy --strip-all"
out=$root/target/web64
mkdir -p "$out"
$strip target/dyn/x86_64-unknown-linux-gnu/release/web64 "$out/WEB64.EXE"
$strip target/dyn/x86_64-unknown-linux-gnu/release/libjsengine.so "$out/JSENGINE.DLL"
ls -l "$out/WEB64.EXE" "$out/JSENGINE.DLL"
