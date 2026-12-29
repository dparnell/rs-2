rs2 developer disk

Languages that run on rs2: C and C++ (clang), Rust (rustc, cargo), Go, Zig,
Fortran (flang), Python and Lua make 64-bit OS/2 programs, Free Pascal 32-bit
ones, Common Lisp (SBCL) 64-bit Windows ones. With C and Rust rs2 itself can
be built. GNU Emacs is there to write them.

To install, with rs2 running from an HPFS or JFS disk:

  SETUP.EXE     on the desktop
  INSTALL.EXE   at a command prompt (INSTALL /? lists its options)

rs2's sources are optional: SETUP has a check box for them and INSTALL asks
(INSTALL /SOURCE, INSTALL /NOSOURCE).

Both unpack SDK.ZIP (and SOURCE.ZIP, the sources) into a directory, C:\RS2DEV
unless you choose another, and add it to PATH and LIBPATH in CONFIG.SYS, with
CARGO_HOME, TMPDIR, GOPATH, GOCACHE, GOENV, ZIG_GLOBAL_CACHE_DIR and FPCDIR.
The old CONFIG.SYS is kept as CONFIG.DEV. Then read README.TXT in that
directory.

The computer needs 4 GB of memory or more, 8 GB to build rs2.

The programs are those of the LLVM, Rust, Go, Zig, Python, Lua, Free Pascal,
SBCL and GNU Emacs projects, under their own licences (the directory
"licenses" after the installation).
