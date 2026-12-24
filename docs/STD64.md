# Rust's standard library in 64-bit programs

Programs written in ordinary Rust, with `std`, build as 64-bit OS/2
programs ([API64.md](API64.md)): threads, files, sockets, processes,
panics that unwind, `thread_local!`, and the OS/2 API and PM through the
`os2` crate next to them. They use the stable toolchain and rustup's
precompiled std for `x86_64-unknown-linux-gnu`.

rs2 has three ways to write 64-bit programs in Rust and C:

| | Library | Use it for |
| --- | --- | --- |
| `userland64`, `no_std` | the `os2` crate's small runtime | DLLs, small programs |
| `userland-std`, `std` | rs2libc (this document) | programs that use std or crates from crates.io |
| `userland64/c` | LIBC64.DLL, LIBCXX64.DLL | C and C++ ([LIBC64.md](LIBC64.md), [CXX64.md](CXX64.md)) |

## Building

```text
cd userland-std
cargo build --release --target x86_64-unknown-linux-gnu -p stdtest
```

The result (`target/x86_64-unknown-linux-gnu/release/stdtest`) is the
program as rs2's loader takes it; there is no conversion. A program is a
crate in the userland-std workspace:

```toml
[dependencies]
rs2libc = { path = "../rs2libc" }
os2 = { path = "../../userland64/os2", default-features = false }   # for the OS/2 API
```

```rust
use rs2libc as _;   // must be linked

fn main() {
    println!("Hello from std");
}
```

`default-features = false` leaves out the `os2` crate's own allocator,
panic handler and `mem*` functions: std and rs2libc have them.
`os2::app_type!(PM)` makes a PM program. `use os2::*` brings a `println!`
of its own; `use std::println;` picks std's. `os2::resources!()` works as
in `no_std` programs. Programs that go on the disk image are listed in
xtask's `STD_PROGRAMS64`.

## How it works

rs2libc (userland-std/rs2libc, [BROWSER.md](BROWSER.md)) is the C library
std expects: glibc's functions by name, with Linux's structure layouts and
constants, on top of the OS/2 API. It serves the 32-bit programs too; what
differs between the two:

- **Linking.** `.cargo/config.toml` and `lld.sh` link a position
  independent executable with `link64.ld` (segments on 64 KB, as the
  loader wants). Imports are undefined dynamic symbols, `DOSCALLS.273`,
  which lld keeps in an executable with `-z dynamic-undefined-weak`.
  `lld.sh` refuses a program with any other undefined symbol: a function
  rs2libc does not have shows up when linking.
  Cargo runs `linker64.sh`, which hands build scripts and proc macros to
  `cc`: on an x86-64 Linux host (CI) they have the same target triple.
- **Thread-local storage.** Code in an executable reaches
  `#[thread_local]` variables through FS (`mov %fs:offset`); rustc on
  stable offers no other model. OS/2 keeps FS for the TIB, but 64-bit code
  has no use for it there (DosGetInfoBlocks gives the 64-bit TIB), so each
  thread gets an LDT selector whose base is its thread pointer (RS2API
  421, as GS does in 32-bit programs) and loads it into FS. A descriptor's
  base has 32 bits, so the block comes from a heap below 4 GB.
  - The kernel saves and restores FS with the other registers, and calls
    a 64-bit exception handler with the FS of the 64-bit code it
    interrupted.
  - The 64-bit PMWIN puts the TIB's selector back around the 32-bit code
    it calls, and the thread's own in window procedures called back from
    there (it remembers it in a dword of thread-local memory).
  - The program exports `RS2_THREAD_START(param, pfn)`: the kernel starts
    the program's threads there, so threads made with DosCreateThread (by
    a DLL, or C code) have the storage too, and their destructors run when
    they return.
- **Memory.** Blocks of 16 MB and more come from above 4 GB
  (DosAllocMem with OBJ_ANY). The rest of the heap takes the first 96 MB
  below, so a program of ordinary size can pass any of its data to any
  call, PM's among them, and grows above 4 GB after that. rs2libc's own
  calls work with data anywhere: DosRead, DosWrite and the socket
  transfers take such pointers, and paths, argument blocks and small
  buffers go through copies below 4 GB. A program that calls the OS/2 API
  itself and uses a lot of memory has to keep what it passes below 4 GB
  (DosAllocMem without OBJ_ANY): the kernel and PMWIN refuse other
  pointers, they never truncate them.
  What is freed above 4 GB goes back to the system, small blocks in between
  or not: each time 64 to 128 MB have been freed, the pages inside free
  blocks of 64 KB and more are discarded. `malloc_trim` does it at once.
- **Stacks** are below 4 GB. Thread 1 has 4 MB, other threads 2 MB unless
  `std::thread::Builder` says otherwise; they are committed as they grow.
