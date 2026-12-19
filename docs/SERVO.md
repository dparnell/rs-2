# A modern 64-bit browser: Servo

An investigation (2026-12-19) into running a current web engine as a native
64-bit rs2 program. **Recommendation: port Servo.** Nothing has run on rs2
yet; what was tested is below, apart from what was only read.

Where rs2 is today: WebRS2 ([BROWSER.md](BROWSER.md)) is our own 32-bit
engine and lacks much of the web platform. QtWebEngine runs as a 32-bit OS/2
program, but is Chromium 83, from 2020.

## The engines

| Engine | Verdict |
| --- | --- |
| **Servo 0.9.0** (Rust, SpiderMonkey) | Best fit. An embeddable crate; runs in one process; the JIT is optional; draws through OpenGL 3.2 or ES 3.0, which Mesa gives us; builds for the target triple rs2's std programs already use |
| **Ladybird** (C++23 and Rust, alpha since November 2026) | Later, perhaps. No single-process mode: Hub, UI, Compositor, WebContent, RequestServer and others, joined by socketpairs that pass handles, with shared memory passed as descriptors. Its only UI is Qt 6, and it needs Skia, ICU, ffmpeg, curl, OpenSSL and more. In its favour: CPU painting can be forced, the JIT can be left out, and a Windows port already separates out handles and IPC. Takes no pull requests from outsiders |
| WebKit, Chromium, Firefox | Not examined in depth. All are far larger C++ ports with several processes |

Servo is not finished either. Its 0.9.0 notes say Google Docs loads only with
experimental features switched on, and Cloudflare's challenge does not pass.

## What was tested

A small embedder (load a URL, draw with `SoftwareRenderingContext`, save a
PNG) was built on the Mac for `x86_64-unknown-linux-gnu` with rs2's 64-bit C
and C++ headers. Features: `bundled` and `js_jit`, ring for TLS, no WebGL,
WebGPU, media or multiprocess. ipc-channel had `force-inprocess`.

- All of Servo compiled without a source change, about 750 crates in the lock
  file. The C and C++ parts (SQLite, FreeType, the font sanitizer, ring)
  needed only stub `nl_types.h`, `arpa/inet.h` and `netinet/in.h`, and
  `HAVE_MREMAP=0`.
- It linked, with missing symbols allowed: 113 MB of code and read-only data.
- SpiderMonkey was Servo's prebuilt Linux archive, so its C++ was **not**
  compiled with rs2's headers.

Compared with what rs2libc defines, the program lacks 105 C functions:

| Missing from rs2libc | Number | What to do |
| --- | --- | --- |
| stdio, pthread conditions and mutex attributes, string, `qsort`, `setjmp`... | 64 | LIBC64 has them |
| fontconfig (`Fc*`) | 16 | a font list of our own over the PSFONTS TrueType files |
| glibc's checked calls (`__memcpy_chk`...) | 9 | go away when SpiderMonkey is built from source |
| `epoll_*`, `eventfd` | 4 | mio has build switches for `poll` and a pipe |
| the rest (`prctl`, `mallinfo`, `sched_setaffinity`...) | 12 | small; some are weak and optional |

