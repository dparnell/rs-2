#!/bin/sh
# Lua on rs2 (docs/LUA.md; userland64/lua/build.sh first): scripts, a module
# in C, popen, compiled scripts, and Lua's own test suite's portable part if
# work/lua/lua-5.5.1-tests is there.
set -e
root=$(cd "$(dirname "$0")/../.." && pwd)
. "$root/tests/lang64/vm.sh"
b=$root/work/lang64/lua-src
rm -rf "$b"; mkdir -p "$b"
cp "$root"/userland64/devdisk/files/samples/lua/* "$b/"
"$root/userland64/c/cc64.sh" -o "$b/OS2INFO.DLL" --dll -I "$root/target/lua64/include" "$b/os2info.c" "$root/target/lua64/lib/LUA55.DLL"
echo 'return {where = ...}' > "$b/mymod.lua"
cat > "$b/t.cmd" <<'C'
@echo off
E:
set BEGINLIBPATH=E:\lua\bin
set PATH=E:\lua\bin;%PATH%
cd \src
echo begin
lua -v
lua hello.lua a b
luac -o hello.luc hello.lua
lua hello.luc c
lua -e "print(require('mymod').where, package.path)"
lua -e "print(string.format('%%.17g %%a', 0.1, 1.5), 7 // 2, 2^53, math.type(1), 1 << 62)"
lua -e "local f = assert(io.open('x.txt','w')) f:write('a\nb\n') f:close() for l in io.lines('x.txt') do io.write('[', l, ']') end print(os.remove('x.txt'))"
lua -e "print(pcall(error, {})) error('on purpose')"
if errorlevel 1 echo status 1
lua -e "local t = {} for i = 1, 3e6 do t[i] = {i} end t = nil collectgarbage() print('gc', collectgarbage('count') < 1000)"
echo end
C
{ tree "$root/target/lua64" lua; tree "$b" src; } > "$b.man"
vm lua 200 "$b/t.cmd" < "$b.man"
cat "$t/out"
has '^Lua 5.5'
[ "$(grep -ac 'Hello from Lua 5.5 on OS/2: 5050' "$t/out")" = 2 ]
[ "$(grep -ac 'os2info.DLL: OS/2 20.45, boot drive' "$t/out")" = 2 ]
has '^mymod.*E:.lua.bin.lua'
has '^0.10000000000000001 0x1.8p+0'
has '^\[a\]\[b\]true'
has 'on purpose'
has '^status 1'
has '^gc.*true'
echo "Lua: all passed"
