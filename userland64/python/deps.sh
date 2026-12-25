#!/bin/sh
# The libraries Python's modules use, for rs2: zlib, bzip2, xz, SQLite,
# libffi and OpenSSL, as static libraries (build.sh calls this).
#
#   deps.sh DIR       (sources and work in DIR/deps, results in DIR/deps/out)
set -e
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
d=$1/deps
out=$d/out
jobs=${JOBS:-$(getconf _NPROCESSORS_ONLN)}
mkdir -p "$d" "$out/include" "$out/lib"
if command -v sha256sum > /dev/null; then sha=sha256sum; else sha="shasum -a 256"; fi
bin=$(ls -d "$(rustc --print sysroot)"/lib/rustlib/*/bin | head -1)
ar=$bin/llvm-ar
cc=$here/cc.sh
# fetch FILE URL SHA256 DIRECTORY: downloads, checks, unpacks into $d.
fetch() {
    [ ! -f "$d/$4/.ok" ] || return 0
    [ -f "$d/$1" ] || curl -fL -o "$d/$1" "$2"
    sum=$($sha < "$d/$1")
    [ "${sum%% *}" = "$3" ] || { echo "deps.sh: $d/$1 does not have SHA-256 $3" >&2; exit 1; }
    rm -rf "${d:?}/$4"
    case $1 in *.zip) (cd "$d" && unzip -q "$1") ;; *) (cd "$d" && tar xf "$1") ;; esac
    touch "$d/$4/.ok"
}
fetch zlib.tar.gz https://github.com/madler/zlib/releases/download/v1.3.1/zlib-1.3.1.tar.gz \
    9a93b2b7dfdac77ceba5a558a580e74667dd6fede4585b91eefb60f03b72df23 zlib-1.3.1
fetch bzip2.tar.gz https://sourceware.org/pub/bzip2/bzip2-1.0.8.tar.gz \
    ab5a03176ee106d3f0fa90e381da478ddae405918153cca248e682cd0c4a2269 bzip2-1.0.8
fetch xz.tar.xz https://github.com/tukaani-project/xz/releases/download/v5.8.1/xz-5.8.1.tar.xz \
    0b54f79df85912504de0b14aec7971e3f964491af1812d83447005807513cd9e xz-5.8.1
fetch sqlite.zip https://www.sqlite.org/2025/sqlite-amalgamation-3500400.zip \
    1d3049dd0f830a025a53105fc79fd2ab9431aea99e137809d064d8ee8356b032 sqlite-amalgamation-3500400
fetch libffi.tar.gz https://github.com/libffi/libffi/releases/download/v3.4.8/libffi-3.4.8.tar.gz \
    bc9842a18898bfacb0ed1252c4febcc7e78fa139fd27fdc7a3e30d9d9356119b libffi-3.4.8
fetch openssl.tar.gz https://github.com/openssl/openssl/releases/download/openssl-3.5.4/openssl-3.5.4.tar.gz \
    967311f84955316969bdb1d8d4b983718ef42338639c621ec4c34fddef355e99 openssl-3.5.4

# lib NAME FLAGS FILES...: compiles files into lib/libNAME.a
lib() {
    n=$1 f=$2
    shift 2
    o=$d/obj-$n
    rm -rf "$o"
    mkdir -p "$o"
    for x in "$@"; do echo "$x"; done | F="$f" O=$o CC=$cc xargs -P "$jobs" -n 1 \
        sh -c 'exec "$CC" -c -O2 $F -o "$O/$(basename "$1" | tr . _).o" "$1"' sh
    rm -f "$out/lib/lib$n.a"
    "$ar" rcs "$out/lib/lib$n.a" "$o"/*.o
}
if [ ! -f "$out/lib/libz.a" ]; then
    cd "$d/zlib-1.3.1"
    lib z "-DHAVE_UNISTD_H -DHAVE_STDARG_H" *.c
    cp zlib.h zconf.h "$out/include/"
fi
if [ ! -f "$out/lib/libbz2.a" ]; then
    cd "$d/bzip2-1.0.8"
    lib bz2 "" blocksort.c huffman.c crctable.c randtable.c compress.c decompress.c bzlib.c
    cp bzlib.h "$out/include/"
fi
if [ ! -f "$out/lib/libsqlite3.a" ]; then
    cd "$d/sqlite-amalgamation-3500400"
    # (Paths with drives; what a drive's directory is, the kernel knows.)
    awk '/^static int unixFullPathname\(/ { f = 1 } { print } f && /^  DbPath path;/ {
        print "#ifdef __RS2__"
        print "  extern char *_fullpath(char *, const char *, size_t);"
        print "  UNUSED_PARAMETER(pVfs);"
        print "  if( zPath[0]=='\''/'\'' && zPath[1] && zPath[2]=='\'':'\'' ) zPath++; /* file:///C:/... */"
        print "  if( _fullpath(zOut, zPath, nOut) ) return SQLITE_OK;"
        print "#endif"
        f = 0
    }' sqlite3.c > sqlite3-rs2.c
    # (No WAL: it needs memory shared by name.)
    lib sqlite3 "-DSQLITE_OS_UNIX=1 -DSQLITE_THREADSAFE=1 -DSQLITE_ENABLE_FTS5 -DSQLITE_ENABLE_RTREE -DSQLITE_ENABLE_MATH_FUNCTIONS -DSQLITE_OMIT_LOAD_EXTENSION -DSQLITE_OMIT_WAL -DSQLITE_DISABLE_DIRSYNC" sqlite3-rs2.c
    cp sqlite3.h sqlite3ext.h "$out/include/"
