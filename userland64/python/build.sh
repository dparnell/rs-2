#!/bin/sh
# Python for rs2 (docs/PYTHON.md), cross-built: CPython with rs2.patch.
#
#   build.sh      (results in target/python64: bin, lib, include, doc)
#
# Needs a Python of the same version (3.15) on this machine: $PYTHON, else
# python3.15 or python3. Sources come into $PYTHON_DIR (work/python), whose
# build directory is used again if it is there.
set -e
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
dir=${PYTHON_DIR:-$root/work/python}
version=3.15.3
v=3.15
pysha=56662f9aa410e0477977b21dcda5f81884e5e0083c915e7259d2f4ccde4fb1a8
jobs=${JOBS:-$(getconf _NPROCESSORS_ONLN)}
src=$dir/Python-$version
mkdir -p "$dir"
dir=$(cd "$dir" && pwd)
host=${PYTHON:-$(command -v python$v || command -v python3)}
"$host" -c "import sys; sys.exit('%d.%d' % sys.version_info[:2] != '$v')" || { echo "build.sh: $host is not Python $v" >&2; exit 1; }
if command -v sha256sum > /dev/null; then sha=sha256sum; else sha="shasum -a 256"; fi
if [ ! -f "$src/.ok" ]; then
    tar=$dir/Python-$version.tar.xz
    [ -f "$tar" ] || curl -fL -o "$tar" "https://www.python.org/ftp/python/$version/Python-$version.tar.xz"
    sum=$($sha < "$tar")
    [ "${sum%% *}" = "$pysha" ] || { echo "build.sh: $tar does not have SHA-256 $pysha" >&2; exit 1; }
    rm -rf "$src"
    (cd "$dir" && tar xf "$tar")
    (cd "$src" && patch -p1 -s < "$here/rs2.patch")
    touch "$src/.ok"
