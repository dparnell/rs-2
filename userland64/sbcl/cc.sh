#!/bin/sh
# SBCL's C compiler for rs2: cc64, without what it has no use for.
root=$(cd "$(dirname "$0")/../.." && pwd)
for a in "$@"; do
    shift
    case $a in
        -g | -g[0-9]*) ;;
        -dumpspecs) exit 0 ;;
        *) set -- "$@" "$a" ;;
    esac
done
exec sh "$root/userland64/mesa/rs2cc" c "$@"
