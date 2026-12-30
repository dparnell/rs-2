#!/bin/bash
# Containers are there again: keep.sh. Four starts of a VM; the first two
# end with QEMU killed, the third with a shutdown. FS= for a FAT disk.
# Needs the registry of run.sh.
cd "$(dirname "$0")/../.." || exit 1
fs=${FS---hpfs}; d=work/run-keep$fs; mkdir -p $d
. tests/container/disk.sh
rm -f $d/dk.img; disk $d/dk.img "" 200 $fs
disk $d/cmd.img "tests/container/KEEP.CMD -> KEEP.CMD\n" 16
for n in ${RUNS:-1 2 3 4}; do
  : > $d/serial.log
  RS2_RUN_DIR=$d cargo xtask run --built --headless --agent --timeout 60 --mem 1G --virtio-net \
    --virtio-disk $d/dk.img --virtio-disk $d/cmd.img --init "C:\\OS2\\CMD.EXE /C F:\\KEEP.CMD $n 10.0.2.2:5055" > $d/xtask.txt 2>&1 &
  x=$!
  asked=
  while kill -0 $x 2>/dev/null; do
    if [ -z "$asked" ] && grep -aq '^== shut it down' $d/serial.log; then
      asked=1; sleep 2
      sock=$(for q in $(pgrep -P $x); do echo $q; pgrep -P $q; done | xargs -n1 ps -ww -o args= -p | sed -n 's/.*id=qga0,path=\([^,]*\),.*/\1/p' | head -1)
      python3 -I tools/scripts/qga.py "$sock" guest-shutdown --no-reply 2>&1 | tail -1
    fi
    if grep -aqE '^== (stop here|done)|PANIC|panicked at' $d/serial.log; then
      sleep 1.5
      for q in $(pgrep -P $x); do for r in $(pgrep -P $q); do kill -9 $r 2>/dev/null; done; kill -9 $q 2>/dev/null; done
      break
    fi
    sleep 0.2
  done
  wait $x 2>/dev/null
  echo "=== start $n"
  sed -n '/^command line: init/,$p' $d/serial.log | tr -d '\r' | grep -avE '^(ddktest|cpupower|acpi|msi|smp|net): '
done
