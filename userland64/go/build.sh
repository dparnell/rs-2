#!/bin/sh
# Go for rs2 (docs/GO.md): the toolchain with rs2.patch, which makes rs2 a
# GOOS of its own (GOOS=rs2 GOARCH=amd64), for this computer and, cross-built
# with that, for rs2.
#
#   build.sh      (results: target/go64/go, the GOROOT for rs2;
#                  work/go/go, the one for this computer)
#
# Needs a Go to begin with (1.24 or newer; GOROOT_BOOTSTRAP, else the one in
# PATH). The source comes from go.dev into $GO_DIR (work/go).
#
#   $GO_DIR/go/bin/go build    with GOOS=rs2 GOARCH=amd64 cross-compiles
set -e
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
dir=${GO_DIR:-$root/work/go}
ver=1.27.5
tarsha=72b8bac669666b1a72706f0703babf8936f316183afd4cdc479adb2a59b34779
# Mozilla's root certificates, as text in this crate's source.
rootsver=1.0.11
rootssha=f5f280bbb2b287bc8e7de7e3852945a0ff50d1bbcb5ed42b6c7a568c546df171
src=$dir/go
mkdir -p "$dir"
if command -v sha256sum > /dev/null; then sha=sha256sum; else sha="shasum -a 256"; fi
fetch() { # file url sha
    [ -f "$1" ] || curl -fL -o "$1" "$2"
    sum=$($sha < "$1")
    [ "${sum%% *}" = "$3" ] || { echo "build.sh: $1 does not have SHA-256 $3" >&2; exit 1; }
}
fetch "$dir/webpki-roots-$rootsver.crate" "https://static.crates.io/crates/webpki-roots/webpki-roots-$rootsver.crate" $rootssha
patch=$($sha < "$here/rs2.patch")
if [ "$(cat "$src/.rs2-patched" 2> /dev/null)" != "$patch" ]; then
    fetch "$dir/go$ver.src.tar.gz" "https://go.dev/dl/go$ver.src.tar.gz" $tarsha
    export GOROOT_BOOTSTRAP="${GOROOT_BOOTSTRAP:-$(go env GOROOT)}"
    rm -rf "$src"
    (cd "$dir" && tar xzf "go$ver.src.tar.gz")
    (cd "$src" && patch -s -p1 < "$here/rs2.patch")
    (cd "$src/src" && env -u GOROOT GOTOOLCHAIN=local ./make.bash --no-banner)
    echo "$patch" > "$src/.rs2-patched"
fi

out=$root/target/go64/go
rm -rf "$out"
mkdir -p "$out/bin" "$out/pkg/tool/rs2_amd64"
export GOTOOLCHAIN=local GOOS=rs2 GOARCH=amd64 CGO_ENABLED=0
unset GOROOT GOFLAGS || true
go() { (cd "$src/src" && ../bin/go build -trimpath -ldflags="-s -w" -o "$@"); }
go "$out/bin/go.exe" cmd/go
go "$out/bin/gofmt.exe" cmd/gofmt
for t in asm cgo compile cover fix link preprofile vet; do go "$out/pkg/tool/rs2_amd64/$t.exe" cmd/$t; done
# What programs are built from. (No tests: go test has those of the
# packages it is run in.)
(cd "$src" && tar cf - --exclude testdata --exclude '*_test.go' src lib pkg/include VERSION LICENSE PATENTS) | tar xf - -C "$out"
# There are no toolchains for rs2 to download.
sed 's/^GOTOOLCHAIN=.*/GOTOOLCHAIN=local/' "$src/go.env" > "$out/go.env"
tar xzf "$dir/webpki-roots-$rootsver.crate" -O "webpki-roots-$rootsver/src/lib.rs" |
    sed -n '/-----BEGIN CERTIFICATE-----/,/-----END CERTIFICATE-----/s/^ *\* //p' > "$out/lib/cacert.pem"
[ "$(grep -c BEGIN "$out/lib/cacert.pem")" -gt 100 ] || { echo "build.sh: no root certificates" >&2; exit 1; }
du -sh "$out"
