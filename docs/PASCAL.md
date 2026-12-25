# Free Pascal

Free Pascal 3.2.4 on rs2: the project's own OS/2 release, unchanged. The
compiler is a 32-bit program and makes 32-bit OS/2 programs, which run on
OS/2 as well. It is on the developer disk, in `\fpc`.

    fpc hello.pas                  hello.exe
    fpc -O2 -XX -CX prog.pas       optimized, with smart linking
    fpc -Sd prog.pas               Delphi's language (-So: Turbo Pascal 7)

The units include `DosCalls` (the kernel), `PMWin`, `PMGpi`, `PMShl`, ...
(Presentation Manager), `SysUtils` and `Classes`, and the packages of the
release in `\fpc\units\os2`.

## Settings

- `PATH` has `\fpc\bin\os2`, `LIBPATH` has `\fpc\dll` (LIBC066.DLL, for the
  assembler), and `FPCDIR` names the directory `\fpc`: `fpc.cfg` finds the
  packages' units with it. The installer of the developer disk sets them.
- make, cp, rm, touch and GDB of the release are left out: in `PATH` they
  would get in the way of others.

## Notes

- A program made with `{$APPTYPE GUI}` is a Presentation Manager program;
  `pmhello.pas` among the samples is one.
- A program that uses `PMWin` or `PMGpi` imports every function of these
  units, also with smart linking. rs2's PMWIN.DLL, PMGPI.DLL and PMPIC.DLL
  have them all, though a few only as calls that fail (docs/PM.md).
- `ExecuteProcess` of `SysUtils` starts a program in a session of its own
  if its type differs from the caller's; in a full-screen session the
  compiler therefore cannot get the exit codes of its assembler and linker.
  Use it in a window.

## Building it

    userland64/fpc/build.sh        downloads, checks, unpacks: target/fpc
    tests/lang64/pascal.sh         runs it on rs2 in QEMU
