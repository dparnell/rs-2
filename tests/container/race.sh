#!/bin/bash
# Containers are removed and stopped while the system starts them: race.sh
# [STARTS] [VMS]. Every command has to work: prints what did not.
# Needs what again.sh needs.
cd "$(dirname "$0")/../.." || exit 1
starts=${1:-5}; vms=${2:-3}; export RS2_BUILT=${RS2_BUILT:-work/run-base}
. tests/container/disk.sh
one() {
  d=work/run-race$1; mkdir -p $d; rm -f $d/dk.img; disk $d/dk.img "" 600 --hpfs
  disk $d/cmd.img "tests/container/RACE.CMD -> RACE.CMD\ntests/container/RACE1.CMD -> RACE1.CMD\n" 16
  for n in $(seq $starts); do
    : > $d/serial.log
    RS2_RUN_DIR=$d cargo xtask run --built --headless --timeout 60 --mem 1G --virtio-net \
      --virtio-disk $d/dk.img --virtio-disk $d/cmd.img --init "C:\\OS2\\CMD.EXE /C F:\\RACE.CMD $n 10.0.2.2:5055" > $d/xtask.txt 2>&1 &
    x=$!; end=timeout
    while kill -0 $x 2>/dev/null; do
      if grep -aqE '^== stop here|PANIC|panicked at' $d/serial.log; then
        end=ok; sleep 0.3
        for q in $(pgrep -P $x); do for r in $(pgrep -P $q); do kill -9 $r 2>/dev/null; done; kill -9 $q 2>/dev/null; done
        break
      fi
      sleep 0.1
    done
    wait $x 2>/dev/null
    tr -d '\r' < $d/serial.log | grep -aE '^container:|^linux:|PANIC|spin lock' | sed "s/^/vm $1 start $n: /"
    echo "vm $1 start $n: $end, $(tr -d '\r' < $d/serial.log | grep -acE '^(w|s|data)$') commands"
  done
}
for v in $(seq $vms); do one $v > work/race$v.txt 2>&1 & done
wait
cat $(seq -f work/race%g.txt $vms)
