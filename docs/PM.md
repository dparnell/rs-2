# Presentation Manager in rs2

Most OS/2 applications are Presentation Manager (PM) programs. This
document describes how rs2 provides PM.

## Approach

As on OS/2, PM is a set of DLLs that run inside each application process:
PMWIN (windows, messages, input), PMGPI (graphics), PMSHAPI (profiles,
program list), PMCTLS, HELPMGR and friends. rs2 provides its own versions
of these DLLs, written in Rust and built with `elf2lx` into LX DLLs with the
original module names and export ordinals, so unmodified PM programs load
them through the normal loader.

PM state that all processes share (the window tree, window classes, message
queues, the input state) lives in shared memory of PMWIN.DLL, the same way
OS/2 keeps it in shared segments. A process draws straight into the
framebuffer, clipped to its windows' visible regions (there is no
compositor). Cross-process operations (WinSendMsg to another process's
window, input routing) go through the queues in shared memory and wake the
receiving thread with an event semaphore. A small PM server process owns
the desktop and the input; see [Processes and input](#processes-and-input).

The logic lives in host-testable crates; the DLLs are thin:

| Crate / DLL | Contents |
|-------------|----------|
| `crates/gpi` | Rendering engine (and `icon.rs`: the OS/2 pointer and icon formats, choosing an image for the display, AND/XOR masks, drawing): presentation-space attributes, lines, boxes, arcs, areas, text with bitmap and outline fonts (TrueType and Type 1, anti-aliased), bitmaps and raster operations, clipping to rectangle lists. Draws into a `Surface` (32-bit pixels). No OS dependencies; unit-tested on the host. |
| `crates/pmwin` | Window system core: window tree, z-order, visible and update regions, hit testing, the queues of threads to wake after invalidation; message queues with mouse-move coalescing and the not-responding bookkeeping; the MLE's text engine (`mle.rs`: layout with word wrap and tabs, editing, undo, import/export formats, search) and the arithmetic of spin buttons, sliders and value sets (`controls.rs`); the notebook's pages and geometry (`notebook.rs`); the container's layout for each view, hit testing, keyboard navigation, icon arrangement and selection rules (`container.rs`); where minimized frames go (`minimize.rs`); rs2's own system pointers and icons (`sysptr.rs`). Plain data structures, unit-tested on the host. |
| `userland/pmwin` → PMWIN.DLL | Exports (`Win*`, `Gpi*`), the shared state and its heap, locking, messaging, the built-in window classes, and the PM server's code (input routing, hung programs, window list). |
| `crates/viocell` | Text cells on pixels: renders VGA text cells (font, palette, blink, cursor, marked block) to 24-bit bitmaps; Copy/Copy All text and Paste keystrokes. Host-tested; for VIO windows and AVIO. |
| `userland/pmviowin` → `C:\OS2\PMVIOWIN.EXE` | The windows of windowed VIO sessions (see [Windowed VIO sessions](#windowed-vio-sessions-os2-window)). |
| `userland/pmsrv` → `C:\OS2\PMSRV.EXE` | The PM server process: only calls PMWIN's `Rs2PmServer` (private ordinal 9000; 9001, `Rs2ShellPosition`, gives PMSHAPI's `WinQueryTaskSizePos` the shell's next cascade position; 9002, `Rs2PmVioWindow`, registers a VIO window's client). |
| `userland/pmgpi` → PMGPI.DLL | Exports (`Gpi*`, `Dev*`) as forwarders to PMWIN, which implements them at ordinal 4000 + the PMGPI ordinal, since presentation spaces belong to windows. |
| `userland/pmpic` → PMPIC.DLL | `PicPrint` (a metafile as a print job); `PicIchg` and `PrfPif2Met` (PIF files) only fail. |
| `userland/pmctls` → PMCTLS.DLL | The standard file and font dialogs (`WinFileDlg`, `WinFontDlg`): ordinary PM dialogs, built from templates made in memory, run through PMWIN like an application's. |
| `userland/pmwp` → PMWP.DLL | The Workplace Shell calls programs use without it: `WinLoadFileIcon`, `WinSetFileIcon`, `WinFreeFileIcon`, forwarded to PMWIN (rs2-private ordinals 9004-9006); `WinStoreWindowPos`/`WinRestoreWindowPos`; `WinCreateObject` for program objects. |
| `userland/pmspl` → PMSPL.DLL | The spooler: queues, printers, ports and jobs, the `Spl*` and `Prt*` calls ([PRINTING.md](PRINTING.md)). |
| `userland/pmspool` → PMSPOOL.EXE, `userland/pmprint` → PMPRINT.QPR | The spooler process and the queue processor ([PRINTING.md](PRINTING.md)). |
| `userland/registry` → REGISTRY.DLL, `userland/pmwinx` → PMWINX.DLL | The registry (Win32 registry calls) and Open32's forwarders to it (see [Open32 and the registry](#open32-and-the-registry-pmwinx-registry)). |
| `userland/pmddeml` → PMDDEML.DLL | The DDE management library (`WinDde*`) on PM's DDE (see [Dynamic data exchange](#dynamic-data-exchange-dde)). |
| `userland/pmviop` → PMVIOP.DLL | `WinDefAVioWindowProc` (see [AVIO](#avio-vio-presentation-spaces-in-windows)). |
| `userland/pmgre` → PMGRE.DLL | The graphics engine's entry points (`Gre32EntryN`) for programs that call it directly, dispatched in PMWIN (see [The graphics engine](#the-graphics-engine-pmgre)). |
| `userland/pmbidi` → PMBIDI.DLL, `userland/thailib` → THAILIB.DLL | Bidirectional language support of a system without bidirectional code pages (see [Bidirectional languages](#bidirectional-languages-pmbidi)). |
| `crates/inifile` | OS/2 binary INI files: parse (defensively) and write in IBM's layout, the program list records. Host-tested, also on IBM's INI files from the media. See [Profiles](#profiles-ini-files). |
| `userland/rs2shell` → `C:\OS2\RS2SHELL.EXE` | rs2's desktop shell (not the Workplace Shell): the desktop, folders, drives and files, program objects, shutdown. See [The desktop shell](#the-desktop-shell-rs2shell). Its icons are drawn in `crates/pmwin` (`shellicons.rs`). |
| `userland/pmshapi` etc. | Smaller DLLs: profile (OS2.INI) APIs, program list and task position (PMSHAPI), PMDRAG (direct manipulation: see [Drag and drop](#drag-and-drop-pmdrag)), PMMERGE (IBM PMMERGE's ordinals, see below), LIBUNI and UCONV (locales and code page conversion, see [Locales](#locales-libuni-and-uconv)). The help manager is HELPMGR.DLL (see [The help manager](#the-help-manager-helpmgrdll-and-viewexe)). |

## Kernel services (module RS2API)

A kernel gate module, `RS2API`, holds rs2-private 32-bit services used by
rs2's own DLLs (applications never import it):

- `Rs2MapDisplay(PDISPLAYINFO)` (1): maps the framebuffer (on a plain
  firmware framebuffer a RAM back buffer) into the calling process (same
  linear address in every process, in the shared arena) and returns its
  address, width, height, stride and pixel format.
- `Rs2ReadInput(PINPUTEVENT, ulTimeout)` (2): raw input for the PM session:
  key events (scan code, character, shift state, make/break) and mouse
  events (absolute position in pixels, buttons, wheel).
  When a process that mapped the display ends, it reports an
  `EV_PROCEXIT` event (kind 4, `a` = pid) so that the PM server cleans
  up after it.
- `Rs2QueryPointer(PPOINTL)` (3): the pointer position.
- `Rs2DebugTrace(psz)` (4): a line on the serial port (debugging rs2's
  DLLs).
- `Rs2SetPointerShape(cx, cy, xHot, yHot, pulPixels)` (5): makes the mouse
  pointer a hardware cursor (0xAARRGGBB pixels, up to 64x64): a cursor
  resource on virtio-gpu's cursor queue, DEFINE_CURSOR on VMware SVGA II
  (whose driver takes the adapter over at the current mode when PM
  starts, for the FIFO). From then on the kernel's timer tick moves it to
  the pointer position itself and hides it while the PM session is not in
  the foreground. ERROR_NOT_SUPPORTED without such a display.
- `Rs2ShowPointer(fShow)` (6): shows or hides the hardware cursor.
- `Rs2PowerOff(ulAction)` (7): the end of a shutdown (after
  DosShutdown): commits the disks' write caches, then 0 turns the
  machine off (ACPI S5, then QEMU's and Bochs' ports) and returns
  ERROR_NOT_SUPPORTED if it is still running, 1 restarts it.

- `Rs2UpdateDisplay(pul, c)` (20): PM drew in `c` rectangles (left,
  top, right, bottom in framebuffer pixels, rows from the top); see
  [The screen](#the-screen-damage-and-display-modes).
- `Rs2QueryDisplay(PDISPLAYINFO)` (21): the display as `Rs2MapDisplay`
  describes it, plus a sixth ULONG, the number of mode changes so far.
- `Rs2QueryDisplayModes(pul, cMax, pcModes)` (22): the resolutions the
  driver can switch to, as (width, height) pairs.
- `Rs2SetDisplayMode(cx, cy)` (23): switch the resolution under PM
  ((0, 0): the display's preferred size); ERROR_NOT_SUPPORTED without a
  driver that can.
- `Rs2QueryProcesses(pBuf, cb)` (24), `Rs2QueryThreadReport(pBuf, cb)`
  (25), `Rs2KillProcess(pid)` (26): for the rescue screen (see
  [Programs that stop responding](#programs-that-stop-responding)).
- `Rs2PowerControl(ulFunc, ulParam, pBuf, cb)` (27): the processor power
  plan (ARCHITECTURE.md "Power management"), for the Power object and
  POWERCFG.
- `Rs2TakeStartControl()` (28): the caller's STARTDATA PgmControl
  (SSF_CONTROL_MAXIMIZE 2, SSF_CONTROL_MINIMIZE 4) when it leads a
  session started so, once. PMWIN applies it to the program's first main
  window (a shortcut's Run setting, WIN32.md); W32KERN makes it the
  STARTUPINFO show state.
- `Rs2TimeZone(ulFunc, ulFlags, pBuf, cb)` (29): the system's time zone
  (ARCHITECTURE.md "Time zone"). 0 queries: a ULONG of flags (1 a zone is
  set, 2 daylight saving time now, 4 the hardware clock keeps UTC), a LONG
  of minutes west of UTC now, the `TZ` string. 1 sets the zone from a
  `TZ` string (empty: none), with flag 4 for the hardware clock.
- `Rs2QueryProcessInfo(pBuf, cbBuf, pcbNeeded)` (30) and
  `Rs2QueryThreadInfo(pid, pBuf, cbBuf, pcbNeeded)` (31): every process
  with its processor time, memory, threads, handles and kind, and a
  process's threads (`kernel/src/api/procinfo.rs` has the records;
  process 0 is the kernel's own threads). For the
  [Task Manager](#task-manager-taskmgrexe); where the numbers come from is
  in ARCHITECTURE.md "Processor time and memory of processes".

RS2API ordinals: 1-7 and 20-31 PM (above), 10-16 windowed VIO sessions
(see [Windowed VIO sessions](#windowed-vio-sessions-os2-window)), 100
performance counters, 200-221 sockets (docs/NETWORK.md), 500-501 AVIO
(see [AVIO](#avio-vio-presentation-spaces-in-windows)).

Two kernel rules matter for PM: a thread inside a must-complete section
(DosEnterMustComplete) that is being killed finishes the section first
(it dies when it leaves it; a fatal exception still ends it at once), and
a mutex semaphore whose owner died is handed to the next requester with
ERROR_SEM_OWNER_DIED. DosKillProcess also lets a PM process end another PM
process (the window list).

The session manager gains a PM session type: the first PM program starts
(or joins) the PM session, which owns the framebuffer while it is in the
foreground and receives raw input instead of the text keyboard queue.
DosStartSession still gives a PM program a session of its own (for
termination queues and the switch list), but never shows it: the PM
session comes to the front instead (if it exists; else the program's
`Rs2MapDisplay` brings it up), so starting a program from the desktop
no longer flashes that session's empty, black screen.
Switching to a text session and back makes the kernel queue a repaint
event so the PM server repaints everything. Switching away (Alt+Esc, the
text window list, Alt+Home on a VIO window, a pop-up) queues
`EV_BACKGROUND` (kind 5) first: the server points PMWIN's drawing
surface at a shadow buffer in the shared state until the repaint event
points it back at the framebuffer, so nothing PM draws in the meantime
lands on the text screen; for what PM drew in the moment before the
server saw the event, the kernel redraws the text screen a few times
during the first half second. In the PM session Ctrl+Esc goes to PM
(its window list); Alt+Esc still switches sessions.

## The screen: damage and display modes

PM processes draw into memory the kernel maps for them
(`Rs2MapDisplay`): a back buffer in RAM, sized for the largest mode the
display driver offers (VMware SVGA II, virtio-gpu) or for the screen (a
plain firmware framebuffer); when that is more than a quarter of the
free memory, for the current mode (then PM can only switch to modes that
fit in it). Without the memory for one they draw straight into
the framebuffer: VMware SVGA II's VRAM or virtio-gpu's guest-RAM
backing.

**Damage.** The screen surface (gpi's `Surface`) notes every pixel it
writes in a damage list in the shared state (`gpi::Damage`: at most 16
rectangles; a new one joins the one it adds least area to when that is
little or the list is full). When a thread lets go of the PM lock,
PMWIN hands the list to the kernel (`Rs2UpdateDisplay`) unless it is
drawing into the shadow buffer of a background PM session. The kernel
copies those areas from the back buffer to the framebuffer then, while
the thread still holds the lock, so the screen only shows what PM
finished drawing (VMware shows what is written to its framebuffer as it
happens: drawing there directly, every window flickered as it was
erased and painted). While drawing is going on PMWIN holds the list
back, for at most 30 ms: while windows still have to paint (a shown
window with an update region whose thread is not hung, or a
WinBeginPaint not yet ended), and while a thread that drew has not
waited since (in WinGetMsg, WinWaitEventSem and the like). A window
moved, opened or brought to the top appears with everything under and
in it painted, and what a program draws in steps appears when it is
done (Klondike, picking up a card, hides the card's window, lets the
table paint over it and draws the card it drags in its place: the table
showed through for a moment). When PM gets the screen back from a text session the
kernel copies all of the back buffer. The kernel also adds the list to
its own (`display::damage`, also fed with the rows the text screens
draw), and about 60 times a second the driver sends only those areas to
the display: an UPDATE per rectangle on SVGA II, a TRANSFER_TO_HOST_2D
and a RESOURCE_FLUSH on virtio-gpu. Measured in QEMU at 1024x768 with
`dispstat` on the kernel command line (pixels sent per second, logged
every 5 s): an idle desktop went from 24.5 million (the whole screen 31
times a second) to 0; dragging a folder window around sends 1-3
million.

**Where the time goes** (`RS2\PMBENCH.EXE`, with `dispstat`, which
also logs the share of a CPU spent copying the back buffer to the
screen). A 640x420 window of text scrolled a line 150 times, and moved
8 pixels 150 times, in QEMU (TCG on an arm64 Mac) on SVGA II at
1024x768: the copy to the screen is 0.3-0.6% of a CPU, so handing it
to the display (SVGA II's RECT_COPY and RECT_FILL; virtio-gpu has no
2D drawing commands) would gain next to nothing. Scrolling was 22 ms a
step, 91% of it in WinScrollWindow, which moved the pels one at a time
(read, colour conversion, write, noting each as damage); it now moves
raw rows (`Surface::copy_within`; with more than one rectangle every
source is read first): 3.7 ms a step, 2 of them in WinScrollWindow.
Moving was 20 ms a step, 99% of it repainting: a moved window was
invalidated and painted again. Now, as IBM's PM copies the bits, a
move that keeps the size (`Desktop::move_keeping`) takes what was on
the screen of the window (its visible region less every sibling above
it, whatever their styles) to the new place, and invalidates only
what of the new place shows and was not copied (the window's subtree;
and siblings above when it does not clip them) and what it uncovered;
its update regions, in window coordinates, go with it. 2.6 ms a step,
0.1 of it painting. A size change still repaints.

**Changing the resolution.** `Rs2SetDisplayMode` switches the driver
(virtio-gpu makes a new resource on the same backing; SVGA II programs
the mode in the same VRAM) and queues `EV_MODE` (6). The server's
input thread takes the new geometry (`Rs2QueryDisplay`; it also
compares the mode generation on every pass, in case the event was
missed), points the surface at it, sizes the desktop window, gives the
pinned desktop window (the shell's) and windows that covered the old
screen the new one, re-maximizes maximized frames, brings frames that
ended up off the screen back, posts `WM_SIZE` to the desktop window and
`WM_SYSVALUECHANGED` (SV_CXSCREEN to SV_CYSCREEN) to every window, and
repaints everything; the pointer is kept on the screen. The WarpCenter
lays itself out across the new screen's top or bottom, the LaunchPad
keeps its place (centred stays centred, otherwise its distance from
the nearer edge). `modetest=S` on the kernel command line switches to
the mode nearest 800 wide S seconds after PM starts and back 5 s later. When the host
changes a virtio-gpu display (`VIRTIO_GPU_EVENT_DISPLAY`) the kernel
queues `EV_HOSTSIZE` (7) and the server asks for the display's new
preferred size.

**Display settings.** `C:\OS2\DISPLAY.EXE` lists the modes
(`Rs2QueryDisplayModes`); Apply switches, and the new mode stays only if
Keep is pressed within 15 seconds (Revert, closing the window or the
time running out bring the old one back). A kept mode is saved as
`VIDEO=WxH` in the boot drive's CONFIG.SYS; the kernel applies it after
reading CONFIG.SYS at boot (it wins over the loader's `video=`, which
picks among the firmware's modes). `DISPLAY WxH` switches and saves
without asking. A plain firmware framebuffer cannot change modes.

**256 colours.** OS/2 Warp 4 users picked the colours with the
resolution ("1024 x 768 x 256" on the Screen page); some programs need a
256-colour display (VisualAge Smalltalk builds its icons at the device's
bitmap format and takes only 1, 4 or 8 bits). rs2's PM can be such a
display: `VIDEO=WxHx256` in CONFIG.SYS (`x16M`, or no third number, is
true colour; 65536 colours is not offered and gives true colour), chosen
in Display (System Setup; `DISPLAY WxHx256`), or `video=WxHx256` on the
kernel command line. It takes effect at the next start: programs keep the
device's capabilities from when they started. The kernel reports it in
bit 1 of `Rs2MapDisplay`'s flags; the framebuffer stays 32 bits per pel,
and PM gives programs an 8-bit, palette-managed device as IBM's GRADD
engine describes one:

- `DevQueryCaps`: CAPS_COLORS and CAPS_PHYS_COLORS 256,
  CAPS_COLOR_BITCOUNT 8, CAPS_COLOR_TABLE_SUPPORT with
  CAPS_COLTABL_REALIZE (GRE2VMAN's `FillInCapsTable` adds REALIZE and
  TRUE_MIX at 8 bits).
- `GpiQueryDeviceBitmapFormats`: the device's format first, then the
  others in PMMERGE's order (its `QueryDeviceBitmaps32`): (1,8), (1,24),
  (1,4), (1,1); in true colour (1,32), (1,24), (1,8), (1,4), (1,1), with
  `CAPS_COLOR_BITCOUNT` 32, as display drivers with a 32-bit screen
  (Panorama, SNAP) report it: Qt's OS/2 plugin takes its image format from
  the first entry, and its 24-bit one is red, green, blue in memory where
  PM's is blue, green, red (Qt Designer's highlights came out red).
- The hardware palette (`gpi::palette::Physical`, in PM's shared state)
  starts as PMMERGE's 256-entry default palette (a 7x8x4 colour cube with
  32 greys); every pel PM draws on the screen gets the nearest of its
  colours (the screen `Surface` maps colours as it writes them, through a
  6-6-6-bit table filled in as colours are first used), so `GpiQueryPel`
  and bit-block transfers from the screen see palette colours. Memory
  bitmaps keep their pels; 8-bit bitmap bits use the same default
  palette as their colour table. The bitmaps PM makes for the display
  (pointers' and icons' colour bitmaps in POINTERINFO, system bitmaps)
  are in its format, 8 bits per pel, as IBM's device bitmaps are
  (VisualAge Smalltalk scales its icons from them).
- `GpiQueryRealColors` lists the hardware palette by physical index;
  `GpiQueryNearestColor` gives its nearest colour (LCOLOPT_REALIZED: of
  the PS's palette).
- `WinRealizePalette` for the window with the focus (or the active
  frame) gives the palette selected in the PS hardware entries as
  PMMERGE does: a colour already there is shared (not with PC_RESERVED or
  PC_NOCOLLAPSE), others take entries between the two halves of the
  default palette, which shrinks to make room (256, 128, 64, then 16
  entries, PMMERGE's `ReduceDirectDefPalette` and its
  ulDefaultPalette128/64/16), else the nearest colour. It returns the
  number of entries mapped and sets *pcclr to the hardware entries that
  changed; when some did, every queue gets `WM_REALIZEPALETTE` (mp1: the
  frame), as IBM's `WinBroadcastMsg(BMSG_POSTQUEUE)`. Other windows'
  realizations map to what is there. The full default palette comes
  back when the realized palette is deleted or its process ends.

**256 colours for one program.** A program that needs a 256-colour
display can have one while the desktop stays in true colour:
`RS2COLORS=256` in its environment. A program object's Compatibility
page (rs2's own; IBM's shell has none) sets it, as does the setup string
`RS2COLORS=256;` (`RS2COLORS=DEFAULT;` takes it away); without the
Workplace Shell, `SET RS2COLORS=256` before starting the program. Child
processes inherit it. PMWIN reads it once per process (`wants256`) and
gives that process everything above, from a second hardware palette in
the shared state (`emul8`, made when the first such program needs it,
shared by all of them): the caps, the bitmap formats with 8 bits first,
`GpiQueryRealColors`, `GpiQueryNearestColor`, `WinRealizePalette` and
the default palette shrinking, 8-bit pointer and system bitmaps. Taking
PM's lock points the screen surface at the palette of the display the
process sees (`gpiobj::own_palette`), so its pels get that palette's
colours; every other process draws in true colour. The software pointer
is drawn, and the pels under it saved and put back, in true colour
whoever moves it (in a 256-colour palette they left a square of nearly
the desktop's colour behind). Windows programs
under WIN16.DLL follow it (WIN16 asks PM's `DevQueryCaps`).
`WM_REALIZEPALETTE` still goes to every queue. Only 256 colours is
offered: a 16-colour display is a different driver (IBM's VGA), whose
capabilities and bitmap formats were not studied. On a 256-colour
display RS2COLORS changes nothing.

`RS2COLORS=24` (or `16M`) instead gives a program a 24-bit true-colour
view: CAPS_COLOR_BITCOUNT 24 and the 24-bit bitmap format first in
`GpiQueryDeviceBitmapFormats`, as the display drivers of OS/2's first
years reported true colour (drawing still goes to the 32-bit screen).
Borland C++'s OWL knows only 1, 4, 8 and 24-bit devices: its PAINT and
PEEPER examples need it (or `RS2COLORS=256`).

## Processes and input

**Shared state.** PMWIN keeps everything in one named shared memory
object (`\SHAREMEM\PMWIN\STATE`, 64 MB reserved, committed as used)
mapped at the same address in every PM process; its heap is PMWIN's
global allocator, so the window tree, queues, classes, presentation
spaces and GPI objects are ordinary Rust collections that any process
can read and free. The heap is first fit on an address-ordered free
list; freed blocks of up to 512 bytes go to a bin per size instead and
are reused from there (given back to the free list only when it runs
short), because once a big program (Delphi's IDE) has fragmented the
heap, walking the list on every small allocation and free made PM calls
slow for every process. What belongs to one process carries its pid: private
window classes (and their procedure addresses), presentation spaces, GPI
objects (regions, bitmaps, DCs, palettes), accelerator tables. Window
procedures are only ever called on the thread that owns the window's
queue; a message for a window of another thread, in any process, goes
through that thread's queue.

**Locking.** One named mutex semaphore (`\SEM32\PMWIN\LOCK`) protects the
state; every export takes it (recursively) in its trampoline. It is never
held while application code runs: an application's window procedure is
called with the lock released (built-in procedures, which are PMWIN code,
keep it), and so are waits. The lock's sections are short and run inside
DosEnterMustComplete, so a process being ended (DosKillProcess, DosExit
from another thread) finishes its update of the shared state before its
thread dies; if a thread dies holding the lock anyway (an exception in
PMWIN), the next requester gets it with ERROR_SEM_OWNER_DIED and carries
on.

**Queues and waiting.** Every message queue has a shared event semaphore.
Posting to a queue, sending to it, or invalidating one of its windows
records the queue; when a thread lets go of the lock it posts the
semaphores of the queues it gave work to. WinGetMsg waits on its
semaphore (with a timeout for the next timer) instead of polling.
WinSendMsg to another thread queues the message and waits on the
sender's own semaphore for the reply, answering messages sent to it
meanwhile; if the receiver's process ends, the sender gets 0. Activation
and focus notifications (WM_ACTIVATE, WM_SETFOCUS, WM_SHOW, WM_DESTROY of
other threads' windows) are posted, never waited for.

**The PM server.** The first message queue in the system starts
`C:\OS2\PMSRV.EXE` (next to PMWIN's directory, detached). It owns the
desktop window (painting the background) and runs:

- an input thread at time-critical priority that reads raw input
  (`Rs2ReadInput`), moves the pointer, hit-tests the shared window tree
  and posts each event at once to the queue of the thread that owns the
  target window (WM_MOUSEMOVE coalesced with one still waiting at the end
  of that queue; WM_CHAR to the window that has the focus at that moment,
  so type-ahead goes where the focus was when the key was pressed; with
  the System object's type-ahead on, keys typed while a program starts
  are held for it, WPS.md). Mouse
  capture, the disabled owners of modal dialogs and activation on click
  are handled here; frame moves and sizes started by a title bar or
  sizing border are tracked here too (the thread that owns the frame only
  starts them). Nothing in the input path waits for an application.
- process clean-up: on `EV_PROCEXIT` (and from PMWIN's DLL termination in
  a process that ends normally) the process's windows, queues, timers,
  classes, presentation spaces, GPI objects and accelerator tables go;
  threads waiting for a reply from it get 0; the next frame is activated
  and what comes to light repaints.
- the window list (Ctrl+Esc): frames, full-screen sessions and the
  command prompt launchers.

The server never waits for an application: what it sends to another
thread's window is queued like a posted message and its result dropped.
When the last PM program has ended the server ends too, and with it the
PM session (the system returns to the text session).

**The pointer.** With virtio-gpu or VMware SVGA II the pointer is a
hardware cursor that the kernel moves (`Rs2SetPointerShape`), so it keeps
up even if every PM process stopped. Otherwise the server draws it in
software with a save-under; PMWIN code that draws on the screen (in any
process) hides it around each drawing operation, within one PMWIN call
under the lock, never across application code, so a stopped program
cannot leave it hidden. A program that hides the pointer with
WinShowPointer and then stops responding gets it shown again.

The pointer's shape is a pointer object (see [Pointers and
icons](#pointers-and-icons)): uploaded to the hardware cursor when it
changes (inverted pixels become black there), or drawn in software. When
the pointer comes to another window the input thread sets the arrow;
the window's `WM_MOUSEMOVE` processing may set another (`WinDefWindowProc`
sets the arrow, entry fields and MLEs the text pointer, sizing borders
the size pointers), so a window whose program does not respond shows
the arrow. Mouse messages carry `KC_SHIFT`, `KC_CTRL` and `KC_ALT` in
mp2's high word: the kernel puts the keyboard's shift state into each
mouse event (`Rs2ReadInput`'s flags, high byte).

**The mouse wheel.** IBM's PM has no wheel message; OS/2's wheel
drivers (AMouse and the like) scroll the scroll bar of the window under
the pointer by sending its owner `WM_VSCROLL`/`WM_HSCROLL`, which every
PM program understands. rs2 does the same:

- The kernel reads the wheel of PS/2 mice (IntelliMouse, ID 3, and
  IntelliMouse Explorer, ID 4, with a horizontal wheel), USB mice and
  tablets (Wheel, and Consumer AC Pan for the horizontal one),
  virtio-input (`REL_WHEEL`, `REL_HWHEEL`), VMware's absolute pointer
  and module input devices (`ddk_input_wheel`, MODULES.md). All of them
  call `mouse::wheel(v, h)` in notches, up and right positive. While PM
  has the screen it becomes the raw event `EV_WHEEL` (9): `a` the
  notches up, `b` the notches right, flags as a mouse event's. Text and
  DOS sessions get nothing (MOUEVENTINFO has no wheel).
- The input thread posts the window under the pointer (or the one with
  the capture) the rs2-private `WM_RS2_WHEEL` (0x0FF9) or
  `WM_RS2_HWHEEL` (0x0FFA): mp1 the pointer in desktop coordinates, mp2
  the amount (120 a notch, `WHEEL_DELTA`) in the low word and the `KC_`
  flags in the high word. Disabled windows and windows outside a
  system-modal one get none.
- `WinDefWindowProc` scrolls: a scroll bar of the window (the window
  itself if it is one; for a frame its `FID_VERTSCROLL`/`FID_HORZSCROLL`;
  for another window, such as a list box, an MLE or a container, a
  visible and enabled child scroll bar of that direction) gets
  `SB_LINEUP`/`SB_LINEDOWN` (`SB_LINELEFT`/`SB_LINERIGHT`) three times a
  notch at its owner, then `SB_ENDSCROLL`. A window without one hands
  the message to its parent, so a client's wheel comes to its frame's
  scroll bar. The frame handles it itself rather than passing it to its
  client like other messages it does not know.
- The Win32 layer makes it `WM_MOUSEWHEEL` (`WM_MOUSEHWHEEL`) with the
  pointer in screen coordinates (WIN32.md); `SM_MOUSEWHEELPRESENT` is 1.

Tested under QEMU: the System Editor (MLE) and the OS/2 Window (its
frame's scroll bar, through the scroll-back) scroll three lines a notch,
with the wheel through PS/2 (`-- -machine vmport=off`), vmmouse, the USB
tablet and virtio-input (`--virtio-tablet`, `--virtio-mouse`); xtask's
typing scripts turn it with `{wheel up}`, `{wheel down}`, `{wheel left}`
and `{wheel right}`. Of QEMU's devices only the PS/2 mouse sends a
horizontal wheel.

## Windowed VIO sessions (OS/2 Window)

Text-mode (VIO) programs run in PM windows as on OS/2: `START /WIN CMD`,
DosStartSession with `SSF_TYPE_WINDOWABLEVIO`, or with
`SSF_TYPE_DEFAULT` for a program marked WINDOWCOMPAT started from PM or
from another windowed session (as OS/2 resolves the default type;
NOTWINDOWCOMPAT programs and programs started from a full-screen
session get a full-screen session, PM programs join PM).

**In the kernel** (`kernel/src/viowin.rs`, `kernel/src/api/viowin.rs`)
such a session is an ordinary session: its own `Screen` (cells, cursor,
mode, palette, blink, code page, font), keyboard queue with its input
mode, line editor and monitors, mouse queue and Ctrl+C/Ctrl+Break
target. Only the framebuffer is not its own: the screen is never drawn
there while the session is windowed. Every change of a windowed screen
bumps the screen's change counter and a global generation; the host
waits for the generation in the kernel. VioGetPhysBuf, VioScrLock and
VioScrUnLock, VioSavRedrawWait and VioModeWait fail in a windowed
session with ERROR_VIO_EXTENDED_SG (494, "The VIO call issued by a VIO
windowed program is not valid"), as on OS/2, where programs that need
them are NOTWINDOWCOMPAT and run full screen; VioSetMode accepts the
text modes (and refuses graphics modes, as it does everywhere in rs2).
The PIB and local info segment report process type 2 (VIO window) for
the text programs of a windowable session.

RS2API services for the host (32-bit, `_System`):

| Ordinal | Call |
|---------|------|
| 10 | `Rs2VioWait(PULONG pulGen, ULONG ulTimeout)`: wait until the generation differs from *pulGen (ms, -1 forever) and store it; registers the caller as the host |
| 11 | `Rs2VioQuerySessions(PRS2VIOSESSION a, ULONG cMax, PULONG pcFound, ULONG fAll)`: the windowable sessions (fAll: every session but PM's) as {sid, flags, screen change counter, leader pid, title[64]}; flags: 1 windowed now, 2 activate its window (reported once), 4 windowable, 8 PM, 0x10 foreground |
| 12 | `Rs2VioReadScreen(ULONG sid, PRS2VIOSTATE p, PUSHORT pCells, ULONG cb)`: state (change counter, columns, rows, cursor row/column, first/last cursor scan line, cell height, code page, flags: cursor shown, blink, windowed, mouse open, user font, 0x100 row 0 is a status line; font generation; 16 colours 0x00RRGGBB) and the cells |
| 13 | `Rs2VioQueryFont(ULONG sid, ULONG cy, PBYTE p, ULONG cb)`: the 256 glyphs at height 8, 14 or 16 for the session's code page (or its VioSetFont font) |
| 14 | `Rs2VioKey(ULONG sid, PINPUTEVENT p)`: a key as Rs2ReadInput reports it (character, scan code, extended flag, shift state, make/break): through the session's keyboard monitors, then its input mode (Ctrl+C, Ctrl+Break, Ctrl+S, PrtSc), to its queue; Alt+Home switches it to the full screen |
| 15 | `Rs2VioMouse(ULONG sid, LONG row, LONG col, ULONG fsButtons)`: the pointer over a cell: events into the session's mouse queue (and monitors) if it opened the mouse |
| 16 | `Rs2VioControl(ULONG sid, ULONG cmd, ULONG arg)`: 1 focus, 2 windowed (1) or full screen (0), 3 end the session (its processes are killed), 4 select any session, 5 register as the host, 6 the window was sized to show arg = cols \| rows << 16 cells (the screen takes that size, see below) |
| 17 | `Rs2VioReadHistory(ULONG sid, ULONG ulEnd, ULONG cLines, ULONG cCols, PUSHORT pCells, ULONG cb)`: the scroll back: lines ulEnd - cLines .. ulEnd, cCols cells each, oldest first (lines are numbered from the first that ever scrolled off; lines no longer kept are blank) |

The kernel keeps the last 1000 lines that scroll off a windowable
session's screen: a scroll of the whole screen, or of all of it below a
one-line status line (rs2's shell), keeps the rows that leave the top; a
clear keeps the rows down to the last one with text. RS2VIOSTATE reports
how many lines ever scrolled off (offset 108) and how many keys were
typed into the window (offset 112, Rs2VioKey key presses other than
Shift, Ctrl, Alt and the locks).

**The host**, `C:\OS2\PMVIOWIN.EXE` (`userland/pmviowin`), is an
ordinary PM program. The kernel starts it (detached) when the first
windowed session appears and there is none; it ends with the last
windowed session unless started with `/SHELL`. It has one frame window
per windowable session (title from the session's title) and never waits
for a session:

- a watcher thread waits in `Rs2VioWait` and posts one message to the
  window thread, which reads the changed screens and invalidates the
  cells that changed (at most about 50 updates a second); a program that
  hangs or spins just stops changing its screen, and the window keeps
  painting, moving, sizing and closing;
- painting renders the cells with the kernel's own fonts (unscii 8x16,
  8x14, 8x8 for the session's code page), the session's palette and
  blink/intensity setting, the cursor shape (scaled to the font) blinking
  while the window has the focus, blinking characters, and the marked
  block inverted (crate `viocell`, host-tested, written so that AVIO can
  use it later), and draws them with GpiDrawBits;
- the window takes the size of the text mode (the session's cell height
  unless a font size was chosen) and follows mode changes (`MODE
  CO80,43`); when it is smaller than the screen, the scroll bars scroll it;
- sizing the window with the mouse sizes the screen (unlike OS/2, where
  the screen stays 80 x 25 and a bigger window showed the scroll back
  above it, so CLS seemed not to clear or home the cursor): the session's
  screen takes the whole cells the window shows (20 to 132 columns, 4
  rows up to what fits the display at its cell height, for Alt+Home), the
  text stays where it is (rows above the cursor scroll into the scroll
  back when it would fall off the bottom), and VioGetMode reports the new
  size (IBM's CMD redraws its help line across it). DOS sessions keep
  their mode;
- the scroll back sits above the screen: the vertical scroll bar and
  Shift+PgUp / Shift+PgDn show it (PMWIN keeps those keys for the
  window), the view follows new output while it shows the screen (its
  last row, or as far down as the cursor when that is higher, as after
  CLS), and typing brings the screen back; marks can span it;
- a status line stays at the window's top: when something draws across
  row 0 while the cursor is on another row (CMD's `PROMPT $I` help line:
  IBM's CMD with VioWrtCharStrAtt, rs2's between `ESC[s` and `ESC[u`),
  the kernel makes TTY output scroll only the rows below it (on the full
  screen too), so only those reach the scroll back, and reports it
  (RS2VIOSTATE flag 0x100); PMVIOWIN then keeps row 0 in the window's
  top row and scrolls the rest under it. Clearing the screen (CLS,
  `ESC[2J`, a mode change) ends it until the line is drawn again;
- the system menu adds Mark, Copy, Copy All, Paste, Fullscreen (Alt+Home)
  and Font 8 x 16 / 8 x 14 / 8 x 8. Dragging with mouse button 1 marks
  the text from cell to cell, line by line (with Alt held at the press, a
  rectangular block), scrolling when the pointer leaves the window above
  or below; a click without a drag clears the mark (unless the program opened the
  mouse, which then gets the mouse events); Mark marks with the arrow keys (Shift extends, Enter copies,
  Esc cancels). Copy and Copy All put CF_TEXT on the clipboard (trailing
  blanks dropped, CR LF line ends); Paste types CF_TEXT into the session
  (line ends as Enter);
- Close (Alt+F4, the system menu, End task in the window list) asks
  whether to end the programs in the window and kills them; the window
  goes when the session ends (also when its CMD runs EXIT).

**Keys** do not go through the host. PMWIN's input thread knows the
client windows (`Rs2PmVioWindow(hwnd, sid, fl)`, private ordinal 9002)
and hands a key for the one with the focus straight to the kernel with
`Rs2VioKey`, with the scan code, the extended-key flag, the full shift
state and the release, in the order typed; Alt+Space and Alt+F4 stay
with the frame, Shift+PgUp and Shift+PgDn with the window (its scroll
back), and an open menu or the host's mark mode gets keys as
WM_CHAR. Shift keys alone are not reported to the session (PM's raw
input has no events for them).

**Alt+Home** in a window switches the session to the full screen (the
window is hidden; the session is selected like any full-screen
session); Alt+Home there brings it back into its window and PM to the
front. Selecting a windowed session (DosSelectSession, the text window
list) activates its window in PM; Alt+Esc skips windowed sessions.

**The PM window list** (Ctrl+Esc) lists the frames (VIO windows among
them), the full-screen text sessions (switching to one selects it, End
task ends its processes) and two launchers: "Command prompt (window)"
and "Command prompt (full screen)" (DosStartSession of `%COMSPEC%`).

**Booting into PM with a command prompt window**: run the host as the
shell. In CONFIG.SYS

    SET COMSPEC=C:\OS2\CMD.EXE
    PROTSHELL=C:\OS2\PMVIOWIN.EXE /SHELL

(COMSPEC must name the command processor: it defaults to the shell). For
a development run, put `init=OS2\PMVIOWIN.EXE -- /SHELL` in
`work/cmdline.txt`. With `/SHELL` the host opens a command prompt window
when there is none at start and keeps running when the last window
closes (Ctrl+Esc offers new prompts). The default boot (`PROTSHELL=`
CMD.EXE) is unchanged.

## AVIO: VIO presentation spaces in windows

A PM program can draw text cells in a window with the VIO calls (IBM's
"advanced VIO"): `VioCreatePS` makes a presentation space of cells
(rows, columns, two or four bytes a cell), `VioAssociate` ties it to a
window's device context (`WinOpenWindowDC`), and the ordinary VIO calls
with the PS's handle as their last argument (`VioWrtCharStr`,
`VioWrtCellStr`, `VioWrtNCell`/`NChar`/`NAttr`, `VioWrtCharStrAtt`,
`VioReadCellStr`/`CharStr`, the four `VioScroll*`, `VioWrtTTY`,
`VioGet`/`SetCurPos`, `VioGet`/`SetCurType`, `VioGetMode`, `VioGetBuf`,
`VioShowBuf`) work on its cells instead of the session's screen.
`VioShowPS`, `VioSetOrg`/`VioGetOrg` (the cell at the window's top left),
`VioGet`/`SetDeviceCellSize` (8 by 8, 14 or 16, rs2's VIO fonts),
`VioCreateLogFont`/`VioDeleteSetId`/`VioQuerySetIds` (kept; cells are
drawn in the VIO font), `VioQueryFonts` (none) and `VioDestroyPS` complete
the set (VIOCALLS 55-66).

The kernel keeps the presentation spaces (`kernel/src/api/avio.rs`): the
cells live in the program's memory (what `VioGetBuf` returns), and each
call records the cells it changed. PMWIN draws them
(`userland/pmwin/src/avio.rs`): as the program goes back to its message
loop and as it ends a paint, it asks the kernel for presentation spaces
of the process with changes (`Rs2AvioQuery`, RS2API 500; the font comes
from `Rs2AvioFont`, 501) and renders the changed cells with crate
`viocell` into the window (attribute bit 7 brightens the background; the
cursor shows while the window has the focus). A program repaints on
`WM_PAINT` with `VioShowPS`, as on OS/2, or leaves it to
`WinDefAVioWindowProc` (PMVIOP.DLL, userland/pmviop: IBM's ordinal 30, a
16-bit `_pascal` entry as both Toolkit libraries import it), which
draws the whole presentation space of the window's DC (PMWIN's
`Rs2AvioPaint`, private ordinal 9032) and validates the window, and
passes other messages to `WinDefWindowProc`. IBM's PMVIOP has nothing
else programs import: its other entries are the VIO window (shield),
console and Win-OS/2 clipboard internals of BVHWNDW, PMVDMP, SEAMLESS and
PMMERGE, which rs2 does not have (PMVIOWIN.EXE and VDM.EXE do that
work). PMXTEST checks the calls, what the window shows and
`WinDefAVioWindowProc` (`PMXTEST AVIO`).

## Programs that stop responding

A queue is *not responding* when something (a posted or sent message, or
something to paint) has been waiting for it longer than the hang time
without its thread coming for messages (WinGetMsg/WinPeekMsg); a thread
blocked in WinGetMsg is never hung. The hang time is 2000 ms by default
and set in CONFIG.SYS with

    SET PM_HANGTIME=milliseconds

(250 to 600000; the server reads it from its environment). For such a
queue the server, every 250 ms or when woken:

- marks it and repaints its frames' title bars grey with
  "(not responding)";
- paints a placeholder wherever its windows need painting: frames and
  the built-in controls (title bar, menus, min/max buttons, scroll bars,
  buttons...) through their own drawing code, application windows with a
  plain dialog-background fill. The update regions stay, so when the
  thread comes back it gets WM_PAINT for everything that was covered;
- handles clicks on its windows: the frame is activated and raised (the
  activation messages are posted to the program for later), the title bar
  moves it, the sizing border sizes it, the min/max buttons hide it; a
  click in a client window waits in the queue like any input. A capture
  held by one of its windows is dropped;
- lists it in the window list as "(not responding)", where End task ends
  the process (DosKillProcess; a program that responds gets SC_CLOSE
  instead) and Switch to shows and activates its frame.

When the thread reads its queue again the mark goes, the title bars
repaint, and the program catches up with its queued input and paints.
Keys typed meanwhile went to the window that had the focus when they were
typed, also if that was the stopped program's.

**The rescue screen (Ctrl+Alt+W).** For when the window list cannot help
(the desktop itself stuck, or PM's lock held so nothing in PM moves), in
the spirit of OS/2's WatchCat. `OS2\RESCUE.EXE` (userland/rescue), started
detached by `RUN=` in CONFIG.SYS, waits on the event semaphore
`\SEM32\RS2\RESCUE`; the kernel posts it when Ctrl+Alt+W is pressed,
before the key would go to PM. It shows a text pop-up (VioPopUp) over
whatever is on the screen:

- the processes (`Rs2QueryProcesses`: pid, parent, threads, P for PM
  programs, L for the holder of `\SEM32\PMWIN\LOCK`); a process that
  keeps PM's lock all through half a second is named at the top, since
  everything in PM waits for it;
- E ends the chosen process after Y (`Rs2KillProcess`: any process, not
  only a descendant). Ending PMSHELL restarts the desktop (the kernel
  starts PROTSHELL again); ending the lock's holder frees PM (the next
  thread gets ERROR_SEM_OWNER_DIED and carries on);
- S appends a report to `RS2HANG.TXT` on the boot drive: the processes
  and every thread's state and kernel stack (`Rs2QueryThreadReport`, what
  Ctrl+Alt+F12 writes on the serial port), then PM's own view: RESCUE
  posts `\SEM32\RS2\PMSTATE`, the PM server's input thread (it takes
  PM's lock at least every 100 ms) writes RS2PM.TXT and posts
  `\SEM32\RS2\PMSTATED` (PMWIN's `report.rs`): the capture, focus and
  active windows, each message queue (waiting for messages, waiting for
  the reply to a message it sent and to which window, in a modal loop
  such as `WinProcessDlg` or `WinTrackRect`, tracking a menu, not
  responding) and the top-level windows in z-order (class, title,
  position, visible, disabled, minimized, needing paint, queue, owner).
  No answer within 3 seconds is reported too: a thread keeps PM's lock;
- F5 refreshes, Esc ends the pop-up and PM repaints.

## The switch list

The switch list (`WinAddSwitchEntry`, `WinChangeSwitchEntry`,
`WinQuerySwitchEntry`, `WinRemoveSwitchEntry`, `WinQuerySwitchHandle`,
`WinQuerySwitchList`, `WinSwitchToProgram`) is PM state kept by PMWIN
(rs2-private ordinals 9010-9016); PMSHAPI's entry points call them
through the process's PMWIN (PMSHAPI does not import it: text-mode
programs load PMSHAPI too). Entries are checked as IBM's PMWIN does
(visibility flags, the caller's process when idProcess is 0, titles cut
at 60 characters); a frame created with `FCF_TASKLIST` gets an entry
whose title follows the frame's until the program sets one (an entry
the program adds for the frame replaces it). Entries go when their
process ends, a frame's own entry with the frame. The window list
(Ctrl+Esc) shows frames by their entry's title, leaves out
`SWL_INVISIBLE` entries and also lists entries without a frame of their
own.

## PMMERGE ordinals

On OS/2 Warp 4, PMWIN, PMGPI and PMSHAPI forward most entry points to
PMMERGE.DLL, and some programs (OS/2's Klondike and Chess) import
PMMERGE's ordinals directly. rs2's PMMERGE exports, for every one of
those that rs2 implements, IBM's PMMERGE ordinal as an entry that jumps
to rs2's PMWIN or PMSHAPI export: `userland/pmmerge/ibm-forwards.txt`
(IBM's map, from crates/os2-exe's `lximage` "forward" lines) and
`tools/scripts/gen_pmmerge_forwards.py`, which `gen_pm_exports.py` runs
after regenerating PMWIN's or PMSHAPI's exports.

## The graphics engine (PMGRE)

OS/2's GPI is a layer over the graphics engine (GRE): PMGPI and PMWIN
call it through `Gre32Entry2` ... `Gre32Entry10` (N arguments: usually a
device context first, a placeholder the engine fills in second to last,
and the function number last), and some programs call it themselves
with the Toolkit's `GreXxx` macros (pmddim.h). IBM's PMGRE.DLL only
forwards to PMMERGE, whose dispatcher (`Dispatch32`, studied with
`pmmrggre.sym`) works on the function number's low word: bit 0x4000
says the first argument is a DC, which it checks (an unknown one is
PMERR_INV_HDC, and the call returns the function's default value from
a table by the low byte: -1 for GreGetPel, GreGetBitmapBits, the colour
queries, GreEscape ..., else 0); the high word (COM_DRAW, COM_TRANSFORM
...) is replaced by the DC's own flags, so programs pass 0 there; the
low 9 bits index the device's function table, filled from the display
driver and the engine, whose empty slots fail with
PMERR_DEV_FUNC_NOT_INSTALLED and 0.

rs2 has no presentation drivers, so its PMGRE (`userland/pmgre`) hands
each call to PMWIN (`Rs2GreEntry`, private ordinal 9033: the arguments'
address on the caller's stack and their count), whose `gre.rs` checks
the DC as IBM's dispatcher does (rs2's DC handles are even, so only
the lowest bit is cleared: `hdc | 1` is the DC's own PS) and runs the
functions programs on the CD use on the DC's presentation space (the
one the program associated with it, which holds a memory DC's bitmap,
else the DC's own), in device coordinates:

| Function | Number | |
|----------|--------|-|
| GreBitblt | 0x6026 | `GpiBitBlt` between the two DCs (target corners with the top right exclusive, then the source's); BITBLTATTRS colours for monochrome sources |
| GreSaveScreenBits | 0x402C | keeps the pels of a rectangle of the DC; returns a handle |
| GreRestoreScreenBits | 0x402D | `RSB_RESTORE` (1) puts them back, inside the given rectangle; `RSB_FREE` (2) forgets them |
| GreGetDCOrigin | 0x40BA | where the DC's device space starts on the screen (a window DC's window, else 0, 0) |
| GreQueryDeviceCaps | 0x40D1 | `DevQueryCaps` |
| GreEscape | 0x40D2 | `DevEscape` |
| GreGetHandle, GreSetHandle | 0x4203, 0x4204 | eight handles kept per DC |
| GreSetDCOwner, GreSetBitmapOwner | 0x420B, 0x021A | succeed (a bad bitmap: PMERR_INV_HBITMAP) |
| GreQueryEngineVersion | 0x020A | 0x23F, Warp 4.5's |

Every other function number fails as an empty slot does. PMGRE also
exports `InnerGre32EntryN` (72-80, the engine's reentry, the same way)
and `GetDriverInfo32` (37: a presentation driver's data for a DC or
bitmap; there are none, so -1). Its 16-bit entries, the `SSAlloc*`
memory and `RamSem*` calls, `SetDriverInfo32`, `PostDeviceModes32` and
`PostEscape32` are display and printer driver interfaces and are left
out. On IBM's GRADD display drivers GreSaveScreenBits is not supported
(it returns 0: the engine's `SaveScreenBits32` does nothing and no
GRADD driver fills the slot); rs2's works (programs that probe it, as
COMETRUN does, fall back to blits when it returns 0). The
`RSB_` values are not in the Toolkit; COMETRUN's use of them (1 right
after a trial save, 3 to erase) is what they rest on.

Programs on the media that import PMGRE: COMETRUN.EXE and COMETDLL.DLL
(Comet cursor: GreBitblt, GreSave/RestoreScreenBits, GreGetDCOrigin,
GreSetDCOwner, GreSetBitmapOwner, GetDriverInfo32), WPPRINT.DLL and the
printer installer's DRVINST.DLL (Gre32Entry4), the Toolkit's KIUTIL.DLL
(GreGetHandle) and DIVE sample GAMESRVR.DLL, Java 1.1.8 and 1.3
(JAVAW.DLL, AWT.DLL: GreQueryEngineVersion, font handles, GreEscape,
GreSetupDC); IBM's PMGPI, PMSPL, PMWINX (Open32) and THAILIB, whose
rs2 versions do not need it; and the display and printer drivers.
COMETDLL is also a display driver *hook* (it exports
`OS2_PM_DRV_ENABLE`: OS/2 loads it into the engine to hide the comet
around other programs' drawing, and sets a flag in its
`GlobCometData`); rs2 cannot load engine hooks, so COMETRUN runs only
when started as `COMETRUN force` and is enabled in OS2.INI
(`PM_ControlPanel` `CometCursor`, a 64-byte record the Mouse settings
write; its fifth ULONG is the on switch). It then draws its trail on
the display opened with `OD_DIRECT`: saved screen bits under each comet,
AND and OR blits of a mask and image from a memory bitmap, erased as
the pointer moves on and when it stops. GPITEST checks the engine
calls.

## 16-bit PM programs (the OS/2 1.x API)

16-bit PM programs (OS/2 1.x and early 2.x ones such as Seek and Scan and
PMCHKDSK: 16-bit code, NE or LX) import PMWIN, PMGPI, PMSHAPI and HELPMGR
ordinals below 700 (and some PMMERGE ones): `_pascal far` functions
whose integers are 16-bit where the 32-bit API has 32-bit ones, whose
pointers are 16:16, and whose structures (SWP, QMSG, CREATESTRUCT,
WNDPARAMS, OWNERITEM, TRACKINFO, CLASSINFO, SWCNTRL, HELPINIT ...) have
16-bit fields. IBM implements them in PMMERGE as 16-bit stubs into a
common thunk; rs2's are:

- **Entries.** PMWIN has them all (`src/win16.rs`): PMWIN ordinals as
  IBM's, the 16-bit GPI at 4000 + the PMGPI ordinal (as the 32-bit GPI).
  PMGPI and PMMERGE export LX forwarders to them (elf2lx writes
  `NAME=MODULE.ordinal` export lines as forwarder entries). PMSHAPI
  (`shapi16.rs`: Prf16*, the Win16 profile calls on HINI_PROFILE, the
  switch list) and HELPMGR (`help16.rs`) have their own. The 16-bit
  entries are exported under IBM's upper-case names (`WINCREATEWINDOW`,
  the 32-bit one is `WinCreateWindow`): 16-bit programs look names up so
  (Seek and Scan finds `WINCREATEHELPINSTANCE` with DosGetProcAddr) and
  the loader matches case-sensitively first.
- **Argument types.** `userland/pmwin/ibm-16bit.txt` lists every 16-bit
  entry's arguments, read from the descriptor IBM's 16-bit stubs pass to
  their thunk in EDX (low nibble the count, then 2 bits per argument from
  the last: 32-bit, far pointer, unsigned or signed 16-bit).
  `tools/scripts/gen_win16.py` makes `src/win16_table.rs` from it: the
  ~350 entries whose arguments only need widening and flat pointers call
  the 32-bit export through one table-driven thunk; about 40 have
  handlers (messages, QMSG, SWP, procedures, clipboard selectors, hooks,
  dialogs). Run it before `gen_pm_exports.py` (which appends each DLL's
  `exports.extra`).
- **Thunks** (`userland/thunk16`). `entries16_pascal!` makes the 16-bit
  stubs (`mov ax, N; call common; retf SIZE`) and the common code: it
  switches to a 32-bit stack of the thread, one per nesting depth (a
  16-bit window procedure called from PMWIN may call PMWIN again), and
  records the caller's SS:SP and DS in spare TIB fields (`fs:[0x30]`,
  `fs:[0x38]`; rs2's TIB blocks are 0x40 apart and use 0x30), which every
  DLL's thunks share. `call16` calls 16-bit code from 32-bit code below
  that SS:SP, with that DS (a thread that never ran 16-bit code gets a
  16-bit stack of its own).
- **Window procedures and hooks** (`src/cb16.rs`). Inside PMWIN every
  procedure is a 32-bit address: a 16-bit procedure becomes one of 256
  32-bit stubs (per process) that converts the message and calls it on
  the 16-bit stack; a 32-bit procedure handed to 16-bit code (the old
  procedure from WinSubclassWindow, QWP_PFNWP, CLASSINFO) one of 128
  16-bit stubs that calls it. Each turns back into the original when it
  goes the other way, so subclassing and unsubclassing round-trip. `msg::call`
  runs the 32-bit stubs as application code (without the PM lock). Hooks
  are called the same way (see [Hooks](#hooks)); their structures are
  passed as they are, except the help hook's.
- **Messages.** As IBM's PMMERGE (a table by message number), the 32-bit
  form is the canonical one: messages from 16-bit code (WinSendMsg,
  WinPostMsg, WinDefWindowProc, WinDispatchMsg ...) are converted when
  they come in and converted again for a 16-bit procedure: plain pointers
  (list box and menu item texts, MLE buffers, RECTLs), and copies of SWP,
  CREATESTRUCT, WNDPARAMS, OWNERITEM, TRACKINFO and QMSG structures,
  copied back after the call. WM_INITDLG and WM_CONTROL parameters and
  application messages pass as they are.

`WinCatch`/`WinThrow` (PMWIN 248/249) are 16-bit code in `win16.rs`, as
IBM's: the CATCHBUF (16 bytes) holds the return address, BP, SP, SI, DI,
DS and SS, and `WinThrow` of 0 returns 1. A throw out of a 16-bit window
procedure that PMWIN called leaves thunk16's 32-bit frames behind;
thunk16 records the 16-bit SS:SP of each nesting depth and forgets the
depths a new call comes from as high or higher on the same stack. (A
throw past PMWIN into 32-bit code that called 16-bit code, CTLTEST's
case, cannot return there: only programs whose outermost code is
16-bit throw that way.) The 16-bit program list calls (PMSHAPI 50-60)
convert IBM's 16-bit PROGDETAILS (64 bytes: byte-sized PROGTYPE, a
16-bit SWP) and PROGTITLE (byte-sized PROGTYPE) as PMMERGE's
PDETAILS16TO32 does.

**Not done.** The 16-bit heap (WinCreateHeap, WinAllocMem ...),
DDE, WinCallMsgFilter,
16-bit GPI calls whose structures differ (bitmap headers are passed as
they are), posted messages carrying converted structures, the class
"thunk procedures" (WinSetClassThunkProc). WIN16BUILDPTRHANDLE (PMWIN
310, which PMSHLTKT imports) returns 0. CTLTEST checks the entries, a
16-bit window procedure and the conversions (`userland/ctltest/src/pm16.rs`).

## Status

Milestone 1 works: the unmodified Toolkit `hello.exe` shows its window,
which can be moved by its title bar and closed, after which the system
returns to the text session. Several PM programs run at once (see
[Processes and input](#processes-and-input)), with cross-process window
order, activation and repainting.

Milestone 2 works: the Toolkit samples `hello.exe` (menu bar,
accelerators), `dialog.exe` and `template.exe` run unmodified, with
mouse and keyboard. What PMWIN has:

- Frames with their controls as real child windows laid out around the
  client: title bar (`WC_TITLEBAR`, moves the frame), system menu
  (`FID_SYSMENU`: Restore/Move/Size/Minimize/Maximize/Hide/Close/Window
  list, enabled to match the frame; double click closes), min/max
  buttons (see [Minimizing](#minimizing)), menu
  bar (`FCF_MENU`), frame scroll bars; sizing borders resize the frame.
  The frame passes `WM_COMMAND`, `WM_CONTROL`, scroll and menu
  notifications and application messages (`WM_USER` and up; IBM's frame
  passes everything it does not process) to its client. It lays out its
  controls as IBM's does, by asking its window procedure:
  `WM_QUERYFRAMECTLCOUNT`, then `WM_FORMATFRAME` with an SWP array (the
  client last) that it applies with the SWPs' `SWP_SHOW`/`SWP_HIDE`, so
  a subclassed frame adds controls of its own (OS/2's Icon Editor puts
  its status line and palette there). `WM_CALCFRAMERECT`
  (`WinCalcFrameRect`) converts between frame and client rectangles. A
  frame created with `FCF_SHELLPOSITION` stays without a size (its
  client gets no `WM_SIZE`) until it is first shown, as on OS/2;
  `FCF_TASKLIST` gives it a switch entry (see [The switch
  list](#the-switch-list)). As in IBM's PMWIN, the frame's window
  procedure makes a window a frame when it gets `WM_CREATE` with the
  FRAMECDATA (`WinCreateStdWindow` and dialog frames pass one), so a
  class an application registers with WC_FRAME's procedure (from
  `WinQueryClassInfo`) and creates with `WinCreateWindow` gets its frame
  controls too (EPM's edit frames); a child with id `FID_CLIENT` is the
  client however it was made. As IBM's `WinFrameWndProc`, a frame
  passes `WM_ACTIVATE` on to its client (EPM's edit window learns
  from it that it is the active one) and every message from 0x213 up
  that it does not process itself (all but its own 0x407/0x408/0x43e/
  0x43f, the mouse messages 0x410-0x428, 0x691 and the bidi
  0xbd0-0xbd3): the help manager's HM_ messages, `WM_USER` and up, and
  the secondary-window library's 0x54c-0x559 that MINSTALL and
  Multimedia Setup's SW.DLL send to their frames (`WinDefaultSize`'s
  0x557). The built-in classes have IBM's window
  words (the frame 0xAC bytes, the controls 8); frames answer
  `QWS_XRESTORE`..`QWS_CYRESTORE` and `QWS_XMINIMIZE`/`QWS_YMINIMIZE`.
- The text cursor (`WinCreateCursor`, `WinShowCursor`,
  `WinDestroyCursor`, `WinQueryCursorInfo`), with IBM's rules
  (`crates/pmwin/src/cursor.rs`): one in the system, created hidden
  (one `WinShowCursor(TRUE)` shows it), drawn by inverting its rectangle
  in the window's visible region (solid, `CURSOR_FRAME` one border wide,
  `CURSOR_HALFTONE` every other pixel; the cx or cy 0 means the border
  width), `CURSOR_SETPOS` moves it, `CURSOR_FLASH` blinks it at
  `SV_CURSORRATE` through `WM_TIMER` `TID_CURSOR` (0xFFFF), which
  `WinDefWindowProc` handles; `WinBeginPaint` hides it while its window
  paints and `WinEndPaint` shows it again; it goes with its window.
- DDE: see [Dynamic data exchange](#dynamic-data-exchange-dde).
- `WinStoreWindowPos`/`WinRestoreWindowPos` (PMWP.DLL) keep a window's
  position, size, minimized/maximized state, restore and minimize
  positions and sizing border in OS2.INI in the Workplace Shell's record
  (`crates/pmwin/src/winpos.rs`), scaled when the screen size changed;
  presentation parameters are not stored, and those of a record OS/2
  wrote are skipped.
- Printing: PMSPL.DLL is a spooler (queues, printers, ports, jobs in
  `\SPOOL`), PMSPOOL.EXE runs it, PMPRINT.QPR prints jobs, and PMWIN's
  GRE has a PostScript printer driver (`DevOpenDC` with `OD_QUEUED`,
  `OD_DIRECT` and `OD_INFO` for a queue or printer, the print escapes,
  `DevQueryCaps`, `DevQueryHardcopyCaps`, `DevQueryDeviceNames`,
  `DevPostDeviceModes` with a job properties dialog; presentation
  spaces on a printer DC draw through `gpi::psdev`). See
  [PRINTING.md](PRINTING.md).
- Metafiles and retained segments: see [Metafiles and
  segments](#metafiles-and-segments).
- `WinSetClipbrdViewer` sends the new viewer `WM_DRAWCLIPBOARD` at once
  (mp1 the clipboard owner), as `WinCloseClipbrd` does after a change.
- Resources through `DosGetResource`: menu templates (nested submenus),
  dialog templates, accelerator tables, string and message tables
  (`WinLoadString`, `WinLoadMessage`), bitmaps for `SS_BITMAP` statics.
- Menus (`WC_MENU`): menu bars, title-bar buttons and pull-down/pop-up
  menus (each submenu is a hidden menu window shown beside its item).
  Menu mode with the mouse (click or drag) and the keyboard (F10,
  Alt+mnemonic, arrows, Enter, Esc, letters), `WM_INITMENU` (as IBM's
  MenuSummon: for each menu shown, none for a menu bar entering menu
  mode; a submenu without items stays hidden and its item is chosen),
  `WM_MENUSELECT`, `WM_MENUEND`, `WM_COMMAND`/`WM_SYSCOMMAND`/`WM_HELP`
  from items, check marks, disabled items, separators, accelerator text
  after a tab; the MM_* messages (insert, delete, remove, query/set item,
  attributes, text, positions, select, start/end menu mode, rects);
  `WinLoadMenu`, `WinCreateMenu`, `WinPopupMenu`. As in PM, the focus
  window keeps the focus during menu mode (it gets no `WM_SETFOCUS`);
  the queue's keys go to the menu, also keys typed before the menu
  opened.
- Conditional cascades (a submenu of style `MS_CONDITIONALCASCADE` with a
  default from `MM_SETDEFAULTITEMID`): the item's arrow is drawn as a
  button. A click on the arrow, or Right, shows the submenu, its default
  marked with a diamond; a click on the text, Enter or the item's letter
  chooses the default. As Warp 4's, a menu follows the pointer only while
  a button is down. Windows' menus follow a passing pointer, so W32USER
  asks for that for its queues with the private `Rs2MenuHover` (PMWIN
  9045). SHELLTST checks these.
- Accelerators: tables of frames and of the queue are applied to WM_CHAR
  as the message loop takes it (`WinLoadAccelTable`,
  `WinCreateAccelTable`, `WinSetAccelTable`, `WinTranslateAccel`, ...),
  plus the system keys F10, Alt+F4, Alt+Space, Shift+Esc, Alt+F5,
  Alt+F9, Alt+F10 and Alt+F11; commands of
  disabled menu items are not sent. Each frame from the focus window up
  also offers the key to its menu (IBM's `FrameTranslateAccel`): an
  Alt+letter mnemonic of a frame's action bar goes to that frame, also
  from inside an MDI document frame that has no menu.
- Dialogs: `WinLoadDlg`, `WinCreateDlg`, `WinProcessDlg` (modal loop,
  owner disabled; clicks on it bring up the dialog), `WinDlgBox`,
  `WinDismissDlg`, `WinDefDlgProc` (Tab/Shift+Tab, arrows within groups,
  Enter for the focused or default push button, Esc, mnemonics with or
  without Alt, `SC_CLOSE` as `DID_CANCEL`), `WM_INITDLG` with focus
  choice, `WinEnumDlgItem`, `WinSendDlgItemMsg`, `Win{Query,Set}DlgItem
  {Text,Short}`, `WinMapDlgPoints`. The dialog procedure is in place
  before the controls are made, so owner-drawn controls'
  `WM_MEASUREITEM` reaches it before `WM_INITDLG` (as IBM's). Template
  sizes are the area inside
  the frame controls; a dialog unit is 2x2 pixels (8x16 system font).
  Unknown control classes become placeholder frames. The actual owner of
  a dialog is the ancestor of `hwndOwner` that is a child of the
  dialog's parent (a client window's frame). `WinDefDlgProc` for a
  window that is not a dialog calls the window's class procedure (a
  control subclassed with a procedure that passes the rest to
  `WinDefDlgProc`, as the System Editor does). A template whose window
  is not a frame creates that class (PMREXXIO's input line is an entry
  field), subclassed by the dialog procedure.
- Focus and activation: activating a frame gives it the focus, which it
  passes on to `QWL_HWNDFOCUSSAVE` (the window that last had it, or one
  the application set) or its client, so the client hears that the
  focus came from the frame. As in IBM's PMMERGE, `WinSetActiveWindow`
  with a window that is not a frame activates the frame around it
  (`WM_QUERYFOCUSCHAIN` `QFC_FRAME`), and `SWP_ACTIVATE` on a frame
  inside another window (an MDI document window) brings it to the top
  of its siblings and gives the focus straight to the window it saved
  or its client (IBM's frame does so on `WM_ADJUSTWINDOWPOS`,
  `FrameSetFocus`), which makes its top-level frame active; every frame
  around the focus window remembers it.
- `WinDefWindowProc` as IBM's: `WM_BUTTON1DOWN`/`2DOWN`/`3DOWN`
  activate the window's frame (`WinSetActiveWindow`), then the button
  messages a window does not use (down, up, double click) go to its
  owner, with the pointer position mapped into the owner's coordinates;
  `WM_CHAR` goes to the owner; `WM_HELP` to the parent. The frame
  procedure activates itself on a button going down and passes no
  button message on. So a click on Borland C++'s editor (a client in
  an MDI document frame) gives it the focus. Keys a page of a notebook
  does not use reach the notebook through the owner chain (page dialogs
  are loaded with the notebook as owner).
- Painting order as PM's: invalidating a window that does not clip its
  children (`WS_CLIPCHILDREN`) invalidates its whole subtree, also
  inside a child that clips its own (it paints over them all; Borland's
  MDI client around its document frames); bringing a window to the top
  repaints only what its siblings above covered (clicking the active
  window repaints nothing); what `WinUpdateWindow` paints is taken out
  of the update regions of every window around it that does not clip
  its children (not only the parent), so they do not paint over it
  later (Borland's project list inside a document frame inside the MDI
  client). IBM's `XUpdateWindow` leaves such a window for later
  instead, but rs2 also invalidates a parent where a child is shown,
  which would keep it waiting.
- What a change repaints, as IBM's PM: a window shown, hidden, moved,
  reshaped or destroyed invalidates, in each window under the changed
  area, only that window's visible region there; never the windows
  above it (`Desktop::above`, `invalidate_screen_below`), except
  siblings a window without `WS_CLIPSIBLINGS` paints over
  (`above_painted`). Raising a frame (activation, `HWND_TOP`) brings the
  windows it owns along as one change (`Desktop::raise`, as IBM's
  FrameAdjustFramePos), and each repaints only what it did not show
  before; a tool palette nowhere near the change gets no `WM_PAINT`
  (Open Watcom's Dialog Editor's toolbox was repainted on every click,
  and its hook then faulted). `CS_SYNCPAINT` and `CS_SAVEBITS` get no
  special handling here.
- Controls, each a registered class with its own window procedure:
  `WC_BUTTON` (push, default, check box, radio, 3-state and their
  automatic kinds, `BM_*`, `BN_CLICKED`), `WC_STATIC` (text with DT_*
  layout and mnemonics, group boxes, rectangles, frames, bitmaps),
  `WC_ENTRYFIELD` (editing, selection, insert/overwrite, scrolling,
  text limit, `ES_MARGIN`, `ES_READONLY`, `ES_UNREADABLE`, `EM_*`,
  `EN_*`), `WC_LISTBOX` (single and multiple selection, scrolling with a
  scroll-bar child, keyboard, `LM_*`, `LN_*`), `WC_SCROLLBAR` (arrows,
  paging, proportional slider tracking, `SBM_*`, `WM_VSCROLL`/
  `WM_HSCROLL`), `WC_MLE`, `WC_COMBOBOX`, `WC_SPINBUTTON`, `WC_SLIDER`,
  `WC_CIRCULARSLIDER`, `WC_VALUESET` and `WC_NOTEBOOK` (see [Standard
  controls](#standard-controls)).
  `WM_QUERYDLGCODE` and `WM_MATCHMNEMONIC` tell the dialog manager
  about them; entry fields, MLEs, combo boxes and spin buttons use the
  clipboard (Shift+Del, Ctrl+Ins, Shift+Ins, `EM_CUT`/`COPY`/`PASTE`).
- Double clicks (`WM_BUTTONnDBLCLK`), `WM_CREATE` with a CREATESTRUCT,
  `WinSetParent`, `WinWaitEventSem`.
- Threads and processes: see [Processes and input](#processes-and-input)
  (`template.exe` uses an object window on a second thread).
  `WinMessageBox` is a modal dialog built from a template; lines longer
  than 2/5 of the screen are broken at blanks (IBM's message box has a
  text field of fixed width drawn with `DT_WORDBREAK`), up to 2/3 of the
  screen high. `WinDestroyWindow` works only on the calling thread's
  windows (PMERR_CALL_FROM_WRONG_THREAD, as IBM's checks the window's
  queue). Dialogs made from templates clip their controls only if the
  template has `WS_CLIPCHILDREN` (rs2's other frames always do): the
  dialog paints under them, and frame statics (`SS_FGNDFRAME`,
  `SS_HALFTONEFRAME`, `SS_BKGNDFRAME`) are `TRANSPARENT` (drawing only
  their outline). `WinWaitMsg`, `WinGetClipPS` (clipping chosen by
  `PSF_CLIPCHILDREN`), `WinSetSysModalWindow`/`WinQuerySysModalWindow`
  (the window, its children and the windows it owns get all keyboard and
  mouse input, and Ctrl+Esc brings up no window list: the Workplace
  Shell's lockup) and the calls debuggers use on the debuggee's queues
  (`WinQueueFromID`; `WinQuerySendMsg` finds none and `WinReplyMsg`
  fails; `WinThreadAssocQueue` and `WinLockInput` are accepted without
  effect; PMWIN 990-995, not in the Warp 4 Toolkit) are there for
  Borland's IDE and Turbo Debugger.
- `HELPMGR.DLL` (see [The help manager](#the-help-manager-helpmgrdll-and-viewexe)), the
  file and font dialogs of `PMCTLS.DLL` (see [Standard
  dialogs](#standard-dialogs)), the clipboard and atom tables (see [The
  clipboard](#the-clipboard)), `WinTrackRect` (rectangle tracking with
  the mouse or the keyboard), rectangle helpers (`WinSetRect`,
  `WinIntersectRect`, ...), `WinUpper` and the code page calls (per
  queue: `WinSetCp`), hooks (see [Hooks](#hooks)), owner drawing (see
  [Owner drawing](#owner-drawing)), `WinFlashWindow`,
  `WinGetMaxPosition`/`WinGetMinPosition`, `WinQueryObjectWindow`.

The OS/2 System Editor (E.EXE) runs unmodified: see
[COMPATIBILITY.md](COMPATIBILITY.md#presentation-manager-programs).
rs2 ships its own E.EXE in its place (see [The System
Editor](#the-system-editor-eexe)).

Milestone 3 (GPI breadth) works as far as the GPI is concerned: every
PMGPI import of the Toolkit samples `graphic.exe`, `clipbrd.exe`,
`jigsaw.exe` and `palette.exe` is implemented; `palette.exe` and
`clipbrd.exe` run end to end. `RS2\GPITEST.EXE` runs
self-checks on memory bitmaps and shows the primitives in a window.
The GPI covers:

- Presentation spaces on window DCs (`WinOpenWindowDC`), memory DCs
  (`DevOpenDC` `OD_MEMORY`), the display opened directly (`OD_DIRECT`
  with the `DISPLAY` driver: draws on the whole screen, over every
  window) or none (`GpiCreatePS`, `GpiAssociate`,
  `GpiResetPS`); a window PS follows its window's visible region, and
  `WinBeginPaint` can borrow it. `DevQueryCaps` describes a 24-bit,
  96 dpi display.
- Presentation spaces are handed out as IBM's PMGPI and PMWIN do it
  (studied in PMGPI's `GPI32CREATEPS`/`FullCreatePS` and PMMERGE's
  `GetCe`, `CreateCe`, `ReleasePS`, `DestroyWindowCacheEntries`,
  `DestroyQueueCacheEntries`). IBM sets no count per process: normal
  presentation spaces are the process's own memory, the cached micro
  PSs of `WinGetPS`/`WinBeginPaint` come from one system cache that grows
  as needed (the first message queue makes five) and reuses released
  entries. What it enforces, rs2 does too: `GpiCreatePS` wants page units,
  a page size unless the PS is associated (PMERR_INV_PS_SIZE, null),
  a micro or ink PS associated (an ink one in PU_PELS;
  PMERR_INV_OR_INCOMPAT_OPTIONS) and one presentation space per device
  context (PMERR_DC_IS_ASSOCIATED); `WinReleasePS` releases cached
  presentation spaces only (PMERR_INV_HPS for others); a cached PS is
  released when its window is destroyed and when the message queue of
  the thread that got it is destroyed (and all of a process's when it
  ends). PMERR_PS_BUSY (two threads in one PS at once) cannot happen:
  PMWIN serialises its calls. PMXTEST checks these (`PMXTEST PS`).
- Transforms: model and default viewing matrices (`TRANSFORM_REPLACE`,
  `ADD`, `PREEMPT`; `GpiTranslate`, `GpiScale`, `GpiRotate`), page units
  (`PU_PELS` .. `PU_TWIPS`) and page viewport, `GpiConvert`.
- Attributes in per-primitive bundles (`GpiSetAttrs`/`GpiQueryAttrs`),
  `AM_PRESERVE` and `GpiPop`, all foreground and background mixes.
- Lines with the `LINETYPE_*` styles and cosmetic widths, boxes with
  rounded corners, full, partial and three-point arcs with arc
  parameters, Bézier splines, fillets, markers (`MARKSYM_*`), pels.
- Areas (`BA_ALTERNATE`, `BA_WINDING`, boundaries) and paths: fill,
  stroke at the geometric width, outline, clip paths, `GpiPathToRegion`;
  the `PATSYM_*` patterns and bitmap pattern sets.
- Regions (y-x banded, with OR/AND/XOR/DIFF), clip regions and
  rectangles, `GpiPaintRegion`, `GpiFrameRegion`; `WinInvalidateRegion`,
  `WinQueryUpdateRegion`, `WinValidateRegion`, `WinScrollWindow`;
  `WinSetClipRegion`/`WinQueryClipRegion` (PMWIN 1043/1044, as IBM's:
  a child window's own drawing is clipped to a copy of the region, its
  siblings, children and hit testing still see its rectangle; refused
  for the desktop and its top-level windows): the shaped graphic
  buttons of MMPM/2's SW.DLL. rs2's own `Rs2WinSetWindowRgn` (PMWIN
  9035) makes the shape a Windows window region, for W32USER's
  SetWindowRgn: the parent and siblings draw outside it, the mouse
  there goes to what is below, the window's children are clipped to it
  too, and top-level windows may have one.
- Topmost windows: rs2's own `Rs2WinSetTopmost(hwnd, on)` (PMWIN 9039)
  keeps a window above its siblings that are not topmost, whatever
  later raises them. W32USER uses it for WS_EX_TOPMOST and
  HWND_TOPMOST.
- For W32USER's windows with title bars of their own (docs/WIN32.md,
  "Windows without a frame"): rs2's `Rs2WinStartDrag`, `Rs2WinDragPoint`
  and `Rs2WinDragOutline` (PMWIN 9046, 9048, 9049) let a program follow
  the mouse and place its window itself, `Rs2WinSetFrameFlags(hwnd, fcf)`
  (9047) gives a frame another border and other buttons.
- A press on a title bar or a sizing border sends the frame WM_TRACKFRAME
  (TF_MOVE, or the edges). As IBM's FrameTrack (PMMERGE, studied in
  Ghidra) the frame asks itself for the limits (WM_QUERYTRACKINFO:
  ptlMinTrackSize, ptlMaxTrackSize, rclBoundary, TF_GRID; FALSE: it stays)
  and moves or is sized until the button is up, while the program's
  messages go on; Esc puts it back. The answer comes when it is over, with
  the frame in its new place, so a program without a title bar or a border
  can send WM_TRACKFRAME from its client's WM_BUTTON1DOWN. The PM server's
  input thread does the moving (`frame::track`), so a slow program's
  window follows too. The geometry is `crates/pmwin/src/track.rs`.
- Move and Size of the system menu (Alt+F7, Alt+F8: SC_MOVE, SC_SIZE) send
  WM_TRACKFRAME with TF_SETPOINTERPOS: the arrow keys, Enter or a click,
  Esc. IBM's moves the pointer along; rs2's stays where it is.
- A frame's border is its answer to WM_QUERYBORDERSIZE (a subclassed frame
  may say 0) for its layout, its painting and its maximized place;
  WM_SETBORDERSIZE sets a sizing border's, the client keeping its size.
  FS_SIZEBORDER, FS_DLGBORDER and FS_BORDER in QWL_STYLE take effect at
  the next WM_UPDATEFRAME.
- Tests: PMXTEST (track.rs), `tools/scripts/frametest.py PMXTEST` with the
  mouse. Not done: moving a maximized frame, TF_VALIDATETRACKRECT.
- `WinTranslateAccel` sends WM_TRANSLATEACCEL up the parent chain only
  while the parents belong to the same process. The message's mp1 is
  a pointer to the caller's QMSG, which another process cannot read.
- Bitmaps: `GpiCreateBitmap`, bits in and out in 1/4/8/24 bpp with 1.x
  and 2.x headers (and RLE4/RLE8 input), `GpiLoadBitmap` from
  `RT_BITMAP` resources, `GpiBitBlt` (ternary ROPs, stretching,
  window↔memory), `GpiWCBitBlt`, `GpiDrawBits`, `WinDrawBitmap`.
- Colour: logical colour tables (`LCOLF_CONSECRGB`, `INDRGB`, `RGB`),
  RGB/index queries, palettes; on the true-colour display
  `GpiAnimatePalette` recolours what was drawn with the palette.
- Text: the system font and the faces of [Fonts](#fonts); outline
  faces (Helvetica, Times New Roman, Courier, their bold and italic)
  are rendered at the character box's size (the box is the em square;
  other proportions, shear and paths scale the glyphs instead, also as
  figures in paths: clip paths from text); the image faces (Helv,
  Tms Rmn, System Proportional, WarpSans, System Monospaced) at
  lMaxBaselineExt from the same outlines, or IBM's bitmaps where
  installed; a face's own bold and italic are used, others simulated.
  `GpiQueryCharBox` reports the default box (the device's default
  cell) in world coordinates, converted each time as IBM's does, and
  `GpiQueryDefCharBox` the cell as a SIZEL in world coordinates (EPM
  spaces printed lines by the box on a `PU_TWIPS` space).
  `GpiLoadFonts` loads the image
  fonts of a font file (a resource DLL: `RT_FONTDIR`, `RT_FONT` in
  OS/2's format) for the process; `GpiQueryFonts` offers them with
  `QF_PRIVATE`, `GpiCreateLogFont` picks one by lMatch or by face and
  size, and they draw with their own proportional glyphs (Klondike's
  CARDSYM.FON). A TrueType file instead adds outline faces by its
  names (the family, the family with " Bold" and " Italic" as it is
  styled, its full name), offered to every process, as Windows'
  AddFontResource does (W32USER's is built on it), until
  `GpiUnloadFonts`; a Windows .FON's raster fonts (FNT, gpi's
  `Font::from_fnt`, their glyphs placed by code page 850) load as image
  fonts. rs2's `Rs2GpiLoadFontData(data, cb, key)` (PMWIN 9038) loads
  either from memory, unloaded by `GpiUnloadFonts(key)`. A logical font of the face "System VIO" is the VIO
  font at the asked cell (lMaxBaselineExt x lAveCharWidth: IBM's image
  font of that cell where installed, the built-in 8x16 cells, else the
  monospaced face at that height; HyperACCESS Lite's terminal).
  Font metrics, text boxes, character positions,
  `GpiCharStringPos` with increments, opaque and clipped rectangles.
- `hdc | 1` used as a presentation space draws on that DC itself (as in
  IBM's GPI, which hands such handles to the engine; DC handles are
  even); `DevQueryCaps` also takes a presentation space. `WinFillRect`,
  `WinDrawText`, `WinDrawBitmap`, `WinDrawPointer` and `WinDrawBorder`
  draw on a memory PS's bitmap. `CLR_TRUE`/`CLR_FALSE` are white and
  black.
- `WinDrawText`: one line, `DT_QUERYEXTENT` (measures only),
  `DT_WORDBREAK` (the words that fit; returns the characters processed,
  for callers that loop), `DT_MNEMONIC`, `DT_HALFTONE`, `DT_ERASERECT`,
  `DT_TEXTATTRS`. `WinDrawBorder` (the four bands as IBM's engine
  splits them, `DB_INTERIOR`, `DB_AREAATTRS`, `DB_STANDARD`,
  `DB_DLGBORDER`, Warp 4's raised/depressed/trough/fence/field
  borders), `WinGetSysBitmap` (the `SBMP_*` images drawn as rs2's
  controls look), `WinGetKeyState` (virtual keys as of the last message the
  thread read: Ctrl+N typed while a program is busy still has Ctrl down
  when it reads the N; `Rs2WinGetAsyncKeyState`, PMWIN 9042, is the state
  now, and whether the key was pressed since the last call; for rs2's
  W32USER both also take 0x100 + a scan code, for keys without a virtual
  key), `WinBeginEnumWindows`/`WinGetNextWindow`/`WinEndEnumWindows`,
  `WinQueryClassName`. Timers run at most at the 31 ms clock rate.

Not done: rotated or sheared text, real
outline fonts, line ends, joins and mitre limits, `GpiPolygons` and
`GpiCreatePolygonRegion`.

### Metafiles and segments

GPI calls can be kept as GOCA drawing orders (the format of the
Toolkit's pmord.h): in retained segments and in metafiles.
`crates/gpi` has the order codec (`goca.rs`: the 1-byte, 2-byte, long
and very long orders, coordinates in the short or long format, laid out
as IBM's PMGPI builds them) and the metafile format (`metafile.rs`),
both tested on the host with the OS/2 metafiles on the CD
(`graphic.met`, `prtsamp.met`, `AAAAA.MET`) when `work/` has them.
PMWIN's `gpiseg.rs` does the rest:

- Recording: each drawing and attribute call records its order (an
  attribute set in `AM_PRESERVE` mode becomes "push and set", so
  `GpiPop` plays back) into the open segment of a PS in `DM_RETAIN` or
  `DM_DRAWANDRETAIN` mode (`GpiSetDrawingMode`, `GpiOpenSegment`,
  `GpiCloseSegment`; `DM_RETAIN` does not draw), and onto the metafile
  of a PS associated with a metafile DC (`DevOpenDC` `OD_METAFILE` or
  `OD_METAFILE_NOQUERY`). Calls that are not drawing orders go to a
  metafile as IBM's escape orders (0xFE 0xD5 with an identifier, the
  data as IBM's `PlayEscape` reads it): `GpiCreateLogFont`,
  `GpiCreateLogColorTable`, `GpiDeleteSetId`, `GpiSetCp`,
  `GpiSetDefaultViewMatrix`, `GpiErase`, `GpiIntersectClipRectangle`,
  `GpiExcludeClipRectangle`, `GpiSetDefAttrs`, `GpiSetDefArcParams`,
  `GpiSetDefViewingLimits`. `GpiSetAttrs` records a bundle element
  (type `0xFD00 | primitive`) of individual attribute orders.
- Segments: `GpiDrawChain`, `GpiDrawSegment`, `GpiDrawFrom` (each segment
  starts from the default attributes, current position (0,0) and its
  segment transform), segment attributes (`GpiSetSegmentAttrs`,
  `GpiSetInitialSegmentAttrs`: chained, visible, ...), names, deleting,
  `GpiGetData` (whole orders from an offset, long format) and
  `GpiPutData` (orders executed as GPI calls). The call segment order
  draws another segment. A retained segment drawn on a metafile PS
  becomes a segment of the metafile (OS/2's PMPIC.DLL builds metafiles
  so). Segments can be edited (the element pointer, labels, replace and
  insert mode), correlated (`GpiCorrelateChain`/`From`/`Segment`, with tags
  and the pick aperture) and dynamic (drawn in XOR): `gpielem.rs`.
- Metafiles: `DevCloseDC` of a metafile DC builds the metafile and
  returns its handle. A metafile handle stands for the bytes of a .MET
  file (`GpiQueryMetaFileLength`/`Bits`, `GpiSetMetaFileBits`, which
  can grow it), loaded and saved as is (`GpiLoadMetaFile` checks that
  it starts with Begin Document; `GpiSaveMetaFile` deletes the handle,
  as IBM's does); `GpiCopyMetaFile`, `GpiDeleteMetaFile`. Metafiles
  live in the shared PM state: one put on the clipboard as
  `CF_METAFILE` becomes the system's (see [The
  clipboard](#the-clipboard)).
- The metafile layout is IBM's: Begin Document (a description triplet),
  Begin Resource Group, the colour attribute table (entries or RGB
  mode), Begin Graphics Object, its object environment group (Map
  Colour Attribute Table, a Map Coded Font per logical font: name,
  lcid, font descriptor, code page, face), the Graphics Data Descriptor
  (picture descriptor with the page units and size, the coordinate
  format, the default viewing transform) and the orders in Graphics
  Data fields of at most 32 KB split at order boundaries, each segment
  opened by a Begin Segment order.
- `GpiPlayMetaFile` turns the orders back into GPI calls, so playing
  draws, records into another metafile or into retained segments
  (`DM_RETAIN`: the metafile's segments are kept, named from
  `PMF_SEGBASE`) and collects boundary data like the calls themselves.
  Options as IBM's: `RES_RESET` resets the PS to the metafile's page
  units and size, `LT_ORIGINALVIEW` takes its default viewing
  transform, `LC_LOADDISC` creates its logical fonts, `CTAB_REPLACE`
  its colour table, `SUP_SUPPRESS` draws nothing; the description is
  returned. Each segment starts with the default attributes. Images
  (`GpiImage`, 1 bpp) play; bitmaps (`GpiBitBlt` into a metafile, the
  bitmap resources of IBM's metafiles) are not recorded or played.
- Also there now: `GpiSetViewingTransformMatrix` (a transform between
  the model and default viewing transforms), `GpiSetDefAttrs` and
  `GpiQueryDefAttrs` (what a reset gives), `GpiSetDefViewingLimits`
  (kept, not applied), `GpiSetSegmentTransformMatrix`,
  `WinCpTranslateString`/`Char` (rs2's code page tables) and PMMERGE's
  `AAB32GetReg`/`AAB32SetReg` (ordinals 5000/5001, rs2's names: a
  per-thread block in which IBM's DLLs note an error and its severity,
  and the error `WinGetLastError` returns).

Calling conventions: OS/2 compilers keep the stack 4-byte aligned while
Rust code assumes 16, so every PMWIN export goes through a generated
trampoline that aligns the stack (`tools/scripts/gen_pm_exports.py`, which
also writes `exports.def` with the Toolkit's ordinals).

## Standard controls

All are built-in PMWIN classes with their own window procedures,
reachable through `WinQueryClassInfo` and subclassing like the others;
what can be tested on the host is in `crates/pmwin`.

- `WC_MLE`, the multi-line entry field. The text keeps a line break as
  one LF, so an insertion point is a byte offset and a break counts as
  one character, as on OS/2; MLFIE_CFTEXT (CR LF), MLFIE_NOTRANS (LF)
  and MLFIE_WINFMT (CR CR LF for soft breaks) on import and export.
  Display lines are laid out per paragraph (word wrap at blanks, tab
  stops in pels) and laid out again only where an edit touched them.
  The font is the monospaced font's glyphs (Liberation Mono) drawn at
  its own size, or scaled to the FATTRS cell (`lMaxBaselineExt`, half
  as wide for outline faces), so every face is monospaced. One level of undo (a typing run is one step; undoing
  again redoes). Messages `MLM_SETTEXTLIMIT` .. `MLM_QUERYIMPORTEXPORT`
  (import/export buffers, selection, insert and delete, line queries,
  format lengths, undo, fonts, colours, first character, cut, copy,
  paste and clear, refresh, search with select and replace-all, word
  wrap, tab stops, read-only, the changed flag, the format rectangle);
  notifications `MLN_CHANGE`, `MLN_SETFOCUS`/`MLN_KILLFOCUS`,
  `MLN_VSCROLL`/`MLN_HSCROLL`, `MLN_OVERFLOW` (text limit),
  `MLN_CLPBDFAIL`. Scroll bars are `WC_SCROLLBAR` children
  (`MLS_VSCROLL`/`MLS_HSCROLL`); `MLS_BORDER`, `MLS_IGNORETAB`,
  `MLS_DISABLEUNDO`, `MLS_READONLY`; mouse selection (drag, double
  click for a word, Shift+click), the CUA keys, Insert toggles
  overtype. `WinSetWindowText`/`WinQueryWindowText` work on the text
  (as CF_TEXT).
- `WC_COMBOBOX`: an entry field (`CBID_EDIT`) over a list box
  (`CBID_LIST`). `CBS_SIMPLE` shows the list all the time;
  `CBS_DROPDOWN` and `CBS_DROPDOWNLIST` (read-only entry) collapse the
  window to the entry and grow it to its template height, on top of its
  siblings, when the list drops down (the button, Alt+Down or F4; Up and
  Down step through the items). `LM_*` go to the list, `EM_*` to the
  entry; `CBM_SHOWLIST`, `CBM_HILITE`, `CBM_ISLISTSHOWING`; `CBN_*`
  notifications.
- `WC_SPINBUTTON`: a numeric range or an array of strings
  (`SPBM_SETARRAY`), wrapping at either end; arrows (held ones repeat),
  Up, Down, PgUp and PgDn, `SPBS_NUMERICONLY`, `SPBS_READONLY`,
  `SPBS_PADWITHZEROS`, justification; a master's arrows spin the
  servant (`SPBM_SETMASTER`) that last had the focus. `SPBM_*` and
  `SPBN_*`.
- `WC_SLIDER`: horizontal or vertical, home at either end, the
  increments of `SLDCDATA`, ticks (`SLM_SETTICKSIZE`), scale text,
  detents, arrow buttons, a ribbon strip, read-only, snapping; the arm
  follows the mouse (`SLN_SLIDERTRACK`) and the keyboard; `SLM_*` (the
  arm position in increments or pels, shaft and arm dimensions, tick
  positions) and `SLN_*`.
- `WC_CIRCULARSLIDER` (`#65`; IBM's is in PMCTLS, registered when it
  loads, and `WinRegisterCircularSlider`, PMCTLS 24, only says yes, as
  rs2's does): a dial as IBM's (`DialWndProc`). The range is laid out in
  6-degree steps over 180 degrees (the top half, left to right), 252
  with `CSS_NOBUTTON` or `CSS_NOTICKS | CSS_CIRCULARVALUE`, or 360 with
  `CSS_360` (from the bottom, clockwise; it implies no buttons and no
  number); defaults 0-30, 0-42 or 0-60 with the value in the middle.
  Tick marks every tick increment (`CSS_MIDPOINT` lengthens the ends and
  the middle, `CSS_PROPORTIONALTICKS` sizes them and the buttons with
  the dial), the value as a triangle or as a knob
  (`CSS_CIRCULARVALUE`) and as a number (`CSS_NONUMBER`), − and +
  buttons (`CSS_NOBUTTON`; `CSM_SETBITMAPDATA` bitmaps), the window
  text below (`CSS_NOTEXT`). A click on the dial or its ticks moves the
  value towards the point one scroll increment every 50 ms
  (`CSS_POINTSELECT` jumps there and follows the pointer); the buttons
  step by 1, then by the scroll increment every 100 ms; keys step by
  the scroll increment (`VK_LEFT` down, other virtual keys up, as
  IBM's). `CSM_QUERYRANGE`/`SETRANGE`, `QUERYVALUE`/`SETVALUE`,
  `QUERYRADIUS`, `SETINCREMENT`/`QUERYINCREMENT`, `SETBITMAPDATA`;
  `CSN_SETFOCUS`, `CSN_CHANGED`, `CSN_TRACKING` and
  `CSN_QUERYBACKGROUNDCOLOR` to the owner. The multimedia programs'
  SW.DLL looks `WinRegisterCircularSlider` up by name.
- `WC_VALUESET`: rows x columns of colour (RGB or index), text and icon
  or bitmap items (bitmaps are drawn as framed squares), item
  borders, disabled items; keyboard and mouse selection; `VM_*` and
  `VN_*`.
- `WC_NOTEBOOK`: pages in major sections (`BKA_MAJOR`) with minor
  sections (`BKA_MINOR`; the minor tabs of the top page's section
  show), back pages on any corner (`BKS_BACKPAGES*`), major tabs on any
  side (`BKS_MAJORTAB*`; minor tabs on the other back-page side), tab
  text alignment, square, rounded or polygon tabs (corners cut), a
  spiral binding drawn as rings, the status line (`BKA_STATUSTEXTON`,
  aligned by `BKS_STATUSTEXT*`) with the previous/next page buttons at
  its right end, and the Warp 4 tabbed dialog (`BKS_TABBEDDIALOG`: tabs
  on top, no back pages, `BKS_BUTTONAREA` and
  `BKM_SETNOTEBOOKBUTTONS` push buttons under the page whose commands
  go to the top page's window). Tabs are as wide as their text or
  `BKM_SETDIMENSIONS`; when they do not fit, the strip scrolls to the
  top page's tab. Page windows (`BKM_SETPAGEWINDOWHWND`, `BKM_SETPAGEINFO`
  with a window, a dialog template or a dialog resource, loaded at once
  or when first turned to) become the notebook's children; the top
  page's window shows, sized to the page with `BKA_AUTOPAGESIZE`, and
  the others are hidden. Clicks on tabs and page buttons, Alt+PgUp/PgDn
  from anywhere in the notebook (a page dialog passes keys it does not
  use to the notebook), and with the focus on the tabs PgUp/PgDn, the
  arrows (from tab to tab), Home/End, the tab mnemonics (`~1`, also
  through `WM_MATCHMNEMONIC` from the dialog), Tab into the page and
  Shift+Tab out of it; F1 and `WM_HELP` send `BKN_HELP`. `BKM_*`
  (insert, delete single/tab/all, turn, query page id/count/style/data/
  window/info, tab and status texts, tab bitmaps (their pixels are
  copied for painting), dimensions, `BKM_CALCPAGERECT` both ways,
  notebook and tab colours) and `BKN_PAGESELECTEDPENDING` (clearing
  `ulPageIdNew` refuses the turn), `BKN_PAGESELECTED` (as IBM's
  `GotoPage`: sent with the new page on top but before its window is
  placed and shown, so an owner that resizes the page window there,
  as Multimedia Setup does, gets it sized to the page again),
  `BKN_NEWPAGESIZE`, `BKN_PAGEDELETED`, `BKN_HELP`. Everything it
  paints lives in the shared state, so the PM server paints a hung
  program's notebook with the same code.
- `WC_CONTAINER`: records are application memory, as on OS/2:
  `CM_ALLOCRECORD` (RECORDCORE, or MINIRECORDCORE with
  `CCS_MINIRECORDCORE`, plus the application's bytes) and
  `CM_ALLOCDETAILFIELDINFO` take them from the application process's
  own heap, linked by `preccNextRecord`/`pNextFieldInfo`, and emphasis
  lives in each record's `flRecordAttr`. The control keeps only their
  addresses and order (roots, tree children, the icon view's z-order,
  the detail columns) in the shared state and reads the records only on
  its own thread, which is in the application's process; the PM server
  paints a plain placeholder for a container whose program hangs.
  Views: icon (`ptlIcon` positions, text centred below the icon, wrapped;
  `CCS_AUTOPOSITION` and `CM_ARRANGE` arrange rows from the top left),
  name and text (`CV_FLOW` fills columns), detail (`FIELDINFO` columns:
  strings, ULONG, `CDATE`, `CTIME`, icons; widths from `cxWidth` or the
  content; headings with `CA_DETAILSVIEWTITLES`; `CFA_SEPARATOR`,
  `CFA_HORZSEPARATOR`, alignment; the split bar is drawn after
  `pFieldInfoLast` but both sides scroll together) and tree (indent,
  expand/collapse buttons, `CA_TREELINE`, text/name/icon variants);
  `CV_MINI` for 16 x 16 icons; the container title with
  `CA_CONTAINERTITLE`, separator and alignment. Emphasis, as PMCTLS
  draws it: selected (the highlight behind the icon and the text, or the
  row in the detail view), cursored (a dotted box, around the icon in
  the icon view, else the text), in-use (diagonal lines under the icon),
  source (an inverted dotted box with round corners), target (an
  inverted box), picked and disabled. `CM_SETRECORDEMPHASIS` with no
  record and `CRA_SOURCE` marks the whole container. Selection by the style: single, extended (click, Ctrl+click,
  Shift+click and Shift+arrows) and multiple (clicks toggle). In the
  icon view button 1 dragged from empty space draws a box that selects
  the records whose icons it encloses (with Ctrl those selected before
  stay so); dragged from a record of an extended selection it takes the
  records it passes over (in the other views, everything from the first
  one on). The
  keyboard (arrows by geometry in every view, Home, End, PgUp, PgDn,
  Space, Enter, Ctrl+/ and Ctrl+\, + and - and left/right in the tree,
  Shift+F10, F1); scroll bars as needed (`CID_VSCROLL`/`CID_HSCROLL`).
  A double click or Enter is `CN_ENTER`; button 2 is `CN_CONTEXTMENU`
  (also `WM_CONTEXTMENU`), or, dragged over a record, `CN_INITDRAG`
  (`cxOffset` and `cyOffset` lead from the pointer to the icon's corner): if
  the owner does not take the drag (returns 0) the icon view moves the
  record, and the other selected ones, itself. Alt+click opens direct
  editing (`CN_BEGINEDIT`, `CN_REALLOCPSZ`, `CN_ENDEDIT`; an entry
  field with id `CID_MLE`, Enter keeps, Esc drops); `CM_OPENEDIT` and
  `CM_CLOSEEDIT` too. Messages: `CM_ALLOCRECORD`, `CM_FREERECORD`,
  `CM_INSERTRECORD`, `CM_INSERTRECORDARRAY` (order, parent, z-order),
  `CM_REMOVERECORD` (`CMA_FREE`, `CMA_INVALIDATE`, all), `CM_QUERYRECORD`
  (first, last, next, previous, parent, children; item or z-order),
  `CM_QUERYRECORDEMPHASIS`, `CM_SETRECORDEMPHASIS`, `CM_SETCNRINFO`/
  `CM_QUERYCNRINFO`, `CM_ARRANGE`, `CM_INVALIDATERECORD`,
  `CM_ERASERECORD`, the FIELDINFO messages, `CM_SORTRECORD` (the
  application's comparison runs without the PM lock; `pSortRecord` in
  CNRINFO sorts too), `CM_QUERYRECORDRECT`, `CM_QUERYRECORDFROMRECT`,
  `CM_QUERYVIEWPORTRECT`, `CM_SCROLLWINDOW`, `CM_SEARCHSTRING`,
  `CM_EXPANDTREE`/`CM_COLLAPSETREE`, `CM_FILTER`; notifications
  `CN_ENTER`, `CN_EMPHASIS` (for the user's changes), `CN_CONTEXTMENU`,
  `CN_INITDRAG`, `CN_SETFOCUS`/`CN_KILLFOCUS`, `CN_SCROLL`,
  `CN_EXPANDTREE`/`CN_COLLAPSETREE`, `CN_HELP` and the editing ones.
  Direct manipulation as IBM's container does it: `DM_DRAGOVER` becomes
  `CN_DRAGOVER` to the owner (CNRDRAGINFO: the DRAGINFO and the record
  under the pointer, or none over empty space; the owner's answer is
  the container's), with target emphasis on that record meanwhile, or on
  the whole container over empty space;
  `DM_DRAGLEAVE`, `DM_DROP` (the record at the drop position) and
  `DM_DROPHELP` become `CN_DRAGLEAVE`, `CN_DROP` and `CN_DROPHELP`.
  In the name, text and details views with `CA_ORDEREDTARGETEMPH` or
  `CA_MIXEDTARGETEMPH` the outer halves or quarters of a record mean
  between the records (IBM's CnrQueryRecordTargetEmphPos): a line shows
  there and the owner gets `CN_DRAGAFTER` with the record above
  (`CMA_FIRST`: none), as does `CN_DROP`. Alt and button 2
  (`WM_PICKUP`) is `CN_PICKUP`; `CRA_PICKED` puts sparse dots over the
  text. In the icon view a record selected or moved (`CM_ERASERECORD`)
  comes to the top and stays there, and titles cover what is under them.
  A character typed selects the next record whose text starts with it
  (in the details view, in any column). `CM_SETANIMATIONICON` shows
  another icon for a record (the first of those given; not animated).
  `CA_OWNERDRAW`: after drawing a record's text (icon, name, text and
  tree views) the container sends the owner `WM_DRAWITEM` (OWNERITEM
  with `idItem` `CMA_TEXT`, hItem a CNRDRAWITEMINFO), which may paint
  over it. What is drawn over that text by records in front of it
  is clipped out. Not done: owner draw of icons and detail cells
  (`CRA_OWNERDRAW`), bitmaps instead of icons (`CA_DRAWBITMAP`),
  separately scrolled split windows, the grid (`CM_SETGRIDINFO` ...),
  `CM_MOVETREE`.

## Pointers and icons

Pointer and icon objects (`HPOINTER`) live in the shared state, so the
PM server can draw any process's icons (a minimized frame of a program
that hangs); a process's own go when it ends, system pointers belong to
nobody. `WinLoadPointer` reads RT_POINTER resources and
`WinLoadFileIcon` icon files and EAs in the OS/2 pointer format
(`gpi::icon`): one image or a `BA` array of them, monochrome (`IC`,
`PT`) or colour (`CI`, `CP`, an AND/XOR mask bitmap followed by the
colour bitmap), 1.x or 2.x headers, any bit count the bitmap code reads.
From an array PMWIN takes the 32 x 32 image (for `SV_CXICON` 32) with
the most colours made for any display or this one, else the nearest
larger one, scaled, and the 16 x 16 one for the mini icon (else the big
one scaled down). `WinCreatePointer` (a mask bitmap) and
`WinCreatePointerIndirect` (POINTERINFO) make pointers from the
caller's bitmaps, `WinQueryPointerInfo` gives the caller new bitmaps
back, `WinDestroyPointer`, `WinSetPointerOwner`. `WinDrawPointer`
draws with `DP_NORMAL`, `DP_MINI`, `DP_HALFTONED` and `DP_INVERTED`;
`WinStretchPointer` (PMWIN 968) the same scaled to a size. IBM's
private `Win32BuildPtrHandle` (PMWIN 964, rs2's `WinBuildPtrHandle`)
makes a pointer from pointer file data in memory (a bitmap array or one
image; its extent is what is committed from it on), as MMPARTS makes
its image files' icons, and `Win32JiggleMouse` (PMWIN 1005,
`WinJiggleMouse`) sends the window under the pointer a mouse move so
that it sets the pointer again.
`WinQuerySysPointer` (with fLoad: a copy) returns rs2's own drawings
(`pmwin::sysptr`, nothing copied from IBM's): the arrow, text, wait,
move/size and the four sizing pointers, the application icon, the
information, question, error and warning icons, illegal, file, folder,
multiple files and program. `WinSetPointer`/`WinQueryPointer` set and
query the mouse pointer's shape. `WinQuerySysPointerData` and
`WinSetSysPointerData` are not supported.

Statics with `SS_ICON` (a resource id) and `SS_SYSICON` (an `SPTR_*`) show
their icon and take its size; `WinMessageBox` shows the system icon of
`MB_ICONQUESTION`, `MB_ICONEXCLAMATION`, `MB_ICONASTERISK` and
`MB_ICONHAND` left of its text; value sets draw `VIA_ICON` items. A
frame loads its icon with `FCF_ICON` (the frame's resource id), takes
another with `WM_SETICON` (`WM_QUERYICON` returns it) and shows the
mini icon on its system menu button.

**File icons** (PMWP.DLL): `WinLoadFileIcon` returns the file's `.ICON`
extended attribute, else for an executable (`.EXE`, `.DLL`) its
`RT_DEFAULTICON`, else `RT_POINTER` 1, else its first `RT_POINTER`
resource (read from the file with `os2_exe::res`, without loading it),
else rs2's folder, program or file icon; for a Windows program (an NE
file for Windows), its first icon group (RT_GROUP_ICON and its RT_ICON
images, converted to OS/2's icon format by `gpi::icon::from_windows`),
as Win-OS/2's programs show their icons on the desktop; the file is read with the PM
lock released. `WinSetFileIcon` writes the `.ICON` EA from an icon file
(`ICON_FILE`), a resource (`ICON_RESOURCE`) or data (`ICON_DATA`), and
`ICON_CLEAR` removes it; `WinFreeFileIcon`.

**rs2's programs' icons**: `crates/pmwin/src/appicons.rs` draws an icon
(32 x 32 and 16 x 16, rs2's own) for each of rs2's PM programs (E, VIEW,
the applets, the multimedia programs, TCPCFG2, the installers and
Display); `gpi::icon::to_array` writes it as an OS/2 icon file (a bitmap
array of 24 bpp 'CI' images) and xtask passes it to elf2lx (`--res 1 1
FILE`), which puts it in a resource object as `RT_POINTER` 1. So the
executable's file icon, its program objects and its frame's icon are
rs2's: pmkit's `std_window` sends the frame `WM_SETICON` with it, E and
the multimedia programs ask for it with `FCF_ICON` (frame id 1).
`cargo test -p pmwin appicons -- --ignored` writes them all, magnified,
to a PPM sheet in the temporary directory.

## Minimizing

Minimizing a frame (its minimize button, the system menu, Alt+F9,
`WinSetWindowPos` with `SWP_MINIMIZE`) sends it
`WM_MINMAXFRAME` with the new position, hides its controls and client
and, as in classic PM, turns it into an icon with its title below at
the bottom of the desktop, in the first free place of rows from the
bottom left (or where it was last minimized; `pmwin::minimize`). The
frame gets `WS_MINIMIZED` (`WinQueryWindowPos` reports `SWP_MINIMIZE`),
goes to the bottom of the z-order and passes the activation on. The icon
is the frame's icon or rs2's application icon; a click activates it,
dragging moves it, a double click, Enter, Restore in the system menu,
Alt+F5, `SWP_RESTORE` or Switch to in the window list restore it (with
`WM_MINMAXFRAME`, maximized again if it was). Hide in the system menu
hides the frame. For programs that do not respond the PM server does
the same: their min button minimizes, a double click on the icon
restores, the icon is painted from the shared state.

A desktop shell can take minimized windows over: `Rs2SetMinimizeViewer
(hwnd)` (PMWIN private ordinal 9003; 0 goes back to desktop icons,
returns the previous viewer) makes minimizing hide the frame instead,
and the viewer gets `WM_RS2_MINWINDOW` (0x0ff8; mp1 = the frame, mp2 = 1
minimized, 0 restored); restoring works as before.

The System object's Window page sets the rest: `Rs2SetMinButtonType
(fHideButton, fHideWindow)` (private ordinal 9030) gives frames a hide
button where they ask for a minimize button (new frames and the open
ones; the system menu follows) and makes minimizing hide the window;
`SV_ANIMATION` (`WinSetSysValue`, on unless set) makes a frame zoom
when it is minimized, restored, maximized or hidden: outlines from where
it is to where it goes, inverted on the screen and shown at once
(`animate.rs`). `SV_PRINTSCREEN` is kept. `Rs2QueryIdleTime()` (private
ordinal 9031) tells the milliseconds since the last keyboard or mouse
input (the shell's automatic lockup).

Other calls a shell uses: `Rs2SetDesktopWindow(hwnd)` (private ordinal
9007) keeps a desktop window below all others (see [The desktop
shell](#the-desktop-shell-rs2shell)); `WinSetWindowPos` with
`SWP_ZORDER` and `HWND_BOTTOM` sends a window below its siblings;
`WinWindowFromPoint` (the topmost showing child, or with fChildren the
deepest descendant, under a point) and `WinQueryWindowProcess`;
presentation parameters (see [Presentation
parameters](#presentation-parameters)).

**The work area.** `WinSetDesktopWorkArea(hwndDesktop, prcl)` (PMWIN
1068, PMMERGE 5468, as IBM's forward it; the later Toolkits' name) sets
the part of the screen that maximized frames fill, and NULL gives the
whole screen back. Frames that are maximized when it changes take the
new area, and `WinGetMaxPosition` gives it; `WinQueryDesktopWorkArea`
(1069, 5469) reports it. It lives in the shared PM state. The WarpCenter
keeps its bar out of it, as IBM's SCENTER.DLL does (docs/WPS.md), and goes
behind an active window that fills the whole screen. PMXTEST checks the area
(run without the desktop: the WarpCenter's own area gets in the way).

A frame given the focus passes it to the child that had it last (PMXTEST).
`SPTR_RS2_HAND` (43) is rs2's own system pointer, the hand over links.

**System values and colours.** `WinSetSysValue` sets the values a user
changes: SV_SWAPBUTTON (the right button becomes button 1), SV_DBLCLKTIME
(how close two clicks must be to make a double-click), SV_ALARM (whether
`WinAlarm` sounds), SV_CURSORRATE, the scroll rates and the beeps'
frequencies and durations. `WinSetSysColors` (LCOLF_INDRGB or
LCOLF_CONSECRGB, LCOL_RESET) sets system colours; every window is
redrawn, and the controls (buttons, entry fields, list boxes, menus,
notebooks, containers and the rest) draw with the system colours
(SYSCLR_DIALOGBACKGROUND, BUTTONLIGHT, BUTTONDARK, WINDOW, WINDOWTEXT,
HILITEBACKGROUND, HILITEFOREGROUND). Both live in the shared PM state;
the Workplace Shell's Mouse, Keyboard, Sound and Scheme Palette objects
set them and keep them in OS2.INI (docs/WPS.md).

## Presentation parameters

Presentation parameters are kept as IBM's PMWIN keeps them
(`userland/pmwin/src/pp.rs`; PMMERGE's `GetpPresParam`,
`QueryPresParam`, `XSetPresParam`, `XNotifyPresParamChanged`): each window
has a list of parameters of any id (the `PP_*` colours and fonts,
`PP_USER` and up for applications), from `WinSetPresParam`,
`WinCreateWindow`'s PRESPARAMS and the PRESPARAMS of dialog template
items. A window without a parameter takes its owner's, up the owner chain
(`QPF_NOINHERIT` asks the window alone); `WinQueryPresParam` returns the
first of its two ids found, with `QPF_ID1COLORINDEX`/`QPF_ID2COLORINDEX`
turning a colour index into RGB. An RGB colour and its index form
(`PP_FOREGROUNDCOLOR`/`PP_FOREGROUNDCOLORINDEX` ...) replace each other.
Setting or removing a parameter sends `WM_PRESPARAMCHANGED` to the window
and to the windows that take it from there (owned windows without their
own) and repaints them. `PP_FONTNAMESIZE` ("10.Helv", "12.Times New
Roman.Bold") is the font the window and those below it paint and measure
their text in (`draw::font_of`).

The built-in controls draw in the colours IBM's controls ask for (their
`*QueryPresParams` functions, `CtlQueryColor`): an RGB parameter, its
index form, or the system colour.

| Control | Parameters |
|---------|------------|
| Static texts, group boxes, rectangles | `PP_FOREGROUNDCOLOR`, `PP_BACKGROUNDCOLOR`, `PP_DISABLEDFOREGROUNDCOLOR` |
| Buttons | `PP_FOREGROUNDCOLOR`, `PP_BACKGROUNDCOLOR`, `PP_DISABLEDFOREGROUNDCOLOR`, `PP_DISABLEDBACKGROUNDCOLOR`, `PP_BORDERLIGHTCOLOR`, `PP_BORDERDARKCOLOR`, `PP_BORDERDEFAULTCOLOR` |
| Entry fields, list boxes, combination boxes, spin buttons | `PP_FOREGROUNDCOLOR`, `PP_BACKGROUNDCOLOR`, the disabled pair, `PP_HILITEFOREGROUNDCOLOR`, `PP_HILITEBACKGROUNDCOLOR` (the selection) |
| MLEs | `PP_FOREGROUNDCOLOR`, `PP_BACKGROUNDCOLOR` (unless `MLM_SETTEXTCOLOR`/`MLM_SETBACKCOLOR` set others), `PP_DISABLEDFOREGROUNDCOLOR` |
| Menus | `PP_MENUFOREGROUNDCOLOR`, `PP_MENUBACKGROUNDCOLOR`, `PP_MENUHILITEFGNDCOLOR`, `PP_MENUHILITEBGNDCOLOR`, `PP_MENUDISABLEDFGNDCOLOR` |
| Title bars (a frame's) | `PP_ACTIVECOLOR`, `PP_ACTIVETEXTFGNDCOLOR`, `PP_INACTIVECOLOR`, `PP_INACTIVETEXTFGNDCOLOR` |
| Notebooks | `PP_BACKGROUNDCOLOR`, `PP_PAGEBACKGROUNDCOLOR`, `PP_MAJORTAB*`, `PP_MINORTAB*` (`BKM_SETNOTEBOOKCOLORS` first) |
| Containers | `PP_FOREGROUNDCOLOR`, `PP_BACKGROUNDCOLOR` |
| Value sets, sliders | `PP_BACKGROUNDCOLOR` |

Not done: the frame border's colours, scroll bars, the container's other
colours, the BIDI parameters (`PP_BIDI_*`), `PP_FONTHANDLE`.

## Bidirectional languages (PMBIDI)

OS/2's Arabic and Hebrew support is PMBIDI.DLL (calls for the
bidirectional attributes of processes, windows and presentation spaces,
the keyboard's national layer, and X/Open's layout objects, done by
BDCALL32 in the bidirectional editions) and PMMERGE's language calls
(`WinSetLangInfo`, `WinQueryLangInfo`, `WinSetKbdLayer`,
`WinQueryKbdLayer`, `WinSetLangViewer`, `WinQueryLangViewer`, ordinals
3500-3505; PMBIDI's Win32 entries forward there). rs2's code pages are not
bidirectional (`WinQueryCpType` says so), so rs2's PMBIDI
(`userland/pmbidi`) transforms text into the same text, as IBM's does for
text without bidirectional characters (`layout_object_transform` and
`layout_object_editshape` copy, with identity index maps and level 0;
`setvalues`/`getvalues` keep the values), and the attribute calls keep
what they are given: per window (`LI_BD_WND_ATTR`, `LI_BD_CLIP_ATTR`; the
window is asked first with IBM's messages 0xBD0-0xBD3), per process, per
presentation space (`Gpi32SetBidiAttr`, which the WarpCenter calls). The
keyboard has no national layer; `WinSetKbdLayer` keeps the layer and
tells the language viewer. THAILIB.DLL (`userland/thailib`) has the two
Thai keyboard layer calls BDVIEWER uses. PMXTEST checks them; TEXTCON1
runs on them.

## Hooks

`WinSetHook`/`WinReleaseHook` and the calls of the hooks follow IBM's
PMWIN (studied in PMMERGE: `WSetHook`, `GetHookToCall` and the
`Call*Hook` functions; `userland/pmwin/src/hooks.rs`). Each kind has one
chain: the hooks of message queues (newest first), then the system hooks
(hmq NULLHANDLE, newest first), which need the module that holds the hook
procedure. A hook is called on the thread whose work it hooks, so a
system hook runs in every PM process: its module is loaded into a process
the first time one of its hooks is called there (DLL code has the same
address everywhere). The chain is read again after each hook (a hook may
set or release hooks). Hooks run without the PM lock; the PM server calls
none but the journal playback hook. Where they are called:

| Hook | Called |
|------|--------|
| `HK_SENDMSG` | in the sender, before a sent message goes anywhere (SMHSTRUCT, `fInterTask`); it may change the message |
| `HK_INPUT` | for every message `WinGetMsg`/`WinPeekMsg` retrieves (posted, input, timer, paint), with `PM_REMOVE` or `PM_NOREMOVE`; TRUE takes the message |
| `HK_MSGFILTER` | `WinCallMsgFilter`, and the modal loops: `WinProcessDlg` (`MSGF_DIALOGBOX`), `WinMessageBox` (`MSGF_MESSAGEBOX`), `WinTrackRect` (`MSGF_TRACK`); TRUE: the message is not dispatched |
| `HK_JOURNALRECORD` | as a keyboard or mouse message (the system queue's: mouse moves, buttons, `WM_CHAR`) is taken off a queue; played-back input is not recorded |
| `HK_JOURNALPLAYBACK` | by the PM server on a thread of its own (IBM's `GetAndProcessJrnMsg`): the hook gives the next message and how long to wait, the message is processed as hardware input (keys to the focus, mouse messages at their position), then the hook skips to the next; hardware input waits meanwhile |
| `HK_HELP` | `WM_HELP` at a frame, F1 in a menu, PMWIN 288 (see [The help manager](#the-help-manager-helpmgrdll-and-viewexe)) |
| `HK_LOADER` | `WinLoadLibrary`, `WinDeleteLibrary`, `WinLoadProcedure`, `WinDeleteProcedure` (`LHK_*`); TRUE: the hook's result |
| `HK_REGISTERUSERMSG` | `WinRegisterUserMsg`, `WinRegisterUserDatatype` |
| `HK_FINDWORD` | `WinDrawText` with `DT_WORDBREAK`: where the word that does not fit begins (IBM's `CchLineBreak`) |
| `HK_CODEPAGECHANGED` | `WinSetCp` changing a queue's code page |
| `HK_WINDOWDC` | `WinGetPS` and `WinReleasePS` |
| `HK_DESTROYWINDOW` | each window `WinDestroyWindow` destroys, before its `WM_DESTROY` |
| `HK_CHECKMSGFILTER` | which queued messages a filter takes (in place of the message range) |
| `HK_MSGINPUT` | before the queue: a source of input messages (pen) |

`HK_MSGCONTROL`, the program list hooks, `HK_LOCKUP` and `HK_FLUSHBUF`
are recorded only (IBM's PMWIN does not call the first; rs2 has no
lockup or program list hooks to call). `RS2\PMXTEST.EXE` checks them all,
the system hooks with `PMXHOOK.DLL` in a second process and in the PM
server.

## Dynamic data exchange (DDE)

`WinDdeInitiate` sends `WM_DDE_INITIATE` to every top-level frame but
the client's (IBM's `BuildPwndList` with only frames), each with a
DDEINIT of its own; frames pass it, and the other DDE messages, to their
client (IBM's frame procedure passes messages 0x7B-0xBA but
`WM_QUERYCONVERTPOS`). `WinDdeRespond` sends `WM_DDE_INITIATEACK`,
`WinDdePostMsg` posts a DDESTRUCT. The DDEINIT and DDESTRUCT blocks are
giveable shared memory given to the receiving process
(`DosGiveSharedMem`); the sender's access is dropped unless
`DDEPM_NOFREE`, and the receiver frees the block or sends it on.
rs2's queues do not fill up, so `DDEPM_RETRY` never waits. PMXTEST holds
a conversation with a server in another process (`PMXTEST DDESERVER`):
initiate, request, poke, execute, terminate.

**PMDDEML** (userland/pmddeml) is the DDE management library: the
Win32 DDEML's calls in PM (`WinDdeInitialize` ... `WinDdeQueryModuleVersion`,
IBM's ordinals 100-127 and upper-case names; Open32 builds the Win32
`Dde*` calls on it). The Toolkit has no header for it, so the arguments
are those of IBM's `Win32Dde*` entry points (studied with Ghidra and
pmddeml.sym): string handles take a code page instead of an instance,
`WinDdeSubmitTransaction(pData, cbData, hConv, hszItem, usFmt, usType,
ulTimeout, pulResult)` is the client transaction, HDATA_APPOWNED is 2,
callbacks get the instance first (idInst, usType, usFmt, hConv, hsz1,
hsz2, hData, ul1, ul2), the XTYP_/CBF_/ST_/XST_ values are Win32's and
errors are PM error ids 0x7001-0x7013 for `WinGetLastError` (there is no
DdeGetLastError). It is built as IBM's on PM's own DDE, so DDEML clients
talk to plain DDE servers and the other way round:

- An instance is an invisible frame on the desktop whose client is the
  instance's agent window (the instance id); a client's
  `WinDdeConnect` sends `WM_DDE_INITIATE` (a DDEINIT given to the
  server's process) to each frame on the desktop in turn, its own last,
  from a new conversation window (the HCONV, a child of the agent) until
  one answers. The agent answers `WM_DDE_INITIATE` with
  XTYP_CONNECT, or XTYP_WILDCONNECT (an HSZPAIR array) for an empty
  service or topic, a conversation window per pair that responds with
  `WinDdeRespond`, then XTYP_CONNECT_CONFIRM; APPCMD_FILTERINITS (on
  unless DNS_FILTEROFF) answers registered services only, CBF_FAIL_*
  refuse. `WinDdeConnectList` collects the answers in a list window,
  terminates each and connects again to that server's frame (IBM's
  ConvListWmDdeInitiateAck); `WinDdeQueryNextServer` walks it.
- Transactions post `WM_DDE_REQUEST`/`POKE`/`EXECUTE`/`ADVISE`/
  `UNADVISE` with a DDESTRUCT; a synchronous one dispatches messages
  (`MSGF_DDEMGR` filter) until the answer or the timeout, an
  asynchronous one (TIMEOUT_ASYNC) returns its id and ends in
  XTYP_XACT_COMPLETE. The server's conversation turns the messages into
  XTYP_REQUEST (a data handle is posted as `WM_DDE_DATA` with
  DDE_FRESPONSE), XTYP_POKE, XTYP_EXECUTE (the result is the
  acknowledgement, in the same block), XTYP_ADVSTART/XTYP_ADVSTOP
  (advise links: item, format, DDE_FNODATA/DDE_FACKREQ);
  `WinDdePostAdvise` runs the links (XTYP_ADVREQ, a link waiting for its
  acknowledgement only marked changed), the client gets XTYP_ADVDATA.
  CBR_BLOCK and `WinDdeEnableCallback` hold a conversation's messages
  and replay them later.
- `WinDdeNameService` registers services; the other instances get
  XTYP_REGISTER/XTYP_UNREGISTER with the service and an instance-specific
  handle ("NAME:(hwnd)", which `WinDdeConnect` takes to that instance
  only). The registration goes to every frame on the desktop as a sent
  message with a system atom of the name (IBM's handle table is shared
  memory; rs2's handles are each process's own).
- `WM_CLOSE` on a conversation is `WinDdeDisconnect` (a client posts
  `WM_DDE_UNADVISE` for everything, then `WM_DDE_TERMINATE`); the
  partner's `WM_DDE_TERMINATE` gives XTYP_DISCONNECT and destroys the
  conversation window. `WinDdeReconnect` fails, as IBM's (its
  DdeReconnect is empty).
- Monitors (`mon.rs`, as IBM's Win32DdeInitialize, DdeSendMsgHookProc,
  DdePostMsgHookProc, AgentWmMonitor and MonBroadcast*): an instance
  made with APPCLASS_MONITOR sets system hooks with PMDDEML (HK_SENDMSG
  and HK_INPUT), so every PM process reports the DDE messages it sends
  (WM_DDE_INITIATE, WM_DDE_INITIATEACK with the DDEINIT's application,
  topic and CONVCONTEXT) and takes off its queue (WM_DDE_* with the
  DDESTRUCT's status, format, item and first 32 bytes of data), once
  each however many monitors there are; the DDEML instances of every
  process report string handles made, kept and freed (MH_CREATE,
  MH_KEEP, MH_DELETE), callbacks (type, format, handles, the
  conversation's CONVCONTEXT and the data a request returned), errors,
  advise links started and stopped and conversations made and ended,
  when a monitor runs anywhere (a count in `\SHAREMEM\RS2DDEML.MON`,
  IBM's cActiveMonitors). Each report is a MON*STRUCT with IBM's layout
  sent to every frame on the desktop as message 0x4B3 (mp1 the MF_*
  kind); a monitor's agent that asked for that kind (MF_* in afCmd) gets
  XTYP_MONITOR with a data handle of the structure and the kind in
  dwData2. IBM's handle table is shared memory; rs2's handles are each
  process's own, so the structure travels in gettable shared memory and
  the monitor's process makes the handle.

PMXTEST checks it (`PMXTEST DDEML`): handles, then a DDEML server in
another process (`PMXTEST DDEMLSERVER`): registration, connect,
conversation info, synchronous and asynchronous requests, poke,
execute, an advise loop, a refused request, a conversation list from a
wild connect, a plain DDE client of the DDEML server and a DDEML client
of PMXTEST's plain DDE server. A monitor watches the conversation with
the DDEML server: string handles, the sent WM_DDE_INITIATE with its
service and topic, the posted request and data, the server's (another
process's) XTYP_REQUEST callback and its data, the conversation, the
advise link started and stopped and the refused request's error; after
WinDdeUninitialize it hears no more.

**The Windows DDEMLs** (WIN16's and W32USER's, docs/WIN16.md) list their
instances in `\SHAREMEM\WIN16\DDEML` and tell each other registrations
and monitor events in messages of their own. PMDDEML's instances join
that list (`win.rs`; afCmd marked 0x80000000 as PMDDEML's), so:
XTYP_REGISTER and XTYP_UNREGISTER cross both ways (a Windows program's
reach PMDDEML instances, `WinDdeNameService` reaches the Windows
instances with the instance-specific name `NAME(0xHHHHHHHH)`); a Windows
program's monitor events reach PMDDEML monitors as IBM's MON*STRUCTs
(string handles made for the callback, hTask the sending process in the
high word, WM_DDE_* messages named as PM's), and PMDDEML's reports
(string handles, callbacks, errors, conversations, links, and the
messages its monitors' hooks see) reach the Windows monitors in WIN16's
16-bit form. A Windows monitor that asks for messages (MF_SENDMSGS,
MF_POSTMSGS) has PMDDEML's system hooks set for it (`Rs2DdeWinHooks`,
rs2's ordinal 200, which W32USER and WIN16 call), so PM programs' own
DDE (WinDdeInitiate, WinDdePostMsg, no DDEML) reaches it too, with no PM
monitor running: the message named as Windows', hwndTo and wParam
mapped from the PM windows, lParam atoms (held for the monitor) of the
DDEINIT's application and topic or the DDESTRUCT's item, with its
format or an ACK's status. The other way, a Windows message's lParam
atoms become the PM monitor's strings (IBM's MONMSGSTRUCT offsets). (W32USER and WIN16 translate a PM DDE
message before it is removed from the queue; both keep its DDESTRUCT
until they translate the next, so the input hook still reads its status,
format and item. The hook reads a DDESTRUCT only while it is there.) `PMXTEST DDEW32` and `DDEW16` check the first way with a
PMDDEML instance and monitor watching DDESRV32 and DDESRV16; DDECLI32
(docs/WIN32.md) the other with `PMXTEST DDEMLSERVER`.

## Owner drawing

The controls ask their owner to draw as IBM's do (PMMERGE's
`LboxDrawItems`, `MenuDrawMiOwner`, `ButtonPaint`; PMCTLS's
`VSSendOwnerdraw`, `DrawSliderArm`, `DrawTab`): `WM_DRAWITEM` (mp1 the
control's id, mp2 an OWNERITEM: hwnd, hps, fsState, fsAttribute,
fsStateOld, fsAttributeOld, rclItem, idItem, hItem) on a presentation
space clipped to the item and in RGB mode; what the owner does not draw
(it returns FALSE) is drawn as usual.

- List boxes (`LS_OWNERDRAW`): `WM_MEASUREITEM` when the list box is
  made gives the items' height; each item on view is the owner's
  (fsState and fsStateOld the selection, idItem the index, hItem the item
  handle); an item the owner draws but leaves either state set in is
  inverted.
- Menus (`MIS_OWNERDRAW`): `WM_MEASUREITEM` (mp2 an OWNERITEM; the owner
  sets rclItem's xRight and yTop to the item's size) before the menu is
  laid out, `WM_DRAWITEM` with the item's style as fsState and its
  attributes (`MIA_HILITED` while highlighted) as fsAttribute; an item
  left `MIA_HILITED` is inverted. The notifications go up the chain of
  menus to the first owner that is not a menu.
- Menu items with an icon (rs2's own style 0x4000 on a text item): hItem
  is a pointer handle, drawn small before the text (0: only the room for
  it). The WarpCenter's folder menus use it (`pmwp/warpcenter.rs`).
- Buttons (`BS_USERBUTTON`): `WM_CONTROL` (id, `BN_PAINT`) with a
  USERBUTTON (hwnd, hps, fsState, fsStateOld: `BDS_HILITED`,
  `BDS_DISABLED`, `BDS_DEFAULT`); the button draws nothing itself.
- Value sets: `VS_OWNERDRAW` gives the owner the background
  (`VDA_BACKGROUND`), `VIA_OWNERDRAW` items their cell (`VDA_ITEM`,
  hItem the row and column).
- Sliders (`SLS_OWNERDRAW`): the background, the shaft, the ribbon strip
  and the arm (`SDA_*`); the arm's rclItem is in the slider's
  coordinates (IBM draws the arm into a bitmap of its own).
- Notebooks: a tab with neither text nor a bitmap (idItem `BKA_TAB`,
  hItem the page ID, fsAttribute `BKA_MAJOR` or `BKA_MINOR`).
- Containers (`CA_OWNERDRAW`): the records' text (see [Standard
  controls](#standard-controls)).

## Open32 and the registry (PMWINX, REGISTRY)

IBM's Open32 (PMWINX.DLL, the Win32 API on OS/2) is installed with the
Feature Installer (the CD's `FI\DAX`); programs on the CD use only its
registry calls, which IBM's PMWINX forwards to REGISTRY.DLL (ordinals
541-555, and `RegFlushKey` at 1030). rs2's PMWINX holds just those
forwarders, and rs2's REGISTRY.DLL has all of IBM's REGISTRY exports at
its ordinals: the Win32 registry calls in their A and W forms
(`RegCloseKey` 1, `RegCreateKey[Ex]A/W` 3-6, `RegDelete{Key,Value}A/W`
7-10, `RegEnumKey[Ex]A/W` 11-14, `RegEnumValueA/W` 15-16, `RegFlushKey`
17, `RegOpenKey[Ex]A/W` 22-25, `RegQueryInfoKeyA/W` 26-27,
`RegQueryValue[Ex]A/W` 30-33, `RegSetValue[Ex]A/W` 42-45) and `KRegInit`/
`KRegTerm` (50-51). IBM's REGISTRY keeps its keys in `\OS2\SYSTEM\SYSTEM.DAT` and
`USER.DAT`, binary files mapped into shared memory with a server
process; rs2 keeps them in an SQLite database, `\OS2\SYSTEM\REGISTRY.DB`
on the boot drive (see "The registry's database" below). A key is named
by its path ("HKLM\SOFTWARE\IBM", upper case: names are
case-insensitive; the roots are `HKLM`, `HKU` and `DYN` for
`HKEY_DYN_DATA`) and keeps its name as given; so does a value. The predefined keys are
Open32's handles (`HKEY_LOCAL_MACHINE` 0xFFFFFFEF ... `HKEY_CLASSES_ROOT`
0xFFFFFFEC; the Win32 values are taken too) and map as in IBM's
REGISTRY: `HKEY_CLASSES_ROOT` is `HKEY_LOCAL_MACHINE\SOFTWARE\Classes`,
`HKEY_CURRENT_USER` is `HKEY_USERS\.default`, `HKEY_CURRENT_CONFIG` is
`HKEY_LOCAL_MACHINE\CONFIG\0001`. Keys are deleted with their subkeys.
`RegSetValueExA` wants Reserved 0, data for a string and less than 16365
bytes, as IBM's (which keeps strings in Unicode, 32K at most).

**The registry's database** (`userland/registry/src/store.rs`). SQLite
3.53.2 (`userland/registry/sqlite/`, the amalgamation, built into the DLL
by its `build.rs` with clang for i686, freestanding, without threads, WAL
or temporary files) with two tables: `keys` (id, path unique, parent's
id, name as given) and `vals` (id: the order values were made in, key,
name in upper case unique per key, name as given, type, data). Every
process opens its own connection (behind a mutex semaphore for its
threads); each registry call is a transaction of its own, committed
before it returns, so other processes see it at once and `RegFlushKey`
has nothing to do. `sqlite/rs2.c` is the VFS: the OS/2 file calls, with
SQLite's Windows locking scheme (the pending byte, reserved byte and
shared range at 1 GB) over `DosSetFileLocks`, whose locks behave as
`LockFileEx`'s; the journal is `REGISTRY.JNL` (8.3 for a FAT boot
volume), in `journal_mode=TRUNCATE`, and the VFS keeps it open, so the
hot-journal check before every transaction asks its size rather than
searching the directory; `synchronous=NORMAL`. The first process to open
a new database copies the keys rs2 kept before in two profiles
(`REGSYS.INI`, `REGUSER.INI`: an application per key named by its path,
`K` the name as given, `V`+name the type, name and data), then makes the
start-up keys (the predefined keys' targets, MSXML's classes, the mapped
font and locale keys) in one transaction. `SET REGTRACE=1` prints
SQLite's errors to standard output; `REGTRACE=2` also every statement
run, with its arguments. IBM programs with small stacks get a
128 KB stack of the registry's own for its calls (helpmgr's
`stack::deep`). `REGBENCH.EXE` (`userland/win32test/regbench.c`) times
1400 keys ten levels deep with two values each, as Windows Installer's
ProcessComponents writes them (17 s to make, 1.2 s to read back in
QEMU's emulation, where the profiles took about 11 minutes), and
`REGBENCH multi` has three processes write 300 keys each at once.

**The W calls.** IBM's keep key and value names in the process code page
(converted with UCONV) and string data in Unicode; rs2's keep both in the
code page and convert names and the data of `REG_SZ`, `REG_EXPAND_SZ` and
`REG_MULTI_SZ` values at the W calls (`userland/registry/src/wide.rs`), so
a string set through one kind of call reads the same through the other
(the code pages are single-byte: what is not in the code page becomes
`?`). Name lengths count characters and data lengths bytes, as in Win32;
IBM's `RegEnumKeyExW` and `RegQueryInfoKeyW` count name lengths in bytes,
but nothing IBM shipped calls the W forms (Open32's os2win.h declares only
the A calls, and PMWINX forwards none), so rs2 follows Win32 there.
`RegSetValueExW` takes at most 32728 bytes, Reserved 0 and data for a
string, as IBM's.

**Keys that map their values** (IBM's `rbmap.c`, studied in Ghidra). A key
whose values are only `OS2_INI_FILE_NAME`, `OS2_INI_APP_NAME` and
`OS2_INI_ACCESS_METHOD` (all `REG_SZ`; names compared without case) shows
other data as its values, read only; `OS2_INI_ACCESS_METHOD` names how:

| Method | The key's values |
|--------|------------------|
| `profile` | the keys of application `OS2_INI_APP_NAME` in the OS/2 profile `OS2_INI_FILE_NAME`, as `REG_BINARY` |
| `profile_sz` | the same as `REG_SZ` (a NUL added when the data lack one) |
| `uls` | the items of the process's locale (LIBUNI `UniQueryLocaleItem`, items 1-125, its locale object made once per process) named as in ulsitem.h without `LOCI_` (`sShortDate`, `iCountry`...), as `REG_SZ` in the code page |
| `spooler_key` | its own values; its subkeys are the print queues, made again (PMSPL `SplEnumQueue` level 3) whenever the key is opened or the method set: one per queue named by its printer driver's device (the DRIVDATA's `szDeviceName`), marked `spooler_value`, and the queue printed to by default (`PRQ3_TYPE_APPDEFAULT`) as the key's `Default` value |
| `spooler_value` | the queue whose driver device is the key's name and its printer (`SplQueryDevice` level 3) as IBM's 23 values: `Priority`, `StartTime`, `UntilTime`, `Datatype` (`fsType`), `Version`, `Job ID`, `Status`, `Time`, `Time Out` as `REG_DWORD`; `Name`, `Share Name` (the printer's comment), `Print Processor`, `Printer Driver`, `Parameters`, `Separator File`, `Printer Name`, `User Name`, `Port`, `Drivers` as `REG_SZ`, and `Attributes`, `Default DevMode`, `Location`, `Description` empty |

The key's own `OS2_INI_*` values and its unnamed value still read from
the registry; enumerations (`RegEnumValue`, `RegQueryInfoKey`) list only
what is mapped. Setting an `OS2_INI_*` value works only on a key without
other values, and `OS2_INI_ACCESS_METHOD` only with one of the five
methods (case-insensitive); a key that maps takes no other values and
gives up none of the mapped ones (all `ERROR_INVALID_NAME`); deleting
its `OS2_INI_*` values makes it an ordinary key again. Errors as IBM's: a
profile that cannot be opened, a profile key or application that is not
there `ERROR_INVALID_NAME` (IBM's from `PMERR_NOT_IN_IDX`), a missing
file or application value `ERROR_FILE_NOT_FOUND`, no method
`ERROR_GEN_FAILURE`. IBM's REGISTRY imports `PrfOpenProfile` but no Prf
writes: nothing is written through a mapping. IBM opens the profile for
each call; the current user and system profiles (rs2's `PrfOpenProfile`
refuses them) are read through `HINI_USERPROFILE`/`HINI_SYSTEMPROFILE`.
The mapping keys IBM's REGCONV makes when OS/2 is installed are made
with the files (when missing): `HKLM\SOFTWARE\MICROSOFT\WINDOWS\
CURRENTVERSION\FONTS` and `HKLM\SOFTWARE\WIN.INI\WINI_FONTS` (OS2.INI on
the boot drive, `PM_Fonts`, `profile_sz`), `HKLM\SOFTWARE\WIN.INI\
WINI_INTL` and `HKEY_CURRENT_USER\CONTROL PANEL\INTERNATIONAL` (`uls`),
and the plain keys `HKLM\System\CurrentControlSet\Control` and
`HKEY_CURRENT_USER\SOFTWARE\MICROSOFT\WINDOWS\CURRENTVERSION`. (IBM's
REGISTRY keeps a key's method as flags beside the key; it accepts a
non-string value on a mapping key that then cannot be read, and its
`spooler_value` set also rebuilds subkeys; rs2 refuses the first and
leaves out the second.)

**Notification and security.** IBM's REGISTRY has neither: it exports
no `RegNotifyChangeKeyValue`, `RegGetKeySecurity`/`RegSetKeySecurity`,
`RegConnectRegistry`, `RegLoadKey`/`RegSaveKey`/`RegRestoreKey` or
`RegReplaceKey`, PMWINX forwards none, and its `RegQueryInfoKey` reports
no security descriptor (0 bytes) and no class or write time; rs2 is the
same (`samDesired`, `lpSecurityAttributes` and the options are taken and
ignored, every caller may read and write every key).

PMXTEST checks the calls through PMWINX (reg.rs) and the W calls, the
mapping keys and `RegFlushKey` at 1030 (regx.rs; `PMXTEST REG` runs only
the registry checks); the Registry Editor (REGEDIT2.EXE) runs on them.

## The clipboard

The clipboard and the atom tables are part of the shared PM state, so
every PM process sees the same ones. The clipboard is open for one
message queue at a time (`WinOpenClipbrd` waits, answering messages sent
to the caller meanwhile). Data handed to `WinSetClipbrdData` belongs to
PM, as on OS/2:

- `CFI_POINTER` formats (`CF_TEXT`, `CF_DSPTEXT`, registered formats):
  the giveable shared memory the application allocated is copied into
  the shared state (text up to its NUL, other formats the committed
  size `DosQueryMem` reports) and freed; `WinQueryClipbrdData` gives
  every process a pointer to that copy, which is mapped at the same
  address everywhere.
- `CF_BITMAP` (and `CF_DSPBITMAP`): the bitmap moves out of the
  setter's GPI objects into the clipboard; each process that asks gets
  its own bitmap handle with the picture, deleted when the clipboard is
  emptied.
- `CF_METAFILE` (and `CF_DSPMETAFILE`): the metafile becomes the
  system's, every process gets the same handle and can play it; it is
  deleted when the clipboard is emptied.
- Other `CFI_HANDLE` data is kept as it is; data 0 is delayed
  rendering: the owner gets `WM_RENDERFMT` when someone asks for it.

`WinEmptyClipbrd` tells the owner (`WM_DESTROYCLIPBOARD`), closing
after a change tells the viewer (`WM_DRAWCLIPBOARD`);
`WinEnumClipbrdFmts`, `WinQueryClipbrdFmtInfo`,
`WinSetClipbrdOwner`/`Viewer` and their queries. Registered formats
come from the system atom table (`WinAddAtom` .. `WinQueryAtomUsage`,
integer atoms `#n`, private tables with `WinCreateAtomTable`). What a
process had open or owned is released when it ends.

## Standard dialogs

PMCTLS.DLL builds its dialogs as an application would: a dialog template
made in memory, `WinCreateDlg` and `WinProcessDlg`. A wrapper procedure
makes the FILEDLG/FONTDLG the `QWL_USER` window word before
`WM_INITDLG` reaches the application's procedure (`pfnDlgProc`), which
passes the rest to `WinDefFileDlgProc`/`WinDefFontDlgProc`. As IBM's
file dialog (`InitializeFileDlg`) the dialog is set up (title, drives,
types, name, directory) before the application's procedure gets
`WM_INITDLG`, with mp1 and mp2 0, and the lists are filled after it,
so a procedure that keeps `WM_INITDLG` (Borland C++'s) still gets
working lists; `WinDefFileDlgProc` ignores the `WM_INITDLG` passed on.
`FDS_CUSTOM` loads the application's template (`hMod`, `usDlgId`)
instead of rs2's; `WinDefFileDlgProc` measures and draws an owner-drawn
directory list (IBM's template and custom ones have `LS_OWNERDRAW`
there), and the labels show `~` mnemonics.

- `WinFileDlg`: Open and Save as (`FDS_OPEN_DIALOG`,
  `FDS_SAVEAS_DIALOG`, `FDS_HELPBUTTON`, `FDS_APPLYBUTTON`,
  `FDS_MODELESS`): a file name field, file type and drive drop-down
  lists, the current directory's subdirectories (a double click enters
  one, `..` goes up) and files (a click fills in the name, a double
  click chooses it); names typed relative or absolute, a pattern
  changes the file list, a directory changes the directory; Open
  reports a missing file; `FDM_VALIDATE` lets the application refuse a
  name; `szFullFile`, `lReturn`, `sEAType`. The push buttons are where
  IBM's template has them, so applications that add one between OK and
  Cancel fit. Multiple selection, filtering by EA type and `FDM_FILTER`
  are not done.
- `WinFontDlg`: the system font and the outline faces (Helvetica, Times
  New Roman, Courier; normal and bold) in point sizes, outline,
  underline and strikeout, a preview in the chosen font; OK, Cancel,
  Apply, Reset, Help. The FONTDLG (`fAttrs`, `fxPointSize`, family
  name, `flStyle`, weight, em height) follows the choice as it changes,
  since applications' procedures read it when OK or Apply arrives.

**UI scale for high-dpi screens.** `SET RS2SCALE=150` in CONFIG.SYS
(100 to 300, in steps of 25) makes PM's user interface that much bigger
while the screen keeps its resolution, as OS/2's "large fonts" (120
dpi) display drivers did, further. Without it (or with
`SET RS2SCALE=AUTO`, Display's "Auto" choice) the resolution PM starts
at chooses (`scale::auto`; rs2 does not know the screen's size in
inches): a smaller side under 1400 pels 100%, under 1800 125%, under
2100 150% (a Surface Pro's 1824), under 2800 200% (4K), else 250%,
never leaving less than 1024 x 768 scaled pels. Display (`DISPLAY.EXE`, its UI
scale list; `DISPLAY SCALE=150` from a script) and the System object's
Screen page save it; PM reads it once (`scale.rs`, the first PM
process puts it in the shared state), so it takes effect at the next
start: both say so (choosing another scale shows "A restart is required
to apply it", and Apply puts up a message box saying the same). What follows it (`scale::px` turns 96-dpi pels into scaled ones):

- the system metrics: SV_CYTITLEBAR, SV_CYMENU, the scroll bar sizes,
  the border widths (SV_CXBORDER, SV_CXDLGFRAME, SV_CXSIZEBORDER),
  SV_CX/CYMINMAXBUTTON, SV_CXICONTEXTWIDTH; the frame controls,
  menus (item heights, gaps, the check mark and cascade arrow), list
  boxes, MLEs, entry field margins, check boxes and radio buttons, the
  arrows of scroll bars, combo boxes, spin buttons, sliders and
  notebooks, the title-bar buttons and the system bitmaps
  (`WinGetSysBitmap`);
- icons and pointers: SV_CXICON/SV_CXPOINTER are 32 x the scale (48 at
  150%); icons are chosen and scaled to it as they are loaded, the
  system pointers with them (hot spots kept on the same pel). The
  hardware cursor takes at most 64 x 64, so above 200% it gets the
  pointer made smaller;
- dialog units: 2 x the scale pels each (3 at 150%), so every dialog
  template, IBM's included, grows;
- fonts: the system font is 13 x the scale pels; DevQueryCaps reports
  CAPS_HORIZONTAL/VERTICAL_FONT_RES as 96 x the scale (FONTMETRICS
  sXDeviceRes too), a presentation parameter font of N points is
  N x that / 72 pels, and IBM's WarpSans and other image fonts are used
  only at the resolution they were made for (a 120 dpi one at 125%),
  else the outline faces draw them. Programs that size
  fonts from the font resolution get bigger text too;
- the Workplace Shell (`util::ui`, from SV_CXICON): the WarpCenter, the
  LaunchPad (laid out for 96 dpi, then scaled), folder and desktop icon
  grids.

CAPS_HORIZONTAL_RESOLUTION stays the screen's, so page units (PU_LOMETRIC
and the like) keep their size, and programs that place controls in pels
(`WinCreateWindow` with fixed sizes) keep them: their text and controls'
insides grow, their windows do not, as on other systems with programs
that do not know about the scale.

## Fonts

PM draws text anti-aliased from outline fonts, rendered by rs2's own
code in `crates/gpi`: `ttf.rs` reads TrueType (head, maxp, hhea, hmtx,
loca, glyf with composite glyphs, cmap formats 4 and 12, OS/2, name)
and holds the rasteriser (each edge's signed area accumulated per pel,
as font-rs does; a 0.8 gamma so thin stems keep their weight);
`type1.rs` reads Type 1 (.PFB: eexec, Subrs, CharStrings; the
charstring operators with seac accents, flex and hint replacement).
There is no hinting: the scale is nudged so the x-height is whole pels
and the baseline sits on a pel boundary. A face (`font::Source`) keeps
the sizes made from it (up to 32), each a `Font` whose glyphs are
coverage maps for code page 850; text blends them over what is there
(other mixes take pels at half coverage).

`userland/pmwin/src/fonts.rs` chooses the files, the first time a PM
process starts (the fonts live in the shared state, so every process
uses the same rendered glyphs):

| Use | IBM's, if installed | Otherwise (shipped with rs2) |
|-----|----------------------|------------------------------|
| System font (controls, menus, titles) | WarpSans 9 pt for 96 dpi (`OS2\DLL\DSPRES.DLL`, resource type 1000) | Liberation Sans at 13 pels |
| Monospaced (MLEs) | | Liberation Mono at 13 pels |
| Helvetica, Times New Roman, Courier (and Bold, Italic, Bold Italic) | `PSFONTS\HELV*.PFB`, `TNR*.PFB`, `COUR*.PFB` | `PSFONTS\LIBSANS*.TTF`, `LIBSERIF*`/`LIBSERF*`/`LIBSRFBI`, `LIBMONO*`/`LIBMONBI` |
| Image faces | `DSPRES.DLL`, `HELV.FON`, `TIMES.FON`, `COURIER.FON`, `COURIERI.FON`, `SYSMONO.FON`, offered to every process as if loaded with `GpiLoadFonts` | drawn from the outline faces |

The Liberation fonts are under the SIL Open Font License 1.1
(`PSFONTS\LIBERATN.TXT`). IBM's come from the OS/2 CD through APPINST
("OS/2 fonts"); rs2 never ships them. VIO windows keep the kernel's
unscii cells, and the pointer and icon glyphs unscii (`font::vio`).

A font name ("points.face[.Bold][.Italic]", `fonts::by_name`) is IBM's
bitmap of that point size for 96 dpi where installed, else the outline
face at points x 96 / 72 pels. Controls measure text in pels: entry fields (scrolling, the cursor,
selection, hit testing), wrapping (`draw::wrap`), mnemonic underlines,
container icon titles (at least 75 pels, SV_CXICONTEXTWIDTH) and
details columns. Dialog units stay 2x2 pels whatever the font.

## Profiles (INI files)

PMSHAPI's `Prf*` calls work on OS/2 binary INI files, shared by every
process in the system. The format logic is a host-tested `no_std`
crate, `crates/inifile` (parse, serialise, the program list records;
`cargo run -p inifile --example inidump FILE.INI` dumps a profile);
the DLL (`userland/pmshapi`) does the files, the sharing and the API.
PMSHAPI does not import PMWIN: text-mode programs load it too (REXXUTIL's
`SysIni`, IBM TELNET).

**Format.** Little-endian; offsets from the start of the file.

| Record | Size | Fields |
|--------|------|--------|
| header | 20 | `FFFFFFFF`, offset of the first application (0x14), file size, two reserved words (0) |
| application | 20 | offset of the next application (0: last), offset of its first key (0: none), reserved (0), name length with its NUL (u16), the same again (u16), offset of the name |
| key | 24 | offset of the next key (0: last), reserved (0), name length with NUL (u16), again (u16), offset of the name, value length (u16), again (u16), offset of the value |

IBM's writer puts each application record, then its name, then for
each key the key record, the key name and the value, in list order; an
empty profile is the header alone (first offset 0x14 = file size).
`inifile` writes exactly that layout: the IBM files on the media
written that way (`epw.ini`, `MMPMCONN.INI`, `MARKVIS\MODULES.INI`)
and the 39 KB OS2.INI IBM's MAKEINI builds from `INI.RC` come out byte
for byte the same after parsing and re-serialising; MAKEINI in turn
updates files rs2's PMSHAPI wrote without losing anything. Files IBM's writer
updated in place can hold stale records nothing links to (`vpd.ini`,
which also has non-zero reserved header words): readers follow the
links only. Values hold at most 65535 bytes. The reader checks every
offset and length, cuts chains that leave the file or loop, and keeps
what it could read; a file without the signature is "foreign" (not
opened by `PrfOpenProfile`, never overwritten), an empty file is an
empty profile.

**Names are case-sensitive.** The PM Programming Reference says so for
every Prf call ("There is no case-independent searching"; "This avoids
any code-page dependency"), and IBM's own names mix case
(`PM_Workplace:Location`, `PM_WorkPlace:Restart`); so `App`, `APP` and
`app` are three applications. (The in-memory PMSHAPI before this
compared case-insensitively.)

**Order.** Applications and keys keep the order of the file; new keys
and new applications are appended. IBM's writer behaves differently
for applications, as seen in MAKEINI, which carries its own copy of
the profile code: it prepends a new application and, reading a file,
builds its list in reverse, so every load and save reverses the order
of the applications (keys keep theirs and are appended). Application
order therefore means nothing in IBM's files; rs2 keeps it stable.

**Which files.** `HINI_USERPROFILE` and `HINI_SYSTEMPROFILE` are the
files named by `USER_INI` and `SYSTEM_INI` (`SET USER_INI=` in
CONFIG.SYS, as on OS/2) in the environment of the first process that
uses PMSHAPI, else `\OS2\OS2.INI` and `\OS2\OS2SYS.INI` on the boot
drive; they are created (empty) on first use. `HINI_PROFILE` (0)
searches the user profile, then the system profile (enumerations list
both, user entries first), and writes to the user profile.
`PrfOpenProfile` resolves the name to a full path, creates a missing
file, refuses the current user and system profiles and foreign files,
and returns a handle valid in the calling process; the same file can
be open under several handles. `PrfCloseProfile` fails for
`HINI_USERPROFILE`/`HINI_SYSTEMPROFILE` and unknown handles.
`PrfQueryProfile` returns both names (`cch` 0 asks for the length,
which includes the NUL; FALSE when a name was cut). `PrfReset` makes
another file the user profile for every process (created if missing);
the system profile name must stay the same.

**Calls.** As documented in the PM reference: `PrfQueryProfileData`
copies as much as fits, sets `*pulBufferMax` to the bytes copied and
returns FALSE if that was not all; `PrfQueryProfileString` copies the
value (or the default; 0 without either) with a NUL in the buffer's
last byte when it had to cut, and returns the bytes copied with the
NUL; `PrfQueryProfileInt` returns the leading decimal number (0 if the
value does not start with one, the default if the key is missing);
`PrfQueryProfileSize` gives a value's size or the buffer an
enumeration needs. With `pszApp` NULL the calls enumerate the
applications, with `pszKey` NULL the keys of one application, as
NUL-terminated names followed by a final NUL (the length reported
leaves out that final NUL; too small a buffer gets a cut list and
FALSE). Writing NULL data deletes a key, a NULL key deletes the
application, NULL application, key and data empty the profile; an
application whose last key is deleted goes too.

**Sharing.** One named mutex semaphore (`\SEM32\PMSHAPI\PRF`)
serialises all profile access in the system; every call holds it from
start to end in a must-complete section (a process being killed
finishes its update; if one dies holding it anyway, the next caller
gets ERROR_SEM_OWNER_DIED and carries on). A named shared memory object
(`\SHAREMEM\PMSHAPI\PRF`, 4 KB) holds the current user and system
profile names and 256 generation counters, one per hash of a file's
full path. Each process keeps the profiles it uses parsed in memory;
before each use it compares the file's counter and its size and time
stamp with what it saw and re-reads the file if either changed (the
time stamp catches files replaced by other means, such as COPY). Every
write goes to disk at once, still under the mutex, and bumps the
counter, so the next call in any process sees it and a process that
dies loses nothing. Writing through costs a whole-file rewrite per
call: 200 writes to a small profile take about 0.5-0.8 s under QEMU
(TCG); nothing is cached dirty, so there is nothing to flush at
`PrfCloseProfile` or process end.

**Safe replacement.** A profile `X.INI` is replaced the way IBM's
writer does it (traced in MAKEINI): the new contents go to `X.!!!`,
which is flushed (`DosResetBuffer`); then `X.INI` is renamed `X.###`,
`X.!!!` renamed `X.INI`, and `X.###` deleted (`DosMove` never
replaces a file; this works on FAT and HPFS). A crash leaves either
`X.INI`, or `X.###` and a complete `X.!!!`: when `X.INI` is missing,
`X.!!!` becomes the profile if it parses as a whole profile, else
`X.###` is renamed back. A read-only profile is read but not written.

**The program list.** `PrfCreateGroup`, `PrfAddProgram`,
`PrfChangeProgram`, `PrfQueryDefinition`, `PrfQueryProgramTitles`,
`PrfQueryProgramHandle`, `PrfRemoveProgram` and `PrfDestroyGroup` keep
groups and programs in a profile (the user profile for `HINI_PROFILE`),
so a desktop shell can read them from OS2.INI. The Toolkit's
os2386.lib has no 32-bit ordinals for `PrfCreateGroup` and
`PrfQueryProgramHandle`: they are at rs2-private ordinals 9000 and 9001
(`userland/pmshapi/exports.private`). Everything is in the application
`PM_RS2_ProgramList`:

- key `NextHandle`: the next handle to give out (4 bytes,
  little-endian), so a removed entry's handle is not reused;
- one key per group or program, named by its handle as eight
  upper-case hex digits (`0000000C`), in creation order (readers skip
  keys that are not eight hex digits); the value:

| Offset | Size | Contents |
|--------|------|----------|
| 0 | 4 | layout version, 1 |
| 4 | 4 | the group the entry belongs to; `SGH_ROOT` (0xFFFFFFFF) for a group |
| 8 | 4 | `PROGTYPE.progc` (`PROG_GROUP`, 5, for a group) |
| 12 | 4 | `PROGTYPE.fbVisible` (`SHE_VISIBLE` 0, `SHE_INVISIBLE` 1, `SHE_PROTECTED` 2) |
| 16 | 36 | `SWP swpInitial` (fl, cy, cx, y, x, hwndInsertBehind, hwnd, two reserved) as given |
| 52 | ... | six fields: title, executable, parameters, startup directory, icon, environment; each a u16 length (0xFFFF: the pointer was NULL) and that many bytes, no NUL; the environment holds its strings each with its NUL, without the list's final NUL |

`inifile::proglist` reads and writes these records. Queries put the
strings after the structures in the caller's buffer
(`PrfQueryDefinition`: PROGDETAILS, 72 bytes, then the strings, NULL
pointers for absent ones; `PrfQueryProgramTitles`: the PROGTITLE
array, 16 bytes each, then the titles; `SGH_ROOT` lists the groups);
called with no buffer they return the size needed (and the count),
with too small a buffer 0. `PrfCreateGroup` returns the existing group
of the same title; `PrfAddProgram` needs an existing group;
`PrfRemoveProgram` removes programs, `PrfDestroyGroup` a group with
its programs; `PrfQueryProgramHandle` matches the executable
case-insensitively, a name without a path in any directory.

**On the desktop.** As on OS/2 2.x and later, where installers written
for OS/2 1.x make their groups with these calls (IBM's PMSHAPI posts
each change to the shell), a change to the user profile's list shows in
the Workplace Shell (`userland/pmshapi/src/desktop.rs`): a group is a
folder on the desktop with the object ID `<PRF_GROUP_hhhhhhhh>` (its
handle), a program a program object in its group's folder
(`<PRF_PROG_hhhhhhhh>`: EXENAME, PARAMETERS, STARTUPDIR, ICONFILE,
PROGTYPE from the details); changing a program makes its object again,
removing a program or destroying a group deletes the objects. Groups and
programs with `SHE_INVISIBLE` get none. PMSHAPI loads PMWP for this when
first needed; without a running shell nothing happens. WPSTEST checks it.

**WinStartApp** (`userland/pmshapi/src/startapp.rs`) starts a
PROGDETAILS as a session with DosStartSession: its progc's session type
(the command processor for `*` or no executable, and for .CMD/.BAT
files), its startup directory, the caller's environment with the
details' variables (the shell's `WORKPLACE_PROCESS=YES` goes on as
`WORKPLACE__PROCESS=NO`, as IBM's shell passes it), pszParams in place
of the details' parameters, SAF_MAXIMIZED/MINIMIZED/BACKGROUND. With
SAF_STARTCHILDAPP the session is related: its end comes on a
termination queue of the caller's process (`\QUEUES\RS2\STARTAPP\pid`),
which a thread reads to post `WM_APPTERMINATENOTIFY` (HAPP, result code)
to the notify window; `WinTerminateApp` stops such a session. The HAPP
is the session's process ID. MMPARTS starts its helper programs so.

**Not done.** WinGetLastError codes (PMSHAPI does not call PMWIN), the
`PL_ALTERED` broadcast after `PrfReset`, `PrfQueryProgramCategory` (the
16-bit one returns PROG_DEFAULT);
the profile names in shared memory last while some process
has PMSHAPI loaded (afterwards `USER_INI`/`SYSTEM_INI` apply again, so
a `PrfReset` is forgotten); the program list is rs2's own layout, not
IBM's (Warp 4's Workplace Shell keeps its objects in `PM_Abstract:*`
and `PM_Workplace:*` instead).

## The desktop shell (RS2SHELL)

`C:\OS2\RS2SHELL.EXE` (`userland/rs2shell`) is rs2's own desktop: an
ordinary PM program, a stepping stone towards the Workplace Shell
(there is no SOM). It is the protected shell of the distributed system
(`PROTSHELL=C:\OS2\RS2SHELL.EXE` in CONFIG.SYS), so the kernel starts
it after CONFIG.SYS and starts it again if it ends. Only one runs (a
named mutex semaphore); without a graphics display it runs the
text-mode command processor (`OS2_SHELL`) instead. `RS2SHELL /MAKEINI`
only makes the default objects and ends.

**The desktop** is a frame without border or title covering the screen,
with a container (icon view) as its client's child. PMWIN keeps it
below every other window: `Rs2SetDesktopWindow(hwnd)` (PMWIN private
ordinal 9007; 0 ends it, returns the previous one) pins a top-level
window at the bottom of the z-order, so activating it does not raise
it and windows sent to the bottom (`HWND_BOTTOM`, minimized desktop
icons) go just above it. The window list leaves it out (no title). Its
colour is the container's `PP_BACKGROUNDCOLOR` presentation parameter
(white text on dark colours, `PP_FOREGROUNDCOLOR`), from OS2.INI. It
shows the visible program groups as folders (by default Command
Prompts and Programs), Drives, the Minimized Window Viewer, the Window
List (it opens PMWIN's window list, as Ctrl+Esc does), the program
objects of the hidden group "Desktop" and Shutdown.

**Folders** open in windows (title bar, sizing border, min/max buttons,
a View menu: icon, details or tree view, Arrange, Refresh, Close); each
remembers its place, size and view. Kinds:

- a program group: its program objects (icons from the program's
  `.ICON` EA or resources through `WinLoadFileIcon`; command prompts
  have rs2's own);
- Drives: one icon per drive (`DosQueryCurrentDisk`; CD icon for CDFS
  drives, labels from `DosQueryFSInfo`);
- a directory (a drive's root, then each subfolder in a new window):
  folders first, then files, with `WinLoadFileIcon` icons and, in the
  details view, size, date and time; directories are arranged, not
  positioned;
- the Minimized Window Viewer: the frames minimized meanwhile;
- the Startup folder (a program group): see below.

Besides their own objects, the desktop, groups and directories show
the shadows kept in them (see Shadows below).

**The tree view** (View > Tree view) of Drives and directory windows
is the container's tree (`CV_TREE`, mini icons, tree lines) of folders
only: Drives shows the drives, a directory shows itself, open, with
its subfolders. A record whose folder has subfolders gets a placeholder
child, so it has its + button; expanding it (`CN_EXPANDTREE`) replaces
the placeholder with the subfolders, each checked for subfolders of
its own (`MUST_HAVE_DIRECTORY` search) — so a tree reads one level
ahead, on demand. Enter or a double click opens a folder in its own
window; folders in the tree take drops.

**Objects** open with a double click or Enter: folders open, program
objects start (`DosStartSession` in the object's working directory, or
the program's, with its parameters and session type; `*` is the
command processor), executables start (`.EXE`/`.COM` as their type
says, `.CMD`/`.BAT` in a command prompt window with `/K`), other files
open with the program associated with their extension (OS2.INI
`RS2_Associations`: TXT, DOC, LOG, ME, SYS, CFG, ... with the System
Editor, `C:\OS2\E.EXE`), minimized windows are restored. Mouse button 2 opens a pop-up
menu: on objects Open, Settings (the program settings notebook) or
Properties (a file's size, date, attributes), Open in editor, Rename
(direct editing, also F2 or Alt+click), Copy..., Move..., Create
shadow... (files, folders and program objects; shadows of every kind
of object), Delete (with confirmation, also the Del key; folders with
their contents; Command Prompts, Programs and Startup cannot be
deleted); on shadows Original: Locate (opens the folder of the object,
selecting it), Copy, Move and Delete shadow; on a folder's background View, Arrange, Refresh,
Create program object, Create folder (a directory: a long name on HPFS,
`NEWFOLDR` on FAT), Open parent, Close; on the desktop Arrange,
Refresh, Create program object, Create folder (a program group), Window
list, System setup and Shut down. F5 refreshes.

**Copying and moving** (the Copy... and Move... menu items, or
dragging): the target folder dialog lists the desktop and the program
groups (for program objects and shadows) or the drives and, folder by
folder, the directories (for files; `[..]` goes up; a path can be
typed), with the new name for one object. Files and folders are copied
and moved on a worker thread (with its own message queue, posting to
the window thread): each file with `DosCopy`, so its EAs, attributes
and dates come along; directories are made one by one with their EAs
(`DosEnumAttribute`, `FIL_QUERYEASFROMLIST`, `DosSetPathInfo`) so each
file is reported; a move within a drive is `DosMove`, across drives a
copy and a delete. A progress window (shown when the job takes longer
than half a second) names the file and the target and shows files and
megabytes done of the total, with a bar, which also move within a
large file; Cancel stops at once, and the part of a file copied is
deleted. When the target has an object of that name (also when
copying into the same folder) the **name collision dialog** asks, as
the Workplace Shell's does: Rename (a free name is offered: `NAME
(2).EXT` on file systems with long names, `NAME~2.EXT` on FAT),
Replace (for a folder: the one there with everything in it), Skip or
Cancel. Errors ask whether to go on. The shell's own code for this is
`fileops.rs` (no windows; DESKTEST includes it) and `copy.rs`.
Program objects are copied (`PrfAddProgram`) or moved (added, then
removed) between the desktop and groups.

**Shadows** (Create shadow..., Ctrl+Shift+drag, or a file dropped on
the desktop or a group) stand for a file or folder, a program object,
a group, a drive, Drives, the Minimized Window Viewer, the Window List
or Shutdown; they live in OS2.INI (`RS2_Shadows`, below) by the folder
they are in and their object's path or object id. A shadow shows its
object's title and icon with the title in the shadow colour (the
container's `CA_OWNERDRAW`: blue, light blue on dark backgrounds),
opens its object, and is broken (grey title, a plain icon; opening it
offers to delete it) when the object is gone. The shell keeps shadows
with their objects when it renames or moves files and folders (also
for shadows kept in a moved directory), moves program objects or
renames groups, and deletes them with their objects.

**The Startup folder** (a visible program group, made on first start
or by the profile update) starts its program objects, and opens the
objects of its shadows, when the desktop starts for the first time
after the system starts, as the Workplace Shell's does. A shell
started again in the same session does not (the system atom
`RS2SHELL_STARTUP`, which lives as long as PM's shared state, marks
it done); `SET RESTARTOBJECTS=NO` turns it off. `RS2SHELL /STARTUP`
does only this and ends (DESKTEST uses it).

**Dragging** with mouse button 2 goes through PMDRAG as the Workplace
Shell's does (see [Drag and drop](#drag-and-drop-pmdrag)): the
container's `CN_INITDRAG` makes a DRAGINFO with an item per selected
object and calls `DrgDrag` (until button 2 goes up; Esc cancels); the
dragged records have source emphasis. Files and folders are
`<DRM_OS2FILE,DRF_UNKNOWN>` items with their directory and name
(`hstrContainerName`, `hstrSourceName`) and a type by extension (Plain
Text, Executable, ...), so any program that takes files can use them;
a target that asks for a file to be rendered (`DM_RENDER` with
`hstrRenderToName`) gets a copy there and `DM_RENDERCOMPLETE`. The
shell's other objects are `<DRM_OBJECT,DRF_OBJECT>` items with their
object id. As a target (the containers' `CN_DRAGOVER` and `CN_DROP`)
the shell takes files from any program (`DRM_OS2FILE` with a directory
and a name) and its own objects, with the operation the user holds
down (Ctrl copies, Shift moves, Ctrl+Shift makes shadows) or the
Workplace Shell's default: files move within a drive and are copied to
another; icons dropped in their own folder move there (positions are
kept in OS2.INI at once); program objects move between the desktop
and groups; a program file dropped on the desktop or a group becomes a
program object and other files become shadows there (at the drop
point); files dropped on a program object, or on a program file,
start it with their names as parameters; folders, drives and groups
(their icons, shadows of them, the folders of a tree) take drops into
them. Every item's source gets `DM_ENDCONVERSATION`.

**Program objects** are the program list in OS2.INI (see
[Profiles](#profiles-ini-files)), so programs using the `Prf*` program
list calls see them and the shell sees theirs (any visible group
appears on the desktop). The settings notebook (a `BKS_TABBEDDIALOG`
notebook with three page dialogs) edits the path and file name (Find...
opens the file dialog), parameters and working directory, the session
type (as the program says, OS/2 window, OS/2 full screen, Presentation
Manager) and the title, through `PrfAddProgram` or `PrfChangeProgram`.
Renaming a group makes a new group with the programs (the program list
has no call to rename one).

**What the shell keeps in OS2.INI** besides the program list:

| Application | Key | Value |
|-------------|-----|-------|
| `RS2_Desktop` | `Version` | `5` once the default objects have been made (the shell's MAKEINI step, rs2's own content, not IBM's INI.RC; older versions get what is new) |
| | `DesktopGroup`, `PromptsGroup`, `ProgramsGroup`, `StartupGroup` | the group handles (hex) |
| | `NextShadow` | the next shadow id (hex) |
| | `Background` | desktop colour, `RRGGBB` |
| | `MinimizeTo` | `VIEWER` (default) or `DESKTOP` |
| `RS2_IconPos` | `FOLDER\|OBJECT` | `x y` (the container's `ptlIcon`); folders `DESKTOP`, `G` + group handle, `DRIVES`; objects `G`/`P` + handle, `DRIVES`, `DRIVE:C`, `SHUTDOWN`, `S` + shadow id, ...; `FOLDER\|@HEIGHT` the height they are from (icons keep their distance from the top when a folder or the screen changes height) |
| `RS2_Windows` | folder (`DIR:C:\OS2\` for directories) | `x y cx cy view` |
| `RS2_Associations` | extension (upper case) | the program |
| `RS2_Shadows` | `S` + id (8 hex digits) | the folder (`DESKTOP`, `G` + group handle, `DIR:` + directory), a tab, the object: a full path or an object id (`P`/`G` + handle, `DRIVES`, `DRIVE:C`, `MINIMIZED`, `WINLIST`, `SHUTDOWN`) |

The first start makes the groups Desktop (hidden), Command Prompts
(OS/2 Window, OS/2 Full Screen), Programs (System Editor if E.EXE is
installed, Install rs2) and Startup (empty), the associations and the
colour; a missing piece is made again later.

**Minimized windows** go to the Minimized Window Viewer: the shell is
PMWIN's minimized window viewer (`Rs2SetMinimizeViewer`), so minimizing
hides the frame and the shell lists it; a double click restores it, the
pop-up menu also closes it. System setup can switch back to icons at
the bottom of the desktop (above the pinned desktop window).

**System setup** sets the desktop colour (six presets or `RRGGBB`) and
where minimized windows go.

**Shutting down** (the Shutdown object, the desktop's menu, or closing
the desktop) asks whether to shut down or restart, then: the text
sessions (full screen and windowed) end with their programs; every PM
program's frame gets `WM_SAVEAPPLICATION` and `WM_CLOSE`, as OS/2's
shutdown does, so a program may still ask about unsaved work (the
System Editor does); a status window counts the programs left. When
none is left (after 20 s the shell asks whether to end the rest with
`DosKillProcess`), `DosShutdown(0)` flushes and stops the file systems
(profiles are written through at once anyway) and `Rs2PowerOff` turns
the machine off or restarts it. If the machine cannot turn itself off,
a black screen says that it is safe to do so.

**Booting into the desktop** is the default of the distributed system
(dist/CONFIG.SYS) and of systems installed from it. Fallbacks to the
text-mode command prompt: press T while the boot loader waits (one
second; `bootwait=MS` on the kernel command line, `\RS2\CMDLINE`, sets
the wait, 0 none), which adds `textmode` to the kernel command line;
`textmode` there runs `OS2_SHELL` (CMD.EXE) instead of PROTSHELL; or
`PROTSHELL=C:\OS2\CMD.EXE` in CONFIG.SYS. From the desktop, Ctrl+Esc
offers command prompts in a window or full screen. For development,
`cargo xtask run --desktop` boots into the Workplace Shell
(`init=OS2\PMSHELL.EXE` in place of work/cmdline.txt's `init=`;
`--init OS2\RS2SHELL.EXE` boots RS2SHELL, the earlier desktop).

### Drag and drop (PMDRAG)

PMDRAG.DLL (`userland/pmdrag`) does direct manipulation as IBM's does
(its code is in IBM's PMCTLS.DLL; studied in Ghidra with the debug
symbols):

- String handles are atoms of the system atom table (a string starting
  with `!` or `#` gets a 0xFF byte in front so it is not an integer
  atom), so every process sees them: `DrgAddStrHandle`,
  `DrgQueryStrName[Len]`, `DrgDeleteStrHandle`,
  `DrgDeleteDraginfoStrHandles` (each of the items' handles once).
- A DRAGINFO is giveable and gettable shared memory (the same address
  in every process): a 0x2C-byte header (magic 0xF00E0E0F, the items'
  address) in front of the DRAGINFO and its DRAGITEMs.
  `DrgAllocDraginfo`/`DrgReallocDraginfo`; a target gets at it with
  `DrgAccessDraginfo` (`DosGetSharedMem`) and lets go with
  `DrgFreeDraginfo` (`DosFreeMem`; it goes away when the last process
  has), which fails for the source while its drag runs
  (PMERR_SOURCE_SAME_AS_TARGET), so a source that is its own target
  frees it once, after `DrgDrag`; `DrgPushDraginfo` gives it to a
  window's process. DRAGTRANSFERs are the same behind a header with
  magic 0xE0E00F0F; `DrgSendTransferMsg` (`DM_RENDER`,
  `DM_RENDERPREPARE`) and `DrgPostTransferMsg` (retrying while the
  queue is full) give them to the receiver first.
- `DrgDrag(hwndSource, pdinfo, pdimg, cdimg, vkTerminate, pRsvd)` is
  modal: it captures the mouse for the source window and reads the
  thread's messages itself (dispatching the others) until the
  terminating button goes up (`VK_ENDDRAG`: `WM_ENDDRAG`, or button 2
  up) or Esc. Over each window under the pointer (`WinWindowFromPoint`
  with children) it sends `DM_DRAGOVER` (the DRAGINFO and the pointer
  position) and the source `DM_DRAGOVERNOTIFY` with the answer; a
  window that answered `DOR_NEVERDROP` gets no more until the pointer
  leaves it; leaving a window sends `DM_DRAGLEAVE`; F1 posts
  `DM_DROPHELP` and ends the drag. The operation (`usOperation`) is
  `DO_DEFAULT`, or `DO_COPY`, `DO_MOVE`, `DO_LINK` with Ctrl, Shift,
  Ctrl+Shift held down (at the start and as the keys change; another
  key held, `DO_UNKNOWN`); with the default the target must name an
  operation (copy, move, link or create a program object) or one of its
  own above `DO_UNKNOWN`. At the end a window that answered `DOR_DROP`
  gets `DM_DROP` (sent), with `usOperation` set to the operation it
  named if the user chose none, and `DrgDrag` returns it; else 0.
  `WM_QUIT` during a drag ends it and is posted again.
- The drag images go with the pointer: icons (`DRG_ICON`, the mini
  icon with `DRG_MINIBITMAP`), bitmaps (`DRG_BITMAP`, `DRG_TRANSPARENT`:
  the bottom-left pel's colour is not drawn), polygons (`DRG_POLYGON`,
  `DRG_CLOSED`), stretched to `sizlStretch` (`DRG_STRETCH`), at their
  offsets, the first on top, halftoned for `DO_COPY` (as IBM's
  `vfDrawHalftone`). For `DO_LINK` (and program objects made of program
  files) an inverted line with a ball at each end goes from where the
  drag started to the pointer (`vfDrawLink`). PMWIN draws both on the
  screen under the pointer, hardware cursor or not (`Rs2DragImages`,
  PMWIN 9009; `pointer.rs`'s DragLayer, hidden with the pointer around
  all drawing), and holds the pointer while the drag runs
  (`Rs2HoldPointer`, 9017: what windows set meanwhile is not shown): the
  arrow over windows that take the drop, two arrows for a copy,
  `SPTR_ILLEGAL` elsewhere. `DrgSetDragPointer` replaces it while the
  pointer is over the same window, `DrgSetDragImage` changes the images.
  Each DRAGITEM's `cxOffset` and `cyOffset` are its image's. An operation
  the source set in the DRAGINFO (`DO_CREATE`) stands while no key is
  held.
- Lazy drag (pick up and drop), as IBM's DRGLAZY: `DrgLazyDrag` returns
  at once and sets a system input hook that passes the drag button
  (`SV_BEGINDRAG`) going down and up, and, while it is down, mouse
  moves and Ctrl/Shift, to an object window in the source's process.
  Held down with Ctrl (`DO_COPY`), Shift (`DO_MOVE`) or both (`DO_LINK`)
  the drag button drops: `DM_DRAGOVER` as the pointer moves, `DM_DROP`
  when it goes up over a window that answered `DOR_DROP`. Without those
  keys the click is the window's (a target's pop-up menu offers Drop
  and calls `DrgLazyDrop`); `DrgCancelLazyDrag` puts the objects down.
  The source gets `DM_DROPNOTIFY` (mp2 the target or 0) at the end.
  `DrgQueryDragStatus` gives `DGS_LAZYDRAGINPROGRESS` and
  `DrgQueryDraginfoPtr` the DRAGINFO in every process (the state is in
  named shared memory); `DrgDrag` fails meanwhile.
- `DrgDragFiles` and `DrgAcceptDroppedFiles` as IBM's DRGFILES: the
  source's files are `<DRM_OS2FILE,DRF_UNKNOWN>` items of an object
  window (the type given, or the file's `.TYPE` EA, or `Unknown`) that
  answers `DM_RENDERPREPARE`/`DM_RENDER` with a thread that copies or
  moves the file (`DM_DRAGERROR` to the owner on failure: abort, skip,
  replace, retry or a new name) or, with `fSourceRender`, lets the owner
  do it (`DM_RENDERFILE`, then `DM_FILERENDERED`), and tells the owner
  `DM_DRAGFILECOMPLETE` (`DF_SOURCE`) as each conversation ends. A
  window `DrgAcceptDroppedFiles` subclasses takes `DO_COPY` and
  `DO_MOVE` (the default its own) of files of its types into its
  directory (the current one by default), asks for `DM_EMPHASIZETARGET`,
  renders the items one after another and gets `DM_DRAGFILECOMPLETE`
  for each file done. (IBM's PMCTLS sends the target's to the item's
  window; rs2 to the target, as documented.)
- RMF strings and types (`crates/pmwin/src/drag.rs`, host-tested):
  `<mechanism,format>` pairs and `(m1,m2)x(f1,f2)` cross products,
  blanks ignored, the first pair native; type lists with the first the
  true type: `DrgVerifyRMF` (NULL matches any), `DrgVerifyNativeRMF`,
  `DrgQueryNativeRMF[Len]`, `DrgVerifyType`, `DrgVerifyTrueType`,
  `DrgVerifyTypeSet`, `DrgQueryTrueType[Len]`.
- `DrgQueryDragStatus`, `DrgQueryDraginfoPtr`,
  `DrgQueryDraginfoPtrFromHwnd`, `DrgQueryDraginfoPtrFromDragitem`
  (the header in front of the item), `DrgGetPS`/`DrgReleasePS`.

The System Editor takes a file dropped on its window (see below); the
desktop shell drags and takes drops as described above.

**Not done** (PMDRAG): the line IBM draws from the start for a link
(`DO_LINK`) during a lazy drag; drag images larger than 64 pixels are
cut.

**Not done** (shell): templates, object settings other than program
objects' (and a file's properties), the lock-up, a real Workplace
Shell object model (the desktop is not a directory: files dropped on
it become shadows, not moved there), shadows kept in a directory
folder are rs2's (in OS2.INI, not abstract objects in the directory),
undoing a move, deleting into a trash can (there is no shredder or
trash can), drag and drop with the keyboard (Shift+F10 menus do it).

## The System Editor (E.EXE)

`C:\OS2\E.EXE` is rs2's own System Editor (userland/e). Its behaviour
follows OS/2's E, studied in IBM's binary with Ghidra (`e.sym` from the
debug symbols) and in its resource DLL (EHXDLMRI.DLL); the code, texts
and templates are rs2's own. IBM's E runs as well (see
[COMPATIBILITY.md](COMPATIBILITY.md#presentation-manager-programs)).

- **Window**: a standard frame (class `EHXMAIN`, task list entry) titled
  with the file's full name or "Untitled" (after the program's own title
  and " - " when the frame has one); the client holds a WC_MLE (id
  0x200, both scroll bars, no border). The window comes back where it
  was (OS2.INI `WINDOWPOSITION`, written on exit), else where the shell
  puts programs (WinQueryTaskSizePos).
- **Menus** with E's ids (File 0x400: New 0x402, Open 0x401, Save 0x403,
  Save as 0x404, Autosave 0x406, and rs2's own Print 0x405: the text on
  the default printer, after asking, in Courier 10 points through a
  queued DC, `e/src/print.rs`; Edit 0x410: Undo 0x411, Cut 0x422, Copy
  0x423, Paste 0x424, Clear 0x425, Find 0x426, Select all 0x427; Options
  0x428: Set font 0x42a, Set colors 0x42b, Word wrap 0x42c with On 0x433
  and Off 0x434; Help 0x42d: Help index 0x42f, General help 0x431, Using
  help 0x42e, Keys help 0x430, Product information 0x408). WM_INITMENU
  enables them: Autosave needs a file name; Cut/Copy/Clear a selection;
  Paste text on the clipboard; Find and Select all some text; Undo names
  what MLM_QUERYUNDO reports ("Undo typing", "Redo paste", ...). As in
  E, a menu command ends the undo history (MLM_RESETUNDO). Ctrl+F (also
  with Shift) is Find and F3 closes the window (command 0x409); the
  editing keys are the MLE's own. A failed MLE edit command says so
  ("Clipboard Error").
- **Files**: `E [file]`, File > Open (WinFileDlg, Help shows panel
  0x1043), New. A file that is not there opens empty under its name.
  Text is CR LF (MLFIE_CFTEXT); E writes a Ctrl+Z end-of-file mark after
  it and drops one when reading. NUL characters in a file are shown as
  blanks after asking ("Continue loading file" / "Stop loading file").
  Read and write errors offer Retry. Save with no changes says there is
  nothing to save.
- **File types (.TYPE EA)**, decided before a save as E does: on a file
  system without EAs nothing; once a save in this session dealt with
  the file's type, nothing more; **Save as** and a new file through it:
  the default type (Plain Text, or what the Type dialog chose last,
  OS2.INI `USDEFAULTTYPEEA`); a malformed .TYPE: replaced by the
  default; a type the editor knows (Plain Text, OS/2 Command File, DOS
  Command File; EAT_ASCII, EAT_MVST or EAT_MVMT): kept; **no type**:
  "Save notification" (Type... opens the Type dialog, whose Set saves
  with that type; Save as...; Cancel); **types it does not know**: a
  question whether to add "Plain Text" (Yes keeps them and adds it, No
  saves as they are, Save as..., Cancel). Saving for autosave titles
  these "Autosave notification", and Cancel there turns autosave off.
  Save as (WinFileDlg with the type list, a Type... button and Help
  0x1072) asks before replacing a file.
- **Closing**: WM_CLOSE (the close button, F3, the shell's shutdown,
  which also sends WM_SAVEAPPLICATION first) with unsaved changes beeps
  and asks "NAME has changed. Do you want to save it?" (Save, disabled
  for Untitled, and Save as stay in the question until the file is
  written; Discard empties the window; Cancel keeps it). A WM_QUIT from
  outside asks the same after the message loop ends; Cancel then calls
  WinCancelShutdown and the loop goes on.
- **Autosave** (File > Autosave: a check box and a spin button, 1 to
  9999 changes; Set only with a valid number): MLN_CHANGE counts
  changes, and after N of them File > Save runs.
- **Find** (Ctrl+F, modeless): Find (default once there is text),
  Change, then find, Change and Change all (enabled after a match was
  found), Case sensitive and Wrap (kept in OS2.INI); the texts stay for
  the next time; nothing found says so ("Find Notification").
- **Set font**: WinFontDlg with Apply (both OK and Apply set the font
  and tab stops of 8 average character widths; `FONTATTRS`,
  `FXPTSIZE`). **Set colors**: foreground and background from 16 named
  colours and Default, samples of normal and selected text, Apply (then
  Cancel is the default button) and Set (`ULFGNDCOLOR`,
  `ULBGNDCOLOR`). **Word wrap** On/Off (`BWRAPSTYLE`).
- **Settings** are OS/2's E's: OS2.INI application `EHXMAIN`, keys
  `IAUTOSAVE`, `BAUTOSAVEON`, `ULFGNDCOLOR`, `ULBGNDCOLOR`, `BWRAPSTYLE`,
  `BCASESENSEARCH`, `BWRAPSEARCH`, `USDEFAULTTYPEEA` (numbers as
  strings), `FONTATTRS`, `FXPTSIZE`, `WINDOWPOSITION` (binary).
- **Help**: E.HLP is looked for on the HELP path and in `\OS2\HELP` of
  the boot drive (then OS/2's EHXHP.HLP, whose panels have the same
  numbers). Found, it gets a help instance (WinCreateHelpInstance with
  E's help table: the frame's subtable maps the menu items, and one per
  dialog, by E's dialog ids, maps its controls to the dialog's panel;
  WinAssociateHelpInstance with the frame). The Help menu sends
  HM_HELP_INDEX, HM_EXT_HELP, HM_DISPLAY_HELP (Using help) and
  HM_KEYS_HELP (E answers HM_QUERY_KEYS_HELP); dialogs' Help buttons
  show their panel (HM_DISPLAY_HELP). Without a help file Help says it
  is not available. rs2's own E.HLP is written in IPF in
  `userland/e/E.IPF` (one panel per res= number of the help table, in
  rs2's own words) and compiled by xtask with `crates/ipf`'s compiler
  (`ipf::compile`; by hand: `cargo run -p ipf --example ipfc E.IPF
  E.HLP`) into `OS2\HELP\E.HLP` of the development and dist images.

`E /SELFTEST` checks the file and editing logic on a hidden window and
prints PASS/FAIL and `e selftest done: N failure(s)` (also on the
serial port): see [Testing](#testing).

**A file dropped on the window** (one item, a `DRM_OS2FILE` file with
its directory and name, dropped with the default operation or Ctrl)
opens in it, after asking about unsaved changes as File > Open does;
the MLE is subclassed for `DM_DRAGOVER` and `DM_DROP`, the opening
happens after the drop (posted), and the source hears
`DM_ENDCONVERSATION` (`drop.rs`).

**Not done**: the window's icon, Undo restoring a font or colours (rs2's MLE
does not undo those), the Set tabs dialog E has but does not offer.

## rs2's PM applets

rs2 has its own versions of the PM programs OS/2 Warp 4.52 installs,
so a system made only of rs2's files has them all: the Utilities
folder's (`<WP_TOOLS>`: Picture Viewer, Icon Editor, Clipboard
Viewer, Seek and Scan Files, Pulse), the drives' Check Disk and Format
windows, Locale in System Setup and the games (Klondike Solitaire,
Mahjongg, OS/2 Chess). Each was written after studying IBM's program
(Ghidra, its resources, running it on rs2) and behaves like it: the
same menus and commands, dialogs, settings and file formats, and the
same help panel numbers, so the shell's HELPPANEL= references work;
the code, the pictures and the help text (IPF, compiled by
`crates/ipf` into `OS2\HELP`) are rs2's own. They keep no resources:
menus, dialogs and accelerators are built in memory, as E.EXE's are,
through `userland/pmkit` (the PM entry points and constants they use,
menu and dialog templates, help instances made from tables of panel
numbers, OS2.INI settings, GPI helpers).

Where they are (xtask's USER_PROGRAMS, HELP_FILES and APP_DATA put
them on the development and dist images): `\OS2` for CLIPOS2,
MPCPUMON, ICONEDIT, GLOCALE, PMCHKDSK and PMFORMAT, `\OS2\APPS` for
PICVIEW, PMSEEK, KLONDIKE, MAHJONGG (with its layouts, `*.MAH`) and
OS2CHESS, their help in `\OS2\HELP`. The Workplace Shell's first start
(desktop version 12, [WPS.md](WPS.md#the-shell-process)) makes IBM's
objects for them, with INI.RC's titles, object IDs, help panels and
associations: the Utilities folder (`<WP_TOOLS>`) in Programs with
Picture Viewer (`<WP_PICV>`, `*.MET`, `*.PIF`), Seek and Scan Files
(`<WP_SEEK>`), Icon Editor (`<WP_ICON>`, `*.BMP`, `*.PTR`, `*.ICO`),
Pulse (`<WP_PULSE>`) and Clipboard Viewer (`<WP_CLIPV>`); the Games
folder (`<WP_GAMES>`) with Klondike Solitaire (`<WP_KLDK>`), OS/2 Chess
(`<WP_CHESS>`) and the Mahjongg Solitaire folder (`<MAH_FOLDER>`:
Mahjongg, `<MAH_EXE>`, `*.MAH`, and shadows of the layouts); Locale
(`<WP_LOCALE>`) in System Setup. A drive's pop-up menu has Check
disk... and Format disk... (IBM's ids 128 and 124), which start
`\OS2\PMCHKDSK.EXE X:` and `\OS2\PMFORMAT.EXE X:`; a CD drive's has Lock
disk and Eject disk instead.

### Clipboard Viewer (CLIPOS2.EXE)

`userland/clipos2`. As IBM's: the window is the clipboard viewer
(`WinSetClipbrdViewer`; a second copy says "Viewer already installed."
and ends); the title names the format shown, "Clipboard (Text)",
"Clipboard (empty)"; it follows the clipboard (`WM_DRAWCLIPBOARD`) and
shows text, a bitmap or a metafile, the display formats first, with
scroll bars (and the cursor keys) when the content is larger than the
window. Metafiles are played once without drawing (`RES_RESET`,
`SUP_SUPPRESS`) to learn their page size, then into a memory bitmap of
that size. Data whose owner draws it (`CFI_OWNERDISPLAY`) is passed to
the owner (`WM_PAINTCLIPBOARD`, `WM_SIZECLIPBOARD`, the scroll
messages). File > Exit; Display > Render lists the formats on the
clipboard by name (a registered format by its atom's name, else
"unknown") and shows the one chosen; Help's items and the help panels
are IBM's numbers (CLIPOS2.HLP).

### Pulse (MPCPUMON.EXE)

`userland/mpcpumon` ("CPU Monitor" in the Utilities folder). As IBM's
"OS/2 SMP Monitor" (studied in Ghidra): one copy at a time (named
shared memory `\SHAREMEM\MPCPUMON`); the menu bar Graph Mode (Bar,
Line), Status, Options (Background Color and Processor Graph Color
submenus of 16 colours, Horizontal and Vertical Labels, Freeze Screen,
Grid, Sample Rate) and Help, IBM's command ids (1000, 1010, 1030,
1062...) and Ctrl accelerators (B, L, S, R, V, F, G, A); the pop-up menu
on mouse button 2 (Processor Time, Processor Status, Freeze, Grid,
Sample Rate); a double-click hides the title bar, system menu, min/max
buttons and menu bar (`WinSetParent` to `HWND_OBJECT`, `WM_UPDATEFRAME`)
and shows them again; a colour dropped from the Color Palette
(`WM_PRESPARAMCHANGED`) goes to the processor whose line or bar is under
the pointer, else to the background; `HM_QUERY_KEYS_HELP` answers 6000.
The window shows "% Processor Utilization", the 0-100 scale on the left,
and along the bottom the processors with their colours ("1 -", "2 -")
over "Processor"; in line mode a line per processor over the last 100
samples (the newest at the right), in bar mode a bar per processor with
its percentage and one for the average of the processors online. Each
processor's default colour is the next of the colour list (CPU 1 brown,
CPU 2 blue, the average after them).

The load is read as IBM's reads it (`perf.rs`): DosConfigurePerf off
then on (0, 4 and 0x28, 0), DosAliasPerfCtrs 0x0b walks the registered
blocks' text blocks (handle at +4, flags 0x50, a name starting "CPU"),
0x11 maps each processor's counter block; the not-idle timer at 0x18
(negative while running: plus DosTmrQueryTime) grows by the busy time,
so a sample's load is its growth over the time passed. Samples come from
a PM timer at the sample rate (IBM's default, 150 ms; 50-30000 in the
Sample Rate dialog); Freeze keeps sampling but shows the history as it
was. Drawing goes through a memory bitmap (no flicker). Status lists
the processors (DosGetProcessorStatus); Enter on one changes its wanted
status and OK calls DosSetProcessorStatus, whose failure (rs2 keeps
every processor online) is reported for that processor. Help is
MPCPUMON.HLP with IBM's panel numbers (9000 general, 6000 keys, 1000-1070
for the menu items, 4110/4210 for the colours). IBM's keeps no
settings; rs2's keeps its window position and options in OS2.INI
(`MPCPUMON`: `WINDOWPOS`, `SETTINGS`). IBM's toolbar of icon buttons
(hidden in its usual window) and its unused "interrupts per sample" mode
are not there. `MPCPUMON /SELFTEST` checks the load arithmetic, the hit
testing of lines and bars, a counter block per processor
(QSV_NUMPROCESSORS) and that the busy time and load rise while the test
thread works.

### Containers (PMCONT.EXE)

`userland/pmcont`, `\OS2\PMCONT.EXE`: a window for the Linux containers of
LINUX.md. The object is "Containers" (`<RS2_CONTAINERS>`) in the Utilities
folder (desktop version 26). Three pages:

- Containers: name, image, state, ports, volumes, when it was made. New,
  Start, Stop, Stop and start, End at once, Terminal (a shell in it, in a
  window), Output (follows it), Details (settings and processes), Start again
  by itself (the restart policy), Remove.
- Images: size and which containers use them. Get an image, New container,
  Remove (not while a container uses it).
- Volumes: size and which containers use them. Remove (not while in use).

The status line shows the totals, or how far a command is: each is a run of
`CONTAINE.EXE` with its output in a pipe (`job.rs`), one at a time. When it
fails, its last line is the message, and the New Container form comes back as
it was filled in. A second start brings the first window to the front. The
list with sortable, sizable columns is `pmkit::list`, shared with the Task
Manager. Help: `PMCONT.HLP`. `PMCONT /SELFTEST` checks the reading of
command lines, forms and lists and the kernel's answers.

### Task Manager (TASKMGR.EXE)

`userland/taskmgr`, `\OS2\TASKMGR.EXE`: rs2's own, OS/2 has no such
program. The object is "Task Manager" (`<RS2_TASKMGR>`) in the Utilities
folder (desktop version 23). Three pages (Ctrl+1 to Ctrl+3, Tab):

- Applications: the programs' entries in the switch list
  (`WinQuerySwitchList`), with the program, process, load and memory.
- Processes: every process, those without a window too, with CPU %, CPU
  time, memory (private, in memory now), committed and shared memory,
  threads, handles, priority, type (PM, windowed, full screen, detached,
  Win32, 64-bit, 16-bit) and its window's title or its path. "(system)",
  process 0, is the kernel's threads and heap.
- Performance: a graph of each processor and one of memory (the last 120
  samples), with the totals.

A click on a column's title sorts, a drag of its edge sizes it. The
Selected menu, also the pop-up menu of a row, has Switch to, Close window
(`WM_CLOSE`), Go to process, End process (`Rs2KillProcess`, after a
question that warns of programs the system needs; its default is No), Set priority and
Details: command line, times, threads, open files and libraries
(`DosQuerySysState`). File > Run a program starts one as START does. View
has the update speed (paused, or up to twice a second). CPU % is of all
processors together, as in Windows: one busy thread on two processors is
50%.

A second start brings the first window to the front. The window's place,
page, sorting, column widths and speed are kept in OS2.INI (`TASKMGR`).
`TASKMGR /SELFTEST` checks the kernel's numbers (a busy and a sleeping
process, memory written to and given back, the processes' time against the
processors') and the list.

### Check Disk and Format (PMCHKDSK.EXE, PMFORMAT.EXE)

`userland/pmchkdsk` and `userland/pmformat`, the windows a drive's
"Check disk" and "Format disk" items start (`PMCHKDSK X:`, `PMFORMAT
X:`). Like IBM's, both are front ends for the command-line tools: they
run `CHKDSK.COM` or `FORMAT.COM` (found in `\OS2`, then along PATH;
`.EXE` also does) with `/P`, standard input and output on pipes
(`pmchkdsk/src/child.rs`, which pmformat includes: the handles 0 and 1
pointed at the pipes for the start, the tool's lines read on a thread
and posted to the dialog), and the tool reports as `MSG_<number>,<params>`
lines numbered as OSO001.MSG, which the window turns into its display,
questions (answered with a line `Y`, `N` or empty) and error boxes;
every other line is ignored. The texts shown are rs2's own.

- **Check Disk**: "Check Disk - X:" (IBM's dialog 100: "Write
  corrections to disk", Check, Cancel, Help) runs `CHKDSK.COM X: [/F]
  /P`. Results come from 1507 (file system), 1361-1365/1368/1819 (bytes:
  total, bad, hidden, directories, files, free, EAs) or 568-571/632/633
  (kilobytes); questions 1356, 1315, 1346 and 1820 are asked Yes/No;
  errors (26, 108, 544-552, 565, 566, 589, 1210, 1341) are shown at once,
  corrections (553-592...) together at the end. Then "Check Disk -
  Results - X:" (dialog 900): the file system, total and available
  bytes, and the "Current Disk Usage" pie (a `PieChart` window drawn with
  `GpiPartialArc` areas and a shadow; slices counter-clockwise from 0
  degrees for directories, user files, bad blocks, EAs and reserved
  space; the free space is the slice left out), the legend naming only
  the parts there are, each in its slice's colour (PP_FOREGROUNDCOLOR).
- **Format** chooses IBM's dialog by the drive (`DSK_GETDEVICEPARAMS`:
  attribute bit 0 fixed, device type 8 optical, 0/1/7 with the
  cylinders and sectors per track for diskettes), all titled "Format
  Disk X:": a hard disk (5001) the volume label and HPFS/JFS/FAT (the
  current one selected), a diskette (100) the label and a capacity spin
  button with the sizes the drive takes, an optical disk (903) "Long
  format", another removable disk (902) the label only. Format runs
  `FORMAT.COM X: /P /V:"label"` plus `/FS:HPFS|JFS|FAT`, or `/ONCE` and
  `/F:size` or `/L`, under "Disk X: - Format Progress" (dialog 900): a
  slider with 0/50/100 scale texts set from 538/1312 (percent) and
  635/1294 (complete), the total space from 568 (KB) or 1283, the space
  available from 537 (KB) or 1286, which also ends the formatting (OK
  enabled and default, Stop disabled); 1271 (proceed?) is answered `Y`,
  1288 (press Enter) with an empty line, 1309 (may take 20 minutes) asks
  OK/Cancel; errors (19, 123, 525-540, 1210, 1274-1319, 1509) are shown.
  Stop ends FORMAT. rs2 asks once more than IBM's program before a hard
  disk is formatted ("All the data on drive X: will be lost").
  `RS2FORMATTEST=script.cmd` in the environment runs the script under
  CMD.EXE in FORMAT's place (to test the window without a disk).

Help tables as IBM's (PMCHKDSK.HLP: 8061, 8068; PMFORMAT.HLP: 8063,
8069, 8072, 8677, 8678; IBM keeps these panels in WPHELP.HLP).
`PMCHKDSK /SELFTEST` and `PMFORMAT /SELFTEST` check the line parsing,
the results, the command lines and the drive kinds. Checked in QEMU:
CHKDSK of C: with and without /F to the Results window, the Format
dialog of a FAT test disk, its help, the progress window through
`RS2FORMATTEST` to its finished state, and FORMAT's failure being
reported. Not done: rs2's FORMAT has no `/P` yet (so the window reports
it failed), nor `/F:` (diskettes); the slider's "100" is clipped.

### Picture Viewer (PICVIEW.EXE)

`userland/picview`. As IBM's (studied in PICVIEW.EXE, its resource DLL
PICVIEW.DLL and PMPIC.DLL): it shows metafiles (.MET) and spool files of
the standard kind (.SPL, which are metafiles) fitted to the window with
their proportions kept: the part of the page the picture covers ("Fit
picture in window", the default) or the whole page ("Fit page in
window"), on the window colour or black. `doc.rs` reads the file with
`crates/gpi`'s metafile parser and cuts its orders at each NEWFRAME
escape (`ESC_DEVESCAPE` with DEVESC_NEWFRAME, as a PM_Q_STD DC records
it) into one metafile per page: a page after the first starts a segment
of its own and repeats the logical fonts, colour table and code page set
before it; a handle for those bytes is an empty metafile from a metafile
DC grown with `GpiSetMetaFileBits`. `view.rs` draws a page on the
window's normal PS: page units PU_ARBITRARY sized as the metafile's page,
a page viewport placing the page (or the picture's bounds, found once by
playing with boundary data on and the display off, then taken through
the metafile's default viewing transform) in the window, the default
viewing transform set by hand (GpiPlayMetaFile applies the metafile's
only with RES_RESET, which would undo the page), then the metafile
played with RES_NORESET. Printing scales through the default viewing
transform alone, on a PS in pels: a queued DC records the drawing as a
metafile, which keeps that transform but not a page set up in other
units.

- Menus, accelerators (Ctrl+O, S, F, B, N, Q; Shift+Delete, Ctrl+Insert,
  Shift+Insert, Shift+Print Screen), dialog ids and help panels are
  IBM's; the title is "Picture Viewer - NAME", with "page n of m" for
  several pages (Page Up and Page Down page too).
- File > Open is IBM's own window (id 400), not the standard file
  dialog: current path, file name, drive, directory and file lists,
  *.MET, *.PIF and *.SPL buttons, a typed pattern, directory or drive
  changes the listing; several files (up to 50) make a sequence shown
  interactively (Sequence > Next picture, Ctrl+N) or automatically
  after a delay of 1-999 seconds. Save as (id 599) saves the page shown
  as a metafile (".MET" added; replacing a file asks). Print asks for
  copies (id 302) and prints every page on the default printer through a
  PM_Q_STD queued DC; "There is no printer installed" without one. Edit
  Cut/Copy put a copy on the clipboard as CF_METAFILE, Paste shows the
  clipboard's ("Picture Viewer - Clipboard"). Page > Go to page (id 301).
  Options > Code page (id 550) keeps the PIF country choice.
- `PICVIEW file`; `PICVIEW /P file` prints and ends without a window
  ("Picture Printer"); `/S` neither uses nor saves the window position.
  OS2.INI `PicView`: WinPos (an SWP), BestFit (4 bytes: fit the picture;
  IBM deletes the key for "fit page", which its next start reads as fit
  the picture again: rs2 keeps a 1-byte value), BlkBackg (there: black).
- `PICVIEW /SELFTEST` checks the page splitting, the page metafiles and
  their bounds, the fitting, AAAAA.MET's bounds (when the image has it),
  refused files, saving and the clipboard, and leaves `C:\PVPAGES.SPL`
  (three pages); `PICVIEW /SELFTEST file` then goes on to show a file.

**Not done**: PIF files (IBM converts them to metafiles with PMPIC.DLL's
PicIchg, from GDDM's picture interchange format; there is no sample to
test with, so rs2 says they are not metafiles), the window's icon, the
drawing on a second thread (IBM's can be interrupted while a large
picture draws).

### Seek and Scan Files (PMSEEK.EXE)

`userland/pmseek`, `OS2\APPS\PMSEEK.EXE` (help PMSEEK.HLP). Studied in
IBM's PMSEEK.EXE (a 16-bit program) and its resource DLL PMSEEK.DLL.
As IBM's, the window is a dialog with a sizing border and a menu bar:
the file name to search for (`*.*` at first), the text to search for,
the editor (`E.EXE`), the drives ("All fixed disks", which checks the
hard disks: not A: or B:, CD-ROM (CDFS, UDF) or network drives, from
DosQueryFSAttach; and a check box per drive DosQueryCurrentDisk
reports), the status line, the list of files found and the Search,
Stop, Open and Help buttons; IBM's control ids, menu ids,
accelerators (F2 Save, F4 Clear list, F5 Search, F6 Stop, Ctrl+Insert
Copy; IBM's F5/F6 commands 205/206 have no menu item, rs2 reads them as
Search and Stop) and help panel numbers. When the window is sized the
list grows and the fields keep their place under the menu (handled on
WM_FORMATFRAME: rs2's frames get no WM_SIZE).

- **Searching** runs on a second thread (with its own message queue;
  it sends each file and the directory being searched to the window,
  so only the window's thread touches the list) and Stop or closing the
  window ends it. DosFindFirst/Next (FILEFINDBUF3, 64 entries a call)
  match the name, hidden and system files included; with "Search
  subdirectories" every directory below is walked. A pattern may name
  a directory (`\OS2\HELP\*.HLP`) or a drive (`D:\*.INI`, then only
  that drive). The text is looked for line by line (a match never
  spans lines; very long "lines" of binary files are looked at in 4 KB
  pieces), with or without "Ignore case". The status line shows
  "Searching C:\OS2\" as it goes and at the end IBM's "Search
  Complete... N file(s) found.  Search Time= S second(s)." (or "Search
  Aborted..."); a full list box (32000 lines) stops the search with
  IBM's "PM Listbox capacity exceeded."
- **The list**: a line per file, `MM-DD-YY  HH:MM  size  path` (the
  last write), and with "Display found text" the lines holding the
  text below it (`-------> line`, at most 50 per file). Each line's
  item handle leads to its file, so a found-text line opens its file.
- **Selected** (and the Open button, and a double click): Open starts
  the editor (looked for along PATH when it names no directory) with
  the file in a session of its own (DosStartSession); Process starts a
  program (.EXE, .COM) or gives any other file to `CMD.EXE /C` in an OS/2
  window; Command... asks for a command line (IBM's "File Command"
  dialog, filled in with the file's name) and runs it through
  `CMD.EXE /C`.
- **File** Save writes the list (CR LF lines) to the list file and Save
  as asks for its name first ("N list entries saved in NAME"); **Edit**
  Copy puts the selected line on the clipboard as text, Clear list
  empties it.
- **Settings**: OS2.INI application `PMSEEK`, IBM's keys: `Position`
  ("x y cx cy", written when the program ends), `Editor`, `Saveas` and
  `Options` ("subdirectories found-text ignore-case clear-on-search",
  each 0 or 1), the last three written by Options > Set defaults
  (Saveas also by Save as). Defaults: subdirectories, ignore case and
  clear on search on.

`PMSEEK /SELFTEST` checks the pattern splitting, the text matcher
(case, matches split across reads, long lines), the list line format
and searches of the boot drive (CONFIG.SYS holding LIBPATH, a text that
is not there, PMSEEK.HLP found through subdirectories, a pattern with a
directory), printing PASS/FAIL and `pmseek selftest done: N
failure(s)`.

Not done: IBM's drag and drop from the list (dragging a file to
another program), its "Upload File" and 3270 file transfer helpers
(SEND.EXE) and the search expressions its binary hints at (`&&`, `!!`).

### Icon Editor (ICONEDIT.EXE)

`userland/iconedit`. As IBM's (studied in its binary, its resources
and by running it on rs2): one window, "Icon Editor - FILE", with a
status area along the top (a mouse showing the colours of its two
buttons, the figure at its real size, form size, pen location, pen
size, hot spot or selection size, figure type, which form of how many,
the form's device, the current mode), the magnified edit area (grid,
X background for Screen pels, the hot spot's cross, the dotted
selection) and the palette on the right: Screen and Inverse for icons
and pointers, then the colours (16: dark ones left, their bright
partners right; 256: a 16 by 16 grid); button 1 picks button 1's
colour (framed red), button 2 button 2's (framed green), a double
click edits the colour. IBM's menus, command ids and accelerators
(File, Edit, Palette, Options with Pen size and Preferences, Device,
Tools, Help), its dialogs with their ids (New Figure 101, Customize
Device 201, Device List 301, Edit color 401, Edit Predefined Device
Forms 501, Save Options 600, Add Device 700) and help panel numbers;
the help is ICONEDIT.HLP. `ICONEDIT file` opens a file (a name that
does not exist starts a new figure of the kind its extension says).

- **Files** (`format.rs`, no PM): icons, pointers and bitmaps with
  OS/2 1.x headers (BITMAPFILEHEADER + 12-byte BITMAPINFOHEADER, RGB
  triples) and 2.0 headers (BITMAPINFOHEADER2, 16 to 64 bytes, RGB2),
  single images and bitmap arrays (`BA`, with each form's display
  size), black and white (`IC`/`PT`: XOR mask in the bottom half of a
  double-height 1 bpp bitmap, AND mask in the top half) and colour
  icons and pointers (`CI`/`CP`: the masks, then the colour bitmap),
  1, 4, 8 and 24 bits per pel, reading RLE8/RLE4 compressed 2.0 files.
  Every pel is kept as RGB, Screen or Inverse; writing maps colours to
  the form's palette (Screen and Inverse pels get its black entry, as
  IBM requires). Save as asks for the layout as IBM's Save Options
  does: 1.1 (one form), 1.2 (array, 1.x headers), 2.0 (array, 2.0
  headers) and packed 2.0 (4 and 8 bit pels RLE-compressed), the
  layout read marked `<..>`, and which forms to write. A bitmap of one
  form is a plain file (cbSize the file's size; icons, pointers and
  array entries carry the header's size, as IBM's files do). Reading
  and writing again IBM's icons, pointers and bitmaps from the CD gives
  the same forms (ARROW.PTR and the two-form POOL.BMP even the same
  bytes; icons differ only in the colour bits under transparent pels).
- **Forms and devices** (`devices.rs`): a figure holds forms for
  several devices; a new icon or pointer gets the "recommended"
  predefined devices (independent 32x32 and 16x16, colour and black and
  white; 1024x768 40x40 and 20x20), as IBM's files have them. Device >
  List views, adds (rendered from the current form: scaled, colours
  mapped), deletes and orders forms; Add Device offers the predefined
  devices and Customize; Edit Predefined changes the list (sizes,
  colours, inherited or predefined palette, recommended), kept in
  OS2.INI `ICONEDIT` `DEVICES`.
- **Tools** (`edit.rs`, no PM): the pen (1x1 to 9x9, any w x h with Set
  pen shape and the arrow keys), lines with Draw straight, flood fill
  (Color fill), Find color, the hot spot, Select / Select all, Cut,
  Copy (the editor's own clipboard format "IconEdit Color Bits Format",
  which keeps Screen and Inverse, and `CF_BITMAP` for other programs),
  Paste and Stretch paste (also from other programs' bitmaps), Clear,
  Fill, Flip horizontal and vertical, Circle (an ellipse in the
  selection), one level of Undo that toggles; the keyboard moves the pen
  location and paints (Space, Enter).
- **Palette**: Edit color (RGB or HSV scroll bars and fields, a sample;
  every pel of the old colour takes the new one), Swap colors
  (preserving the figure or not), Load default palette, Set default
  palette (OS2.INI `PALETTEn`), palette files (rs2's own small format,
  `*.PAL`: IBM's is undocumented).
- **Test** makes a PM pointer of the form (WinCreatePointerIndirect
  with the mask and colour bitmaps) shown over the edit area.
- **Settings**: the window position and the options (grid, X
  background, draw straight, pen, safe prompting, warnings, save state,
  status area) in OS2.INI `ICONEDIT`.

`ICONEDIT /SELFTEST` round-trips every layout and depth, checks the
tools and the device list's OS2.INI form, and prints PASS/FAIL lines
and `iconedit selftest done: N failure(s)` (also on the serial port);
format.rs and edit.rs also build on the host (`rustc` with a small
harness) to read the CD's files.

**Not done**: IBM's palette and profile file formats (its own
binary layouts; rs2 keeps the profile in OS2.INI and its own `.PAL`),
Huffman and RLE24 compressed bitmaps, the `.TYPE` extended attribute
IBM's editor writes on saving, more than one level of undo.

### Locale (GLOCALE.EXE)

`userland/glocale`, on rs2's LIBUNI and UCONV
([Locales](#locales-libuni-and-uconv)). As IBM's (studied in GLOCALE.EXE
and GLOCMRI.DLL): the **Country Palette** window (300 by 260 pels where
the shell puts programs) shows the user locales (`UniQueryLocaleList`)
as globe icons in an icon-view container with an empty title line; on
the first start the process's locale (the first name of
`UniQueryLocaleObject(LC_ALL)` of the empty spec) is made a user locale
and written (`UniMakeUserLocale`, `UniCompleteUserLocale`: USER.LOC).
The menu bar (Locale: Open as > New locale / Locale, Exit Country
Palette; Action: Create java locale, Delete..., Mark as default...; Help)
and a locale's pop-up menu (Open as, Properties, Help, Create another,
Create java locale, Delete..., Mark as default...) have IBM's ids.
- **The notebook** (one window, made hidden at start and reused, titled
  "Locale Configuration - name") is a tabbed notebook with IBM's eight
  pages and dialog ids: Country/Region (the name, the base locale with
  the language and country names from `UniQueryLanguageName` /
  `UniQueryCountryName`, measurement, list separator), Collate
  (sCollate's collations), Numeric (decimal and grouping symbols, signs,
  digits, the negative format as samples such as `-1,000.11`), Monetary
  (symbol, its placement and the sixteen negative formats as samples
  such as `($1,000.11)`, digits, separators, leading zero), Date (the
  four orders, separator, format string, today's date through
  `UniStrftime`), Time (12/24 hours, AM/PM strings, separator, format
  string, the time now, updated every second), Language (sLanguageID)
  and Advanced (every item by its LOCI name, its value editable). Each
  change is a `UniSetUserLocaleItem` at once and the page is filled
  again from the locale (the date order and the clock rebuild sShortDate
  and sTimeFormat with the separator, as IBM's; a time format strftime
  cannot use is not taken); choosing another base locale makes the
  locale again on it (`UniMakeUserLocale` with the base marked 0xFF00).
  The notebook's buttons (`BKM_SETNOTEBOOKBUTTONS`, where IBM's pages
  carry BS_NOTEBOOKBUTTON buttons, which rs2's notebook does not move
  into its button area): Undo puts back the items the locale had when
  the notebook opened, Default makes it again on its base, Help shows
  the top page's panel (`BKN_HELP`). Closing writes USER.LOC.
- **Create another** asks for a name (IBM's "Locale Name" dialog, 112)
  and makes a user locale on the selected one's base (sName); a system
  locale's name makes an override of that locale (ULS_BADOBJECT, then
  the name as its own base), as IBM's; errors use IBM's texts in a
  "Country Palette Error" box. The new locale's notebook opens.
- **Delete** deletes the user locale (no question, as IBM's); deleting
  the last one says "Restoring system default locale" and makes the
  system's locale a user locale again.
- **Mark as default** writes the locale's national settings to OS2.INI
  `PM_National` and `PM_Default_National` (iCountry, iMeasurement,
  iDate, iCurrency, iDigits, iTime, iLzero, s1159, s2359, sCurrency,
  sThousand, sDecimal, sDate, sTime, sList), `\LANGUAGE\LOCALE\DEFAULT.LOC`
  and, with WIN-OS/2 installed (`PM_INSTALL WINOS2_LOCATION`), WIN.INI's
  [intl]. IBM's also tells the UNICODE$ driver the default code page and
  country; rs2 has no such driver.
- **Create java locale** says the Java locale was not created (rs2 has
  no Java runtime).
- Help: GLOCALE.HLP (rs2's text), with IBM's panel numbers for the
  windows and pages (5010 the palette, 5020 the name dialog, 5030-5100
  the pages) and rs2's 5011-5019 for the menu items.

`GLOCALE /SELFTEST` checks the samples and format strings, makes a user
locale on de_DE and changes it as the pages do (date order, clock,
currency, measurement), checks the items, the date and time samples and
USER.LOC, Default, the system-name rule and Mark as default (OS2.INI,
DEFAULT.LOC), then deletes it: `cargo xtask run --init "OS2\GLOCALE.EXE
/SELFTEST"` prints `glocale selftest done: 0 failure(s)`.

### Klondike Solitaire (KLONDIKE.EXE)

`userland/klondike`, `OS2\APPS\KLONDIKE.EXE` with `OS2\HELP\KLONDIKE.HLP`.
As IBM's (its menus, dialogs, strings and help table read from the
binary, its logic in Ghidra):

- **Menus and keys**: Game (New deal, Auto play), Moves (Take back,
  Replay, Cheat, Auto finish), Options (Timer, Score On/Off/Reset,
  Color scheme Spring/Summer/Autumn/Winter, Settings..., Save
  settings), Help; IBM's command ids (1151.., 1201.., 1302.., 3990,
  1500) and accelerators (Ctrl+N, P, T, R, C, F; Alt+Backspace).
- **Rules**: the four variations of IBM's Options page (Draw 3 Flip
  none, Draw 3 Flip 3, Draw 3 Flip many, Draw 1 Flip many: cards turned
  from the talon and how often the waste pile may be turned over), kings
  to empty piles, auto-flip of uncovered cards (or a click).
- **Scoring** as IBM's: a bank that starts at 500, 52 per deal, 5 per
  card on a foundation (5 back when one comes off), 25 per turn of the
  waste pile; Score > Reset sets 500.
- **Moves**: a history (IBM keeps 1000) for Take back and Replay; Cheat
  toggles a mode in which any face-up run may go anywhere, counted and
  mentioned when the game is won; Auto finish sends every card it can to
  the foundations (step by step with Animate cards, else at once); Auto
  play plays the game from where it is, on a timer at the animation
  speed, until it is stuck or has won.
- **Settings** in `KLONDIKE.INI` (beside the program), application
  `PATIENCE`, IBM's keys and values as decimal text (ColorSet 1302..,
  Score, Timer, DragCards, Variation 1351.., CardBack 1451.., AutoFlip,
  Animation, Speed, OpeningVideo) plus the window's place; Save settings
  writes them, and closing with unsaved changes asks (Yes/No/Cancel).
  The Settings notebook has IBM's Options page (with the same ids;
  Opening video is shown disabled) and a Card backs page (nine designs);
  changes apply at once, each page has Undo, Default and Help.
- **Input**: dragging with button 1 (Drag cards on) or click-then-click,
  a double click sends a card home, the keyboard plays (cursor keys pick
  a pile, Space/Enter pick up and put down, Esc).
- **The pictures** are rs2's own (`cards.rs`): faces with corner
  indexes in Helvetica Bold, pips drawn as GPI areas and arcs, aces with
  one large pip, court cards as a tinted frame with an emblem (crown,
  coronet, plumed cap) and the letter in Times New Roman Bold; nine
  patterned backs. They are drawn once per card size into an atlas (the
  cards follow the window's size) and the board is painted off screen
  and copied.

`KLONDIKE /SELFTEST` checks dealing, the rules, each variation's
drawing and turning, the score, Take back and Replay, auto-flip, Auto
finish and Auto play on ten seeded deals, and drawing the cards at two
sizes (56 checks); `KLONDIKE /DEAL n` deals from a fixed seed for
scripted tests. Not done: IBM's opening video and sounds, the Sounds,
Colors, Background bitmap and Card faces pages (other card decks),
animated card movement (moves are shown step by step, not sliding).

### Mahjongg (MAHJONGG.EXE)

`userland/mahjongg`, in `OS2\APPS` with rs2's layouts beside it
(`userland/mahjongg/layouts`: PYRAMID, FORTRESS and TWINPEAK.MAH, made by
`gen.py`, and DEFAULT.MAH, which stands for the built-in layout as
IBM's dummy file does). As IBM's (studied in its binary, resources and
game files, and run on rs2 beside it):

- **Play**: 144 tiles (34 faces four times, four flowers and four
  seasons that pair with each other); a tile is free when nothing lies
  on it, even partly, and its left or right side is open. Clicking
  selects (yellow) and takes matching pairs; the status box at the
  layout's `x_stat`/`y_stat` shows the matches (pairs takeable now) and
  the time, which starts with the first pair. No pairs left asks New,
  Retry, Exit or Cancel; a cleared board says how long it took and how
  often the player cheated.
- **Menus and keys** are IBM's ids and accelerators: Game (New deal:
  Random Ctrl+N, Same, Select... a game number 1-30000; Default; Open...,
  Save, Save as...; Auto play Ctrl+P), Moves (Take back Ctrl+T and
  Alt+Backspace, Replay Ctrl+R, Show replay Ctrl+Y, Cheat Ctrl+C: the
  next pair may be blocked, Show Ctrl+S: a pair, or one tile of it, for
  a moment), View (Play, Edit), Options (Timer, Matches, Settings...,
  Save settings), Help (Contents, General, Keys, Using help, Game
  information, Product information); mouse button 2 gives IBM's pop-up
  menu (with Show same).
- **Deals** come from the game number (the same number, the same deal);
  with "Deal only solvable games" the tiles are taken off the full
  layout two free ones at a time and given matching faces, so the deal
  plays out in that order (Auto play follows it).
- **Game files** are IBM's `.MAH` format (`:GAME` name, help, tileset,
  author, about; `:BOARD` dx, dy, x_stat, y_stat, color; `:LEVEL n.`
  with positions in whole and half tiles, y upwards), read (IBM's eight
  layouts load) and written; a new file can get a shadow in
  `<MAH_FOLDER>` (WinCreateObject of a WPShadow, as IBM's). `MAHJONGG
  file.MAH` opens one. The built-in layout is the traditional turtle.
- **Edit mode** shows the layout without faces and IBM's Edit Mode
  window (board size, level, Reset, OK, Cancel); clicks add and remove
  tiles of the level, snapped to half tiles; OK needs 144 tiles without
  overlaps.
- **Settings** are kept as IBM keeps them, in `MAHJONGG.INI` (the
  current directory, application `MAHJONGG`, values as text: ErrorBeep,
  Solvable, HintMode, 3DView, Speed, BackClr `RGB(r,g,b)`, UseBackClr,
  Timer, Status, and rs2's AutoHints); the first start asks for the hint
  level (IBM's Select Initial Level). rs2's Settings dialog has IBM's
  options as one page: beeps, solvable games, matching tiles shown,
  hints, the side the tiles are seen from, auto play speed and the
  background colour.
- **Tiles** are rs2's own design, drawn with GPI into a back buffer
  (`tiles.rs`: circles, bamboo, characters with a red seal, winds with
  a letter and arrow, flame, pine and frame dragons, flowers, seasons);
  each level is a seventh of a tile up and to the side.
- `MAHJONGG /SELFTEST` checks the set, the free-tile rules, the layouts
  (built-in, rs2's files, IBM's when in `C:\IBM\APPS`), writing and
  reading game files (also on disk), deals by number and that solvable
  deals play out on every layout, and taking back.

Not done: IBM's tile set DLLs (TILEDEF.DLL), background bitmaps, sounds
(rs2 ships no WAV files) and the opening movie, tile animation, the hand
pointer, a per-layout help file shown by Game information (rs2 shows and
edits the layout's title, author and comment there), the settings
notebook's pages (rs2 has one dialog).

### OS/2 Chess (OS2CHESS.EXE)

`userland/os2chess`, in `OS2\APPS`. As IBM's OS/2 Chess (its resources
and binary studied): it starts with Set Players (Human or Computer for
each side, names; Network is greyed), then shows the board in a 3-D
view; IBM's menus and command ids (Game: New, Load, Save, Delete,
Print; Moves: Take back, Move status, Game record, Valid moves,
Captured pieces; View: Rotate 3-D board, Flip board, Label board;
Options: Timer, Keyboard input, Set players, Set position, Settings,
Save settings; Network; Help: Contents, Index, General, Keys, Using,
Product information), its Ctrl accelerators, the board's pop-up menu
(button 2: Game, Moves, Label board, Show possible moves), its dialog
ids and help panel numbers (OS2CHESS.HLP), and its messages ("Check!",
"Checkmate!!!  White wins!", the three draw rules, "Invalid move:"
with the reason: wrong piece colour, own piece, jumping over a piece,
king in check or put in check, castling rules).

- **Rules and computer** (`engine.rs`, rs2's own): a mailbox board
  with Zobrist hashes, pseudo-legal moves filtered by a king-safety
  check (castling through check, en passant, the four promotions),
  checkmate, stalemate, 50 moves, threefold repetition and too little
  material; long algebraic notation (`Ng1-f3`, `e4xd5`, `O-O`,
  `e7-e8=Q`, `+`, `#`). The computer searches on its own thread
  (alpha-beta with quiescence, a transposition table, killer moves,
  iterative deepening under a time limit, answer posted to the window;
  New, Take back and Load drop a search in progress). The five levels
  of Set Computer Playing Level are 1 to 8 plies and 0.4 to 12 seconds
  (Beginner sometimes plays a random move); "Use book openings" follows
  a few standard openings of its own.
- **The board** (`draw.rs`): a perspective view whose projection turns
  with View > Rotate 3-D board (a scroll bar; Default), flipped, with
  labels; Settings switches to a flat 2-D board. Pieces are rs2's own
  outlines drawn with GPI areas (no bitmaps) in one of four colour
  schemes; in 3-D the board is painted far to near and a click on a
  piece's shape picks it up (it covers the squares behind it). Drawn
  off screen (a memory PS) and copied.
- **Dialogs**: Set Players and Set Computer Playing Level, Load Game /
  Delete Game (the saved games with players and date), Pawn
  Promotion, Player to Move (after Set position, which puts pieces
  with a pop-up menu per square and checks the kings), Valid Moves
  (Move plays the one chosen), Captured Pieces, Rotate Board, and the
  modeless Game Record (White and Black columns, kept up to date),
  Move Status (the computer's thinking time, then positions searched
  and depth), Time Elapsed (each side's clock) and Keyboard (From/To
  squares). Settings is one dialog (warnings, show possible moves,
  2-D/3-D, colours) where IBM's has a notebook with sound and
  background bitmap pages.
- **Files**: Game > Save writes the game into its file or a new
  `GAMEnnnn.PMC` in the current directory (the program object starts
  it in `\OS2\APPS`), in rs2's own text format (`RS2 OS/2 Chess game
  1`, the players, date, start position as FEN, the moves as
  coordinates); IBM's binary `.PMC` files are not read. Print draws
  the board and the record on the default printer (a PM_Q_STD queued
  DC; not tried on a printer yet). Settings (players, levels, book, view, angle, labels, colours,
  warnings, window position) are in OS2.INI under `OS2CHESS`, written
  by Save settings.
- **Not there**: network play (rs2 has no partner protocol for it),
  sounds, the opening movie, animation of moving pieces, a background
  bitmap, IBM's piece set DLLs.

`OS2CHESS /SELFTEST` checks the engine: perft node counts from the
start position (depths 3 and 4) and three standard test positions,
make/unmake leaving the position as it was, mate in one and a back-rank
mate found by the search, checkmate, stalemate, insufficient material,
threefold repetition, en passant, castling and promotion moves, a book
move (`[os2chess] os2chess selftest done: 0 failure(s)` in QEMU; the
start position's depth 4, 197281 nodes, takes about 0.13 s).

## Installing OS/2's applications (APPINST.EXE)

`C:\OS2\APPINST.EXE` (userland/appinst; "Install OS/2 Applications" in
the desktop's Programs folder) installs the OS/2 applications rs2 runs
(see [COMPATIBILITY.md](COMPATIBILITY.md)) from the OS/2 Warp 4.52 client
CD. rs2 ships none of IBM's files; this puts the user's own copies where
OS/2 itself keeps them.

- **The catalogue** is `userland/appinst/apps.txt`, built into the
  program: categories (Productivity, REXX, Command line tools,
  Information...) with their applications, each with its files (the target
  path and the CD's packed file that holds it), the program objects to
  make and what else it needs (PM REXX needs REXX; the command line
  tools need OS/2's message files). An application is shown as installed
  when all its files are on the boot drive. The applets and games rs2
  has its own versions of ([rs2's PM applets](#rs2s-pm-applets):
  Klondike, Chess, Mahjongg, the Icon Editor, Pulse, Locale, the
  Clipboard Viewer) are no longer in it.
- **The window**: the source (the first drive with `\OS2IMAGE`, or
  `APPINST X:`), Refresh, a tree of the categories with check boxes
  (checking a category checks all its applications, a partly checked one
  shows a filled box; each application can be checked by itself; mouse:
  the arrow opens and closes a category, the box or a double click
  checks; keys: arrows, PgUp/PgDn, Home/End, Space, +/-), a description
  of the item with the cursor, a status line, a progress bar, Install
  and Close.
- **Installing** runs on a second thread: each file is unpacked from its
  packed file on the CD with `crates/os2-pack` (files stored as they are,
  like TEDIT.EXE, are copied), written with its date, time, attributes
  and extended attributes (`DosSetPathInfo` levels 1 and 2), the
  directories made as needed, each packed file read once. Then the
  program objects are made, a folder per category ("Utilities",
  "REXX", "Information"; objects already there are
  updated). With the Workplace Shell running they are Workplace Shell
  objects (WinCreateObject, which goes to the shell's process): the
  folders in the Programs folder, the books in the Assistance Center's
  folders (Reference and Commands, Tasks, Troubleshooting), with IBM's
  INI.RC object IDs and places where it has them (`<WP_TOOLS>`,
  `<WP_INFO>`; `<WP_EPM>`,
  `<WP_CMDREF>`...; apps.txt's last fields). With RS2SHELL
  they are program groups, and the program broadcasts the registered
  message `RS2_ProgramListChanged` to the top-level frames, on which
  RS2SHELL refills its desktop and program group folders. When an application
  lives in `\OS2\APPS` and CONFIG.SYS's `SET PATH` or `LIBPATH` lacks
  `C:\OS2\APPS`, it is added and the message says to restart; rs2's own CONFIG.SYS has it.
  A boot drive that cannot be written (rs2 running from the CD) is
  reported before anything is done.

The live image's FAT partition is only as large as its files, so
applications are installed on an installed system (or a larger USB
stick); a full disk shows as files that "cannot be written".

## Installing the Warp 4 BonusPak (BONUSPAK.EXE)

`C:\OS2\BONUSPAK.EXE` (userland/bonuspak; "Install BonusPak" in the
Programs folder) installs the parts of the OS/2 Warp 4 BonusPak from the
Warp 4 CD (`OS2WARP4-EN.iso`). On Warp 4 the Feature Installer does it;
rs2 has none, so BONUSPAK reads the Feature Installer's own packages and
does what they say. `BONUSPAK X:` (or a directory holding a copy of the
CD's `OS2IMAGE\FI`) gives the source; without it the first drive with
`\OS2IMAGE\FI\FEATURE_\OS2BONUS\INSTDATA.INI` is used.

- **The window**: the source and Refresh, the parts in groups with check
  boxes (APPINST's tree: Productivity, Communications, Printing,
  Multimedia, Service), a description of the part with the cursor (rs2's
  wording and what is known of it on rs2, its size, file count and
  directory, what it brings), the status line (parts and size chosen,
  free space on the boot drive), a progress bar, Install and Close. A part
  is shown as installed when its files are all there; one without files of
  its own (JetAdmin's client, MarkVision) when its objects are
  (`WinQueryObject`).
- **The packages** (`userland/bonuspak/src/fi.rs`): each
  `FEATURE_\OS2BONUS\BPxxx\INSTDATA.INI` is one block (`BPIBMWORKS=(` ...
  `)`) of fields and nested blocks; `{Name}` in a value is a Variable (the
  package's, the BonusPak root's, and BootDrive/TargetDrive, the boot
  drive), `^;` and `^^` are `;` and `^`. A File names its place on the CD
  (`OS2IMAGE\FI\` + MediaPath + MediaFileName), its target, size, date and
  attributes; the ones with an EAMediaIndex have their EAs in the media
  directory's `0000000n.EAS` (a 16-bit FEALIST, made a FEA2LIST), numbered
  in order through all the packages sharing the directory, in the
  BonusPak's feature order (`catalog::LOAD_ORDER`: JetAdmin's common files
  take HPJET's 0-2, its server 3-6). Checked on the host against every
  package: all 435 files are on the CD, all 98 EA files map.
- **Installing** (a second thread): the files (with dates, attributes and
  EAs), the UserExits programs before CallTime 9, the text file edits
  (AsciiFile, `edit.rs`: an entry added to a list line such as `LIBPATH=`
  or `SET HELP=` unless one containing the search text is there; a line
  found by a pattern replaced, removed or added at the end or after
  AddAfterLine; lines found by EditLine's pattern rewritten, `^` standing
  for the old line), OS2.INI/OS2SYS.INI (Os2PrfIni), the classes
  (ClassRegistration: `WinRegisterObjectClass`), the objects
  (ObjectCreation: `WinCreateObject` where the package says, else Programs
  or the desktop; under RS2SHELL WPProgram objects become programs in a
  "BonusPak" group), then the CallTime 9 programs (IBM Works' FPWINI).
  Dependencies (Condition 3) check the parts a part needs. CONFIG.SYS lines
  that load drivers or start programs (Remote Support's DEVICE= and CALL=)
  are shown before anything is written, to confirm. The field meanings were
  worked out from the BonusPak's own packages (IBM's Feature Installer
  engine is not on the CD in a form rs2's tools read).

Checked in QEMU (dist system disk, Warp 4 CD on D:): IBM Works and
HyperACCESS Lite installed; after a restart the IBM Works folder in
Programs has all its objects and templates with FPWWPS.DLL's icons and the
Appointments object starts the PIM; HyperACCESS Lite's object is in
Utilities and HALITE.EXE starts (see [COMPATIBILITY.md](COMPATIBILITY.md#hyperaccess-lite-the-warp-4-bonuspak)). Ask PSP, FaxWorks (its FxFile class, the FxPrint printer, its
INI entries), MarkVision (bringing the Lexmark common files) and Remote
Support installed without errors; `ASSOC.OS2` and CONFIG.SYS came out as
IBM's installer writes them, and rs2 still starts with Remote Support's
lines in CONFIG.SYS (it notes the DEVICE= lines and goes on).

Not working or not looked at: the other parts' programs (besides IBM
Works and HyperACCESS Lite) have not been run; JetAdmin and VideoIn were not installed in QEMU; nothing is
uninstalled (IBM's Feature Installer could remove a part); the target is
always the boot drive.

## The help manager (HELPMGR.DLL) and VIEW.EXE

HELPMGR.DLL (userland/helpmgr) is rs2's help manager, VIEW.EXE
(userland/view) its book viewer. Both follow IBM's, studied in
HELPMGR.DLL, VIEW.EXE and PMMERGE.DLL with Ghidra (`helpmgr.sym`,
`view.sym` and `pmmerge.sym` from the debug symbols name every function;
`tools/ghidra/lxload.sh` and `lxdecomp.sh`). The help files are read by
`crates/ipf` (format, text and layout rules from IBM's `IOLoad*`,
`FormatCell` and bitmap code; tested on every INF/HLP file on the media;
described in [formats/ipf-structures.md](formats/ipf-structures.md),
[formats/ipf-text.md](formats/ipf-text.md) and
[formats/ipf-bitmaps.md](formats/ipf-bitmaps.md)).

**Requests from F1 to a panel**, as in IBM's PMWIN and HELPMGR:

- The system accelerator table has F1 as WM_HELP (as PMMRGRES.DLL's
  table 1 does). WM_HELP from controls, menus (MIS_HELP) and
  accelerators goes to the owner; WinDefWindowProc sends it on to the
  parent, so it ends at a frame.
- A frame given WM_HELP (IBM's `FrameProcessHelp`) calls the help hooks
  (HK_HELP) with the focus window's rectangle: HLPM_WINDOW (topic: its
  owner's id) for controls of dialogs, else HLPM_FRAME (topic: the
  frame's id), the subtopic being the focus window's id (a combination
  box's entry field stands for the box). F1 in an open menu ends menu
  mode and calls the hooks with HLPM_MENU, the pull-down's id and the
  item's. The hooks of the thread's queue are called newest first until
  one returns TRUE; the chain is read again after each, since OS/2's E
  installs its own hook that creates the help instance on the first F1,
  releases itself and leaves the request to the help manager's.
- The help system commands go to the help instance of the frame (or of a
  frame above it or, at the desktop, owning it): SC_HELPEXTENDED as
  HM_EXT_HELP, SC_HELPINDEX as HM_HELP_INDEX, SC_HELPKEYS as HM_KEYS_HELP,
  SC_SWITCHPANELIDS as HM_SET_SHOW_PANEL_ID; the client gets the command
  when there is no help instance. Frames keep their help instance
  (WM_SETHELPINFO, WM_QUERYHELPINFO) and say they are frames
  (WM_QUERYFRAMEINFO).
- WinCreateHelpInstance opens the help libraries of HELPINIT's
  pszHelpLibraryName (blank-separated; along HELP, then BOOKSHELF) and
  the external databases they name, and returns an object window (class
  `HMHelpInstance`). The first instance of a process sets the help hook
  on its queue (IBM's `HOOKProc`).
- The hook (IBM's `HelpProcessor`) takes requests for the active window
  of its own process: it finds the help instance up the frames
  (HAPIFindWndWithHelp), the help table entry of the active window's id
  (HELPTABLE in memory, or RT_HELPTABLE/RT_HELPSUBTABLE resources) and
  the subtable entry of the subtopic (`HOOKSearchHelpTable`; FID_CLIENT
  means the extended help panel). An unknown subtopic is sent to the
  application as HM_HELPSUBITEM_NOT_FOUND, and the extended help panel
  shows unless it returns TRUE; HM_EXT_HELP_UNDEFINED and HM_ERROR as
  IBM's.
- HM_DISPLAY_HELP (resource id or panel name, local then global names),
  HM_EXT_HELP, HM_HELP_INDEX, HM_HELP_CONTENTS, HM_KEYS_HELP
  (HM_QUERY_KEYS_HELP to the application), HM_SET_ACTIVE_WINDOW,
  HM_LOAD_HELP_TABLE, HM_CREATE_HELP_TABLE, HM_SET_HELP_WINDOW_TITLE,
  HM_SET_SHOW_PANEL_ID, HM_REPLACE_HELP_FOR_HELP, HM_SET_HELP_LIBRARY_NAME
  and HM_DISMISS_WINDOW; HM_NOTIFY (OPEN_PAGE, OPEN_TOC, OPEN_INDEX) to
  the active window. HM_DISPLAY_HELP 0 ("Using help") shows the
  replacement panel (HM_REPLACE_HELP_FOR_HELP), else the first panel of
  rs2's own help for help, OS2\HELP\HMHELP.HLP (userland/helpmgr/
  HMHELP.IPF; IBM's HMHELP.HLP is not shipped), as does F1 in a help
  window. The help window is activated again once the request's message
  is done, so a request from an application's menu leaves it active.

**The help window** is a frame on the right of the screen titled with the
help window title and the panel's: IBM's menu bar, the panel (laid out
by `crates/ipf` for the window's width and laid out again when it
changes), the scroll bars of its window style (below; both by default,
the horizontal one scrolling what is wider than the window, as Left and
Right do), and Previous, Search..., Index and Contents push buttons.
Panels draw in the fonts of the file's font table (below), styles as
logical fonts' fsSelection (real italic, bold, underscore), colours of
`:hp4.`/`:color.` and links in SYSCLR_HELPHILITE;
bitmaps are decompressed by `crates/ipf` and drawn with GpiDrawBits
(stretched for `fit`); metafile artwork (an `mF` record: the .MET file in blocks, as IBM's LoadBitmap reads it) goes into a metafile handle (GpiSetMetaFileBits) and is played into a bitmap of the size its record gives, by default half the screen each way, as dynamic data's metafiles are (below). Up/Down/PgUp/PgDn/Home/End scroll; Tab and
Shift+Tab move a box from link to link, Enter or a click follows it, Esc
(or Backspace, or Previous) goes back; Esc with nothing to go back to
closes the window. Links lead to panels of the file
or, by resource id, any library; footnotes and panels without a
contents entry open in a footnote window over the help window (Esc
closes it); inform links send HM_INFORM to the application; launch links
start the program (found along PATH); links into external databases
open the panel there. Contents (the visible TOC entries, indented by
level), Index (level-2 entries indented as IBM's) and Search (the panels
having every word typed, from the file's search table) are lists in the
same window; Enter or a double click opens the panel. `:hide.` text shows
when IPF_KEYS has its key.

**The menu bar** is IBM's (HPMGRMRI.DLL's menu 101 for help windows, 102
for books, with their keys; `userland/helpmgr/src/services.rs`):
Services has Search, Print (this section, all sections or the
contents on the default printer, `print.rs`; disabled without a
printer), Bookmark (books),
New window (the panel in a window of its own), Copy (the panel's text
to the clipboard, words placed by columns as IBM's LoadMarkedText),
Copy to file and Append to file (`text.tmp` in the current directory,
IBM's WriteToFile) and Exit (books, F3); Options expands and collapses
the contents (entries with entries under them show `+` or `-`), and
has Contents, Index (books), Viewed pages (the last 50 panels, the last
first, as IBM's AddToHistory), Libraries and Previous; Help has Help
index, General help (HM_EXT_HELP), Using help, Keys help (HM_KEYS_HELP)
and, for books, Product information. **Libraries** lists the
directories of HELP (help) or BOOKSHELF (books) as IBM's
BuildLibraryListItem; the ones marked (multiple selection) are searched
too: Search opens their `.HLP` (books: `.INF`) files and lists the
panels there with the rest. **Bookmarks** (books, Ctrl+B) are IBM's
Bookmark dialog (dialog 20001: Place with a name, the panel's title to
start with; View, Remove, Remove all with a confirmation); they are
kept beside the book in `NAME.cp` (in the first directory of BOOKMARK
when it is set), in IBM's format (IOSaveCPBookMark: a 14-byte header with
the list's offset and count, then each mark's TOC index, the length and
the name), read when the book is opened and the file deleted when the
last mark goes.

**Fonts.** A `:font.` selects an entry of the file's font table (face,
point height and width); dynamic data adds its own (`DdfSetFont`,
numbers 16 and up, "default" being entry 0). IBM's help manager matches
each to the nearest *image* font of the face at the display's resolution
(FontFindFontMetrics: closest lMaxBaselineExt and average width). rs2
takes the nearest of the point sizes IBM's image fonts come in (Helv and
Tms Rmn 8-24, Courier 8-12), at least the system font's 16 pixels, drawn
with rs2's scaled faces (Helvetica, Times New Roman, Courier:
GpiCreateLogFont outline and GpiSetCharBox); System faces and entry 0
are the system font. `:hp1.`-`:hp7.` are the font's logical fonts with
fsSelection italic, bold and underscore, which GPI simulates (slanted,
one pel wider, underlined; GpiSetCharShear slants outline fonts too).

**Dynamic data (DDF).** The Ddf* functions (HELPMGR 74-88) build a
buffer of cell text as IBM's (`bhddf.c`): words written out as escape
0x66 with no autospacing (0xFE one space), links by panel name (0x65) or
number (0x1D), inform links, styles, colours (DdfSetColor's mapping of
PM colours), fonts (0x67), lists (DdfBeginList/DdfListItem with margin
escapes 0x02/0x11/0x12/0x22), text as it is with an alignment
(DdfSetFormat/DdfSetTextAlign: escapes 0x1A/0x1B), the application's
bitmaps (0x68, placed as `:artwork.`) and metafiles (0x69: placed as a
bitmap of the rectangle, `runin`, or with an empty rectangle one
filling the window, `fit`). A metafile is played as IBM's
MtaPlayMetaFile does when DdfFormatCell meets it: once without a device
with boundary data collected (GpiSetDrawControl DCTL_BOUNDARY), then
into a memory bitmap of the rectangle's size with a default viewing
transform that puts the centre of that boundary (5 pels around it
added) at the bitmap's centre, scaled alike in x and y to fit
(MtaSetTransform), erased first, its fonts loaded and its colour table
taken (LC_LOADDISC, CTAB_REPLACE); the bitmap is kept until the page is
laid out again and scrolls and clips like any bitmap. A handle is valid
until the help manager has read it. When a panel with `:ddf res=N.` is laid
out, the help manager sends HM_QUERY_DDF_DATA (mp1 the panel window, mp2
N) to the HM_SET_OBJCOM_WINDOW window, else the application's (IBM's
MscAppInterface: HM_SET_ACTIVE_WINDOW's, else the associated frame),
lays out the text where the escape is and frees the handle; it keeps
the text for the panel until HM_INVALIDATE_DDF_DATA (mp1 a count, 0
all, mp2 the ids) asks for it again. A reply that is not a DDF posts
HM_ERROR 0x2014. Frames send messages they do not process
(from 0x213 up) to their client as IBM's frame procedure
does, so applications get HM_ messages in their client.

**Windows of their own (viewports).** A link's data (`vpx=`, `vpy=`,
`vpcx=`, `vpcy=`, `group=`, `viewport`, `auto`, `dependent`) or the
target heading's (`x=`, `y=`, `width=`, `height=`, `group=`) opens the
panel in a viewport: a frame inside the help window, placed in the
area above the buttons as IBM's PnlConvertUnit/PnlConvertCord compute
it (characters, percent, pixels, points, or left/right/top/bottom/
center; 0xFFFF keeps the window's value), following the help window's
size. A panel with a size, a link asking for a viewport, or a group
whose viewport is open goes to a viewport; a group's panels replace
each other in one viewport. `auto` links open their panel when the
panel holding them is shown (inform links tell the application, launch
links start the program); viewports close when the panel they were
opened from changes (all of them for the help window's own panel, the
dependent ones for a viewport's) or with Esc. The help window's own
panel is placed where its heading puts it. `:acviewport.` loads the
DLL, calls the procedure with an ACVP (hab, hmq, object id, the panel
window as parent and owner) and the object info, and places the frame
it returns by the tag's window data (IBM's MscStartObject); HM_ messages
sent to a panel window go to the help instance, and HM_QUERY answers
HMQW_COVERPAGE, HMQW_VIEWPORT, HMQW_OBJCOM_WINDOW, HMQW_INSTANCE,
HMQW_ACTIVEVIEWPORT and HMQW_GROUP_VIEWPORT.

**Window controls (the viewport style word).** `titlebar=`, `scroll=`
and `rules=` of a heading or link are a style word in its window data
(flag 0x08, after the origin and size): 0x100 a title bar, 0x200 its
system menu, 0x400 minimize and maximize buttons (titlebar= yes 0x100,
sysmenu 0x300, minmax 0x500, both 0x700), 0x10 and 0x20 horizontal and
vertical scroll bars, 0x04 a border or 0x08 a sizing border, and 0x4000,
0x2000, 0x1000 saying which of the three were given. IBM's compiler
fills a heading's word with the defaults of the others (0x0738 when the
heading has none: everything, sizing border), a link's has only those
given; the help manager merges the link's into the panel's (IBM's
PnlChangeTOCNewStyle and PnlMergeViewportStyle: a given group replaces
the panel's). A viewport is made with the frame controls of its
panel's word (PnlGetViewportStyle: FCF_TITLEBAR, FCF_SYSMENU,
FCF_MINMAX, FCF_BORDER, FCF_SIZEBORDER; IBM changes the controls of a
viewport whose next panel wants others, PnlUpdateFrameControls, rs2
makes a new frame in its place), and every panel window, the help
window's own too, gets the scroll bars it asks for. Bits 0x01 and 0x02
draw rules along the panel window's top and bottom, left and right
edges in SYSCLR_WINDOWFRAME (not beside a scroll bar or under a title
bar, PnlDrawViewportRules); IBM's compiler does not write them.
`crates/ipf`'s compiler writes these words as IBM's does (0x6108,
0x1730 and the like are in the help files on the media).

**Message boxes.** WinMessageBox's MB_HELP adds a Help button
(MBID_HELP, BS_HELP | BS_NOPOINTERFOCUS, as IBM's MboxInit) and the box
has idWindow as its id, so Help and F1 reach the help hook as HLPM_WINDOW
help for that id. MB_DEFBUTTON2 and MB_DEFBUTTON3 make that button the
default, with the focus.

**VIEW.EXE** `book[+book...] [topic]` opens the books (along BOOKSHELF,
then HELP; `.INF` added when there is no extension) at the first panel
whose title (else index entry) has the topic, else at the contents, and
ends when the window is closed. IBM's VIEW is a launcher handing books
to a VIEWDOC server through shared memory; rs2's calls the help
manager's `Rs2ViewBook` (private ordinal 200) instead.

IBM's VIEW.EXE and VIEWDOC.EXE run on rs2's HELPMGR too. VIEW zeroes a
0x164-byte block (IBM's instance structure) and calls HELPMGR's
unpublished ordinals on it: HMSetHelpDatabase (37) opens the books,
IOLoadAllTOC (28) and IOLoadAllIndex (29) put arrays of entries where
VIEW reads them (+0x76/+0x78: `char *title, u8 level, u16 flags`, 0x800
not in the contents; +0x68/+0x6A: `char *text`, TOC index at +8, flags
at +10), it matches the topic with FindPattern, FindWildPattern,
FindTokenPattern, MscStriCmp and MscStrniCmp (33-35, 46, 47; GetStrToken
36), IOFree* (30-32) close them, MscAppendINF (45) expands its argument
(an environment variable naming books, `.INF` added). VIEWDOC opens the
books with WinCreateBookInstance (26) and sends the instance
HM_HELP_CONTENTS, 0x235 (show TOC entry mp1), 0x236 (bring the window
up) and 0x1000 (its window, which gets 0x1003 with the instance when
the book's window closes); window word 0 of the instance points at a
block with the help window's frame at +0x26, as VIEWDOC reads it. The
help manager's window procedures and entry points switch to a stack of
their own when less than 64 KB of the caller's is left (VIEWDOC's
stack is 8 KB).

HELPMGR's other unpublished ordinals (38-44, `src/paths.rs`; nothing on
the media imports them) are IBM's too: MscCleanUp (38) is the exit list
routine the first help instance of a process adds (DosExitList, as
IBM's HMWindowProc does on WM_CREATE): it releases the help hook of the
process's help instances that are not books' and goes on with the exit
list. The rest are the file name helpers IBM's help manager uses for
libraries and bookmark files: HPFSSplitPath(path, drive, dir, name,
ext) (39: the directory with each part's trailing blanks and dots
chopped, the extension only if it has at most three characters after
its dot, `path` left holding the name and extension), ChopDot(pwsz,
cch) (40: the length without trailing blanks and dots, `.` and `..`
kept; wide characters, as IBM exports it), MakeHPFSFileList(seps, list)
(41: the names in `list` split at any of `seps`, leading blanks
skipped, quoted names taken whole, written back NUL-separated; their
count, 0 for an open quote), GoodList(to, from, n) (42: copies `n`
NUL-ended names), IsValidHPFSName (43: 1-255 characters, not `.` or
`..`, no control characters or `<>;"'|\/`) and
HPFSMakeFullPathName(drive, dir, name, ext, path) (44: an empty drive
becomes the current one unless the directory is a UNC name, an empty
directory that drive's current one, `\DIR\` or `\`, both written back).

Not done: the Search dialog's scopes (rs2 searches every
section of the open libraries and of the marked ones), HMQW_INDEX/TOC/
SEARCH/VIEWPAGES/LIBRARY, the panel placement of HM_DISPLAY_HELP and
HM_HELP_CONTENTS by heading window data beyond the help window's own
panel, whole metafile panels (IBM's
DisplayPage plays them into the window), and the help window's own
panel in a frame of its own: IBM shows every panel in a page frame
inside the cover page, so its title bar and border follow the style
word too; rs2's help window takes only its scroll bars and rules.

## rs2's own messages and help

rs2 needs none of IBM's message files or help books: it ships its own,
in OS/2's formats, built by xtask into every image.

**Message files.** `crates/msgf` reads and writes OS/2 message files
the way IBM's MKMSGF writes them (`FF "MKMSGF" 00`, the index of 16- or
32-bit offsets, the country block with code pages, language and file
name, and the extended header after the last message when there are
several code pages; the crate documentation has the layout). IBM's
message files on the media decompile and compile back byte for byte
(`cargo test -p msgf`). `tools/mkmsgf` is the command line tool, with
MKMSGF's syntax:

```text
cargo run -p mkmsgf -- FILE.TXT FILE.MSG /P850,437 /L9,1 [/D81] [/V]
cargo run -p mkmsgf -- @CONTROL.TXT
cargo run -p mkmsgf -- --decompile FILE.MSG [FILE.TXT]
```

The sources are in `userland/msg` (MKMSGF source: a component line, then
`SYSnnnnC: text` per message; `%0` at the end of a prompt) and xtask's
`MSG_FILES` lists them with their place on the disk, code pages and
language. `OSO001.TXT`/`OSO001H.TXT` carry every number of OS/2's
system message file with its class and insertion points, in rs2's
words; the explanations (HELP nnnn, HELPMSG) are rs2's too. A host test
compares classes, insertion points and prompts with IBM's file when
`work/` has it. Functional strings stay as programs expect them:
SYS0000's response letters `Y N A R I`, column templates, command
syntax lines. rs2's CMD takes its error texts from OSO001.MSG
(`util::sys_msg`), with short texts of its own when the file is missing.

**Help.** `userland/help` holds IPF source compiled by `crates/ipf`
(xtask's `HELP_FILES`; a name ending in `.INF` makes a book):

- `WPHELP.HLP` (`OS2\HELP`): the Workplace Shell's help, with OS/2's
  panel numbers for the objects and tasks (Desktop 0xFA0, Folder 0x3D45,
  Drives 0x1F4D, Help Index 0x37DF and so on), which PMWP's
  `wpQueryDefaultHelp` gives (`userland/pmwp/src/help.rs`: by object id
  for the Information folder and its kin, else by class, or the
  object's `HELPPANEL=`). `wpDisplayHelp` shows a panel through a help
  instance per library. F1 in a folder or on the desktop: each view
  frame is associated with the shell's help instance, which has no help
  table, so the help manager posts HM_ERROR (HMERR_HELPTABLE_UNDEFINE)
  to the frame, which passes it to the client; the client shows the help
  of the object with the cursor (or of the folder). The pop-up menus have
  IBM's Help submenu (Help index, General help, Using help, Keys help:
  WPMENUID_HELPINDEX, _EXTENDEDHELP, _HELP_FOR_HELP, _HELPKEYS).
- `CMDREF.INF` (`OS2\BOOK`): the Command Reference, CMD's commands and
  rs2's utilities; `VIEW CMDREF XCOPY` opens a command's panel (the help
  manager's topic search now prefers a title or index entry that is the
  topic itself, so `VIEW CMDREF E` finds E, not the first title with an
  "e"). With books joined, it searches them one at a time in the order
  given: `VIEW 4OS2+CMDREF COPY` (4OS2's HELP) shows 4OS2's "COPY - Copy
  files" rather than CMDREF's COPY.
- `START.INF`: Start Here, a short introduction.

The desktop (version 11 of PMWP's objects) has Command Reference in
Information's Reference and Commands folder and Start Here in
Information and the Assistance Center; the Help Index merges the index
of every help file along `HELP`, rs2's included.

## Locales (LIBUNI and UCONV)

LIBUNI.DLL (userland/libuni) has OS/2's Unicode locale calls: locale
objects, items and values (`UniQueryLocaleItem`/`Value`/`Info`),
`UniStrftime`, locale lists, language and country names, user locales
(`UniMakeUserLocale`, `UniSetUserLocaleItem`, `UniDeleteUserLocale`,
`UniCompleteUserLocale`), character classification
(`UniQueryCharType`, `UniQueryAlpha`...) and the `UniStr*` string
functions. It follows IBM's LIBUNI and LOCALE.DLL, studied with Ghidra
(`libuni.sym`, `locale.sym`); the data and logic are in `crates/uls`
(no_std, host-tested with `cargo test -p uls`).

- **System locales** (what IBM compiles into LOCALE.DLL) are rs2's own:
  `tools/scripts/gen_locales.py` writes `crates/uls/src/data.rs`, 41
  locales (`posix`, `univ` and 39 language/country pairs) with all 136
  items (LOCI_*), as NUL-terminated UCS-2 in one pool. Country
  conventions come from gen_nls.py's table (the same as rs2's
  COUNTRY.SYS data); names of days, months, languages and countries are
  written in the script. As in IBM's data, x items (`xLocaleToken`,
  `xWinLocale`) are hex digits without `0x`.
- **User locales** are new locales and overrides of system ones (an
  override keeps the system locale's name). They live in
  `<boot>:\LANGUAGE\LOCALE\USER.LOC` in IBM's text format:
  `[codepage 850]`, then per locale `[locale NAME BASE]` and lines
  `    itemName (padded to 19) = "value"`, only for items that differ from
  the base; characters outside printable ASCII are code page 850 bytes
  (Latin-1 letters) or `[hex]`, and `[` is `[[`. A process reads the file
  when it first needs it and again when it creates a locale object or
  lists locales with nothing unsaved; `UniCompleteUserLocale` writes it
  (creating the directory). IBM keeps them in shared memory instead.
- **Locale objects** hold a locale name per category; an empty spec
  takes `LC_ALL`, `LC_category` or `LANG`, and without them the locale
  of the system country (IBM's installation sets LANG; rs2's does not).
  `UniQueryLocaleObject(LC_ALL)` gives the six names separated by
  blanks, as IBM's does. Items of system locales are returned from the
  static pool (`UniFreeMem` leaves them alone); others are allocated.
- **Export 151, `Locale`**, is the table LOCALE.DLL's `locale_init`
  returns and IBM's LIBUNI exports unchanged: the highest item number,
  the pool's address range and functions taking their arguments in EAX
  and EDX (`locale_name`, `locale_uniname`, `locale_token`,
  `locale_item`, `locale_value`, `locale_data`, `locale_itemname`,
  `locale_itemnum`, `locale_itemcategory`). GLOCALE.EXE calls them
  directly (userland/libuni/src/table.rs).

UCONV.DLL (userland/uconv) converts between UCS-2 and the single-byte
code pages of rs2's NLS tables (`UniCreateUconvObject` with `IBM-nnn`,
or the process code page for an empty name or one with only modifiers
such as `@path=no`); `UniUconvToUcs`/`FromUcs`, `UniStrToUcs`/`FromUcs`,
`UniMapCpToUcsCp`. Double-byte code pages are not converted.

Not done: `UniStrfmon`, `UniStrptime`, `UniStrtod`, transform and
attribute objects, collation beyond case folding (`UniStrcoll`,
`UniStrxfrm`), language and country names in languages other than
English and the language itself.

## Debugging

With `PMTRACE` set in a program's environment (`SET PMTRACE=1` before
starting it), PMWIN logs every PM call the program makes, with its
arguments and the caller's address, on the serial port
(`[pid] tid WinSendMsg(f, 1d4, 0, 0) from 1a2b3c`).
Only the application's calls are logged, not PMWIN's own nested ones.
The export trampolines pass their index to the lock's entry
(`gen_pm_exports.py` writes the names table). `SET PMTRACE=2` also logs
what each call returns (`[pid] tid = 1a`), which tells the window handles
a program gets. For the kernel's side, `apitrace=NAME` on the kernel
command line (`RS2\CMDLINE`) traces one program's DOS calls, the files it
opens, the modules it loads (where their objects went) and the exceptions
it gets.

## Milestones

1. (done) `hello.exe` from the Toolkit samples (WinInitialize, message queue,
   WinRegisterClass, WinCreateStdWindow, WinGetMsg/WinDispatchMsg,
   WinBeginPaint, WinFillRect, GpiCharStringAt, WinMessageBox) shows its
   window on a desktop, can be moved with the mouse and closed.
2. (done) Dialogs and standard controls from resources (`dialog.exe`,
   `template.exe`): WinDlgBox, buttons, entry fields, list boxes, static
   text, menus, accelerators.
3. (GPI done) GPI breadth (`graphic.exe`, `clipbrd.exe`, `jigsaw.exe`,
   `palette.exe`): paths, areas, bitmaps, fonts, transforms, regions,
   palettes, the clipboard.
4. (done) The System Editor (E.EXE): the MLE, the clipboard across
   processes, combo boxes, spin buttons, sliders, value sets, the file
   and font dialogs; then rs2's own E.EXE (see [The System
   Editor](#the-system-editor-eexe)).
5. (done) A desktop shell: rs2's own RS2SHELL (see [The desktop
   shell](#the-desktop-shell-rs2shell)), then the Workplace Shell on
   rs2's own SOM ([WPS.md](WPS.md)), the default desktop since.

## Testing

- rs2's applets ([rs2's PM applets](#rs2s-pm-applets)) check
  themselves with `/SELFTEST` (KLONDIKE, MAHJONGG, OS2CHESS, ICONEDIT,
  GLOCALE, MPCPUMON, PMCHKDSK, PMFORMAT, PICVIEW, PMSEEK: the game
  rules and engines, file formats, searches, locales, counters...),
  e.g. `cargo xtask run --init "OS2\APPS\KLONDIKE.EXE /SELFTEST"`,
  printing PASS/FAIL and `NAME selftest done: N failure(s)` on the
  serial port.
- Host unit tests in `crates/gpi` (render into memory and compare pixels;
  the Toolkit's sample bitmaps when `work/media` is present) and
  `crates/pmwin` (window tree, region computation, message routing).
- `RS2\CTLTEST.EXE` (userland/ctltest): self-checks of the MLE, entry
  fields, combo boxes, spin buttons, sliders and value sets (messages
  and notifications), atoms and the clipboard (CF_TEXT, CF_BITMAP and a
  registered format, also read and replaced by a second process: it
  runs itself with `CHILD`), the window manager calls in
  `ctltest/src/wm.rs` (the text cursor, frames of a class derived from
  WC_FRAME, `WinSetMultWindowPos`, `WinStoreWindowPos`/
  `WinRestoreWindowPos`, DDE, a new clipboard viewer's
  `WM_DRAWCLIPBOARD`, `WinQueryQueueInfo`, PMSPL), printing PASS/FAIL
  and `ctltest done: N failure(s)`.
- `RS2\PMXTEST.EXE` (userland/pmxtest, with `RS2\PMXHOOK.DLL` from
  userland/pmxhook): self-checks of hooks of every kind PMWIN calls (queue
  hooks, and system hooks in PMXHOOK.DLL called in a second process,
  `PMXTEST CHILD`, and journal playback in the PM server; `PMXTEST
  RECORD` with keys from `--type` checks journal recording), a DDE
  conversation with a server in another process (`PMXTEST DDESERVER`),
  PMDDEML with a DDEML server in another process and with plain DDE on
  either side (`PMXTEST DDEMLSERVER`; `PMXTEST DDEML` runs only these),
  a PM DDE client with a Win32 DDEML server, DDESRV32 (`PMXTEST DDEW32`
  only, docs/WIN32.md), and with a Windows 3.x one, DDESRV16
  (`PMXTEST DDEW16` only, docs/WIN16.md),
  the registry through PMWINX and REGISTRY's W calls, keys mapping a
  profile, the locale and the print queues (`PMXTEST REG`: the registry
  checks only), owner drawing (list box, menu, user
  button, value set, slider, notebook tab), presentation parameters,
  PMBIDI, AVIO (a VIO presentation space in a window, PMVIOP's
  `WinDefAVioWindowProc`; `PMXTEST AVIO`), what `GpiCreatePS` and
  `WinReleasePS` accept and when cached presentation spaces go
  (`PMXTEST PS`), lazy drag (the
  input hook, `DrgLazyDrop`, cancelling, the held drag pointer) and
  `DrgDragFiles` onto a `DrgAcceptDroppedFiles` window, printing PASS/FAIL and
  `pmxtest done: N failure(s)`. `PMXTEST WINS [-dN] [PROGRAM]` (starting
  PROGRAM first) lists the window tree on the serial port (class, id,
  text, position, style) after N seconds (15), to see what another
  program made.
- `RS2\SHELLTST.EXE` (userland/shelltest): self-checks of what a desktop
  shell needs: system pointers, pointer info and bitmaps, creating,
  copying and destroying pointers, the pointer's shape, file icons
  (programs, directories, the `.ICON` EA set and cleared with
  `WinSetFileIcon`), frame icons, minimize and restore (`WM_MINMAXFRAME`,
  positions, styles, the minimized window viewer) and the container
  (allocating, inserting, querying, emphasis, notifications from keys,
  sorting with an application comparison, searching, detail columns,
  the tree, removing and freeing), printing PASS/FAIL and `shelltest
  done: N failure(s)`, then a window with a container of icons and the
  system icons drawn normal, mini and halftoned (`SHELLTST QUIT` ends
  at once).
- `E /SELFTEST` (userland/e; `init=OS2\E.EXE -- /SELFTEST` in
  work/cmdline.txt): the System Editor's checks on a hidden window: a
  file opened into the MLE (its Ctrl+Z dropped, LF inside, CR LF back
  out), edited and saved (with the Ctrl+Z), the .TYPE rules (a known
  type kept, Save as giving the default type, unknown types kept or
  "Plain Text" added, malformed and single-ASCII values, no second
  question after a save), Find (case, wrap), autosave after N changes,
  a 200 KB file's round trip, a missing file opening empty, the EHXMAIN
  settings, New, and closing (WM_CLOSE, F3) without changes; printing
  PASS/FAIL and `e selftest done: N failure(s)`. Its menus and dialogs
  were compared with IBM's E in `--type` screenshots (`init=OS2\E.EXE
  -- C:\README.TXT`; IBM's is `C:\IBM\E.EXE` in a development image),
  and checked from the `--dist --desktop` image: Programs > System
  Editor, and Shutdown with unsaved text (the question, Cancel, the
  shell's offer to end it).
- `RS2\NBTEST.EXE` (userland/nbtest): notebook self-checks (pages,
  texts, page data and info, page windows and a page dialog from a
  template, notifications, keys, clicks, sizes, deleting) printing
  PASS/FAIL and `nbtest done: N failure(s)`, then a window with a
  settings-style notebook and a tabbed dialog (`NBTEST QUIT` ends at
  once, `NBTEST HANG` stops reading its queue for 30 s first).
- `cargo test -p inifile` (the INI format; IBM's files from
  `work/media` when present, or from `$RS2_WORK`) and
  `RS2\INITEST.EXE` (userland/initest): profile self-checks printing
  PASS/FAIL and `initest done: N failure(s)`: the Prf calls with small
  buffers and defaults, enumerations, deletes, HINI_PROFILE's search
  order, PrfQueryProfile/PrfReset, recovery from `X.!!!`/`X.###`,
  read-only and foreign files, a second process reading and writing
  the same profiles (`CHILD`) and two writing at once (`WRITER`), the
  program list. `INITEST WRITE` and, after another boot with the same
  `--hdd` image (`cargo xtask disk [--hpfs]`, found by its label),
  `INITEST READ` check that a profile survives a reboot.
- `RS2\DESKTEST.EXE` (userland/desktest): self-checks of the desktop
  shell: its default objects (it runs `RS2SHELL /MAKEINI` first), a
  program object created, changed and removed through the program list
  calls the way the settings notebook does it, icon positions in
  `RS2_IconPos`, PMWIN's `Rs2SetDesktopWindow` (z-order),
  `WinWindowFromPoint`, `WinQueryWindowProcess` and presentation
  parameter colours; the Startup folder (an object started by
  `RS2SHELL /STARTUP`, and not again in the same session); shadows
  (made, listed, following a rename and a moved directory, broken,
  removed with their object); the shell's file operations (a tree with
  EAs on a file and a directory copied with each file reported,
  replaced, refused inside itself, stopped, moved, deleted; free names);
  PMDRAG (string handles, DRAGINFO and DRAGITEM calls, the RMF and type
  checks, and a `DrgDrag` from its window onto a container in a second
  process, `DESKTEST DROPTARGET`: `CN_DRAGOVER` with `DOR_DROP`/
  `DO_COPY` seen in `DM_DRAGOVERNOTIFY`, the drop, one item read from
  its directory and name, one rendered by the source through
  `DM_RENDER`/`DM_RENDERCOMPLETE`, `DM_ENDCONVERSATION` for both, a drag
  cancelled with Esc), printing PASS/FAIL and `desktest done: N
  failure(s)`.
- The desktop in QEMU with screenshots (`cargo xtask run --desktop`, or
  the dist ISO), driven by `--type-file` scripts of `{mouse_abs}`
  clicks: Drives > C: > OS2 in the icon and details views, an OS/2
  Window and the System Editor started from their objects, README.TXT
  opened in the editor by its association, a program object made with
  the settings notebook, icons dragged, a folder created and renamed, a
  file dragged into it and deleted, E.EXE minimized into the Minimized
  Window Viewer, Shutdown with E asking about its changes, and a second
  boot of the same disk (`cargo xtask disk --system`, `--hdd --boot-hdd`)
  showing the new object and the icons where they were left; T at the
  loader for the text-mode boot.
- `RS2\GPITEST.EXE` (userland/gpitest): GPI self-checks printing
  PASS/FAIL and `gpitest done: N failure(s)` (among them metafiles made
  on a metafile DC, played, copied, rebuilt with `GpiSetMetaFileBits`,
  saved and loaded; retained segments in `DM_RETAIN` and
  `DM_DRAWANDRETAIN`, drawn by `GpiDrawChain`, read with `GpiGetData`
  and played with `GpiPutData`, drawn onto a metafile;
  `WinCpTranslateString`; the display's capabilities, bitmap formats,
  real and nearest colours and a pel on the screen, for true colour or,
  when CONFIG.SYS has `VIDEO=WxHx256` or with `GPITEST 256`, for a
  256-colour display, with a palette realized and given back; in true
  colour it runs itself again as `GPITEST EMUL256` with
  `RS2COLORS=256` added to its environment, which makes the 256-colour
  checks while the first process still sees true colour), then a
  window with every kind of primitive
  for a screenshot check (it also draws `C:\YOSEMITE.BMP` when
  present).
- The application installer: a dist system disk (`cargo xtask disk
  --system --dist` with dist/manifest.txt as work/modules.txt) booted
  with the OS/2 client CD (`--hdd IMG --boot-hdd --iso CD.ISO`): the
  installer from the Programs folder finds the CD on D:, the Games
  category and PM REXX (bringing REXX) installed, the Games and REXX
  folders appearing on the desktop, and after a restart Solitaire
  started from the Games folder.
- HTML Help files (`docs/WIN32.md` "HTML Help"): `cargo test -p chm`
  converts Word 2000's help (work/chm/WDMAIN9.CHM); HELPMGR opens a
  `.CHM` named to WINHELP.EXE as it opens a `.HLP`.
- Windows help files (`docs/WIN16.md` "Windows Help"): `cargo test -p winhlp`
  converts every `.HLP` under work/win16apps (Delphi's, the CD's, CICA's)
  and checks topics, jumps, keywords and contexts; QEMU runs with
  `--init "OS2\VIEW.EXE C:\DELPHI\BIN\DELPHI.HLP"` and Delphi's
  Help|Contents and F1.
- The help manager: `cargo test -p ipf` (the IBM files on the media:
  structures, rendered text of the System Editor's help and REXX.INF,
  every panel laid out and every bitmap decoded), and QEMU runs with
  screenshots (`--init "OS2\VIEW.EXE CMDREF"`, `--init "IBM\E.EXE"`
  with IBM's EHXHP.HLP, CMDREF.INF and REXX.INF in work/modules.txt):
  the contents, a panel with lists, a syntax diagram bitmap and links,
  Tab and Enter on a footnote link (the footnote window), Esc back,
  Search, and E's F1 and Help menu. `RS2\HMTEST.EXE` (userland/hmtest,
  with HMTEST.HLP from HMTEST.IPF) checks the rest: `HMTEST 1` dynamic
  data (Tab to the inform link and Enter: the data is asked for again),
  `HMTEST 2` fonts and styles, `HMTEST 5` viewports (groups, dependent,
  auto, heading-placed), `HMTEST 11` and `12` metafiles of dynamic data
  (in rectangles of two shapes, and filling the window), `HMTEST 13`
  window controls (Tab to a link and Enter: a viewport without title
  bar or scroll bars, one with a title bar alone and a horizontal scroll
  bar that Right scrolls, one with a system menu and a vertical scroll
  bar, and the help window's panel without scroll bars), `HMTEST /MB` a
  message box with MB_HELP (F1). `HMTEST /PATHS` checks ordinals 38-44
  (MscCleanUp and the path helpers), printing PASS/FAIL and `hmtest
  paths done: N failure(s)`.
  `--init "OS2\VIEW.EXE IPF IPF-Controlled"` shows the Toolkit's IPF
  sample (samples/pm/ipf: IPF.INF to OS2\BOOK, IPF.DLL to OS2\DLL in
  work/modules.txt) with IPF.DLL's application-controlled viewport;
  `--init "IBM\VIEW.EXE CMDREF XCOPY"` IBM's VIEW and VIEWDOC (from
  disk 2, in C:\IBM).
- QEMU runs of the Toolkit PM samples, checked with screenshots and with
  mouse/keyboard input through `xtask run --type` (`{mouse_move dx dy}`,
  `{mouse_abs x y}`, `{mouse_button n}`, `{shot NAME}` for a screenshot
  as `work/NAME.png` at that point).
- VIO windows (QEMU runs with screenshots): IBM CMD.EXE started with
  `START /WIN CMD` from a full-screen CMD, from PM (the window list's
  launcher) and as the boot shell (`init=OS2\PMVIOWIN.EXE -- /SHELL`):
  DIR and scrolling output, typing, MODE CO80,43 and CO80,50 (the window
  follows; with the 8 x 16 font 50 rows do not fit and the scroll bars
  scroll), the font sizes, Ctrl+C, IBM TEDIT, `RS2\APITEST` inside a
  window (its console checks expect ERROR_VIO_EXTENDED_SG for
  VioGetPhysBuf and VioScrLock there), Alt+Home to the full screen and
  back, two and three windows at once with a REXX loop spinning in one,
  marking with the mouse and Copy, then Paste into E.EXE and back, Close
  with its confirmation, EXIT closing the window.
- `RS2\PMHANG.EXE` and `RS2\PMBUSY.EXE` (userland/pmhang): a window whose
  procedure never returns from a click (or the H key), blocked in
  DosSleep or spinning without system calls; button 2 stops it for six
  seconds only; X ends the process while a second thread keeps calling
  PMWIN. Started next to another program (a CMD file with
  `DETACH HELLO` and `DETACH PMHANG`), they check that the pointer keeps
  moving, the other program keeps getting keys and clicks, the stopped
  frame can be moved, sized, hidden and brought back, the window list
  ends it, and a program that comes back repaints.
- `RS2\PMSLOW.EXE` (userland/pmhang): waits eight seconds before it makes
  its message queue and a window with an entry field: what is typed
  while it starts goes into the field with type-ahead on and to the
  window that had the focus with it off (WPS.md, "The Input page in the
  window manager").
