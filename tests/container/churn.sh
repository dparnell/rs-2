#!/bin/bash
# A volume that is written over and over, so that its file is written anew
# all the time, and the machine stops at any moment: churn.sh [VMS] [ROUNDS].
# Each confirmed step must be there after the next start. Needs the registry
# (see run.sh) with work/linux/alpine-latest.
cd "$(dirname "$0")/../.." || exit 1
. tests/container/disk.sh
one() {
  local i=$1 d=work/run-ch$1 last=0 r x q p have ok
  mkdir -p $d; rm -f $d/dk.img
  disk $d/dk.img "" 400 --hpfs
  disk $d/cmd.img "tests/container/CHURN.CMD -> CHURN.CMD\n" 16
  for r in $(seq $2); do
    : > $d/serial.log
    RS2_RUN_DIR=$d cargo xtask run --built --headless --timeout 90 --mem 1G --virtio-net --virtio-disk $d/dk.img \
      --virtio-disk $d/cmd.img --init 'C:\OS2\CMD.EXE /C F:\CHURN.CMD' > $d/xtask.txt 2>&1 &
    x=$!
    until grep -aq '^HAVE' $d/serial.log || ! kill -0 $x 2>/dev/null; do sleep 0.2; done
    python3 -c "import random, time; time.sleep(random.uniform(6, 22))"
    for q in $(pgrep -P $x); do for p in $(pgrep -P $q); do kill -9 $p; done; kill $q; done 2>/dev/null
    wait $x 2>/dev/null
    have=$(tr -d '\r' < $d/serial.log | sed -n 's/^HAVE //p'); ok=$(tr -d '\r' < $d/serial.log | sed -n 's/^OK //p' | tail -1)
    echo "vm $i round $r: confirmed $last, there ${have:-none}: $([ "${have:--1}" -ge $last ] && echo good || echo LOST); then to ${ok:-none}"
    grep -aE '^linux:|PANIC|kernel panic' $d/serial.log
    last=${ok:-$have}
  done
}
for i in $(seq ${1:-3}); do one $i ${2:-3} & done
wait