(Counted before stage 2. After it 22 are missing besides fontconfig's: the
checked calls, `epoll_*` and `eventfd`, and a few like `statx`, `mallinfo`,
`pidfd_*` and names only the probe's headers used.)

It also lacks 52 C++ runtime symbols. 29 are in rs2's libc++; most of the
others are libstdc++'s, wanted by the prebuilt SpiderMonkey.

## What linking does not show

Found by reading rs2's source; these are the real work:

1. **One C library.** Done (stages 2 and 3). rs2libc
   has glibc's structure layouts and LIBC64 its own, and both define
   `malloc` and `open`. C and C++ in std programs now have headers with
   rs2libc's layouts, the functions it lacked, and a libc++ built on it
   (docs/STD64.md, "C and C++").
2. **mmap.** Done (stage 1). SpiderMonkey reserves address space (2044 MB
   for the JIT), commits parts of it with `MAP_FIXED`, and unmaps the ends
   of a mapping to align it; rs2libc's `mmap`, `munmap`, `mprotect` and
   `madvise` now work on any range of pages above 4 GB, through kernel
   calls of their own (docs/API64.md, "Ranges of pages").
3. **Page protection in the kernel.** Done: access is kept per page in the
   64-bit arena, "none" included.
4. **Waiting on pipes.** Done: `poll` waits for pipes and sockets together,
   and pipes can be non-blocking, which is what mio's `poll` and pipe waker
   need. mio itself has not been run.
5. **The window.** Servo's GL layer (surfman) has a Mesa surfaceless backend,
   which rs2's EGL.DLL may serve. A PM shell has to show the frames and
   pass on mouse, keyboard, clipboard and cursor.

Not looked into: speed under llvmpipe (no measurements exist), and sound and
video (Servo uses GStreamer). Servo's project measured about 1.1 GB on
average, 1.3 GB at peak, for Speedometer 3.1 on a laptop.

## Stages

Each ends in something that can be checked under QEMU.

1. **Memory and polling** (done): items 2-4, checked by STDTST64's sections
   `mapping` and `pipes`. Useful to every std program.
2. **C++ in std programs** (done): item 1, checked by STDCXX64: C++ throws
   and catches, exceptions pass through Rust's frames and panics through
   C++'s, and libc++'s tests run in a std program.
3. **SpiderMonkey alone** (done): built from source, with the JIT and
   without, running scripts in a console program, JS64; see below.
4. **Servo without a window**: the embedder above writes the PNG of a local
   page, then of an HTTPS one.
5. **The browser**: a PM program with an address bar, tabs, input, clipboard
   and downloads, as a WPUrl object's browser on 64-bit machines. WebRS2
   stays for 32-bit ones.

Stage 3 was the riskiest; what is left is larger but better known.

## SpiderMonkey

`userland-std/servo` is a cargo workspace of its own (its ICU crates are
other versions than WebRS2's). It builds the `mozjs` crate that Servo 0.9.0
uses, from its own copy of Mozilla's source, with no change to it:

```text
userland-std/servo/cargo.sh build --release -p js64
userland-std/servo/cargo.sh build --release -p js64 --no-default-features   (no JIT)
```

It needs clang, python3 (3.14 was used; 3.15 is not tried) and rustup's
llvm-tools. `cargo.sh` gives bindgen our headers, `userland-std/bin` has the
`ld.lld`, `readelf` and `objcopy` that SpiderMonkey's configure looks for,
and `rustc.sh` keeps our linker flags away from tools built for the Mac.

JS64 is a JavaScript shell: `JS64` alone has a prompt, `JS64 file.js
[arguments]` and `JS64 -e code` run scripts. It is 42 MB (33 MB without the
JIT), so it is not on rs2's images; a folder of the Mac serves:

```text
cargo xtask run --headless --mem 6G --virtfs FOLDER --init "F:\JS64.EXE --test"
```

`--test` makes 60 checks (56 without the JIT): the language, Unicode and
`Intl`, promises, garbage collection, errors and stack overflow, stopping a
script that runs forever, runtimes in several threads, and WebAssembly with
its traps. All pass, also four runs one after another with 4 processors.
`--bench`, in milliseconds, in QEMU:

| | no JIT | JIT |
| --- | --- | --- |
| integers, 10 million rounds | 8560 | 84 |
| floating point, 10 million | 3072 | 91 |
| `fib(27)` | 723 | 32 |
| objects, 1 million | 1110 | 49 |
| strings, 1 million | 1249 | 563 |
| sort, 200,000 | 388 | 119 |
| regular expression | 344 | 96 |
| JSON | 291 | 152 |

What it needed besides headers: faults as signals (WebAssembly finds
accesses outside its memory by them; docs/STD64.md, "Signals"), the floating
point registers in 64-bit exception contexts, and a random value for
`-fstack-protector`. WebAssembly does not work without the JIT.

The test's files are in `work/servo` (not in git): `probe/` the embedder,
`probe-cc.sh`, `probe-cxx.sh` and `ld/ld.lld` the tools, `miss.sh` the symbol
comparison.

## Sources

- Servo: <https://github.com/servo/servo>,
  <https://servo.org/blog/2026/12/11/servo-0.9.0-release/>
- SpiderMonkey for Servo: <https://github.com/servo/mozjs>
- Ladybird: <https://github.com/LadybirdBrowser/ladybird> (read at 3a72928c;
  `Documentation/ProcessArchitecture.md`, `vcpkg.json`)