- **Files** use the 64-bit calls (DosOpenL, DosSetFilePtrL,
  DosSetFileSizeL, FILESTATUS3L). `File::lock` is a region lock
  (DosSetFileLocks) on a byte that no file reaches, so others can read and
  write a locked file, as on Unix. Locks belong to the process: a second
  handle of the same process may be able to lock again. Times have OS/2's
  2 seconds.
- **Loading DLLs**: `dlopen`/`dlsym` (the libloading crate) are DosLoadModule and
  DosQueryProcAddr.

## DLLs

There are two kinds, for both of which the crate uses `rs2libc` as a
program does:

- `crate-type = ["cdylib"]`: a DLL with a C interface and a std, a heap
  and a C library of its own (stdtdll). Any 64-bit program can use it.
  What it allocates it has to free, and panics must not leave it.
- `crate-type = ["dylib"]`: a DLL with a Rust interface (stdtrlib). Its
  std is shared: programs and DLLs built on it exchange `String`s, trait
  objects, panics and thread-locals with it, and have to be built with the
  same compiler. rustc takes std from such a DLL only if std has no dylib
  of its own in the sysroot, so a program on one is built with
  `userland-std/dyn64.sh PACKAGE` (into target/dyn64), which makes a
  sysroot without rustup's `libstd.so`. Such a program does not name
  rs2libc: it is in the DLL.

`libfoo.so` (or `libfoo-HASH.so`) is the module FOO: it goes on the disk as
FOO.DLL, in C:\RS2\DLL64 or along the LIBPATH.

How they work:

- `lld.sh` links start-up code into every module, crt64.rs: a program's
  `_start`, a DLL's `_DLL_InitTerm`. They hand `RS2_MODULE`, which
  link64.ld makes (unwind tables, constructors, thread-local storage), to
  the rs2libc that serves the module, be it in the module or in a DLL.
- **Thread-local storage.** A DLL's code reaches its variables through
  `__tls_get_addr`. The loader relocates the module number
  (R_X86_64_DTPMOD64) to the address of the DLL's RS2_MODULE, and rs2libc
  makes a thread's block when it is first asked for it. A program that uses
  variables of a DLL it is linked to does so through FS, so the loader
  lays out those DLLs' blocks below the program's
  (R_X86_64_TPOFF64; at most 32 DLLs) and puts the layout in the program's
  RS2_MODULE.
- rs2libc in a DLL finds its own per-thread data in a dword of
  thread-local memory: FS may be a program's that knows nothing of it.
  64-bit callers of DosAllocThreadLocalMemory have 992 dwords (32-bit ones
  OS/2's 32, which 64-bit code leaves alone).
- **Unwinding** finds the tables of all modules that share an rs2libc
  (frames.rs).

What to know: a cdylib's thread-locals in threads it did not create are
not dropped when those threads end, and their memory is freed with the
process. rs2libc copies in one process each remember what kind of file a
handle is: a handle should be closed by the module that opened it.

## C and C++

A std program can have C and C++ in it, compiled by its build script with
the `cc` crate (`cpp(true)` for C++) or by crates it uses. They share one C
library, one heap and one unwinder with Rust:

- `cc64.sh` and `cxx64.sh` are the compilers (`.cargo/config.toml` names
  them to the `cc` crate): clang with the headers in `include64`, which
  have rs2libc's layouts and constants (glibc's: `struct stat`, `struct
  tm`, `O_CREAT`...), and LIBC64's headers for the rest. `__linux__`,
  `__RS2__` and `__OS2__` are defined, `__GLIBC__` is not.
- **C functions.** rs2libc has files, memory, threads, processes and the
  like, the pthread locks among them (sync.rs). What else C has, stdio,
  `printf`, `qsort`, `strtod`, `setjmp`, `mktime`, is LIBC64's source
  (userland64/libc) compiled on top of it: `target/std64/libc.a`, with the
  glue in `userland-std/libc`. The linker takes from it only what rs2libc
  does not define.
- **C++.** `target/std64/libstdc++.a` (also `libc++.a`) is the libc++ and
  libc++abi of CXX64.md built the same way, without LLVM's unwinder: they
  use the one Rust's panics use. An exception can pass through Rust frames
  declared `extern "C-unwind"`, running their destructors, and a panic
  through C++ frames; `catch (...)` sees a panic and has to rethrow it.
  Rust cannot catch an exception (`catch_unwind` ends the process).
- `cc64.sh --std` (userland64/c) builds both libraries; `cargo xtask` runs
  it, and `lld.sh` when they are missing.
- **Exit** runs thread 1's `thread_local` destructors, then `atexit`
  functions and static destructors, then flushes C's streams. When a DLL is
  unloaded its static destructors run.

