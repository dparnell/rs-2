#!/bin/sh
# Ombrine, a web browser written in Go (docs/GO.md "Ombrine"), for rs2:
#
#   build.sh      (results in target/ombrine: OMBRINE.EXE, CACERT.PEM, the
#                  root certificates it needs beside it, OMBRINE.TXT, its
#                  licences, and its icon as PNG files; xtask puts them on
#                  the live ISO)
#
# The source is the commit below of the port to rs2, a fork of
# github.com/ombrine/ombrine, fetched into $OMBRINE_DIR (work/ombrine);
# OMBRINE_SRC=DIR builds what is in DIR instead. Needs Go for rs2, and runs
# its build.sh (../go) when that has not been done.
set -e
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
url=https://github.com/dparnell/ombrine.git
commit=83c7e4a4d4c2faa07f17e9dbeb1bc3f7944fbbe8
go=${GO_DIR:-$root/work/go}/go/bin/go
goroot=$root/target/go64/go
if [ ! -x "$go" ] || [ ! -f "$goroot/lib/cacert.pem" ]; then "$here/../go/build.sh"; fi

if [ -n "$OMBRINE_SRC" ]; then
    src=$OMBRINE_SRC
else
    # A commit's name is the hash of what is in it: that is the check.
    src=${OMBRINE_DIR:-$root/work/ombrine}
    [ -d "$src/.git" ] || git init -q "$src"
    if [ "$(git -C "$src" rev-parse -q --verify HEAD || true)" != "$commit" ]; then
        git -C "$src" fetch -q --depth 1 "$url" "$commit"
        git -C "$src" checkout -q --detach "$commit"
    fi
fi
rev=$(git -C "$src" rev-parse HEAD)
date=$(TZ=UTC0 git -C "$src" log -1 --date=format-local:%Y-%m-%dT%H:%M:%SZ --format=%cd)

out=$root/target/ombrine
mkdir -p "$out"
info=browser/internal/buildinfo
(cd "$src" && env -u GOROOT -u GOFLAGS GOTOOLCHAIN=local GOOS=rs2 GOARCH=amd64 CGO_ENABLED=0 "$go" build -trimpath \
    -ldflags="-H=rs2pm -s -w -X $info.Commit=$rev -X $info.BuildDate=$date" -o "$out/OMBRINE.EXE" ./cmd/browser)
cp "$goroot/lib/cacert.pem" "$out/CACERT.PEM"
cp "$src/internal/brand/assets/icon-32.png" "$out/ICON32.PNG"
cp "$src/internal/brand/assets/favicon-16.png" "$out/ICON16.PNG"
{
    printf 'OMBRINE.EXE is Ombrine (https://github.com/ombrine/ombrine), changed for rs2:\n'
    printf '%s, commit %s.\n' "${url%.git}" "$rev"
    printf 'CACERT.PEM has the root certificates of the Mozilla CA Certificate Program\n'
    printf '(Mozilla Public License 2.0, below).\n\n'
    cat "$src/LICENSE"
    printf '\n\n'
    cat "$src/THIRD_PARTY_NOTICES.md"
} | awk '{ printf "%s\r\n", $0 }' > "$out/OMBRINE.TXT"
ls -l "$out"
