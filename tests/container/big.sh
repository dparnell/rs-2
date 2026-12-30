#!/bin/bash
# An 800 MB volume, and a container that changes as much, in a machine with
# 512 MB (or MEM); then once more after a restart: big.sh. A disk that gets
# full: big.sh full. FS= for a FAT disk.
# Needs the registry of run.sh.
cd "$(dirname "$0")/../.." || exit 1
runs="1 2"; size=3000
[ "$1" = full ] && runs=3 size=200
fs=${FS---hpfs}; d=work/run-big$1$fs; mkdir -p $d
. tests/container/disk.sh
rm -f $d/dk.img; disk $d/dk.img "" $size $fs
disk $d/cmd.img "tests/container/BIG.CMD -> BIG.CMD\n" 16
for n in $runs; do
  : > $d/serial.log
  RS2_RUN_DIR=$d cargo xtask run --built --headless --timeout 240 --mem ${MEM:-512M} --virtio-net \
    --virtio-disk $d/dk.img --virtio-disk $d/cmd.img --init "C:\\OS2\\CMD.EXE /C F:\\BIG.CMD $n 10.0.2.2:5055" > $d/xtask.txt 2>&1 &
  x=$!
  while kill -0 $x 2>/dev/null; do
    if grep -aqE '^\[process 2 \(|PANIC|panicked at' $d/serial.log; then
      sleep 1
      for q in $(pgrep -P $x); do for r in $(pgrep -P $q); do kill $r 2>/dev/null; done; kill $q 2>/dev/null; done
      break
    fi
    sleep 0.3
  done
  wait $x 2>/dev/null
  sed -n '/^command line: init/,$p' $d/serial.log | tr -d '\r' | grep -avE '^(ddktest|cpupower|acpi|msi|smp|net): '
done
