# Native Win16

rs2 runs Windows 3.x programs (16-bit NE executables) as ordinary OS/2
processes, the way Wine runs them on Unix: their KERNEL, USER and GDI
imports go to rs2's own WIN16.DLL, written in Rust on top of rs2's PM
(PMWIN) and GPI. No DOS session, no Win-OS/2, and no Microsoft or IBM
files are involved. This is the media-free alternative to Win-OS/2
(docs/WINOS2.md), which needs IBM's Win-OS/2 from the user's CD.

![HELLO16 on rs2](images/rs2-win16-hello.png)

## Status (stage 3)

| What | State |
|------|-------|
| Loading Windows NE programs (target OS 2), imports from WIN16.DLL | works |
| InitTask, the instance data header, the local heap, the PSP | works |
| INT 21h from Windows programs (and DOS3Call): files, version, exit | works (the calls the C runtime makes) |
| Global and local memory, huge blocks (`__AHINCR`) | works |
| Window classes, top-level and child windows, the message loop | works |
| USER, GDI and COMMDLG as a facade over W32USER, the window manager Win32 programs use ("One window manager") | works (W16TEST, the test programs, PFE, Open Watcom's samples and Delphi 1.0 checked) |
| WM_PAINT, BeginPaint/EndPaint, TextOut, DrawText, FillRect, lines | works |
| MessageBox | works (PM's message box for now) |
| Moving, sizing, closing (Alt+F4, the system menu) from PM | works |
| The program's resources: strings, menus, accelerators, dialog templates, FindResource/LoadResource | works (stage 2) |
| Menus: menu bars, pop-ups, check marks, grayed items, WM_INITMENU(POPUP), WM_MENUSELECT, TrackPopupMenu | works (stage 2) |
| Accelerators (LoadAccelerators, TranslateAccelerator) | works (stage 2) |
| Dialogs: DialogBox(Param), CreateDialog(Param), the Indirect forms, DefDlgProc, IsDialogMessage (Tab, arrows in groups, Enter, Esc, mnemonics) | works (stage 2) |
| BUTTON, STATIC, EDIT (single and multi-line), LISTBOX, COMBOBOX, SCROLLBAR, drawn by WIN16 | works (stage 2) |
| Subclassing (SetWindowLong GWL_WNDPROC, CallWindowProc), window scroll bars, the caret, the clipboard (CF_TEXT, PM's) | works (stage 2) |
| CreateFont and the stock fonts, ellipses, polygons, clipping rectangles, SaveDC/RestoreDC | works (stage 2) |
| MDI (maximized children in the frame's menu bar and title, tiling, cascading, icons), bitmaps and DIBs (ROPs, hatched and pattern brushes, 1/4/8/24-bit DIBs, bitmap and cursor resources), regions, mapping modes, font enumeration on Windows' faces, Windows DLLs (imports, LoadLibrary, WEP), WIN.INI and private profiles | works (stage 2's rest, below) |
| Icons, hooks, atoms and properties, Windows 2.x menus and ChangeMenu | works (real programs, below) |
| Every documented import (unimplemented ones are stubs), undocumented ones load | works (real programs) |
| DPMI (the selector calls), the BIOS data area, WIN87EM, VER, LZEXPAND, COM's task allocator | works (what real programs asked for) |
| COMMDLG: Open, Save As, Color, Font, Print, Print Setup, Find, Replace as WIN16 dialogs, with programs' hooks and templates; CommDlgExtendedError, GetFileTitle | works (stage 3) |
| Printing: printer DCs (CreateDC, CreateIC) on rs2's spooler and PostScript driver, Escape (STARTDOC, NEWFRAME, ENDDOC, ABORTDOC, NEXTBAND, GETPHYSPAGESIZE, PASSTHROUGH...), StartDoc...EndDoc, SetAbortProc, GetDeviceCaps, WIN.INI's printers | works (stage 3) |
| DDE between Windows tasks (WM_DDE_*, GMEM_DDESHARE, global atoms), with PM programs' DDE servers and clients, DDEML | works (stage 3) |
| The clipboard: CF_TEXT, CF_BITMAP, CF_DIB, CF_METAFILEPICT, registered formats, delayed rendering, shared with PM programs | works (stage 3) |
| TOOLHELP: the task, module and global heap databases, local heap walks, stack traces, MemoryRead/Write, NotifyRegister's task start and end across processes | works (stage 4, below) |
| STRESS (Windows 3.1's stress library): global memory, USER and GDI heap space, file handles, disk space taken away | works ("STRESS and the heaps") |
| Debugging another task (breakpoints, single steps, a stopped task's registers) | works through the kernel's debug interface ("TOOLHELP and debuggers") |
| Sound: MMSYSTEM (waves, MIDI, MCI, RIFF files, timers) and WAVEMIX.DLL | works (stage 4, "Sound") |
| OLE 2, the rest of the compatibility tail | stage 4 |

Checked in QEMU: `RS2\MDI16.EXE` (an MDI program: text and picture
documents tiled, maximized and as icons) and Microsoft's Multipad sample
work as on Windows; `RS2\HELLO16.EXE` (a classic hello world: a window
class, text painted in WM_PAINT, a MessageBox on a click) shows as a PM
window, moves, repaints and closes; `RS2\MENU16.EXE` (a menu bar from
its resources, check marks, a cascading pop-up, accelerators, a pop-up
menu on the right button), `RS2\DLG16.EXE` (a modal dialog with one of
each control, driven from the keyboard: mnemonics, Tab, a drop-down
list, Enter) and `RS2\NOTE16.EXE` (a Notepad on the multi-line edit
control: scroll bars, selection, the clipboard, undo, word wrap, saving
a file, a file name dialog) work; `RS2\W16TEST.EXE` checks KERNEL, USER,
GDI, the DOS calls and stage 2's resources, menus, accelerators,
dialogs and controls, what real programs needed, and stage 3's common
dialogs, printing, clipboard formats and DDE (`w16test done: 0
failure(s)`). Stage 3 added the common dialogs to NOTE16 (Open, Save As,
Print, Print Setup, Font, Background Color, Find, Replace),
`RS2\PRINT16.EXE` (a page of text and graphics on the default printer,
rendered with Ghostscript from the PostScript the spooler writes) and
the DDE pair `RS2\DDECLI16.EXE` (a client in WM_DDE_* messages) and
`RS2\DDESRV16.EXE` (a DDEML server) in two processes. All are built
from source with Open Watcom (below). Screenshots:
`work/progress/win16-native` (stage 1), `work/progress/win16-stage2`,
`work/progress/win16-stage3`.

![DLG16: a Windows dialog on rs2](images/rs2-win16-dlg16.png)

## Windows programs are not OS/2 programs

Windows and OS/2 1.x share the NE ("new executable") format, so the
same loader reads both, but a Windows module differs in several ways.

- **Target OS byte** (NE header offset 0x36): 1 for OS/2, 2 for
  Windows (4 for Windows/386). OS/2 refuses Windows programs (and runs
  them in Win-OS/2); rs2's loader takes this byte as the sign to load
  the module with the Win16 layer. `DosQueryAppType` reports
  FAPPTYP_WINDOWSREAL (0x0200) for them.
- **Windows flags.** The program flags at 0x0C are read differently:
  0x0800 is *self-loading* (segment 1 holds the program's own segment
  loader, entered through a loader interface Windows' KERNEL provides;
  OS/2 reserves the bit), 0x0008 is "protected mode only", 0x0010-0x0080
  are the processor and coprocessor bits, and 0x0300 (OS/2's
  WINDOWAPI) marks a Windows GUI program. Windows adds an *other flags*
  byte at 0x37 (0x02: a Windows 2.x program that runs in protected mode,
  0x04: proportional fonts, 0x08: a gangload area), the gangload area at
  0x38/0x3A and the expected Windows version at 0x3E (0x030A for 3.10).
- **Instance data in DS.** A program's automatic data segment (DGROUP)
  holds its static data, then the stack (SS = DS, SP = data + stack
  size), then the *local heap* to the end of the segment. DS is the
  *instance handle* (hInstance): several instances of a program share
  the code and get a DGROUP each, and LocalAlloc allocates in the
  caller's DS. A fixed local block's handle is its offset; a moveable
  one's is a word in the segment (at an odd multiple of 2) that holds the
  block's offset, its lock count above it, and programs follow it
  themselves. A heap LocalInit made in a global block grows with it. The first 16 bytes of DGROUP are the *instance data
  header* KERNEL fills in: a reserved word, the old SS:SP, pLocalHeap
  (0x06), pAtomTable (0x08), and the stack's top, minimum and bottom
  (0x0A, 0x0C, 0x0E, which compilers' stack checks read).
- **Start registers.** Windows enters a program with BX the stack size,
  CX the heap size, DI hInstance, SI hPrevInstance and ES the PSP;
  the startup code calls InitTask, which returns AX 1, ES:BX the command
  tail, CX the stack limit, DX nCmdShow, SI and DI the instances.
  These are register-based calls, not Pascal ones.
- **Exported procedures.** Window procedures and other callbacks begin
  with `push ds; pop ax; nop` (or `mov ax, ds; nop`), then `inc bp; push
  bp; mov bp, sp; push ds; mov ds, ax`: the callback's DS comes in AX.
  Windows' loader patches the first bytes of a DLL's exports to `mov ax,
  DGROUP`, and MakeProcInstance makes thunks that load AX with an
  instance's DGROUP. rs2 calls every callback of a program with DS its
  DGROUP (one task per process), so the prologue finds the right DS and
  MakeProcInstance returns the procedure itself; Windows DLLs (stage 2)
  get their prologues patched.
- **Resources.** The resource table at the header's resource offset is
  Windows' format (an alignment shift, then TYPEINFO records: a type ID
  with bit 15 set or a name offset, a count, and NAMEINFO entries with
  offset, length, flags, ID), not OS/2's list of (type, name, segment)
  pairs. The types are Windows': RT_CURSOR 1, RT_BITMAP 2, RT_ICON 3,
  RT_MENU 4, RT_DIALOG 5, RT_STRING 6, RT_ACCELERATOR 9, RT_GROUP_ICON
  14, RT_VERSION 16, each in Windows' own layout (dialog templates and
  menus differ from PM's).
- **Floating point fixups.** Relocation type OSFIXUP (in OS/2 a no-op)
  tells Windows where the program uses the emulator's INT 34h-3Dh, so
  that it can patch them to coprocessor instructions.
- **Task and module databases.** Windows keeps a *task database* (TDB)
  per task, a selector whose fields programs read or GetCurrentTask
  returns: the instance, the module, the message queue, the PSP, the
  module name and the "TD" signature. The *module database* is the NE
  header in memory: GetModuleHandle returns its selector, the usage
  count is at offset 2 and the segment table carries the segments'
  handles. TOOLHELP walks both. Stage 1 had neither; now GetCurrentTask
  returns the task's TDB (Windows' fields), while a module's handle is
  still its instance (GetModuleHandle, or a fixed handle for a system
  module); another task's module database is built from its file
  ("TOOLHELP and debuggers").

## Loading

The loader is `kernel/src/loader/neload.rs`. For a module with target
OS 2 it

1. refuses self-loading programs (stage 4);
2. maps the imported module names through `WIN16_MODULES`
   (`kernel/src/loader/mod.rs`): the system modules are all
   implemented by one rs2 DLL, WIN16.DLL, and Windows ordinal *n* of a
   module is WIN16's ordinal *base + n*:

   | Windows module | rs2 module | WIN16 ordinals |
   |----------------|------------|----------------|
   | KERNEL | WIN16.DLL | 1000 + n |
   | USER | WIN16.DLL | 2000 + n |
   | GDI | WIN16.DLL | 3000 + n |
   | KEYBOARD | WIN16.DLL | 4000 + n |
   | WIN87EM | WIN16.DLL | 5000 + n (stage 4) |
   | SOUND | WIN16.DLL | 5200 + n (stage 4) |
   | SYSTEM | WIN16.DLL | 5400 + n (stage 4) |
   | MMSYSTEM | WIN16.DLL | 10000 + n ("Sound") |
   | WAVEMIX | WIN16.DLL | 11300 + n ("Sound") |
   | COMMDLG, SHELL, TOOLHELP, ... | WIN16.DLL | `WIN16_MODULES` in the kernel's loader |
   | STRESS | WIN16.DLL | 7900 + n ("STRESS and the heaps") |
   | any other name | that DLL, as for OS/2 modules | |

   One DLL keeps USER and GDI's shared state (windows, DCs, objects) in
   one place; the ordinal bases keep Windows' ordinals, so programs
   importing by ordinal (all of them) need no table. KERNEL's absolute
   entries (`__AHSHIFT` 3, `__AHINCR` 8, `__WINFLAGS`) are constants the
   loader puts in directly (`WIN16_CONSTANTS`);
3. makes DGROUP a whole 64 KB tile: the stack ends at the data plus the
   stack size, and the local heap has the rest, as LocalAlloc would grow
   DGROUP on Windows;
4. makes each exported procedure's prologue (`push ds; pop ax; nop`,
   then `mov ds, ax`) load the module's DGROUP: `mov ax, DGROUP`.
   Windows does this for DLLs; a program's exports get AX from the
   thunk MakeProcInstance makes with the instance's DS. A Windows
   program here is one instance in a process of its own (its segments
   are private), so its exports are patched as a DLL's and
   MakeProcInstance gives back the procedure itself. Without it a
   program's callback called from a DLL ran with the DLL's DS: Open
   Watcom's FMEDIT.DLL calls the Dialog Editor's object routines that
   way, and WdeBaseCreate read the edit font from FMEDIT's data, found
   none and made no main object (W16TEST checks with W16DLL);
5. enters the program with Windows' start registers (BX, CX, DI, SI;
   `kernel/src/task/process.rs`).

The process is a PM process (the NE flags say WINDOWAPI), started like
any program (DosExecPgm, CMD, the kernel's `init=`; stage 1 checked the
last). Program objects and sessions of the Win-OS/2 types (PROG_31_*)
still go to Win-OS/2 when it is installed.

WIN16.DLL (`userland/win16`) exports `_pascal far` 16-bit entry points
made with thunk16's `entries16_pascal!` (the machinery of rs2's 16-bit
PM entry points): each stub calls the Rust code with the flat address of
its arguments and removes them with `RETF n`, n the argument size from
Windows' prototypes (`entries!` in `src/lib.rs` lists them). The names
and ordinals in `exports.def` come from Open Watcom's import libraries
(`tools/scripts/gen_win16_exports.py`). Callbacks into the program (window
procedures, timer procedures) go through thunk16's `PascalCall` with
the task's DS.

### Interrupts and faults

Windows programs execute software interrupts: INT 21h for DOS (the C
runtime's file I/O, its exit), DOS3Call, INT 2Fh, the emulator's INT
34h-3Dh. On OS/2 an INT in an application is a protection fault. A
process whose WIN16.DLL registered an interrupt handler (RS2API 420
`Rs2Win16SetIntHandler`, at the DLL's per-process initialisation) gets
them reflected instead (`kernel/src/api/win16.rs`): the kernel puts the
registers (INTREGS) on the program's stack and calls the handler, a
`_pascal` entry of WIN16, which changes them and returns through a gate
slot that loads them. WIN16's register-based KERNEL entries use the same
path: InitTask is `INT E0h; RETF`, DOS3Call `INT 21h; RETF`.

Protection faults in the program's code are reflected the same way. One
is fixed up: compilers load far pointers into ES before they know they
are pointers (Watcom loads `lParam` of every message into ES:BX on entry
to a window procedure), which on a 286 or 386 faults when the high word
is not a selector (WM_SIZE's height). WIN16 loads 0 into ES (or DS) and
goes on, decoding LES, LDS, MOV sreg and POP sreg. Faults it leaves alone
are delivered as the exceptions they were.

The DOS calls (`userland/win16/src/dos.rs`) are served on OS/2 files and
handles: open, create, read, write, seek, close, delete, directories,
date and time, version 5.0, IOCTL device information, exit (4Ch).

## Tasks and scheduling

Windows 3.x is cooperative: there is one system input queue, and a task
runs until it yields in GetMessage, PeekMessage, Yield or a dialog
loop. **rs2 runs each Windows task as an OS/2 process of its own, with
one thread.**

- PM already has the Windows input model: one system input queue with
  synchronous input processing (a keystroke is not delivered to the next
  window until the previous message was taken), activation and focus
  across processes. A Windows task that does not get its messages holds
  up input as it does on Windows, and rs2's PM hang handling (the
  "program not responding" dialog, End task) deals with it.
- Tasks are protected from each other: a program that faults ends alone
  (on Windows 3.1 it could bring the system down), its memory is its own,
  and PM cleans up its windows when the process ends.
- No Win16Lock is needed: USER and GDI state is WIN16.DLL's per-process
  data, used by the one thread; PM serialises what crosses processes.
- OS/2's tools work on Windows programs: the window list, End task,
  DosKillProcess, exit codes, CMD waiting for them.

What it costs, and how the later stages deal with it:

- **hPrevInstance is always 0**, so each instance registers its own
  window classes (they are per process here) and GetInstanceData has no
  other instance to copy from. Programs that refuse a second instance
  by looking at hPrevInstance start again; FindWindow, which is how
  most programs do it anyway, will have to find the first one's windows
  (it looks at the task's own windows so far).
- **Global memory passed between tasks** (DDE, the clipboard, pointers
  in messages to another task's window): GMEM_DDESHARE blocks will be
  shared memory at the same address in every process (rs2's shared
  arena, the selectors are tiled), and messages with pointers that go to
  another process (WM_SETTEXT, WM_GETTEXT, ...) are copied across the
  way PM does it for its own messages (stage 3).
- **Programs relying on not being preempted** (polling memory another
  task changes between yields) are rare; they would need tasks in one
  process.

All tasks in one process (a "Win16 machine", as Win-OS/2 is, or Wine's
Win16Lock over threads) would make the shared address space and
hPrevInstance exact, but one fault would end every Windows program, the
DLL's state would have to become per task, and the scheduler would be
WIN16's own. It stays possible as an option for programs that need it
(like Win-OS/2's common seamless session).

## One window manager

WIN16's USER and GDI are a facade over W32USER (docs/WIN32.md), the
window manager and GDI of rs2's Win32 programs: one copy of Windows'
window manager for both kinds of program, as Wine's USER.EXE16 is a
thunking layer over its USER32. W32USER was WIN16's own window manager,
GDI, dialogs, controls, menus, MDI, printing and common dialogs, moved
to 32 bits; WIN16 now loads it and calls its Win32 calls.

- **The host.** At InitApp WIN16 registers itself as W32USER's host
  (`Rs2W32UserHost`, w32user `kern.rs`): W32USER then calls the host for
  a 16-bit procedure (a window, dialog, timer, hook, abort or font
  enumeration procedure), on each pass of the message loop (TOOLHELP's
  notifications, Yield, the Win16Lock while waiting), for PM messages it
  does not know (other tasks' W16X messages, PM programs' DDE, the
  clipboard's), for messages to other tasks' windows, for global memory
  (the task's 16-bit blocks for PrintDlg's hDevMode and hDevNames) and
  for the program's resources. A Win16 task has no W32KERN: W32USER finds
  W32KERN's calls when first used, and does without them here. The task's
  threads share one queue (a debugger's stop runs as the task).
- **Procedures.** W32USER keeps a 16-bit procedure as a handle
  (0xFFFF0000 + n, as Wine's winprocs); GetWindowLong and GetClassInfo
  give the program its 16:16 address back, and W32USER's built-in
  procedures (the controls', DefWindowProc, DefDlgProc, MDICLIENT's, the
  common dialogs') are WIN16's entries 2-11, 2107, 2308 and 2447 to the
  program, which convert and call them.
- **Messages** (`msg16.rs`) are converted both ways, as Wine's
  WINPROC_CallProc16To32A: W32USER keeps the Win32 form, a 16-bit
  procedure gets the Win16 one. WPARAM is 16 bits, so WM_COMMAND,
  WM_HSCROLL, WM_MENUSELECT, WM_ACTIVATE, WM_PARENTNOTIFY, WM_MDIACTIVATE...
  carry their handle or code in LPARAM's other half; WM_CTLCOLORxxx is
  WM_CTLCOLOR with a type; CREATESTRUCT, MDICREATESTRUCT, WINDOWPOS,
  MINMAXINFO, NCCALCSIZE_PARAMS and the owner-draw structures are copied
  to 16-bit memory and back; the controls' messages are numbered from
  WM_USER in Win16 (EM_SETSEL is WM_USER+1, as is LB_ADDSTRING), so a
  16-bit one means what the window's built-in class says (W32USER's
  `Rs2W32Builtin`: its class procedure, so subclassed windows and
  superclasses count). The common dialogs' structures are the program's
  own in its hooks (WM_INITDIALOG, FINDMSGSTRING...).
- **Resources** (`tmpl16.rs`): icons, cursors and bitmaps are the same in
  both; menus, dialog templates, string tables and accelerator tables are
  converted to Win32's forms (UTF-16 through W32USER's own table) when
  W32USER asks for them, so LoadMenu, DialogBox, LoadString, a class's
  menu and a dialog's icons work on the program's NE resources.
- **Handles** are W32USER's small numbers, the same kinds WIN16 gave out
  (windows 0x4004 and up, GDI objects 0x0100, DCs 0x8002, menus 0xA004,
  icons 0xE000); accelerator tables get 16-bit handles of WIN16's.
- **What stays WIN16's**: KERNEL, DOS, the clipboard's formats, DDE and
  DDEML between tasks, TOOLHELP, STRESS, the profile files, VER, LZEXPAND,
  SHELL, and the system-wide hooks other tasks see.

Delphi 1.0 was run again on the facade (installed by hand as below, on
a second disk): the IDE, dropping components, the Object Inspector and
its drop-down editors, a handler written from a double click, Save
Project As with Delphi's dialog templates, Options|Environment's pages,
the Gallery's templates, and F9 compiling and running the program. Two
things the move to W32USER had lost came back: a module's own class is
never another module's (Delphi and its component library both register
TPanel; the library got the IDE's, whose InitWndProc found no control
being made, a General Protection Fault in DELPHI.EXE), and a child moved
to the desktop is not activated by a click (W16TEST checks the first).

The other real programs were run again on the facade too: the CICA
programs and the others in the table below, Calmira, the Delphi
installer, and the RAD Pack (its setup and four installers, Resource
Workshop opening, editing and saving a script, a VBX in Delphi run
under the integrated debugger). What they found:

- **Windows 2.x menu templates** (no header, byte flags: ProShape) are
  converted, and MF_BITMAP items take the bitmap from the low word.
- **A window keeps the instance handle it was made with**
  (GWW_HINSTANCE; EM_SETHANDLE's block in a segment the program made
  with LocalInit: the Delphi installer's readme).
- **Windows 3.x tasks' dialogs and controls** have the window colours
  (W32USER's defaults are Win32's grey otherwise), and **their dialogs
  are laid out in the system font**, as WIN16 always laid them out:
  DS_SETFONT is not used for a Win16 task (rs2's MS Sans Serif is
  narrower than Windows', and the programs' dialogs were made for more
  room than its units give: the VSP installer's text was clipped).
- **DWL_DLGPROC of a dialog of another class** (BWCC's BORDLG: the VSP
  installer's dialogs) is converted as a dialog procedure: it was taken
  for a data value, and the installer's call of it faulted.
- **VerInstallFile** finds a source file stored compressed (NAME.EX_).
- **HTTRANSPARENT passes the mouse to the window under it**: a sibling
  lower in Z order if one is there (BWCC's group panels lie over the
  controls they frame: Resource Workshop's resource-type list and radio
  buttons took no clicks), else the parent. WM_NCHITTEST's and
  WM_MOUSEACTIVATE's 16-bit results are signed.
- **Thirteen calls from 16-bit code nested in each other** (Resource
  Workshop saving an edited dialog: BWCC's statics read their text back
  inside WM_SETTEXT, through CallWindowProc): thunk16 had 32-bit stacks
  for 12 depths, and the 13th used the 12th's, overwriting the frames
  the 12th returned to. It has 48 now.
- **A debugger's stop reactivating the IDE**: Delphi's debug kernel
  calls SetActiveWindow on the IDE's window from the stop (the thread
  standing for the stopped task, which holds the Win16Lock); PM sends
  the IDE's frame WM_ADJUSTWINDOWPOS and waits for the IDE's thread,
  which waited for the Win16Lock: both hung at F9. A thread waiting for
  the Win16Lock now answers what other threads send it meanwhile, as
  Windows switches to the task a message is sent to.
- **Directory lists in dialogs**: LB_DIR, CB_DIR, DlgDirList,
  DlgDirListComboBox, DlgDirSelect(Ex) and DlgDirSelectComboBox(Ex)
  (W32USER `dirlist.rs`): files, "[dir]", "[..]" and "[-c-]" in lower
  case, the directory made current and shown in the static control
  (GANDER's Open dialog was empty; it starts from its own directory,
  which has its BWCC.DLL).
- **Every byte's glyph in a program's text**: GpiCharString and its
  kin (Windows' TextOut, ExtTextOut, and a single-line DrawText with
  control characters) draw BEL to CR as code page 850's •◘○◙♂♀♪ and DEL
  as ⌂, as OS/2's GPI and Windows do (WinASCII 1.0's character tables
  had blank cells); PM's own controls and WinDrawText still draw them
  blank, their strings holding tabs and line ends.
- **Windows' ANSI code page**: a Windows 3.x task's text is code page
  1252, which W32USER (WIN16 being its host) turns into PM's code page
  where it meets PM (text drawn and measured, window titles, menu
  items) and back where it comes from PM (typed characters, titles and
  menu items read back); characters PM's code page lacks become the
  nearest one (quotes, dashes, "·" for the bullet). AnsiToOem and
  OemToAnsi convert between 1252 and the OEM code page (PM's), as does
  the clipboard between CF_TEXT and PM's text (CF_OEMTEXT is PM's as it
  is). The installers' "Copyright ®" is "©" again, and their bullets
  were "Â". File names too, as Windows' KERNEL converts them for DOS:
  OpenFile, _lopen, _lcreat, LZOpenFile, the profile files, VER's
  files, LoadLibrary and the program WinExec, LoadModule and
  ShellExecute start (its arguments go to it as they are) take ANSI
  names and use the OEM ones (OFSTRUCT's szPathName is
  OEM, as on Windows); the common file dialogs and DlgDirList show and
  return ANSI names; DOS calls (INT 21h) take OEM names as they are.
- **Dialog items' creation data** reach the control as lpCreateParams
  (WM_CREATE's CREATESTRUCT): tmpl16 keeps a copy in 16-bit memory and
  passes its 16:16 address; Win32 programs get a pointer to its size
  word, as on Windows. Borland's installers' BorBtnII picture buttons
  (Delphi's, Turbo Debugger's) find their bitmaps there, and were empty.
- The Delphi installer's background is its pattern brush (an 8x8
  dither of navy and black) drawn as a pattern, as Windows draws it;
  WIN16 used to fill with its average colour, the solid dark navy of the
  screenshot above.

A Win16 task's PM windows are of class `Win16Wnd` (a Win32 program's
are `Win32Wnd`): DDE between tasks knows them by it. Some details below
still say where things were in WIN16 before; the code is W32USER's
(`userland/w32user/src`): `wnd.rs` (windows and messages), `gdi.rs`,
`gdi32.rs`, `bitmap.rs`, `region.rs` (GDI), `ctl.rs`, `edit.rs`,
`listbox.rs`, `scroll.rs`, `dialog.rs`, `menu.rs`, `mdi.rs`, `icon.rs`,
`caret.rs`, `comdlg.rs` and `print.rs`.

## Windows and messages

W32USER's `wnd.rs` (WIN16's facade: `userland/win16/src/user.rs`).

- **HWNDs.** A Windows HWND is a handle in W32USER's window table. A
  top-level window is a PM frame window, with the frame controls from
  the window style (WS_CAPTION: title bar and a window list entry,
  WS_SYSMENU, WS_THICKFRAME: sizing border, WS_MINIMIZEBOX,
  WS_MAXIMIZEBOX, WS_DLGFRAME, WS_BORDER) and a client window of PM class
  `Win16Wnd`; a child window is a `Win16Wnd` window in its parent's
  client. The Windows window's procedure, class, styles, ID and extra
  bytes live in the table; GetWindowLong(GWL_WNDPROC) returns the 16:16
  procedure and SetWindowLong subclasses.
- **CreateWindow** creates the PM windows, positions them (CW_USEDEFAULT
  cascades), then sends WM_NCCREATE and WM_CREATE with a CREATESTRUCT on
  the 16-bit stack, WM_SIZE and WM_MOVE, and shows a WS_VISIBLE window.
- **Sent messages.** PM's messages to the client (WM_SIZE, WM_MOVE,
  WM_ACTIVATE, WM_SETFOCUS, WM_CLOSE, WM_DESTROY, WM_PAINT from
  WinUpdateWindow) come to `pm_wndproc`, which translates them and calls
  the 16-bit window procedure.
- **Queued messages.** GetMessage and PeekMessage take PM's queue
  messages, return the ones for Windows windows translated (mouse
  buttons and moves, keys, WM_PAINT, WM_TIMER, messages the program
  posted) and dispatch PM's others (the frame's) on the way;
  DispatchMessage calls the window procedure. A program's PostMessage
  goes into PM's queue as PM message 10000h + the Windows message.
- **DefWindowProc.** While a translated PM message is being handled, the
  default for it is PM's (WinDefWindowProc with the PM message); the
  rest get Windows' defaults here: WM_CLOSE destroys the window (PM's
  would post WM_QUIT), WM_ERASEBKGND fills with the class brush,
  WM_SETCURSOR sets the class cursor, WM_PAINT validates, WM_SYSCOMMAND,
  WM_SETTEXT/WM_GETTEXT on the frame's title.
- **Input.** Mouse messages get the Windows button and key state bits;
  WM_SETCURSOR comes before them as Windows' input processing sends it.
  PM's WM_CHAR becomes WM_KEYDOWN/UP (WM_SYSKEYDOWN with Alt) with
  Windows' virtual keys, and TranslateMessage posts the WM_CHAR.
- **Coordinates.** Windows' y grows down from the client's top-left
  corner, PM's up from the bottom-left. With h the client height, a
  point (x, y) is PM's (x, h - 1 - y); a rectangle (l, t, r, b) is
  PM's (l, h - b, r, h - t) (Windows' bottom and right are exclusive,
  as PM's top and right). Screen coordinates flip with the screen
  height; ClientToScreen and ScreenToClient go through
  WinMapWindowPoints.

## Painting and GDI

W32USER's `gdi.rs` and `gdi32.rs` (WIN16's facade: `userland/win16/src/gdi.rs`). An HDC is a handle over the HPS of a window,
from BeginPaint (WinBeginPaint) or GetDC (WinGetPS), switched to RGB mode,
with the client height for the y flip. COLORREFs (0x00BBGGRR) become
PM's RGB (0x00RRGGBB). BeginPaint sends WM_ERASEBKGND and fills the
PAINTSTRUCT with the update rectangle in Windows coordinates. TextOut
puts the text's top at y (PM's baseline is h - y - the ascender) with
the DC's text colour and, in OPAQUE mode (Windows' default), its
background colour; DrawText draws line by line with WinDrawText
(alignment, DT_SINGLELINE vertical centring, word breaks, `&` mnemonics
as PM's `~`, DT_CALCRECT). Stock objects, solid brushes, pens,
MoveTo/LineTo and Rectangle are there; GetTextMetrics and GetTextExtent
answer from the PS's font. Stage 2 added Ellipse (GpiFullArc), Polygon
and Polyline, PatBlt with the solid raster operations, SetPixel and
GetPixel, IntersectClipRect and ExcludeClipRect, SaveDC and RestoreDC,
the text alignments (SetTextAlign), ExtTextOut, GetCharWidth, GetObject,
the indirect brushes and pens, and fonts (below); USER's InvertRect,
FrameRect and DrawFocusRect. The built-in controls draw with the same
functions from Rust (`gdi::fill`, `gdi::text_at`, `gdi::draw_text_bytes`).

**The display's colours** follow PM's device (docs/PM.md "256
colours"): WIN16 asks PM once per process (DevQueryCaps
CAPS_COLOR_BITCOUNT on a screen PS, `bitmap::display_bits`). In true
colour GetDeviceCaps reports BITSPIXEL 24, NUMCOLORS -1, no palette.
When PM runs at 256 colours (`VIDEO=WxHx256`) a program sees what
Windows 3.1 on a 256-colour palette display reports: BITSPIXEL 8,
PLANES 1, NUMCOLORS 20, SIZEPALETTE 256, NUMRESERVED 20, COLORRES 18 and
RC_PALETTE in RASTERCAPS. Then:

- CreateCompatibleBitmap, CreateDiscardableBitmap, CreateDIBitmap,
  LoadBitmap and CreateBitmap with 8 bits per pixel make 8-bit PM
  bitmaps, whose DDB bits (Get/SetBitmapBits) are indexes into the
  system palette (pels drawn into them keep their colours, as PM's
  memory bitmaps do).
- GetSystemPaletteEntries is PM's hardware palette (GpiQueryRealColors:
  PMMERGE's default palette, black at 0 and white at 255, with realized
  colours in the middle); in true colour it is Windows' 20 static
  colours at the ends of a colour cube. GetNearestColor is
  GpiQueryNearestColor.
- A logical palette (keeping its entries' PC_* flags, which are PM's
  bits too) gets a PM palette (GpiCreatePalette, LCOLF_CONSECRGB) when
  it is first selected; SelectPalette is also GpiSelectPalette on the
  DC's PS, SetPaletteEntries GpiSetPaletteEntries, AnimatePalette
  GpiAnimatePalette; ResizePalette and DeleteObject delete the PM palette
  (deleting the realized one gives the default palette back).
- RealizePalette selects the DC's palette in its PS and calls
  WinRealizePalette for the DC's window: the foreground window's
  colours take hardware entries, others map to what is there; it returns
  the entries mapped (a memory DC's palette maps to what is there). The
  stock DEFAULT_PALETTE is PM's default (no palette).
- PM's WM_REALIZEPALETTE, posted to every queue when the hardware
  palette changed, becomes WM_PALETTECHANGED to each top-level window
  (wParam: the window that realized, when it is the task's); a
  top-level window being activated gets WM_QUERYNEWPALETTE after
  WM_ACTIVATE.

In true colour RealizePalette returns 0 and nothing else changes.
PALETTEINDEX colours are the selected palette's entries in both modes.
W16TEST's palette checks pass in both (run it with and without
`VIDEO=1024x768x256` in CONFIG.SYS).

## Controls, dialogs and menus

**Built-in controls.** BUTTON, STATIC, EDIT, LISTBOX, COMBOBOX (and its
list, COMBOLBOX) and SCROLLBAR are WIN16's own window classes, with
window procedures in Rust (W32USER's `ctl.rs`, `edit.rs`, `listbox.rs`,
`scroll.rs`) that draw Windows 3.1-style controls through its GDI on
the control's DC, not PM controls. Windows programs depend on the
controls' Windows behaviour in detail: their messages (BM_, EM_, LB_,
CB_, the scroll bar calls) and notifications (WM_COMMAND with the code in
lParam's high word: BN_CLICKED, EN_CHANGE, LBN_SELCHANGE, CBN_DROPDOWN...),
WM_CTLCOLOR for colours (the dialog procedure can change a control's),
WM_SETFONT, WM_GETDLGCODE, owner-drawn buttons and list boxes
(WM_DRAWITEM with an HDC, WM_MEASUREITEM), and subclassing. Each
built-in procedure has a 16:16 address of its own (a WIN16 entry below
1000, not exported), so GetWindowLong(GWL_WNDPROC) gives programs a
procedure they can call with CallWindowProc or directly; calls from WIN16
to these addresses (and to DefWindowProc's and DefDlgProc's) go straight
to the Rust code. A control's state is the window's `data`; windows
destroyed while a built-in procedure runs are freed when none runs.

The EDIT control keeps its text in WIN16 (EM_GETHANDLE has no local
block to give): single-line edits scroll sideways, multi-line ones break
lines at CR LF (and at words unless they scroll sideways), with the
window's scroll bars, selection with the mouse and the shift keys,
Ctrl+X/C/V, Shift+Del, Ctrl+Ins and Shift+Ins through PM's clipboard, one
level of undo, password characters, read-only, tab stops, EM_LIMITTEXT.
A combo box is an edit control (CBS_SIMPLE, CBS_DROPDOWN) or a drawn
selection field (CBS_DROPDOWNLIST) with a list box: a child below it, or
a pop-up shown under it while dropped, the mouse captured by the combo
box meanwhile as Windows does. A list box without LBS_NOINTEGRALHEIGHT
shows whole items only: made, or given a font, it gets shorter to a
whole number of items, as Windows' (dialog templates count on it: Open
Watcom's Image Editor has a list that would otherwise cover its OK
button).

**Plain windows and the non-client area.** A child window (or a pop-up
without a caption) with WS_BORDER, WS_DLGFRAME, WS_THICKFRAME or scroll
bars is a `Win32Frame` PM window that draws the border and holds the
client window and the scroll bars, so GetClientRect, the scroll bars and
the border are Windows'. A top-level window's scroll bars are WIN16's
`Win16Sb` windows with PM's frame IDs (FID_VERTSCROLL, FID_HORZSCROLL), so
PM's frame places them. Scroll bars (the SCROLLBAR control and window
scroll bars alike) draw and track in Windows 3.1's style: arrows that
repeat, page areas, the thumb (SB_THUMBTRACK, SB_THUMBPOSITION), a
window bar hidden by an empty range. Child windows go below their
siblings, as Windows creates them (the first control is the top of the Z
order).

**Dialogs** come from Windows dialog templates (RT_DIALOG, or in memory
for the Indirect forms) in dialog units of the system font (a quarter of
its average width, an eighth of its height; GetDialogBaseUnits). The
dialog is a top-level window of the dialog class (#32770, or the
template's) whose procedure is DefDlgProc, which calls the dialog
procedure (DWL_DLGPROC) first; WM_INITDIALOG focuses the first tab stop
when the procedure returns TRUE. DialogBox disables the owner and runs a
message loop with IsDialogMessage until EndDialog. IsDialogMessage does
the dialog manager's keyboard interface from WM_GETDLGCODE: Tab and
Shift+Tab through WS_TABSTOP controls (an edit control's text selected),
arrows within a WS_GROUP group (an auto radio button is checked), Enter
for the focused or the default push button (DM_GETDEFID), Esc for
IDCANCEL, Alt+letter and letter mnemonics (a static's mnemonic focuses
the next control). The default button's thick border follows the focus.

**Menus.** An HMENU is a PM menu window (WC_MENU): menu bars from
CreateMenu or RT_MENU templates become the frame's FID_MENU with SetMenu
(or the class's menu), pop-ups are hidden menu windows hung on their
items (MIS_SUBMENU, with IDs of their own: Windows' pop-up items have
none). PM's menus draw and track themselves, keyboard included (Alt,
F10, mnemonics); their notifications, which PM's frame passes to the
client, become Windows' WM_INITMENU (made from the bar's first
WM_MENUSELECT: PM sends no WM_INITMENU for a menu bar), WM_INITMENUPOPUP (with the pop-up's
HMENU and position), WM_MENUSELECT and WM_COMMAND. "&" mnemonics are PM's
"~". TrackPopupMenu shows a pop-up at a point and returns when it closes.
Owner-drawn items (MF_OWNERDRAW, the "text" argument their data) are
PM's MIS_OWNERDRAW items with that data as their hItem: PM's
WM_MEASUREITEM and WM_DRAWITEM (an OWNERITEM) reach the window as
Windows' (ODT_MENU, the item's ID and data; WM_DRAWITEM with the menu
window's PS lent as an HDC, the item's rectangle from its top, ODS_SELECTED,
ODS_GRAYED, ODS_CHECKED), and the highlight is the program's to draw
(Open Watcom's Dialog Editor draws its Tools menu so; W16TEST checks).
Accelerator tables (RT_ACCELERATOR) are WIN16's: TranslateAccelerator
matches WM_KEYDOWN (FVIRTKEY entries, with the shift states) or WM_CHAR
(ASCII entries) and sends WM_COMMAND with lParam 1 << 16, unless the
command is a grayed item of the window's menu.

**Keys.** PM's WM_CHAR becomes WM_KEYDOWN/UP with Windows' virtual keys
(VK_OEM_ keys for punctuation, from the scan code) or WM_SYSKEYDOWN for
Alt combinations and F10; TranslateMessage posts WM_CHAR (Ctrl+letter is
a control character) or WM_SYSCHAR. A system key's DefWindowProc passes
the key to the top-level PM frame (its menu, Alt+F4); a child window's
other keys go nowhere.

**Resources** are read from the program's NE file when first needed:
LoadString, LoadMenu, LoadAccelerators, the dialog calls, FindResource,
LoadResource (a global block with a copy), LockResource, SizeofResource.
The program's own icons and cursors are rs2's application icon and the
arrow; DrawIcon draws the icon. MessageBox is still PM's WinMessageBox.

## Fonts and system art

Everything a Windows program sees is rs2's own:

- **Fonts.** The system font is rs2's system font (docs/PM.md, Fonts);
  OEM_FIXED_FONT, ANSI_FIXED_FONT and SYSTEM_FIXED_FONT are rs2's
  monospaced face ("System Monospaced"). CreateFont and
  CreateFontIndirect map Windows' face names to rs2's outline faces
  (Courier, Fixedsys and Terminal to Courier; Times, Tms Rmn and Roman
  to Times New Roman; the rest to Helvetica) at the requested height
  (negative: the em, positive: the cell), with bold, italic and
  underline; a font is a PM logical font of the DC (local ID 1) while it
  is selected.
- **Windows' faces.** WIN16 knows the faces Windows 3.1 has (`gdi::FACES`):
  the raster faces System, Fixedsys, Terminal (OEM_CHARSET), MS Sans
  Serif, MS Serif and Courier, and the TrueType faces Arial, Courier New
  and Times New Roman, each drawn with one of rs2's PM faces; Windows
  3.0's and PM's names (Helv, Tms Rmn, Helvetica, Times...) are aliases.
  The symbol faces Wingdings and Marlett (SYMBOL_CHARSET) are drawn with
  the likenesses PM's fonts have among code page 850's graphic
  characters: arrows, bullets, a box, a cross, check marks as `v`
  (`gdi::symbol_glyph`).
  CreateFont remembers the face it matched, which GetTextFace gives back
  ("Helv" is "MS Sans Serif"; an unknown face is the TrueType face of its
  family). GetTextMetrics answers from PM's font metrics: the cell height,
  ascent and descent, the internal leading (the cell above the em), the
  average and widest widths, the weight, the charset and
  tmPitchAndFamily as Windows sets it (the family, TMPF_FIXED_PITCH set
  for a *variable* pitch, TMPF_VECTOR | TMPF_TRUETYPE for TrueType).
- **Font enumeration.** EnumFonts and EnumFontFamilies with no face give
  one font per face; with a face, a TrueType face's four styles (Regular,
  Bold, Italic, Bold Italic: ENUMLOGFONT's full name and style,
  NEWTEXTMETRIC's NTM_ flags, em size and cell height) and a raster
  face's sizes; an unknown face gives nothing. Each font's TEXTMETRIC is
  measured on a memory DC with the font selected, so programs that size
  their layout from enumeration see the metrics their drawing gets. The
  callback's 0 ends the enumeration and is the result. Windows raster
  font files (.FON: NE modules with RT_FONT resources) added with
  AddFontResource are later.
- **Cursors.** The IDC_ cursors are PM's system pointers (rs2's own
  art): IDC_ARROW the arrow, IDC_IBEAM the text pointer, IDC_WAIT the
  clock, the IDC_SIZE* the sizing pointers. A program's own cursors
  (RT_GROUP_CURSOR resources, CreateCursor) become PM pointers when
  SetCursor first shows them (their AND mask over their image, the hot
  spot from the bottom); SetCursor returns the previous cursor.
- **Icons and bitmaps.** IDI_APPLICATION and the message box icons are
  rs2's; the OBM_ bitmaps the controls use (check boxes, radio buttons,
  scroll bar arrows, combo box buttons) are drawn by WIN16's own code.
- **System colours.** GetSysColor answers Windows 3.1's default scheme
  (stage 2 can follow PM's scheme instead).

## Common dialogs, printing, DDE and the clipboard (stage 3)

### COMMDLG

W32USER's `comdlg.rs` (WIN16's facade, which converts the structures:
`userland/win16/src/commdlg.rs`). COMMDLG's imports go to WIN16 (6000 +
the ordinal). Each common dialog is a WIN16 dialog made from a template
built in Rust (dialog units of the system font, laid out like Windows
3.1's) whose controls have Windows' IDs from `dlgs.h` (edt1, lst1, cmb1,
chx1, rad1, psh1, stc1...), so a program's own template
(`*_ENABLETEMPLATE` from its resources, `*_ENABLETEMPLATEHANDLE` from a
global block) works with the dialog procedure here, as it does with
Windows'. That procedure is WIN16 entry 11 (a 16:16 address like the
built-in controls'); DefDlgProc calls it as any dialog procedure. A
program's hook gets every message first: WM_INITDIALOG with its
structure as lParam (after the dialog has been filled in), and returning
TRUE keeps the default handling from running. CommDlgExtendedError
answers the cderr.h codes (CDERR_STRUCTSIZE, FNERR_BUFFERTOOSMALL with
the size needed in the buffer, PDERR_NODEFAULTPRN...).

- **Open and Save As** (GetOpenFileName, GetSaveFileName): the file
  list of the filter's patterns (several, `*.cmd;*.bat`), the
  directory list as Windows 3.1 draws it (the path's parts, then the
  subdirectories, indented), drives with their volume labels, the
  filters, a typed pattern or directory changing the lists, Enter in the
  directory list opening it. OK checks the name as the flags ask
  (OFN_FILEMUSTEXIST, OFN_PATHMUSTEXIST, OFN_CREATEPROMPT,
  OFN_OVERWRITEPROMPT, OFN_NOREADONLYRETURN), adds lpstrDefExt, sends
  the hook FILEOKSTRING, and fills lpstrFile, nFileOffset,
  nFileExtension, lpstrFileTitle, nFilterIndex and the flags. The
  current directory follows the dialog unless OFN_NOCHANGEDIR. Names are
  lower case, as on Windows 3.1's FAT drives.
- **Color** (ChooseColor): the 48 basic colours and 16 custom colours
  as owner-drawn buttons (keyboard and mouse), "Define Custom Colors"
  opening the right half (CC_FULLOPEN: open at once): the hue and
  saturation spectrum and the luminosity bar (clicked), the colour,
  Hue/Sat/Lum and Red/Green/Blue in Windows' 0-240 and 0-255 scales,
  Add to Custom Colors.
- **Font** (ChooseFont): faces (Arial, Courier New, Times New Roman, MS
  Sans Serif, System, Fixedsys: the names CreateFont maps to rs2's
  fonts), styles, sizes, strikeout and underline, the 16 colours
  (CF_EFFECTS), a sample in the font; CF_INITTOLOGFONTSTRUCT,
  CF_USESTYLE, CF_LIMITSIZE, CF_FIXEDPITCHONLY, WM_CHOOSEFONT_GETLOGFONT;
  the LOGFONT, iPointSize, rgbColors and nFontType come back.
- **Print and Print Setup** (PrintDlg): the printers are rs2's
  queues (below). Print has the range (all, selection, pages with
  their check), copies, collate and print to file, and Setup... ; Print
  Setup the default or a specific printer, orientation, paper size,
  and Options..., which shows rs2's PostScript driver's job properties
  dialog (DevPostDeviceModes). hDevMode (a Windows 3.1 DEVMODE:
  orientation, paper, copies) and hDevNames (driver, device, port) are
  made or updated; PD_RETURNDC/PD_RETURNIC make the DC, PD_RETURNDEFAULT
  answers without a dialog.
- **Find and Replace** (FindText, ReplaceText): modeless; each button
  sends the owner FINDMSGSTRING ("commdlg_FindReplace", registered) with
  the FINDREPLACE's flags (FR_FINDNEXT, FR_REPLACE, FR_REPLACEALL,
  FR_DIALOGTERM, FR_DOWN, FR_MATCHCASE, FR_WHOLEWORD) and the texts.
  The program's loop calls IsDialogMessage for it, as on Windows.

