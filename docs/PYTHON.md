# Python

CPython 3.15.3 on rs2, 64-bit, on the developer disk in `\python`. All of
the interpreter and its extension modules are in `PYTH315.DLL`.

    python hello.py                a program
    python                         the prompt
    pythonw pmhello.py             without a console: Presentation Manager
    python -m pip install requests packages from PyPI (made of Python code)
    python -m venv \env            an environment: \env\bin\activate.cmd

`sys.platform` is `rs2`, `os.name` is `posix`; paths are OS/2's (`os.sep`
is `\`, drives, any case), and text files have CR LF.

## OS/2's functions: `os2`

The module `os2` (`\python\lib\python3.15\os2.py`) has the DLLs
`DOSCALLS`, `PMWIN` and `PMGPI` as objects, `Dll(name)` for others, and
structures and constants of the toolkit:

    import os2
    info = (os2.ULONG * 1)()
    os2.DOSCALLS.DosQuerySysInfo(os2.QSV_BOOT_DRIVE, os2.QSV_BOOT_DRIVE, info, 4)

Most of OS/2's calls take no addresses above 4 GB, where Python's objects
are. `os2` copies strings, structures and arrays below for the call, and
back after it. What the system keeps (a buffer it fills later) has to be
made with `os2.low()`. `os2.wndproc` makes a window procedure of a Python
function; `pmhello.py` among the samples is a complete program. Plain
`ctypes` works as well (`ctypes.CDLL("LIBC64")`), without the copying.

## What is different

- `subprocess` starts programs with DosExecPgm; `preexec_fn` and sessions
  are not supported. `shell=True` is CMD.EXE. A list is quoted as C
  programs split it. `.CMD` files can be started too.
- There is no `fork`: `multiprocessing` and `ProcessPoolExecutor` do not
  work. Threads, `ThreadPoolExecutor` and `asyncio` do.
- Ctrl+C raises KeyboardInterrupt, also in waits, and
  `os.kill(pid, SIGINT)` does so in another process. SIGALRM never comes.
- No symbolic or hard links, owners or modes other than read-only. A file
  that is open cannot be deleted.
- Not there: `curses`, `readline`, `tkinter`, `turtle`, IDLE, `grp`,
  `compression.zstd`. `decimal` is the one written in Python.
- `pip` installs packages of Python code. Packages with C code have to be
  built with the cross compiler, as `.pyd` DLLs that import PYTH315.
- `~` is `%HOME%`, else `\python\home`. Certificates for HTTPS are in
  `\python\lib\python3.15\cacert.pem`; a `cacert.pem` in `%ETC%` goes
  first.
- SQLite has no WAL mode. Its locks are those of the file system, also
  between programs.

## Building it

    userland64/python/build.sh     downloads, patches, builds: target/python64
    tests/lang64/python.sh         runs it on rs2 in QEMU

It needs a Python 3.15 on the building machine (`$PYTHON`). `deps.sh`
builds zlib, bzip2, xz, SQLite, libffi and OpenSSL; `rs2.patch` is the
change to CPython. CPython's own tests are not on the disk; run on rs2, what fails in them
was looked at: nearly all of it is Unix's own (the list above, file times
before 1980, CPython's internal test modules).
