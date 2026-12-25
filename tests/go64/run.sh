#!/bin/sh
# Go on rs2 (docs/GO.md): the toolchain itself (build, run, test, vet, gofmt
# and the developer disk's samples) from an HPFS disk, and the standard
# library's tests of the packages with code for rs2. Needs
# userland64/go/build.sh done.
#
#   run.sh [PACKAGE...]    (PACKAGE: other tests of the standard library)
#
# Changes work/disk.txt for the run and puts it back.
set -e
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
cd "$root"
src=${GO_DIR:-$root/work/go}/go
[ -f target/go64/go/bin/go.exe ] && [ -x "$src/bin/go" ] || { echo "run.sh: userland64/go/build.sh first" >&2; exit 1; }
t=$root/work/go64test
rm -rf "$t"
mkdir -p "$t/tests" "$t/src/bad"
cp -R userland64/devdisk/files/samples/go/* "$here/spawn" "$t/src/"
printf 'package main\nimport "fmt"\nfunc main() {\nfmt.Printf("%%d\\n", "x")\n}\n' > "$t/src/bad/bad.go"
printf 'module bad\n\ngo 1.27\n' > "$t/src/bad/go.mod"
printf 'package main\n\nimport "testing"\n\nfunc TestTen(t *testing.T) {\n\tif 5+5 != 10 {\n\t\tt.Fail()\n\t}\n}\n' > "$t/src/hello/hello_test.go"
pkgs=${*:-runtime syscall os os/exec os/signal path/filepath time net internal/poll crypto/rand crypto/x509}
for p in $pkgs; do
    echo "$(echo "$p" | tr / _) $p"
done | (cd "$src/src" && GOROOT='' GOOS=rs2 GOARCH=amd64 xargs -P 6 -L 1 sh -c '../bin/go test -c -o "$0/tests/$1.exe" "$2"' "$t")
cmd=$t/t.cmd
say() { printf '%s\r\n' "$1" >> "$cmd"; }
say '@echo off'
say 'E:'
say 'set PATH=E:\go\bin;%PATH%'
say 'set HOME=E:\home'
say 'md E:\home'
say 'md E:\tmp'
say 'set TMP=E:\tmp'
say 'echo begin'
say 'go version'
say 'cd \src\hello'
say 'go build'
say 'hello'
say 'go run .'
say 'go test -v'
say 'cd \src\spawn'
say 'go test -timeout 60s'
say 'cd \src\pmhello'
say 'go build -ldflags=-H=rs2pm'
say 'pmhello test'
say 'if not errorlevel 1 echo pmhello done'
say 'cd \src\bad'
say 'go vet'
say 'gofmt -d bad.go'
say 'set GOROOT=G:\'
say 'G:'
for p in $pkgs; do
    say "cd \\src\\$(echo "$p" | tr / '\\')"
    say "echo package $p"
    say "E:\\tests\\$(echo "$p" | tr / _).exe -test.short -test.timeout=180s"
done
say 'echo end'
[ ! -f work/disk.txt ] || cp work/disk.txt "$t/disk.save"
trap '[ ! -f $t/disk.save ] || cp $t/disk.save work/disk.txt' EXIT
{
    (cd target/go64 && find go -type f) | while read -r f; do printf '%s -> %s\n' "$root/target/go64/$f" "$(echo "$f" | tr / '\\')"; done
    (cd "$t" && find src tests t.cmd -type f) | while read -r f; do printf '%s -> %s\n' "$t/$f" "$(echo "$f" | tr / '\\')"; done
} > work/disk.txt
cargo xtask disk --hpfs --size 1500 -o "$t/d.img" > /dev/null
# (A run directory of its own, so that other machines are left alone.)
export RS2_RUN_DIR=$t/run
mkdir -p "$RS2_RUN_DIR"
(
    while [ ! -f "$t/ended" ] && ! grep -aq '^end' "$RS2_RUN_DIR/serial.log" 2> /dev/null; do sleep 3; done
    sleep 1
    pkill -f "qemu-system-x86_64 .*$t/d.img" || true
) &
cargo xtask run --release --headless --timeout "${TIMEOUT:-900}" --mem 4G --smp 4 --virtio-rng --hdd "$t/d.img" --virtfs "$src" --init 'OS2\CMD.EXE /C E:\t.cmd' > "$t/log" 2>&1 || true
touch "$t/ended"
sed -n '/^begin/,/^end/p' "$t/log" | tr -d '\r' > "$t/out"
cat "$t/out"
has() { grep -aq "$1" "$t/out" || { echo "run.sh: missing: $1" >&2; exit 1; }; }
has '^go version go1.* rs2/amd64'
[ "$(grep -ac 'Hello from Go, rs2/amd64: 5050' "$t/out")" = 2 ]
has '^--- PASS: TestTen'
has '^pmhello done'
has 'fmt.Printf format %d has arg "x" of wrong type string'
has '^+	fmt.Printf'
has '^end'
[ "$(grep -ac '^PASS' "$t/out")" = $(($(echo "$pkgs" | wc -w) + 2)) ]
if grep -aqE '^(--- FAIL|panic|fatal error)' "$t/out"; then exit 1; fi
echo "Go: all passed"