### Printing

W32USER's `print.rs`, on docs/PRINTING.md's spooler and
PostScript driver.

- **The printers are the spooler's queues.** A Windows printer's device
  name is the queue's description, its driver the queue's (PSCRIPT),
  its port the queue's name and a colon (`PSPRINT:`). WIN.INI is not a
  file: GetProfileString answers `[windows] device=` (the default queue:
  `PostScript Printer,PSCRIPT,PSPRINT:`), `[devices]` and
  `[PrinterPorts]` from the queues, which is how Windows 3.x programs
  find printers.
- **CreateDC** with a printer's driver, device or port is a queued PM
  DC (DevOpenDC OD_QUEUED, PM_Q_RAW: the driver writes the PostScript
  and the spooler sends it as it is, as Windows spools its drivers'
  output) with a presentation space in device pels; **CreateIC** an
  OD_INFO DC that answers queries. A DEVMODE in lpInitData (orientation,
  paper size, copies) changes the queue's job properties for the DC.
  GDI draws on the PS as on a window's, y flipped by the page height
  (the printable page: Letter is 2550 x 3300 pels at 300 dpi); the
  fixed mapping modes (MM_LOENGLISH...) are at 300 dpi; the system
  font, which printers do not have, is Helvetica 10 points (the fixed
  ones Courier). CreateDC("DISPLAY") is a memory DC (W32USER's bitmap.rs). DeleteDC
  closes the PM DC (a document still open is abandoned).
- **Jobs**: StartDoc (DOCINFO's name) or Escape(STARTDOC) is
  DEVESC_STARTDOC; EndPage, Escape(NEWFRAME) and NEXTBAND's last band
  are DEVESC_NEWFRAME; EndDoc and Escape(ENDDOC) DEVESC_ENDDOC (the job
  is queued); AbortDoc and Escape(ABORTDOC) DEVESC_ABORTDOC. The abort
  procedure (SetAbortProc, Escape(SETABORTPROC)) is called at each page
  and stops the job when it returns FALSE (SP_APPABORT); QueryAbort
  calls it. Other escapes: QUERYESCSUPPORT, GETPHYSPAGESIZE,
  GETPRINTINGOFFSET, GETSCALINGFACTOR, SETCOPYCOUNT, GETTECHNOLOGY
  ("PostScript"), FLUSHOUTPUT, DRAFTMODE, SETLINECAP/JOIN/MITERLIMIT,
  EPSPRINTING, and PASSTHROUGH and POSTSCRIPT_DATA (PostScript into the
  job as it is: DEVESC_RAWDATA).
- **GetDeviceCaps** of a printer: DT_RASPRINTER, 300 dpi (LOGPIXELSX/Y,
  ASPECTX/Y), the page in pels and millimetres, 8 colours, the curve,
  line, polygon, text and raster capabilities.

The PostScript can be looked at on the host: the default queue prints
to `C:\SPOOL\OUTPUT\JOBnnnnn.PS`, so `--init "CMD.EXE /K RS2\PRINT16.EXE
& PING -c 15 127.0.0.1 & TYPE C:\SPOOL\OUTPUT\JOB00001.PS"` puts it in
the serial log, and Ghostscript renders it (`gs -sDEVICE=png16m`);
`PRNTEST SETPORT` sends it to a host LPR listener instead
(docs/PRINTING.md).

### DDE and DDEML

`userland/win16/src/dde.rs`, `ddeml.rs`. Each Windows task is a process
of its own, so DDE between two of them crosses processes:

- **Windows of other tasks** are proxy HWNDs (0x1004 and up, below the
  task's own handles) for their PM client windows. SendMessage and
  PostMessage to a proxy send the message to that PM window as PM
  message `W16X | msg` (0x20000) with the sender's PM window in mp1
  when wParam is a window (the DDE messages) and lParam in mp2; the
  receiving WIN16 turns it back into the Windows message with a proxy of
  the sender. SendMessage(0xFFFF, ...) (WM_DDE_INITIATE) goes to the
  task's top-level windows and every other task's (their `Win16Wnd`
  client windows); IsWindow knows proxies.
- **Global atoms** (GlobalAddAtom, the atoms in DDE messages) are PM's
  system atom table, the same numbers in every process.
- **GMEM_DDESHARE blocks** are giveable shared memory: tiled, so a
  block's selector is the same in every process it is given to.
  WM_DDE_DATA's, WM_DDE_POKE's and WM_DDE_ADVISE's block (lParam's low
  word) and WM_DDE_EXECUTE's commands (high word) are given to the
  receiver (DosGiveSharedMem), which adopts them as its own global
  blocks (GlobalLock, GlobalFree work). A block's size goes with it in
  its last 8 bytes, beyond the size ("W16S" and the size): the receiver
  saw only the 64 KB memory object before, and DdeGetData gave Open
  Watcom's Dialog Editor 65532 bytes for the Resource Editor's 25.
  GlobalFree clears the caller's saved DS and ES when they hold the
  freed selector, as Windows does.
- **PM programs' DDE servers**: a Windows task's WM_DDE_INITIATE also
  goes to PM's DDE (WinDdeInitiate with the atoms' names). A PM server's
  WM_DDE_INITIATEACK, WM_DDE_DATA, WM_DDE_ACK and WM_DDE_TERMINATE come
  to the Windows client as Windows' messages (DDESTRUCTs become
  GMEM_DDESHARE blocks and atoms), and the client's REQUEST, POKE,
  EXECUTE, ADVISE, UNADVISE, ACK and TERMINATE become DDESTRUCTs
  (WinDdePostMsg).