fi
sh "$root/userland64/c/cc64.sh" --libc
sh "$here/deps.sh" "$dir"
D=$dir/deps/out
bin=$(ls -d "$(rustc --print sysroot)"/lib/rustlib/*/bin | head -1)
export DEPS_LIB="$D/lib"
b=$dir/build
mkdir -p "$b"
cd "$b"
if [ ! -f Makefile ]; then
    # Static modules: all of Python is one DLL. The hash functions without
    # AVX2 (they do not ask whether the system keeps its registers).
    MODULE_BUILDTYPE=static PKG_CONFIG=false \
        ZLIB_CFLAGS=-I$D/include ZLIB_LIBS=-lz BZIP2_CFLAGS=-I$D/include BZIP2_LIBS=-lbz2 \
        LIBLZMA_CFLAGS=-I$D/include LIBLZMA_LIBS=-llzma LIBFFI_CFLAGS=-I$D/include LIBFFI_LIBS=-lffi \
        LIBSQLITE3_CFLAGS=-I$D/include LIBSQLITE3_LIBS=-lsqlite3 \
        "$src/configure" --host=x86_64-unknown-rs2 --build="$("$src/config.guess")" --with-build-python="$host" \
        --prefix=/python CC="$here/cc.sh" AR="$bin/llvm-ar" READELF="$bin/llvm-readobj" RANLIB=true \
        --disable-shared --without-ensurepip --disable-ipv6 --with-openssl="$D" --disable-test-modules \
        ac_cv_file__dev_ptmx=no ac_cv_file__dev_ptc=no ac_cv_buggy_getaddrinfo=no ac_cv_func_fork=no \
        ac_cv_func_link=no ac_cv_func_symlink=no ac_cv_func_readlink=no ac_cv_func_mkfifo=no ac_cv_func_mkfifoat=no \
        ac_cv_func_mknod=no ac_cv_func_mknodat=no \
        ax_cv_check_cflags__Werror__mavx2=no > configure.log 2>&1 || { tail -30 configure.log >&2; exit 1; }
fi
# The objects and libraries of the interpreter and its modules.
cat > rs2.mk <<'M'
include Makefile
rs2-objs:
	@echo $(LIBRARY_OBJS)
rs2-libs:
	@echo $(MODLIBS)
rs2-build: $(LIBRARY_OBJS) Programs/python.o $(filter %.a,$(MODLIBS)) pybuilddir.txt
M
make -f rs2.mk -j"$jobs" rs2-build > make.log 2>&1 || { grep -E "error:|\*\*\*" make.log | head -30 >&2; exit 1; }
objs=$(make -s -f rs2.mk rs2-objs)
libs=$(make -s -f rs2.mk rs2-libs | tr ' ' '\n' | grep '\.a$' | sort -u)
out=$root/target/python64
rm -rf "$out"
mkdir -p "$out/bin" "$out/lib/python$v/lib-dynload" "$out/lib/python$v/site-packages" "$out/include/python$v" "$out/doc"
cc64=$root/userland64/c/cc64.sh
# (What Python exports is its C API, for extension modules. The name has
# eight characters, as OS/2's DLL names do.)
# shellcheck disable=SC2086
sh "$cc64" -o "$out/bin/PYTH315.DLL" --dll --export-libs -Wl,--strip-debug $objs $libs "$D"/lib/*.a
sh "$cc64" -o "$out/bin/PYTHON.EXE" Programs/python.o "$out/bin/PYTH315.DLL"
sh "$cc64" -o "$out/bin/PYTHONW.EXE" --pm Programs/python.o "$out/bin/PYTH315.DLL"
# The library: without the tests and what needs Tk.
(cd "$src/Lib" && tar cf - --exclude ./test --exclude ./idlelib --exclude ./tkinter --exclude ./turtledemo --exclude ./turtle.py \
    --exclude __pycache__ --exclude '*.pyc' .) | (cd "$out/lib/python$v" && tar xf -)
cp "$(cat pybuilddir.txt)"/_sysconfigdata*.py "$out/lib/python$v/"
cp -R "$src/Include/." "$out/include/python$v/"
cp pyconfig.h "$out/include/python$v/"
echo "Extension modules (.pyd) of Python itself: all are in PYTH315.DLL." > "$out/lib/python$v/lib-dynload/README.TXT"
cp "$src/LICENSE" "$out/doc/"
for f in zlib-1.3.1/LICENSE bzip2-1.0.8/LICENSE xz-5.8.1/COPYING.0BSD libffi-3.4.8/LICENSE openssl-3.5.4/LICENSE.txt; do
    printf '\n\n%s\n\n' "${f%%/*}:"
    cat "$dir/deps/$f"
done >> "$out/doc/LICENSE"
# OS/2's functions for Python programs, and the time zones' data, which
# Python takes from the package tzdata where the system has none.
cp "$here/os2.py" "$out/lib/python$v/"
whl=$dir/tzdata-2026.6-py2.py3-none-any.whl
[ -f "$whl" ] || "$host" -m pip download -q --no-deps --only-binary :all: -d "$dir" tzdata==2026.6
sum=$($sha < "$whl")
[ "${sum%% *}" = 0a10eec6e13ef16b627fabed9a5f2ba61a62b1c67f327305f4e7e412a70b4aec ] || { echo "build.sh: $whl is another file" >&2; exit 1; }
(cd "$out/lib/python$v/site-packages" && unzip -q "$whl" && unzip -q "$src"/Lib/ensurepip/_bundled/pip-*.whl)
cp "$out/lib/python$v/site-packages/pip/_vendor/certifi/cacert.pem" "$out/lib/python$v/"
# (There are no users here: every program is what pip calls root.)
printf '[global]\r\nroot-user-action = ignore\r\ndisable-pip-version-check = true\r\n' > "$out/pip.conf"
# Compiled here, so that the first run is no slower: checked by content, as
# file times do not survive every file system.
"$host" -m compileall -q -j "$jobs" --invalidation-mode checked-hash -s "$out/lib" -p 'C:\python\lib' "$out/lib/python$v" -x 'lib2to3|bad_' || true
du -sh "$out"
ls -l "$out/bin"
