#!/bin/sh
# Lua for rs2 (docs/LUA.md), 64-bit programs built with cc64.sh:
#
#   build.sh      (results in target/lua64: bin/LUA.EXE, LUAC.EXE, LUA55.DLL,
#                  include and lib for programs that embed Lua and for
#                  modules in C)
#
# The source comes from lua.org into $LUA_DIR (work/lua).
set -e
here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
dir=${LUA_DIR:-$root/work/lua}
ver=5.5.1
tarsha=1c4b4068d67061f2a2231ad2b5422e77acea1487ea9890f6320af614f4373dce
src=$dir/lua-$ver
mkdir -p "$dir"
if command -v sha256sum > /dev/null; then sha=sha256sum; else sha="shasum -a 256"; fi
patch=$($sha < "$here/rs2.patch")
if [ "$(cat "$src/.rs2-patched" 2> /dev/null)" != "$patch" ]; then
    tar=$dir/lua-$ver.tar.gz
    [ -f "$tar" ] || curl -fL -o "$tar" "https://www.lua.org/ftp/lua-$ver.tar.gz"
    sum=$($sha < "$tar")
    [ "${sum%% *}" = "$tarsha" ] || { echo "build.sh: $tar does not have SHA-256 $tarsha" >&2; exit 1; }
    rm -rf "$src"
    (cd "$dir" && tar xzf "lua-$ver.tar.gz")
    (cd "$src" && patch -s -p1 < "$here/rs2.patch" && echo "$patch" > .rs2-patched)
fi
out=$root/target/lua64
rm -rf "$out"
mkdir -p "$out/bin" "$out/include" "$out/lib"
cc=$root/userland64/c/cc64.sh
flags="-std=gnu99 -O2 -DLUA_USE_POSIX -DLUA_USE_DLOPEN"
cd "$src/src"
core=$(ls *.c | grep -v -e '^lua\.c$' -e '^luac\.c$')
# (The DLL exports what lua.h declares, and what luac needs besides.)
$cc --dll -o "$out/bin/LUA55.DLL" $flags -fvisibility=default $core
$cc -o "$out/bin/LUA.EXE" $flags lua.c "$out/bin/LUA55.DLL"
# (luac.c uses the library's insides, which are not exported.)
$cc -o "$out/bin/LUAC.EXE" $flags luac.c $core
cp lua.h luaconf.h lualib.h lauxlib.h lua.hpp "$out/include/"
cp "$out/bin/LUA55.DLL" "$out/lib/"
sed -n '/^\* Copyright/,/^\*\*\*/p' lua.h | sed 's/^\* *//; /^\*/d; /\/$/d' > "$out/LICENSE"
ls -l "$out/bin"