What to know: streams are binary (a program that wants CR LF in a file
writes it); `abort` ends the program with
code 255; `__attribute__((destructor))` functions are not called (C++'s
static destructors are). Linking fails for functions nobody has:
`inet_pton`, `select`, `spawnv`, the `__*_chk` ones of `_FORTIFY_SOURCE`.
A DLL and a program that each link C code have a `stdout` buffer each. The
linker on rs2 itself (SDK64's rs2ld) does not know these libraries yet.

`-fstack-protector` works: each thread has a random value at FS:28h, and
overwriting it ends the program with a message. A program may define its own
`abort`.

## Signals

In 64-bit programs faults are signals for who asks: each thread starts with
an OS/2 exception handler (rs2libc's signal.rs) that calls the function
`sigaction` or `signal` set for SIGSEGV, SIGBUS, SIGILL, SIGFPE or SIGTRAP,
with glibc's `siginfo_t` (`si_addr`) and `ucontext_t`. What the function
changes in the registers there, floating point ones included, holds when it
returns; it may also leave with `siglongjmp`. Without a function set, OS/2's
handling goes on as always: the next handler, then the SYS317x message.
`raise` calls functions too. Ctrl+C and Ctrl+Break are SIGINT, on thread 1:
with a function set the program goes on after it, else it ends.

Not there: signals between processes or to a thread, signal masks, and `sigaltstack`: functions run on the stack that faulted,
so none runs when that stack is full. For SIGSEGV and SIGBUS `sigaction`
reports SIG_IGN where SIG_DFL is meant, to keep std from setting up its own.
Threads that rs2libc did not start (a DLL called from another program's
thread) have no such handler.

## Memory mappings

`mmap`, `munmap`, `mprotect` and `madvise` work on ranges of pages in the
64-bit arena, through RS2API 722-725 (docs/API64.md): reservations without
access (`PROT_NONE`), `MAP_FIXED` over parts of them, unmapping any part,
access per page, `MADV_DONTNEED`. One kind of mapping is below 4 GB:
anonymous `PROT_NONE` ones of up to 256 MB without `MAP_NORESERVE`, which
become stacks (the `stacker` crate; most OS/2 calls take what is on the
stack only there). In those a page cannot lose all access once it had some:
it becomes read-only. 32-bit programs' `mmap` is as before: whole objects,
always readable and writable.

## Not there yet

- Linking with C code that was compiled for LIBC64.DLL: the two libraries
  have different layouts. Compile it as above, or put it in a DLL with a C
  interface.
- A target of its own: to the compiler it is Linux (`cfg!(unix)`,
  `target_os = "linux"`), `std::path` uses `/`: rs2libc takes both `/` and
  `\` and gives `/` (`current_dir`, `current_exe`, `canonicalize`), but
  `Path` does not split at `\` or know drives. `dir/C:/x`, from joining, is
  taken as `C:\x`.
- `fork`, symbolic and hard links, Unix sockets by name (`socketpair`
  works: two TCP sockets on 127.0.0.1), signals
  other than faults (Ctrl+C ends the process), IPv6, `epoll` and `eventfd` (`poll` takes
  pipes and sockets together).
- `mmap` of a file reads it into memory: writes do not reach the file, and
  what others write to it later is not seen.
- Record locks (`fcntl` with `F_SETLK`, `F_SETLKW`, `F_GETLK`; SQLite uses
  them) behave as POSIX has it, over OS/2's file locks, but OS/2 also keeps
  other processes from reading and writing what is locked, changing a lock
  lets go of it for a moment, and `F_GETLK` does not name the holder.
- `st_ino` is made of the path, so that a file has one whichever way it is
  asked for; a renamed file gets another.
- Backtraces show no function names (`dl_iterate_phdr` finds nothing).

## Tests

```text
cargo xtask run --headless --timeout 150 --mem 6G --init "RS2\STDTST64.EXE"
cargo xtask run --headless --timeout 150 --mem 6G --init "RS2\STDCXX64.EXE"
cargo xtask run --headless --timeout 60 --init "RS2\PMSTD64.EXE /SELFTEST C:\OS2"
```

STDTST64 (userland-std/stdtest, also built as the 32-bit STDTEST) makes 167
checks: threads, synchronisation, thread-locals and their destructors,
files, directories, locks, times, the environment, panics, TCP and UDP,
child processes, memory, DLLs (STDTDLL.DLL, and STDTRUST.EXE on
STDTRLIB.DLL), `poll` on pipes and sockets and non-blocking pipes
(`pipes`), `socketpair`, record locks, mappings (`mapping`; three of its child processes end with an
access violation, as they should); its `mem64` section works with data above 4 GB
(it needs `--mem 6G`). STDCXX64 (userland-std/stdcxx) tests C and C++ in a
std program: 109 sizes, offsets and constants of the headers against the
`libc` crate's, C functions, pthread locks, faults as
signals, the stack protector, exceptions and panics through
each other's frames, the order at exit, and the 93 checks of
`userland64/c/samples/cxxtest.cpp` that do not need LIBC64. PMSTD64 (userland-std/pmstd64) is a PM program: a
std thread walks a directory and the window shows the totals; with
`/SELFTEST` it checks std and PM together.
