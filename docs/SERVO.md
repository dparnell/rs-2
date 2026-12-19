# A modern 64-bit browser: Servo

An investigation (2026-12-19) into running a current web engine as a native
64-bit rs2 program. **Recommendation: port Servo.** Stages 1 to 5 are done:
WEB64 ("WEB64" below) is a PM browser on Servo, and rs2's standard browser.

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

## What was tested first, on the Mac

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
   need. mio runs so.
5. **The window.** Servo's GL layer (surfman) wants Wayland here, so PAGE64
   brings its own rendering context on rs2's EGL.DLL (stage 4), and WEB64
   shows the frames and passes on mouse, keyboard, clipboard and cursor
   (stage 5).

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
4. **Servo without a window** (done): PAGE64 writes the PNG of a local page
   and of HTTPS ones; see below.
5. **The browser** (done): WEB64, a PM program with an address bar, tabs,
   input, clipboard and downloads, and a WPUrl object's browser. It ships
   with rs2 as the standard browser (decided 2026-12-19): in the ISO's own
   file system beside the boot image, and put on the disk by the installer;
   see below. WebRS2 stays for machines with little memory.
6. **JavaScript as a part of the system** (asked for on 2026-12-19; after
   the browser works). SpiderMonkey as a 64-bit system DLL that ships with
   rs2, for any 64-bit program to run scripts with, and a script host,
   today's JS64, as its command. Outside the browser a script can load DLLs
   and call their functions, so that whole programs, PM ones too, can be
   written in JavaScript. To settle:
   - the DLL's interface: SpiderMonkey's own is C++ and changes with each
     version, so a small C interface of ours in front of it;
   - calls into DLLs: argument and result types, structures and buffers,
     callbacks (window procedures), which thread a call runs on, and
     reaching 32-bit-only DLLs;
   - Web pages never get DLL calls: the host adds them to its own global
     object, the browser's does not have them. Checked by a test;
   - size: about 42 MB with the JIT, 33 MB without. The live ISO, the
     installer and El Torito's 128 MB limit have to be measured with it;
   - the browser uses the same DLL instead of a copy of its own (asked for
     on 2026-12-19).

   Checked by scripts that write a file through DOSCALLS and that show a PM
   window with a window procedure in JavaScript.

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

## PAGE64

`userland-std/servo/page64` loads a page and saves a picture of it:

```text
userland-std/servo/cargo.sh build --release -p page64
PAGE64 URL-or-file OUT.PNG [--size WxH] [--wait SECONDS] [--ca FILE] [--eval SCRIPT] [--profile DIR] [--log]
```

In a VM, with the program (copied as PAGE64.EXE) and the page in a folder of
the Mac; `--virtio-net` for pages from the network:

```text
cargo xtask run --headless --mem 6G --virtio-net --virtfs FOLDER --init "F:\PAGE64.EXE F:\PAGE\TEST.HTM F:\OUT.PNG"
```

Servo's crates are used unchanged. What is ours:

- **Drawing** (`page64/src/gl.rs`): a `RenderingContext` on rs2's EGL.DLL
  (Mesa, llvmpipe), OpenGL 3.2 core into a framebuffer object. Surfman is not
  used, so there is no WebGL yet.
- **Fonts** (`servo/fontconfig`): the 16 fontconfig functions Servo calls,
  over the TrueType fonts in PSFONTS. `bin/pkg-config` and an empty
  `syslib/libfontconfig.a` tell the build that it is there.
