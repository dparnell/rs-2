#!/bin/sh
# LANTEST.EXE against real Samba servers (tools/samba/matrix.sh up), one
# virtual machine per server configuration, all at once. The second name
# of the server (10.0.2.2) makes the guest two clients of it, which tests
# cache coherence, locks and sharing modes. Each machine is stopped when
# its summary line is there. Build first (cargo xtask build).
# usage: tools/scripts/lansamba.sh [seconds at most, 150]
secs=${1:-150}
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root" || exit 1
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT
python3 -I tools/scripts/lantest_check.py prepare "$tmp"

one() { # name port
    for f in hello.txt HOSTDATA.BIN; do
        container exec -i "$1" sh -c "cat > /srv/data/$f; chown rs2 /srv/data/$f" < "$tmp/$f"
    done
    run=work/run-lan-$1
    mkdir -p "$run"
    rm -f "$run/serial.log"
    RS2_RUN_DIR=$run cargo xtask run --built --headless --timeout "$secs" --net \
        --init "RS2\\LANTEST.EXE /PORT:$2 /PEER:10.0.2.2 LMHSRV DATA LPT rs2 secret" > "$run/xtask.log" 2>&1 &
    vm=$!
    while kill -0 $vm 2>/dev/null; do
        if grep -qa "^LANTEST: " "$run/serial.log" 2>/dev/null; then
            echo quit | nc -U -w 1 "$run/qemu-monitor.sock" > /dev/null 2>&1
            break
        fi
        sleep 1
    done
    wait $vm
    grep -a -E "^(FAIL|LANTEST|SPEED|NOTE)" "$run/serial.log" | sed "s/^/$1: /"
    grep -qa "^LANTEST: .* 0 failed" "$run/serial.log" || { echo "$1: NOT PASSED"; tail -5 "$run/xtask.log"; }
}
one rs2samba 4455 > "$tmp/1" &
one smb-enc 4456 > "$tmp/2" &
one smb-21 4458 > "$tmp/3" &
wait
cat "$tmp/1" "$tmp/2" "$tmp/3"
! grep -q "NOT PASSED" "$tmp/1" "$tmp/2" "$tmp/3"
