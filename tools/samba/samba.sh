#!/bin/sh
# A real Samba for rs2's SMB client tests, in an Ubuntu container (Apple's
# `container`; `container system start` first).
#   samba.sh start [NAME MIN MAX SIGN ENC PORT]   defaults: rs2samba SMB2_02 SMB3_11 default default 4455
#   samba.sh stop [NAME]
# The account is rs2 / secret (a test account of the container only). The
# server is 127.0.0.1:PORT on the host, 10.0.2.2:PORT for a QEMU guest.
here=$(cd "$(dirname "$0")" && pwd)
cmd=$1; shift
name=${1:-rs2samba}
case $cmd in
image)
    c=rs2samba-build
    container rm -f $c >/dev/null 2>&1
    container build -t rs2samba "$here" ;;
start)
    container image list | grep -q '^rs2samba ' || "$0" image || exit 1
    container rm -f "$name" >/dev/null 2>&1
    container run -d --cap-add CAP_NET_ADMIN --name "$name" -p "127.0.0.1:${6:-4455}:445" \
        -e MIN="${2:-SMB2_02}" -e MAX="${3:-SMB3_11}" -e SIGN="${4:-default}" -e ENC="${5:-default}" rs2samba ;;
stop) container rm -f "$name" ;;
*) echo "usage: samba.sh image|start|stop"; exit 1 ;;
esac
