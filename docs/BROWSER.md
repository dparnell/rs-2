# Rust's std and rs2's web browser

rs2's own web browser, **WebRS2** (`OS2\APPS\WEB.EXE`), is a Presentation
Manager program written in Rust from crates of the Servo project and the
Rust ecosystem, with no C++ anywhere. Getting there took three steps, each
usable on its own:

1. **Rust's standard library on rs2** (`userland-std/`, `rs2libc`): programs
   use `std` (threads, files, sockets, processes, panics with unwinding)
   and any crate built on it.
2. **WEBTEXT** (`OS2\APPS\WEBTEXT.EXE`), a text-mode browser: HTTP/1.1,
   HTTPS through rustls, html5ever.
3. **WEB** (`OS2\APPS\WEB.EXE`): CSS (Servo's `selectors` and `cssparser`),
   layout (Taffy for blocks, flexbox, grid and tables; inline text of its
   own), painting with GPI and rs2's outline fonts, images, links, history,
   forms. WPUrl objects open it.
4. **JavaScript** through Boa with a small DOM (`userland-std/webjs`):
   scripts run once while a page loads.

Porting Servo whole was ruled out for this 32-bit program: it needs
SpiderMonkey (C++), WebRender on OpenGL and a 64-bit address space. rs2 has
since gained 64-bit programs and Mesa, and with them WEB64, a browser on
Servo ([SERVO.md](SERVO.md)): it is the standard browser, and WebRS2 the one
for machines with less than 1 GB of memory.

## Stage 1: std for rs2

### The choice

rs2's userland was all `no_std`, built for `i686-unknown-linux-gnu` and
converted to LX by `tools/elf2lx`; the `os2` crate wraps the Dos* calls.
Two ways to get `std`:

- (a) a custom target with an rs2 `sys` layer in a patched std, built with
  `-Zbuild-std`. That needs a nightly toolchain and a fork of
  `library/std` to rebase on every Rust release.
- (b) keep `i686-unknown-linux-gnu` and rustup's **precompiled** std, and
  give it the C library it expects: a static library implementing the
  POSIX subset std calls, on top of the OS/2 API.

rs2 takes (b). The precompiled std works unchanged, on the stable
toolchain: a Rust upgrade is a rebuild, and only an std that starts calling
a new libc function needs a matching function in rs2libc (the link then
names it). The interface is glibc's, which std must keep stable for real
Linux systems, and the `libc` crate gives its exact i386 structure layouts.
C code links too: ring's C and assembly build with clang against rs2libc's
few headers (`userland-std/include`).

### How it fits together

`userland-std/` is a separate Cargo workspace (its own `.cargo/config.toml`,
profile with `panic = "unwind"` and link script) next to `userland/`:

| Piece | What it does |
|-------|--------------|
| `rs2libc` | The C library: `start` (LX entry point, argv from the command line as OS/2 C runtimes split it, `environ` from the environment block, `.init_array` called with argc/argv/envp as glibc does: std's `env::args` gets them that way), `tls`, `malloc` (dlmalloc over DosAllocMem in 1 MB steps), `thread` (pthreads over DosCreateThread; keys; `__cxa_thread_atexit_impl`; pthread mutexes for C), `futex` (std's Mutex, Condvar, RwLock, Once and parking are `syscall(SYS_futex)`: wait queues hashed by address, each thread sleeping on its own event semaphore), `file` (descriptors, files, directories, `openat`/`unlinkat` family, pipes), `net` (BSD sockets over RS2API 201-218, `poll` on sockets and pipes over RS2API 720, `getaddrinfo` over Rs2NetResolve), `time`, `process` (`posix_spawn` over DosExecPgm, `waitpid`, `kill`), `misc` (environment, `sysconf`, signals as no-ops, anonymous `mmap`, a ChaCha20 `getrandom` seeded from RDRAND, the timers and the TSC), `math` (libm's functions under C names), `string` |
| `lld.sh` | The linker: rustup's rust-lld with `link.ld` and `syslib/`, paths found from the script's own directory (rustc links crates.io crates' cdylibs in their own directories; those are not used on rs2 and come out empty) |
| `link.ld` | Code, read-only data and the unwind tables (`.eh_frame` found through `.eh_frame_hdr`) at 64 KB; data, `.init_array` and the TLS template in the next object |
| `syslib/` | Empty `libc.a`, `libpthread.a`... for the `-l` options std's link line carries |
| `include/`, `cc.sh`, `ar.sh` | C code: clang for i686, freestanding, rs2libc's headers; llvm-ar from rustup's llvm-tools (`rustup component add llvm-tools`), else `llvm-ar` on PATH. Building needs `clang` on PATH (Xcode's does) |
| `tools/elf2lx` | Also skips TLS relocations (the linker has resolved them), undefined weak symbols (0) and `.tbss` |
| xtask | `STD_PROGRAMS`: builds the workspace, converts with a 4 MB stack |

Every program has `use rs2libc as _;` in its `main.rs`.

**Thread-local storage.** std's `thread_local!`s are ELF TLS: the linker
turns every access of the static executable into the local-exec form,
`%gs:-offset`. OS/2 leaves GS unused, so each thread gets an LDT alias
selector of its own (RS2API 421, the call WIN16.DLL uses for
AllocSelector: base the thread pointer, limit 4 GB so that negative
offsets wrap) loaded into GS. The kernel saves and restores GS with the
thread's other selectors; no kernel change was needed. The thread control
block at the thread pointer holds errno, pthread keys and the futex
semaphore. Each thread costs one 64 KB tile of address space for the
selector.

**Panics** unwind: the `unwinding` crate provides `_Unwind_RaiseException`
and the rest, reading `.eh_frame` through `.eh_frame_hdr`; std's own
personality routine does the rest. `catch_unwind`, drops while unwinding and
`JoinHandle::join` of a panicking thread work; backtraces print addresses
(no symbols: there is no `dl_iterate_phdr` information).

**Memory.** rs2libc's `malloc` and `mmap` ask DosAllocMem for OBJ_ANY
memory: above 512 MB while the high private arena has room
(VIRTUALADDRESSLIMIT, docs/ARCHITECTURE.md "Memory layout"), then below
(on a kernel without high memory OBJ_ANY is refused and it asks again
without). STDTEST's `mem` gets 896 MB in 16 MB blocks at the default
limit (1024: 464 MB low, 432 MB high) and 2688 MB with
VIRTUALADDRESSLIMIT=3072; with VIRTUALADDRESSLIMIT=512 it is the 464 MB
of the low private arena (less the program and the shared DLLs).

**What does not work or differs:** `fork` (ENOSYS; std's `Command` uses
`posix_spawn`, which works, with redirections, a working directory and an
environment), signals (accepted and ignored; faults are OS/2 exceptions:
std's stack overflow message does not appear, the process ends with the
trap), IPv6, `select()`,
symbolic links, `mmap` of files (a private copy is read), file sizes over
2 GB. Paths may use `/` or `\`; `/dev/null` is `NUL`. Console output gets
`\r\n` for `\n`, console input the reverse.

### STDTEST

`RS2\STDTEST.EXE [sections]` (default: all but `host`): `env` (arguments,
variables, `current_exe`, `current_dir`), `time`, `threads` (a Mutex
under 8 threads, Condvar ping-pong and timeouts, RwLock, channels, Barrier,
scoped threads, thread-locals and their destructors, park/unpark, named
threads with a stack size, 200 threads in turn, sleeping), `fs` (create,
write and read 100 KB, append, seek, set_len, copy, rename over a file,
read_dir with file types, metadata and times, errors, canonicalize,
relative paths, remove_dir_all on C:), `panic`, `net` (loopback TCP with 1
MB echoed through `try_clone`, refused connections, `connect_timeout`, read
timeouts, non-blocking reads and accepts, UDP, name lookup), `process`
(`Command` output through a pipe, exit codes, piped standard input and
output, a missing program), `pipes` (`poll` on pipes alone and with
sockets, `O_NONBLOCK`, a child that fills standard error first), `mem` (a 1M-entry HashMap, a 100 MB Vec, the
address space limit), `host HOST:PORT` (an HTTP GET from a server on the
host). 89 checks, all passing:

```
cd /tmp/www && python3 -m http.server 8471 --bind 127.0.0.1 &
cargo xtask run --headless --net --timeout 200 \
  --init "RS2\STDTEST.EXE host 10.0.2.2:8471 env time threads fs panic net process mem"
```

## Stage 2: WEBTEXT

`userland-std/webcore` is the engine both browsers share:

- `http`: HTTP/1.1 (connections kept open per host and scheme, up to 16
  for 30 s, and a request on one the server closed meanwhile retried on a
  new one; chunked and length bodies; gzip and deflate; redirects; a
  cookie jar; any method and request headers), HTTPS through
  **rustls** with the **ring** crypto provider (its C and assembly build
  for i686 with clang) and Mozilla's root certificates (`webpki-roots`);
  `file:` (directories get an index page), `data:` and `about:` URLs;
  charsets from the header, `<meta>` or a guess (`encoding_rs`).
- `cache`: an HTTP cache of 200 responses, 32 MB in memory and 64 MB on
  disk (a file per URL, the oldest pruned first). A response is fresh for
  its `max-age`, or `Expires` minus `Date`, or a tenth of its age since
  `Last-Modified` (at most a day); `no-cache` makes it always stale,
  `no-store` and `Vary: *` keep it out. Stale ones are asked for again
  with `If-None-Match`/`If-Modified-Since` and a 304 refreshes them; a
  reload asks even when they are fresh.
- `dom`: html5ever builds an arena tree (`TreeSink` of its own).
- `text`: a document as wrapped text with numbered links.
- `codepage`: Unicode to code pages 437/850 (with look-alikes for quotes,
  dashes and the like).

`WEBTEXT [-dump] [-width N] [-nojs] URL` pages a document on the console:
Enter for more, a number to follow a link, `g URL`, `b` back, `r` reload
(revalidating), `l` links, `q`. `-dump` prints the page and its links. A
page's scripts run once as it loads (`webjs::run`: timers and requests in
virtual time, up to ten seconds of requests), and the text is made of the
document they leave; `-nojs` skips them (Boa makes WEBTEXT.EXE 16 MB
instead of 4). Both browsers keep the disk cache in `WEBCACHE` beside
their EXE, or where `SET WEBCACHE=` points. Verified under QEMU with a
host page, https://example.com and https://en.wikipedia.org/wiki/OS/2
(certificate checked; 3900 lines, 1068 links).

## Stage 3: WEB, the PM browser

```
WEB [URL]
```

A frame with Back, Forward, Reload, Home, the address field and Go, the
page with its scroll bar, and a status line (what is loading, then where
the link under the pointer goes). Keys: arrows, Page Up/Down, Space,
Home/End; Tab and Shift+Tab move a dotted focus through the links, Enter
follows it; Alt+Left or Backspace back, Alt+Right forward, F5 reload,
Ctrl+L the address field. A panic in the engine does not end the program:
the status line says so and the message goes to WEB.LOG.

How a page is shown:

1. A worker thread fetches the page, parses it, fetches its style sheets
   (`<link rel=stylesheet>`, `@import`, `<style>`; `media` attributes) and
   computes every element's style (`webcore::page`, `style`), posting
   progress to the window.
2. The window's thread lays the page out at the window's width
   (`webcore::layout`) with GPI measuring text, and paints the display
   list (`web/src/draw.rs`) on scrolling and exposure.
3. Another thread fetches and decodes the images (`png`, `jpeg-decoder`,
   `gif`, BMP); as their sizes arrive the page is laid out again (once per
   burst, on a timer).

**Styles** (`css.rs`, `select.rs`, `style.rs`): `cssparser` tokenizes;
Servo's `selectors` crate parses and matches selectors (the `Element`
trait over the arena DOM; `:link`, `:checked`, `:disabled`, `:is()`,
`:where()`, `:not()`, `:has()`, `:nth-child()` and the rest of what it
supports; `:hover` never matches). Rules are indexed by the id,
class or element name of their rightmost compound selector. The cascade
orders the user-agent sheet (HTML's defaults), presentational attributes
(`width`, `bgcolor`, `align`, `<font>`, table `border` and `cellpadding`),
author rules and `style` attributes by origin, importance, `@layer`,
specificity and order (unlayered rules beat layers, and `!important` turns
the layers round). `@media` is evaluated for the window (`min-width`,
`max-width`, the range forms `(width >= 48rem)` and `(400px <= width <
800px)`, orientation, `prefers-color-scheme: light`...); `@supports` against
what the engine does; `@container` and the `cq*` units with the viewport
standing in for the container, whose size is not known while styling (a
container clips, so what is sized wrongly stays inside it). Custom
properties keep the case of their names and may refer to ones declared
after them; they are resolved where they are declared, in a chain of scopes
(GitHub's theme alone is thousands of them). Lengths take px, em, rem, %,
pt, vw/vh and their d/s/l forms, and `calc()`/`min()`/`max()`/`clamp()`.
Colours: hex, `rgb()`, `hsl()`, the named colours, `light-dark()`,
`color-mix()` (always in sRGB). `::before` and `::after` are rules of their
own (the selector without the pseudo-element, in `Rules::generated`):
text, `attr()` and empty boxes, inline or positioned, so tab underlines
work; counters do not. Content that only something missing here would
reveal is shown: `opacity: 0` with an animation, and inline `opacity: 0` on
pages with module scripts (React's initial state for its transitions).
Restyled when the window's width changes.

**Layout** (`layout.rs`): a box tree is built from the styled DOM —
block-level elements become Taffy nodes (block, flex, grid; tables, by
`display` and so also `div`s, become grids with a column per cell position,
gaps from `border-spacing` and `border-collapse`; `display: contents` is
flattened; the children of flex and grid containers are blockified, so each
is an item; block-level replaced elements are leaves of their own),
inline content between them becomes inline formatting contexts, which
are Taffy leaves measured and laid out by webcore itself: white space
(normal, nowrap, pre, pre-wrap, pre-line), line breaking at spaces (long
words broken between letters), line boxes with half-leading, text
alignment, `text-indent`, `text-transform`, list markers (bullets drawn,
numbers, letters and roman numerals as text), inline boxes' margins,
borders and padding, backgrounds behind inline text, sub/superscript, and
atomic inlines: images (sized from attributes, CSS or the image; a
percentage width or `max-width` is of the line), inline SVG, form controls
and inline-blocks (laid out as separate Taffy trees, on the baseline of
their first line; `text-bottom`, `middle` and `top` too; one of width 100%
is treated as a block, as a percentage needs the line's width). `<button>`
is an ordinary box holding what is in it, marked with a `ButtonBox` control
for clicks. Boxes out of the flow do not end a line. Taffy
places floats; a second pass shortens the lines of inline contexts beside
them (each context gets the floats before it that overlap it as
exclusions). `overflow: hidden` clips (GPI clip rectangles); boxes with
`opacity: 0`, clipped to nothing (`clip: rect(0 0 0 0)`, `clip-path:
inset(50%)`) or hidden by a 1-pel overflow box are not drawn. The result is a display list
(rectangles, text runs, images, markers, controls) with link rectangles
and element positions for `#fragment` links.

**Painting** (`web/src/draw.rs`): GPI outline fonts at the CSS size
(Helvetica, Times New Roman and Courier and their bold, italic and bold
italic faces, which rs2 draws from the Liberation fonts), text in code page
850, `GpiBox` for backgrounds and borders, `GpiDrawBits` for images (alpha
blended over the page background), `GpiFullArc` for bullets. Text widths
come from `GpiQueryTextBox`, a table of 256 per font. Rounded corners are
`GpiBox` rows from `layout::round_spans`, not antialiased; rounded images
have the corners painted over in the colour behind them.

**Background images:** `background-image: url()` (and the `background`
shorthand's first layer with a url; style sheets' urls are made absolute
when they are read), `background-repeat` (`repeat`, `repeat-x`/`-y`,
`no-repeat`; `space` and `round` repeat), `background-position` (keywords,
lengths and percentages, the edge-offset form `right 10px top 20px`) and
`background-size` (`cover`, `contain`, lengths, percentages, `auto`) over
the padding box, clipped to the border box. The image thread fetches them
like `<img>`s; the window keeps a bitmap per image and background colour
(GpiDrawBits has no alpha) and paints the tiles that meet the exposed
rows. The root's and body's background covers the whole canvas.
Gradients are not drawn (their fallback colour is).

**`position: fixed`** boxes are laid out against the viewport (an
absolute box in a viewport-sized container, laid out again when the
window is resized) into a display list of their own, painted after the
page without the scroll offset; their links, controls and elements are hit
first.

**SVG** (`webcore/src/svg.rs`): inline `<svg>` is drawn to an RGBA bitmap at
its laid out size: paths (all commands), rectangles, circles, ellipses,
lines, polylines and polygons in groups with `transform`, `viewBox`, flat
fills (nonzero and even-odd, four scanlines per row with exact coverage
along each) and strokes, `currentColor`. GpiDrawBits has no alpha, so it is
blended over the colour behind it, which the layout tracks. Not drawn:
gradients (grey), clip paths, masks, `<use>`, text. `<img>` of an SVG file
is not decoded.

**Forms:** controls get their boxes from CSS (the user-agent sheet gives
them a border and a background, which pages restyle); text and password
fields show their `placeholder`; text and password fields (an entry field is put over the field
while it is edited), checkboxes, radio buttons, selects (a click shows the
next option), submit buttons; sent with GET or POST
(`application/x-www-form-urlencoded`).

**Default browser.** A WPUrl object (`userland/pmwp/src/url.rs`) starts the
browser OS2.INI names (`WPURLDEFAULTSETTINGS`, `DefaultBrowserExe`); when
none is set up it now starts `OS2\APPS\WEB.EXE` from the boot drive.

### Tested

`tools/scripts/webtest.sh` serves `tools/webtest` (flexbox header, a grid
of cards, a sidebar, an alpha PNG, a form, a JavaScript page) and drives
WEB under QEMU: a mouse click on a link, Alt+Left, Tab Tab Enter, a word
typed into the form's field and Enter (the server sees
`GET /second.html?q=hello`), Ctrl+L and an address. Screenshots
`work/webtest1.png`...

`tools/scripts/webtest2.sh` serves `tools/webtest` with
`tools/webtest/server.py` (keep-alive, ETag and Last-Modified with 304s,
`max-age` for images and `no-cache` for the rest, `/api/time` and a POST
echo, each request logged with its connection's number) and drives WEB
through `live.html` and `bg.html`, then example.com and Wikipedia.
Checked under QEMU (TCG) on 2026-12-18:

- `live.html`: a `setInterval` clock (ten ticks in ten seconds) and a
  `setTimeout`; a button's click listener counting; a link whose click is
  prevented (not followed); `input` echoing what is typed and `change`
  when the field is left; a select's `onchange` recolouring a box; a
  checkbox's `change` showing a hidden box; a form's submit prevented and
  answered by the script; Right arrows moving a box through `keydown` on
  the document; an XMLHttpRequest at DOMContentLoaded filling a list; a
  button whose `fetch()` of `/api/time` is followed by a POST, both on one
  kept connection;
- `bg.html`: a tiled body, a `repeat-x` stripe in a fixed header, a
  `cover` hero, an icon placed once at `right 8px top 8px`, `repeat-y` and
  `repeat-x` boxes, a fixed footer; Page Down scrolls the page under the
  header and footer; F5 sends one conditional GET (304) and no image
  requests (fresh in the cache); the page and its four images came over
  one connection;
- WEBTEXT on `live.html`: the scripts' text (timer, list from the XHR) and
  `r` answered by 304s for the page and the XHR;
- https://example.com/ and https://en.wikipedia.org/wiki/OS/2 (18 s with
  images and scripts).

Earlier, under QEMU (screenshots in `work/progress/browser-rust/`):

- the host test site (flexbox header, a three-column grid, a sidebar,
  borders, an alpha PNG, a form);
- https://example.com/;
- https://en.wikipedia.org/wiki/OS/2 (9000 elements, 1700 rules; styled in
  about 60 ms on the host): vector-2022's grid areas put the table of
  contents beside the article and the text wraps around the infobox;
  with its scripts run, 22 s with images under TCG (layout 180 ms);
- GitHub (https://github.com/rust-lang/rust, a README, a user's page and
  the front page; 37 style sheets, 5 MB of CSS, 17000 rules, `@layer`, range
  queries, camelCase design tokens). Commit messages in the file list and
  the like stay empty or grey: GitHub fills them in with fetch();
- a test page whose scripts (inline and from a file) rewrite a heading,
  build a list, show a box on DOMContentLoaded and fill in a timer's
  result;
- a WPUrl object on the desktop (made with WPSTEST's CREATE), selected
  with the arrow keys and opened with Enter, starts WEB.EXE on its URL
  (OS2.INI names no browser).

`webshot` renders a page on the host to a PNG with webcore and the same
Liberation fonts (fontdue), for working on styles and layout without
QEMU:

```
cd userland-std
cargo run --release -p webshot --target aarch64-apple-darwin -- https://example.com/ /tmp/shot.png 900 1200
WEBCORE_TREE=1 ...      # print Taffy's tree
WEBCORE_MEASURE=1 ...   # trace inline measurements
WEBSHOT_ITEMS=1 ...     # print the display list
```

## Stage 4: JavaScript

`userland-std/webjs` runs a page's scripts with **Boa** (a JavaScript
engine in Rust). The DOM is JavaScript (`webjs/src/prelude.js`) over
native functions on webcore's node ids: `document.getElementById`,
`querySelector(All)` (Servo's selectors), `getElementsByTagName/ClassName`,
`createElement`, `createTextNode`, `textContent`, `innerHTML` and
`insertAdjacentHTML` (parsed by html5ever), `outerHTML`, attributes, `id`,
`className`, `classList`, `dataset`, `style` (a proxy writing the `style`
attribute), `appendChild`/`insertBefore`/`removeChild`/`remove`/`append`,
the tree's links, `document.title`, `document.write` (appends to the
body), `document.cookie` (webcore's jar), `console` (to `WEB.LOG` with the
scripts' errors), `location` (its setters, `assign` and `reload`
navigate), `history.back/forward/go`, `navigator`, `localStorage` (per
page), `URL` and `URLSearchParams`, `FormData`, `alert` (to the status
line). A loop iteration limit (1 million), a recursion limit and 2 MB of
script per page keep pages from hanging the browser; `WEB -nojs` runs no
scripts.

**The page's life.** Scripts run in document order (inline and `src`; not
modules or JSON) after the page is parsed and before it is first styled,
so what they change is what is first shown; scripts they insert run when
inserted. Then DOMContentLoaded (at the document) and load (at the
window, and `<body onload>`). After that the page keeps its runtime: in
WEB a script thread per page owns it (Boa's context is not `Send`) and
waits for events from the window, timers and finished requests. When
something changed the document, the thread restyles a copy of it (style
sheets are not fetched again and the rules are shared) and posts the page
to the window, which lays it out again keeping the scroll position (one
update in flight: the thread waits for the window's acknowledgement and
coalesces what changes meanwhile). A new page, Back or Forward ends the
thread.

- **Events:** `addEventListener`/`removeEventListener` (capture, once,
  `{passive}` taken), `on*` properties and attributes (compiled as
  functions of `event`), dispatched through capture, target and bubble
  phases with `stopPropagation`, `stopImmediatePropagation` and
  `preventDefault`; `Event`, `CustomEvent`, `MouseEvent`, `KeyboardEvent`,
  `InputEvent`, `FocusEvent` and `dispatchEvent`; `element.click()`
  (toggles checkboxes, follows links, submits). The window sends
  mousedown, mouseup and click (with the position, at the element under
  the pointer, found by hit testing the layout's boxes), keydown,
  keypress and keyup (`key`, `code`, `keyCode`, modifiers) to the focused
  element or the body, focus and blur, input (as an entry field changes),
  change (when it is left, or a checkbox or select changes) and submit.
  Default actions — following a link, submitting a form, toggling a
  checkbox, Enter in a field — wait for the script thread's answer and
  are skipped when a handler called `preventDefault()`.
- **Timers:** `setTimeout`, `setInterval` (at least 10 ms),
  `clearTimeout`/`clearInterval`, `requestAnimationFrame` (16 ms),
  `queueMicrotask`, `performance.now()`, all in real time.
- **Form controls:** `value`, `checked`, `selectedIndex`, `options`,
  `form`, `elements`, `focus()`/`blur()`, `document.activeElement`;
  what the user typed is sent to the runtime before an event, and values
  scripts set are put back into the controls.
- **Requests:** `XMLHttpRequest` (asynchronous on a thread of its own, or
  synchronous; `open`, `setRequestHeader`, `send` with a string or
  `FormData`, `readyState`, `status`, `statusText`, `responseText`,
  `response`/`responseType = "json"`, `getResponseHeader`,
  `getAllResponseHeaders`, `onload`/`onerror`/`onreadystatechange`/
  `onloadend` and their listeners) and `fetch()` (`Request`, `Response`,
  `Headers`, `text()`, `json()`, `ok`, methods, headers and bodies) over
  webcore's HTTP, with its cookies, keep-alive connections and cache.
  No CORS checks.

WEBTEXT runs scripts once at load with `webjs::run` (virtual time: timers
fire at once in time order, at most 200 of them; requests are waited for
up to ten seconds). `<noscript>` content goes when scripts ran. The host
tests (`cargo test -p webjs --target aarch64-apple-darwin`) change a
document through most of the DOM, dispatch events after loading (capture
and bubbling, `preventDefault`, `on*` attributes), run real-time timers,
XMLHttpRequest and fetch against a local server, and inserted scripts.

### Not done

Gradients, multiple background layers, `background-attachment: fixed`
(scrolls), layout properties for scripts (`offsetWidth`,
`getBoundingClientRect` and `getComputedStyle` answer 0 or the style
attribute), `MutationObserver` (never called), CORS, `:hover`, mouse
move and wheel events, `<script type=module>`, named grid lines (areas work), boxes
avoiding floats (only lines do), CSS counters, `::placeholder`, containers'
real sizes, `object-fit`, video, canvas, `box-shadow`,
web fonts, borders' styles (all are solid), transforms, ellipses for
`text-overflow`, positioned boxes' containing blocks past their parent,
persistent cookies, IPv6, frames, HTTP/2.
Italic GPI faces look smaller than the upright ones at the same size (an
rs2 font issue).

### Embedded: `WEB.EXE -embed`

`WEB.EXE -embed WINDOW PIPE` is the page of Win32's WebBrowser control
(W32IE, [WIN32.md](WIN32.md) "The WebBrowser control"): no frame, toolbar
or status bar; the page window is made a child of WINDOW (the control's,
in the other process), and WebRS2 reads commands from and writes events to
the named pipe PIPE, one tab-separated line each
(`userland-std/web/src/embed.rs`): `nav`, `go`, `html` (a document the
program gives), `back`, `forward`, `reload`, `stop`, `size`, `focus` and
`quit` in; `ready`, `begin`, `ask` (a link or a script's navigation,
which the control may cancel), `status`, `title`, `done` and `cmds` out.
Questions wait for the control's answer: `res:` resources (through
webcore's `http::set_handler`), `alert`, `confirm`, `prompt` and
`window.external` and the program's other objects (through webjs's
`set_host`). The control asks the page's objects too (`d` lines: a
member's call, read or write of a numbered object, the program's view of
the DOM), which the page's script thread answers, also while it waits for
the control; every embedded page has a script runtime for this
(`webjs::always_run`). Keys the page does not use are passed to the
control's window.

## Third-party code

All from crates.io, under permissive licences: rustls (Apache-2.0/ISC/MIT),
ring (Apache-2.0 and ISC), rustls-webpki and untrusted (ISC),
webpki-roots (CDLA-Permissive-2.0, Mozilla's root list), html5ever,
markup5ever, string_cache, url, idna, flate2, miniz_oxide, png, gif,
jpeg-decoder, taffy, dlmalloc, unwinding, gimli, libm, libc (MIT and/or
Apache-2.0), encoding_rs (MIT/Apache-2.0 and BSD-3-Clause), cssparser,
selectors, dtoa-short (MPL-2.0, used unmodified), foldhash and slotmap
(Zlib), subtle (BSD-3-Clause), ICU4X data crates (Unicode-3.0), Boa
(boa_engine and its crates: Unlicense or MIT). webshot (host only) adds
fontdue (MIT/Apache-2.0/Zlib).

<!-- Separate section (browser-os2 work): unmodified OS/2 ports of
     open-source browsers. -->

## OS/2 open-source browsers

The OS/2 ports of open-source programs that bitwiseworks and netlabs
build with GCC and kLIBC (the C library of the ArcaOS ecosystem) are
unmodified OS/2 programs, so they are a test of how far rs2's kernel,
DOSCALLS and PM go beyond what IBM's own programs use. The goal was
bitwiseworks' Firefox 45.9 ESR for OS/2; on the way, the command-line
programs of the same RPM repository.

None of these files are part of the repository or of rs2's images. They
are test inputs, downloaded from their official sources and unpacked on
the host with tools that only read them (bsdtar reads both RPM and 7z
archives), never run on the host.

The package managers of the same repository are in
[PACKAGES.md](PACKAGES.md).

### Getting the files

| Package | Where | Notes |
|---------|-------|-------|
| `firefox-45.9.0-4.oc00.pentium4.7z` | github.com/bitwiseworks/mozilla-os2, release FIREFOX_45_9_0esr_RELEASE_OS2_GA2 | Firefox itself; its `RPM_REQUIREMENTS` lists the RPMs it needs. |
| `libc-0_1_14-1_oc00.zip` | rpm.netlabs.org/release/00/zip | kLIBC: LIBCN0.DLL, and LIBC06x.DLL forwarders to it. Do **not** also unpack the old `libc-0.6.6` packages over it: their LIBC066.DLL is a whole second C library, and programs mixing the two die with SIGABRT. Its `usr/lib/log/libcn0.dll` is the logging build (see Debugging). |
| `libcx-0_7_5-1_oc00.zip` | same | LIBCX0.DLL (mmap, select, shared file handles). |
| RPMs from rpm.netlabs.org/release/00/i386/i686 | `libgcc-9.2.0-5`, `libstdc++-9.2.0-5`, `libsupc++6-4.9.2.1-3` and the `libgcc-fwd`/`libstdc++-fwd` 9.2.0-5 packages | GCC 9 runtimes (GCC1.DLL, STDCPP6.DLL, GCC4xx.DLL forwarders); Firefox's GCC 4.9 build runs on them. Do not unpack `libgcc1`/`libstdc++6` 4.9 over them (same DLL names, too old for the Qt ports). |
| Firefox's `RPM_REQUIREMENTS` (same directory; `pentium4/` for the pentium4 ones) | `cairo-1.12.18-3`, `fontconfig-2.12.4-1`, `freetype-2.8.0-1`, `hunspell-1.6.2-1`, `libcx`, `libicu-56.1-2`, `libjpeg-turbo-1.5.1-1`, `libkai-1.2.0-1`, `libpng-1.6.31-1`, `libvpx-1.6.1-1`, `nspr-4.12.0-4`, `nss-3.23.0-4`, `nss-util-3.23.0-4`, `os2-base-0.0.0-18`, `os2-mpts-0.0.0-2`, `pango-1.28.4-2`, `pixman-0.32.8-3`, `pthread` (20190130-23 from pentium4/ instead of the listed 20171227-22), `zlib-1.2.11-2`, `bww-resources-rpm-1.1.2-1` | |
| What those need in turn | `expat-2.2.9-1`, `bzip2-libs-1.0.8-1`, `libglib-2_0-0`, `libgmodule-2_0-0`, `libgobject-2_0-0`, `libgthread-2_0-0` (all 2.33.12-3), `urpo-20160630-12`, `pcre-8.45-1`, `gettext-libs-0.19.8.1-3`, `libffi-3.0.11-1`, `libiconv-1.15-1`, `nss-softokn-3.23.0-4`, `nss-softokn-freebl-3.23.0-4` | Found by walking the import tables of Firefox's DLLs (the GLib DLLs are in the `lib*-2_0-0` packages, not `glib2`). |
| Qt 5 (pentium4/ and i686/; a separate tree `work/qt5` with `libicu-68.1` and `freetype-2.10.0` in place of Firefox's ICU 56 and FreeType 2.8, disk `work/qt.img`) | The closure `rpmclosure` gives for `qt5-designer qt5-assistant qt5-linguist qt5-qtbase-examples qt5-qttools-examples qt5-qtwebengine qt5-qtwebengine-examples dooble qt5-qtsvg libcx libc pthread` (117 packages, 188 MB): Qt 5.15.2, `pthread-0.2.6` (epoch 2: the PTHR01.DLL that exports `pthread_sigmask` and `pthread_condattr_*`), `libc-0.1.15`, `libcx-0.7.6`, `libicu-68.1`, `freetype-2.10.0`; plus `libjpeg-turbo-2.0.3` unpacked over `libjpeg` 8d (QT5WEBC.DLL imports `jpeg_crop_scanline` and `jpeg_skip_scanlines` from JPEG8.DLL), `openssl1.1-1.1.1w` and `exceptq-7.11.6` (trap reports in `E:\var\log\app`) | CONFIG.SYS as for Firefox plus `VIRTUALADDRESSLIMIT=3072`, `LANG=en_US`, `TZ=UTC0`, `TMPDIR=E:\TMP`. Run as the boot program with `--mem 2G --net`. |
| Command-line tests | `coreutils-8.31-1`, `coreutils-common-8.31-1`, `bash-5.0.11-3`, `ncurses-libs-5.9-1`, `readline-8.0-3`, `grep-3.4-1`, `pcre-legacy-8-8.12-2` (PCRE8.DLL for grep), `curl-7.75.0-2`, `libcurl-7.75.0-2`, `openssl-libs-1.1.1l-1`, `libidn2-2.3.0-1`, `libunistring-0.9.10-1`, `libpsl-0.21.1-1`, `unzip-6.0-9`, `gzip-1.8-1`, `tar-1.23-7`, `wget-1.20.3-2`, `sqlite-libs-3.28.0-1` | |

Everything is unpacked into one tree, whose `@unixroot` directory
becomes an HPFS test disk (long file names: Firefox's files do not fit
8.3 names). The disk is built with `cargo xtask disk --hpfs --size 600
-o work/ff.img` from a `work/disk.txt` that lists every file of the tree
(`SRC -> usr\lib\...`; debug info, docs, man pages, headers and
translations left out), plus the Liberation fonts from `dist/fonts` in
`usr\share\fonts\ttf` and empty `HOME`, `TMP` and `var\cache\fontconfig`
directories. It is attached with `--hdd work/ff.img` and becomes drive
E: (the ESP is D:). The CONFIG.SYS of the test (`work/cfg/config.sys`)
adds:

```
LIBPATH=.;C:\OS2\DLL;C:\OS2;C:\RS2;C:\;E:\USR\LIB;E:\USR\LIB\FIREFOX-45.9.0
SET PATH=E:\USR\BIN;...
SET UNIXROOT=E:
SET HOME=E:\HOME
SET TMP=E:\TMP
SET TEMP=E:\TMP
SET MOZILLA_HOME=E:\HOME
```

Take those LIBPATH entries out when the disk is not attached. E: is then
the empty CD drive: as on OS/2, a DLL search that reaches it shows the
SYS0021 pop-up and, if that is answered with "return error", ends with
error 21 instead of trying the next directory.

Firefox runs as the boot program:
`cargo xtask run --hdd work/ff.img --init "E:\USR\LIB\FIREFOX-45.9.0\FIREFOX.EXE -no-remote about:blank" -- -m 1536`
(1.5 GB of memory: its DLLs alone are 80 MB).

### Results

| Program | Status | Notes |
|---------|--------|-------|
| coreutils (`ls`, `cat`, `echo`, `wc`, `uname`, `head`, `tr`) | works | Also with `LANG=en_US` (kLIBC then builds its ctype tables through UCONV and LIBUNI). |
| `grep` 3.4 | works | Character classes (`[[:xdigit:]]`) in en_US. |
| `bash` 5.0 | works | `-c` scripts, loops, arithmetic, pipelines (`ls \| head`) and command substitution: kLIBC's fork (the child is the same program started again, which rebuilds the parent's memory, semaphores and sockets) and its spawn. Only "ttyname() not implemented" is printed: kLIBC's own message for a console. |
| `curl --version`, `unzip -v` | works | OpenSSL 1.1, libidn2, libpsl, zlib, bzip2 load. |
| Firefox 45.9 | works | Starts (about 8 minutes under QEMU's TCG on an Apple Silicon host, the first time; its profile is made in `E:\HOME`), shows its whole window (menus, tab bar, navigation and search bars, icons), loads an HTTP page from the host (`http://10.0.2.2:8088/`: CSS, a list, JavaScript changing the page) and an HTTPS site (`https://example.com`, DNS through QEMU, TLS with NSS, the padlock shown). Scripts the Liberation fonts lack (CJK, Arabic...) show as boxes. DIVE, the IM module (OS2IM) and the SNAP/Panorama pointer workaround are absent and Firefox goes on without them. Screenshots: work/progress/browser-os2. |
| Qt 5.15 Designer, Assistant, Linguist | works | Designer: a new form, widgets dragged onto it, text edited in place, the property editor, the preview, saving, reopening the saved form, Quit (checked again 2026-12-29); Assistant with its Quick Guide, Linguist's main window; the Widget Gallery example too. They needed a DLL whose objects cannot keep their bases (UCONV, LIBUNI under Qt's high-memory DLLs) to move as one block, rs2's DLLs to keep their GOT in a section of its own, and WM_DRAWCLIPBOARD not to be sent again while it is being sent (Linguist). |
| QtWebEngine 5.15 (Chromium 83): the `minimal` and `simplebrowser` examples | works | `https://example.com` over HTTPS, with the render and GPU processes Chromium starts. QT5WEBC.DLL's 136 MB code object loads above 512 MB. Needed DosKillProcess to interrupt rather than end: libcx passes shared memory and sockets to another process by interrupting it with DosKillProcess, which its exception handler continues. Scripts the Liberation fonts lack show as boxes. Screenshots: work/progress/qt5. |
| Dooble 2022.10.15 (Qt 5 WebEngine browser) | works | Its window, menus, tab and tool bars, `https://example.com` shown. Starting it takes several minutes under QEMU's TCG. |

### Firefox 45.9

What it took, in the order Firefox met it (each a separate commit; the
kernel ones are small and can be taken on their own):

1. **DOSCALLS' constants.** kLIBC imports DOSCALLS 214-217, 369 and 419 as
   values, not entry points (its `dos-data.imp`): DosMaxPathLen,
   DosPageSize, DosLocalInfo and DosGlobalInfo (tiled selectors of the
   information segments, turned into flat pointers), DosFlatCS and
   DOS32TIB (it loads FS from it). The loader now resolves them.
2. **Private semaphores opened by handle.** kLIBC's heap opens the
   private event semaphore it has just created again with
   DosOpenEventSem; OS/2 counts the open.
3. **Code selectors for 32-bit code tiles.** kLIBC's 16-bit call path
   switches to a 16:16 stack and RETFs into the 16:16 alias of an
   address in its 32-bit code object, which carries no 16:16 alias flag.
4. **Exceptions on a 16-bit stack** in 32-bit code (the same path) are
   dispatched on the stack's flat address.
5. **Per-process private semaphore handles**, the lowest free number
   first: kLIBC's fork recreates the parent's semaphores in the child
   by creating semaphores until it gets the same handles.
6. **DosSysCtl(DOSSYSCTL_AM_I_DEBUGGED)** answers FALSE without a debugger.
7. **Sockets in several processes' lists**: kLIBC's pipes are socket
   pairs, and its fork adds the parent's sockets to the child's list
   (`addsockettolist`) while the parent keeps them.
8. **DosExecPgm passes all the argument strings** up to the double NUL,
   byte for byte: kLIBC passes "\x7fkLIBC\x7f" and one flag-prefixed
   string per argument.
9. **UCONV and LIBUNI for kLIBC's locales**: the substitution count of
   UniUconvToUcs is an output (kLIBC leaves it uninitialised and saw
   every character fail), UniTransUpper/Lower, transformation and
   attribute objects, UniQueryAttr, UniStrtod, UniStrxfrm (and
   ordinal 145 of later LIBUNIs, which GLib imports).
10. **The loader**: GCC's runtime DLLs export a value from a bundle with
    object 0 (the kernel panicked); ICU's 13 MB data DLL is linked at
    0x10000 with the "internal fixups removed" flag and no fixups, and
    may load anywhere.
11. **PM**: window properties (WinSetProperty and friends, PMMERGE
    5450-5452), PMMERGE's Gre32Entry forwarders, WinQueryVisibleRegion,
    GpiEnableYInversion/GpiQueryYInversion with mirrored blits to a
    turned-over target (cairo draws its top-down images that way), and
    PM set up on the first call that needs it (XUL opens an information
    DC before WinInitialize), WM_ADJUSTWINDOWPOS and WM_WINDOWPOSCHANGED
    from WinSetWindowPos and the frame's layout (Mozilla's windows
    follow their size by WM_WINDOWPOSCHANGED: without it the window was
    off the screen and the content window stayed 1x1),
    WinQueryDesktopWorkArea, WinQueryKbdLayout (Qt).
12. **Each thread its own local information segment.** kLIBC owns its
    mutexes by the LINFOSEG's tidCurrent; with two CPUs one shared page
    held only one thread's ID ("LIBC Heap release not owner").
    DosLocalInfo now names a page that is each thread's own, mapped
    through the per-CPU page tables of thread-local memory.

### Not done

- **High memory** (done since; ARCHITECTURE.md "Memory layout"): kLIBC
  takes its high heap with OBJ_ANY (above 512 MB at the default
  VIRTUALADDRESSLIMIT of 1024: `apitrace` shows its 16 MB heap at
  0x20030000), and its fork rebuilds it at the same addresses in the
  child. bash, coreutils, grep and curl work at 1024 and 3072, and
  Firefox 45.9 starts with VIRTUALADDRESSLIMIT=3072 (`--mem 3G`). The
  `firefox-highmem` package (marking Firefox's DLLs to load high) was
  not tried.
- Firefox's sound (KAI: DART/UNIAUD), DIVE and printing were not tested.

### Debugging kLIBC programs

- `SET LIBC_LOGGING=-all+LOCALE` (groups: PROCESS, HEAP, LOCALE, FORK,
  BACK_FS, SOCKET ... or `+all`) with `SET LIBC_LOGGING_OUTPUT=stderr`
  and `SET BEGINLIBPATH=E:\USR\LIB\LOG` (the logging LIBCN0.DLL of the
  libc zip) puts kLIBC's own trace on the serial log.
- `apitrace=PROG` on the kernel command line (work/cmdline.txt) traces
  the DOSCALLS of one program; `apitrace=CMD,PROG` also shows where the
  loader put each DLL (load happens in the parent).
- `SET PMTRACE=1` traces PM calls.
- kLIBC prints its panics ("LIBC PANIC!!", "Killed by SIGxxx") with the
  module and offset of the fault: `XUL 0:020E41B7` is object 0 offset
  0x20E41B7.
