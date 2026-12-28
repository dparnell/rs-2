#!/bin/sh
# rs2's LAN server (SMBSRV.EXE) in a virtual machine, with the client of
# crates/smb on this side (tests/rs2server.rs) and, if the container
# image of tools/samba is there, Samba's smbclient. Build first (cargo
# xtask build). KEEP=1 leaves the machine running (PORT, 4460),
# GUEST=1 does only that. LEASES=no: clients may keep nothing.
port=${PORT:-4460}
root=$(cd "$(dirname "$0")/../.." && pwd)
cd "$root" || exit 1
run=work/run-lanserver
tmp=$(mktemp -d)
mkdir -p "$run"
rm -f "$run/serial.log"
awk -v leases="$LEASES" '/^NET START SERVER/ && leases {
    print "ECHO [server]>>C:\\IBMLAN\\IBMLAN.INI"
    print "ECHO leases = " leases ">>C:\\IBMLAN\\IBMLAN.INI"
} 1' tools/scripts/lanserver.cmd | sed 's/$/\r/' > "$tmp/lansrv.cmd"
python3 -I tools/scripts/floppy.py "$tmp/a.img" "$tmp/lansrv.cmd"
# Seen from containers, when their network is up (Apple's `container`).
inner=
ifconfig 2>/dev/null | grep -q "inet 192.168.64.1 " && inner="--hostfwd tcp:192.168.64.1:$port-:445"
# Long names and extended attributes: an HPFS disk.
cargo xtask disk --hpfs --size 200 -o "$tmp/h.img" > /dev/null 2>&1
RS2_RUN_DIR=$run cargo xtask run --built --headless --timeout ${SECS:-150} --net --virtio-disk "$tmp/h.img" --floppy "$tmp/a.img" --hostfwd tcp:127.0.0.1:$port-:445 $inner \
    --init 'OS2\CMD.EXE /K A:\LANSRV.CMD' > "$run/xtask.log" 2>&1 &
vm=$!
i=0
while ! grep -qa "^READY" "$run/serial.log" 2>/dev/null; do
    i=$((i + 1))
    [ $i -gt 60 ] || ! kill -0 $vm 2>/dev/null && break
    sleep 1
done
sed -n '/Command Interpreter/,$p' "$run/serial.log"
grep -aE "^(FAIL|SAMETEST)|KERNEL|panicked|lock order" "$run/serial.log"
[ -n "$GUEST" ] && exit
RS2SRV=$port cargo test -q -p smb --test rs2server 2>&1 | tail -40
# Files LANTEST looks for, put there by Samba's client.
python3 -I tools/scripts/lantest_check.py prepare "$tmp"
if [ -n "$inner" ]; then
    container run --rm -v "$tmp:/t" rs2samba smbclient //192.168.64.1/DATA -p $port -U rs2%secret -m SMB3 -c \
        'lcd /t; put hello.txt; put HOSTDATA.BIN; mkdir "A long name"; put hello.txt "A long name/B.text"; rename "A long name/B.text" "A long name/c.text"; dir "A long name\*"; get HOSTDATA.BIN back.bin; deltree "A long name"; volume' 2>&1 | grep -v "^\["
    cmp "$tmp/back.bin" "$tmp/HOSTDATA.BIN" && echo "smbclient: the same file back"
    # A second machine, rs2's own requester.
    crun=work/run-lanclient
    mkdir -p "$crun"
    rm -f "$crun/serial.log"
    RS2_RUN_DIR=$crun cargo xtask run --built --headless --timeout 100 --net \
        --init "RS2\\LANTEST.EXE /PORT:$port /PEER:10.0.2.2 LMHSRV DATA LPT rs2 secret" > "$crun/xtask.log" 2>&1 &
    c=$!
    while kill -0 $c 2>/dev/null; do
        grep -qa "^LANTEST: " "$crun/serial.log" 2>/dev/null && echo quit | nc -U -w 1 "$crun/qemu-monitor.sock" > /dev/null 2>&1
        sleep 1
    done
    grep -aE "^(FAIL|LANTEST|SPEED|NOTE)" "$crun/serial.log"
fi
[ -n "$KEEP" ] && exit
echo quit | nc -U -w 1 "$run/qemu-monitor.sock" > /dev/null 2>&1
wait $vm
rm -rf "$tmp"
