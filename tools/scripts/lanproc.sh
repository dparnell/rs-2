#!/bin/sh
# LANTEST with the SMB client in the kernel and in a process of its own
# (docs/LAN.md), each in a virtual machine against its own smbhost.py, and
# with the process crashing and hanging. Build first (cargo xtask build).
# usage: tools/scripts/lanproc.sh [kernel|process|crash]...
# RS2_BUILT: another build's run directory; DELAY=MS: a slow server.
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root" || exit 1
[ $# -eq 0 ] && set -- kernel process crash
one() {
    how=$1 port=$2
    run=$root/work/run-lan-$how
    rm -rf "$run/share"
    mkdir -p "$run/share/data" "$run/share/spool"
    : > "$run/serial.log"
    python3 -I tools/scripts/lantest_check.py prepare "$run/share/data"
    python3 -I tools/scripts/smbhost.py --share "DATA=$run/share/data" --printer "LPT=$run/share/spool" --user rs2:secret \
        --ip 10.0.2.2 --port "$port" --nbport 0 --nbns-port $((port + 1)) --delay "${DELAY:-0}" > "$run/smbhost.log" 2>&1 &
    srv=$!
    a="/PORT:$port" extra=
    [ "$how" = kernel ] || a="$a /PROCESS:yes"
    [ "$how" = crash ] && a="$a /CRASH:yes" extra="--cmdline rs2smbtest"
    RS2_BUILT=${RS2_BUILT:-$root/work} RS2_RUN_DIR=$run target/debug/xtask run --built --headless --timeout 400 --net $extra \
        --init "RS2\\LANTEST.EXE $a LMHSRV DATA LPT rs2 secret" > "$run/xtask.log" 2>&1 &
    vm=$!
    while kill -0 $vm 2>/dev/null; do
        if grep -qaE "^LANTEST: |KERNEL PANIC|KERNEL TRAP" "$run/serial.log"; then
            sleep 1
            echo quit | nc -U -w 1 "$run/qemu-monitor.sock" > /dev/null 2>&1
            break
        fi
        sleep 1
    done
    wait $vm
    kill $srv; wait $srv 2>/dev/null
    echo "== $how"
    grep -aE "^(FAIL|LANTEST|SPEED|NOTE)|requester: (SMBHOST|the SMB|cannot)|KERNEL|panicked|lock order|switching with" "$run/serial.log"
}
port=4500
for h in "$@"; do
    one "$h" $port > "/tmp/lanproc-$$-$h" 2>&1 &
    port=$((port + 10))
done
wait
for h in "$@"; do cat "/tmp/lanproc-$$-$h"; rm "/tmp/lanproc-$$-$h"; done
