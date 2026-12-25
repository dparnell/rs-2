# Zig

Zig 0.17.1 knows rs2 as a system of its own: `x86_64-rs2`. It makes 64-bit
programs ([API64.md](API64.md)) and runs on rs2 itself, with its build
system, test runner, formatter and C translator. It is on the developer disk
([DEVDISK.md](DEVDISK.md)), in `\zig`.

    zig build-exe hello.zig                    hello.exe
    zig build-exe -OReleaseSmall hello.zig     optimized, and small
    zig run hello.zig -- arguments             builds and starts it
    zig test hello.zig                         its tests
    zig init                                   a new project here
    zig build                                  builds the project
    zig build-lib -dynamic mylib.zig           mylib.dll
    zig cc -c part.c                           compiles C
    zig translate-c -lc header.h > header.zig  C declarations as Zig's

The first command of a kind takes a while (tens of seconds), as it compiles
Zig's own run-time code; the results are kept in the cache.

It needs an rs2 as new as the developer disk: older ones fail when two
threads create one file at the same moment ("PathAlreadyExists").

## Settings

- `PATH` has `\zig` and the SDK's `\sdk\bin`.
- Zig links with the SDK's LLD.EXE and compiles C with its CLANG.EXE. They,
  the C headers and the libraries are in `\sdk` beside `\zig`; `RS2SDK` names
  another directory.
- `ZIG_GLOBAL_CACHE_DIR` is the cache, `\zigcache` on the developer disk's
  drive. It has long names: HPFS or JFS.

## Programs

- Every program uses LIBC64.DLL ([LIBC64.md](LIBC64.md)): `std` is built on
  it, as on macOS. `std.Io`, threads, processes, sockets and
  `std.http.Client` with TLS work.
- `export const RS2_APPTYPE: c_int = 3;` in the root file makes a
  Presentation Manager program.
- Paths have drive letters and `\` or `/`. Text files are binary as
  everywhere in Zig: no CR is added, but on a terminal.
- The root certificates are the first `cacert.pem` found: `SSL_CERT_FILE`,
  `%ETC%`, beside the program, then the directories of `PATH` (Zig's own is
  in `\zig`).
- `threadlocal` variables work also in DLLs. A panic shows the
  source lines of its stack.

## The OS/2 API

A function is an `extern` whose symbol is `DLL.name` or `DLL.ordinal`:

```zig
const DosBeep = @extern(*const fn (freq: u32, ms: u32) callconv(.c) u32, .{ .name = "DOSCALLS.286" });
```

The sample `os2.zig` declares what the samples use. All of the API comes from
the SDK's headers:

    zig translate-c -lc \sdk\include\os2.h > os2all.zig

A handle (HWND, HAB, HPS) is a `u32`, MPARAM and MRESULT are pointers. Most
calls take only memory below 4 GB, and Zig's allocators give memory above it:
take a buffer for such a call from DosAllocMem.

## What is missing

- No LLVM inside: optimized programs are made by Zig's own x86-64 backend,
  and are slower than those of the other languages. `zig cc` and C files in
  a project go to clang, which does optimize.
- `zig c++`, and other systems' C libraries: `-target x86_64-linux` works for
  programs without libc.
- Incremental compilation (`-fincremental`) with linking for rs2.

## Building it

    userland64/zig/build.sh        target/zig64, and target/zig64.host/zig, a
                                   cross compiler (7 minutes)
    tests/lang64/zig.sh            runs it on rs2 in QEMU (NET=1: HTTPS too)

`build.sh` downloads Zig's source and the official compiler for this machine
(a Mac or Linux), applies `userland64/zig/rs2.patch`, builds the patched
compiler, and with that ZIG.EXE, by way of C and clang. The cross compiler
needs `--zig-lib-dir target/zig64/lib -target x86_64-rs2`, `RS2SDK`
(target/sdk64), and `RS2_LLD` and `RS2_CLANG`, this machine's ld.lld and clang.

The patch: `lib/std/c/rs2.zig` has the C library's declarations;
`src/link/Rs2.zig` starts LLD; Zig's ELF linker makes the object file it is
given; `lib/compiler_rt/rs2_tls.zig` has the thread-local variables.