- **PM programs' DDE clients** reach Windows servers the other way
  round: PM's WM_DDE_INITIATE (WinDdeInitiate sends it to every
  top-level window; W32USER asks WIN16 for it, `initiate_from_pm`)
  becomes Windows' WM_DDE_INITIATE with atoms of the names and a proxy
  of the client (not one from a Windows task or a Win32 program: those
  send Windows' own); the server's WM_DDE_ACK in answer becomes
  WinDdeRespond; the client's REQUEST, POKE, EXECUTE, ADVISE, UNADVISE,
  ACK and TERMINATE DDESTRUCTs become Windows' messages with
  GMEM_DDESHARE blocks (a refused poke's or advise's freed for the
  server, an execute's when its ACK names it), and the server's
  WM_DDE_DATA, ACK and TERMINATE DDESTRUCTs (a released data block freed
  once the client has it, or once it acknowledges it when asked to).
  `RS2\PMXTEST.EXE DDEW16` checks it with DDESRV16.
- **DDEML** is built on these messages, as Windows' DDEML.DLL is, so
  DDEML programs talk to programs that use the messages: an instance's
  hidden window answers WM_DDE_INITIATE for its services
  (DdeNameService, XTYP_CONNECT, XTYP_CONNECT_CONFIRM); each
  conversation has a window; DdeClientTransaction does XTYP_REQUEST,
  POKE, EXECUTE, ADVSTART (XTYPF_NODATA, XTYPF_ACKREQ) and ADVSTOP,
  waiting in a message loop of its own (or TIMEOUT_ASYNC, completed with
  XTYP_XACT_COMPLETE); DdePostAdvise runs XTYP_ADVREQ for the advise
  loops; XTYP_ADVDATA, XTYP_DISCONNECT; string handles are global atoms
  (DdeCreateStringHandle, DdeQueryString, DdeCmpStringHandles), data
  handles global blocks (DdeCreateDataHandle, DdeAddData, DdeGetData,
  DdeAccessData); DdeConnectList, DdeQueryConvInfo, DdeSetUserHandle,
  DdeGetLastError.
- **Held callbacks.** DdeEnableCallback(EC_DISABLE) of a conversation
  (its server's XTYP_ADVREQs too: DdePostAdvise holds them in its
  queue; dwData1 counts down those of the call still to come)
  (or, with no conversation, all of the instance's and those it makes),
  or a callback answering CBR_BLOCK, holds the conversation's messages
  that would call its callback: a server's requests, pokes, executes
  and advises, a client's advise data and asynchronous answers (not the
  answer a synchronous transaction waits for). EC_ENABLEALL runs them in
  order from the message loop (DDEML's message 0x3EC to the
  conversation's window), EC_ENABLEONE one of them before holding again,
  EC_QUERYWAITING says whether any are held; DdeQueryConvInfo shows
  ST_BLOCKED, and with an asynchronous transaction's ID that
  transaction's type, format and item (DMLERR_UNFOUND_QUEUE_ID for none
  such). DdeAbandonTransaction forgets an asynchronous transaction
  (all of a conversation's, or an instance's): no XTYP_XACT_COMPLETE,
  and its late answer is taken and let go. W16TEST checks them between
  its instances; DDESRV16's `[block]` has its next request's callback
  answer CBR_BLOCK (DDECLI32 16 checks it from a Win32 client).
- **Monitors and registrations across tasks.** Windows' DDEML is one DLL
  all tasks share, so a monitor (DdeInitialize with APPCLASS_MONITOR and
  MF_ flags: Open Watcom's DDE Spy) sees every task's DDE, and
  DdeNameService's XTYP_REGISTER (XTYP_UNREGISTER, also from
  DdeUninitialize) reaches every instance. Here each task has its own,
  so they share a list: a named shared memory block
  (`\SHAREMEM\WIN16\DDEML`) holds every task's instances (the PM window
  of each instance's window and its afCmd; a slot whose window is gone
  is free). A task with something to report makes the MON*STRUCT only
  when a monitor asked for it and posts it to each such monitor's
  window in a giveable block (DDEML's own message 0x3EF; after the
  structure the sender's process, the mask of string atoms the monitor
  holds (a message: its hwndTo's PM window), wParam's PM window, and for
  a message the mask of lParam's words that are atoms it holds:
  WM_DDE_INITIATE's application and topic, an item); the monitor's
  task makes it a data handle and calls the callback with XTYP_MONITOR
  and the MF_ flag in dwData2. The same way, 0x3EE carries
  XTYP_REGISTER and XTYP_UNREGISTER (the service and the
  instance-specific name `NAME(0xHHHHHHHH)`) to the other instances,
  which call their callbacks unless CBF_SKIP_(UN)REGISTRATIONS; monitors
  get them as MF_CALLBACKS. What is reported: MF_HSZ_INFO
  (DdeCreateStringHandle, DdeKeepStringHandle, DdeFreeStringHandle),
  MF_SENDMSGS and MF_POSTMSGS (each WM_DDE_* message a task sends or
  posts, DDEML's or the program's own), MF_CALLBACKS (each callback of a
  non-monitor instance, with its result), MF_ERRORS (each error an
  instance gets), MF_CONV and MF_LINKS (conversations and advise loops
  made and ended: told by the client's DDEML, which knows both handles,
  a server conversation's handle being its window's PM window; by the
  server's when the client is no DDEML client, its PM window standing
  for the client's handle; DDEML's windows have the PM window ID
  0xDDE1, which every task can query). A monitor's data handle lives in
  its task's DGROUP (its local heap): Open Watcom's `ddeml.h` declares
  DdeAccessData near (`PBYTE`), so DDE Spy reads the structure at the
  returned offset in its own DS; with the data in the DGROUP that works,
  and far callers are not affected. (On Windows the near pointer would
  have read the wrong memory.) W16TEST checks a monitor of its own
  instances and of DDESRV16's in another task. Win32 programs' DDEML
  (W32USER) is in the same list and speaks the same messages, so
  registrations and monitors reach across both (docs/WIN32.md); PM's
  PMDDEML joins the list too (docs/PM.md). W16TEST checks a Win32
  program's (DDESRV32's) registrations and callbacks reaching its
  instance and monitor, as it does DDESRV16's.

### The clipboard

`userland/win16/src/clip.rs`, on PM's clipboard (shared with every PM
program): CF_TEXT and CF_OEMTEXT are PM's CF_TEXT; CF_DIB is kept as it
is and also given to PM programs as a PM bitmap (a Windows DIB is an
OS/2 2.0 bitmap with a 40-byte header), and a PM bitmap is a 24-bit DIB
for Windows programs; CF_BITMAP is a GDI bitmap (W32USER's), a PM bitmap
with its picture for PM; CF_METAFILEPICT keeps the METAFILEPICT and its
metafile's bits; registered formats (RegisterClipboardFormat) are global
atoms, the same numbers PM programs get for the names; Windows' other
formats are PM formats named "Win16 format n". Data other than text
keeps its exact size. Delayed rendering is PM's: the owner (the window
that opened the clipboard when it was emptied) gets WM_RENDERFORMAT,
WM_RENDERALLFORMATS and WM_DESTROYCLIPBOARD, the viewer
WM_DRAWCLIPBOARD (PM has one viewer: SetClipboardViewer replaces it,
ChangeClipboardChain removes it).

### Windows Help

Windows programs' help files (WinHelp's `.HLP`, Windows 3.0 and 3.1)
show in the help manager's window, which reads them by converting them
into IPF help libraries (`crates/winhlp`): every topic
becomes a panel (`res` = its number + 1), the contents topic and the
topics it leads to the table of contents, K keywords the index; fonts,
bold/italic/underline, colours, indents, tab stops, tables, jumps
(links), popups (the footnote window), the Jump/Popup macros into the
same file, and the pictures (SHG/MRB bitmaps with their hotspots,
metafiles drawn into bitmaps) are kept. Not done: other macros
(buttons, BrowseButtons...), jumps into other files (plain text),
secondary windows, the non-scrolling region's own look, A-keywords,
WinHelp 4 files. `VIEW FILE.HLP` shows one; the crate's `hlp2ipf` and
`render` examples convert one on the host.

