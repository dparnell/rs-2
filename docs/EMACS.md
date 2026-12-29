# GNU Emacs

GNU Emacs 31.1 for rs2, a 64-bit program with Presentation Manager windows
and a text mode. It is on the developer disk, in `\emacs`
([DEVDISK.md](DEVDISK.md)); SETUP puts it into the Developer folder.

    emacs file.c           in a window
    emacs -nw file.c       in the command prompt (or full screen)
    emacsw                 a window, for icons: no command prompt beside it
    emacs --batch ...      no display at all
    emacsclient file.c     into an Emacs that runs M-x server-start
    etags *.c              an index for M-.

![Emacs with a C program and its Info manuals](images/rs2-emacs.png)

`HOME` is where `.emacs.d` goes; without it that is `\emacs\home`. The first start makes `bin\emacs.pdmp`, the image of the loaded
Lisp that later starts map in; if the directory cannot be written, every
start loads the Lisp files, slowly.

## What works

- Windows: several frames, menus, the tool bar, scroll bars, tooltips,
  dialogs, the file dialog, child frames, full screen, mouse and wheel, the
  clipboard, all colours, TrueType fonts (Emacs draws them itself, from
  `\PSFONTS` and `\emacs\fonts`).
- Text mode: 16 colours, function keys, Alt as Meta, C-g.
- Programs: M-!, M-x compile, M-x shell and grep, with `%COMSPEC%` as the shell;
  batch files are found along PATH too.
- Network streams, the server (TCP on the loopback address, with a key in
  `~/.emacs.d/server`), Lisp threads, Info manuals.

## What is different

- File names have drive letters and may be typed with `\`; they are in the
  process's code page, so names with other characters cannot be opened.
- There are no pseudo-terminals: programs run over pipes, so `M-x term` and
  programs that want a terminal do not work.
- `--daemon` stays in the foreground: `detach emacs --daemon`.
- OS/2 files have no permissions: anyone who can read `~/.emacs.d/server`, for
  example over a shared drive, can read the server's key. It listens on the
  loopback address only.
- Child frames are windows of their own that move with their parent; they
  are not cut off at its border.
- PM menus take the keys while they are open: Esc closes one level.

## What is missing

Emacs is built without GnuTLS (so no https: package archives are read over
http), PNG, JPEG, GIF, TIFF and SVG images, libxml2 (`shr`, `eww`), SQLite,
tree-sitter, native compilation, HarfBuzz (scripts that need shaping are
drawn letter by letter), printing through PM, and drag and drop from the
desktop.

## Building it

    userland64/emacs/build.sh      downloads, checks, patches: target/emacs64
    tests/lang64/emacs.sh          runs it on rs2 in QEMU

`build.sh` builds Emacs for this machine first, since Lisp files are compiled
with an Emacs of the same version. The test also puts the start-up image,
which only rs2 can make, into `target/emacs64`: with it on the developer disk
the first start is as quick as the others.

## The port

`userland64/emacs/rs2.patch`:

- `src/rs2.c`, `lisp/rs2-fns.el`: names, processes (`posix_spawn` and a
  thread that waits for each child), the console, a thread in place of
  SIGALRM, the start-up image. `system-type` is `rs2`; the macros are `RS2`
  and `DOS_FILES`.
- `src/pm_support.c`: the windows. Emacs's code for Haiku (`haikuterm.c`,
  `haikufns.c`, `haikumenu.c`) draws through `haiku_support.h`, and this is
  that interface on PM. A thread of its own has the message queue; Emacs's
  thread sends it functions to run (`on_pm`) and gets events through a queue
  and a byte in a pipe. The PM thread never waits for Emacs, so windows can
  be moved while Lisp runs. A frame's contents are a bitmap of which changed
  parts are copied to the screen. `window-system` is `pm`.
- `src/sfntfont-pm.c`: Emacs's own TrueType renderer (from the Android port)
  with OS/2's font directories.
- `EMACSW.EXE` is `EMACS.EXE` with another program type (`pmtype.py`); a
  second link could not use the same start-up image.

This port is not a part of GNU Emacs, and its project takes no contributions
written with the help of language models, as this one was: keep reports and
patches about it away from the Emacs developers.
