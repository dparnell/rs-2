#!/bin/sh
# GNU Emacs for rs2 (docs/EMACS.md), cross-built: Emacs with rs2.patch.
#
#   build.sh      (results in target/emacs64: bin, lisp, etc, info, licence)
#
# Emacs is built twice: for this machine first (without windows), as Lisp
# files are compiled with an Emacs of the same version, then for rs2. The
# start-up image bin\emacs.pdmp is only made on rs2: by the first start, or
# by tests/lang64/emacs.sh, which puts it into target/emacs64.
# Needs make, python3, a C compiler and the ncurses library. The source comes into
# $EMACS_DIR (work/emacs-build), whose build directories are used again.
set -e
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
dir=${EMACS_DIR:-$root/work/emacs-build}
version=31.1
tarsha=1da5790d9580c81932b5bf700633114468da7b3412d69faa767daebf974f4586
jobs=${JOBS:-$(getconf _NPROCESSORS_ONLN)}
mkdir -p "$dir"
dir=$(cd "$dir" && pwd)
src=$dir/emacs-$version
host=$dir/host
b=$dir/build
out=$root/target/emacs64
if command -v sha256sum > /dev/null; then sha=sha256sum; else sha="shasum -a 256"; fi
bin=$(ls -d "$(rustc --print sysroot)"/lib/rustlib/*/bin | head -1)
quiet() { # LOG COMMAND...
    log=$1
    shift
    "$@" > "$log" 2>&1 || { grep -nE "error:|\*\*\*|undefined" "$log" | head -30 >&2; tail -15 "$log" >&2; exit 1; }
}

tar=$dir/emacs-$version.tar.xz
# GNU's own server does not always answer (GitHub, 2027-01-01): mirrors after
# it. The checksum below says whether it is the right file.
for from in ${EMACS_FROM:-https://ftp.gnu.org/gnu https://mirrors.kernel.org/gnu https://ftpmirror.gnu.org/gnu}; do
    [ ! -f "$tar" ] || break
    curl -fL --connect-timeout 20 --speed-limit 1000 --speed-time 30 --retry 2 -o "$tar.part" "$from/emacs/emacs-$version.tar.xz" &&
        mv "$tar.part" "$tar" || echo "build.sh: nothing from $from" >&2
done
[ -f "$tar" ] || { echo "build.sh: no server has emacs-$version.tar.xz now" >&2; exit 1; }
sum=$($sha < "$tar")
[ "${sum%% *}" = "$tarsha" ] || { echo "build.sh: $tar does not have SHA-256 $tarsha" >&2; exit 1; }

# This machine's Emacs, from the source as it is.
if [ ! -f "$host/.ok" ]; then
    rm -rf "$host" "$dir/host-src"
    mkdir -p "$host" "$dir/host-src"
    tar xf "$tar" -C "$dir/host-src" --strip-components=1
    cd "$host"
    quiet "$dir/host-configure.log" "$dir/host-src/configure" --without-all --without-x --without-ns --disable-build-details
    quiet "$dir/host-make.log" make -j"$jobs"
    touch "$host/.ok"
fi

# rs2's source. (Every file of the patch is newer than what was made of it,
# except configure, which is patched along with configure.ac.)
patch=$($sha < "$here/rs2.patch")
if [ "$(cat "$src/.rs2-patched" 2> /dev/null)" != "$patch" ]; then
    rm -rf "$src" "$b"
    tar xf "$tar" -C "$dir"
    (cd "$src" && patch -p1 -s < "$here/rs2.patch")
    touch "$src/aclocal.m4"
    find "$src" -name '*.in' -type f -exec touch {} +
    touch "$src/configure"
    # The compiled forms of the Lisp files that are changed or new.
    (cd "$src/lisp" && sed -n 's|^+++ b/lisp/\(.*\.el\).*|\1|p' "$here/rs2.patch" | sort -u |
        grep -vE '(^|/)(ldefs-boot|loadup|finder-inf|loaddefs|cus-load)\.el$|-loaddefs\.el$' |
        xargs -P "$jobs" -n 6 "$host/src/emacs" -Q --batch --eval '(setq byte-compile-warnings nil load-prefer-newer t)' -L . -f batch-byte-compile) > "$dir/lisp.log" 2>&1 ||
        { grep -i error "$dir/lisp.log" >&2; exit 1; }
    echo "$patch" > "$src/.rs2-patched"
fi

sh "$root/userland64/c/cc64.sh" --libc
mkdir -p "$b"
cd "$b"
if [ ! -f src/Makefile ]; then
    PKG_CONFIG=false quiet "$dir/configure.log" "$src/configure" --host=x86_64-unknown-rs2 --build="$("$src/build-aux/config.guess")" \
        --prefix=/emacs CC="$here/cc.sh" AR="$bin/llvm-ar" RANLIB=true CFLAGS="-O2 -w" \
        --without-all --without-x --disable-build-details --with-threads --with-be-app --with-toolkit-scroll-bars
fi
libsrc=$host/lib-src
quiet "$dir/lib.log" make -C lib -j"$jobs"
quiet "$dir/src.log" make -C src -j"$jobs" temacs libsrc="$libsrc"
quiet "$dir/doc.log" make -C src ../etc/DOC libsrc="$libsrc" etc=../etc
rm -f lib-src/emacsclient lib-src/etags lib-src/ebrowse lib-src/hexl
quiet "$dir/lib-src.log" make -C lib-src -j"$jobs" emacsclient etags ebrowse hexl

rm -rf "$out"
mkdir -p "$out/bin" "$out/site-lisp"
# (emacsw.exe is Emacs without a text window beside its own.)
cp src/temacs "$out/bin/emacs.exe"
python3 -I "$here/pmtype.py" "$out/bin/emacs.exe" "$out/bin/emacsw.exe"
for f in emacsclient etags ebrowse hexl; do cp "lib-src/$f" "$out/bin/$f.exe"; done
(cd "$src" && tar cf - --exclude 'Makefile*' --exclude 'ChangeLog*' --exclude ldefs-boot.el --exclude '*.am' --exclude .gitignore lisp etc info) | (cd "$out" && tar xf -)
cp etc/DOC "$out/etc/"
cp "$src/COPYING" "$out/"
sed 's/$/\r/' "$here/SOURCE.TXT" > "$out/SOURCE.TXT"
du -sh "$out"
ls -l "$out/bin"
