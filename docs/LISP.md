# Common Lisp

Steel Bank Common Lisp 2.7.0 (SBCL), a compiler with an interactive prompt,
is on the developer disk in `\sbcl`. It is a port to rs2: a 64-bit OS/2
program on the 64-bit API ([API64.md](API64.md)) and rs2's C library
([LIBC64.md](LIBC64.md)). SBCL compiled itself on rs2 to make it.

    sbcl                           the prompt; (exit) leaves it
    sbcl --script hello.lisp a b   runs a program
    sbcl --script build.lisp       makes HELLO.EXE (samples\lisp)
    sbcl --script pmhello.lisp     a Presentation Manager window

At the prompt an error opens the debugger; the number beside `ABORT` goes
back. Threads, `run-program`, sockets, ASDF (`(require :asdf)`) and SBCL's
other modules are there, the profiler and the manual's among them.

## Calling OS/2

`define-alien-routine` and `extern-alien` find the functions of rs2's
64-bit DLLs by name, with nothing to load first:

    (define-alien-routine "DosBeep" (unsigned 32) (frequency (unsigned 32)) (ms (unsigned 32)))
    (dosbeep 440 200)

`load-shared-object` loads other 64-bit DLLs. PM can call Lisp: a window
procedure is a `define-alien-callable`, as `samples\lisp\pmhello.lisp` shows.
32-bit DLLs are out of reach, as for all 64-bit programs.

- `*features*` has `:rs2`, `:unix` and `:sb-thread`. **Not `:win32` or
  `:os2`**: libraries that know only Windows and Unix take the Unix way.
- File names are OS/2's, with `/` or `\` (`C:/dir/x.lisp`; in Lisp strings a
  `\` is written twice), so the escape in patterns is `^`, as in SBCL for
  Windows.
- The home directory, where SBCL looks for `.sbclrc`, is `%HOME%`.
- PM wants a window's thread to have its stack below 4 GB. The first 64
  threads that exist at a time have; later ones cannot use PM.
- The heap is 8 GB of addresses; `--dynamic-space-size 1GB` makes it less.
  Memory is used only as it fills.
- Signals are SBCL's own, over OS/2's exceptions: Ctrl+C, `with-timeout`,
  timers, `interrupt-thread`, SIGCHLD and stack overflow work as on Unix.
- `(/ 1d0 0d0)` gives infinity in QEMU without hardware virtualization; it
  should be an error. Not checked on a real processor.
- Not there: pseudo terminals (`run-program :pty`), IPv6, Unix-domain
  sockets, `fork`, named pipes made with `mkfifo`. Not tried: Quicklisp.

The Windows version of SBCL runs too ([WIN64.md](WIN64.md)); the disk had
that before.

## Building it

    userland64/sbcl/build.sh       needs sbcl and QEMU here; result in target/sbcl
    tests/lang64/lisp.sh           the samples and more, on rs2 in QEMU
    tests/lang64/sbcl-tests.sh     SBCL's own tests (20 minutes)

A Lisp system is built by itself. `build.sh` downloads the sources, puts
`rs2.patch` on them, compiles the compiler with this machine's SBCL and with
that a first core for rs2, and the C runtime with `cc.sh`. The rest runs on
rs2, in three virtual machines: the programs that print what rs2's C headers
say, SBCL compiling the other half of itself, and its modules.

The port, all in `rs2.patch`:

- `src/runtime/rs2-os.c`: memory (`Rs2VmMap` and its kin), signals, timers,
  futexes, exceptions. An exception handler on a stack of its own copies the
  context to the thread's stack and lets the thread go on in the signal's
  handler, so Lisp may leave that with a throw.
- `src/runtime/x86-64-rs2-os.c`: the exception's registers.
- `src/code/rs2-os.lisp`, `win32-pathname.lisp`, `run-program.lisp`: files,
  names, programs.
- Garbage collection stops the threads at safepoints, as on Windows.

## SBCL's own tests

`sbcl-tests.sh` runs its 8600 tests in five virtual machines. On 2026-12-30
all passed but 46, which `tests/lang64/src/sbcl-known.txt` lists with the
reasons:

- 10 want a floating-point trap, which QEMU does not raise;
- most of the others want what rs2 does not have: `fork`, symbolic links,
  `mkfifo`, pseudo terminals, SIGSTOP, IPv6, `/dev/zero`, a user `root`,
  deleting a file that is open, file times before 1980 or to the second;
- 4 fail on other systems too, or are expected to fail and do not;
- one of the allocation profiler (functions with `&rest`) was not looked
  into.

SBCL's 53 tests that are shell scripts need a Unix shell and are not run.