fi
if [ ! -f "$out/lib/liblzma.a" ]; then
    mkdir -p "$d/b-xz"
    cd "$d/b-xz"
    sed 's/| ironclad\* )/| ironclad* | rs2* )/' "$d/xz-5.8.1/build-aux/config.sub" > "$d/config.sub"
    cp "$d/config.sub" "$d/xz-5.8.1/build-aux/config.sub"
    "$d/xz-5.8.1/configure" --host=x86_64-unknown-linux CC="$cc" AR="$ar" RANLIB=true --prefix="$out" --disable-shared --disable-xz \
        --disable-xzdec --disable-lzmadec --disable-lzmainfo --disable-scripts --disable-doc --disable-nls > configure.log
    make -j"$jobs" install > make.log
fi
if [ ! -f "$out/lib/libffi.a" ]; then
    mkdir -p "$d/b-ffi"
    cd "$d/b-ffi"
    "$d/libffi-3.4.8/configure" --host=x86_64-unknown-linux CC="$cc" AR="$ar" RANLIB=true --prefix="$out" --disable-shared --disable-docs \
        --disable-exec-static-tramp --disable-multi-os-directory > configure.log
    make -j"$jobs" install > make.log
fi
if [ ! -f "$out/lib/libssl.a" ]; then
    mkdir -p "$d/b-ssl"
    cd "$d/b-ssl"
    "$d/openssl-3.5.4/Configure" linux-x86_64 no-asm no-shared no-dso no-engine no-module no-tests no-apps no-docs no-afalgeng no-secure-memory \
        no-ui-console no-legacy no-async no-autoload-config -DOPENSSL_NO_UNIX_SOCK --prefix="$out" --openssldir=/ssl --libdir=lib CC="$cc" AR="$ar" RANLIB=true > configure.log
    make -j"$jobs" build_generated > make.log
    make -j"$jobs" libcrypto.a libssl.a >> make.log
    cp libcrypto.a libssl.a "$out/lib/"
    cp -R "$d/openssl-3.5.4/include/openssl" "$out/include/"
    cp include/openssl/*.h "$out/include/openssl/"
fi
ls -l "$out/lib"
