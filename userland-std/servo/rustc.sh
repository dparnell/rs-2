#!/bin/bash
# rustc-wrapper (.cargo/config.toml). cbindgen, in build scripts, runs
# `cargo metadata`, which inherits our target's linker flags and asks rustc
# about the host with them; rustc refuses those. Leave them out when no
# target is named.
rustc=$1
shift
for a in "$@"; do
    case "$a" in --target*) exec "$rustc" "$@" ;; esac
done
args=()
while [ $# -gt 0 ]; do
    if [ "$1" = "-C" ]; then
        case "$2" in link-arg=* | linker-flavor=*) shift 2; continue ;; esac
    fi
    args+=("$1")
    shift
done
exec "$rustc" "${args[@]}"
