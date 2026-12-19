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

It also lacks 52 C++ runtime symbols. 29 are in rs2's libc++; most of the
others are libstdc++'s, wanted by the prebuilt SpiderMonkey.

## What linking does not show

Found by reading rs2's source; these are the real work:

1. **One C library.** rs2libc has glibc's structure layouts and LIBC64 its
   own, and both define `malloc` and `open`. C++ linked into a std program
   has to use rs2libc: its missing functions, and headers that describe *its*
   layouts (`struct stat`, `pthread_mutex_t`, `FILE`), then libc++ and
   SpiderMonkey built against those.
2. **mmap.** SpiderMonkey reserves address space, commits parts of it with
   `MAP_FIXED`, and unmaps the ends of a mapping to align it. rs2libc's
   `mmap` ignores the address and commits everything, `munmap` of the start
   of a mapping frees all of it, and `mprotect` does nothing. A `PROT_NONE`
   reservation is even committed below 4 GB; the JIT asks for 2044 MB.
3. **Page protection in the kernel.** `set_mem64` (kernel/src/vm64.rs) keeps
   one set of access flags per object: changing some pages changes what every
   page not yet touched will get. JIT code and guard pages need flags per
   page.
4. **Waiting on pipes.** rs2libc's `poll` calls every file and pipe ready, so
   tokio's wake-up pipe would spin. Pipes need real readiness and
   non-blocking reads, or a loopback socket can stand in.
5. **The window.** Servo's GL layer (surfman) has a Mesa surfaceless backend,
   which rs2's EGL.DLL may serve. A PM shell has to show the frames and
   pass on mouse, keyboard, clipboard and cursor.

Not looked into: speed under llvmpipe (no measurements exist), and sound and
video (Servo uses GStreamer). Servo's project measured about 1.1 GB on
average, 1.3 GB at peak, for Speedometer 3.1 on a laptop.

## Stages

Each ends in something that can be checked under QEMU.

1. **Memory and polling**: items 2-4, with STDTST64 checks. Useful to every
   std program.
2. **C++ in std programs**: item 1. Done when a std program calls a C++
   function that throws and catches.
3. **SpiderMonkey alone**: built from source with the JIT off, evaluating
   scripts in a console program; then the JIT on.
4. **Servo without a window**: the embedder above writes the PNG of a local
   page, then of an HTTPS one.
5. **The browser**: a PM program with an address bar, tabs, input, clipboard
   and downloads, as a WPUrl object's browser on 64-bit machines. WebRS2
   stays for 32-bit ones.

The riskiest are 2 and 3. If SpiderMonkey cannot be made to run, the plan
stops there, with stages 1 and 2 still of use.

The test's files are in `work/servo` (not in git): `probe/` the embedder,
`probe-cc.sh`, `probe-cxx.sh` and `ld/ld.lld` the tools, `miss.sh` the symbol
comparison.

## Sources

- Servo: <https://github.com/servo/servo>,
  <https://servo.org/blog/2026/12/11/servo-0.9.0-release/>
- SpiderMonkey for Servo: <https://github.com/servo/mozjs>
- Ladybird: <https://github.com/LadybirdBrowser/ladybird> (read at 3a72928c;
  `Documentation/ProcessArchitecture.md`, `vcpkg.json`)