- **Root certificates** (`page64/src/roots.rs`): rs2 has no store of them
  and Servo wants one, or a PEM file. PAGE64 writes one into the profile from
  the `webpki-roots` crate (Mozilla's list). One root of the list that may only
  vouch for `.tr` names is left out, as the file cannot say so.
- **The profile**: a temporary folder beside the picture or in TEMP, unless
  `--profile` names one. Its file names are long, so not on FAT.
- rs2libc got `socketpair`, record locks and one `st_ino` for each file
  (docs/STD64.md); it now comes first on the linker's line, since
  SpiderMonkey has its own `getenv` in front of the C library's.

Checked in QEMU: a local page with text in four scripts, grid, shadows,
gradients, SVG, canvas, an image, a style sheet, promises and timers; the
same from an HTTPS server with a certificate authority of its own, given with
`--ca`; without `--ca`, Servo's certificate warning in place of the page; and
https://servo.org/, with its web fonts.

Times, in QEMU with 2 processors, which emulates the processor in software
(real machines have not been tried): Servo has started after 1.0 s and the
local page is loaded after 1.6 s; the first real frame takes 9 to 11 s, nearly
all of it probably llvmpipe compiling WebRender's shaders; after that an
animated page of 1024x768 takes 310 ms a frame. Since stage 5 Mesa keeps
compiled shaders on disk (GPU.md, "Shader cache").

## WEB64

`userland-std/servo/web64` is the browser: address bar, tabs, menus, logins,
downloads and the clipboard on PM, Servo in the page's part. `embed/` holds
what it shares with PAGE64 (the GL context, root certificates, the folder for
temporary files).

```text
userland-std/servo/web64.sh [--offline]     builds target/web64/WEB64.EXE
WEB64 [URL-or-file] [--profile DIR] [--ca FILE] [--log]
```

**Shipping.** xtask puts `target/web64/WEB64.EXE`, if it is there, on the live
ISO as `\WEB64.EXE` beside C.IMG (C:, a disk in memory, has no room for its
110 MB) and on disks of `disk --system` as `OS2\APPS\WEB64.EXE`. The installer
copies it to `OS2\APPS` from the disc, also when it updates. An ISO built
without it has WebRS2 alone; `cargo xtask iso --complete` fails instead when
WEB64, EGL.DLL or VULKAN.DLL is missing.

**GitHub's ISOs** (`.github/workflows/build-iso.yml`): Mesa and the browser
are jobs of their own, whose results are cached by what goes into them; the
ISO's job takes them from the cache, with `--complete`. They run on ARM
machines: rs2's 64-bit programs have the triple of an x86-64 Linux, and on
one, Servo's build scripts could not tell them from programs for the build
machine. `CLANG` (clang-19 there), `HOST_CC`, `HOST_CXX` and `LIBCLANG_PATH`
name the compilers where plain `clang` is too old.

**As the desktop's browser.** A WPUrl object opens, if it names no browser of
its own, `OS2\APPS\WEB64.EXE` on the boot drive, else `\WEB64.EXE` of a disc
or stick if the machine has 1 GB of memory, else WebRS2 (`OS2\APPS\WEB.EXE`).
The desktop has a Web Browser object. With less than 1 GB the installer leaves
WEB64 out. WEB64 running already opens the address in a new tab.

**What it keeps** (cookies, stores of sites, settings, the cache) is in the
folder `WEB64` beside the program, or the one `WEB64PROFILE` names. The names
in it are long, so on a live system, where C: is FAT, nothing is kept: the
stores are in memory. Servo would write logins down as plain text; WEB64
deletes that file at its start and end.

**Changes to Servo** (`userland-std/servo/patches`, applied by `cargo.sh`):
a drop-down list closes when it loses the focus; tooltips show `title`, not
only images' `alt`; without a folder for long names stores are in memory.

**What it needed of rs2**: thread stacks of 64-bit programs above
VIRTUALADDRESSLIMIT (a hundred threads with 8 MB each), Mesa's shader cache,
WinFileDlg and Rs2WinDirectBegin/End for 64-bit programs, `SPTR_RS2_HAND`, a
frame that gives the focus back to the child that had it, and the WarpCenter
behind windows that fill the screen.

Checked in QEMU: from the live CD (1 GB) and from a stick, on an installed
HPFS system and after an update of it; example.com and Wikipedia over HTTPS;
downloads (redirected, chunked, cut off, cancelled, "Save link as"), logins,
tabs, window.open, full screen, zoom, Stop, tooltips, the home page, clearing
the data, cookies and localStorage over a restart. The first start paints
after 14 s, the next after 6 s (the processor is emulated).

Not done:

- no real machine has been tried, and no 3D hardware under the browser
- Arabic, Chinese, Japanese and Korean text shows boxes: rs2 has no fonts
  for them
- IndexedDB (off in Servo 0.9.0), WebGL, video and sound, printing,
  bookmarks and a list of past pages
- Servo itself does not do CSS masks: Wikipedia's icons are black squares
- logins and passwords are asked for again at each start

## Sources

- Servo: <https://github.com/servo/servo>,
  <https://servo.org/blog/2026/12/11/servo-0.9.0-release/>
- SpiderMonkey for Servo: <https://github.com/servo/mozjs>
- Ladybird: <https://github.com/LadybirdBrowser/ladybird> (read at 3a72928c;
  `Documentation/ProcessArchitecture.md`, `vcpkg.json`)
