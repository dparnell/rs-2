#!/bin/bash
# A system for again.sh and OWN=auto crash.sh in work/run-base: as built,
# with SET CONTAINER_ROOT=E:\LINUX in CONFIG.SYS.
cd "$(dirname "$0")/../.." || exit 1
mkdir -p work/run-base
cp work/cfg/config.sys work/run-base/config.sys.was
printf 'SET CONTAINER_ROOT=E:\\LINUX\r\n' >> work/cfg/config.sys
RS2_RUN_DIR=work/run-base cargo xtask build > work/run-base/build.txt 2>&1; r=$?
cp work/run-base/config.sys.was work/cfg/config.sys
exit $r