The help manager converts a topic at a time (`winhlp::open`): opening a
file reads only its directory, `|SYSTEM`, `|FONT`, the phrases, the
lookup trees and, once, the topic headers, and makes an outline, an IPF
library with every panel's heading and index entries but no text; the
file stays open, and when a panel is shown its topic's records are read
(`|TOPIC` blocks decompressed as needed) and compiled into a library of
that panel alone, its links numbered as the outline's panels (ipf's
`Compiler::number_links`). The last eight are kept, and a window keeps
its own while it shows it. Delphi 7's D7REF.HLP (18 MB) opens into a
1 MB outline with a peak of about 13 MB on the host (converting all of
it took 100 MB besides the file); in the VM, WINHELP shows Delphi 7's
F1 topic from it allocating 24 MB in all. The help manager's Search finds words
of the titles only in a Windows help file (WinHelp 3 has no full-text
search either; its Search is the index). `hlp2ipf` with `HLP_LAZY=word`
in the environment measures this way.

![A Windows help file in VIEW: a See Also popup](images/rs2-winhelp-view-popup.png)

WinHelp(hwnd, file, command, data) (`winhelp.rs`) goes to rs2's
WINHELP.EXE (`userland/winhelp`), a program of its own as on Windows:
WinHelp finds its window by class (`MS_WINHELP`), starting
`\OS2\WINHELP.EXE` when there is none (a `WINHELP.EXE` in the Windows
directory or along the PATH comes first), and writes the request into
its named shared memory (the file as a full path, the command, its
number or string, the caller's frame) under a named mutex. WINHELP.EXE
shows one file at a time, as Windows' does, opening files on a thread of
its own (DELPHI.HLP, 4 MB, takes about 20 s under QEMU's emulation;
programs asking for help do not wait); it ends when its window is closed
or every program that asked for help said HELP_QUIT. The help manager's
`Rs2WinHelp` (HELPMGR.201) carries the command out: HELP_CONTEXT (and
HELP_CONTEXTPOPUP) by `[MAP]` number, HELP_CONTENTS and HELP_SETCONTENTS,
HELP_KEY and HELP_MULTIKEY (one topic: shown; else the index),
HELP_PARTIALKEY, HELP_COMMAND's JumpId/JI, JumpContext/JC, their popups,
JumpContents/Contents and Search(), HELP_HELPONHELP; Borland's MULTIHLP
search (1004h) looks the keyword up in the help file's `.HDX` index
(next to it: `Borland Help Data File`, the help files, and records of
keyword, context string, title and file number). Windows programs get F1
as a key (PM's F1 accelerator, which makes it WM_HELP, is declined for
WIN16's windows).

Win32 programs' WinHelpA and WinHelpW (W32USER's `winhelp.rs`) hand
WINHELP.EXE the same requests, with Win32's: HELP_FINDER, the Help
Topics window, and HELP_CONTEXTMENU / HELP_WM_HELP (a control's popup by
its ID). WinHelp 4 files (Windows 95 on) need more than WinHelp 3's:

- **Help Topics** (HELP_FINDER): WINHELP.EXE's own window (`topics.rs`),
  the help file's contents file (`.CNT`) and the files it includes
  (`:Include`: more `.CNT`, `.TOC`, Borland's `.OHC`, ...) as a list of
  books (`+`, `-`) and topics: Enter or a double click opens a book or
  shows a topic (JumpId in the topic's own file: `title=context@file`, or
  the `:Base` file).
- **Keywords across files**: KLink and ALink search the help file and
  those its contents file names with `:Link`, for K keywords
  (`|KWBTREE`) or A keywords (`|AWBTREE`, which the converter now keeps
  too); WINHELP.EXE reads only each file's keyword tree, once. The first
  file with the keyword shows it (an A keyword through HELPMGR's own
  command 7001h). IfThenElse/IE, IfThen/IF (with ALink's and KLink's
  TEST type as the condition) and JumpKeyword/JK are carried out there
  too: Delphi 7's F1 is `IE(AL("word",4), "AL(\"word\",3)",
  "JK(\"d7.hlp\",\"word\")")`.

Not done: Help Topics' Index and Find tabs (the help window's own
Index serves), the Topics Found list for a keyword in several topics
(the first shows).

### What stage 3 leaves

Multiple selection in the Open dialog (OFN_ALLOWMULTISELECT), the
LBSELCHSTRING, SHAREVISTRING and HELPMSGSTRING messages, Print to File
(the job goes to the printer's port), the printer driver's own entries
(ExtDeviceMode, DeviceMode, DeviceCapabilities: there is no PSCRIPT.DRV
module to load), WriteProfileString of `[windows] device=` (changing the
default printer), a PM DDE client talking to a Windows server, metafiles drawn from CF_METAFILEPICT for PM programs, SHELL's drag and drop, and the messages with
pointers that cross tasks (WM_SETTEXT, WM_GETTEXT to another task's
window).

## Real programs

The test programs above are rs2's own. Real Windows 3.x programs (all
under `work/win16apps`, never in the repository) need much more of
Windows; what they needed, in the order they asked for it:

- **Imports WIN16 does not have.** Every function of KERNEL, USER, GDI,
  KEYBOARD, SOUND, TOOLHELP, VER, LZEXPAND, SHELL, MMSYSTEM, COMMDLG and
  DDEML with a prototype in Open Watcom's headers has an entry: the ones
  not implemented are generated stubs (`src/stubs.rs`,
  `tools/scripts/gen_win16_exports.py` takes the argument sizes from the
  prototypes) that say `WIN16: not implemented: GDI.34 BITBLT` on the
  serial port once and return 0. An import with no entry at all (an
  undocumented ordinal) loads as Windows loads it: the call, if it ever
  comes, shows "Call to Undefined Dynalink" and ends the program.
- **Huge blocks** (GlobalAlloc over 64 KB) take consecutive tiles, a
  selector each (`__AHINCR` 8 apart); as on Windows, each selector's
  limit reaches the end of the block, so 386 code can address all of it
  with 32-bit offsets from the first (Borland's installer's Quantum
  decompressor keeps its 256 KB window so). With 64 KB limits it faulted
  on real processors and VMware; QEMU's emulated processor does not
  check segment limits there, so such bugs only show on real hardware.
- **32-bit registers** keep their upper halves across the INTs and
  faults WIN16 handles (its handler sees 16-bit registers; the kernel
  keeps the rest for the return).
- **Faults** in a Windows program's 16-bit code go to WIN16 (the
  kernel reflects protection faults, divide errors, invalid
  instructions, stack faults and the page faults nothing resolves, such
  as a write to a code segment's pages). The ones it cannot fix (it
  fixes a load of an invalid selector into DS or ES, and TOOLHELP's
  debugger IRETs) show Windows 3.1's "Application Error" box, `NAME
  caused a General Protection Fault in module MODULE.EXE at 0001:0234`
  (a Divide by Zero, an Invalid Instruction, a Stack Fault; the
  segment's number in its module and the offset; a page fault is the
  protection fault Windows' segments would have raised), and end the
  program when it is closed; the same line goes to the serial port. A
  program never just disappears; the line is also written to the
  program's standard error (the command prompt it was started from).
- **WinExec failures** are said too, though Windows says nothing:
  setup programs that only start the next program and end (Borland's
  SETUP and INSTALL) would otherwise end without a word. When the
  program cannot be started, or a Windows program ends before it gets
  to InitTask, a line such as `WIN16: SETUP WinExec
  D:\INSTALL\DISK1\INSTALL.EXE: cannot start it: SYS0002: ...` (the
  system's message, the module that failed to load) or `... it ended
  before it started (termination 1, result 255)` goes to the caller's
  standard error and the serial port. W16TEST checks the error WinExec
  returns for a file that is no program (11).
  PMXTEST checks it with `HELLO16 GPF` started as the Workplace Shell
  starts programs. A program the shell cannot start at all (a missing
  file or DLL) gets the shell's "Cannot start the program" box with the
  system's message for the error.
- **Windows DLLs** of the program's own (WNDHOOKS.DLL, CTL3D...): the
  loader finds them in the program's directory first, gives each process
  its own copy of their data (each Windows task is a process here) and
  runs LibEntry with Windows' registers (DI the instance, CX the heap
  size); their exported procedures start with `mov ax, DGROUP` as
  Windows' loader patches them. LoadLibrary, FreeLibrary,
  GetModuleHandle, GetProcAddress (16:16 addresses) and the resource
  calls work on them (`module.rs`). Their segments have selectors below
  8000h, as on Windows (the loader puts them at 128-256 MB of the
  shared arena: `vm::reserve_win16`), so the instance handle LibEntry
  gets is the one LoadLibrary returns and programs may compare
  selectors as signed numbers. DLLs may import each other (the loader
  lays out a DLL's segments and exports before loading its imports, and
  resolves an import of a DLL still loading from those). A DLL whose
  file was written since it was loaded (Delphi's rebuilt COMPLIB.DCL) is
  loaded anew.
- **Bitmaps** (W32USER's `bitmap.rs`): memory DCs are PM memory presentation
  spaces, HBITMAPs PM bitmaps (1 bit per pixel, or the display's 24 or
  8: "The display's colours" above), BitBlt and
  StretchBlt PM's GpiBitBlt with Windows' ROP3 codes, monochrome
  conversions in Windows' colours; DDB bits (SetBitmapBits, CreateBitmap),
  DIBs (CreateDIBitmap, Get/SetDIBits, SetDIBitsToDevice, StretchDIBits:
  Windows' BITMAPINFO is PM's; 1, 4, 8 and 24 bits with their colour
  tables), LoadBitmap, palettes. **Brushes** that are not solid are PM
  bitmap patterns (`gdi::set_area`): hatched brushes (CreateHatchBrush,
  BS_HATCHED: the hatch in the brush's colour, the gaps in the
  background colour, or left alone in TRANSPARENT mode), pattern brushes
  of a monochrome bitmap (1 bits the background colour, 0 bits the text
  colour, as Windows draws them) or a colour one, and DIB pattern
  brushes, aligned with the DC's origin in every fill (FillRect,
  Rectangle, RoundRect, Ellipse, Polygon, the region calls, PatBlt and
  BitBlt's ROPs with a pattern). PatBlt's ROPs other than PATCOPY with a
  solid brush, BLACKNESS, WHITENESS and DSTINVERT are PM's GpiBitBlt
  with the brush as its pattern (PATINVERT XORs, it does not invert).
  **Regions** (W32USER's `region.rs`) are rectangle lists: rectangles, ellipses,
  polygons, round rectangles, CombineRgn's five modes, FillRgn,
  PaintRgn, FrameRgn (what is not in the region moved by the frame's
  width and height), InvertRgn; SelectClipRgn makes a PM clip region
  (GetClipBox gives its type, OffsetClipRgn moves it), and
  InvalidateRgn/ValidateRgn add or take the region's rectangles to or
  from the window's update area. **Mapping modes** (MM_TEXT, the fixed
  ones at the display's 96 dpi with y up, MM_ISOTROPIC keeping units
  square, MM_ANISOTROPIC) and the window/viewport origins and extents
  transform every coordinate GDI takes (GetPixel's too).
- **Icons and cursors** (W32USER's `icon.rs`) from RT_GROUP_ICON/RT_ICON and
  RT_GROUP_CURSOR/RT_CURSOR, CreateIcon, CreateCursor, ExtractIcon,
  DrawIcon (mask and image), SetCursor (PM pointers made from them).
- **MDI** (W32USER's `mdi.rs`): MDI children are PM frame windows inside the
  MDICLIENT's PM window (PM maximizes a frame inside another window to
  that window and minimizes it to an icon at its bottom). A maximized
  child is Windows': its client area covers the MDI client (its border
  and title bar outside), the frame's menu bar gets the child's system
  menu (a pop-up of Windows' SC_ commands) at its start and a restore
  button at its end (owner-drawn items WIN16 draws; their WM_COMMANDs go
  to the child as WM_SYSCOMMAND through DefFrameProc), and the frame's
  title is "Frame - [Child]" (DefFrameProc's WM_SETTEXT keeps the
  frame's own part). Activating or creating another child while one is
  maximized maximizes it; when the maximized child is destroyed the next
  one is. The children's title bar buttons send WM_SYSCOMMAND, which
  DefMDIChildProc carries out. WM_MDITILE (MDITILE_HORIZONTAL,
  MDITILE_SKIPDISABLED) and WM_MDICASCADE restore a maximized child and
  leave the icons' row free; WM_MDIICONARRANGE and ArrangeIconicWindows
  line the icons up; WM_MDISETMENU moves a maximized child's items to
  the new menu bar.
- **Windows DLLs, more**: GetModuleUsage counts a DLL the program was
  loaded with as one user plus each LoadLibrary; FreeLibrary and
  FreeModule never unload such a DLL, and the last FreeLibrary of one
  loaded with LoadLibrary calls its WEP (WEP_FREE_DLL) first.
- **KERNEL**: the selector functions (AllocSelector, AllocCStoDSAlias,
  PrestoChangoSelector, SetSelectorBase...: RS2API 421), Catch/Throw,
  atoms (local, and PM's system atom table for global atoms and
  registered messages), window properties, `.INI` files (`profile.rs`,
  in `C:\WINDOWS`), WinExec, hmemcpy, _hread, IsBadReadPtr, GetDriveType,
  INT 21h find first/next, INT 25h/26h; WIN87EM's __FPMATH; TOOLHELP's
  registration calls; VER (version resources); LZEXPAND (SZDD files).
- **Messages Windows sends in its own order**: none before WM_NCCREATE;
  a window created hidden gets WM_SIZE and WM_MOVE when first shown;
  thunk16 returns a segment register the call freed as 0 (GlobalFree of
  the block ES points at).
- **COMPOBJ/OLE2**: CoGetMalloc's task allocator (an IMalloc whose
  methods are WIN16 entries), CoInitialize, OleInitialize, IsEqualGUID;
  the rest of OLE 2 are stubs returning E_FAIL.
- **The BIOS data area**: selector 40h (and KERNEL's `__0040H`) is a
  page with BIOS-like contents and a tick count the kernel updates
  (Windows programs only), one for all of them as on Windows and
  writable (setup programs keep the floppy motor on through 40:40); the kernel accepts a DS or ES with any
  RPL on a ring 3 descriptor, as Windows' selector values sometimes have.
- **DDEML and COMMDLG** are WIN16's own (stage 3, above): PFE's Open
  and Print dialogs (its own templates, owner-drawn file lists) open
  files and print them (through rs2's spooler; checked as far as a host
  LPR listener and Ghostscript).

### Compatibility

| Program | Version | Built with | Status | Notes |
|---------|---------|------------|--------|-------|
| Watcom samples GENERIC, WATZEE, SHOOTGAL, ALARM, LIFE, EDIT, ICONVIEW (MDI), TESTCTL | Open Watcom 2 | C | works | |
| Calmira | 2.2 | Delphi 1 | works | The desktop, the Computer window, Tip of the Day; GPL |
| Programmer's File Editor (PFE) | 1.01 (16-bit) | C | works | MDI editor; File Open and Print (its own COMMDLG templates) work |
| GNU Chess | 3.21 | C | works | CICA Dec 1993 |
| KLOTZ, BoxWorld, Columns, Hextris, Mines | | C, Borland Pascal | works | CICA Dec 1993 |
| WinTrek | | C | works | Its DLL's hInstance compared signed: DLL selectors are below 8000h |
| Euchre, Cribbage | | OWL | works | Window hooks |
| Magic, WinCode, PEGIF, WinPong, FSR | | | works | CICA Dec 1993 |
| Multipad | Windows 3.1 SDK sample | C | works | MDI: its first document maximized in the frame's menu bar, typing, File/New, Window/Tile (CICA Dec 1993, PROGRAMR) |
| WinASCII | 1.0 | C | works | Character tables in the faces it enumerates |
| ProShape | 1.1 | Windows 2.x | starts | Its menus (2.x templates, ChangeMenu) with the enumerated fonts |
| Astronomy Clock, Icon Magic, Notebook, MegaEdit, ColorView | | | start | CICA Dec 1993; not checked in depth |
| ANSIKEY | | Visual Basic 1 | not tried again | Needs VBRUN100.DLL, which works ("Games") |
| Neko | | | starts | Not checked in depth |
| Jewels | | | works | With its sound ("Games") |
| Hyperoid | | C | partly | Draws its own title bar with GetWindowDC: lands in the client area |
| LIFEAPP | | | partly | Loading a snapshot fails (current directory) |
| **Delphi** | 1.0 | Delphi 1 | **works** | Installs from its CD with its own installer; designs, edits properties, compiles and runs programs; the integrated debugger stops at breakpoints, steps and runs on; Help and F1 (below) |
| Delphi 1.01 patch | 1.01 | DOS (RTPatch) | works | PATCH.EXE from the RAD Pack CD in a DOS session; the patched Delphi compiles and runs programs |
| RAD Pack setup | 1995 | Delphi 1 | works | The CD's launcher and the four installers it starts (below) |
| **Resource Workshop** | 4.5 | C++ (OWL) | **works** | Opens a resource script, edits a dialog (a control placed from its tool palette), saves the script |
| **Visual Solutions Pack** | 1.0 | VBX | **works** | Its installer (BWCC dialogs); a VBX installed into Delphi's palette, on a form, in a compiled program |
| Turbo Debugger for Windows | 4.6 | | starts | Stops in its display DLL at the VGA's ports; needs TDDEBUG.386 (below) |

### Delphi 1.0

**Installing it from its CD.** Delphi's own installer runs on WIN16:
with the CD in the drive (the user's own copy; in QEMU `--virtio-cd
delphi_1.iso`, drive D: on a system disk; the CD's own letter, E: or
later, when there is a second partition) start `INSTALL\SETUP.EXE` on
it from a command prompt or by double-clicking it in the Drives folder;
`INSTALL\DISK1\SETUP.EXE` is the same program as
`INSTALL\DISK1\INSTALL.EXE` and works as well. It is Borland's installer:
SETUP starts `DISK1\INSTALL.EXE` (the "Borland Install Loader"), which
expands INSTRUN.EXE and BAMGR16.DLL with LZEXPAND into
`C:\WINDOWS\TEMP` and starts INSTRUN; INSTRUN unpacks its helper DLLs
from INSTXTRA.PAK (Quantum compression, its own code), loads its script
engine (BAENG16.DLL) and runs the compiled install script, the `INSTALL`
resource of type `SCR`. The pages: Complete, Minimum or Custom, the
directories (`C:\DELPHI`, `C:\RPTSMITH`, `C:\IBLOCAL`, `C:\DBD`), the
database engine's (`C:\IDAPI`), then Install: the dashboard screen
reads the fifteen "diskettes" of `INSTALL\DISK1`..`DISK15` (a few
minutes), configures the Borland Database Engine (IDAPINST.DLL writes
IDAPI.CFG for the country and code page), registers Delphi's file types
and merges OLE2.REG into the registration database, offers to add
`C:\IBLOCAL\BIN;C:\IDAPI` to AUTOEXEC.BAT's PATH (harmless here), makes a
Delphi group with Program Manager and ends with "Delphi is now
installed". What it writes: the program trees, `C:\WINDOWS\SYSTEM`
(BWCC, the VBXs, and the Microsoft redistributables on the CD: OLE 2,
CTL3D, ODBC; WIN16's own COMPOBJ, OLE2, STORAGE... are used, not those
files), WIN.INI ([IDAPI], [Borland Language Drivers], [Interbase],
[Extensions]...), DELPHI.INI, RPTSMITH.INI, ODBC.INI, PROGMAN.INI and
REG.DAT. The installed Delphi then starts from `C:\DELPHI\BIN`, designs,
compiles and runs programs (checked on a system disk with only rs2's
own files: `cargo xtask disk --system --size 700`, booted with
`--hdd IMG --boot-hdd` and the CD: install, reboot, Delphi, a button
dropped on Form1, F9).

![Delphi's installer on rs2](images/rs2-win16-delphi-install.png)

![The installer done](images/rs2-win16-delphi-installed.png)

The CD can also be an image: `MOUNT image.iso`, or a double click on it
(docs/WPS.md), and SETUP.EXE from the drive it gets.

What the installer needed (each has a W16TEST check):

- **A `WH_CBT` hook with 16-bit structures**: INSTRUN hooks window
  creation to centre its message boxes. HCBT_CREATEWND gives it a
  CBT_CREATEWND with a 16-bit CREATESTRUCT, whose class for a dialog is
  WC_DIALOG (8002h), which it compares with. (Between 2026-12-14, when
  W32USER began to call these hooks, and 2026-12-24 it got the 32-bit
  structure's address and faulted at 0001:10E3 as it started.)

- **A writable BIOS data area** (it writes 40:40, the floppy motor's
  count).
- **RT_NAMETABLE with named types**: its scripts are found as
  FindResource(hInst, "INSTALL", "SCR"), named through the program's
  Windows 3.0 name table (type 15) as type 7F01h, resource 1.
- **Dialog controls in Windows' Z order** (the first created on top;
  ShowWindow keeps a child's place; PM's WinCreateWindow now honours
  hwndInsertBehind) and **see-through frames**: frame statics and group
  boxes draw only their frame and text, and the controls inside them
  show whether they come before or after the frame in the template
  (rs2 PM's `TRANSPARENT` window style: not clipped from the parent or
  lower siblings).
- **What Windows Setup writes**: WIN.INI's [intl] (iCountry, sLanguage,
  date, time and number formats, from the system's country settings)
  and SYSTEM.INI's `[boot.description] codepage`, answered when the
  files do not have them; IDAPINST picks the engine's configuration by
  them (without, it looked up a resource that does not exist and
  faulted).
- **The registration database** (`reg.rs`): RegOpenKey, RegCreateKey,
  RegSetValue, RegQueryValue, RegEnumKey, RegDeleteKey, RegCloseKey on
  `C:\WINDOWS\REG.DAT`, kept as the text REGEDIT merges (`REGEDIT` on
  the first line, `HKEY_CLASSES_ROOT\key = value` lines; not Windows'
  binary file). `REGEDIT [/s] FILE.REG` started with WinExec merges the
  file when there is no REGEDIT.EXE.
- **A Program Manager** (`progman.rs`; Win32 programs have the same
  in W32USER, docs/WIN32.md, sharing PROGMAN.INI and the objects): when nobody answers a
  WM_DDE_INITIATE for PROGMAN (no Windows shell such as Calmira runs, no
  PM program serves it), a window of the task does, for DDEML and plain
  DDE clients: `[CreateGroup(name)]` makes a folder on the Workplace
  Shell's desktop, `[AddItem(command, name, icon, index, x, y, dir)]` a
  program object in it (`[ReplaceItem]` and `[DeleteItem]` remove one,
  `[DeleteGroup]` the folder, `[ShowGroup]` selects the group), and the
  groups are listed in PROGMAN.INI as Program Manager keeps them; an
  XTYP_REQUEST for "Groups" or a group answers from there. Without a
  running Workplace Shell (booted to a command prompt) the folder cannot
  be made and the items go on the desktop. An item's program is looked
  up as Windows would (the Windows directory, the PATH) and shows its
  own Windows icon (the Workplace Shell reads Windows programs' icon
  groups); `NOTEPAD.EXE file` (Delphi's readme items) opens the file in
  the System Editor (E.EXE), as there is no Windows Notepad; such an
  item, and one whose program is not there at all (`WINHELP.EXE
  file.HLP`), shows the icon of the file it opens. A group made before
  this keeps its items as they were until it is made again. The trace (`W16TRACE`) lists each command with its
  arguments.
- **Children keep their place from the top** when their parent changes
  height, as on Windows (PM keeps a child's distance from its parent's
  bottom). Delphi's notebooks (Options|Environment, Project) make a page
  0 high, create its controls, show it and only then size it to the
  notebook: the controls of every page but the first were left below
  the page, out of sight.
- **SWP_NOMOVE keeps the top-left corner**: a window SetWindowPos sizes
  without moving keeps its top where it is and grows down, as on
  Windows (PM keeps the bottom-left corner). Delphi makes a combo box as
  high as its dropped list as it is clicked (Options|Environment, Editor
  colors): the field went up by the list's height, the click was let go
  outside it and the list closed with the field out of sight. The list
  drops below the field whatever the combo box's height.
- **GetModuleHandle finds this program's modules only**: rs2's loader
  keeps a DLL registered after the programs that used it end, and
  DosQueryModuleHandle finds it there and loads it into the caller;
  GetModuleHandle and LoadLibrary look only among the modules this
  process uses (Rs2Win16Selector 11: its program, what it imports or
  loaded, and their imports). Delphi asks
  for COMPLIB.DCL before loading it and, finding the one of a Delphi
  that ended, said it was "already loaded" until the system was
  restarted.
- **EM_SETHANDLE**: View Readme gives its edit control the text in a
  local block of a segment it made with LocalInit; the control takes
  the text from there.
- SHARE answered as loaded (INT 2Fh AX=1000h), DPMI 0002h for segment
  40h and 0604h (the page size).

Not yet: the installer still says SHARE.EXE is not loaded (its check is
not INT 2Fh; it is a notice, Continue goes on; OS/2 shares files
itself). Windows' Help files it installs open in WINHELP (below). Its own
registry keys read `DELPHI\shellopencommand`: the backslashes are
missing in Borland's compiled script itself.

**By hand**, as before: the `RUNIMAGE` tree of
the CD copied to `C:\DELPHI` (BIN, LIB, GALLERY, IMAGES), its IDAPI to
`C:\IDAPI`, BIVBX11.DLL, BOLE16D.DLL, BWCC.DLL and the VBX files to
`C:\WINDOWS\SYSTEM` (no Microsoft DLLs: WIN16 is KERNEL, USER, GDI and
the rest), and two INI files in `C:\WINDOWS`:

```
; DELPHI.INI
[Library]
SearchPath=C:\DELPHI\LIB
ComponentLibrary=C:\DELPHI\BIN\COMPLIB.DCL
SaveLibrarySource=1
[Gallery]
BaseDir=C:\DELPHI\GALLERY

; WIN.INI
[IDAPI]
DLLPATH=C:\IDAPI
CONFIGFILE01=C:\IDAPI\IDAPI.CFG
[Borland Language Drivers]
LDPath=C:\IDAPI\LANGDRV
```

`C:\DELPHI\BIN\DELPHI.EXE` starts the IDE: the main window with the
component palette, Form1 in the form designer, the code editor and the
Object Inspector. With Delphi's default settings:

- **The Object Inspector** lists the properties and events and edits
  them: text values, the drop-down lists of enumerations, the Events tab
  (a double click on an event writes its handler in the code editor).
- **The form designer**: components of every palette page drop onto the
  form (Edit, Memo, ListBox, Button, ComboBox, the dialogs components,
  MainMenu, TTable...), with grab handles; the menu designer edits a
  MainMenu.
- **Files and projects**: File|New Form shows the Gallery (Browse
  Gallery: blank form, About box, dialogs...), File|Save Project As and
  Open use WIN16's COMMDLG with Delphi's own templates; Options|Project
  and Options|Environment work.
- Ctrl+F9 compiles (UNIT1.DCU, PROJECT1.EXE) and F9 runs the compiled
  program, a native Windows program on WIN16 like any other: its
  controls, its TOpenDialog...

![Delphi 1.0 on rs2: the IDE and the program it compiled](images/rs2-win16-delphi.png)

![The Object Inspector's property list and a drop-down editor](images/rs2-win16-delphi-inspector.png)

What it needed, besides stage 3 (each has a W16TEST check):

- **WM_SIZE in Windows' order.** An overlapped window gets WM_SIZE and
  WM_MOVE on its first ShowWindow even when it was sized while hidden
  (Wine's and ReactOS' WIN_NEED_SIZE); child and pop-up windows get
  them from CreateWindow, visible or not. The Object Inspector lays out
  its property list in its OnResize, which only that first-show WM_SIZE
  calls after the list exists.
- **Children of the desktop.** The inspector's drop-down lists are
  child windows that SetParent(hwnd, NULL) moves to the desktop: placed
  in screen coordinates, they take no focus (SetFocus returns 0, as on
  Windows) and a click does not activate them (rs2 PM's NOACTIVATE
  style bit, pmwin::ws::NOACTIVATE).
- **The system bitmaps**: LoadBitmap(NULL, OBM_COMBO) and the other
  OBM_ images, which the inspector's buttons are drawn from.
- **List boxes** show their scroll bars only when there is something to
  scroll (LBS_DISABLENOSCROLL keeps them), as Windows 3.1's do.
- **Menus**: CreateMenu and CreatePopupMenu make the same menu; one
  becomes a drop-down when inserted with MF_POPUP (Delphi's menus are
  made with CreateMenu).
- **Window classes per module**: the IDE and its component library
  (COMPLIB.DCL) both register TListBox, TMemo...; a window gets its
  module's class, then a CS_GLOBALCLASS one, then the system's.
- **Superclassed combo boxes** (TComboBox): the combo box takes its own
  scroll bars off and a drop-down one keeps its field's height, a larger
  height being the dropped list's.
- **PeekMessage's message range** (the code editor drained WM_CHARs and
  lost every other key) and TranslateMessage finding the character of
  the key it is given.
- **TOOLHELP** and LoadModule waiting for the new task's start (below),
  GetCodeHandle, SwitchToThisWindow, EndMenu.

![The Events tab and a handler the inspector wrote](images/rs2-win16-delphi-events.png)

**The integrated debugger** (on by default): F9 compiles the project
and runs it under the debugger; a breakpoint (F5) stops the program
with its line shown as the execution point and the title "[Stopped]",
the program's window not responding as on Windows; Step Over (F8)
goes to the next line (over calls, with a breakpoint after them),
Trace Into (F7) into calls (out again through code without source), and
Run goes on from there. Start Delphi in its own directory
(`C:\DELPHI\BIN`, as Program Manager would), or save projects
elsewhere than the root of a drive: PASDBK16 takes a module whose
directory is a prefix of the Windows directory (`C:` of
`C:\PROJECT1.EXE` is one of `C:\WINDOWS`) for a system module, and
steps over all of it, so that its steps run the program on. Delphi's debug kernel (PASDBK16.DLL) works the Windows 3.1
way: its interrupt callback runs inside the stopped task, plants INT 3s,
steps past them with the trap flag, evaluates a breakpoint's condition
by switching to the IDE's task (TaskSwitch) and waits in a message loop
of the stopped task while the IDE shows the stop. "TOOLHELP and
debuggers" says how rs2 gives it that.

![Delphi stopped at a breakpoint in a button's OnClick](images/rs2-win16-delphi-breakpoint.png)

![Step Over: the execution point on the next line](images/rs2-win16-delphi-step.png)

**Help**: Help|Contents, Topic Search and F1 show Delphi's help (see
"Windows Help" below): F1 on a component, a property or a word in the
code editor finds its topic through Borland's MULTIHLP search (WinHelp
command 1004h) in `C:\DELPHI\BIN\DELPHI.HDX`, the keyword index HELPINST
built from the `.KWF` files, which names the topic's help file
(DELPHI.HLP, WINAPI.HLP or CWG.HLP) and context string. A keyword with
several topics shows the first (Windows' MULTIHLP lists them).

![F1 on a form: the TForm component's topic](images/rs2-win16-delphi-help-f1.png)

As on Windows:

- The Object Inspector's name column starts narrow (twice a row's
  height). TPropListBox halves its width for the divider on its first
  WM_SIZE, and limits it to at least two rows' height and at most its
  width less three; Delphi measures the row height before the list has a
  window, and the WM_SIZE that CreateWindow sends a child window (hidden
  too: Windows, Wine and ReactOS alike) finds the list 0 pels wide. Drag
  the divider.
- The installer's SHARE.EXE notice during the copy (Continue goes on;
  OS/2 shares files itself): the check is in Borland's install script
  engine (INSTRUN's `SHARELOADED`), not INT 2Fh AX=1000h, which WIN16
  answers.

The speedbar hints (they once stayed up) hide when the pointer leaves
the button, for the desktop, another window or another button, and when
it is clicked.

### The Delphi RAD Pack

The RAD Pack for Delphi CD (the user's own copy; in QEMU `--virtio-cd
delphi_1_rad_pack.iso` next to a system disk with Delphi installed, as
above) installs with its own setup programs. `INSTALL\SETUP.EXE` is a
Delphi program with a button for each part, which starts that part's
installer with WinExec and comes back when it ends:

- **Resource Workshop** (`INSTALL\RW`): Borland's installer, as
  Delphi's: `C:\WORKSHOP`, BWCC and BIVBX into `C:\WINDOWS\SYSTEM`,
  the Resource Expert's sources into `C:\DELPHI\RCEXPERT`, a "Resource
  Workshop 4.5" group (Program Manager DDE).
- **Visual Solutions Pack** (`INSTALL\BVSP`): an older Borland installer
  whose dialogs are BWCC's (BORDLG): the VBX controls (MicroHelp's,
  Sax's, VisualTools', TX Text, ImageKnife, the ODBC drivers and their
  ODBC.INI entries) into `C:\WINDOWS\SYSTEM`, examples and help into
  `C:\BVSP`, a group of 26 items.
- **Turbo Debugger for Windows** (`INSTALL\TDW`): `C:\TDW`, TDW.INI, a
  group.
- **Delphi VCL Source** (`INSTALL\VCLSRC`): a DOS program, which WinExec
  starts in a windowed DOS session (`docs/DOS.md`); it offers the CD's
  drive for the destination (the drive it was started from) and runs
  UNZIP into `C:\DELPHI\SOURCE` (VCL, RTL, RTL70, LIB, SAMPLES).

![The RAD Pack's setup](images/rs2-win16-radpack-setup.png)

![The Visual Solutions Pack's installer](images/rs2-win16-radpack-vsp.png)

![The VCL source installer in a DOS session](images/rs2-win16-radpack-vcl.png)

**Resource Workshop** (`C:\WORKSHOP\BIN\WORKSHOP.EXE`, started in its
own directory) opens a resource script (File|Open project), lists its
resources, opens a dialog in its dialog editor with the Tools and
Alignment palettes, places a control from the palette with a click on
the dialog and saves the script (with a `#define` for the new control's
ID and the old script as `TEST.~RC`).

