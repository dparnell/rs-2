# A modern 64-bit browser: Servo

An investigation (2026-12-19) into running a current web engine as a native
64-bit rs2 program. **Recommendation: port Servo.** All six stages are done:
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
6. **JavaScript as a part of the system** (done; asked for on 2026-12-19).
   SpiderMonkey is a system DLL, JSENGINE.DLL, with a C interface for any
   64-bit program. WEB64 uses it instead of an engine of its own. JS64 and
   PMJS64 run programs in JavaScript that call DLLs; web pages cannot. See
   [JAVASCRIPT.md](JAVASCRIPT.md).

## SpiderMonkey

`userland-std/servo` is a cargo workspace of its own (its ICU crates are
other versions than WebRS2's). It builds the `mozjs` crate that Servo 0.9.0
uses, from its own copy of Mozilla's source, with no change to it:

```text
userland-std/servo/dyn.sh jsengine
```

It needs clang, python3 (3.14 was used; 3.15 is not tried) and rustup's
llvm-tools. `cargo.sh` gives bindgen our headers, `userland-std/bin` has the
`ld.lld`, `readelf` and `objcopy` that SpiderMonkey's configure looks for,
and `rustc.sh` keeps our linker flags away from tools built for the Mac.

In stage 3 it was linked into JS64; since stage 6 it is JSENGINE.DLL
([JAVASCRIPT.md](JAVASCRIPT.md)), and JS64 a small program on it. Measured in
stage 3, with the JIT and without it (33 MB instead of 42):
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
PAGE64 URL-or-file OUT.PNG [--size WxH] [--wait SECONDS] [--ca FILE] [--until TITLE] [--before FILE] [--eval SCRIPT] [--profile DIR] [--camera YES|NO] [--log]
```

In a VM, with the program (copied as PAGE64.EXE) and the page in a folder of
the Mac; `--virtio-net` for pages from the network:

```text
cargo xtask run --headless --mem 6G --virtio-net --virtfs FOLDER --init "F:\PAGE64.EXE F:\PAGE\TEST.HTM F:\OUT.PNG"
```

`--until` waits for a title, which a test page sets when it is done; `--before`
runs a script in each page before the page's own (pages with frames never
finish loading with it: for tests of single pages only). `--camera` answers
when a page asks for the camera (no, if it is not given).

The crates of Servo that we change are in `patches/` (`cargo.sh` applies them
into `target/patched`; `mkpatch.sh NAME-VERSION` writes a patch anew from
there). What is ours:

- **Drawing** (`page64/src/gl.rs`): a `RenderingContext` on rs2's EGL.DLL
  (Mesa, llvmpipe), OpenGL 3.2 core into a framebuffer object. Surfman is
  used for WebGL only (below).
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
(no times have been taken on a real machine): Servo has started after 1.0 s and the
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
userland-std/servo/web64.sh [--offline]     builds target/web64/WEB64.EXE and JSENGINE.DLL
WEB64 [URL-or-file] [--profile DIR] [--ca FILE] [--log]
```

**Shipping.** xtask puts WEB64.EXE (73 MB) and JSENGINE.DLL (45 MB), if they
are in `target/web64`, in the root of the live ISO beside C.IMG (C:, a disk in
memory, has no room for them) and on disks of `disk --system` in `OS2\APPS`
and `RS2\DLL64`. The installer copies them there from the disc, also when it
updates. An ISO built
without it has WebRS2 alone; `cargo xtask iso --complete` fails instead when
WEB64, EGL.DLL, VULKAN.DLL or Ombrine ([GO.md](GO.md)) is missing.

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

**Scroll bars.** Servo draws none, so WEB64 does (`scrollers.rs`). The page's
own are PM scroll bars to the right of it and below it. Elements inside it
that scroll get bars drawn over Servo's picture at the right and bottom edges
of their padding box, as with overlay scroll bars. WEB64 handles their mouse
input itself: dragging the thumb, clicking the track to move a page, and
showing a darker thumb under the mouse. Either kind follows CSS:
`overflow: scroll` always shows a bar, without a thumb if there is nothing to
scroll. `auto` shows one when the content is bigger than the box. `hidden`,
`clip` and `visible` never do. `scrollbar-width: none` hides it, `thin` makes
it narrower, and `scrollbar-color` colours it (Stylo's
`layout.css.scrollbar-styling.enabled` is switched on for these). The
page's overflow is the root element's, or the body's when the root's is
`visible`.

After each frame a script asks the page where everything is. It leaves out
bars cut off by boxes that clip, and bars under another element (tested at
one point of each bar). Finding the elements that may scroll means reading
every element's style. On Wikipedia that takes 1.1 s in QEMU, so it runs in
25 ms slices. It runs again only when a MutationObserver reports a change or
the window has another size, and at most every 2 s. A new scrolling element
can therefore take a few seconds to get its bar. Not covered: elements in
frames, overflow that changes on `:hover` alone, and arrows at the ends of
the bars drawn over the page. PM scroll bars have 16-bit numbers, so on long
pages the page's own bar moves in steps of a few pixels.

**Buttons.** The toolbar's buttons are windows of WEB64's own
(`buttons.rs`). Their icons (`icons.rs`) are drawn smoothed, pixel by pixel,
with a shaded field under the mouse and while pressed.

**Memory.** A page takes 50 to 200 MB, and Servo keeps the last 20 of each tab
alive for going back; WEB64 keeps 0 to 5, by the machine's memory
(`pages_kept`), and loads older ones again. Measured in QEMU with 1 GB: the
BBC's, YouTube's, GitHub's, Reddit's, the Guardian's and Wikipedia's pages one
after the other leave 130 to 250 MB free. On an installed system idle memory
goes to the swap file (ARCHITECTURE.md, "Swapping"): with 640 MB the BBC's,
YouTube's and the Guardian's pages are open in three tabs. The live system has
none: when memory is used up there, the program that touches the next page ends
with SYS3175, the log says "out of memory", and starting a program fails with
SYS0008.

**What it keeps** (cookies, stores of sites, settings, the cache) is in the
folder `WEB64` beside the program, or the one `WEB64PROFILE` names. The names
in it are long, so on a live system, where C: is FAT, nothing is kept: the
stores are in memory. Servo would write logins down as plain text; WEB64
deletes that file at its start and end.

**Changes to Servo** (`userland-std/servo/patches`, applied by `cargo.sh`):
a drop-down list closes when it loses the focus; tooltips show `title`, not
only images' `alt`; without a folder for long names stores are in memory; a
checked box has its mark (drawn: rs2's fonts have no check mark); the outline
of an element pointed at in the developer tools is shown (Servo dropped it at
the first box that was another element's); and what the developer tools ask of
pages (`devtools/debugger.js`, put into servo-script).

**Bookmarks.** The star beside the address, or Ctrl+D, makes the page a
bookmark, with a name and, if wanted, a folder; on a page that is one it
offers to edit or remove it. The button next to it has the bookmarks, folders
as submenus (30 of each, the rest on the page of all). Ctrl+Shift+O shows that
page, to edit and remove, import and export. They are in `BOOKMARK.HTM`, in
the bookmark file format that other browsers import and export; folders in
folders of an imported file become one, "outer / inner". The name fits FAT, so
bookmarks are kept in the folder `WEB64` also where the rest is not. If no
drive can be written, as for a browser started from the CD, they last until it
ends; `WEB64PROFILE` can name a folder on another drive. The page's links have
a random word in them that web pages do not know, so those cannot change
anything (`bookmarks.rs`, and "Bookmarks" in `main.rs`).

**History.** Ctrl+H shows the pages visited, the newest first, each once a
day, 300 at a time, with a field that looks for words in titles and addresses.
They are in `HISTORY.TXT` beside the bookmarks (on FAT, too), a line of text
for each visit, for 90 days and at most 5000 visits. User names and passwords
in addresses are left out. A page can be removed for a day, or all cleared
there or with "Clear browsing data" (`history.rs`, and "History" in
`main.rs`).

### Developer tools

| Keys | |
| --- | --- |
| F12, Ctrl+Shift+I | open and close the tools |
| Ctrl+Shift+J | the JavaScript console |
| Ctrl+Shift+C | pick an element with the mouse (Esc: do not) |
| Ctrl+U | the page's source |
| F8, F10, F11, Shift+F11 | in the tools, while a page is stopped: go on, step over, in, out |

They are in the main menu, too, and the menu of the right mouse button has
"Inspect" and "View page source". The tools are below the page:

- **Elements**: the tree with shadow roots; attributes, HTML and styles can be
  changed, declarations switched off; computed styles, the box, event
  listeners; search by selector or text; the page in dark or light colours.
- **Console**: messages (those from before the tools were opened, too, as
  text), errors with a link to their line, objects that open, and a line for
  JavaScript: `$0` is the chosen element, `$_` the last result, Tab completes.
  While a page is stopped the line sees the function's variables.
- **Sources**: breakpoints (Ctrl+click: with a condition), stop on
  exceptions, steps, the call stack and variables.
- **Network**: requests with headers, what was sent, the answer, times, "Copy
  as cURL". Bodies are kept only while the tools are open, 1 MB of each.
- **Storage**: cookies, local and session storage, which can be changed.

A list chooses the document where a page has frames.

How it works: Servo's `devtools` feature is on, but its crate
`servo-devtools`, a server for Firefox's tools, is replaced by ours
(`userland-std/servo/devtools`): it gathers the news of pages and asks them
questions, in JSON, within the process. The panel (`web64/tools`) is a web page
in a second web view, which a page cannot reach; `web64/src/tools.rs` carries
messages between the two. Servo's preference `devtools_server_enabled` stands
for "the tools are open": while they are closed a page takes no more memory
than without them (181 MB against 180 MB measured); open, about 90 MB more.
The first time, the panel takes some seconds more in QEMU, for its shaders.

Not done: break on DOM changes or requests, source maps, a profiler, editing
scripts, the browser's own style rules in the list of styles, debugging
workers. A page that was gone back to shows its HTML source only after a
reload.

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

- it works on a real machine (a Surface, from the live USB stick,
  2026-12-24), but its speed there has not been measured, and there is no 3D
  hardware under the browser
- Arabic, Chinese, Japanese and Korean text shows boxes: rs2 has no fonts
  for them
- printing; encrypted video; whole films on YouTube, and sites behind
  Cloudflare's check ("Film and sound")
- a style sheet within a shadow tree is sometimes left out when a page is the
  first one loaded (seen before the developer tools, too); a reload shows it
- Servo itself does not do CSS masks: Wikipedia's icons are black squares
- logins and passwords are asked for again at each start

## WebGL

WebGL 1 and 2 are Servo's `webgl` feature. Its surfman (patched) makes contexts
on Mesa's surfaceless platform; a canvas's picture is a texture that the
window's context sees through an EGLImage (GPU.md). Checked with a page like
Shadertoy's shaders: a ray marcher in GLSL ES 3.00 that keeps its state in
float framebuffers. Without 3D hardware the processor draws: under QEMU's
emulation 0.4 frames a second.

## Film and sound

Servo plays media with GStreamer, or not at all. rs2 has a third way:

- **MEDIA64.DLL** (`userland64/ffmpeg`, MEDIA64.md): FFmpeg's decoders. It is
  loaded when a page first asks what can be played; without it nothing can.
- **`servo/media`** takes the place of the crate `servo-media-dummy`: files over
  HTTP with ranges, the player (one thread each for pictures, sound and the
  whole; the sound device is the clock), WebAudio's output and
  `decodeAudioData`. The sound goes to the kernel's mixer (RS2API 300-308);
  without a sound card a clock stands in for it. WebAudio keeps 150 ms written ahead:
  it must be more than the 100 ms the kernel mixes ahead, or the sound has gaps
  and `currentTime` is slow.
- **`servo/mse`**: Media Source Extensions' data: the MP4 and WebM parsers, and
  the buffers with their ranges, removal, quota and changes of quality. It
  depends on nothing: `mse/test.sh` runs its tests on the Mac against
  ffprobe's list of frames. The classes MediaSource, SourceBuffer and
  SourceBufferList are in servo-script's patch, their interfaces in
  servo-script-bindings'. The element hands its source to the player through
  `mse::with_source`, since Servo's interface has no place for it.

Played: H.264, VP8, VP9 (AAC, Opus, Vorbis, MP3, FLAC) in MP4 and WebM. AV1 and
HEVC are refused, so that sites send something the processor can keep up with.

Checked in QEMU: MP4 and WebM files and MediaSource (a buffer that runs dry and
goes on, seeking into a gap that is filled later, remove, abort,
`timestampOffset`, damaged data, `srcObject`, detaching); a 440 Hz tone, from a
film and from WebAudio, in the emulated card's recording. Not done:
`SourceBuffer.audioTracks` and `videoTracks` are empty lists, encrypted media
(EME), MediaSource in workers, recording.

**YouTube** works for the first minute of each film: pages, comments, icons and
the player, at the right speed even under emulation. Then YouTube's media
server wants the result of its check for robots ("attestation"; part 58 of its
answers goes from status 2 to 3) and sends nothing more; the player says
"Something went wrong". Its script for that runs here without an error that a
page could see. rs2 does not try to get around such checks.

**shadertoy.com** answers with Cloudflare's "Performing security verification"
page, also for its /embed/ addresses, and stays there.

## Cameras

A page can show a webcam: `navigator.mediaDevices.getUserMedia({ video: ... })`
gives a stream for a `<video>`'s `srcObject`, which a canvas can read.
`enumerateDevices`, `devicechange`, `applyConstraints`, clones of tracks,
`enabled` and the permission `camera` of `navigator.permissions` work too.
There are no microphones: a page that asks for sound gets `NotFoundError`, also
when it asks for a picture with it.

**Who may.** WEB64 asks the first time a site wants the camera, naming the
site; "No" is the default.

| Answer | For whom | How long |
|--------|----------|----------|
| Yes | the site (scheme, host and port) | until the browser ends, browsing data are cleared or the user switches the camera off |
| No, or switched off | the page | until it is loaded again |

A file has no site, so its answer is for that page alone. Only pages from https,
localhost and files have `navigator.mediaDevices`. Frames may use the camera if
they and all pages around them are of one site; others are refused (the
attribute `allow` is not looked at). Until it may use one, a page sees that there
is a camera, but not its name. Each site knows a camera by another `deviceId`,
made with a secret in `settings.txt`; "Clear browsing data" makes a new one.

**What shows that it is on.** A red camera in the toolbar, whose menu switches it
off, "(Camera on)" in the title, a red square in the page's tab and, in full
screen, a red sign at the corner. The camera goes off when the page stops its
last track, is left, or its tab or the browser is closed. If the browser
crashes, the driver does it after 3 seconds.

**How.** `servo/capture` has the cameras that are on, the choice of a mode, and
the rights. Each camera has a thread that takes pictures from `\DEV\CAMERA$`
([CAMERA.md](CAMERA.md)). Where no mode has the size or rate that a page insists
on, it cuts, scales or leaves pictures out. `servo/media` plays them like a
film; the classes are in servo-script's patch. `capture/test.sh` runs its tests on the
Mac, with made-up cameras. Servo had `getUserMedia` only as a part of WebRTC,
switched off, without asking anyone.

Servo queues every picture it gets. Under emulation a picture takes longer to draw
than the camera needs for the next, so the page fell behind by a minute and the
window no longer answered. Now a picture is left out while the one before it
waits to be drawn (`InFlight` in `media/src/player.rs`), and WEB64 handles keys,
the mouse and painting before Servo's turn (`others_first`).

**Checked** in QEMU with the emulated camera (`cargo xtask run --usb-camera`),
no real one:

```text
PAGE64 F:\CAMERA.HTM F:\OUT.PNG --camera yes --until DONE       tests/camera/camera.htm, 36 checks
PAGE64 file:///F:/CAMERA.HTM?no F:\OUT.PNG --until DONE         the user refuses
PAGE64 file:///F:/CAMERA.HTM?none F:\OUT.PNG --until DONE       no camera is there
```

`site.htm` checks frames of the same and of another site, over https; `show.htm` is for
WEB64 by hand: the question, both answers, the menu, full screen, following a
link, closing the tab and the browser, unplugging the camera and plugging it in
again while it is on. 640x480 came at 12 to 17 pictures a second in WEB64 there.

**Not done:** `MediaRecorder`, `ImageCapture`, a canvas's `captureStream`, the camera's
brightness and so on as constraints, tracks added to a stream that is shown
already, and choosing between several cameras in the question (the page
chooses, with `deviceId`).

**Video calls** need WebRTC, which Servo leaves to a backend that rs2 has not
(`RTCPeerConnection` stays hidden, so that sites can tell). It would take: ICE with
STUN and TURN over UDP, DTLS and SRTP, RTP and RTCP with control of the rate, SDP,
an *encoder* for H.264 or VP8 (MEDIA64.DLL only decodes) and one for Opus,
and for sound a microphone in `getUserMedia`: rs2 records sound already
([MMPM.md](MMPM.md)), but not for the browser, and echoes would have to be cancelled.

## Sources

- Servo: <https://github.com/servo/servo>,
  <https://servo.org/blog/2026/12/11/servo-0.9.0-release/>
- SpiderMonkey for Servo: <https://github.com/servo/mozjs>
- Ladybird: <https://github.com/LadybirdBrowser/ladybird> (read at 3a72928c;
  `Documentation/ProcessArchitecture.md`, `vcpkg.json`)
