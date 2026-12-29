# Common Lisp

Steel Bank Common Lisp 2.6.11 (SBCL), a compiler with an interactive prompt,
is on the developer disk in `\sbcl`. It is the project's own release for
64-bit Windows, unchanged: it runs on rs2's Win64 layer
([WIN64.md](WIN64.md)).

    sbcl                           the prompt; (exit) leaves it
    sbcl --script hello.lisp a b   runs a program
    sbcl --script build.lisp       makes HELLO.EXE (samples\lisp)

At the prompt an error opens the debugger; the number beside `ABORT` goes
back. Threads, `run-program`, sockets, ASDF (`(require :asdf)`) and SBCL's
other modules are there.

## A Windows program

- It calls Windows DLLs with `load-shared-object` and
  `define-alien-routine`; `samples\lisp\winhello.lisp` opens a window so.
  **OS/2's DLLs and Presentation Manager are out of its reach**: the other
  languages on the disk have those.
- The home directory, where it looks for `.sbclrc`, is `%HOME%`, else
  `%USERPROFILE%`, else the Windows directory (`C:\WIN32`). ASDF puts what
  it compiles in `%LOCALAPPDATA%`, which rs2 sets for Windows programs.
- The heap is 8 GB of addresses; `--dynamic-space-size 1GB` makes it less.
  Memory is used only as it fills.
- `(/ 1d0 0d0)` gives infinity in QEMU without hardware virtualization; it
  should be an error. Not checked on a real processor.
- Not tried: Quicklisp, network connections.

## Putting it on the disk

    userland64/sbcl/build.sh       downloads, checks, unpacks: target/sbcl
    tests/lang64/lisp.sh           runs it on rs2 in QEMU
