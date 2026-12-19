#!/bin/sh
# web64.sh: build rs2's web browser (docs/SERVO.md) and leave it, without
# its symbols, as target/web64/WEB64.EXE, where xtask takes it for the live
# ISO and installed disks. Further arguments go to cargo (--offline).
set -e
cd "$(dirname "$0")"
root=$(cd ../.. && pwd)
./cargo.sh build --release -p web64 "$@"
host=$(rustc -vV | sed -n 's/^host: //p')
mkdir -p "$root/target/web64"
"$(rustc --print sysroot)/lib/rustlib/$host/bin/llvm-objcopy" --strip-all \
    target/x86_64-unknown-linux-gnu/release/web64 "$root/target/web64/WEB64.EXE"
ls -l "$root/target/web64/WEB64.EXE"
