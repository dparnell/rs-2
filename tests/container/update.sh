#!/bin/bash
# The restart policy of containers there are: update.sh. Three starts of a VM,
# each ends with QEMU killed right after a change. FS= for a FAT disk.
# Needs the registry of run.sh.
cd "$(dirname "$0")/../.." || exit 1
fs=${FS---hpfs}; d=work/run-update$fs; mkdir -p $d
. tests/container/disk.sh
rm -f $d/dk.img; disk $d/dk.img "" 200 $fs
disk $d/cmd.img "tests/container/UPDATE.CMD -> UPDATE.CMD\n" 16
for n in ${RUNS:-1 2 3}; do
  : > $d/serial.log
  RS2_RUN_DIR=$d cargo xtask run --built --headless --timeout 60 --mem 1G --virtio-net \
    --virtio-disk $d/dk.img --virtio-disk $d/cmd.img --init "C:\\OS2\\CMD.EXE /C F:\\UPDATE.CMD $n 10.0.2.2:5055" > $d/xtask.txt 2>&1 &
  x=$!
  while kill -0 $x 2>/dev/null; do
    if grep -aqE '^== (stop here|done)|PANIC|panicked at' $d/serial.log; then
      sleep 0.3
      for q in $(pgrep -P $x); do for r in $(pgrep -P $q); do kill -9 $r 2>/dev/null; done; kill -9 $q 2>/dev/null; done
      break
    fi
    sleep 0.2
  done
  wait $x 2>/dev/null
  echo "=== start $n"
  sed -n '/^command line: init/,$p' $d/serial.log | tr -d '\r' | grep -avE '^(ddktest|cpupower|acpi|msi|smp|net): '
done
