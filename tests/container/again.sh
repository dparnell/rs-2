#!/bin/bash
# Containers that start by themselves: again.sh. Four starts of a VM: the
# first makes containers and is killed; in the second no command is run,
# and a container has to answer from outside; it is killed too; the third
# is shut down; the fourth looks what is there. Needs the registry of
# run.sh, and a system that has SET CONTAINER_ROOT=E:\LINUX in CONFIG.SYS
# (work/cfg/config.sys) in RS2_BUILT (base.sh).
cd "$(dirname "$0")/../.." || exit 1
fs=${FS---hpfs}; d=work/run-again$fs; mkdir -p $d; port=${PORT:-5480}
export RS2_BUILT=${RS2_BUILT:-work/run-base}
. tests/container/disk.sh
rm -f $d/dk.img; disk $d/dk.img "" 200 $fs
disk $d/cmd.img "tests/container/AGAIN.CMD -> AGAIN.CMD\n" 16
for n in 1 2 3 4; do
  : > $d/serial.log
  init="C:\\OS2\\CMD.EXE /C F:\\AGAIN.CMD $n 10.0.2.2:5055"
  [ $n = 2 ] && init="C:\\OS2\\CMD.EXE /K"
  RS2_RUN_DIR=$d cargo xtask run --built --headless --agent --timeout 60 --mem 1G --virtio-net --hostfwd tcp:127.0.0.1:$port-:5432 \
    --virtio-disk $d/dk.img --virtio-disk $d/cmd.img --init "$init" > $d/xtask.txt 2>&1 &
  x=$!; asked=
  while kill -0 $x 2>/dev/null; do
    if [ $n = 2 ]; then
      a=$(python3 -I -c 'import socket, sys; s = socket.create_connection(("127.0.0.1", int(sys.argv[1])), 2); s.settimeout(2); print(s.recv(99).decode().strip())' $port 2>/dev/null)
      [ -n "$a" ] && echo "answer without a command: $a" && echo '== stop here' >> $d/serial.log
    fi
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
  sed -n '/^command line: init/,$p' $d/serial.log | tr -d '\r' | grep -avE '^(ddktest|cpupower|acpi|msi|smp|net|virtio-console): '
done
