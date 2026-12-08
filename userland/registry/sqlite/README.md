# SQLite in REGISTRY.DLL

- `sqlite3.c`, `sqlite3.h`: the SQLite 3.53.2 amalgamation, unchanged
  (public domain, https://sqlite.org; the copy bundled with the
  `libsqlite3-sys` 0.38.1 crate).
- `rs2.c`: the C library functions SQLite needs that the Rust side does
  not provide, and the `rs2` VFS (OS/2 file calls; os_win.c's locking
  over DosSetFileLocks; journals named `X.JNL`).
- `include/`: the few headers SQLite includes, for a freestanding build.
- `flags.txt`: the compile-time options (`SQLITE_OS_OTHER`, no threads,
  no WAL, temporary storage in memory, ...).

`build.rs` compiles them with clang for i686 and links them into the DLL.
