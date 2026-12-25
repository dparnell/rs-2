#!/bin/sh
# Python on rs2 (docs/PYTHON.md; userland64/python/build.sh first): the
# samples, and tests/lang64/src/pycheck.py.
set -e
root=$(cd "$(dirname "$0")/../.." && pwd)
. "$root/tests/lang64/vm.sh"
b=$root/work/lang64/python-src
rm -rf "$b"; mkdir -p "$b"
cp "$root"/userland64/devdisk/files/samples/python/*.py "$root/tests/lang64/src/pycheck.py" "$b/"
cat > "$b/t.cmd" <<'C'
E:
set PATH=E:\python\bin;%PATH%
set BEGINLIBPATH=E:\python\bin
md E:\tmp
set TMP=E:\tmp
cd \src
echo begin
python hello.py one two
python pycheck.py
pythonw pmhello.py /T
if not errorlevel 1 echo pmhello went well
echo end
C
{ tree "$root/target/python64" python; tree "$b" src; } > "$b.man"
RUN_ARGS="--virtio-net ${RUN_ARGS:-}"
vm python 250 "$b/t.cmd" < "$b.man"
cat "$t/out"
has '^Hello from Python 3.15.3 on OS/2: 5050 (2 arguments)'
has '^pycheck: 0 failed'
has '^pmhello went well'
echo "Python: all passed"
