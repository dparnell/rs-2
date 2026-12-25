#!/bin/sh
# configure's C compiler for Python and its libraries: ../mesa/rs2cc, which
# this gives an output file if none is named, and -lNAME of DEPS_LIB (deps.sh's
# libraries) as files.
here=$(cd "$(dirname "$0")" && pwd)
link=1
name=
for a in "$@"; do
    case $a in
    -c | -E | -S | --version | -v | -V | -version | -qversion | -dumpversion | -dumpmachine | -print-*) link= ;;
    -o) name=1 ;;
    esac
done
[ -z "$link" ] || [ -n "$name" ] || set -- "$@" -o a.out
if [ -n "$link" ] && [ -n "$DEPS_LIB" ]; then
    n=$#
    while [ $n -gt 0 ]; do
        a=$1
        shift
        case $a in -l*) [ ! -f "$DEPS_LIB/lib${a#-l}.a" ] || a=$DEPS_LIB/lib${a#-l}.a ;; esac
        set -- "$@" "$a"
        n=$((n - 1))
    done
fi
exec "$here/../mesa/rs2cc" c "$@"
