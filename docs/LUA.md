# Lua

Lua 5.5.1 for rs2, a 64-bit program: `LUA.EXE` (the interpreter), `LUAC.EXE`
(the compiler) and `LUA55.DLL` (the language itself, for programs that embed
it and for modules in C). It is on the developer disk, in `\lua`.

    lua hello.lua one two          runs a script
    lua                            the prompt; os.exit() leaves it
    luac -o hello.luc hello.lua    compiles; lua hello.luc runs the result

## What is different from Lua on Unix

- `package.config` starts with `\`; paths may be written with `/` too.
- `require` looks in `lua\` beside `LUA.EXE`, in `..\share\lua\5.5`, and in
  the current directory. `LUA_PATH` and `LUA_CPATH` change that, as
  everywhere.
- `io.popen` and `os.execute` run their command with `%COMSPEC%`.

## Modules in C

A module is a 64-bit DLL that exports `luaopen_NAME`, linked with
`LUA55.DLL`. The sample `os2info.c` calls the OS/2 kernel:

    clang -O2 -shared -I \lua\include os2info.c \lua\lib\LUA55.DLL -o OS2INFO.DLL
    lua -e "print(require('os2info').version())"

## Building it

    userland64/lua/build.sh        downloads, checks, patches: target/lua64
    tests/lang64/lua.sh            runs it on rs2 in QEMU

The changes to Lua are in `userland64/lua/rs2.patch`: the paths of
`luaconf.h` and where `LUA.EXE` finds its own directory.
