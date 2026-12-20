#!/bin/sh
# The Samba servers the live tests use (crates/smb/tests/samba.rs), started
# side by side: name, dialects, signing, encryption, host port.
cd "$(dirname "$0")" || exit 1
each() {
    "$1" rs2samba SMB2_02 SMB3_11 default default 4455 &
    "$1" smb-enc SMB3_00 SMB3_11 mandatory required 4456 &
    "$1" smb-30 SMB3_00 SMB3_00 mandatory default 4457 &
    "$1" smb-21 SMB2_02 SMB2_10 mandatory default 4458 &
    wait
}
up() { ./samba.sh start "$@" >/dev/null 2>&1 && echo "$1 up"; }
down() { ./samba.sh stop "$1" >/dev/null 2>&1; echo "$1 gone"; }
case $1 in up|down) each "$1" ;; *) echo "usage: matrix.sh up|down"; exit 1 ;; esac
