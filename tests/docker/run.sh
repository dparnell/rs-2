#!/bin/bash
# PostgreSQL VERSION (17, 18, ...) in a VM: run.sh VERSION [SECONDS]. Needs
# work/linux/postgres-VERSION-alpine (see registry.py) and a registry:
#   python3 -I tests/docker/registry.py work/linux 5055 &
# The VM's directory work/run-pgVERSION keeps the images it has pulled
# (dk.img). Prints what the script PG.CMD said; pgclient.py's lines last.
cd "$(dirname "$0")/../.." || exit 1
v=$1; t=${2:-150}; d=work/run-pg$v; port=$((55400 + v))
mkdir -p $d
disk() { # OUTPUT MANIFEST SIZE [OPTION]: a data disk with just these files
  mkdir "$d/lock" 2>/dev/null
  while ! mkdir work/disk.lock 2>/dev/null; do sleep 0.2; done
  [ -e work/disk.txt ] && mv work/disk.txt work/disk.txt.aside
  printf '%b' "$2" > work/disk.txt
  cargo xtask disk --size "$3" -o "$PWD/$1" $4 > /dev/null 2>&1
  rm work/disk.txt
  [ -e work/disk.txt.aside ] && mv work/disk.txt.aside work/disk.txt
  rmdir work/disk.lock "$d/lock"
}
[ -e $d/dk.img ] || disk $d/dk.img "" 900 --hpfs
disk $d/cmd.img "tests/docker/PG.CMD -> PG.CMD\n" 16
: > $d/serial.log
RS2_RUN_DIR=$d cargo xtask run --built --headless --timeout $t --mem 4G --virtio-net --hostfwd tcp:127.0.0.1:$port-:5432 \
  --virtio-disk $d/dk.img --virtio-disk $d/cmd.img --init "C:\\OS2\\CMD.EXE /C F:\\PG.CMD $v 10.0.2.2:5055" > $d/xtask.txt 2>&1 &
x=$!
( until grep -aq '== ready for outside' $d/serial.log; do kill -0 $x 2>/dev/null || exit 1; sleep 0.5; done
  python3 tests/docker/pgclient.py $port pw 6 ) > $d/client.txt 2>&1 &
c=$!
while kill -0 $x 2>/dev/null; do
  if grep -aqE '^\[process 2 \(|PANIC|panicked at' $d/serial.log; then
    sleep 1
    for q in $(pgrep -P $x); do for r in $(pgrep -P $q); do kill $r 2>/dev/null; done; kill $q 2>/dev/null; done
    break
  fi
  sleep 0.3
done
wait $x 2>/dev/null; wait $c
sed -n '/^command line: init/,$p' $d/serial.log | tr -d '\r' | grep -avE '^(ddktest|cpupower|acpi|msi|smp|net): '
cat $d/client.txt
