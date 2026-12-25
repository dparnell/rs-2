# Fortran

Flang 21.1.8, LLVM's Fortran compiler, for rs2: `FLANG.EXE` runs on rs2 and
makes 64-bit programs. It is on the developer disk, in `\sdk\bin` beside
clang, whose linker and C library it uses.

    flang -O2 hello.f90 -o HELLO.EXE
    flang old.f -o OLD.EXE                 fixed form (FORTRAN 77)
    flang -c part.f90                      an object file; clang links it too
    flang -shared lib.f90 -o LIB.DLL

It knows Fortran 2018, most of it, and OpenACC and OpenMP only as far as
checking them: there is no OpenMP library for rs2. `REAL(16)` is not there.

## OS/2's functions

A function of a DLL is declared with `bind(C)`, its name the module's name, a
dot, and the function's name or number:

    integer(c_int) function DosQuerySysInfo(first, last, buf, size) &
        bind(C, name="DOSCALLS.348")

A program is a Presentation Manager program if it defines the variable
`RS2_APPTYPE` as 3; the sample `pmhello.f90` does, and has the declarations a
window needs. Window procedures are `recursive ... bind(C)` functions, passed
with `c_funloc`.

## Building it

    userland64/llvm/build.sh       clang and lld (docs/SELF-HOSTING.md)
    userland64/flang/build.sh      Flang and its runtime library: target/flang64
    tests/lang64/fortran.sh        compiles and runs the samples on rs2 in QEMU

The second builds LLVM, MLIR and Flang twice, for this computer (its Flang
makes the language's modules) and for rs2. `userland64/flang/rs2.patch` has
three changes: the runtime library on the linker's command line, the names
with a dot, and where the C library declares `environ`.
