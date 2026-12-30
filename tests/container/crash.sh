#!/bin/bash
# A database on a volume, and the machine stops while rows are added:
# crash.sh VERSION [ROUNDS] [SECONDS OF ADDING]. Each round starts the VM,
# checks that all that was confirmed is there, adds rows and kills QEMU.
# OWN=own: not on a volume, but in the container's own files, and the same
# container is started each time.
# OWN=auto: on a volume, and the container starts by itself (--restart
# always): from the second start on no command is run (base.sh first).
# Needs what run.sh needs, and an image that run.sh has pulled.
cd "$(dirname "$0")/../.." || exit 1
v=$1; rounds=${2:-3}; secs=${3:-6}; d=work/run-pg$v; port=$((55400 + v))
. tests/container/disk.sh
disk $d/vol.img "tests/container/PGVOL.CMD -> PGVOL.CMD\n" 16
[ -n "$KEEP" ] || rm -f $d/known.txt
for r in $(seq $rounds); do
  : > $d/serial.log; : > $d/client.txt
  init="C:\\OS2\\CMD.EXE /C F:\\PGVOL.CMD $v 10.0.2.2:5055 $([ -e $d/known.txt ] && echo old || echo new) $OWN"
  if [ "$OWN" = auto ]; then
    export RS2_BUILT=work/run-base
    [ -e $d/known.txt ] && init="C:\\OS2\\CMD.EXE /K"
  fi
  RS2_RUN_DIR=$d cargo xtask run --built --headless --timeout 100 --mem 4G --virtio-net --hostfwd tcp:127.0.0.1:$port-:5432 \
    --virtio-disk $d/dk.img --virtio-disk $d/vol.img --init "$init" > $d/xtask.txt 2>&1 &
  x=$!
  python3 tests/container/pgclient.py $port pw crash $d/known.txt > $d/client.txt 2>&1 &
  c=$!
  while kill -0 $x 2>/dev/null && kill -0 $c 2>/dev/null; do
    if grep -q '^adding' $d/client.txt; then sleep $secs; break; fi
    if grep -aqE 'PANIC|panicked at' $d/serial.log; then break; fi
    sleep 0.2
  done
  for q in $(pgrep -P $x); do for w in $(pgrep -P $q); do kill -9 $w 2>/dev/null; done; kill -9 $q 2>/dev/null; done
  wait $x 2>/dev/null; wait $c
  echo "round $r: $(grep -v adding $d/client.txt | tr '\n' ' ') now confirmed: $(wc -l < $d/known.txt 2>/dev/null)"
  tr -d '\r' < $d/serial.log | grep -aE '^linux:|^container:|CHKDSK|recovery|redo (starts|done)|PANIC|FATAL' | cut -c1-150
done