![Resource Workshop editing a dialog](images/rs2-win16-radpack-rw.png)

**VBX controls in Delphi**: Options|Install Components, VBX..., the VBX
file (`C:\WINDOWS\SYSTEM\MHGA200.VBX`, MicroHelp's gauge): Delphi
loads it, lists its class (TMhgauge), writes its wrapper unit and
rebuilds COMPLIB.DCL; the control is on the VBX page of the palette,
drops on a form and works in the compiled program (BIVBX11.DLL, Borland's
VBX runtime: `Mhgauge1.Value := 60` draws the gauge at 60 %).

![A VBX gauge in a compiled Delphi program](images/rs2-win16-radpack-vbx.png)

**The Delphi 1.01 patch** (`PATCH\DELPHI\US` on the CD; French and
German too): `PATCH C:\DELPHI DELPHI.RTP` from a command prompt applies
its 73 file patches (DELPHI.EXE, the DCUs...) in a DOS session in about
a minute and a half; the patched tree is byte for byte the one
`tools/dosrun` makes, and the patched Delphi compiles and runs programs.

What they needed (W16TEST checks each):

- **WS_CLIPCHILDREN and WS_CLIPSIBLINGS as the program sets them**
  (WIN16 gave every window both). BWCC's dialogs draw their static texts
  themselves, over the BORSTATIC children they validate; their controls
  are below the BORSHADE group panels in Z order and draw over them. PM
  (`crates/pmwin` tree.rs) clips a window from the siblings above it
  only with WS_CLIPSIBLINGS below the desktop, as PM does. A parent
  without WS_CLIPCHILDREN marks the children under its update region for
  repainting in BeginPaint (Resource Workshop updates the edited
  dialog's controls before the dialog).
- **WM_ACTIVATE for windows with a frame**: PM tells the frame, WIN16
  (a frame subclass) the window. BWCC's dialog procedure posts its task
  the dialog for IsDialogMessage then: Enter did nothing.
- **Dialog controls with an ordinal text** get it as Windows passes it
  (0xFF and the number, in CREATESTRUCT); icon statics show the icon it
  names.
- **DLLs that import each other** (WORKLIB1 and WORKLIB2: the kernel's
  NE loader recursed until its stack overflowed), **USER before InitApp**
  (BWCC's LibMain registers window messages), **GetSystemMenu** (with
  WM_SYSCOMMAND for a program's items), **INT 11h**, **SetCapture(NULL)**
  (the tool palette lets the mouse go so), **WM_PARENTNOTIFY** for
  button presses, **WM_NCHITTEST**: a window answering HTTRANSPARENT
  lets the mouse through to the window under it, a sibling or else its
  parent (the dialog editor gets the
  clicks on the dialog so; statics and group boxes are transparent, as
  on Windows), **captions of child windows** (the editor's windows and
  palettes; the edited dialog's controls were a caption's height off).
- **Disabled child windows** get no mouse input: as Windows' hit
  testing passes over them, the nearest enabled window they are in gets
  it (`hit_target`, and pm_wndproc for mouse messages PM sends). A child
  window's PM windows therefore stay enabled when the program disables
  it (WIN16 keeps the state; PM would drop the input). Open Watcom's
  Dialog Editor edits a disabled dialog under disabled selection
  windows: its form editor (FMEDIT) gets the clicks that place, select
  and move the controls. Without this a click on a selected control
  went to FMEDIT's selection window, and the editor then asked a
  dragged object's parent (an action that object does not answer),
  used the uninitialized pointer and faulted.
- **SetWindowLong(GWL_STYLE)** setting or clearing WS_VISIBLE shows or
  hides the window (without WM_SHOWWINDOW, as on Windows): the Dialog
  Editor shows the dialogs it reads from a .RES or .DLG so, and drew
  nothing after File > Open.
- **Painting only what is uncovered** (PMWIN, see docs/PM.md): a window
  shown, hidden, moved or destroyed made every window under the changed
  rectangle repaint, also windows above it, and activating the Dialog
  Editor's main window raised it over its toolbox, then lifted the
  toolbox again, repainting it whole on every click. The toolbox's hook
  (`wdeControlsHook`) asks for the current dialog on each message, which
  while a control is sized from a corner asks the object being sized
  for its parent, an action that object does not answer (an editor bug,
  in 2.0 too, never reached on Windows, where the toolbox does not
  repaint then): FMEDIT faulted at 0001:4592. Sizing from a corner now
  works.
- **The desktop window** (GetDesktopWindow's 0 here) has the screen as
  its window and client rectangle: the Dialog Editor puts its toolbox
  where it intersects the desktop's, and placed it off the screen.
- **LocalInit(seg, 0, size)**: a start of 0 is the end of the segment's
  static data, the heap growing from there; WIN16 put the heap over
  WORKLIB1's static data, which LocalAlloc's zeroing wiped (Resource
  Workshop forgot its instance and could not open a script).
- **Windows DLL selectors below 8000h** (above): LibEntry got the DLL's
  real DGROUP selector and LoadLibrary a low alias; the VBX registered
  its model under one and Delphi looked it up under the other.
- **A DLL file rewritten** is loaded anew (COMPLIB.DCL after a rebuild).
- **BeginPaint takes in what WM_ERASEBKGND invalidates**: BIVBX
  invalidates a control while it erases; each painting asked for the
  next one, and Delphi never got to start the program after F9.
- **DOS sessions**: opening a missing file fails with DOS's error 2, not
  OS/2's 110 (PATCH.EXE opens its temporary file first, creating it on
  error 2).

Not yet:

- **Turbo Debugger for Windows** (`C:\TDW\BIN\TDW.EXE`) starts, loads
  its debugger DLL (TDWINTH.DLL, TOOLHELP-based) and its display DLL
  (TDWGUI.DLL, which draws TDW's text screen in a window) and stops with
  a protection fault where TDWGUI.DLL reads the cursor from the VGA's
  CRT controller ports (OUT 3D4h / IN 3D5h): Windows' display VxD
  virtualizes them for Windows programs; rs2 does not allow port I/O.
  What it would take: emulating the VGA's text-mode registers (CRTC
  index/data, the cursor) and the B800h text buffer for Windows programs
  in WIN16's fault handler, or a display DLL of rs2's own in TDW.INI
  (VIDEODLL) that draws in a PM window; USER's DisableOEMLayer and
  EnableOEMLayer (USER.3, USER.4: TDW's full-screen display switches to
  text mode with them); SetEventHook calling its hook with the keyboard
  and mouse events while the debuggee is stopped (it only records the
  hook now); and above all **TDDEBUG.386**, the VxD TDW finds through
  INT 2Fh AX=1684h (its API entry point): the 386 debug registers
  (hardware breakpoints), the NMI/Ctrl+Alt+SysRq break, reading and
  writing any VM's memory and the system's descriptor tables. Those
  would be a WIN16 entry point backed by kernel calls in the manner of
  RS2API 423 (Rs2Win16Debug), which already stops, steps and resumes
  Win16 tasks for Delphi's integrated debugger.

### TOOLHELP and debuggers

`userland/win16/src/toolhelp.rs`. Windows' TOOLHELP walks KERNEL's lists
in one address space; here selectors mean nothing outside their
process (the same numbers are other segments in the next one), so:

- the **task registry**, a shared object every WIN16 process maps
  (`\SHAREMEM\RS2W16\TASKS.DAT`), lists the tasks: process, instance,
  stack, start address, segments, module name and path, and each one's
  NotifyRegister and InterruptRegister callbacks;
- each task has a **task database** (TDB, Windows' layout with the "TD"
  signature: hInstance at 1Ch, hModule at 1Eh...), whose selector is its
  task handle (GetCurrentTask, GetWindowTask, IsTask);
- another task is seen through a **view**: a TDB, a module database (the
  NE header and tables of its file, the segment table with handles) and
  copies of its segments, read with RS2API 422 `Rs2Win16ReadTask(pid,
  sel, off, buf, cb)` (both processes must be Windows programs), all
  selectors of this process. Everything TOOLHELP says about the other
  task (its handle, hInstance, hModule, SS, start CS:IP,
  GlobalEntryModule's blocks) is in terms of the view, so a debugger
  reads, and writes its breakpoints into, the copies, never into its own
  segments that happen to have the same numbers.

TaskFirst/TaskNext/TaskFindHandle, ModuleFirst/ModuleNext/
ModuleFindName/ModuleFindHandle (the program, its DLLs, other tasks,
WIN16's system modules), GlobalFirst/GlobalNext/GlobalInfo/
GlobalEntryHandle/GlobalEntryModule/GlobalHandleToSel, ClassFirst/
ClassNext, StackTraceFirst/StackTraceCSIPFirst/StackTraceNext (this
task's stack), MemManInfo, SystemHeapInfo, MemoryRead/MemoryWrite (this
process's selectors, which include the views) and TerminateApp (another
task: its process ends, and NFY_EXITTASK is given for it) work.

**Notifications** cross processes as PM queue messages: a task that
starts (InitTask) or ends posts NFY_STARTTASK / NFY_EXITTASK, and
OutputDebugString NFY_OUTSTR, to every process with a callback, whose
WIN16 calls the callback from its message loop, GetCurrentTask
answering the task the event is about, as it would inside that task.
WinExec and LoadModule return once the new task has started and its
NFY_STARTTASK was delivered (Windows runs the new task's start inside
LoadModule), with its instance handle. A debugger's **entry
breakpoint** works: while a task with both callbacks exists, a new task
waits in InitTask; if the debugger put an INT 3 on its start (in the
copy), its interrupt callback is called with TOOLHELP's frame, and its
IRET to the copy (a data selector: it faults) is taken as its return;
then the task goes on. TaskGetCSIP/TaskSetCSIP keep the view's address,
TaskSwitch lets the task go on.

**Debugging another task** goes through the kernel: RS2API 423
`Rs2Win16Debug(op, pid, a, b, c)` attaches a debugger process to a task
(op 0, detach 1), writes the task's memory through its selectors (2),
hands out the task's stops (3: process, thread, vector and the 16-bit
registers) and resumes a stopped thread with registers (4). A thread of
a debugged task that meets INT 3 or a single step (INT 1) in 16-bit
code waits in the kernel until it is resumed. The debugger attaches to a
task it sees when it has an interrupt callback; its breakpoints are
written into its copies and synced into the task (what differs from
the copies as last read) before the task runs on, and a stop refreshes
the copies.

A stop is handled the way Windows runs it, inside the stopped task:

- on a **thread of its own** in the debugger's process, standing for the
  stopped task: GetCurrentTask answers that task there, it has its own
  message queue (PostAppMessage to the stopped task lands there) and the
  interrupt callback is called on it with TOOLHELP's frame (its IRET to
  the copy is taken as its return);
- the two threads take turns under a **Win16Lock**
  (`userland/win16/src/w16lock.rs`), handed over only where a Windows
  task would yield: GetMessage or WaitMessage waiting, a PeekMessage that
  finds nothing (which then looks once more, as Windows' does: what the
  other ran meanwhile posted is seen), Yield and DirectedYield;
- **DirectedYield** to the stopped task lets its thread take what the
  debugger posted to it, and resumes the task; a stop the task comes to
  at once (the single step off a breakpoint) is handled inside the
  call, as Windows would have run the task to it. DirectedYield from
  the stop's thread to the debugger runs the debugger until it yields
  back. A single step the handler goes on with without waiting resumes
  the task at once, as Windows returns to it from the interrupt (and a
  DirectedYield that let it go waits for its next stop, so that a
  statement step goes on inside the debugger's loop); otherwise the
  task goes on when the debugger next yields;
- **TaskGetCSIP/TaskSwitch** of the debugger's own task, from the stop's
  thread, run code in the debugger's thread (a SWITCH message wakes it),
  returning to where it was; the stopped task goes on after;
- EnumTaskWindows of another task lists none of this task's windows.

What does not carry over is the one LDT Windows' tasks share: a far
pointer the debugger reads out of the task's memory holds the task's
own selector, which in the debugger's process is another segment. A
debugger that dereferences one reads its own memory; PrestoChangoSelector
of a selector the debugger does not have gives an alias of a scratch
block, so that a breakpoint written there goes nowhere instead of
faulting. Delphi does this once when a program starts (its exception
hook); that breakpoint is not planted. Open Watcom's and other OS/2
debuggers use DosDebug, which rs2 does not implement (the kernel's stop,
register and memory handling above is what it would build on).

![Calmira 2.2, a Windows 3.1 shell written in Delphi, on rs2](images/rs2-win16-calmira.png)

### STRESS and the heaps

Windows 3.1 ships STRESS.DLL, which takes resources away so that a
program can be tried with little of them left; Open Watcom's Heap
Walker (`BINW\WHEAPWLK.EXE`) imports it. rs2's is part of WIN16
(`userland/win16/src/stress.rs`, ordinals 7900 + Windows' own, new
code after the SDK's description and the original's behaviour):

- **AllocMem(dwLeft)** takes global memory until `dwLeft` bytes are
  free, in GlobalAlloc blocks of 512 KB that halve when a block would
  leave less than asked (2000 at most), and returns how many it took;
  what it took before stays unless less than `dwLeft` is free, when it
  is given back first. **FreeAllMem** gives it all back.
- **AllocUserMem(uLeft)**, **AllocGDIMem(uLeft)** do the same with
  USER's and GDI's local heaps (512-byte blocks, 500 at most), and
  **FreeAllUserMem**, **FreeAllGDIMem** give it back.
- **AllocFileHandles(left)** opens files until `left` entries of the
  task's handle table are free (the number left free, -1 for a negative
  `left`); **UnAllocFileHandles** closes them, **GetFreeFileHandles**
  counts the free entries.
- **AllocDiskSpace(lLeft, uDrive)** makes `STRESS.EAT` in the root of
  the drive (EDS_WIN 1: the Windows directory's, EDS_CUR 2: the current
  one, EDS_TEMP 3: GetTempDrive's) so that `lLeft` bytes are free: 1,
  0 if no more than that was free, -1 for a negative `lLeft`;
  **UnAllocDiskSpace(uDrive)** deletes it.

What these take from had to be there first:

- **The global heap.** Windows' tasks share one global heap; here each
  task's blocks are its own process's memory. WIN16 keeps the global
  heap as a budget of 64 MB that all Windows tasks' GlobalAlloc blocks
  share: each task publishes the bytes its blocks hold in the TOOLHELP
  task registry, and GetFreeSpace and GlobalCompact answer what is left
  of the budget (never more than the system's free memory). GlobalAlloc
  of more than that fails, as on Windows, so a block AllocMem takes in
  one task is missing in every other one.
- **USER's and GDI's heaps.** WIN16 keeps windows and GDI objects in
  PM, not in 64 KB heaps, so these are 90% free (what GetHeapSpaces,
  SystemHeapInfo and resource meters showed before) less what
  AllocUserMem and AllocGDIMem took, in any task (they are published in
  the registry too). SystemHeapInfo's hUserSegment and hGDISegment are
  USER's and GDI's module handles; LocalInfo, LocalFirst and LocalNext
  walk them as a block the system uses, STRESS's blocks
  (LT_USER_USERSEEUSERDOALLOC in USER's) and the free rest, and
  GlobalFirst lists them as their DGROUPs.
- **The handle table.** A task's job file table has 20 entries;
  SetHandleCount (and INT 21h AH=67h) grows it up to 255. A file that
  OpenFile, `_lopen`, `_lcreat`, AccessResource or INT 21h opens gets a
  handle in the table or the open fails (too many open files), as on
  Windows; the files WIN16 reads for itself (modules, resources,
  profiles) are closed again at once.

TOOLHELP's heap calls gained what the Heap Walker needs: **LocalInfo,
LocalFirst and LocalNext** walk a segment's local heap (LocalInit's,
DGROUP's) block by block, the free ones too (LF_FIXED, LF_MOVEABLE,
LF_FREE); **GlobalFirst/GlobalNext** list the task's TDB, the segments
of the program and its DLLs (GT_CODE, GT_DATA, GT_DGROUP with its
segment number, owned by their module), its GlobalAlloc blocks,
USER's and GDI's DGROUPs and every other Windows task's TDB, module
database and segments (its view); a segment with a local heap has
wHeapPresent and the size its heap reaches (rs2 gives DGROUP a whole
64 KB tile, Windows' DGROUP stays below 64 KB: the Heap Walker's local
heap monitor divides by the size's low word). TaskFirst's
wStackMinimum is how far down the stack has been used (its lowest byte
that is not zero), and MemManInfo's free figures are GetFreeSpace's.

The Heap Walker works with all of this: the global list (refresh, sort
by address, handle, owner, size, type, flag), USER's, GDI's and a
DGROUP's local walk, the local heap monitor (static data, stack
allocated and used, fixed heap, free heap), the memory display of a
block with its handle information, Allocate All Memory, Allocate all
but n KB, Free All Memory, Global Heap Info, Memory Management Info,
Set Swap Area Size, its configuration and font dialogs and File > Save
(`C:\HWG000`). Display > Selector List needs Open Watcom's WDEBUG.386,
a VxD (out of scope: "Later stages"), and says so. W16TEST's `STRESS`
group checks STRESS, the heap figures and the local and global walks.

## Sound

MMSYSTEM (`userland/win16/src/mmsys.rs`) converts the 16-bit structures
and makes the program's callbacks (a window, a task or a function); the
rest is W32MM.DLL's, as for Win32 programs (docs/WIN32.md, "Sound": what
is and is not supported is the same).

Windows' callback functions run at interrupt time. Here W32MM's threads
call them while the task runs, and what they may call there (PostMessage,
timeGetTime, midiOutShortMsg...) does not wait for the Win16Lock.

SYSTEM.INI's [mci] and WIN.INI's [mci extensions] read as Windows Setup
writes them, even with no such files: Media Player finds its devices and
file types there.

**WAVEMIX.DLL** (`src/wavemix.rs`) is Microsoft's mixer for games: waves
from files or resources on eight channels at once. Microsoft's DLL mixes
them itself into one wave device, from a timer and WaveMixPump. Here each
channel is a stream of the kernel's mixer: a sound starts at once, and
nothing depends on the program pumping. Waves queued on a channel follow
each other without a gap, also when their formats differ.

- WAVEMIX is always rs2's, also when a program brings its own copy.
  WAVMIX16.DLL and WAVMIX32.DLL are other names, and load as the
  program's own.
- WaveMixConfigureInit succeeds, but its settings are not used.

`RS2\MM16.EXE` checks both (parts WAVE, REST and MIX), with
`mmcheck.py out.wav mm16 [part]` on QEMU's recording. Windows 3.1's Media
Player plays a wave and an AVI film, its slider moving, and Sound
Recorder (it needs OLESVR.DLL beside it) shows, plays and records waves.
MicroMan 1.5a uses WAVEMIX ("Games"). Not tried yet: recording in a
16-bit test program.

### Games

Tried from a 1993 CICA CD (2026-12-29), each in its own directory,
the sound recorded by QEMU; MicroMan 1.5a, which brings a WAVEMIX.DLL
(rs2's is used), is from the CD Night Owl Windows 2:

| Game | Result |
|---|---|
| Jewels, MSCHOM12, MICRO1, BDD, WFIGHT08, WINTREK | play, with their waves |
| MicroMan 1.5a (1995) | plays, with its waves through WAVEMIX, several at once ("Mix Effects" in its Sound menu), and its MIDI music |
| Runner, Loopz | play, with their MIDI music (Loopz's default tune is no file: choose one) |
| Dare to Dream (Visual Basic 1) | plays; the MIDI test in its setup plays its music |
| CardShark Hearts (Visual Basic 1) | plays; no sound heard yet |
| Klotz for NT (Win32), Missile Attack, Amazeing | play, with sound once it is on |
| Vermin, WinRoids, Tiles and Tribulations, Stellar Explorer, Search and Destroy | play; their sounds not heard in the runs |
| CardShark Bridge Tutor (Visual Basic 1), Win Elvis-n-Space, WSLOT2 | start; not played |
| BOG_NT, PZL8_NT, WYWO32, TR32_2 | no: they import NTDLL calls of a Windows NT 3.1 beta |

What they needed, beyond the API (HEAP16 tests it):

- 16-bit calls leave the program's stack at once: Runner passes on the
  address of a local of a function that has returned.
- Visual Basic 1's run-time follows moveable local handles itself, makes
  2 KB heaps that have to grow, compacts strings up to GlobalSize (which
  has to be a multiple of 32), reallocates its DGROUP, does STI in its
  run-time errors, and rounds with WIN87EM's `__FPMATH` (6: Int and Fix).
- The last resource of a program may end past the end of its file.
- BYTE arguments (CreateBitmap's planes and bits) are words whose high
  byte is anything.
- InvalidateRect(NULL) redraws the whole screen (Vermin's trails).
- GetAsyncKeyState knows the letter, digit and punctuation keys, for
  which PM has no virtual keys (MicroMan shoots with Z), and its bit 0
  means "pressed since the last call" (`KEYLOG32 poll` tests it).

Metafiles (`src/meta.rs`): an HMETAFILE is a global block with the bits,
as on Windows, and W32USER plays and records them.

## Building the test programs

The test programs are C, built with Open Watcom v2's Win16 target
(`wcl -bt=windows -l=windows -zW`). Install Open Watcom from its GitHub
releases (the `Current-build` snapshot, `ow-snapshot.tar.xz`, has macOS
arm64 binaries in `armo64/`) into `~/opt/watcom`, or set `WATCOM`.
`userland/win16test/build.sh` builds every `*.c` there into
`userland/win16test/bin/`, and `cargo xtask build` (and `iso`) puts them
on drive C: as `C:\RS2\*.EXE` when Open Watcom is installed.

- `HELLO16.EXE`: the hello world (`hello16.c`); `HELLO16 GPF` faults,
  `HELLO16 DLL` loads `W16DLL.DLL` (`w16dll.c`, built as a DLL) and ends
  without freeing it, for W16TEST.
- `MENU16.EXE`: menus and accelerators (`menu16.c`, `menu16.rc`).
- `DLG16.EXE`: a dialog with every control (`dlg16.c`, `dlg16.rc`).
- `NOTE16.EXE`: a Notepad on the edit control, with the common dialogs
  (`note16.c`, `note16.rc`).
- `PRINT16.EXE`: a test page on the default printer, through WIN.INI,
  CreateDC, StartDoc...EndDoc and the Windows 3.0 escapes; PASS/FAIL
  lines (`print16.c`).
- `DDESRV16.EXE`, `DDECLI16.EXE`: a DDEML server and a client in
  WM_DDE_* messages, two tasks (`ddesrv16.c`, `ddecli16.c`); `--init
  "RS2\DDECLI16.EXE"` starts the server (WinExec) and ends with
  `ddecli16 done: 0 failure(s)`. Win32 programs are peers of Windows
  tasks in DDE (docs/WIN32.md): DDECLI16 talks to the Win32 DDESRV32
  as well, and the Win32 DDECLI32 to DDESRV16; `RS2\PMXTEST.EXE
  DDEW16` is a PM DDE client of DDESRV16 (`pmxtest done: 0
  failure(s)`).
- `MDI16.EXE`: a multiple document interface program (`mdi16.c`,
  `mdi16.rc`): text documents (an edit control each) and pictures (a
  clock face in MM_ISOTROPIC, a hatched region, a stretched memory
  bitmap), the Window menu, maximized documents in the menu bar, Ctrl+F4
  and Ctrl+F6. `MDI16 DEMO` opens four documents tiled, `MDI16 MAX` one
  maximized, `MDI16 ICONS` two as icons.
- `HEAP16.EXE`: what programs count on below the API: local handles and
  heaps, DGROUP, the stack, CLI/STI, `__FPMATH`; metafiles and key names
  too (`heap16.c`: "Games"); `heap16: N checks, 0 failed`.
- `MM16.EXE`: MMSYSTEM and WAVEMIX (`mm16.c`, `mm16.rc`: "Sound").
- `W16TEST.EXE`: checks (`w16test.c`, `w16test.rc`, with `w16test.bmp`
  and `w16test.cur`, rs2's own); `cargo xtask run --release --headless
  --timeout 260 --init "RS2\W16TEST.EXE"` ends with `w16test done: 0
  failure(s)`. `W16TEST GROUP...` runs only the named groups of stage
  2's rest: MDI, GDI (bitmaps, brushes, ROPs, DIBs, bitmap and cursor
  resources), RGN, MAP, FONT, DLL, INI, STRESS (STRESS, the heap figures, TOOLHELP's heap walks). It imports `W16IMP.DLL`
  (`w16imp.c`; its import library is made from the DLL by wlib), which
  the loader loads with it.

A program's resources are the `.rc` file of the same name, compiled and
bound by Open Watcom's `wrc -bt=windows` (Windows 3.x resource syntax:
CONTROL statements for the auto buttons). `tools/scripts/gen_win16_exports.py`
makes `userland/win16/exports.def` from the `entries!` list.

`SET W16TRACE=1` in CONFIG.SYS traces WIN16's calls (by WIN16 ordinal),
the DOS calls and fix-ups to the serial port.

## Later stages

**Stage 2: what is left.** Dashed and wide pens' styles, owner-drawn
combo boxes and LBS_OWNERDRAWVARIABLE, multi-column list boxes,
DlgDirList, the non-client messages for programs that draw their own
frame (Hyperoid), MessageBox as a WIN16 dialog, the MDI restore button
at the right end of the menu bar (PM's menu bars put it after the
program's menus), "More Windows..." in the Window menu (it lists nine
children), raster font files (AddFontResource), and font
enumeration on printer DCs (they list the display's faces).

**Stage 3** (COMMDLG, printing, DDE, the clipboard) is done; what it
leaves is listed above. SHELL (ShellExecute, drag and drop of files)
and messages with pointers that cross tasks remain.

**Stage 4: the compatibility tail.** DPMI (INT 31h for programs that
manage selectors or call real mode), the floating point emulator
(WIN87EM, OSFIXUPs, INT 34h-3Dh), OLE 1 and 2 (OLECLI, OLESVR, COMPOBJ,
STORAGE, OLE2), the BIOS
and video selectors (`__0040H`, `__A000H`...), self-loading programs,
Windows 2.x programs, SOUND and SYSTEM.

TOOLHELP is done, debugging another task included ("TOOLHELP and
debuggers").

**What needs Windows' one address space** (each Windows task is a
process here) does not work and is not planned: helper tasks that a
program starts with LoadModule and then calls into (Dr. Watcom's
debugging information processors, `BINW\DWARF.DLL` and the others, are
Windows programs used that way). Two things that look as if they did
are done the other way, each task telling the one that wants to know:
DDEML monitors (APPCLASS_MONITOR, Open Watcom's DDE Spy: "DDE and
DDEML"), and **system-wide hooks**. A WH_CALLWNDPROC or WH_GETMESSAGE
hook set with SetWindowsHookEx and no task runs in every task on
Windows; its DLL usually only hands the message to its program (Open
Watcom's Spy: WSPYHK calls a procedure of WSPY's), which cannot run in
another process. So it runs in the task that set it: a named shared
block (`\SHAREMEM\WIN16\HOOKS`) lists the tasks with such hooks (a
hidden window of theirs, the hook types, the process), every other task
posts each message those hooks would see to that window (the message in
a giveable block), and the hooking task calls its hook with a
CWPSTRUCT or MSG whose window is its proxy of the other task's
(`compat.rs`; GetWindowTask of a proxy is that task). W16TEST checks
with DDESRV16; Spy > All Windows shows the other tasks' messages.

**Out of scope:** VxD calls (INT 2Fh 1684h finds no device), Windows
device drivers (display, printer and keyboard .DRV files), real-mode
Windows programs, and Win32s (32-bit PE programs: docs/WIN32.md plans
them as programs of their own).
