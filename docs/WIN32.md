# Native Win32

Stage 1 (console programs) works; stages 2 and 3 are plans.

rs2 runs Windows 3.x programs as ordinary OS/2 processes on its own
WIN16.DLL (docs/WIN16.md). This plan does the same for 32-bit Windows
programs (PE32 executables for the Win32 API, i386): their KERNEL32,
USER32, GDI32 and the other system DLLs' imports go to rs2 DLLs written
in Rust on rs2's kernel, PM and GPI. No Microsoft files are involved, and
the rule from docs/WIN16.md holds: rs2 ships only its own code, and
Windows programs are tested locally.

IBM went down this road twice. **Win32s** let Windows 3.1 run a subset of
Win32. **Open32** (PMWINX.DLL, which rs2 has as a stub that forwards the
registry calls: docs/PM.md, "Open32 and the registry") was a source-level
porting layer: programs were rebuilt against it as OS/2 programs. Neither
loaded PE files. The Odin project (Odin32) did load them on OS/2, with a
PE loader and Win32 DLLs over PM, and is worth reading for where it ran
into trouble.

## Why it is different from Win16

Win32 is easier than Win16 in its machine model and much bigger in its
API.

Easier, because a Win32 program is a flat 32-bit program, as an LX
program is. rs2 already runs those natively, so none of the Win16
machinery is needed: no selectors or tiles, no DGROUP or local heap, no
prologue patching, no INT reflection, no 16-bit thunks, no huge blocks.
Pointers in messages are flat pointers.

Bigger, because:

- **The API surface.** KERNEL32 alone exports about a thousand
  functions; a typical program also uses ADVAPI32, COMCTL32, SHELL32,
  COMDLG32, OLE32, WINMM, Winsock and a C runtime DLL.
- **Threads.** Win32 programs are preemptively multithreaded, and each
  thread can own windows and its own message queue. WIN16 runs one task
  per process with one thread and no locks; that does not carry over.
- **Unicode.** Most calls come in an ANSI (A) and a wide (W) form, the W
  form in UTF-16. Programs built for NT use the W forms throughout.
- **Programs read the system's structures directly**: the TEB through FS,
  the PEB through the TEB, the loader's module lists through the PEB.

## Stages

| Stage | What | Done when |
|-------|------|-----------|
| 1 | Console programs: the PE loader, TEB/PEB, SEH, TLS, KERNEL32's core, the console on VIO, a C runtime DLL | Open Watcom and MinGW console programs (hello, file I/O, threads, exceptions, `getenv`, `system`) run from CMD, with exit codes |
| 2 | GUI programs: USER32 and GDI32 on a core shared with WIN16, resources, COMDLG32 (USER32, GDI32, dialogs and controls done: "Stage 2 as built") | Open Watcom's and MinGW's Win32 GUI samples; Win32s-era programs |
| 3 | The compatibility tail: COMCTL32, SHELL32, WINMM, Winsock, OLE, printing, the rest of ADVAPI32 | Chosen real programs (an editor, an installer, a game) |
| later | Win64 (PE32+) on rs2's long-mode path: the plan is docs/WIN64.md | |

The test programs are built with Open Watcom (`wcl386 -bt=nt`, on the
developer disk: docs/DEVDISK.md) and, for MSVCRT, MinGW-w64 (i686), as
WIN16's are with Open Watcom's `-bt=windows` (docs/WIN16.md, "Building
the test programs"). `W32TEST.EXE`, like W16TEST, checks each stage's
calls.

## Stage 1: the kernel and the console

### Status

| What | State |
|------|-------|
| PE32 programs and DLLs loaded (relocated, imports bound, the system DLLs' names mapped) | works |
| The PEB, a TEB per thread (FS), the program's stack from its header, growing through a guard page | works |
| DllMain (process and thread attach and detach), `.tls` blocks and callbacks, TlsAlloc slots | works |
| Structured exceptions: CPU exceptions, RaiseException, `_try`/`_except`/`_finally`, RtlUnwind, EXCEPTION_CONTINUE_EXECUTION with a changed context, the unhandled exception filter | works |
| Files, directories, searches, paths, drives | works |
| VirtualAlloc/Free/Query/Protect, heaps, GlobalAlloc/LocalAlloc | works |
| Threads, events, mutexes, semaphores, critical sections, waits on one or many, Interlocked | works |
| CreateProcess, WinExec, waiting for a child, its exit code; the environment and the command line | works |
| LoadLibrary, GetProcAddress, GetModuleHandle, GetModuleFileName | works (FreeLibrary does not unload) |
| Code pages, the string calls, times and clocks, versions, system information | works |
| The console: colours, the cursor, the screen buffer calls, key input | works (no mouse input, no Ctrl+C handlers yet) |
| The C runtime (MSVCRT.DLL, MSVCR70-120, UCRTBASE and the UCRT's `api-ms-win-crt-*` DLLs) as W32CRT: stdio, file descriptors, printf and scanf, math, time, setjmp, threads, spawn | works (MinGW-w64 programs, C and C++ with exceptions) |
| The PEB's loader lists (Ldr) and process parameters | not yet |

`W32TEST.EXE` passes its 145 checks (`cargo xtask run --headless
--timeout 120 --init "RS2\W32TEST.EXE"` ends with `w32test done: 0
failure(s) in 145 checks`); `HELLO32.EXE` prints its arguments and ends
with exit code 3; the MinGW-w64 programs `MTEST.EXE` (UCRT) and
`MTESTM.EXE` (MSVCRT.DLL) pass their 43 checks of the C runtime, and
`MCPP.EXE` its 7 of C++ (static constructors, the STL, exceptions).

### The PE loader

`kernel/src/loader/peload.rs`, beside `lxload.rs`, `neload.rs` and
`elfload.rs`, on the PE parser in `crates/os2-exe` (`pe.rs`;
`os2_exe::detect` reports `Format::Pe`, and `cargo run -p os2-exe
--example peinfo -- FILE` prints a module's headers, sections, imports
and exports on the host).

A PE module is **one object**: its headers and sections at their RVAs,
readable, writable and executable. A program goes into its process's
private arena at its preferred base (Open Watcom and MSVC link at
0x400000, often without relocations); if that is taken and the image has
relocations, it goes elsewhere and is relocated (the in-memory header's
ImageBase is updated). A DLL goes into the shared arena at its preferred
base if that is free, else anywhere, relocated (a relocatable one based
above 512 MB: at the top of the high shared arena, docs/ARCHITECTURE.md
"Windows DLLs in the way"); all of it is per-process
instance data, as sections are 4 KB aligned and the arena's objects 64
KB. Section protections are not applied yet.

**Imports** are bound when the module is loaded. `WIN32_MODULES`
(`kernel/src/loader/mod.rs`) maps the system DLLs to rs2's: `KERNEL32` →
`W32KERN`, `NTDLL` → `W32NTDLL`, `USER32` → `W32USER`. These are LX DLLs
that export Windows' names. Any other DLL is looked for in the program's
directory, then along the LIBPATH, then along the caller's PATH (the
program's own for LoadLibrary, the parent's at exec), as Windows looks
along the PATH: Delphi's CLX programs find QTINTF70.DLL in Delphi's Bin
so. An import that does not resolve is
logged (`loader: X.EXE: import KERNEL32.DLL.Foo not found (in
W32KERN)`) and the load fails with ERROR_PROC_NOT_FOUND, as on Windows.
Exports (by name and by ordinal, forwarders included) are the module's
OS/2 exports, so DosQueryProcAddr, and with it GetProcAddress, finds
them. A program also gets W32NTDLL, whose `Rs2W32Start` the kernel starts
it at.

The kernel runs no initialisation for PE modules (their `init` is none):
DllMain and TLS are W32NTDLL's business. The subsystem
makes a GUI program a PM process and a console program a text one, and
`DosQueryAppType` reports them as OS/2 programs of that kind:
FAPPTYP_32BIT | WINDOWAPI (0x4003) or WINDOWCOMPAT (0x4002). IBM's
kernel says FAPPTYP_32BIT | FAPPTYP_WINDOWSPROT31 (0x5000, a Win32s
program for Win-OS/2), which rs2 keeps for a DLL (0x5010): 4OS2 starts
such a program with WINOS2.COM in a full-screen DOS session, so `java`
at its prompt only flashed the screen black. A
file with a PE signature that is not a PE32 i386 image is
ERROR_INVALID_EXE_SIGNATURE, as OS/2 says of all of them.

### The PEB and the TEBs

A Win32 process gets a **Win32 area** of 0x3FD pages
(`task/process.rs`, `W32_AREA`, reserved at exec): the PEB in the first
page, the TEB of thread n in page n, committed when the thread is made.
The kernel fills in the PEB's ImageBaseAddress (0x08),
NumberOfProcessors (0x64) and the version (0xA4: 5.1, build 2600,
VER_PLATFORM_WIN32_NT).

**Compatibility layers.** GetVersion, GetVersionEx and
VerifyVersionInfo report Windows XP (5.1.2600, Service Pack 3) unless the environment's
`__COMPAT_LAYER`, Windows' own variable for its compatibility modes,
names another: `WIN95` (4.0.950, VER_PLATFORM_WIN32_WINDOWS), `WIN98`
(4.10.1998), `NT4SP5` (4.0.1381, Service Pack 5), `WIN2000` (5.0.2195,
SP3), `WINXPSP2`, `VISTASP2` (6.0.6002), `WIN7RTM` (6.1.7600), `WIN8RTM`, `WIN81RTM` (6.3.9600) or `WIN10RTM` (10.0.19045). Child processes inherit it, so `SET
__COMPAT_LAYER=NT4SP5` before a setup program covers the programs it
starts (IE 5's setup offers nothing above NT 4). The PEB's version stays
XP's, and RtlGetVersion's too unless the layer is for a newer Windows.

Without the variable, a program in W32KERN's small list (misc.rs, `APPS`,
by its version resource's CompanyName and InternalName or FileDescription) gets a layer by
itself, as Windows' compatibility database gives them, and sets the
variable for the programs it starts: Java 8's installers, which take XP
for too old, get `WIN7RTM`, and Git's, which refuses Windows 7, `WIN81RTM`.

A Win32 thread's **TEB is its OS/2 TIB**: `Thread::tib` is the TEB, FS
(`TIB_SEL`) points at it, and DosGetInfoBlocks returns it. The first
words agree:

| Offset | Win32 TEB | OS/2 TIB |
|--------|-----------|----------|
| 0x00 | ExceptionList | tib_pexchain |
| 0x04 | StackBase (the top) | tib_pstack (OS/2: the bottom) |
| 0x08 | StackLimit (the lowest committed page) | tib_pstacklimit (OS/2: the top) |
| 0x0C | SubSystemTib: here OS/2's tib_ptib2, in the process information area as for any thread | tib_ptib2 |
| 0x10, 0x14 | FiberData, ArbitraryUserPointer: OS/2's version and ordinal | tib_version, tib_ordinal |
| 0x18 | Self | |
| 0x20 | ClientId (process, thread) | |
| 0x2C | ThreadLocalStoragePointer (W32NTDLL's `.tls` blocks) | |
| 0x30 | ProcessEnvironmentBlock | |
| 0x34 | LastErrorValue | |
| 0xE10 | TlsSlots[64] | |

The stack fields are Windows' (rs2's own DLLs do not read them, except
HELPMGR, which a Win32 program does not use). When the stack grows
through its guard page the kernel moves StackLimit down
(`api/win32.rs`, `stack_grew`): compilers' stack probes compare with it.
When the guard page reaches the last four pages of the reservation they
are committed and the thread gets **STACK_OVERFLOW** (`stack_overflow`),
as on Windows, with room for its handlers (Delphi makes it
EStackOverflow; ADV32's "overchild" checks it). The lowest page stays
reserved: overflowing again is an access violation with no stack left,
and the process ends. A process ended by an exception runs its DLL
termination routines from the stack's top, and a fault in one ends it
at once. Thread 1's stack is the header's reserve with its commit committed at
the top and a guard page under it; CreateThread's threads get a
committed stack of at least 1 MB.

### Exceptions

The kernel does not walk a Win32 process's handlers: Win32 handlers
take another context record and return other values than OS/2's. As NT
does with KiUserExceptionDispatcher, it hands every CPU exception of a
Win32 process (after a debugger's first chance) to a **dispatcher in
user mode**, W32NTDLL's, which registered itself with `Rs2W32Init`
(RS2API 430). The kernel puts an EXCEPTION_RECORD and a CONTEXT (i386,
0x2CC bytes; control, integer and segment registers) 512 bytes below the
thread's stack pointer and calls the dispatcher with them.

The exception codes are NT's, which are not OS/2's beyond the access
violation (0xC0000005, with NT's parameters: 0 read, 1 write, 8
execute): integer divide by zero is 0xC0000094 (OS/2: 0xC000009B),
illegal instruction 0xC000001D (0xC000001C), breakpoint 0x80000003 (its
address the INT 3's, as Windows reports it), single step 0x80000004, the
floating point ones 0xC000008D-0xC0000093.

The dispatcher (`userland/w32ntdll`) walks the registration records from
FS:[0], calling each handler as `(record, frame, context, dispatcher
context)` through a shim that keeps EBX, ESI, EDI and EBP and the stack
whatever the handler does. ExceptionContinueExecution (0) resumes in the
context through `Rs2W32Continue` (431, NtContinue); ExceptionContinueSearch
(1) goes on. With no handler left the unhandled exception filter runs
(SetUnhandledExceptionFilter); EXCEPTION_EXECUTE_HANDLER ends the process
with the exception code, EXCEPTION_CONTINUE_EXECUTION resumes, and
EXCEPTION_CONTINUE_SEARCH goes to `Rs2W32Unhandled` (432): the kernel's default
action, the trap screen and POPUPLOG as for an OS/2 program, with the
OS/2 code.

W32KERN's **UnhandledExceptionFilter**, which a program's own outermost
handler calls (Delphi's System unit does), asks the program's filter
first; without one that decides it returns, as Windows,
EXCEPTION_CONTINUE_SEARCH under a debugger (the PEB's BeingDebugged,
which the kernel keeps and IsDebuggerPresent reads) and otherwise
EXCEPTION_EXECUTE_HANDLER, so a Delphi program shows "Exception X in
module Y" and ends. A handler that continues a noncontinuable exception
is logged (`w32: handler ... continued noncontinuable exception`).

A floating point exception (#MF, #XM) gets the code of the exception
that happened (FLOAT_DIVIDE_BY_ZERO, FLOAT_OVERFLOW, FLOAT_STACK_CHECK...,
from the x87 status flags its control word does not mask, or MXCSR's),
for OS/2 and Win32 programs alike (`exceptions::fpu_fault`). W32USER's
font metrics code, which computes in floating point under the program's
control word, runs in `fpu_quiet` (exceptions masked, the caller's x87
state back afterwards), as Windows' GDI never leaves the program a
pending exception. With W32EXC=1, W32NTDLL logs CPU exceptions as well
as raises. With W32EXC=2 a CPU exception's data address and registers follow
(`w32:   addr ... eax ... ebp ... esp ...`).

RaiseException is W32NTDLL's `Rs2W32Raise`, which captures the caller's
registers (as after its return) and runs the same dispatcher.
**RtlUnwind** calls the handlers of the frames above its target with
EXCEPTION_UNWINDING (and EXCEPTION_EXIT_UNWIND for a whole unwind),
takes each off the chain and returns to its caller with the return
value, as Windows on i386 does. Signals and the kernel's own exceptions
(DosKillThread, a guard page) take the default action in a Win32
process: its handlers never see OS/2's.

Each handler is called with a registration of the dispatcher's own at
the head of the chain, as Windows' RtlpExecuteHandlerForException and
ForUnwind put there: an exception raised inside a handler meets it first
and is a nested one (ExceptionNestedException, EXCEPTION_NESTED_CALL on
the record), an unwind that meets the one of another unwind collided
(ExceptionCollidedUnwind: it goes on from where that one had got). MSVC's
`_UnwindNestedFrames` relies on it: after RtlUnwind it links the head it
found back in, which without our registration was one of the program's
frames, and the chain became a loop (a rethrow in a catch block then
spun forever). A chain that goes down the stack ends the search.

`W32EXC=1` logs, after a C++ throw's caller, the frames above it (`from
A<B<C`, the EBP chain while it goes up the stack); `W32EXC=3` logs every
handler the dispatcher calls (`w32:   frame F handler H -> R`) and, for
a CPU exception, the first 32 code addresses on the stack (`w32:
stack ESP: ...`, the calls that led there with stale ones among them).
`W32REG=1` logs ADVAPI32's registry opens and value reads with the
handle or result and four return addresses up the EBP chain (`from
...`), to find the code that reads a value.

Not yet: vectored handlers, the floating point state in the CONTEXT.

### W32NTDLL, W32KERN, W32USER

`userland/w32ntdll` → `\OS2\DLL\W32NTDLL.DLL`:

- `Rs2W32Start(entry, base, peb)`, where a program starts: it registers
  the dispatcher, asks the kernel for the process's PE modules
  (`Rs2W32Modules`, RS2API 433: image bases and module handles,
  dependencies first), gives each with a TLS directory its index and
  thread 1 its block, calls the DLLs' entry points with
  DLL_PROCESS_ATTACH, and then the program's entry point; when that
  returns, the DLLs get DLL_PROCESS_DETACH and the process ends with its
  value. A DLL whose DllMain refuses ends it with
  STATUS_DLL_INIT_FAILED.
- `Rs2W32ThreadAttach`/`Detach`, `Rs2W32ProcessDetach`,
  `Rs2W32InitModules` (for LoadLibrary), `Rs2W32HmteOfBase` and
  `Rs2W32BaseOfHmte`, the unhandled filter; RtlUnwind, RtlRaiseException,
  RtlCaptureContext, RtlZeroMemory/MoveMemory/FillMemory, RtlGetVersion,
  NtCurrentTeb.
- security.rs: RtlCreateSecurityDescriptor, RtlCreateAcl,
  RtlAddAccessAllowedAce, RtlSet{Dacl,Owner,Group}SecurityDescriptor,
  RtlLengthSid, NtOpenProcessToken, NtOpenThreadToken (STATUS_NO_TOKEN),
  NtClose, NtAccessCheck (grants what is asked) and RtlNtStatusToDosError
  (the common codes). They call W32ADV's and W32KERN's functions, looked
  up with DosQueryProcAddr when first used: W32NTDLL loads before them.
- NTDLL's C runtime functions (wcslen, wcscpy, _wcsicmp, sprintf...) are
  W32CRT's: the PE loader binds an NTDLL import W32NTDLL lacks to
  W32CRT's function of that name, W32CRT then being one more import of
  the module (a forwarder in W32NTDLL would make W32CRT, which needs
  W32NTDLL, its dependency). IE 5's SENSCFG.DLL imports some.

`userland/w32kern` → `\OS2\DLL\W32KERN.DLL`, KERNEL32 (about 300 calls),
by area:

| File | What | On |
|------|------|----|
| handles.rs | the handle table (HANDLE = (index + 1) × 4: files, searches, waitable objects); the standard handles start as OS/2's 0, 1, 2 | |
| file.rs | CreateFile (dispositions, share modes, CONIN$/CONOUT$; handles not inherited unless asked), Read/WriteFile, SetFilePointer, sizes, times, attributes, Find*File, Delete/Move/CopyFile, directories, GetFullPathName, temporary files, drives, free space | DosOpen, DosQueryPathInfo, DosFindFirst... |
| mem.rs | VirtualAlloc/Free/Query/Protect, IsBad*Ptr; heaps; GlobalAlloc and LocalAlloc (a fixed block's handle is its address; a GMEM_MOVEABLE block's is its cell's address + 4, kept when GlobalReAlloc moves the block, with a lock count; a moveable block of 0 bytes is discarded until reallocated) | DosAllocMem, DosSetMem, DosQueryMem; a reservation at a given address through `Rs2W32AllocAt` (RS2API 434) |
| sync.rs | threads, waits, events, mutexes, semaphores, critical sections, TLS slots, Interlocked | waitable objects under one lock; a waiting thread waits on its own OS/2 event semaphore, which whoever changes an object posts (and on a MuxWait with the named objects' semaphores) |
| shared.rs | named events, mutexes and semaphores, shared between processes (see "Named objects") | a table in `\SHAREMEM\W32\SYNC` under the named mutex `\SEM32\W32\SYNC`; an event semaphore `\SEM32\W32\SYNC<slot>` per object |
| process.rs | the command line (OS/2's as Windows' one string), the environment (a copy, given to children), CreateProcess (search order, STARTF_USESTDHANDLES, a current directory, DEBUG_PROCESS), exit codes, modules; LoadLibraryEx(LOAD_LIBRARY_AS_DATAFILE) lays the file out as its image (headers and sections at their places) for its resources, running nothing | DosExecPgm, DosWaitChild (children are looked at every 20 ms while waited for), DosLoadModule, DosQueryProcAddr |
| debug.rs | the debug API: WaitForDebugEvent, ContinueDebugEvent, DebugActiveProcess(Stop), DebugBreakProcess, Read/WriteProcessMemory, Get/SetThreadContext (debug registers too), Suspend/ResumeThread of a debuggee's threads, VirtualQueryEx, VirtualProtectEx, GetThreadSelectorEntry (see "Debugging") | DosDebug (and rs2's commands 64-66), `Rs2W32DebugRaise` (RS2API 435) |
| toolhelp.rs | Toolhelp32 snapshots; PSAPI (PSAPI.DLL is W32KERN) | DosQuerySysState |
| mapping.rs | CreateFileMapping, OpenFileMapping, MapViewOfFile(Ex), FlushViewOfFile, UnmapViewOfFile: a paging file mapping is OS/2 shared memory (`\SHAREMEM\W32\name` when named), the same memory in every view and process; a file's is read into each view, and a view with FILE_MAP_WRITE is written back by FlushViewOfFile and UnmapViewOfFile; a SEC_RESERVE mapping's pages stay reserved until VirtualAlloc commits them, in any process (MAPI's shared heap is set up by whoever finds it reserved) | DosAllocSharedMem, DosGetNamedSharedMem |
| profile.rs | INI files: Get/WritePrivateProfileString, -Int, -Section, -SectionNames, -Struct (the bytes in hex and their sum), and WIN.INI's (GetProfileString...); a name without a directory is in the Windows directory | the file read (and written back whole) at each call |
| text.rs | code pages (ANSI and OEM are the process's OS/2 page, 437 or 850, so its bytes need no translation; UTF-16 through that page's table; UTF-8), lstr*, CompareString, LCMapString, GetStringType, GetLocaleInfo (US English) | |
| datefmt.rs | GetDateFormat and GetTimeFormat (the locale's formats or a picture: `d M y g h H m s t`, quoted text; the weekday from the date; TIME_NO*/FORCE24HOURFORMAT), SetThreadLocale (US English only), the Gregorian calendar's GetCalendarInfo and EnumCalendarInfo(Ex) | |
| time.rs | system and local time, FILETIME conversions, time zone (the system's rules as TIME_ZONE_INFORMATION; CONFIG.SYS's `TZ` is kept out of a Win32 program's environment, where C runtimes would misread its OS/2 form, and passed on to its children), tick count, performance counter | DosGetDateTime, `Rs2TimeZone`, DosTmrQueryTime |
| console.rs | the console | VIO and KBD (16-bit, through os2::vio::call16) |
| atom.rs | atoms: local ones in a PM atom table of the process, global ones in PM's system atom table (shared with WIN16's) | WinAddAtom... |
| ipc.rs | named pipes (CreateNamedPipe, Connect/DisconnectNamedPipe, Wait/Call/TransactNamedPipe, Get/SetNamedPipeHandleState, GetNamedPipeInfo; CreateFile opens `\\.\pipe\NAME`, which is OS/2's `\PIPE\NAME`); waitable timers (an event a thread of the timer's sets when due and each period; no completion routine; a name is known in its process only); mailslots fail (ERROR_NOT_SUPPORTED) | DosCreateNPipe, DosConnectNPipe, DosCallNPipe... |
| overlapped.rs | named pipes opened with FILE_FLAG_OVERLAPPED: pending connects, reads and writes, their events and completion ports, GetOverlappedResult, CancelIo(Ex); the pipe is non-blocking and a thread tries again when its semaphore is posted | DosSetNPHState, DosSetNPipeSem |
| vista.rs | what Vista and later added: condition variables, InitOnce, Get/SetFileInformationByHandle(Ex), GetFinalPathNameByHandle, thread attribute lists, CopyFile2... | RS2API.452, 453 |
| comm.rs | BuildCommDCB(AndTimeouts) in MODE's notation (`baud=9600 parity=N ...`) and the old one (`COM1:96,n,8,1,x`), Get/SetDefaultCommConfig (9600 8N1; not kept), CommConfigDialog (ERROR_NOT_SUPPORTED) | |
| misc.rs | versions (XP), system information, the Windows directory (`\WIN32` on the boot drive), errors, FormatMessage (Windows' text for the common system error codes; MAX_WIDTH_MASK drops the line break), OutputDebugString (a debugger's OUTPUT_DEBUG_STRING_EVENT, else the kernel's log), MulDiv | |

Module handles are image bases for PE modules and OS/2 module handles
for rs2's DLLs (GetModuleHandle("KERNEL32") is W32KERN's handle, which
GetProcAddress takes); a system DLL rs2 has only stubs for gets a pseudo
handle (see "Polite stubs"). GetModuleHandle finds only modules the
calling process uses (RS2API 421 op 11), never through DosQueryModuleHandle:
that finds a DLL any process loaded (the kernel keeps it cached) and loads
it into the caller without its DllMain, which the BDE's IDAPI32 then
called into uninitialised. Error codes are OS/2's, which are
Windows' for most numbers.

`userland/w32user` → `\OS2\DLL\W32USER.DLL`: USER32 and GDI32 (stage
2: "Stage 2 as built"); for a console program, MessageBox writes to
standard error (it has no PM queue). MessageBox is PM's WinMessageBox
with rs2's own style bit 0x10000 (MB_RS2_WIN32): the lines break at
Windows' width, 4/5 of the screen less the icon (ReactOS's
SoftModalMessageBox), instead of PM's 2/5.

**Stack alignment.** Windows programs (as OS/2 ones) keep the stack
4-byte aligned, and Rust code for i686 assumes 16: its SSE stores to the
stack fault on a misaligned one. Every exported stdcall function is
therefore reached through a thunk (`src/thunks.rs`, made with
`exports.def` by `tools/scripts/gen_w32_exports.py` from the functions'
signatures) that realigns the stack, copies the arguments and calls it.
Run the script after adding or changing an exported function;
`exports.extra` holds forwarders and fixed ordinals. Callbacks into
Windows code go through a shim that saves the registers and restores the
stack (`rs2_call4`).

### The console

The console is the session's screen. Text goes out with DosWrite while
the colour is the session's; in another colour (SetConsoleTextAttribute)
through VioWrtCharStrAtt, with control characters through VioWrtTTY.
The screen buffer calls (the cursor, filling characters and attributes,
reading and writing cells, scrolling) are VIO's on the whole screen; key
input (ReadConsoleInput, PeekConsoleInput, GetNumberOfConsoleInputEvents)
is KbdCharIn and KbdPeek, with virtual key codes for the letters,
digits, cursor keys, function keys and the editing keys. ReadFile and
ReadConsole on the console read a line with OS/2's line editing.

Not yet: mouse input, Ctrl+C and Ctrl+Break handlers
(SetConsoleCtrlHandler is accepted and does nothing), the window title,
several screen buffers.

**Pseudo consoles** (`pseudocon.rs`: CreatePseudoConsole,
ResizePseudoConsole, ClosePseudoConsole), for terminal programs. The
console is one of the kernel's pseudo terminal sessions
([NETWORK.md](NETWORK.md), "Pseudo terminals"), and CreateProcess starts
a program in it when its attribute list has
PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE. One thread turns the screen's changes
into VT sequences for the output pipe (`crates/vt100`, as TELNETD does; the
lines that scrolled off are sent too), another turns what comes from the
input pipe into keys. CREATE_SUSPENDED does not hold such a program, or any
other. A console has 20 to 132 columns and 4 to 100 rows: in a wider
terminal text wraps at 132, and one with more or fewer rows is drawn wrongly.
CMD's prompt leaves out `$i`, OS/2's line of help over the top line.
A program without a console of its own can attach itself to another's by
process (FreeConsole, AttachConsole), but only to list its processes
(GetConsoleProcessList): terminals ask so whether the shell runs something
before they close it. IntelliJ IDEA did not end without it.

`PTY32.EXE` and `PTY64.EXE` (`pty32.c`) test it: the output of a program
to its end, 300 lines through a screen of 25, keys, colours, sizes, exit
codes, CMD, and closing a console with a program still running.
`NTF32.EXE` and `NTF64.EXE` (`ntf32.c`) test the NTDLL calls that Zig's
library makes itself (NtAllocateVirtualMemory, NtOpenFile,
NtQueryInformationFile, RtlWaitOnAddress...) and C99's float functions in
the UCRT.

### The C runtime (W32CRT)

`userland/w32crt` → `\OS2\DLL\W32CRT.DLL` is the C runtime of every
Windows program that does not carry its own: the loader maps MSVCRT,
MSVCR70 to MSVCR120, UCRTBASE and the UCRT's API sets (`api-ms-win-crt-
runtime-l1-1-0` and the others) to it. It exports both runtimes' names
(about 600): the old one's start-up (`__getmainargs`, `_initterm`,
`__p__iob`, `_iob` and its other variables as data) and the UCRT's
(`_configure_narrow_argv`, `__acrt_iob_func`, `__stdio_common_vfprintf`
and the other `__stdio_common_*`). Functions are cdecl; those with
variable arguments are shims (`exports.extra`, `NAME=va TARGET K`) that
pass the address of the rest to the v-form.

| File | What |
|------|------|
| start.rs | the arguments (split by Windows' rules) and the environment, `_initterm`, atexit and the DLL onexit tables, exit, abort, signals, the C locale |
| mem.rs | malloc and friends (16-byte aligned), `_aligned_malloc` |
| string.rs | strings, wide strings, the character class table (`_pctype`), number conversions, qsort, bsearch, rand (Microsoft's generator) |
| fmt.rs | printf (narrow and wide; three exponent digits for the old runtime, two for the UCRT unless its options say otherwise), scanf, strtod (Rust's exact conversions) |
| io.rs | file descriptors over Windows handles; text mode (CR LF, Ctrl+Z) |
| stdio.rs | FILE streams: MSVCRT's FILE layout, stdin/stdout/stderr the first three of `_iob` (old `getc` macros reach `_filbuf`); line buffering on a terminal |
| fs.rs | remove, rename, `_stat` in all six layouts, `_findfirst` in all four, directories, `_fullpath`, `_splitpath` |
| math.rs | <math.h> on the x87 unit (core has only `abs`), the FPU control calls |
| time.rs | time, localtime and gmtime (32- and 64-bit), mktime, strftime, clock |
| misc.rs | setjmp/longjmp (longjmp runs the `__finally` blocks it leaves through RtlUnwind), `_beginthread(ex)`, system and `_spawn*`/`_exec*` (CreateProcess), the environment, conio |
| seh.rs | Visual C++'s `__try`/`__except`/`__finally` (`_except_handler3`: the scope table, filters and `__finally` blocks run with the function's EBP, `__except` blocks jumped to), `_XcptFilter`, `_seh_longjmp_unwind`, `_ftol`, `_adjust_fdiv`, `_sys_errlist`, `_mktemp` |
| cxxeh.rs | Visual C++'s C++ exceptions: `_CxxThrowException` (SEH 0xE06D7363) and `__CxxFrameHandler` (the FuncInfo's unwind map and try blocks; the catch object copied, by reference or by its copy constructor; `throw;`; the frame's stack pointer slot, EBP-0x10, kept across the catch block, which sets it for try blocks inside it), `exception`'s and `type_info`'s members |
| cxx.rs | the little of MSVCP60 (Visual C++ 6's C++ library, mapped to W32CRT) programs import for `new`: `std::bad_alloc`, `std::_Xlen`, `std::_Xran` |

`abort` writes its callers' return addresses to the kernel's log
(`w32crt: abort, callers ...`): look them up in the program's map.

C++ names hold `@`, which ELF reads as a symbol version: `exports.extra`
exports them as `NAME=symbol` of plain symbols.

MinGW-w64's i686 GCC uses SJLJ exceptions and links winpthreads, which
needs the program's own TLS callbacks to run before its entry point and
`DuplicateHandle(GetCurrentThread())` to work for thread 1: both do.

### Building the test programs

`userland/win32test/build.sh` builds them with Open Watcom v2's NT target
(`wcl386 -bt=nt`), installed as for the Win16 programs (docs/WIN16.md,
"Building the test programs"), and with MinGW-w64 (`brew install
mingw-w64`: `i686-w64-mingw32-gcc`, which links against the UCRT unless
told otherwise); `cargo xtask build` puts them on drive C: as
`C:\RS2\*.EXE`:

- `HELLO32.EXE`: the hello world; prints its arguments and PATH, ends
  with exit code 3.
- `W32DLL.DLL`: a DLL with a DllMain that counts its calls, exporting a
  function, a variable and a function that finds its own base.
- `W32TEST.EXE`: the checks, in groups BASIC FILE MEM THREAD SEH PROC
  STR TIME CON DLL (`W32TEST GROUP...` runs some); it imports W32DLL
  (its import library from the DLL) and starts HELLO32.
- `MTEST.EXE`, `MTESTM.EXE`: the C runtime's checks (`mtest.c`):
  arguments, environment, strings, conversions, printf and scanf, math,
  files in text and binary mode, `_stat`, time, setjmp, threads, wide
  characters; MTEST imports the UCRT's DLLs, MTESTM MSVCRT.DLL (linked
  against `libmsvcrt-os.a`). Both end with `mtest done: 0 failure(s) in
  43 checks`.
- `MCPP.EXE`: C++ (`mcpp.cpp`, static libstdc++): static constructors,
  std::string, vector, map, unique_ptr, exceptions.
- `DDECLI32.EXE`, `DDESRV32.EXE`: DDE between two processes
  (`ddecli32.c`, `ddesrv32.c`). DDESRV32 is a DDEML server (RS2DDE|Clock,
  the names of WIN16's DDESRV16); DDECLI32 starts it (CreateProcess)
  when no server answers, talks to it in WM_DDE_* messages (requests,
  a poke, executes, an advise loop, a refused item, its terminate),
  then with DDEML (synchronous and TIMEOUT_ASYNC transactions, an
  advise loop, DdeQueryConvInfo, XTYP_DISCONNECT as the server quits)
  and ends with `ddecli32 done: 0 failure(s)`. `DDECLI32 16` does the
  same with WIN16's DDESRV16. Meanwhile an instance of DDECLI32's sees
  the server process's XTYP_REGISTER (with its instance-specific name)
  and XTYP_UNREGISTER, and a monitor its MF_CONV, MF_LINKS,
  MF_CALLBACKS and MF_POSTMSGS (XTYP_MONITOR) across the processes.
  Then held callbacks: with a DDEML server of its own process
  (EC_DISABLE, EC_QUERYWAITING, EC_ENABLEONE, EC_ENABLEALL, a
  synchronous request timing out, CBR_BLOCK, DdeAbandonTransaction,
  DdeQueryConvInfo of a held transaction) and with the other process's
  (its `[block]`: the next request's callback answers CBR_BLOCK; its
  advise data held by the client).
  Delphi 7's VCL DDE components (DdeMan) are checked by hand with
  `userland/win32test/delphi`: DDESRVD (TDdeServerConv, TDdeServerItem)
  and DDECLID (TDdeClientConv, TDdeClientItem: OpenLink, which starts
  the server itself, RequestData, PokeData, ExecuteMacro, an advise
  link) against each other and against DDESRV32, DDESRV16 and PMXTEST
  DDEMLSERVER. Build a FAT disk of the three files (`cargo xtask disk`
  from a temporary work/disk.txt) and run `--hdd work/d7.img
  --virtio-disk DISK --mem 1024M --init 'CMD.EXE /C F:\DT.CMD'` (a copy
  of work/d7.img, Delphi 7 on E:): `ddedelphi done: 0 failure(s)`. Two
  Delphi 7 quirks the programs step around: TDdeClientItem.Destroy
  frees its Lines before its conversation's OnDetach clears them (free
  the item's link first, `DdeItem := ''`, while the conversation is
  open), and a DdeMan server that ends with a conversation still open
  faults in its finalization: FreeAndNil(ddeMgr) clears ddeMgr before
  TDdeMgr.Destroy frees the open conversations, whose
  TDdeSrvrConv.Destroy reads ddeMgr.DdeInstId (a nil read, on Windows
  as here; DDESRVD ends once its client has closed the conversation,
  OnClose).
  `DDECLI32 START` only starts DDESRV32 and
  returns once it answers: `--init 'CMD.EXE /C RS2\DDECLI32.EXE START &
  RS2\DDECLI16.EXE'` has WIN16's client talk to the Win32 server
  (`ddecli16 done: 0 failure(s)`). Last (alone: `DDECLI32 PM`) it
  talks to a PM program's DDE server, `PMXTEST DDESERVER`
  (PMXTEST|System), in messages (a request, a poke, an execute with its
  commands back, the terminate) and with DDEML (DdeConnect, a request, a
  poke, an execute, DdeDisconnect), then a PM program's DDEML server,
  `PMXTEST DDEMLSERVER` (PMXDDEML|Test; before it, a monitor sees PMXTEST
  DDESERVER's own DDESTRUCT come to DDECLI32 as MF_POSTMSGS
  WM_DDE_DATA): its XTYP_REGISTER and
  XTYP_UNREGISTER reach DDECLI32's instance and its XTYP_EXECUTE
  callback DDECLI32's monitor. The other way
  round, `RS2\PMXTEST.EXE DDEW32` (userland/pmxtest, a PM DDE client)
  starts DDESRV32 and talks to it in PM's DDESTRUCTs: a poke, requests,
  executes, an advise loop with its ACKs, a refused item and the
  server's WM_DDE_TERMINATE as it quits (`pmxtest done: 0 failure(s)`);
  `PMXTEST DDEW16` makes the same checks with WIN16's DDESRV16
  (docs/WIN16.md).
- `GUI32.EXE`: stage 2's checks (`gui32.c`, `gui32.rc`): a MinGW GUI
  program (`-mwindows`) with a menu, accelerators, strings, an icon and
  a dialog in its resources. See "Stage 2 as built".
- `KERN32.EXE`, `KERN64.EXE` (`kern32.c`): the Vista and later KERNEL32
  calls, overlapped named pipes, handles a child inherits, the heap under
  load, delete-on-close, task dialogs, and newer calls of CRYPT32,
  ADVAPI32 and WS2_32.
- `LIB32.EXE` (`lib32.c`): Winsock, SHELL32, SHLWAPI and COMCTL32 where
  Win64's structures differ, and the exports' numbers; as LIB64 the same
  for 64-bit programs (docs/WIN64.md). ADV64, CLIP64, VAR64, HLINK64,
  SIG64, GDIP64, MM64, ODBC64, IE64 and GL64 are the 64-bit builds of the
  programs below.
- `AVX32.EXE`, `AVX64.EXE` (`avx.c`): the YMM registers over thread
  switches, exceptions and in CONTEXTs. `DBG32.EXE`, `DBG64.EXE`
  (`dbg64.c`): a debugger and its program: breakpoints, single steps,
  watchpoints, first and last chances, registers read and changed.
- `ADV32.EXE`: stage 3's checks (`adv32.c`): ADVAPI32, OLE32 and
  OLEAUT32 (with type libraries and out-of-process COM,
  `com/adv32com.c`: `ADV32 comserver` is its local server), and the
  polite stubs. See "Stage 3 as built" and "Out-of-process COM".
- `CLIP32.EXE` (`clip32.c`): the clipboard, OLE's clipboard and OLE 1
  objects, monikers, number formats. `VAR32.EXE` (`var32.c`): OLEAUT32's
  VARIANT operators and conversions, VarFormat, records.
- `ODBC32.EXE` (`odbc32.c`): the ODBC driver manager's checks, against
  three builds of a test driver (`odbcdrv.c`); `ODBCAD32.EXE` is the data
  source administrator. See "ODBC".
- `KEYLOG32.EXE` (`keylog32.c`): an edit control that logs the keyboard
  messages it and its window get, with the edit's text and selection,
  to the kernel log (accelerators Ctrl+F12 and Ctrl+B). Drive it with
  QEMU's `send-key` to check that keys and shortcuts arrive: a key an
  accelerator took must not leave its character for a later press of
  the same key (Ctrl+B, then "b"), and Ctrl+A selects all. `KEYLOG32
  poll` logs GetAsyncKeyState of a few keys every 300 ms: 8001 then 8000
  while one is held, 0001 once for one tapped in between.
- `WHEEL32.EXE` (`wheel32.c`): a multi-line edit, a list box, a tree
  view and a list view (list mode; report mode with `WHEEL32 report`) of
  100 lines that log every `WM_MOUSEWHEEL` (`WM_MOUSEHWHEEL`) they and
  the main window get, with where each has scrolled to. PM's wheel
  message (PM.md, "The mouse wheel") becomes `WM_MOUSEWHEEL`
  (`WM_MOUSEHWHEEL`): wParam the amount (120 a notch) and the button and
  shift keys, lParam the pointer in screen coordinates. It goes to the
  window under the pointer (as Windows 10 does), or the one with the
  capture, and `DefWindowProc` passes it to the parent (PM's default,
  through the window's PM client). How the controls scroll, as Windows'
  do:
  - the multi-line edit, the list box and the tree view: three lines a
    notch;
  - the list view: three rows a notch in the report and details views,
    half icon cells in the icon views, and one column a notch sideways in
    list mode, whose columns run across. `WM_MOUSEHWHEEL` scrolls it
    across.
  - The list view and the tree view keep what is short of a line for
    the next message (`ctl::wheel_lines`), for wheels finer than a
    notch.
  - The tree view shows its vertical scroll bar when its rows need one,
    unless `TVS_NOSCROLL`, as Windows' does: the program need not set
    `WS_VSCROLL`. Likewise the horizontal bar while a row is wider than
    the window, unless `TVS_NOHSCROLL` (`WM_HSCROLL`, and
    `WM_MOUSEHWHEEL` three indents a notch). Each item keeps its text's
    width; text given on request (`LPSTR_TEXTCALLBACK`, as Delphi's
    `TTreeNodes` give theirs) is measured when painted, as on Windows,
    since Delphi sets a node's text only after inserting it. WHEEL32's
    node 1 is such an item, wider than the tree.
  - As on Windows, `SetScrollInfo` and `SetScrollRange` with a range
    bring the bar to a window made without it, and `ShowScrollBar`
    gives a window without a border a `Win32Frame` to hold the bar.
    Borland's own tree in Delphi's Browser and Code Explorer counts on
    both; before, its bars never showed.

  Checked in the Delphi 7 IDE: the wheel in File > New > Other (an
  icon-view list view, half cells a notch), Component > Configure
  Palette (report view, three rows a notch), and the Browser's
  (Ctrl+Shift+B, after Ctrl+F9) member tree; the Browser's class tree
  and the Code Explorer now get their horizontal bars.

  WHEEL32 also logs how long each control takes to paint. `WHEEL32
  check` runs layout checks on the list mode's cells, which follow the
  widest item and the font: a longer item or text widens them, the font
  makes them taller, and they narrow again after a delete, the old text
  or the old font (`wheel32 checks: 0 failed of 7`). The list view
  measures the cell width and the font's height once and again after
  any change to them (`forget_sizes`). Before, every item's place
  measured every item's text with a new DC, so a list-mode paint of
  100 items took 1.1 s under QEMU; now 50 ms (report view 30 ms).
  `WHEEL32 quit=N` ends it after N seconds, for the profiler
  (`profile=WHEEL32.EXE`, started from `CMD /K`: the report comes when
  the process ends, which as init it does not get to).

  Tested: `cargo xtask run --init "RS2\WHEEL32.EXE"` with `{mouse_abs}`
  and `{wheel down}`, and the horizontal wheel through the PS/2 mouse
  (`-- -machine vmport=off`, `{mouse_move}` to the list view,
  `{wheel right}`).
- `REGIMP.EXE FILE.REG` (`regimp.c`): not a test; merges a REGEDIT4
  file into the registry, as `regedit /s` does (see "Delphi 7").
- `REGSVR32.EXE [/s] [/u] FILE.DLL` (`regsvr32.c`): registers a COM
  server (its DllRegisterServer), as Windows' regsvr32 does.
- `REGQ.EXE HKCR\KEY` (`regq.c`): prints a key, its values and subkeys,
  as `reg query KEY /s` does.
- `REGBENCH.EXE [N | multi]` (`regbench.c`): the registry under an
  installer's load (N keys ten levels deep with two values, timed) and
  shared by three processes writing at once (docs/PM.md, "The
  registry's database").
- `RUNDLL32.EXE FILE.DLL,ENTRY [ARGS]` (`rundll32.c`): calls a DLL's
  entry point (ENTRYW, ENTRYA, then ENTRY), as Windows' rundll32 does.
- `CONTROL.EXE FILE.CPL[,@N][,EXTRA]` (`control.c`): opens a Control
  Panel applet through SHELL32's Control_RunDLL.

A load that fails names the import in the kernel's log
(`loader:` lines); `apitrace=W32TEST` on the kernel command line traces
the program's OS/2 calls, among them W32KERN's on its behalf.

## Stage 2: windows on a core shared with WIN16

### Stage 2 as built

| Part | State |
|------|-------|
| USER32: classes, windows, messages (A and W), painting, timers, properties | done |
| GDI32: DCs, objects, text, shapes, bitmaps, DIBs, DIB sections, regions, palettes, fonts | done (no paths or world transforms) |
| Menus and accelerators (PE resources, MENUEX, MENUITEMINFO) | done |
| Dialogs (DLGTEMPLATE, DLGTEMPLATEEX) and BUTTON, STATIC, EDIT, LISTBOX, COMBOBOX, SCROLLBAR | done. Owner-drawn items come with the DC clipped to the item and the clip put back after, as Windows does; GetClipRgn gives a DC's clip region back (VCL's TCheckListBox saves it, clips its check box and selects it back: without a clip to save, the rest of each item was clipped away, so D7's Install Packages list showed only check boxes) |
| The clipboard (every format; clip.rs), the caret, icons and cursors from resources | done |
| MSIMG32 (AlphaBlend, TransparentBlt, GradientFill) | done, on the pels |
| WIN16 as a facade over the 32-bit core | done (docs/WIN16.md, "One window manager") |
| MDI (MDICLIENT, DefFrameProc, DefMDIChildProc, CreateMDIWindow) | done |
| Hooks (WH_CALLWNDPROC, WH_GETMESSAGE, WH_KEYBOARD, WH_MSGFILTER) | done |
| Printing: printer DCs, StartDoc...EndDoc, Escape, PrintDlg | done (PageSetupDlg not yet) |
| COMDLG32: Open, Save As, Color, Font, Find, Replace, Print, Print Setup (A and W), GetFileTitle | done (PageSetupDlg fails) |

`GUI32.EXE` passes `gui32 done: 0 failure(s) in 280 checks`
(`cargo xtask run --headless --timeout 120 --init "RS2\GUI32.EXE"`;
`RS2\GUI32.EXE WAIT` keeps its window and dialog up; `OPEN`, `COLOR` and
`FONT` leave that common dialog up, for a screenshot).

**The order changed.** The plan below moves WIN16's 16-bit-independent
code into crates first, and builds the Win32 DLLs on them. WIN16's
USER and GDI turned out to be 16-bit throughout: far pointers in
messages, 16-bit wParams, Win16 structure layouts in every call. So the
32-bit form came first instead: W32USER is WIN16's window manager, GDI,
dialogs and controls ported to 32 bits (as Wine's USER32 is the core
and its USER.EXE16 a thunking layer over it). Then WIN16 became a facade
over it (16-bit messages and structures translated to the 32-bit ones,
as Wine's WINPROC_CallProc16To32 does; docs/WIN16.md, "One window
manager"): MDI, hooks and printing moved to W32USER first, and WIN16's
own copies went. A fix to the window manager is made once.

**One DLL.** USER32, GDI32 and MSIMG32 are all W32USER (the loader maps
the three names, and W32KERN's GetModuleHandle does): windows, DCs and
GDI objects share their state, as WIN16's one DLL does. Handles stay
the small numbers WIN16 gives out, in ranges of their own: GDI objects
0x0100 and up, windows 0x4004, DCs 0x8002, menus 0xA004, icons 0xE000;
accelerator tables 0x000A0000 and up.

**Text** is kept in the process's code page; a window whose procedure
takes W messages (its class registered with RegisterClassW,
SetWindowLongW(GWL_WNDPROC), a dialog of DialogBoxParamW) gets the W
form of WM_SETTEXT, WM_GETTEXT, WM_CREATE's CREATESTRUCT, WM_CHAR...,
converted in `wnd::call_conv`; SendMessageW to an A window converts the
other way. GetMessageW gives WM_CHAR's character in UTF-16.

Wide text drawn or measured (TextOutW, ExtTextOutW, GetTextExtent*W) keeps
the characters the code page lacks: PowerPoint's bullets and Word's quotes
under code page 850. They are drawn one by one from the font's outlines
through PMWIN 9040 and 9041 (`Rs2GpiCharAtU`, `Rs2GpiCharWidthU`; `Beyond`
in gdi.rs), with the nearest byte character where the font has no such
glyph. Symbol fonts of programs draw U+F000 + code. WideCharToMultiByte
gives the nearest character too, unless WC_NO_BEST_FIT_CHARS.

**Polygons** are filled without their right and bottom edges, which are
the pen's (PM's areas have their boundary): `region::polygons_in`, in
device units; printers keep PM's areas. **Icons** are drawn at the size
asked for, from the nearest image of their group (LoadImage, CopyImage);
a class with no small icon has its icon at 16 x 16 as GCL_HICONSM.

**Built-in procedures.** DefWindowProc, DefDlgProc and the controls'
procedures are Rust functions; programs see the addresses of their
exports (the realigning thunks: `Rs2ButtonProc`, `Rs2EditProc`...), so
subclassing and CallWindowProc work, and calls from the window manager
go to the Rust function directly.

**Threads.** A thread gets a PM message queue on its first window or
message call. A window belongs to the thread that made it; SendMessage
to another thread's window is PM's WinSendMsg of a private message
(`XSEND_A`/`XSEND_W`), which that thread's window procedure takes while
the sender waits. The window manager's tables are not locked: programs
that make windows on several threads at once are not safe yet.

**DIB sections** are a PM bitmap and the program's buffer (DosAllocMem),
kept in step around each GDI call that uses one: the buffer goes into
the bitmap before the call reads it, the bitmap back into the buffer
after a call drew into it. PM's bitmaps are bottom-up with 1, 4, 8 or 24
bits per pel: top-down DIBs and 16/32-bit ones (BI_RGB, BI_BITFIELDS)
are converted (`gdi32::normalize_dib`, `read_dib`).

**Dialogs** take their base units from the template's font (DS_SETFONT;
MS Shell Dlg is MS Sans Serif): the average width of the letters and the
height, as Windows computes them, so dialogs come out their designed
size; every control gets WM_SETFONT.

**Found on the way**: PM's frame destruction does not send WM_DESTROY
to a frame's client, so DestroyWindow sends WM_DESTROY itself (before
the children hear theirs) and WM_NCDESTROY after; W32USER's imports of
W32KERN must be declared `extern "stdcall"` (W32KERN's exports pop their
arguments).

**COMDLG32** is W32USER too (comdlg.rs): WIN16's common dialogs with
Win32's structures (OPENFILENAME, CHOOSECOLOR, CHOOSEFONT, FINDREPLACE),
their strings A or W as the call was, and the dialogs' templates built
as 32-bit DLGTEMPLATEs in MS Sans Serif 8 with dlgs.h's control IDs, so
a program's own template (the *_ENABLETEMPLATE flags) works with them.
Hooks get every message first, in their call's form. Explorer-style
dialogs (OFN_EXPLORER) look like the old ones here; their hook is, as on
Windows, the dialog procedure of a child dialog (the program's template,
kept hidden for now, or an empty one), which gets WM_INITDIALOG with the
structure and WM_NOTIFY's CDN_INITDONE, CDN_SELCHANGE, CDN_FOLDERCHANGE
and CDN_FILEOK (a nonzero DWL_MSGRESULT keeps the dialog open), and asks
the dialog CDM_GETSPEC, CDM_GETFILEPATH, CDM_GETFOLDERPATH,
CDM_SETCONTROLTEXT and CDM_HIDECONTROL. Delphi's CLX takes the chosen
file's name on CDN_FILEOK (MyBaseExplorer's Open found no file before);
VCL's hook centres the dialog. A relative initial directory (CLX's ".")
is the current directory's. GUI32 drives each dialog through a hook
that posts OK, and checks an Explorer hook's notifications.

**WIN16's host.** W32USER serves Windows 3.x tasks too: WIN16 registers
as its host (`kern.rs`), which calls 16-bit procedures (kept as
0xFFFF0000+n handles), runs the task's side of the message loop, gives
W32USER the program's NE resources in Win32's forms, and translates PM
messages only WIN16 knows. Without a host W32USER looks up W32KERN's
calls when first used, so it needs no W32KERN in a Win16 task.

**MDI** is WIN16's in Win32's message forms (MDI children are PM frames
inside the client). A press on a child brings it up. A child that closes
loses its activation first (WM_NCACTIVATE, WM_MDIACTIVATE; the last one
is also hidden) and is destroyed then, and no child window gets
WM_ACTIVATE: Access frees a window's data in WM_DESTROY and crashed on
either. **Hooks** are chains per kind called by the window
manager (WH_CALLWNDPROC as a message is sent, WH_KEYBOARD and
WH_GETMESSAGE in GetMessage, WH_MSGFILTER in the dialog loop);
**printing** is WIN16's on rs2's spooler, with PrintDlg's hDevMode and
hDevNames in global memory. GUI32 checks all three.

**A program's own non-client area**: a plain window (not a PM frame)
hears WM_NCCALCSIZE after WM_NCCREATE and on SWP_FRAMECHANGED.
DefWindowProc takes off the standard parts (border, caption, scroll
bars), and what the program takes off beyond them is kept as the
window's extra insets. A window that has some gets a `Win32Frame` if it
had none, its client is laid out inside them, and the frame sends
WM_NCPAINT after painting its own border. GetWindowDC of a plain window
is a DC on its `Win32Frame`, in window coordinates, with the client
clipped out. VCL uses this for BorderWidth, BevelKind and the edges of
toolbars and action bars (the frame of Delphi's pop-up menus). GUI32
checks it. For windows with a PM frame see "Windows without a frame"
(stage 3).

**Enhanced metafiles** (emf.rs): CreateEnhMetaFile's DC is a memory DC
that draws as usual and also records what it is asked as Windows' EMR
records (state changes, selected pens, brushes and fonts as object
records, lines, shapes, polygons, text as EMR_EXTTEXTOUTW with the
advances, blits and DIBs as EMR_STRETCHDIBITS with the source's pels,
clipping, paths). FillRect, FrameRect, InvertRect and DrawText record
too (DrawText's lines are laid out on the DC, then recorded as text).
GetDeviceCaps of it answers for the reference device. CloseEnhMetaFile
makes a real EMF (header with bounds, frame, device size and
description; EOF), GetEnhMetaFileBits / SetEnhMetaFileBits / CopyEnhMetaFile
/ GetEnhMetaFile / GetEnhMetaFileHeader / GetEnhMetaFileDescription
work on its bytes (a file name writes or reads one). PlayEnhMetaFile
fits the frame to the rectangle and plays the records through the
target's own calls, keeping the metafile's mapping mode apart; it takes
EMFs from elsewhere too (the 16-bit point records, EXTCREATEPEN, DIB
pattern brushes, SETDIBITSTODEVICE). Delphi's TMetafile and
TMetafileCanvas use them; GUI32 records, saves, loads and plays one.
Windows metafiles (WMF: SetWinMetaFileBits) are not converted yet.

**Not yet**: world transforms; PageSetupDlg; the
other kinds of hook (WH_CBT, WH_MOUSE...); WM_MOUSELEAVE, WM_MOUSEWHEEL; a
window's region; fonts are WIN16's mapping of faces onto rs2's (no
TrueType files). GetGlyphOutline (glyph.rs) gives metrics, 1-bit and grey
bitmaps, and GGO_NATIVE / GGO_BEZIER outlines through the MAT2, from the
outline file PM draws the face with (IBM's Type 1 in PSFONTS, else
Liberation); unhinted, and not by glyph index (GGO_GLYPH_INDEX).
GetOutlineTextMetrics gives the TrueType faces' (Arial, Courier New,
Times New Roman) OUTLINETEXTMETRIC from the same file's design metrics
(head, hhea, OS/2 and post, or a Type 1 font's FontInfo; gpi's
`Outlines::design`), named as the Windows face; 0 for the raster faces,
as on Windows. GetKerningPairs gives the same faces' pairs at their size:
TrueType's kern table (format 0, as Windows; GPOS is not read), or a
Type 1 font's PSFONTS\PFM\*.PFM.
GetFontLanguageInfo says GCP_USEKERNING for a face with pairs and
nothing else (GetCharacterPlacement does no reordering or shaping).
GetFontData reads the face's TrueType file (a table, or all of it):
rs2's Liberation file for the family and style, also where PM draws
the face with IBM's Type 1 font, which it is metric compatible with.
GetFontResourceInfo(W) tells what a font file holds (gpi's `fontfile`:
TrueType, OpenType, collections and .FON modules; a bare name is
looked for in PSFONTS): the font count, description, LOGFONTs, whether
it is TrueType and its path. AddFontResource(Ex) adds a TrueType file's
family as a Windows face (each style's file to the one face), or a
.FON's raster fonts (a face per family, its sizes the fonts' cell
heights): PM draws them from the file (`GpiLoadFonts`, which takes
Windows' FNT fonts too), the glyph functions read a TrueType face, and
EnumFonts lists them unless FR_NOT_ENUM; RemoveFontResource(Ex) takes
them away. AddFontMemResourceEx does the same with a file's bytes (PM's
private `Rs2GpiLoadFontData`), for the process and not listed, until
RemoveFontMemResourceEx. A family named as a built-in face stays the
built-in one; collections and CFF outlines are not added.
GDI paths are kept (path.rs): between BeginPath and EndPath the line
and shape calls (MoveToEx, LineTo, the poly calls, PolyBezierTo,
PolyDraw, ArcTo, AngleArc, Rectangle, RoundRect, Ellipse, Arc, Pie,
Chord) add figures instead of drawing, arcs as lines along the curve
and text not at all; GetPath gives them back, and StrokePath, FillPath,
StrokeAndFillPath, PathToRegion, SelectClipPath, FlattenPath and
WidenPath use them. gdi2.rs has the less common calls: the arc
direction (which Arc, Pie, Chord and ArcTo follow), the miter limit,
the bounds rectangle, SetRelAbs, the colour adjustment and the DC pen
and brush colours are kept and reported back; LineDDA,
CombineTransform, PlgBlt (an upright parallelogram is StretchBlt,
another drawn pel by pel), PolyTextOut, TranslateCharsetInfo,
EnumObjects (the 16 VGA colours' pens and brushes, the hatches),
GetCharWidthFloat, GetCharWidthInfo (the most negative A and C widths
and the narrowest advance), GetFontRealizationInfo (outline flag,
instance, the simulated bold and italic), GetTextFaceAliasW (the face
name a font was asked for when another face draws it),
GetFontAssocStatus (no font association), GdiComment (into a metafile
being recorded), meta
and random regions (from the clip box), colour spaces (kept;
LCS_sRGB stock), ICM (no profiles; every colour in gamut) and the
gamma ramp (kept; the display is not changed).
CreateScalableFontResource writes the .FOT as a copy of the TrueType
file.
Windows metafiles (wmf.rs): PlayMetaFile, EnumMetaFile and
PlayMetaFileRecord make the records' GDI calls on the DC; CreateMetaFile
records into an enhanced metafile DC and CloseMetaFile converts what it
recorded to WMF records, as GetWinMetaFileBits does (stock objects
become objects of the metafile; Béziers become polylines; paths and
clip regions are left out); SetWinMetaFileBits plays a WMF into an
enhanced metafile; GetMetaFile skips a placeable header. EnumEnhMetaFile
calls its procedure for each record with the handle table (the
metafile first), and PlayEnhMetaFileRecord plays one in it.
USER32's less common calls are in user2.rs: window arrangement
(CascadeWindows, TileWindows, an MDI client's through its messages),
DrawCaption, GetTitleBarInfo, GetMenuBarInfo, GetComboBoxInfo,
PrintWindow (what the screen shows), GetCursorInfo, GetLastInputInfo
(PM's idle time), the layered attributes and display affinity (kept),
DPI (everything is at the system DPI; the awareness contexts are kept
and reported, nothing is scaled), raw input (a mouse and a keyboard are
listed and registrations kept; no WM_INPUT comes), pointer and touch
input (no devices), the W character helpers, SendMessageCallback
(the callback right after the send), DDE lParam packing, EnumProps(Ex),
the one window station and desktop, CreateCursor and cursors and icons
from .cur and .ico files (LoadCursorFromFile, LoadImage's
LR_LOADFROMFILE), QueryDisplayConfig and its kin (one display), and
the undecorated aliases (IsDialogMessage, TranslateAccelerator,
CallMsgFilter, BroadcastSystemMessage, RealGetWindowClass,
GetWindowModuleFileName).
DDE crosses processes (dde.rs). WM_DDE_* messages to another process's
window (a Win32 program's, `0x40000000 | its PM client`, or a Windows
task's) go as WIN16's go between tasks: `W16X | message` with the
sender's PM window and lParam's 16-bit words (atoms, ACK status, the
format). A memory block in lParam (hData, hOptions, hCommands) is
copied into giveable shared memory, given to the receiver and named by
its tiled selector, as a WIN16 GMEM_DDESHARE block is; the receiver
copies it into a GlobalAlloc block of its own. Posted ACK, DATA, POKE
and ADVISE are unpacked on the way out (the sender's packed lParam
freed) and packed again for the receiver (PackDDElParam); the ACK sent
in answer to WM_DDE_INITIATE is not packed. Each side frees what
Windows would: the sender its block once the receiver acknowledges one
with fRelease (or an advise's options); the receiver's copy has
fRelease set and is freed for it on a negative ACK; a WM_DDE_EXECUTE's
commands come back to their sender with the ACK, as its own handle.
SendMessage(HWND_BROADCAST, WM_DDE_INITIATE) also goes to the other
processes' top-level windows. Global atoms are PM's system atom table
(W32KERN's atom.rs), shared with WIN16. WIN16 takes Win32 windows as
its peers, so a Win32 program and a Windows task hold a conversation
either way. PM programs' DDE servers are bridged as WIN16 bridges them:
the broadcast also goes to PM's DDE (WinDdeInitiate with the atoms'
names); a PM server's WM_DDE_INITIATEACK (sent) becomes the client's
WM_DDE_ACK, and its DDESTRUCTs (WM_DDE_DATA, ACK, TERMINATE) Windows'
messages with GlobalAlloc blocks (zeroed, a byte over: PM text need
not end in a NUL), atoms and packed lParams; the client's REQUEST,
POKE, EXECUTE, ADVISE, UNADVISE, ACK and TERMINATE become DDESTRUCTs
(WinDdePostMsg), with its block freed when the server takes it and an
execute's commands given back with the ACK. PM programs' DDE clients
reach Win32 servers the other way round: PM's WM_DDE_INITIATE
(WinDdeInitiate sends it to every top-level window; a frame passes it to
its client) becomes Windows' WM_DDE_INITIATE with atoms of the names
(not one from a Win32 or Windows window: those send Windows' own), the
server's WM_DDE_ACK in answer becomes WinDdeRespond, the client's
DDESTRUCTs (REQUEST, POKE, EXECUTE, ADVISE, UNADVISE, ACK, TERMINATE)
Windows' messages with GlobalAlloc blocks (a refused poke's or advise's
freed for the server; an execute's let go with its ACK), and the
server's DATA, ACK and TERMINATE DDESTRUCTs (a released DATA block
freed once sent, or once acknowledged when an ACK is asked for).
DDEML (ddeml.rs): DdeInitialize, DdeNameService (XTYP_REGISTER to this
process's other instances), DdeConnect and DdeConnectList
(XTYP_CONNECT, XTYP_WILDCONNECT, XTYP_CONNECT_CONFIRM),
DdeClientTransaction's requests, pokes, executes and advise loops
(DdePostAdvise: XTYP_ADVREQ, XTYP_ADVDATA), synchronous and
asynchronous (XTYP_XACT_COMPLETE), string and data handles,
DdeQueryConvInfo, DdeDisconnect(List) and DdeReconnect. Between the
instances of one process a client's transaction calls the server's
callback directly (an asynchronous one completes before it returns).
With anyone else DDEML speaks the messages, as Windows' does: each
instance has a hidden window (class RS2DDEML) that answers
WM_DDE_INITIATE for its services and holds its client conversations,
each server conversation a window of its own; DdeConnect asks the
process's own instances first, then broadcasts WM_DDE_INITIATE. A
synchronous transaction runs the thread's messages until its answer
comes or the timeout passes (DMLERR_*ACKTIMEOUT). So a Win32 DDEML
client reaches Win32 DDEML or DDE-message servers in other processes,
Windows tasks' (WIN16's DDEML) and PM programs' DDE servers, and all
of them reach a Win32 DDEML server. Registrations and monitors reach
other processes as WIN16's DDEML sends them between tasks
(docs/WIN16.md): every instance is in a shared list
(`\SHAREMEM\WIN16\DDEML`: its window's PM window and afCmd), so
DdeNameService's XTYP_REGISTER and XTYP_UNREGISTER (hsz2 the
instance-specific `NAME(0xHHHHHHHH)`) reach every process's instances
(DDEML's message 0x3EE) and a monitor (APPCLASS_MONITOR with MF_ flags)
gets every process's events (0x3EF): MF_HSZ_INFO, MF_SENDMSGS and
MF_POSTMSGS (each WM_DDE_* message a Win32 program sends or posts),
MF_CALLBACKS, MF_ERRORS, MF_CONV and MF_LINKS (told by the client, or
by the server when its client is no DDEML client; DDEML's windows have
the PM window ID 0xDDE1). The structure travels in WIN16's 16-bit form,
string handles as atoms the monitor holds; a Win32 monitor gets Win32's
MON*STRUCT (MONCBSTRUCT 120 bytes, MONMSGSTRUCT 72) with HSZs of its
own and hTask the sender's process ID, and a Windows task's monitor
sees Win32 programs' DDE; PM's PMDDEML is in the list too, so its
registrations and monitor events and Windows' cross (docs/PM.md); a
monitor that asks for MF_SENDMSGS or MF_POSTMSGS gets PM programs' own
DDE messages too (PMDDEML's hooks, set for it).
Callbacks are held as Windows holds them:
DdeEnableCallback(EC_DISABLE) of a conversation (or all of an
instance's, and those it makes), or a callback's CBR_BLOCK, holds what
would call that conversation's callback (another process's requests,
pokes, executes, advises and advise data; this process's partner's
transactions, XTYP_ADVREQ and XTYP_ADVDATA; XTYP_XACT_COMPLETE) until
EC_ENABLEALL (all, in order, from the message loop: DDEML's message
0x3EC) or EC_ENABLEONE (one); EC_QUERYWAITING says whether any wait,
DdeQueryConvInfo shows ST_BLOCKED. A synchronous transaction to a held
server of this process waits for it, running the thread's messages, up
to its timeout. DdeAbandonTransaction forgets asynchronous transactions
(no XTYP_XACT_COMPLETE; a late answer is let go); DdeQueryConvInfo with
a transaction's ID gives its item, format and type.
ImpersonateDdeClientWindow succeeds (rs2 has no security contexts).
DdePostAdvise's XTYP_ADVREQs count down in dwData1 those of the call
still to come, across its conversations, as Windows does.

**Program Manager.** Setup programs make their groups and items through
DDE with Program Manager (service and topic PROGMAN: `[CreateGroup]`,
`[AddItem]`, `[DeleteGroup]`, a request for `Groups`). When nothing
answers a Win32 program's WM_DDE_INITIATE for PROGMAN, W32USER's
stand-in does (progman.rs, as WIN16's, docs/WIN16.md): a group becomes a
Workplace Shell folder on the desktop, an item a program object in it,
and the groups are listed in WIN16's C:\WINDOWS\PROGMAN.INI with WIN16's
object IDs, so Win32 and Windows 3.x setup programs share them. DDECLI32
checks it (a group made, listed and deleted).
GetCharWidth(32)W measures a character as the W text functions draw
it (narrowed through the process code page), so it agrees with
GetTextExtentPoint32W; widths are kept to 65535 pels, not 255.
GetCharABCWidths takes A and B from the same outlines at the scale PM
draws with, and C so that the three add up to GetCharWidth's advance
(the raster faces: B the width); GetCharABCWidthsFloat the same
unrounded. GetGlyphIndices gives the face's glyph indices (TrueType's,
or a Type 1 font's glyphs in name order from 1) and GetCharABCWidthsI
takes them, as do GetCharWidthI, GetTextExtentPointI and
GetTextExtentExPointI (a glyph of
one of code page 1252's characters advancing as GetCharWidth says).
GetCharacterPlacement lays text out left to right as TextOut draws it,
one glyph a character (no reordering or shaping): the advances (kerned
with GCP_USEKERNING), carets, glyph indices and GCP_MAXEXTENT's fit.
GetFontUnicodeRanges gives the characters the face's file has as
WCRANGE runs (the BMP's); for the raster faces, code page 1252's that
it has, with GS_8BIT_INDICES.

### The plan

#### Sharing the core

`userland/win16` already holds Windows' window manager and GDI semantics
on PM: window and class tables, the PM frame and `Win16Wnd` client
mapping, message translation both ways, DefWindowProc, the dialog
manager and IsDialogMessage, menus and accelerators, the controls WIN16
draws itself (BUTTON, STATIC, EDIT, LISTBOX, COMBOBOX, SCROLLBAR), MDI,
the caret, the clipboard, DCs on PM presentation spaces, the coordinate
flip, fonts, bitmaps, regions, COMMDLG, printing and DDE. That is the
hard part of USER and GDI, and most of it does not depend on 16 bits.

Copying it into Win32 DLLs would leave two copies to fix. Instead:

1. Move the 16-bit-independent part into a crate,
   `crates/winuser` (USER: windows, messages, dialogs, controls, menus)
   and `crates/wingdi` (GDI on GPI), with the program's procedures
   behind a trait: "call this window procedure with (hwnd, msg, wparam,
   lparam)" and "this message's parameters as the program sees them".
2. WIN16.DLL becomes the 16-bit facade: Pascal entry points, 16:16
   pointers, 16-bit handles, PascalCall for callbacks. Its behaviour
   stays as W16TEST checks it.
3. `W32USER.DLL` and `W32GDI.DLL` are the 32-bit facades: stdcall entry
   points, flat pointers, A and W forms, 32-bit handles and the Win32
   message packing.

The order matters: step 1 is a refactor of a large working DLL, done in
small commits with W16TEST and the real programs in docs/WIN16.md
("Real programs") run after each, before any Win32 code depends on it.

#### What the 32-bit facade changes

- **Message packing.** WPARAM is 32 bits, so messages that packed a
  handle and a code into LPARAM move them: WM_COMMAND (notification code
  in WPARAM's high word, the control in LPARAM), WM_HSCROLL/WM_VSCROLL,
  WM_MENUSELECT, WM_MENUCHAR, WM_PARENTNOTIFY, WM_ACTIVATE,
  WM_CHARTOITEM/VKEYTOITEM, WM_MDIACTIVATE, the WM_CTLCOLOR* messages
  (one message each, not WM_CTLCOLOR with a type). The facade translates
  between this and the core's form. WM_NOTIFY (COMCTL32) is new.
- **Activation.** WM_ACTIVATEAPP goes to all top-level windows of a
  thread, hidden ones too, when it gains or loses the active window.
  WM_CHILDACTIVATE goes to a child window that SetWindowPos (without
  SWP_NOACTIVATE or SWP_HIDEWINDOW) or BringWindowToTop would have
  activated were it a top-level one; Excel depends on both.
- **Threads and queues.** Each thread that creates a window gets a
  message queue (PM's WinCreateMsgQueue, made on demand as Windows does);
  a window belongs to its thread, SendMessage to another thread's window
  waits for that thread to take it (PM does the same across threads),
  and PostThreadMessage, AttachThreadInput and GetWindowThreadProcessId
  follow. The core's tables need locks. WIN16's per-process state is
  used by one thread; the shared core takes a lock per table (windows,
  classes, GDI objects) and never holds one while calling a window
  procedure. docs/WIN16.md's tasks section says which assumptions this
  touches.
- **Handles.** HWND, HDC, HGDIOBJ, HMENU become 32-bit values. The core's
  tables give out the same small numbers to both facades, so a Win32
  program and WIN16 could share a clipboard or DDE conversation with no
  translation.
- **Unicode.** The core keeps text in UTF-8 or UTF-16 internally (a
  choice for step 1) and the facades convert: WIN16 and the A forms
  through the process's code page, the W forms not at all. A window
  remembers whether its class was registered with RegisterClassW, and
  messages with text are converted when an A window procedure gets a W
  message and back (IsWindowUnicode, CallWindowProcA/W, as Windows
  does).
- **Resources** are read from the PE resource directory (the type, name
  and language tree), not the NE table. Dialog templates are the 32-bit
  layout (DLGTEMPLATE and DLGTEMPLATEEX, UTF-16 strings, DWORD-aligned
  items), menus the UTF-16 layout (and MENUEX), string tables UTF-16 in
  blocks of 16, icons and cursors the same groups as Win16. The core
  takes resources already decoded, so only the decoding is per facade.
- **MS Sans Serif and MS Serif** are drawn with the outlines like
  Arial's and Times New Roman's, but at their own sizes (8, 10, 12, 14,
  18, 24 points) they have the cells of Windows' raster fonts (read from
  Win-OS/2's SSERIFE.FON and SERIFE.FON; gdi.rs raster_cell): 8 points is
  13 high, average width 5, where the outline's cell is 14 and 7. VCL
  scales a form by its font's height, so controls ran past the edge of
  every Delphi form. Between these sizes, and for Arial and the other
  TrueType faces, the outline's own metrics serve; its average widths are
  larger than Windows' Arial's (7 for 5 at 8 points).
- **The built-in cursors** (IDC_ARROW ... IDC_HELP) have handles of their
  own: their numbers are partly those of the built-in icons (32513 is
  IDC_IBEAM and IDI_HAND), and one handle for both drew message icons in
  Delphi's Cursor list. PM's pointers give their images; IDC_CROSS,
  IDC_UPARROW, IDC_HAND and IDC_HELP, which PM lacks, are drawn in
  icon.rs.
- **GDI**: 32-bit coordinates (GPI's are 32 bits too; the 16-bit limits
  go), world transforms on NT (SetWorldTransform, GPI's model transform),
  paths (BeginPath ... StrokeAndFillPath, GPI's paths), DIB sections
  (CreateDIBSection: a bitmap whose bits the program writes directly,
  also in a file mapping of its own that another process has too),
  extended pens (ExtCreatePen), enhanced metafiles (done, emf.rs).

### COMDLG32

The same dialogs as WIN16's COMMDLG (open, save, colour, font, print,
find/replace), with the 32-bit structures (OPENFILENAMEA/W with the
Explorer-style hook flags, CHOOSEFONT, PRINTDLG, ...), on the core.

## Stage 3: the compatibility tail

| DLL | rs2 DLL | What | On |
|-----|---------|------|----|
| ADVAPI32 | W32ADV | the registry (RegOpenKeyEx, RegQueryValueEx, ... A and W), then stubs for the security calls (OpenProcessToken, GetUserName, the ACL calls succeed with one user), services refused, the crypto calls (CryptAcquireContext, hashes, random) | rs2's REGISTRY.DLL (`userland/registry`), which already implements the Win32 registry calls for Open32; rs2crypto |
| COMCTL32 | W32CCTL | list view, tree view, toolbar, status bar, progress bar, trackbar, up-down, tab, tooltips, image lists, property sheets, the rebar; version 5.8 (no visual styles) | the shared core's controls; none of these exist in WIN16 |
| SHELL32 | W32SHELL | ShellExecute(Ex) (rs2's associations, WPS's), SHGetFolderPath and SHGetSpecialFolderLocation (rs2's folders), SHBrowseForFolder, drag and drop of files (DragQueryFile, from PM's DM_DROP), Shell_NotifyIcon refused or a tray of rs2's own | WPS and PMSHAPI |
| CABINET | W32CAB | FDI: FDICreate, FDIIsCabinet, FDICopy, FDIDestroy (ordinals 20-23), through the caller's own memory and file functions; Extract and DeleteExtractedFiles (the SESSION interface ADVPACK's ExtractFiles uses: list a cabinet's files, write them under Destination, a FilterList honoured) and DllGetVersion (5.0.2147: ADVPACK takes Extract from CABINET only with a build above 0); FCI (making cabinets) is W32STUB's (done; ADV32 tests them) | crates/cab |
| SHLWAPI | W32SHLW | the path calls (PathAppend, PathCombine, PathCanonicalize, PathFileExists, PathRemoveFileSpec, ...), some string ones (StrCmpI, StrStrI, StrDup, ...) and the registry helpers (SHDeleteKey, SH(Reg)GetValue, SHSetValue), A and W (done; the rest W32STUB's; SHLW32 tests them) | W32ADV, W32KERN |
| WINMM | W32MM | waveOut, waveIn, midiOut, MIDI streams, PlaySound, the mixer, RIFF files, MCI, timeGetTime and the multimedia timers; no MIDI input, joysticks or auxiliary devices (done, see "Sound"; MM32 tests them) | the kernel's audio streams and rs2's MDM.DLL (docs/MMPM.md); WIN16's MMSYSTEM and WAVEMIX stand on it |
| WSOCK32, WS2_32 | W32SOCK | Berkeley sockets with Windows' names and errors, WSAStartup, WSAAsyncSelect (window messages), WSAEventSelect, getaddrinfo (done, see "Winsock") | rs2's TCP/IP sockets (docs/NETWORK.md) |
| OLE32, OLEAUT32 | W32OLE | CoInitialize, CoCreateInstance for in-process and local servers from the registry, the IMalloc allocator, BSTRs and VARIANTs, type libraries and IDispatch over them, out-of-process COM (done, see "Out-of-process COM") | |
| VERSION | W32VER | GetFileVersionInfo, VerQueryValue | WIN16's VER code |
| WINSPOOL | W32USER (spool.rs) | printers and jobs | rs2's spooler, as WIN16's printing (docs/PRINTING.md) |
| RICHED32, RICHED20 | W32RICH | the rich edit control (done, see "Rich edit") | |
| MSXML, MSXML2, MSXML3 | W32XML | the XML DOM and XMLHTTP as an in-process COM server (done, see "MSXML") | |
| MSI | W32MSI | Windows Installer: the database API, installing packages (MsiInstallProduct, MSIEXEC.EXE), custom actions, the installer's dialogs (see "Windows Installer") | crates/msi, crates/cab |
| HLINK | W32HLINK | hyperlink objects and browse contexts (done, see "Hyperlinks") | |
| ODBC32, ODBCCP32 | W32ODBC, W32ODBCP | the ODBC driver manager and installer (done, see "ODBC") | |
| AVICAP32, QUARTZ, DEVENUM, QCAP, QEDIT | W32CAP | webcams: the capture window, and DirectShow from the camera to a window or a sample grabber (done, see "Webcams") | crates/camera |
| IMM32, MSIMG32, others | | stubs as programs need them | |

Programs that only check for a DLL or a function get a stub that fails
politely (returns an error and sets LastError) rather than a missing
import.

### Stage 3 as built

| Part | State |
|------|-------|
| ADVAPI32 (W32ADV): the registry, A and W | done: stdcall wrappers over REGISTRY.DLL's calls (those are cdecl: IBM's REGISTRY is `_System`), and RegGetValue, RegConnectRegistry (the local machine only), RegOpenCurrentUser, RegDeleteKeyEx, RegNotifyChangeKeyValue (accepted, never signalled), RegQueryMultipleValues (Office 2000's data access DLLs ask for its W form); RegLoadKey, RegSaveKey, RegRestoreKey, RegReplaceKey are refused (ERROR_PRIVILEGE_NOT_HELD) |
| ADVAPI32: security | done: one user (USERNAME, else USER, else "User"; S-1-5-21-1-1-1-1000), an administrator; OpenProcessToken, GetTokenInformation (user, groups, owner, elevation...), SIDs, privileges (all held), security descriptors and ACLs accepted and not enforced (GetFileSecurity gives one with no DACL); LookupAccountSid/Name for the user, Administrators and Everyone; LookupPrivilegeName/DisplayName; CreateWellKnownSid (those with no domain); audit alarms grant and audit nothing; LogonUser and InitiateSystemShutdown are refused, CreateProcessAsUser and CreateProcessWithToken are CreateProcess; a token has an integrity level (TokenIntegrityLevel: high, and SetTokenInformation can lower it), which a program started with the token gets and passes on to its children in a hidden environment variable, and which nothing is checked against; there is no TokenLinkedToken; OpenThreadToken says ERROR_NO_TOKEN; GetCurrentHwProfile gives "Profile 1" (undocked) with a fixed GUID |
| ADVAPI32: event log, crypto, services | done: ReportEvent to the kernel log, and an empty log to read (OpenEventLog, ReadEventLog ERROR_HANDLE_EOF); CryptAcquireContext, CryptGenRandom (RANDOM$), MD5 and SHA-1 hashes, RtlGenRandom (SystemFunction036); a service control manager (svc.rs): services are keys of `HKLM\System\CurrentControlSet\Services` that CreateService, OpenService, Query/ChangeServiceConfig, GetServiceDisplayName/KeyName, EnumServicesStatus and DeleteService work on; StartService runs the service's program with RS2_SERVICE=<name>, where StartServiceCtrlDispatcher runs ServiceMain on a thread and passes ControlService's controls to its handler until it reports SERVICE_STOPPED (status and controls go between the processes as Rs2* values of the service's key; one whose process ended is stopped); outside a service StartServiceCtrlDispatcher fails with ERROR_FAILED_SERVICE_CONTROLLER_CONNECT (IntraWeb's stand-alone servers ask; IE 5's Task Scheduler creates and starts its service). The rest are stubs |
| A restart or log off (ExitWindowsEx EWX_REBOOT or EWX_LOGOFF, InitiateSystemShutdown with reboot) | done: rs2 is not restarted for a Windows program, and has no Windows logon; instead W32ADV's Rs2RunLogon does what the next logon would, in Windows' order: HKLM's RunOnce commands, each waited for (a value deleted before its command runs, or after it with a leading `!`), then HKCU's, then Active Setup's per-user StubPaths for components whose version this user (HKCU's Installed Components) has not had. IE 5's setup leaves `iernonce.dll,RunOnceExProcess` in RunOnce, which registers the DLLs listed under RunOnceEx (Outlook Express's account manager among them). Run commands are not started. EWX_SHUTDOWN and EWX_POWEROFF fail. ADV32 checks it |
| OLE32, OLEAUT32 (W32OLE) | BSTRs, VARIANTs (VariantClear, VariantCopy(Ind), VariantChangeType(Ex) between the empty, numeric, currency, date, boolean, string and object types), SAFEARRAYs, CoTaskMem and IMalloc, GUIDs and their strings, CoCreateGuid. CoInitialize succeeds; CoGetClassObject and CoCreateInstance activate in-process servers: the DLL that HKCR\CLSID\{clsid}\InprocServer32 names is loaded and its DllGetClassObject called (CLSIDFromProgID and CLSIDFromString look ProgIDs up in HKCR); local servers (other processes) and classes registered with CoRegisterClassObject too, see "Out-of-process COM" below. The registry has HKCR's CLSID, Interface and TypeLib keys from the start, as Windows has (servers' registration opens them rather than making them). Type libraries, ITypeInfo::Invoke and the Disp* helpers, error info objects, the running object table, file and URL monikers, PROPVARIANTs (PropVariantClear/Copy, FreePropVariantArray): see below. The rest (OLE's documents and drag and drop) are stubs |
| Polite stubs (W32STUB) | done, see below |
| VERSION (in W32KERN, version.rs) | done: GetFileVersionInfo(Size) A/W and VerQueryValue A/W. A PE file's RT_VERSION resource, read from the file; the Windows DLLs rs2 stands in for get one made up (5.1.2600, COMCTL32 5.81). VerQueryValueA puts ANSI copies of strings after the resource, as Windows' does |
| COMCTL32 (W32CCTL) | most controls, see "COMCTL32" below |
| WSOCK32, WS2_32 (W32SOCK) | done, see "Winsock" below |
| SHELL32 (W32SHELL) | the namespace, file information, ShellExecute and the rest, see "SHELL32" below |
| RICHED32, RICHED20 (W32RICH) | the rich edit control, 1.0 and 2.0, see "Rich edit" below |
| MSXML 3 (W32XML) | the DOM, XPath, XSLT, late binding, XMLHTTP, see "MSXML" below |
| HLINK (W32HLINK) | hyperlink objects and browse contexts, see "Hyperlinks" below |
| ODBC32, ODBCCP32 (W32ODBC, W32ODBCP) | the driver manager, data sources and drivers in the registry, the administrator, see "ODBC" below |
| WINSPOOL (in W32USER, spool.rs) | the printers as programs find them: EnumPrinters (levels 1, 2, 4, 5; PRINTER_ENUM_DEFAULT), OpenPrinter, ClosePrinter, GetPrinter, GetPrinterDriver (DRIVER_INFO_1 to 6: PSCRIPT, as NT's PSCRIPT5; QuickReport reads it), GetDefaultPrinter, DocumentProperties (the size, the defaults, DM_IN_BUFFER's changes, DM_IN_PROMPT's job properties dialog), DeviceCapabilities (rs2's PostScript driver's forms, bins, resolution), A and W. A printer is a spooler queue, as for printer DCs (print.rs). StartDocPrinter, WritePrinter and EndDocPrinter send raw jobs (PM_Q_RAW) through the queue manager, or to DOC_INFO_1's file; EnumJobs, GetJob and SetJob see and change the queue's jobs, SetPrinter holds, releases and purges it; EnumForms and GetForm give the driver's forms by the spooler's names (AddForm adds the process's own); EnumPorts and EnumPrintProcessors are PMSPL's; printer data is kept for the process; the administration calls (ports, monitors, drivers, providers) are refused (spool2.rs) Delphi's TPrinter finds the printers and prints (BeginDoc, its Canvas, EndDoc: the job is PostScript in C:\SPOOL\OUTPUT). GUI32 checks them |

`ADV32.EXE` (`adv32.c`, MinGW) checks them: `adv32 done: 0 failure(s) in
682 checks`.

### Winsock

W32SOCK.DLL is WSOCK32 and WS2_32 (the loader's names, and
GetModuleHandle's), over rs2's TCP/IP: it links `tcpipcore`, the crate
behind TCPIP32 and SO32DLL, and the sockets are the kernel's
(docs/NETWORK.md). Winsock is BSD sockets with Windows' names, so most
of it goes straight through; what differs:

- Errors are 10000 plus the BSD errno in both (WSAEWOULDBLOCK is 10035
  as SOCBASEERR + EWOULDBLOCK); WSAGetLastError and GetLastError both
  give them.
- sockaddr has a 16-bit family, as TCP/IP 4.0's (tcpipcore's V40 ABI);
  fd_set is {u_int fd_count; SOCKET fd_array[]}, made into OS/2's
  select() lists; select with no sockets is WSAEINVAL, not a sleep.
- ioctlsocket's FIONBIO and FIONREAD share their low 16 bits with BSD's,
  which is all tcpipcore looks at.
- A non-blocking connect always says WSAEWOULDBLOCK first, also where it
  has succeeded at once (to this computer): Chromium waits for the event.
- hostent, servent and protoent have shorts where BSD has ints: the
  answers are packed again into a buffer of the calling thread's (or
  the program's for WSAAsyncGetXByY, which are answered at once and the
  message posted). getaddrinfo, freeaddrinfo and getnameinfo are IPv4's.
- SO_LINGER is two shorts (SO_DONTLINGER its opposite); options of
  Windows' own that change nothing here succeed.
- WSAAsyncSelect and WSAEventSelect are watched by a thread of the
  DLL's with select: FD_ACCEPT, FD_READ and FD_CLOSE (readable with
  nothing to read), FD_CONNECT (with SO_ERROR) then FD_WRITE; each is
  sent once and again only after the call that re-enables it (accept,
  recv, a send that would block), as Windows does. A socket accepted
  from a watched one is watched the same way.
- Winsock 2: WSASocket, WSASend/WSARecv(From/To) with WSABUFs
  (several go out as one segment or datagram), the WSA events
  (manual-reset events; WSAWaitForMultipleEvents is
  WaitForMultipleObjectsEx), WSAIoctl's FIONBIO/FIONREAD/SIOCATMARK,
  WSAAddressToString/WSAStringToAddress.
- With an OVERLAPPED (ovl.rs) WSARecv(From), WSASend(To), AcceptEx,
  ConnectEx and DisconnectEx (WSAIoctl gives them) end at once or are
  pending, and tell of their end by the event, a packet to the socket's
  completion port or a completion routine; CancelIo and CancelIoEx work.
  One thread of the DLL waits for all of them (afd.rs, with NTDLL's socket
  polls). SOCKETs are never multiples of 4, which KERNEL32's handles are.
  No WSARecvMsg, no FILE_SKIP_COMPLETION_PORT_ON_SUCCESS, and ReadFile and
  WriteFile do not take sockets.
- Programs import Winsock 1.1's calls by ordinal: W32SOCK keeps
  WSOCK32's and WS2_32's numbers for them (exports.extra). What it lacks
  is W32STUB's stubs, for GetProcAddress too (Indy loads every function
  it knows of).

### SHELL32

W32SHELL.DLL is SHELL32:

- Item ID lists are rs2's own: a SHITEMID is {cb, kind, payload}, the
  kinds My Computer, a drive (its letter) and a file or folder (its
  attributes, size, last write time and name, so that listing and
  sorting need no more calls). The desktop is the empty list; its items
  are My Computer and what is in the desktop directory; a path's list is
  My Computer, the drive, then each name. The IL* calls keep SHELL32's
  ordinals, as do those IE 5's MSTask.dll imports by number:
  SHChangeNotifyRegister/Deregister (2, 4: accepted, no notifications
  are sent), ILGetDisplayName (15), SHILCreateFromPath (28),
  Shell_MergeMenus (67), SHShellFolderView_Message (73: 0),
  SHCreateShellFolderViewEx (174: E_NOTIMPL), SHFree and SHAlloc (195,
  196).
- USERENV is this DLL too (userenv.rs): the profile's directories,
  Create/DestroyEnvironmentBlock, ExpandEnvironmentStringsForUser.
- The special folders (CSIDL_*): the user's under USERPROFILE ("My
  Documents", "Application Data", "Start Menu"...), made when asked for
  (they always exist on Windows; a FAT disk cannot hold their names), the
  common ones in "All Users" beside it, Windows' and the system
  directory; the network, printers, Control Panel and the recycle bin
  are not there (E_FAIL).
- One object type is IShellFolder and IShellFolder2 for the desktop, My
  Computer and file system folders, its methods exported (for W32's
  stack-aligning thunks) and its vtable those thunks; IEnumIDList lists
  their items. Names come back as STRRET_CSTR; GetDetailsOf gives Name,
  Size, Type and Date Modified (My Computer: Name, Type, Total Size, Free
  Space), as Explorer shows them. There are no context menus, drop
  targets or views (GetUIObjectOf and CreateViewObject say
  E_NOINTERFACE). Delphi's ShellCtrls asks for IShellFolder2 by casting
  IShellFolder (on Windows 5 and later), so one vtable is both.
- SHGetFileInfo: names, types, attributes, and the system image lists
  (16 and 32 pels, COMCTL32 image lists of rs2's own icons: a document,
  folders, disks, a CD, the computer, the desktop, a program).
- ShellExecute(Ex) runs programs, and a Control Panel applet (.cpl) in
  `CONTROL.EXE`. A document opens in its class's program
  (HKEY_CLASSES_ROOT: the extension's class, `shell\open\command` or the
  verb asked for, the file for %1), plain text without one in E; anything
  else and a URL is SE_ERR_NOASSOC. FindExecutable answers the same. Control_RunDLL (cpl.rs) opens an applet as
  `FILE.CPL[,@N | ,NAME][,EXTRA]` says: the DLL's CPlApplet gets
  CPL_INIT, CPL_GETCOUNT, CPL_INQUIRE (and CPL_NEWINQUIRE when picked by
  name), CPL_STARTWPARMS with the extra text or CPL_DBLCLK, then
  CPL_STOP and CPL_EXIT (Delphi 7's Cpl\Date demo opens so). There is
  no Control Panel folder. SHFileOperation copies, moves,
  deletes and renames, folders and wildcards too, without confirmations
  or a recycle bin. CommandLineToArgvW follows Windows' rules. Drag and
  drop from other programs (none comes), the notification area and
  change notifications accept what they are given.
- Vista's file dialogs (filedlg.rs): IFileOpenDialog, IFileSaveDialog and
  IFileDialogEvents stand on COMDLG32's dialogs, with folders to choose
  (FOS_PICKFOLDERS), another text on the OK button, IShellItem and
  IShellItemArray for what was chosen. FDLG32 and FDLG64 test them.
- SHBrowseForFolder is a modal window (browse.rs) with the caller's
  title, a status line (BIF_STATUSTEXT), OK and Cancel and a tree of
  folders, My Computer's drives and their folders read as they are
  opened (files too with BIF_BROWSEINCLUDEFILES), from the caller's
  root; the callback gets BFFM_INITIALIZED and BFFM_SELCHANGED and may
  send BFFM_SETSELECTION (a path or a list), BFFM_ENABLEOK and
  BFFM_SETSTATUSTEXT. OK returns the folder's list (and its name and
  icon in the BROWSEINFO). No edit box (BIF_EDITBOX) or "Make New
  Folder" button.

### COMCTL32

W32CCTL.DLL is COMCTL32, written as Windows' is: a client of USER32 and
GDI32 (W32USER), its controls ordinary window classes registered when
it loads (CS_GLOBALCLASS). Each control keeps its state in a Box its
window's first extra bytes point to; notifications go to the parent as
WM_NOTIFY (A or W codes by WM_NOTIFYFORMAT); WM_PAINT with a DC in
wParam paints there (VCL's PaintHandler calls BeginPaint itself and
then the control's procedure: a control with child controls, a toolbar
with its TToolButtons, drew nothing otherwise).

| Part | State |
|------|-------|
| Image lists | done: pels and masks kept here, drawn with StretchDIBits (mask SRCAND, image SRCPAINT), blending, overlays, icons in and out, ImageList_Read/Write (ILHEAD and bitmap files, as VCL streams them in DFMs). Dragging is accepted and shows nothing |
| Tab control (SysTabControl32) | done: tabs and buttons, multiline, scroll arrows for a long row, images, owner draw, TCM_ADJUSTRECT |
| Tree view (SysTreeView32) | done: items, expand/collapse, selection, lines and buttons, scrolling, sorting, callbacks, custom draw. No label editing or drag images |
| Status bar (msctls_statusbar32) | done: parts, simple mode, owner draw, size grip |
| Toolbar (ToolbarWindow32) | done: buttons, separators, check and group buttons, drop-downs, wrapping, flat hot tracking, list style, image lists (normal, hot, disabled), TB_ADDBITMAP/TB_ADDSTRING, the standard images (HINST_COMMCTRL with TB_ADDBITMAP or TB_LOADIMAGES: the standard, view and history sets, small and large, rs2's own drawings in Windows' places), custom draw, tooltips (TBSTYLE_TOOLTIPS). A size set with TB_SETBUTTONSIZE never goes below the bitmap with its borders and text (VCL's TToolBar sets 1 x 1 and reads it back for AutoSize). No customization |
| Pager (SysPager) | done: one child sized by PGN_CALCSIZE, arrow buttons at the ends (PGN_SCROLL), the child clipped between them with a window region (Windows puts the buttons in the non-client area). Delphi's component palette is a toolbar in a pager |
| Header (SysHeader32) | done: text, images and bitmaps, alignment, sort arrows, clicks, dragged and double-clicked dividers, order, HDM_LAYOUT, owner and custom draw. No item drag and drop or filter bar |
| List view (SysListView32) | done: icon, small icon, list and report views, sub-items, text and images given or by LVN_GETDISPINFO (VCL's TListView; a sub-item never set is asked for too), single and multiple selection, check boxes, full-row select, grid lines, columns in a header, scrolling (ShowScrollBar), sorting, finding, owner data, item and sub-item custom draw. No label editing, drag images, work areas or background images |
| Rebar (ReBarWindow32) | done: bands in rows (RBBS_BREAK, or when a band does not fit), the row's last band taking what is left, grippers, images and titles, band borders, background colours and bitmaps, RBS_VARHEIGHT, the child sized and placed (RBN_CHILDSIZE) and taken from its parent while in a band, dragging a gripper (RBN_BEGINDRAG/ENDDRAG, RBN_LAYOUTCHANGED), a click on it maximizing or minimizing the band, sizing itself to its rows unless CCS_NORESIZE (RBN_HEIGHTCHANGE). As Windows', only RBBS_CHILDEDGE puts space above and below a child (VCL's TCoolBar sizes itself from its children). CCS_VERT is laid out horizontally; no chevrons or tooltips; bands do not move between rows by dragging |
| Up-down (msctls_updown32) | done: 16- and 32-bit ranges and positions, a buddy (UDS_AUTOBUDDY, UDS_ALIGNLEFT/RIGHT take its width), its text (UDS_SETBUDDYINT, thousands separators, base 16) read back by UDM_GETPOS, UDN_DELTAPOS (which may refuse or change the step), WM_VSCROLL/WM_HSCROLL, held buttons repeating with acceleration, UDS_WRAP, UDS_HORZ, and Up and Down in the buddy (UDS_ARROWKEYS, by subclassing it). VCL's TUpDown writes the buddy's text itself |
| Progress bar (msctls_progress32) | done: 16- and 32-bit ranges, position, step (PBM_STEPIT starts again past the end), blocks or smooth (PBS_SMOOTH), vertical, bar and background colours, a marquee (PBS_MARQUEE, PBM_SETMARQUEE) |
| Trackbar (msctls_trackbar32) | done: range, position, line and page sizes, ticks (TBS_AUTOTICKS and TBM_SETTIC; below, above, both or none), vertical, the thumb pointed toward its ticks, a selection range in a wider channel, buddies (TBM_SETBUDDY), dragging the thumb (TB_THUMBTRACK, TB_THUMBPOSITION), a press beside it paging and repeating, keys, TB_ENDTRACK, the parent's WM_CTLCOLORSTATIC brush. No tooltips (TBS_TOOLTIPS) |
| Tooltips (tooltips_class32) | done: tools that are windows (TTF_IDISHWND) or rectangles, text given, a string resource or asked for (TTN_GETDISPINFO, TTF_DI_SETITEM), the mouse by TTM_RELAYEVENT or by subclassing the tool's window (TTF_SUBCLASS), initial, reshow and autopop delays (hidden after autopop until the pointer leaves the tool), a click hiding it, below the pointer or centred below the tool (TTF_CENTERTIP), tracking tips (TTF_TRACK, TTF_ABSOLUTE), a program's own ShowWindow showing nothing without a tip, TTN_SHOW and TTN_POP, word wrap (TTM_SETMAXTIPWIDTH), margins, colours, a title line, the hit test as Windows' (rectangles first). The toolbar's TBSTYLE_TOOLTIPS makes one with a tool for each button: TBN_GETINFOTIP, then the parent's TTN_GETDISPINFO, then the button's text. No balloons (TTS_BALLOON draws a plain box), fades or title icons; the tree view, list view, status bar and trackbar do not make their own. `RS2\TIP32.EXE` shows them |
| Hot key (msctls_hotkey32) | done: the combination typed shown ("Ctrl + Alt + A"), the modifiers alone while held, Backspace/Delete/Space clearing it, HKM_SETRULES' forbidden combinations replaced by its modifiers, EN_CHANGE |
| Month calendar (SysMonthCal32) | done: one month (whatever the size) under a title with arrows (held: repeating), the days of the week, week numbers (MCS_WEEKNUMBERS), today ringed and "Today:" below, trailing days greyed, a range (MCM_SETRANGE), multiple selection (MCS_MULTISELECT, MCM_SETMAXSELCOUNT, Shift), bold days (MCS_DAYSTATE: MCN_GETDAYSTATE with a three-month array of its own, VCL fills it), colours, the first day of the week, keys, MCN_SELCHANGE and MCN_SELECT, MCM_HITTEST. The month name and year in the title do not open menus |
| Date/time picker (SysDateTimePick32) | done: the locale's short, long or time format (DTS_*FORMAT) or DTM_SETFORMAT's, each part a field chosen by a click or Left/Right and changed by Up/Down, Home/End or typed digits, a drop-down month calendar (DTN_DROPDOWN, DTN_CLOSEUP, DTM_GETMONTHCAL; it holds the capture, answers WM_MOUSEACTIVATE with MA_NOACTIVATE and a click outside closes it), DTS_UPDOWN's up-down, DTS_SHOWNONE's check box (GDT_NONE with an empty SYSTEMTIME, as VCL wants), a range, DTN_DATETIMECHANGE, WM_GETTEXT. No DTN_FORMAT callback fields (X) or DTN_USERSTRING |
| ComboBoxEx (ComboBoxEx32) | done: a window holding an owner-drawn combo box (the type its style gives, CBS_HASSTRINGS so typing and the edit work) that keeps the items' text; images, selected images, indents and lParams here (text and images may be asked for, CBEN_GETDISPINFO; CB_GETITEMDATA and CB_SETITEMDATA are the item's lParam), drawn when the combo box asks (the selection field too); CB_* passed on, the combo box's notifications passed up as the ComboBoxEx's. VCL's TShellComboBox uses it |
| Animation (SysAnimate32) | done: silent AVI clips from an "AVI" resource or a file (ACM_OPEN), uncompressed (8, 16, 24, 32 bits a pel) or RLE8, played on a timer (ACM_PLAY: a range of frames, a number of times or for ever; ACM_STOP, ACM_ISPLAYING), ACS_CENTER (else the control takes the frame's size), ACS_TRANSPARENT (the first pel's colour shows the parent's WM_CTLCOLORSTATIC background), ACS_AUTOPLAY, ACN_START and ACN_STOP. Windows' common clips (the copy and find animations in SHELL32's resources) are not there |
| Property sheets and wizards (PropertySheet, CreatePropertySheetPage) | done: pages are child dialogs made from their templates (resources or in memory, as DS_CONTROL children) when first shown, WM_INITDIALOG with the sheet's copy of the PROPSHEETPAGE, the PSN_ notifications (SETACTIVE, KILLACTIVE, APPLY, RESET, WIZBACK/NEXT/FINISH, QUERYCANCEL, HELP) answered in DWL_MSGRESULT, the PSM_ messages, a tab control with OK, Cancel, Apply (and Help), or a wizard's Back, Next or Finish, Cancel under a line (Wizard 97's header with its title and subtitle), PSCB_ and PSPCB_ callbacks, PSM_PRESSBUTTON presses Back or Next even while greyed, as on Windows (IE 5's setup greys Next on its "initializing" page and presses it when its threads are done), modal (its own loop, the owner disabled; 1 for OK/Finish, ID_PSRESTARTWINDOWS/REBOOTSYSTEM when asked, 0 for Cancel) or modeless. The sheet is sized from the largest page, each measured in its own template's font (DS_SETFONT; Outlook's startup wizard's pages use a bigger font than the sheet's). A wizard's caption is as given, without "Properties for" even with PSH_PROPTITLE. No watermark bitmaps or page icons. All of a sheet, its first page too, is made in its WM_INITDIALOG: MFC then takes the buttons off a sheet that is a child window. Pages are above the tab control and take its present size whenever shown. The frames are also COMCTL32's dialogs 1006 and 1020, where MFC gets its pages' font: a DLL of rs2's shows resources in its module image by exporting Rs2W32Resources (W32KERN's facade.rs). The tabbed sheet's template holds its tab control and buttons from the start: MFC lays them out before COMCTL32 does. GUI32 checks a wizard, a tabbed sheet and a modeless one made MFC's way |

The flat scroll bars (InitializeFlatSB, FlatSB_*) are the window's own
scroll bars, as Windows' are on a window not made flat: VCL's forms and
scrolling controls set their scroll bars through them. The functions
W32CCTL lacks are W32STUB's stubs, for GetProcAddress too.

### Rich edit

W32RICH.DLL is RICHED32 and RICHED20 (the loader's names, and
LoadLibrary's and GetModuleHandle's: W32KERN maps them too), written as
COMCTL32 is: a client of USER32 and GDI32 whose classes are registered
when it loads. `userland/w32rich`:

- `doc.rs`: the text (UTF-16; a paragraph ends in CR), a character
  format for each character and a paragraph format for each paragraph
  mark (the last paragraph's apart), formats kept once each in tables;
- `layout.rs`: each format's font made for a device (the screen, or
  EM_FORMATRANGE's DC) with its characters' widths kept, so laying out
  is arithmetic; lines broken at spaces (word wrap) or marks, indents,
  alignment (left, right, centre; justified is left), tabs (the
  paragraph's, else every half inch), bullets, space before and after,
  line spacing; drawing (selection, colours, back colours, super- and
  subscript, hidden text);
- `rtf.rs`: the RTF reader (RichEdit's, WordPad's and Word's: fonts,
  colours, `\b \i \ul \strike \fs \cf \highlight \super \sub \up
  \dn \protect \v`, `\pard \q* \li \ri \fi \sb \sa \sl \tx`, `\pn`
  bullets and Word's `\ls` lists as bullets, `\u` and `\'hh`; pictures,
  objects, styles, headers, fields' instructions skipped; a table's
  cells are tabs, its rows paragraphs) and writer (RichEdit 2.0's form,
  a `\par` after the last paragraph as it writes one: reading it back
  takes that mark as the last paragraph's, so text round-trips
  unchanged);
- `edit.rs`: the window procedure;
- `tom.rs`: EM_GETOLEINTERFACE's object: IRichEditOle and the Text
  Object Model (ITextDocument, ITextRange, ITextSelection, ITextFont,
  ITextPara), for RichEdit 2.0. Not there: late-bound calls (IDispatch),
  files, tables, stories other than the main one.

| Class | Paragraph break | Text |
|-------|-----------------|------|
| RICHEDIT (RichEdit 1.0) | CR LF: two character positions in every message | ANSI |
| RichEdit20A | CR: one position (WM_GETTEXT gives CR LF) | ANSI |
| RichEdit20W | CR, as 20A | Unicode |

REExtendedRegisterClass adds REListBox20W and REComboBox20W (PowerPoint's
Paste Special and Links dialogs): USER32's list and combo box under those
names, so they hold code-page text, not Unicode. The list takes its tab
stops by EM_SETPARAFORMAT, as rich edit does.

Delphi's TRichEdit uses RICHED32 (1.0): its `Lines` counts on CR LF
being two positions (Lines.Insert checks SelStart after EM_REPLACESEL).
Inside, a mark is one character and positions in and out are converted.

| Messages | State |
|----------|-------|
| Text | WM_SETTEXT (RTF too), WM_GETTEXT(LENGTH), EM_REPLACESEL (undoable or not), EM_GETSELTEXT, EM_GETTEXTRANGE, EM_GETTEXTEX, EM_GETTEXTLENGTHEX, EM_SETTEXTEX (ST_SELECTION, RTF) |
| Selection, lines | EM_(EX)GETSEL, EM_(EX)SETSEL, EM_SELECTIONTYPE, EM_GETLINECOUNT (display lines, wrapped), EM_LINEINDEX, EM_LINELENGTH, EM_GETLINE (with its CR LF, as VCL wants), EM_(EX)LINEFROMCHAR, EM_POSFROMCHAR, EM_CHARFROMPOS, EM_FINDWORDBREAK, EM_HIDESELECTION |
| Formats | EM_GET/SETCHARFORMAT (CHARFORMAT and CHARFORMAT2, A and W by cbSize; SCF_SELECTION, SCF_WORD, SCF_ALL, SCF_DEFAULT; at an empty selection the format typing uses next; a selection's mixed properties cleared from dwMask), EM_GET/SETPARAFORMAT (PARAFORMAT and PARAFORMAT2), EM_SETBKGNDCOLOR, WM_SETFONT |
| Streams | EM_STREAMIN and EM_STREAMOUT: SF_TEXT (ANSI or SF_UNICODE), SF_RTF, SFF_SELECTION; the EDITSTREAM callback called until it gives no more (or takes less); SF_RTF of text that is not RTF reads it as text |
| Finding | EM_FINDTEXT(EX)(W): FR_MATCHCASE, FR_WHOLEWORD; 1.0 searches forward always, 2.0 backward without FR_DOWN |
| Printing | EM_FORMATRANGE (measure or draw a page, in twips, on the DC's resolution; returns the first character not on the page and the bottom reached), EM_SETTARGETDEVICE (0 wraps at the window, 1 not at all, else at that width) |
| Notifications | EM_SETEVENTMASK: EN_CHANGE, EN_UPDATE, EN_SELCHANGE (SELCHANGE), EN_PROTECTED (CFE_PROTECTED text; a nonzero answer refuses the change), EN_REQUESTRESIZE (on EM_REQUESTRESIZE), EN_MSGFILTER, EN_VSCROLL/HSCROLL, EN_MAXTEXT; EN_SETFOCUS/KILLFOCUS always |
| Editing | keys (arrows, Ctrl for words, Home/End, Ctrl+Home/End, PgUp/PgDn, Shift extends, Backspace, Delete, Ctrl+Backspace/Delete, Enter, Tab, Ctrl+A/C/X/V/Z/Y, Shift+Del, Ctrl/Shift+Ins); the mouse (click, Shift+click, drag with scrolling past the edge, double click and drag by words, the wheel); undo and redo (EM_UNDO, EM_REDO, typing grouped, EM_SETUNDOLIMIT); EM_SETREADONLY, EM_SETOPTIONS (ECO_READONLY); EM_(EX)LIMITTEXT (32767 at first, as Windows': typing and EM_REPLACESEL stop there) |
| Scrolling | vertical and horizontal scroll bars (hidden when not needed unless ES_DISABLENOSCROLL), WM_VSCROLL/HSCROLL, EM_SCROLL, EM_LINESCROLL, EM_SCROLLCARET, EM_GET/SETSCROLLPOS, EM_GETFIRSTVISIBLELINE; no wrap with ES_AUTOHSCROLL (TRichEdit's WordWrap := False) |

The clipboard: a copy puts the text there (rs2's clipboard holds text)
and keeps its RTF in the process; a paste of that same text inserts the
RTF, so formats survive a copy and paste within a program. Not done:
OLE objects and pictures (IRichEditOle has none and inserts none,
EM_SETOLECALLBACK is refused), numbered lists (drawn as bullets),
justified text, tables, zoom, URL detection, IME, the windowless text
services (CreateTextServices fails). rs2's GDI fonts have no strike-out:
W32RICH draws the line itself.

ADV32 checks it: 1.0's and 2.0's positions, lines, the selection,
EM_REPLACESEL and undo, EM_FINDTEXT(EX), RTF in (formats of a
selection, a mixed selection's mask, paragraph alignment), formats set
and read back, RTF out and in again unchanged (another control),
SF_TEXT in and out, Unicode through RichEdit20W (`\u` in RTF out),
EM_FORMATRANGE whole and page by page, typing, copy and paste, read-only.

In Delphi 7, `work/d7/TEST/kitchen.dpr` shows its RTF (bold, italic, a
red word) in a TRichEdit. A test of TRichEdit itself (RTF in through
Lines.LoadFromStream, SelAttributes and Paragraph read and set,
FindText, Lines.SaveToFile and LoadFromFile giving the same RTF again,
Lines.Add/Insert/Delete, PlainText, TRichEdit.Print: a page of
PostScript in C:\SPOOL\OUTPUT) passes.

TMaskEdit works too: its text formatted by the mask, typing (characters
the mask refuses are dropped), the cursor kept on the next blank. It
puts its cursor by SetKeyboardState with Shift down and sending itself
VK_LEFT: SetKeyboardState writes PM's key state table
(WinSetKeyboardStateTable), which GetKeyState reads; when it was a stub,
the mask edit saw a plain Left, moved its cursor again and ran out of
stack. (A mask that keeps its literals, `;1;`, wants them in Text:
`'(555) 123-4567'`, not `'5551234567'`, which leaves the mask blank on
Windows too.)

### MSXML

W32XML.DLL is MSXML 3 (msxml3.dll; the loader and LoadLibrary map
MSXML, MSXML2 and MSXML3 to it), rs2's own: an in-process COM server,
its classes registered from the start as Windows has them (REGISTRY.DLL
makes the keys when it opens the system hive; DllRegisterServer writes
the same): DOMDocument and FreeThreadedDOMDocument (Microsoft.XMLDOM,
Microsoft.FreeThreadedXMLDOM, Msxml2.DOMDocument(.2.6/.3.0),
Msxml2.FreeThreadedDOMDocument(.2.6/.3.0)), XMLHTTP
(Microsoft.XMLHTTP, Msxml2.XMLHTTP(.2.6/.3.0)) and XMLSchemaCache
(Msxml2.XMLSchemaCache(.2.6/.3.0)), InprocServer32
`msxml3.dll`. Delphi's msxmldom (TXMLDocument's default DOM) asks for
DOMDocument40, then 30, 26 and DOMDocument: 3.0 answers. `userland/w32xml`:

- `dom.rs`: a document is an arena of nodes (a node is its index), with
  the document node 0; a node's COM object is made when asked for and
  kept in the node, so a node has one interface pointer (msxmldom
  compares them: appendChild gives back what it was given). The objects
  hold the document: it goes when the last of them is released. A node
  inserted from another document is copied into this one (and taken out
  of where it was);
- `parse.rs`: XML 1.0 with namespaces, as MSXML builds it: the xml
  declaration a PI named `xml` (Delphi reads Encoding and Version from
  its nodeValue), whitespace-only text dropped unless preserveWhiteSpace
  or `xml:space="preserve"`, CR LF made LF, the internal subset's general
  entities expanded; errors with MSXML's codes, reasons, line, position
  and source text (IXMLDOMParseError);
- `ser.rs`: the `xml` property and save: no indenting, `<a/>` for an
  empty element, CR LF after each of the document's children; `xml`
  drops the declaration's encoding (a string has none) and save keeps it
  and writes in it (UTF-8, UTF-16, ISO-8859-1, Windows-1252, US-ASCII:
  `enc.rs`); a namespace a node uses that nothing in scope declares is
  declared on it (createNode with a namespace URI);
- `xpath.rs`: selectNodes and selectSingleNode, XPath 1.0's location
  paths (all axes but namespace), predicates, the core functions,
  unions, comparisons and arithmetic. A prefix SelectionNamespaces
  declares matches by namespace URI; other names compare as written (as
  XSL patterns, MSXML 3's default, do);
- `node.rs`, `docm.rs`, `lists.rs`: IXMLDOMNode and the interfaces made
  from it (document 1 to 3, element, attribute, character data, text,
  CDATA, comment, PI, document type, entity, notation), node lists (a
  node's children live; selectNodes' and getElementsByTagName's fixed),
  attribute maps (live), the parse error, the implementation and
  IEnumVARIANT. load takes a file name or file: URL, an http: URL, an
  IStream (Delphi's TStreamAdapter), bytes (VT_ARRAY | VT_UI1) or another
  document; save a file name, an IStream or a document. Loading is
  synchronous whatever `async` says (readyState is 4 at once;
  onreadystatechange's IDispatch is called once);
- `com.rs`: the objects' IUnknown, BSTRs and VARIANTs (W32OLE's). Each
  vtable entry is a thunk made by `com_thunks!` (realign the stack, copy
  the arguments, call the Rust function, return as stdcall), so the
  methods need not be exports. A string argument is read up to its NUL,
  not by its length prefix: programs pass `L"..."` where a BSTR goes,
  which MSXML takes;
- `disp.rs`, `disptab.rs`: IDispatch for every object, by MSXML's own
  DISPIDs (tables generated from MSXML's type library as Delphi's
  msxml.pas has it, `tools/scripts/gen_w32xml_disp.py`): Invoke turns
  DISPPARAMS into the vtable method's arguments and calls it, so an
  OleVariant (`CreateOleObject('Msxml2.DOMDocument')`) works;
- `xslt.rs`: transformNode and transformNodeToObject: XSLT 1.0 and IE
  5's XSL (`http://www.w3.org/TR/WD-xsl`, which MSXML 3 runs too and
  Delphi's WebSnap XSLProducer demos use: no built-in templates, the last
  matching template wins, value-of and apply-templates without a select).
  The result is built as a tree and written by xsl:output's method (xml,
  html, text; html when the result is an `html` element), indented when
  asked (html by default). transformNode's string has MSXML's
  `encoding="UTF-16"` declaration; transformNodeToObject loads a document
  or writes a stream in the output encoding. Templates (match, name, mode,
  priority, default priorities), apply-templates and call-template with
  parameters, for-each, sort, if, choose, global and local variables and
  parameters (result tree fragments), value-of and text (with
  disable-output-escaping), literal result elements with attribute value
  templates and their namespaces, element, attribute, attribute sets,
  comment, processing-instruction, copy, copy-of, number (level single,
  formats 1, 01, a, A, i, I), message, keys, and current(), key(),
  generate-id(), format-number(), system-property(), element-available()
  and function-available(). xsl:import and xsl:include load their
  modules (files, file: and http: URLs, relative to the stylesheet's own
  URL: load it with load() for that, loadXML gives it none and the current
  directory is used); their top-level elements are gathered into one
  stylesheet, each module's with its import precedence (an imported
  module's templates, variables and outputs lose to its importer's; an
  included one's are the includer's), and xsl:apply-imports runs the
  imported templates. A module that includes or imports itself is an
  error. document() loads XML files and URLs the same way (relative to
  the stylesheet, or to the document of the node that names them;
  document('') is the stylesheet), and msxsl:node-set turns a result
  tree fragment into nodes: both become trees of their own in the source
  document's node arena (each under a document node, so `/` and key()
  stay within it), dropped again when the transform ends. An expression
  that asks for one that is not there yet fails, the tree is added and
  the expression goes again. A document that cannot be loaded is an
  empty node set (MSXML fails). Not done: msxsl:script and xsl:eval;
- `http.rs`: XMLHTTP over W32SOCK: HTTP/1.0, plain http, the request
  made at send (which returns with the answer, asynchronous or not);
  status, headers, responseText, responseXML, responseBody.
- Error info: a failing call sets the thread's error info (W32OLE's
  CreateErrorInfo and SetErrorInfo; source "msxml3.dll", a description in
  MSXML's words ending in CR LF), so Delphi's safecall wrappers raise an
  EOleException with the message: names ("This name may not begin with
  the '1' character:" and the name marked, prefix and local name checked
  apart), the tree ("Only one top level element is allowed in an XML
  document.", "Inserting a Node or its ancestor under itself is not
  allowed.", "The parameter Node is not a child of this Node.", "Insert
  position Node must be a Child of the Node to insert under.", "This
  operation can not be performed with a Node of type ..."), character
  data offsets, queries ("Invalid query or unknown method." and the
  query), the XSLT processor's complaint, save, setProperty and
  getProperty, XMLHTTP (called before open, no answer yet, no server).
  Every object answers ISupportErrorInfo (a tear-off with the object's
  identity), and IDispatch's Invoke gives the description in its
  EXCEPINFO (the system's text for the HRESULT when there is none). Some
  wordings are guesses where MSXML's own were not to hand.
- `schema.rs`, `dt.rs`, `scoll.rs`: validation as MSXML 3 has it, DTDs
  and XDR schemas (XSD came with MSXML 4). The document type's DTD is
  its internal subset, then its external one (read when resolveExternals,
  relative to the document's URL): ELEMENT, ATTLIST and ENTITY
  declarations, parameter entities, INCLUDE and IGNORE sections, and
  external entities. Its default attributes are added as the document
  is read (`specified` false) and typed attributes' values normalized;
  nodeFromID finds an ID attribute's element. An XDR schema (Schema,
  ElementType with content, order and model, AttributeType, element,
  attribute, group, minOccurs/maxOccurs, dt:type and dt:values) is named
  by an element's `x-schema:` namespace (a file or URL, or `#id`, a
  Schema element in the document itself), or held for a namespace by an
  XMLSchemaCache (IXMLDOMSchemaCollection: add from a URL or a
  document, get, remove, length, namespaceURI, addCollection, the
  enumerator) that the document's `schemas` property is set to;
  `namespaces` lists the namespaces of the schemas it has. A content
  model is a Glushkov automaton. validateOnParse (on by default, as in
  MSXML: a DOCTYPE with no element declarations fails) checks the
  document as it is read: undeclared elements, content against the
  model ("Element content is invalid according to the DTD/Schema." with
  what it expected, incomplete content, text where only elements go),
  undeclared, required, #FIXED, enumerated and typed attributes, unique
  IDs and IDREFs that lead somewhere, the root's name, XDR datatypes;
  the error has MSXML's code, reason and the line and position where it
  was seen. validate and validateNode check the document as it is now.
  An external DTD that cannot be read fails the load when validating.
  dataType is an element's dt:dt or its declaration's type (an
  attribute's DTD type: id, idref, enumeration...); nodeTypedValue is a
  VARIANT of it (i1 to ui8, r4, r8, fixed.14.4 as a currency, boolean,
  dates and times as VT_DATE, bin.hex and bin.base64 as byte arrays) and
  put_nodeTypedValue and put_dataType check the value; definition is an
  XDR declaration's node in its schema.

Not done: XSD schemas (MSXML 4's), IXMLDOMSelection's expr/context/matches,
the IXTLRuntime, https.

ADV32 checks it: the classes by ProgID, loadXML and `xml`, navigating
(node identity, live child lists, attributes), editing (createElement,
setAttribute, appendChild, insertBefore, removeChild, attribute nodes,
character data, splitText, normalize), XPath (predicates, unions,
namespaces), namespaces declared on output, moving a node between
documents, cloneNode, parse errors, save and load through a file and an
IStream, preserveWhiteSpace; XSLT 1.0 and WD-xsl through transformNode
and transformNodeToObject (into a document and a stream), a stylesheet
file importing and including others; validation (a DTD's content,
attributes, defaults and IDs, an external DTD with parameter entities,
XDR schemas by x-schema: and inline and in an XMLSchemaCache, validate,
datatypes and typed values); late binding
through IDispatch; XMLHTTP
POST against a server of its own on the loopback, and load() of an http
URL.

In Delphi 7, the CD's `Demos\Internet\XMLTransform` (`work/d7/DEMOS/XMLT`,
`XT.CMD` after FB.CMD) publishes its MyBase data packet transformed into
the memo and saves it (Save Xml). `work/d7/TEST/xmlt.dpr` (a console
program) checks TXMLDocument over msxmldom: build with AddChild,
Attributes and ChildValues, SaveToFile and LoadXMLDocument, the
encoding, editing, IDOMNodeSelect.selectNode, FormatXMLData,
EDOMParseError, TXMLNode.TransformNode with an XSLT 1.0 and an IE 5
stylesheet, and an OleVariant DOM.

### Hyperlinks

W32HLINK.DLL is HLINK.DLL: hyperlink objects (IHlink) and the history of
places visited (IHlinkBrowseContext). Office makes one for every jump;
PowerPoint's slide show makes one for each slide it goes to, without a
target: the link's site then names the target (IHlinkTarget), which is
told to navigate to the location ("257,2,Things"). Programs ask for the
functions by number, so exports.extra fixes the ordinals and HLINK cannot
be one of W32STUB's DLLs.

- The object keeps the target's moniker (W32OLE's file and URL ones), the
  location, the friendly name, the frame and its parameters. Navigate asks
  the browse context for a target already open, then binds the moniker,
  and opens what is no IHlinkTarget with ShellExecute.
- It saves as [MS-OSHARED]'s Hyperlink Object, version 2, with the target
  as a string; loading also reads saved URL and file monikers.
- The browse context's stack forgets what could be gone forward to when
  the program goes elsewhere; going back and forward move in it.
- Not here: aggregation, hyperlinks from the clipboard's data, Internet
  shortcuts (.url files), extension services.

HLINK32.EXE (hlink32.c) checks them: `hlink32 done: 0 failure(s) in 34
checks`.

### The WebBrowser control

W32IE.DLL is SHDOCVW.DLL and IEFRAME.DLL: Internet Explorer's WebBrowser
control (CLSID_WebBrowser and its version 1, `Shell.Explorer`), for
programs that show a page in a window of their own (FrontPage's Preview
tab, Delphi's TWebBrowser, help viewers, installers). The page is drawn by
WebRS2 ([BROWSER.md](BROWSER.md)): the control starts `OS2\APPS\WEB.EXE
-embed WINDOW PIPE`, whose page window is a PM child of the control's
window in the other process, and the two talk over a named pipe
(`\PIPE\RS2IE\...`), one tab-separated line per message (the list is in
`userland-std/web/src/embed.rs`). `SET W32IEVIEW=` names another program
for the page; `SET W32IE=1` traces the control and its lines with
OutputDebugString.

- Interfaces: IWebBrowser2 (and IWebBrowser, IWebBrowserApp) with
  IDispatch (Navigate, Navigate2, GoBack, GoForward, GoHome, Refresh,
  Stop, LocationURL, LocationName, ReadyState, Busy, Visible and the
  other properties, PutProperty/GetProperty), IOleObject,
  IOleInPlaceObject, IOleInPlaceActiveObject, IViewObject2,
  IPersistStreamInit, IPersistPropertyBag, IPersistStorage (OleCreate's),
  IOleControl, IProvideClassInfo2 and IConnectionPointContainer with
  DWebBrowserEvents2 and DWebBrowserEvents.
- Events (to DWebBrowserEvents2's sinks): BeforeNavigate2 (also for a
  link clicked or a script's navigation: WebRS2 asks first, and Cancel
  stops it), DownloadBegin, NavigateComplete2, DownloadComplete,
  DocumentComplete, TitleChange, StatusTextChange, CommandStateChange
  (Back and Forward).
- A path (`D:\TMP\A.HTM`, `\\server\share\A.HTM`) is navigated to as its
  `file:` URL, as Internet Explorer does.
- `res://MODULE/[TYPE/]NAME` pages come from a module's resources (RT_HTML,
  23, unless TYPE is given; `#n` for numbers), and so do their scripts,
  style sheets and pictures; MODULE may be a path
  (`res://C:\DIR\X.DLL/A.HTM`). `about:` followed by HTML shows that HTML.
- HTML from the program: the Document property is an IHTMLDocument2
  whose `write`, `writeln`, `open` and `close` (also by IDispatch) and
  whose IPersistStreamInit::Load show the HTML given as the page at the
  current address (about:blank if none), with no navigation events, as
  Internet Explorer's. ICustomDoc::SetUIHandler is there too.
- Scripts: `window.external` is the object of the program's
  IDocHostUIHandler::GetExternal (the site's, or SetUIHandler's): calling
  a member invokes the method, reading one as a value reads the property,
  setting one puts it; strings, numbers (whole ones as VT_I4), booleans
  and null go both ways. `alert` and `confirm` go to the site's
  IDocHostShowUI::ShowMessage, else a message box titled Microsoft
  Internet Explorer; `prompt` shows the Explorer User Prompt dialog.
  WebRS2 asks these of the control over the pipe and waits for the
  answer.
- The page's DOM, as MSHTML gives it (`w32ie/src/dom.rs`): the
  Document's other members and interfaces (IHTMLDocument3, IHTMLDOMNode),
  its elements, collections, styles, events, location and window
  (`parentWindow`, `Script`), by IDispatch (any name: late binding, as
  scripting languages and Delphi's Variants call them) and by MSHTML's
  typed interfaces: IHTMLDocument2/3, IHTMLElement/2, IHTMLDOMNode,
  IHTMLElementCollection, IHTMLWindow2, IHTMLStyle, IHTMLEventObj,
  IHTMLLocation and the input, textarea, select, option, form, anchor,
  image and body elements' (`userland/w32ie/src/dom_gen.rs`, made by
  `tools/scripts/gen_w32ie_dom.py` from MinGW-w64's mshtml.h; an element
  answers QueryInterface for its own kind's only). Each object stands for
  one of the page's script objects in WebRS2: a member's call, read or
  write is asked over the pipe, and webjs's prelude does it with MSHTML's
  names (`all`, `item(name or index)`, `tags`, `innerText`,
  `execScript`, `attachEvent`/`detachEvent`, `window.event`,
  `srcElement`). The caller waits, and the page may call back into the
  program meanwhile (alert, window.external, the program's handlers).
  Objects of a page are gone once another is shown (calls on them fail).
- The program's objects in the page: an IDispatch given to the page (as
  `element.onclick = obj`, to attachEvent, as an argument) or returned
  by window.external's members is one of the page's objects; calling it
  as a function (an event handler) invokes its DISPID_VALUE.
- Keys the page does not use go to the control's window, so the program's
  own keys work while the page has the focus (Alt+F4, its accelerators).
  WebRS2 ends when the control's window goes or the pipe closes.
- Not here: calls from a thread other than the control's window's (they
  fail), enumerating collections (`_newEnum`), typed members whose
  objects are of interfaces not listed above (E_NOTIMPL; their IDispatch
  members work), the DOM's layout numbers (offsetWidth and the like are
  0), the host's other IDocHostUIHandler services (GetHostInfo's flags,
  ShowContextMenu, TranslateUrl), NewWindow2, printing (ExecWB), and
  drawing into a device context (IViewObject::Draw paints nothing).

IE32.EXE (ie32.c, MinGW) is a container that hosts the control: `IE32
URL` shows a page; `IE32 -test` writes five pages into the current
directory and checks navigation, the properties, Back and Forward, a
navigation cancelled in BeforeNavigate2 and a script's navigation; then
`res://IE32.EXE/RES.HTM` (ie32.rc), whose script uses window.external,
confirm, alert and prompt, HTML given by IHTMLDocument2::write and by
IPersistStreamInit::Load, and an `about:` page of HTML; then the DOM of a
form page: body, all and item, getElementById, values, QueryInterface by
kind, click(), innerHTML, style, createElement and appendChild,
execScript and the page script's variables and functions by IDispatch,
and the program's handlers by onclick and attachEvent reading
window.event: `IE32: PASS`. Tested also: FrontPage 2000's Preview tab (a typed page,
edited and previewed again, Alt+F4 from the preview); Delphi 7's
TWebBrowser: a control made at run time (events, LocationName, the
Document through MSHTML.pas's interfaces and through Variants, execScript,
Script's members, click(), a TInterfacedObject as onclick and attachEvent
handler) and one from the form designer (its ControlData in the .dfm,
shown in the designer, built and run with F9 under the IDE's debugger).

### ODBC

W32ODBC.DLL is ODBC32.DLL, the driver manager; W32ODBCP.DLL is
ODBCCP32.DLL, the installer and the administrator's dialogs. They know
no database: a data source names a driver, a Win32 DLL that the
database's maker supplies.

- Data sources and drivers are where Windows has them:
  `Software\ODBC\ODBC.INI` (HKCU the user's, HKLM the system's) and
  HKLM's `Software\ODBC\ODBCINST.INI`. File data sources (FILEDSN,
  SAVEFILE) are text files.
- SQLConnect, SQLDriverConnect and SQLBrowseConnect load the driver and
  make its handles; every later call goes to it with the driver's own
  handle. The program's handles are checked against a table, so a wrong
  or freed one gives SQL_INVALID_HANDLE. Attributes set before connecting
  are given to the driver when it connects.
- A driver is called by its W functions if it exports SQLConnectW or the
  like, and text is converted each way, so ANSI programs work with
  Unicode drivers and the other way round. The ANSI code page is the
  process's OS/2 one (437, 850), as everywhere in this layer.
- ODBC 2 and 3: an old program's calls (SQLAllocEnv, SQLTransact,
  SQLSetConnectOption, SQLExtendedFetch...) reach a new driver as the
  new ones, a new program's an old driver as the old ones; date and time
  types and SQLSTATEs (S1010, HY010) are those of the program's version.
- SQLGetDiagRec and SQLGetDiagField give the driver's records with its
  native errors; the manager's own start with
  `[rs2][ODBC Driver Manager]`. It checks the order of calls itself
  (HY010, 24000, 08003, IM001, IM002, IM003...).
- Programs import by number as well: a function's ordinal is its old API
  number, the W one's 100 more, the A one's 200 more (exports.extra).
  ODBCCP32's are not checked against a Windows one.
- SQLConfigDataSource calls ConfigDSN in the driver's setup DLL, always
  with an attribute list: Oracle's reads it without looking for NULL.
- `SET W32ODBC=1` logs every call and what it gave to the kernel log.
- Not here: connection pooling (the attributes are accepted), the cursor
  library (SQL_CUR_USE_ODBC gives the driver's cursors), the trace file,
  translators' work on data, and SQL_C_WCHAR data from a driver that does
  not know it.

ODBC32.EXE installs the test driver as an ODBC 3 Unicode, an ODBC 3 ANSI
and an ODBC 2 driver, makes data sources, and runs the same checks through
each as a program of either version: `odbc32 done: 0 failure(s) in 688
checks`. It ends by removing them. `ODBC32 LIST` shows the drivers and
data sources, `ODBC32 LOGIN DSN USER` asks for the password (not shown) and
checks a real Oracle database, reading only, `ODBC32 CONNECT "DSN=..."` connects and prints the
diagnostics. ODBCAD32.EXE adds, configures and removes data sources.

Tried with real programs: Oracle's driver ("Oracle 11.2 client"), and the
BDE ("Delphi 7"), an ODBC 2 program, reading the ODBC 3 test driver's rows
in a TQuery.

### Out-of-process COM

W32OLE runs local servers (EXEs that serve COM classes) and type
library interfaces between processes, as Delphi's Automation servers
and their clients need (D7's `Demos\ActiveX\OleAuto`: AutoDemo drives
MemoEdit). Its parts:

| Part | State |
|------|-------|
| Type libraries (typelib.rs, msft.rs, sltg.rs) | LoadTypeLib(Ex) of a .tlb file or an EXE's or DLL's TYPELIB resource (`FILE\n` for resource n), in both formats: MSFT (MIDL, widl, ICreateTypeLib2) and SLTG (ICreateTypeLib's: Delphi's type library editor writes these). Layouts as Wine documents them; SLTG help strings (compressed) come back empty. stdole2.tlb's first types (GUID, DISPPARAMS, EXCEPINFO, IUnknown, IDispatch, IEnumVARIANT) are built in, as rs2 has no stdole2.tlb. Libraries are loaded once per process and kept. RegisterTypeLib writes HKCR\TypeLib\{libid}\ver (lcid\win32, FLAGS, HELPDIR) and HKCR\Interface\{iid} (ProxyStubClsid32 the type library marshaler) for dual, oleautomation and dispinterfaces; LoadRegTypeLib, QueryPathOfRegTypeLib, UnRegisterTypeLib |
| ITypeLib, ITypeInfo (typeinfo.rs) | the attributes, FUNCDESC/VARDESC/TYPEATTR, names, IDs of names, documentation, implemented types, ITypeLib2/ITypeInfo2's plain calls (custom data: none). A dual interface has its two views, as on Windows: TKIND_DISPATCH (GetTypeInfoOfGuid's: [retval] becomes the result, it inherits IDispatch) and TKIND_INTERFACE (GetRefTypeOfImplType(-1)). No ITypeComp |
| ActiveX controls' helpers (ole2.rs, font.rs) | streams and lock bytes on HGLOBALs (CreateStreamOnHGlobal grows the caller's HGLOBAL to exactly the stream's size: Delphi reads it back with GlobalSize), CreateOleAdviseHolder, CreateDataAdviseHolder, ReleaseStgMedium, OleRegGetUserType, OleRegGetMiscStatus, OleRegEnumVerbs, OleRun and friends over IRunnableObject, OleDraw, menu descriptors (no menu merging), IsAccelerator; the standard font object (OleCreateFontIndirect: IFont, IFontDisp, IPropertyNotifySink through a connection point). OLEPRO32 is W32OLE, by import and by LoadLibrary. No OLE clipboard, drag and drop, picture object or property frames yet. Delphi 7's ActiveX Control wizard makes a control that registers, imports onto the palette, drops onto a form (its properties set through IDispatch) and runs in a program (events through its connection point) |
| Structured storage (storage.rs, crates/cfb) | compound files: StgCreateDocfile (a NULL name: a temporary file deleted on release), StgOpenStorage, their ILockBytes forms, StgCreate/OpenStorageEx, StgIsStorageFile/ILockBytes. A document is read whole into a tree in memory and written whole (crates/cfb: version 3, 512-byte sectors, the mini stream for small streams, a balanced red-black directory, DIFAT past 109 FAT sectors) on the root's Commit, or on the last release when not transacted; IStorage (all of it: CopyTo and MoveElementTo through the destination's own methods, transacted Revert to the last commit), IStream, IEnumSTATSTG, IRootStorage::SwitchToFile. Read/WriteClassStg/Stm, GetClassFile (a compound file's class, else its extension's), Read/WriteFmtUserTypeStg (the CompObj stream), OleSave, OleSaveToStream, OleLoadFromStream. No IPropertySetStorage, no locking between processes (each open reads the file) |
| Monikers (moniker.rs) | the running object table, shared between processes (GetRunningObjectTable: Register, Revoke, IsRunning, GetObject, NoteChangeTime; EnumRunning lists the process's own; names compared case blind), CreateBindCtx, file monikers (CreateFileMoniker: display name, IsEqual, Hash, BindToObject through the table). Excel registers its workbooks |
| URLMON (urlmon.rs) | URL monikers for files: CreateURLMoniker(Ex) (relative to a context URL), RegisterBindStatusCallback (the bind context's "_BSCB_Holder_" object parameter), CreateAsyncBindCtx(Ex), CreateFormatEnumerator, BindToStorage reading a file: URL or path into a stream and telling the callback as Windows' file protocol does (OnStartBinding, OnProgress with BINDSTATUS_CACHEFILENAMEAVAILABLE naming the file itself, OnDataAvailable with all of it, OnStopBinding; MK_S_ASYNCHRONOUS for BINDF_ASYNCHRONOUS, the callbacks done by then), URLDownloadToFile, URLDownloadToCacheFile, URLOpen(Blocking)Stream, IsValidURL. Other schemes fail (INET_E_RESOURCE_NOT_FOUND). Imports of URLMON's other functions are stubs. IE 5's setup engine fetches its cabinets so |
| Making type libraries (create.rs, msftw.rs) | CreateTypeLib and CreateTypeLib2: ICreateTypeLib2 and ICreateTypeInfo2 over the same model (a library being made is also an ITypeLib, each of its types an ITypeInfo; an interface made TYPEFLAG_FDUAL becomes a dual, its ICreateTypeInfo its TKIND_INTERFACE view). AddRefTypeInfo to another library's types makes imports; LayOut works out vtable offsets, member IDs and structure layouts; SaveAllChanges writes an MSFT file (both functions write MSFT) and LoadTypeLib reads the new file afterwards. Custom data, SetMops and the like are accepted and dropped; the name and GUID hash tables are left empty (rs2's reader does not use them). Delphi's IDE writes a project's .tlb this way when it compiles one |
| Calling through types (invoke.rs) | ITypeInfo::Invoke: DISPPARAMS' arguments (by position, named, DISPID_PROPERTYPUT; optional ones, defaults) changed to the vtable function's parameter types and the function called; [retval] into the result; a failed HRESULT is DISP_E_EXCEPTION with EXCEPINFO from the thread's error info. DispCallFunc, DispInvoke, DispGetIDsOfNames, DispGetParam, CreateStdDispatch. CreateDispTypeInfo is refused |
| The default handler (handler.rs) | the object a container gets for an embedded or static object: it keeps the object's storage and draws the pictures cached in it ("\2OlePres000"), with GetColorSet, GetData and the cache's interfaces. OleConvertOLESTREAMToIStorage and back, for OLE 1's objects (Access' OLE Object fields). Running the object, or a verb, starts its class's local server: the handler loads the storage there, passes the object's calls on to it, has it tell (IAdviseSink) when its data changes, and renews the cached pictures, until the server closes it. A client's own data sink (DAdvise) is connected to the server itself: Word caches no picture, and takes a new one when the server tells it. IViewObject2's extent is the cached picture's, IOleObject's the server's. Static pictures have no server |
| OLE's own interfaces (oleproxy.rs) | proxies and stubs from a table of each method's parameters: IPersist, IPersistStorage, IPersistFile, IPersistStream, ILockBytes, IStorage, IStream, ISequentialStream, IEnumSTATSTG, IEnumFORMATETC, IEnumOLEVERB, IDataObject, IAdviseSink, IOleObject, IOleClientSite, IOleContainer, IRunnableObject. An STGMEDIUM travels by its content (memory, metafile pictures, streams and storages as references). In-place activation's interfaces (IOleInPlaceSite and the like) are not among them |
| Names for compilers (typecomp.rs) | ITypeComp: VBA and Jet bind a library's functions, constants and application object's members with it |
| What Access relies on | a pointer to a coclass in a type library is its default interface; a dual's dispatch view counts and finds inherited members; arguments given to a property without parameters go to the DISPID 0 of the object it returns (`Form!Subform.Form!Total`); VariantClear and VariantCopy refuse a VARIANT of no known type (Jet clears uninitialised ones); a number in a string ends at a NUL |
| Error info (errinfo.rs) | CreateErrorInfo's object, SetErrorInfo/GetErrorInfo per thread (Delphi's safecall exceptions travel this way) |
| Classes and activation (rpc.rs) | CoRegisterClassObject/CoRevokeClassObject (REGCLS_SINGLEUSE, MULTIPLEUSE, SUSPENDED; CoResumeClassObjects, CoSuspendClassObjects, CoAddRefServerProcess, CoReleaseServerProcess). Local servers' classes are in a table in named shared memory (\SHAREMEM\W32\COMCLASS under \SEM32\W32\COMCLASS); CoGetClassObject/CoCreateInstance(Ex) with CLSCTX_LOCAL_SERVER finds the class there or starts HKCR\CLSID\{clsid}\LocalServer32's command with ` -Embedding` and waits (up to two minutes, answering messages sent to it) for it to register. RegisterActiveObject/GetActiveObject/RevokeActiveObject (the running object table, the same table). CoDisconnectObject, CoLockObjectExternal |
| The channel (rpc.rs, wire.rs) | each thread with objects other processes use has a message-only window ("Rs2OleApartment"); a call is a SendMessage to the object's apartment window with its request in shared memory given to that process (DosGiveSharedMem), so it runs on the server's thread from its message loop, as in a single-threaded apartment, and the caller answers calls back to it while it waits; the reply comes back the same way. A message is posted after each call served, so the server's message loop turns over as after one of Windows' posted calls (Microsoft Graph draws and tells its container from its idle time). Releases are posted. Values travel as bytes: numbers, BSTRs, VARIANTs (by-reference ones with their values, copied back), SAFEARRAYs, interface pointers as object references (apartment, stub number, process, IID) |
| Stubs and proxies (stub.rs, proxy.rs) | a stub keeps an object other processes refer to while they hold references (each reference sent carries one, given back on the proxy's last Release); a reference back to its own process is the object itself. A proxy manager per remote object (one identity: QueryInterface(IUnknown) is the same pointer), a proxy per interface, all on one vtable of 512 slot thunks. Shapes: IUnknown, IDispatch (GetTypeInfoCount, GetTypeInfo as the library and type, loaded on this side; GetIDsOfNames; Invoke), IClassFactory, ISupportErrorInfo (answered locally), and any interface a registered type library describes (HKCR\Interface\{iid}\TypeLib), its parameters by type ([in], [out], [in, out], [retval]; the base types, BSTR, VARIANT, SAFEARRAY, interface pointers, structures as bytes). A failed call's error info comes back with it |
| Custom marshaling (wire.rs) | an object with its own IMarshal (not the standard or free-threaded marshaler) is sent as its unmarshal class and the bytes its MarshalInterface writes; the other side creates that class in-process and calls UnmarshalInterface. Microsoft Agent's and Office's balloon objects travel this way: their proxies carry calls themselves (WM_COPYDATA and shared memory) |
| Marshaling into streams (ole2.rs) | CoMarshalInterface writes "RS2M", a length, and the interface as the channel sends it; CoUnmarshalInterface, CoReleaseMarshalData and CoGetMarshalSizeMax read and size it. CoMarshalInterThreadInterfaceInStream and CoGetInterfaceAndReleaseStream use the same format with MSHCTX_INPROC: an object that marshals itself is asked in that context (Agent's proxy makes one for the other thread), anything else unmarshals to the object itself; CoMarshalHresult and CoUnmarshalHresult write and read the 4 bytes. CoBuildVersion and OleBuildVersion say 23.700, NT 4's (MAPI's omint.dll asks) |

Tests: ADV32's com/adv32com.c (its type libraries from com/adv32com.idl
by widl: MSFT as resource 1, SLTG as resource 2; "ADV32 comserver" is
its own local server) and D7's OleAuto demo: a FAT disk with
memoedit.exe, autodemo.exe and a script running `memoedit /regserver`
then `autodemo`; Create, Add Text, Tile, Cascade, Close and Exit all
work, and MemoEdit ends with its last object. The same works with MemoEdit
built by D7's IDE (F9 writes its .tlb through CreateTypeLib2). ADV32 also
makes a library through ICreateTypeLib2, saves it, loads it again and
calls through it. `SET W32OLE=1` traces
W32OLE's activations and failed calls to the kernel log.

Not done: cross-machine COM (CoCreateInstanceEx's server info is
ignored), and proxies to other processes for
interfaces that neither a type library nor oleproxy.rs describes
(QueryInterface for them fails with E_NOINTERFACE): OLE's in-place
activation is among them, so an embedded object opens in its server's
own window.

Linked objects (link.rs; Word's Create from File with "Link to file"):
OleCreateLink and OleCreateLinkToFile make OLE's link object, which is
the default handler with a source moniker in place of a storage of its
own, and IOleLink. Running it binds the moniker (a file is loaded by its
class's server); closing it lets the source go without closing or saving
it. Its storage has the class StdOleLink, the pictures and the "\1Ole"
stream (MS-OLEDS): the moniker, when to update, the source's class and
its time of last change, which IsUpToDate compares with the file's (any
other time counts as changed, also an older one). File, item and
composite monikers load and save as Windows' do. A file without a server
is linked as a package holding its path, which opens the original.

Paste Link (Word's Paste Special): OleQueryLinkFromData and
OleCreateLinkFromData read the source's moniker and class from the data's
"Link Source" (Excel gives a file moniker with the sheet and the cells as
items). As in Windows' OLE, a link whose source is open is bound to it
as soon as it is made, loaded or given a source, so its container follows
changes not yet saved: Word lets go of a link that it finds not running
and hears of nothing after that. The running object table is shared
between processes, so a source in a program the user started is found;
being registered there does not keep an object alive (stub.rs: weak
references). Monikers and bind contexts go to other processes by value.
A source given by name (SetSourceDisplayName: Word's Change Source) is
parsed as Windows does: MkParseDisplayName makes the file's moniker and
the object in the file parses the rest (IParseDisplayName), as only it
knows where an item's name ends (Excel's "Sheet!R1C1" is one item). So a
name with items in a file without a program fails.
A manual link (OLEUPDATE_ONCALL) doesn't watch its source: its picture
changes by Update only. A client's own sinks hear of changes either way.
Not done: the moniker relative to the container, and EnumRunning lists
only the process's own objects.

OleCreateFromFile (Word's Insert > Object > Create from File; package.rs):
a file whose class has a server is loaded there (IPersistFile) and gives
its data for the container's storage (GetDataHere of "Embed Source", else
IPersistStorage's Save: Excel does only that). Any other file becomes a
Package, as with Windows' packager: the file in a `\1Ole10Native` stream
and a picture of an icon over its name. Opening a package copies the file
to TEMP and opens that by ShellExecute (a program only after asking);
changes to the copy don't come back, and the icon is always the standard
application's.

### Windows Installer

Setups of the 2000s are MSI packages, often inside a bootstrapper EXE
(Oracle's JDK 8, Delphi 7). The first target is the JDK 8u191 installer
(`work/media/java/jdk-8u191-windows-i586.exe`): its EXE unpacks a second
EXE, which writes the package (`jdk1.8.0_191.msi`) and four cabinets to
a temporary folder and calls MSI.DLL by ordinal (OpenDatabase, views and
records to look at the package, EnumProducts/EnumRelatedProducts/
GetProductInfo for an older JDK, SetInternalUI/SetExternalUIW/EnableLog,
then MsiInstallProduct). The package installs four files from the
cabinets; the work is done by custom actions in its `installerdll`
binary (unzipping tools.zip, unpack200 of the .pack files, a JRE setup),
which call back into the session (Get/SetProperty, GetMode,
ProcessMessage for progress, records, views).

**Pieces.**

| Part | Where | What |
|------|-------|------|
| Cabinets | `crates/cab` (no_std, host tests) | the CAB format: folders, files, MSZIP (crates/inflate) and LZX; for the installer, and later CABINET.DLL's FDI |
| The database | `crates/msi` (no_std, host tests) | the compound file (OLE structured storage, read; substorages are transforms and nested packages); the string pool and tables; transforms (`_Tables`-relative, per-row masks); the SQL of MsiDatabaseOpenView (SELECT with WHERE, ORDER BY, joins of two tables; INSERT, UPDATE, DELETE on the in-memory tables; CREATE TABLE TEMPORARY); records and MsiFormatRecord's formatted strings; summary information |
| The engine | `crates/msi` | properties (the package's, the command line's, the system's: VersionNT, WindowsFolder...), conditions, directories (source and target, the short\|long names), features and components (install states from ADDLOCAL, levels, conditions), costing (sizes only), the sequence tables, the standard actions, deferred actions run in order with CustomActionData; the host (files, registry, processes, UI) is a trait |
| MSI.DLL | `userland/w32msi` (W32MSI.DLL) | the API (handles, A and W, Wine's ordinals), the host over W32KERN and W32ADV, custom actions (DLL ones from Binary in-process, EXE ones as processes, type 51 properties, type 19 errors, script ones refused), the internal UI (the Dialog/Control tables on W32USER) and the external UI callbacks, the installed-products list under HKLM\...\Installer and Uninstall; Windows' own Installer\Products and Installer\UpgradeCodes keys (packed GUIDs), only written, for programs that look there |
| MSIEXEC.EXE | `userland/w32msi` | /i /x /a /q[n\|b\|r\|f] /l*v PROPERTY=VALUE |

A new version of a product takes the old one's registration away, not its
files: those the new version no longer has stay (RemoveExistingProducts).

Not planned: patches (.msp), advertisement, rollback (an install that
fails leaves what it did), services, COM+ and ODBC actions (logged and
skipped).

**Packages for x64.** The summary information's Template says what a
package is for. The 32-bit MSI.DLL refuses one for x64 with 1633
(ERROR_INSTALL_PLATFORM_UNSUPPORTED); the 64-bit one (MSIEX64.EXE) takes
both. It gives VersionNT64, Msix64, MsiAMD64, ProgramFiles64Folder,
CommonFiles64Folder and System64Folder, and an x64 package's
ProgramFilesFolder is `C:\Program Files (x86)`. A 64-bit component's
registry keys go to the 64-bit view and the others' to the 32-bit one
(`VIEW64`, `VIEW32` in crates/msi). A test package, made on the host:

    cd crates/msi
    MSI_X64_OUT=T64.MSI MSI_X64_FILE=HELLO64.EXE cargo test x64_package

(absolute paths; the file becomes `C:\Program Files\Maker\T64\T64.EXE`).

**Status (December 2026).** The JDK's package installs with MSIEXEC
(`MSIEXEC /i jdk1.8.0_191.msi /qn /l*v LOG INSTALLDIR=E:\JDK8\`, about
ten minutes in QEMU) and the JDK works: `java -version`, javac, a Hello
World, AWT and Swing (Metal) windows. MSI32's API tests pass (66/66 with
the JDK's package). Found on the way:

- DLL custom actions are called through a guard that restores the stack
  pointer and the callee-saved registers: the JDK's MSIunziptools is
  cdecl (it returns leaving its argument), which Windows, running actions
  in another process, survives.
- The installer's MSIInstallJDK needs `SHGetFolderPath(CSIDL_PROGRAM_
  FILES_COMMONX86)`; SHELL32 makes the folders every Windows has when they
  are asked for, and Program Files follows `%ProgramFiles%` (C: of the
  test VM is FAT, without long names: `SET ProgramFiles=E:\Program Files`).
- The PE loader satisfied zip.dll's import of java.dll with java.exe (both
  module JAVA); only loaded DLLs count now.
- nio.dll imports MSWSOCK's TransmitFile (W32SOCK has it); without nio no
  FileChannel works and Java2D finds no fonts.
- awt.dll delay-loads COMCTL32's SetWindowSubclass family by ordinal
  (410-413, in W32CCTL), OLE drag and drop and CoFileTimeNow (W32OLE),
  SHGetSettings (W32SHELL). GetProcAddress gives no stubs for DLLs rs2
  implements, so a missing one is a delay-load exception (`W32EXC=1` names
  its DLL and function).
- Java2D learns the screen's format from `CreateDC("\\.\DISPLAY1")` and
  GetDIBits of a compatible bitmap; both were wrong (no DC; 24 bits, no
  BI_BITFIELDS masks), so it took the screen for 8-bit and drew nothing.

The bootstrapper works too: `jdk-8u191-windows-i586.exe /s` installs the
JDK into `%ProgramFiles%\Java\jdk1.8.0_191` (about ten minutes in QEMU
with `--mem 1G`), and java, javac and a Hello World run from there. What
it took:

- The EXE is 207 MB, 197 MB of it its .rsrc (the second EXE), and the
  second EXE 197 MB again (the package and cabinets). The file system
  reads a module file over 8 MB without its overlay and without the data
  of sections over 4 MB (`fs::load_module_file`); the PE loader builds the
  image below the first such section and reads the section from the file
  into the process 1 MB at a time.
- DosRead and DosWrite move a large file transfer 1 MB at a time (the
  kernel held the whole buffer; each cabinet is one 120 MB WriteFile).
- The dispatcher's guard registrations (above): the second EXE rethrows
  in a catch block.
- The second EXE writes the cabinets on a thread while MSIEXEC runs; the
  package's `waitextractevent` action waits for its named event, under
  `UILevel=2`, a property the engine did not set.
- It runs `%SystemRoot%\msiexec.exe`: CreateProcess of one of Windows's
  programs in its system directory finds rs2's on the PATH (C:\RS2).
- SHLWAPI (W32SHLW), FLS, SetDllDirectory, the preferred UI languages,
  IsWow64Process, ConvertStringSecurityDescriptorToSecurityDescriptor, and
  ACLs that keep their ACEs (HotSpot reads them back).
- The test VM's C: is FAT without long names: `MD E:\TMP& SET TMP=E:\TMP&
  SET USERPROFILE=E:\P& SET ProgramFiles=E:\Program Files` before it
  (the temporary files and Application Data need long names, and C: too
  little room). Its log is `%TMP%\jusched.log`.

A double click on it in the Workplace Shell does it all, with the
package's wizard (needs a JFS or HPFS C:, as after a normal installation).
Beyond `/s` that took:

- The session manager takes a Windows program's kind from its subsystem
  (`module::window_type_of`; its FAPPTYP does not say): a GUI program's
  session, which never has a picture, is not put on the screen while the
  program loads (20 seconds of black).
- The Windows 7 layer (above): on XP the interactive installer warns, then
  ends. It asks RtlGetVersion.
- On Vista and later it wants SHGetKnownFolderPath (W32SHELL; the folders
  are SHGetFolderPath's, and LocalAppDataLow, Downloads and Public) and
  HKLM's `...\CurrentVersion\Installer` InstallerLocation, where MSIEXEC is
  (REGISTRY.DLL makes the value).
- The feature tree (SelectionTree) has its first feature selected, and
  publishes SelectionPath.
- The public JRE is another bootstrapper, `jre.exe`, which the JDK's
  package starts and whose failure it does not mention. Its window is a
  page in an Internet Explorer control, which rs2 has none of, so W32KERN
  adds `/s` when the JDK's setup starts it (`misc::app_arguments`, by the
  program's version strings and `LAUNCHEDFROMJDK=1`; one started by hand
  still needs `/s`). Its 60 MB package is opened without copies,
  GetFileVersionInfo reads only a PE file's headers and version resource,
  and the stub DLL IEFRAME has IERefreshElevationPolicy (nothing to do).

Not yet: `INSTALLDIR=` on the bootstrapper's command line (its settings
validator rejects the value; the default folder works), the installer's
MsiOpenDatabase of the cached package (error 110, harmless), and IMM32
(stubs: AWT's input methods).

`W32EXC=1` also logs an MSVC C++ throw's type, its std::exception message
and the caller of _CxxThrowException, which is how the installer's
failures were found (`JdsError`s with Oracle's messages).

Delphi 7's CD starts the same way: its `install.exe` menu runs
`INSTALL\setup.exe`, InstallShield's launcher, which hands
`Borland Delphi 7.msi` to MSIEXEC (whose wizard is the package's own
dialogs). Before the launcher got that far:

- It imports COMCTL32's InitCommonControls by ordinal (17): "The
  procedure you specified was not found" at load. W32CCTL pins it.
- It copies with OpenFile and the 16-bit `_lopen`, `_lread`, `_lwrite`,
  `_llseek`, `_lclose` (now W32KERN's; they were stubs, so "Error writing
  to the temporary location").
- It finds its messages in `0x0409.ini`, a name it makes with
  `wsprintfA("%#04x", 0x409)`: Windows writes "0x" and then the digits
  zero-padded to the width. wsprintf ignored `#` ("0409.ini"), and the
  launcher's own strings fail its check (error 1158, "Error populating
  strings").
- LoadLibrary of MSI.DLL (W32KERN's table of the Windows DLLs lacked MSI,
  SHLWAPI, MSWSOCK and WINSPOOL; it must match the kernel loader's).
- It loads CABINET.DLL for FDIIsCabinet (whether the package comes as a
  cabinet) and quits without a word when CABINET.DLL is missing: W32CAB.

The MSI's LaunchInterBaseSetup custom action then runs the CD's
`IB6.5\SETUP.EXE` (a Delphi program) with its own wizard. It finishes
now; what it needed:

- SETUPAPI's file queues (SetupOpenFileQueue, SetupQueueCopyA,
  SetupQueueDeleteA, SetupCommitFileQueueA with the callback's
  notifications, the default callback): W32CAB answers for SETUPAPI.DLL
  too. A copy makes missing folders and leaves the file writable.
  SetupInstallFromInfSection does an install section's files
  (SPINST_FILES: CopyFiles, sections and `@file`, DelFiles, RenFiles;
  sources under the given root or the INF's folder, with
  [SourceDisksNames]' path and [SourceDisksFiles]' subfolder; targets
  from [DestinationDirs]; committed with the caller's callback), INI
  files (SPINST_INIFILES: UpdateInis), the registry and RegisterDlls.
  ADVPACK installs IE 5's components with it.
- `HKLM\SOFTWARE\Microsoft\Windows\CurrentVersion` ProgramFilesDir and
  CommonFilesDir, which the registry fills in when they are missing
  (from %ProgramFiles% and %CommonProgramFiles%).
- `<windows>\SYSTEM32\DRIVERS\ETC\SERVICES` (it adds the gds_db port):
  W32KERN takes `<windows>\(SYSTEM32\)DRIVERS\ETC` to %ETC%, else
  `<boot>:\MPTN\ETC`, OS/2 TCP/IP's own.
- CLSID_ShellLink (IShellLinkA/W and IPersistFile) for its Start Menu
  shortcuts: W32SHELL writes and reads `.lnk` files (shell link format:
  header, LinkInfo with the local path, Unicode strings); the registry
  registers the class when it is missing. EOleSysError 0x80040154 and a
  hang without it.
- The Start Menu under USERPROFILE must be on a drive with long names
  (without USERPROFILE it is `C:\WIN32`; on FAT, "Unable to create
  directory").

Its wizard (TFrmWiz2000) is a TPageControl whose tabs are all hidden:
the tab control reserves no tab row without tabs (the pages sat 25 px
low, their bottoms cut). Its labels break lines with LF CR, which
DrawText takes as one break, as Windows (CR LF, LF CR, CR, LF); a blank
line between ran the components label under its combo box. The
development boot volume has `\MPTN\ETC`'s files from dist/manifest.txt,
so SERVICES is there for the gds_db line ("TCP services file does not
exist" without it).

Left as they are: "Unable to create OS service" for the InterBase server
and Guardian (Ignore goes on: W32ADV makes no services), and the
licence file, which gds32's `gds__prefix` puts in the RootDirectory it
read when first called, cached in the DLL. On Windows the setup's
FreeLibrary unloads gds32 and the next load reads the new RootDirectory;
rs2's FreeLibrary leaves DLLs loaded, so an install away from the
default `C:\Program Files\Borland\InterBase` gets "CertWriteFailed"
(OK goes on; %INTERBASE% overrides it).

The MSI's LaunchlJRESetup then runs the CD's `info\extras\jre1-2-2.exe`,
Sun's JRE 1.2.2 in an InstallShield 5 PackageForTheWeb package: it
unpacks into %TMP% and starts the 16-bit `Setup.exe` (WIN16), which
starts the 32-bit engine (`_ISTMP1.DIR\xxxxxxxx._MP`) and `_ISDEL.EXE`,
the 16-bit helper that deletes the setup's files once the engine has
ended. It installs ("Installation completed OK"); what it needed:

- GetWinFlags with WF_WINNT. Without it the 16-bit setup takes the
  Windows 3.1 road (`_INST16.EX_`) and stops with "Setup requires a
  different version of Windows. Error 102."
- `_SETUP.DLL` at its base 0x10000000 (it has no relocations), after the
  engine has put `_ISRES.DLL` (relocatable, also based at 0x10000000)
  somewhere. The kernel keeps 0x10000000-0x12000000 (`vm::DLL_WINDOW`)
  for DLLs that ask for it: a relocatable DLL asking for it, and an
  allocation anywhere, go elsewhere while there is room. A DLL that
  cannot move and finds its range held by PE DLLs that no process uses
  any more has them unloaded (`loader::evict_unused`); rs2 otherwise keeps
  freed DLLs loaded, and the JRE's `_SETUP.DLL` would keep VisiBroker's
  out.
- A running program's file, or a 32-bit DLL in use, cannot be opened for
  writing, replaced or deleted (error 32, as on OS/2 and Windows):
  `_ISDEL` opens the engine for writing to learn whether it has ended.
  When it could, it deleted the setup's files during the install ("An
  error occurred during the move data process: -113").
- LBS_DISABLENOSCROLL list boxes (the Browse dialog's folders) keep
  their scroll bar, disabled when there is nothing to scroll. Showing
  and hiding it resized the list box, which set the bar again: endless
  WM_SIZE, stack overflow.
- The Browse dialog (Choose Folder) is GetOpenFileName with a Windows
  3.1 template: its folder list and drive box (lst2, cmb2) are
  owner-drawn, and the common dialog draws them (a folder, a drive,
  the name). The component list (ISAVIEWCMPTCLASS) draws in its
  dialog's WM_GETFONT, which DefDlgProc keeps from WM_SETFONT.
- MSIEXEC answers messages while it waits for a custom action's
  program. The 16-bit setup broadcasts its registered messages with
  SendMessage and waited for the wizard's window.

After the install the IDE starts (in the same boot: the registry is on
C:, which `xtask run` rebuilds; `COPY C:\OS2\SYSTEM\REGISTRY.DB` to
the hard disk keeps it for later boots) and runs D7REG, which finds the
serial number and key the install recorded; Register Later lets the IDE
come up, "Unregistered". D7REG is a CLX (Qt) program: its widgets set
window regions of hundreds of rectangles (SetWindowRgn ->
Rs2WinSetWindowRgn, ExtCreateRegion -> GpiCreateRegion). Building
those took a split per pair of rectangles; a GPI region's rectangles
are disjoint already and are now taken as they are, GPI regions are
built from rectangles in one sweep, and setting the same window region
again changes nothing. With the shared heap's bins that took D7REG's
wizard from about 150 s to under 90 s when the IDE starts it (13 s on
its own), and the IDE's start after it from about 9 minutes to 90 s.
PM now repaints only the windows that have something to update (the
desktop keeps a set of them) instead of walking every window: D7REG's
wizard shows 23 s after the IDE is started. The IDE's first start
after Register Later copies its defaults from HKLM into HKCU, opening
thousands of keys and values and loading its packages. What made it
slow: FindResource built a string for each directory entry it compared
(now compared in place); DosQueryModuleHandle only found modules with
termination routines among a process's own and loaded the rest again
(now a walk of the process's imports); the FAT driver built an entry,
long name and all, for every directory entry while looking for one
name, and followed the cluster chain from the start for each
(`find_in` matches the raw entry; `entry_pos` keeps its place); the
registry started a write transaction for a key that exists and for a
value set to what it holds already. The IDE is up 33 s after Register
Later, as long as a start with the licence in place.

D7REG run on its own with no `%USERPROFILE%\.borland` folder: Cancel
shows "Cannot create file ...\.borland\registry.dat" and the wizard
stays open, and every Cancel after that does the same. That is D7REG's
own doing: its wizard takes the licence file's name from the profile
folder when it starts and writes it on Cancel without creating the
folder (its other path, which does DirectoryExists/ForceDirectories,
only runs when that name is empty); the IDE creates `.borland` before it
starts D7REG, and from the IDE Cancel ends D7REG and the IDE says
"Registration failed".

Timing tests in QEMU on macOS: run with `--headless`. A QEMU with its
Cocoa window that is hidden or covered is put in App Nap about 45 s
after it starts (`ps -o pri` drops from 46 to 4) and runs about six
times slower from then on, which looks like the guest slowing down
after whatever it ran last.

`W16TRACE=1` and `W32TRACE=1` print the names of registered window
messages; `W32EXC=2` prints the most frequent return addresses on the
stack when a stack overflows (recursion). `W32FILE=1` logs every
CreateFile that fails, every GetFileAttributes and every
CreateDirectory, with the path and result (CreateFile when it
succeeds too, with the handle), and every
GetPrivateProfileString (file, section, key and what it gave). The 16-bit setup's process is
ISSET_SE (`apitrace=ISSET`).

`W32FAIL=1` logs every KERNEL32 call that fails, with the error it sets
and the line of W32KERN's source that gave it (`w32fail: error 2 at
w32kern/src/file.rs:455`); most are expected, so count them and look at
those near the program's trouble. `W32EXC` names the PE module and
offset of the address an exception was raised at.
`W32STACK=<class>` (such as `#32770`) logs, when a window of that class
is created, the return addresses on the stack as module+offset: before
the `|` are words below the stack pointer, left by calls that have
returned (the one that failed, before a program shows its error), after
it the calls that led to the window.

`W32WAIT=1` logs each WaitForSingleObject, WaitForMultipleObjects and
Sleep with its handle and the return addresses up the EBP chain (a
repeat from the same place is logged every 500th time): which wait a
hung program is in. Ctrl+Alt+F12's thread dump shows each thread's user
ESP and EBP and the words on its user stack that follow a call
instruction. A Rust panic in any of rs2's DLLs is written to the kernel
log as well as the program's own output (`panic: ...`), so a program
that vanishes without a word shows why.

The desktop shows and runs shortcuts. `crates/shlink` reads and writes
`.lnk` files (code page 1252 strings; Unicode or ANSI LinkInfo paths;
the ExtraData environment blocks; `%NAME%` expanded, the Windows
directory as W32KERN has it), for W32SHELL's ShellLink, PMWIN's file
icons and PMWP. A `.lnk` file's icon is its icon location's (that icon
group of a program), else its target's; opening it starts the target
program with the shortcut's arguments and working directory, or opens a
folder or document as its object does, or says the target is missing.
Its Shortcut settings page edits the target, parameters, working
directory, comment and Run state (normal window, maximized, minimized;
written back into the file; a new target brings its icon). Its title is
the file's name without `.lnk`, as in Windows, and renaming it keeps the
extension. The name string inside the file is not used: it is a comment
("Create and edit text and graphics in letters, reports..." in the one
Office 2000 makes for Word).

A shortcut's Run state is STARTDATA's PgmControl: PMWP starts the
target with SSF_CONTROL_MAXIMIZE or SSF_CONTROL_MINIMIZE (as it starts a
program object whose Session page says so, WPS.md). The kernel
keeps it for the session and its leading process. An OS/2 window
(windowed VIO session) comes up so (PMVIOWIN sees it as RS2VIOSESSION's
VS_MAXIMIZE / VS_MINIMIZE). A PM program's first main window (a
top-level frame of its own with a title bar, shown neither minimized
nor maximized) does too: PMWIN takes the state with
Rs2TakeStartControl (RS2API 28), once per process. A Win32 program's
W32KERN takes it at start-up and GetStartupInfo reports it as
STARTF_USESHOWWINDOW with wShowWindow SW_SHOWMAXIMIZED or
SW_SHOWMINNOACTIVE, so a CRT's WinMain nCmdShow and Delphi's CmdShow
are the shortcut's. CreateProcess passes a STARTF_USESHOWWINDOW state
to its child (WinExec's too) as `RS2_SHOWWINDOW=<SW_*>` in the child's
environment, which W32KERN takes out at start-up (the program and its
own children do not see it). W32USER's ShowWindow uses the state as
Windows does: SW_SHOWDEFAULT is the starter's state (else
SW_SHOWNORMAL), and so is the first SW_SHOW or SW_SHOWNORMAL of a
captioned top-level window. `SHOWWIN.EXE` (win32test) shows a window as it was
started and logs what it was given; `SHOWWIN n` starts itself through
CreateProcess with show state n.
PMWIN's file icons read a 32-bit Windows program's (PE) icon groups too
(`os2_exe::res::windows`, which knew only Win16 NE files): Win32
programs show their own icons. `MKLNK.EXE` (win32test) makes a shortcut
through ShellLink for testing (`MKLNK x.lnk target args dir show`).

Installers' shortcuts land on the desktop. Without USERPROFILE (rs2's own
setup: one user), W32SHELL's Desktop folder (CSIDL_DESKTOPDIRECTORY and
the common one) is the Workplace Shell's desktop directory,
`<boot>:\DESKTOP`, and the Start menu is a "Start Menu" folder on it
(Programs inside); the "All Users" folders are the user's. With a
USERPROFILE the folders are under it as on Windows. W32MSI's
CreateShortcuts writes the Shortcut table's `.lnk` files (crates/shlink;
an Icon table icon goes to `[WindowsFolder]Installer\[ProductCode]\`),
and RemoveShortcuts deletes them with the package's own empty folder. It
asks SHGetFolderPath with CSIDL_FLAG_DONT_VERIFY (now honoured), so the
Start menu folder is made only when something goes in it. The desktop
shows files that other programs make or delete in its open folders (the
desktop's included): with no DosFindNotify, a 2-second timer compares
each open folder with its directory. Long names need a drive that has
them: on a FAT boot drive "Start Menu" cannot be made (error 206).

W32MSI opens a dialog a NewDialog event brings up where the one it
replaces was, as Windows Installer does, not at its own HCentering and
VCentering: Delphi 7's CustomerInformation (the serial number page) has
HCentering 0.

Upgrade editions check for a qualifying product. CCPSearch looks for
each CCPSearch table signature through its locators: RegLocator,
CompLocator, IniLocator and DrLocator. A DrLocator path without a drive
is tried on every fixed drive, `Depth` levels down. A file signature
(the Signature table) must match the file's version and size, but not
its date or language. When a signature is found, CCP_Success is 1.
RMCCPSearch searches only below the drive picked in the dialog's
VolumeSelectCombo (CCP_DRIVE), which lists the drive kinds its control
attributes name. AppSearch uses the same locators. Office 2000's upgrade
key passes once Office 97 (the user's own) is installed: CCPSearch
finds its MSO97.DLL.

Windows gives a long name a short one (PROGRA~1). HPFS and JFS keep no
second name, so W32KERN builds the short name from the directory as it
is now: the first six usable characters of the name, then ~N, then the
first three of the extension. N counts the directory's earlier long
names that start the same way. GetShortPathName and GetLongPathName
convert between the two forms. Every path a program passes goes through
`os2_path`, which turns a short name that does not exist as written
back into the long one (shortname.rs). Programs from the 8.3 days
depend on this: Office 2000's OPC custom action hex-encodes a file name
from GetShortPathNameA into a 36-byte buffer.

FAT refuses a name that is not 8.3 with ERROR_FILENAME_EXCED_RANGE
before it looks for it. To a Win32 program it is a name that is not
there: a directory of the path gives ERROR_PATH_NOT_FOUND, the last name
ERROR_FILE_NOT_FOUND (file.rs path_error). Only making such a file or
directory gives error 206.

RegisterFonts lists the Font table's files in HKLM
`SOFTWARE\Microsoft\Windows NT\CurrentVersion\Fonts`. The value name is
the row's title, or the font's full name plus " (TrueType)" when the
title is empty. A file in the Fonts folder is stored by its bare name.
Windows loads every font listed there at startup. W32USER instead adds
a listed font, as AddFontResource would, the first time a program asks
for its family. EnumFonts adds them all. Word 2000 needs this: it
refuses to start without Tahoma, which its setup installs. PMWIN keeps
one copy of a font file for all programs (unless the file changes), and
W32USER reads only the tables that name a font: Office's fonts are
53 MB, and a copy for each program filled PMWIN's shared memory.

PublishComponents records the PublishComponent table's qualified
components under `...\Installer\QualifiedComponents\<category>`. Each
value is named for a qualifier and holds the product, the component's
GUID and the data for the program. MsiProvideQualifiedComponent(Ex)
answers with that component's key path and MsiEnumComponentQualifiers
lists the values. Office finds its Assistant characters, templates and
converters this way.
MsiGetUserInfo answers with the name, organisation and product ID that
setup recorded. MsiUseFeature(Ex) answers with the feature's state.

RegisterClassInfo, RegisterProgIdInfo, RegisterExtensionInfo,
RegisterMIMEInfo and RegisterTypeLibraries write the Class, ProgId,
Extension, Verb, MIME and TypeLib tables to HKCR as Windows Installer
does (a class's server is its component's key file, its Context the key;
a type library is registered through OLEAUT32's LoadTypeLibEx). Office's
balloon manager (BlnMgr.BlnMgr.1) is registered only this way.

Word 2000's window needed these fixes. Each matches how Windows behaves:

- WM_SETREDRAW TRUE shows a hidden window (DefWindowProc), without
  WM_SHOWWINDOW: Excel shows an embedded workbook's window so. List and
  combo boxes, list views, trees and toolbars keep the message.
- SystemParametersInfo(SPI_GETICONMETRICS) fills ICONMETRICS, including
  the icon title font. Office's command bars build a font from it. When
  the LOGFONT was left unfilled, they computed toolbar rows 12,000
  pixels tall. SPI_GETMINIMIZEDMETRICS is filled too.
- A top-level window created with WS_MAXIMIZE but without WS_VISIBLE is
  maximized, still hidden, before CreateWindow returns. Its WM_SIZE
  says SIZE_MAXIMIZED. Word lays out its bars and document in that
  client area. It ignores the maximized WM_SIZE that comes later, when
  the window is shown.
- ShowWindow sends WM_WINDOWPOSCHANGING and WM_WINDOWPOSCHANGED when it
  shows, hides, maximizes, minimizes or restores a window.
  IsWindowVisible checks WS_VISIBLE on the window and on its parents,
  so a window being shown counts as visible in its WM_SIZE. (PM sizes
  a frame before showing it.)
- SetDIBitsToDevice reads its source y from the bottom of a bottom-up
  DIB. Office draws each toolbar icon out of one tall strip of icons,
  so measuring from the top picked the wrong icon.
- ExtTextOut uses its lpDx advances (x,y pairs with ETO_PDY), aligned by
  their sum. Word draws its text one character at a time at its own
  advances.
- For a TrueType face larger than 256 pixels, GetCharWidth takes the
  widths from the outlines. PM's text box is wrong at those sizes.
  Word measures text with a 2048-pixel Times New Roman and was getting
  widths about twice too large.

The Office Assistant is Microsoft Agent 2.0 (`<windows>\Msagent\
AGENTSVR.EXE`, a local server started with `-Embedding`) driven from a
thread of Word's that MSO9 starts; its balloon is OBALLOON.DLL in Word.
Getting it to start took these, each as Windows does it:

- GetSystemDirectory is `<windows>\SYSTEM32` (made on first use), and
  both the kernel's PE loader and LoadLibrary look there before the
  Windows directory. AgentSvr finds its language DLL in
  `<parent of the system directory>\msagent\intl\Agt0409.dll`.
- The C runtime's multibyte string functions (`_mbs*`, `_ismbc*`),
  `_ltow`, `_ultow`, `_wsplitpath`, `_wmakepath`, `_fcvt` and
  `_EH_prolog` (W32CRT's mbs.rs); CoLoadLibrary, CoFreeLibrary,
  CoRegisterMessageFilter, CoInitializeSecurity.
- A Visual C++ delay-load miss (exception C06D007F) whose DLL rs2 has
  but whose function it lacks gets W32STUB's stub for it, and the
  program goes on, as the import would have bound.
- Custom marshaling and stream marshaling (above).
- TranslateCharsetInfo(TCI_SRCCODEPAGE) of 850 or 437, the OS/2 code
  pages that are rs2's ANSI code page, is ANSI_CHARSET. Agent refused
  US English (SetLanguageID, AGENTERR_LANGUAGENOTFOUND) without it.
- A thread that ends has its windows destroyed (W32KERN's ExitThread
  calls W32USER's Rs2W32UserThreadEnd), and PM stops waiting for a
  reply from a queue whose thread is gone (it checks every second).
  Word hung destroying the Assistant thread's windows.
- EnumFonts for one face adds only that installed font, and a font file
  too big for the memory left is skipped instead of ending the
  process. AgentSvr ran out reading every font Office installs (15 MB
  BATANG.TTF among them).

- UpdateLayeredWindow does what PM can: the window takes the position and
  size, a window region of the source's visible pixels (ULW_COLORKEY:
  every pixel but the key, a PALETTEINDEX key looked up in the source's
  palette; ULW_ALPHA with per-pixel alpha: alpha not 0), and the source's
  pixels; partial transparency is opaque. The region is set again only
  when the shape changes. Agent draws every frame of Clippit this way and
  drew nothing while the call failed.
- A timer ID that does not fit PM's 15 bits, or that shares its low bits
  with another of the window's timers, gets a free PM ID, and WM_TIMER
  carries the program's own ID. Agent's frame timers are 0x10000000,
  0x20000000, 0x40000000 and 0x80000000: all were PM timer 0, and the
  animation stopped after its first frame.
- A child window's parent may be another process's window: PM's windows
  are the system's, so the child's PM parent is that window's client.
  IsWindowVisible asks PM about such a parent. Word puts the balloon's
  contents (MSOBALLOONCHILD and its option buttons) inside Agent's
  balloon window (MSOBALLOON, from BLNMGR.DLL in AgentSvr).

- WS_EX_TOPMOST, and SetWindowPos with HWND_TOPMOST or HWND_NOTOPMOST,
  keep a top-level window above the others with PM's
  `Rs2WinSetTopmost` (PMWIN 9039). Clippit fell behind Word, and a click
  on him went to Word.
- Another process's windows work with SetFocus, SetForegroundWindow,
  SetActiveWindow, GetForegroundWindow and GetWindow(GW_CHILD).
  BLNMGR finds Word's contents as its balloon's child and gives them the
  focus. Agent hands the foreground back to Word when Clippit is
  clicked.
- A pop-up with a border (a `Win32Frame`) passes the focus it gets to
  its client, as PM's frame does. Before this, Word's question box
  never had the focus, and typing went to Clippit.
- PM does not send WM_TRANSLATEACCEL to a parent in another process.
  The message carries a pointer to the sender's QMSG, and AgentSvr
  crashed reading Word's.

Word now starts with Clippit animating on his sheet of paper and the
welcome balloon showing its text and options. Clicking Clippit opens
"What would you like to do?". A question typed there and searched
brings up a list of help topics ("print a document" lists five).
Clicking one opens it in rs2's HTML Help (below), docked beside Word
as Office docks it.

### HTML Help

Microsoft's HTML Help (HHCTRL.OCX) shows `.CHM` files in Internet
Explorer's browser control. rs2's shows them in the help manager's
window, as it shows WinHelp files (WIN16.md "Windows Help"), with no
browser:

- The loader maps HHCTRL.OCX to W32USER, whose `HtmlHelpA/W`
  (`userland/w32user/src/winhelp.rs`) hand the request to WINHELP.EXE
  as WinHelp does: HH_DISPLAY_TOPIC (a topic path from `file.chm::/a.htm`
  or `dwData`) as rs2's command 0x7002, HH_HELP_CONTEXT as
  HELP_CONTEXT, HH_DISPLAY_TOC/SEARCH as HELP_CONTENTS, HH_DISPLAY_INDEX
  as the index, HH_KEYWORD_LOOKUP / HH_ALINK_LOOKUP as the first
  keyword, HH_TP_HELP_* as a control's popup, HH_CLOSE_ALL as HELP_QUIT.
  HH_INITIALIZE, HH_SET_GLOBAL_PROPERTY and HH_SET_WIN_TYPE succeed;
  HH_GET_WIN_TYPE finds no type; HH_GET_WIN_HANDLE gives WINHELP.EXE's
  window. Before a topic shows, the caller's window gives the help
  window its place (rs2's 0x7003): Office's help viewer docks a window
  for its window type and calls from it.
- HELPMGR opens a `.CHM` (`ITSF`) with `crates/chm`: the container
  (the directory's listing chunks; LZX-compressed section 1 decoded a
  reset interval at a time with `cab::lzx`), the contents (`.hhc`) as
  the panels' outline, the topics not in it as hidden panels titled
  from `#TOPICS`, `#IVB`'s context numbers, the index (`.hhk`) as
  keywords. A topic's HTML becomes IPF when it is shown: paragraphs,
  headings (larger Helv), bold/italic/underline, lists, `PRE`, simple
  tables (a row a paragraph), links to the file's topics, BMP and GIF
  pictures (a short palette filled up). Scripts, objects, style sheets,
  frames and links to other files or the web are left out.
- The help window of a `.CHM` has HTML Help's navigation pane on its
  left: a Contents tab (and an Index tab when the file has an index)
  over the outline, books shown "+" closed and "-" open. Clicking a book
  opens or closes it and shows its page (its title and its topics);
  clicking a topic shows it. The topic shown is selected, its books
  opened. Show/Hide (first in the button row, standing for the Contents
  button) widens or narrows the window by the pane, to the left where
  there is room. A caller that places the help window (Office docks it
  in a strip beside Word) gets it with the pane hidden, as Office's
  small window type has it.
- WINHELP.EXE gets 30 seconds to start (5 were too few beside Word and
  Agent). Library lists quote a file with spaces in its path.
- Office 2000's MSOHELP.EXE refuses to start ("IE 3.0 Required")
  unless `HKLM\Software\Microsoft\Internet Explorer`'s Build is four
  characters or more (read into 12 bytes); the registry seeds Build
  (`rs2 HH`) and Version 4.72.3110.0 (IE 4.01's: Access wants 3.00,
  Outlook 4.01 or more; not IE 5's, whose components programs would
  then expect).
- The registry seeds `HKLM\System\CurrentControlSet\Control\Windows`
  CSDVersion (0x300, a DWORD) and ProductOptions' ProductType (WinNT):
  IE 5's setup, run as on NT 4, wants Service Pack 3 or later there.

`cargo test -p chm` converts every topic of Word 2000's help
(work/chm/WDMAIN9.CHM, copied from an install) and compiles it.

### Office 2000

Office 2000 Premium installs from its CD (with Office 97 as the
qualifying product) by its own SETUP.EXE through W32MSI. Give
`INSTALLPFILES=1` on SETUP's command line: rs2 reports Windows XP, and
Office installs the system files it brings (MFC42, MSVCRT40, SCRRUN,
the OLE DB providers) only below Windows 2000 or with that property.
rs2's own DLLs (OLEAUT32, MSVCRT, COMCTL32, RICHED20...) stay what
programs load, whatever files land in SYSTEM32.

| Program | State |
|---------|-------|
| Word | starts, types, automatic bullets and quotes; the Office Assistant (Clippit, its balloon, questions) and HTML Help topics work. Insert > Object makes Microsoft Graph charts and Excel worksheets: edited in their program's own window, returned, saved with the document, reopened and edited again. Create from File embeds an Excel workbook the same way and any file without a server as a package (an icon that opens it). Link to file works for both: Word follows edits saved in Excel, updates the link when the document is opened and the file has changed, and lists it in Edit > Links (Update Now, Open Source, Change Source, Automatic/Manual, Locked and Break Link all work). Paste Special > Paste link works for cells copied in Excel, as a worksheet object and as text: Word follows each change in Excel at once, and double-clicking the object opens the workbook with the cells selected. In a document opened again, the object follows Excel after Update Now |
| Excel | cells, formulas, save, close, reopen, the Chart Wizard and saved charts. Its windows are CS_OWNDC and it draws with the DCs it got while they were smaller: a window DC's client height follows the window's resizes (gdi::client_resized), else its sheets were drawn 194 pixels low. |
| PowerPoint | slides (title, bullets, outline, notes), save, close, reopen, and the slide show: forwards, back, to its end; Excel cells by Paste Link (followed live, updated when the file is opened, double-click to edit, the Links dialog; drawn in Times New Roman where Word uses a sans serif: PowerPoint picks the font, why is not known). The show needs HLINK (see "Hyperlinks") |
| Access | databases: made, opened, closed and reopened; tables, queries, forms (subforms, combo boxes, pictures, tab pages, calculated fields), VBA and its debugger, record navigation, copy and paste, report previews, design and printing. The Northwind, Contacts, Address Book and Inventory samples work. Embedded objects run in their servers: the charts of Northwind's Sales by Category report are drawn by Microsoft Graph, page by page, and the Sales Analysis form's PivotTable opens in Excel, is changed there and comes back. Not: data access pages (they need IE 5's MSHTML). It needs IE's Version in the registry |
| Outlook | runs (Internet Mail Only) after IE 5's setup from the Office CD (F:\IE5\EN\IE5SETUP.EXE, run with `__COMPAT_LAYER=NT4SP5`) has installed Outlook Express: its account wizard, then the main window with the Inbox |
| FrontPage | pages: typing and formatting, tables, hyperlinks, GIF and JPEG pictures, the HTML tab (coloured tags, edits kept on the way back to Normal), save, close, reopen, themes, print preview. Webs: a new One Page Web, its folder list, pages made and linked in it, reopened after a restart, and the Folders, Reports, Navigation, Hyperlinks and Tasks views. the Preview tab (W32IE's WebBrowser control, the page drawn by WebRS2). Not: publishing, forms, frames and the web wizards are untried |

A window of a CS_OWNDC class has one DC for as long as it lives
(`gdi::own_dc`): GetDC and BeginPaint give the same handle, with the
font, colours, mapping and clip region it was left with, and ReleaseDC
leaves it alone; while painting it draws on WinBeginPaint's PS
(`begin_own_paint`, `end_paint`). GetDCEx with DCX_CACHE gives a fresh
one. Word's dialogs (class style 0x828) select Tahoma once, when they
are made, and measure and draw their labels in it: with a fresh DC each
time those were in the system font, and Word cut the ones that did not
fit ("Double strikethro"). CS_CLASSDC gives fresh DCs still.

ScrollDC moves only what can be seen of its window and is painted: where
the pels would come from under another window (the Office Assistant over
Excel's sheet) or from a part still to be painted (the Assistant's shape
changes with each of its pictures), nothing is copied, and the update
region it gives has that part too (`gdi::painted`). It looks again after
the copy, for a window that moved meanwhile.

What FrontPage needed, beyond its start (structured storage, WH_CBT
hooks, `__RTDynamicCast` and FormatMessage's va_list):

- the rich edit control's Text Object Model for its HTML tab (see "Rich
  edit"), whose ranges' fonts colour the tags;
- WM_MOUSEACTIVATE for every press in a window that is not the active
  one, so in the active window's children too: MFC's CView makes itself
  its frame's active view there, and commands go to that view (a double
  click in the folder list gave File > Open otherwise);
- a dialog hidden before its owner is enabled again gives the owner the
  activation when it goes, and ShowWindow lets WM_WINDOWPOSCHANGING take
  SWP_SHOWWINDOW out;
- buttons with pictures (BS_BITMAP, BS_ICON, BM_SETIMAGE), BS_PUSHLIKE,
  BS_MULTILINE, the alignment styles and BS_NOTIFY;
- combo boxes send CBN_EDITUPDATE and CBN_EDITCHANGE for typed text only,
  not for text the program or the list sets (its file dialog completes
  names in them);
- a LOGFONT's lfWidth measured against the face's own average character
  width, not half the em: print preview asks for each font by the width
  GetTextMetrics told it.

Open: with FrontPage running, Word started next stays behind it
(Word is activated, then loses activation to another window, likely
the Assistant's).

GetQueueStatus and MsgWaitForMultipleObjects answer only for the kinds
of messages asked for (PM's WinQueryQueueStatus has them). Word looks for
QS_SENDMESSAGE before each PeekMessage and does not peek while it is set:
when any waiting message set it, a key pressed while Word was busy (after
an automatic bullet, or while the grammar checker loaded) hung it.

Office's first SetCursor comes before any window or WinInitialize:
PMWIN maps the framebuffer in WinSetPointer, WinShowPointer,
WinGetPS, WinGetClipPS and WinGetScreenPS as well, else drawing the
pointer faulted in a process that had not mapped it.

### Oracle 11.2 client

The 32-bit Windows client (win32_11gR2_client.zip, 11.2.0.1.0) installs
with its own installer, Administrator type, and reports success; SQL*Plus
and TNSPING run from the installed system after a restart. Checked against
a real 11.2 database over TCP: SQL*Plus logs in with a user name and
password, and numbers, dates, intervals, a CLOB, DESCRIBE, a 3,000 row
fetch, PL/SQL with DBMS_OUTPUT and a server error (ORA-00942) come back
right. Accented letters show as code page 1252 bytes in the OS/2 page
("é" as "Ú" in 850), as SQL*Plus does in a Windows console unless
NLS_LANG names the console's page.

The installer runs on its own Java 1.5, starts a service on this computer
for its checks and runs batch files. What it needed:

- The loader binds a Win32 import to the DLL of that name **the process
  itself** uses (`find_in_process`), else looks for one as Windows does.
  It took any process's: the installed Java's ZIP.DLL got the JVM.DLL of
  the installer's Java, which was running, and crashed in it.
- CMD.EXE has Windows' command language (userland/cmd/src/wincmd.rs) when
  a Win32 program starts it: W32KERN's CreateProcess sets RS2_WINCMD in
  its environment, and runs .BAT and .CMD files through it. Blocks, ELSE,
  IF DEFINED and EQU..GEQ, CALL :LABEL, GOTO :EOF, EXIT /B, %*, %~dp0,
  %VAR:a=b%, %VAR:~n,m%, FOR /L, /D, /F and /R, SET /A
  and /P, !VAR!, PUSHD. For OS/2 programs CMD and .BAT files are as before.
- VirtualQuery reads a PE image's headers through the kernel (RS2API
  436): another thread may free the block meanwhile.
- PeekNamedPipe on anonymous pipes (RS2API 439), RemoveDirectory's
  ERROR_DIR_NOT_EMPTY, volume names, the administrative shares
  (\\HOST\D$), IPHLPAPI's tables, APCs, HKLM's Session
  Manager\Environment.

Its check of the PATH variable fails ("n/a"): tick Ignore All. The fault
is the installer's: it puts its service's path in quotes, reads it back
with them and looks for the folder \\HOST\"D$\....

ODBC: its installer registers the driver (SQORA32.DLL) with ODBCINST.INI,
and it loads under rs2's driver manager ("ODBC"): connecting to an address
without a listener gives `HY000 12541 [Oracle][ODBC][Ora]ORA-12541:
TNS:no listener` from SQLGetDiagRec, by a connection string and by a data
source made in its own setup dialog. With a real 11.2 database (`ODBC32
LOGIN DSN USER`) it logs in; dates, doubles, Unicode text, NULL, a CLOB in
pieces, parameters, 3,050 rows 100 at a time, SQLTables, SQLColumns and a
server error (42S02, ORA-00942) come back right. A NUMBER without a
precision comes with 15 digits. The client's `bin` must be in the PATH of the
program (the installer sets HKLM's Environment, which programs started by
OS/2 ones do not get): without it the setup DLL finds no ORACLIENT11.DLL
and crashes. Its setup dialog works: its options are a child property
sheet of MFC's ("Property sheets and wizards").

### .NET 4 and Visual Studio 2010

Visual Studio 2010 Professional installs from its DVD and runs: the
compilers and MSBuild from the command line, and the IDE (a WPF program,
so the .NET Framework 4 with it). The DVD is a UDF disc (crates/udf,
kernel/src/fs/udffs.rs): its ISO 9660 half only holds a README, so a
disc's UDF volume is taken first.

| What | State |
|------|-------|
| .NET Framework 4 (its own setup, Client Profile and Extended) | installs; console, Windows Forms, GDI+ and WPF programs run on Microsoft's runtime (clr.dll) |
| Visual Studio's setup, unattended | installs the IDE, Visual C++, C#, Visual Basic, the Windows SDK. It ends with 1603 for the optional parts that fail: Web Deploy, Crystal Reports' templates, SQL Server Compact's and Express's setup, SqlPubWiz, the Help Viewer |
| cl, link, rc, mt, lib, csc, vbc, vcvars32.bat, MSBuild | C and C++ with the CRT, MFC 10, precompiled headers, /Zi (MSPDBSRV), debug and release; C# projects |
| The IDE | first start's settings, New Project (C#), the Windows Forms designer, the editor with colours and IntelliSense, building; debugging C#: breakpoints, stepping (F10, F11), Locals, the call stack, continue and stop |
| Not working | the C++ wizards (they are HTML and JScript: MSHTML); F#'s and Team Foundation's packages, whose own installers (WCU\FSharp, WCU\TFS) the unattended setup leaves out |

What had to be there, beyond single functions:

- **The CLR and threads**: a collection suspends the other threads, so a
  thread suspended inside W32KERN's or W32NTDLL's locks leaves them first
  (the TEB has a busy word; SuspendThread waits for it). SetThreadContext
  and GetThreadContext on one's own process's threads, also the trap flag
  (the CLR steps over its breakpoints with it). HEAP_CREATE_ENABLE_EXECUTE
  heaps are executable. Vectored handlers, fibers, the thread pool, timer
  queues and completion ports (pool.rs), interlocked lists, SRW locks and
  condition variables, activation contexts (which say nothing: rs2 binds
  by name).
- **Waiting** in a single-threaded apartment: CoWaitForMultipleHandles
  dispatches only COM's, DDE's and paint messages, leaving the rest in the
  queue; MsgWaitForMultipleObjects wakes when a handle is signalled as
  well as for input.
- **Versions**: every Win32 program sees Windows XP SP3.
- **Signatures**: the setups check their packages. CRYPT32 and WINTRUST
  (crates/authenticode) verify Authenticode on programs, cabinets and MSI
  files against Microsoft's roots and whatever is in the registry's
  stores. The roots are built in (crates/authenticode/roots): the two
  older ones and, since 2026-12-31, "Microsoft Identity Verification Root
  Certificate Authority 2020", which programs signed with Microsoft's
  Trusted Signing need. RFC 3161 time stamps count. When the program asks
  WinVerifyTrust for revocation, the lists are fetched and checked; with
  no list to be had the answer is 0x800B010E
  (CERT_E_REVOCATION_FAILURE), where Windows' defaults may let it pass.
  The time-stamp signer's own chain is not checked for revocation.
  ADVAPI32's CryptoAPI is
  crates/cryptoapi (RSA, SHA-2, AES, DES, 3DES, RC2, RC4).
- **Web servers' certificates**: when a program asks
  CertGetCertificateChain for a chain for server authentication, Mozilla's
  roots count too (the webpki-roots crate, data under the
  [CDLA-Permissive-2.0](licenses/CDLA-Permissive-2.0.txt)) and whatever is
  in the registry's ROOT stores. They are not in the ROOT store a program
  opens, and no signature of code is trusted by them. Such a chain is
  checked strictly (crates/authenticode, web.rs): RSA or ECDSA (P-256,
  P-384) with SHA-2, authorities marked as such, their depth, the dates,
  the usage. CertVerifyCertificateChainPolicy (SSL) compares the server's
  name with the certificate's. Refused although Windows takes them: an
  authority with name constraints, SHA-1. Revocation is looked at when the
  program asks for it: the authority is asked about the certificate
  (OCSP), else its list is fetched, also one that is about a part of its
  certificates only. With neither to be had the chain says "unknown" or
  "offline", and it is for the program to say whether that will do. An
  engine of the program's own (CertCreateCertificateChainEngine) may name
  the only roots that count. The roots are as old as the build.
- **TLS** (SChannel, in SECUR32): TLS 1.2 and 1.3 for clients, so that
  programs which use Windows' own TLS reach `https:` addresses. The
  protocol is the rustls crate's (Apache-2.0, ISC or MIT; with
  rustls-webpki and untrusted, ISC, and subtle, BSD-3-Clause), its arithmetic rs2's own
  (crates/tlsclient, crates/cryptoapi, crates/rs2crypto); the package is
  userland/w32adv/src/schannel.rs. AES-GCM with X25519, P-256 and P-384,
  server names, ALPN, both credential structures (SCHANNEL_CRED and
  SCH_CREDENTIALS). The server's certificate is checked as above, with its
  name, unless the program says it checks for itself; random numbers come
  from RANDOM$ or there is no connection. Not there: servers, certificates
  of the client, TLS before 1.2, ChaCha20 and CBC suites, resuming an
  earlier session, fetching an authority's certificate that the server
  left out. `SCHAN32.EXE` and `SCHAN64.EXE` check it against
  `userland/win32test/tlsserver.py` on the host, with certificates that are
  good, for another name, out of date, withdrawn and of an unknown
  authority.
- **Security descriptors** (sd.rs) are kept and given back, absolute,
  self-relative and as SDDL; nothing enforces them. ImpersonateSelf,
  token statistics and IsWellKnownSid answer for the one user.
- **Detours**: the C++ compiler's drivers patch system functions. A page
  of an rs2 DLL's code that a process writes to becomes its own copy, and
  a suspended program's import table may be rewritten to name one more
  DLL (VirtualAllocEx and WriteProcessMemory in it).
- **RPC** (rpcrt.rs, ndr.rs): MSPDBSRV, which the compilers share a
  program database through, is an ncalrpc server. An endpoint is the pipe
  \PIPE\RPC\{endpoint}; MIDL's -Oicf format strings drive the marshaling;
  context handles and callbacks work. No network, no security, no
  asynchronous calls.
- **Memory-mapped files**: every view of a file that may be written is
  written back, also when the process just ends; mapping beyond the end
  makes the file grow (the linker writes its output so). SEC_IMAGE
  mappings lay a PE file out. GetFileInformationByHandle's index is the
  file's own.
- **UpdateResource** (crates/peres): mt.exe embeds manifests with it.
- **The global assembly cache** in Windows Installer packages
  (MsiAssembly), feature costs, transactions (MSI 4.5) and joins that
  look rows up: vs_setup.msi has tens of thousands of rows. Its registry
  writes are batched (Rs2RegBatch), and the registry itself puts runs of
  writes in one transaction (userland/registry/src/lazy.rs).
- **Batch files**: Win32 programs' CMD has FOR /F and /R, SET /A and /P,
  delayed expansion (wincmd.rs); `CMD /WIN` starts it by hand. REG.EXE is
  rs2's (QUERY, ADD, DELETE).

#### The Windows Imaging Component and fonts

W32WIC.DLL (WINDOWSCODECS; crates/wic) decodes PNG, BMP, ICO, GIF, JPEG
and TIFF and encodes all but ICO; format converters, scalers, flips and
palettes; no metadata, no colour management. WPF loads every picture
through it. `SET W32WIC=1` traces it.

WPF reads font files itself and needs Arial, Times New Roman and Courier
New in the Fonts folder. rs2 has the Liberation fonts, which measure the
same: the first look into %WINDIR%\Fonts makes files of them with those
names (crates/sfntname, w32kern's fonts.rs). The registry lists them as
"Arial (rs2)" and so on, which GDI passes over.

#### GDI+

W32GDIP.DLL (GDIPLUS; crates/gdip) is GDI+'s flat API: System.Drawing,
and so Windows Forms' designer. Shapes with anti-aliasing, all the
brushes, pens with dashes, caps and joins, paths, regions, transforms,
text by the faces' own outlines, pictures (crates/wic), colour matrices,
EMF and WMF through GDI. Not there: effects, EMF+ records (a metafile
holds what GDI can say). `SET W32GDIP=1` traces it.

#### USP10, MSCTF, URLMON, MSXML 6

- USP10 (Uniscribe) is part of W32USER (uniscribe.rs): Latin, Greek and
  Cyrillic text in one run per script, without reordering or shaping.
  Visual C++'s and Visual Studio's native dialogs draw with ScriptString.
- MSCTF's objects cannot be made: there are no text services, as on a
  Windows where they are turned off. The shell's AutoComplete class exists
  and suggests nothing.
- URLMON has the security and zone managers (.NET asks for the zone of
  every assembly it loads by path: drives are zone 0, \\server\share 1,
  the rest 3; all is allowed) and the URL functions.
- MSXML6.DLL is W32XML with MSXML 6's classes; there is also SAX
  (SAXXMLReader 3.0 to 6.0: ISAXXMLReader with content, error, lexical
  and declaration handlers; not the IVBSAX forms or MXXMLWriter).
- MSFTEDIT is W32RICH.

#### Apartments in one process

A thread's apartment is kept in its TEB (context.rs). Threads that say
COINIT_MULTITHREADED share the multi-threaded apartment, which serves
other processes on a window and worker threads of its own: its threads
need not read messages.

A class whose ThreadingModel is Free is made in the multi-threaded
apartment, also for a single-threaded one, which gets a proxy. (Visual
Studio makes its debug engine through a helper class registered so.) The
other way round nothing is done: an Apartment class that a
multi-threaded thread makes lives where it was made.

Between the apartments of one process interface pointers must be
marshaled, and what comes out is a proxy (inproc.rs). Its calls are
copied as they are on the stack (the number of bytes is what the method
pops, found by making the call) and sent to the object's thread, or made
by one of the multi-threaded apartment's workers; only the interface
pointers among the arguments are changed, to proxies or back to objects. What they are is taken from, in this order: a table
of COM's own interfaces, oleproxy.rs, the interface's registered type
library, or the MIDL proxy DLL registered for it, whose format strings
NdrDllGetClassObject gives. The registration may be in the registry, made
by CoRegisterPSClsid, or in a manifest. A proxy asked for an interface
nobody describes answers E_NOINTERFACE, as on Windows (Visual Studio asks
for private interfaces to find out whether it holds an object or a
proxy); as an argument such a pointer goes as it is. Every proxy has the
standard marshaler's IMarshal. Objects with the free-threaded marshaler,
W32OLE's own and proxies for other processes' go as they are. The global
interface table, CoMarshalInterThreadInterfaceInStream and
IContextCallback::ContextCallback use this.

**Registration-free COM** (sxs.rs): the program's manifest and those of
the private assemblies it depends on may declare classes (comClass) and
proxies (comInterfaceExternalProxyStub, comInterfaceProxyStub); they go
before the registry. Visual Studio's debugger has DebuggerProxy.dll so.
Not: contexts made by CreateActCtx, WinSxS, type libraries there.

To another process an interface described only by a proxy DLL does not go
yet.

#### Debugging managed programs

Visual Studio's managed debugger is in the debuggee as much as outside:
its helper thread and mscordbi share handles and memory. DuplicateHandle
therefore takes handles from and gives them to another process (events,
mutexes, semaphores, files, processes), and a debuggee's process handle
is signalled only after its exit event was continued. `SET W32DBG=1`
traces debug events.

Tried with a C# Windows Forms project: stopping at a breakpoint, F10 and
F11, Locals and the call stack, F5, closing the form, Shift+F5, a second
session. Not tried: Watch and evaluation, attaching, exceptions, native
C++ debugging in the IDE.

F10 and Alt+F5, F9, F10 and F11 are PM's keys for the menu and the
window; a Windows program gets them itself (WM_SYSKEYDOWN), and F10 opens
its menu only when DefWindowProc sees it.

#### Finding out why a program stops

| Switch | Traces (to the kernel log) |
|--------|--------|
| `W32EXC=1` | exceptions raised, with a .NET exception's message; faults with the calls that led there; 2 and 3 say more |
| `W32OLE=1` | activations, marshaling, calls between apartments |
| `W32FILE=1`, `W32WAIT=1`, `W32DBG=1` | files opened, waits, debug events |
| `W32CAP=1`, `W32WIC=1`, `W32GDIP=1`, `W32IE=1`, `REGTRACE=1`, `MSITRACE=1` | those parts |

`Rs2W32Stacks(pid)` (RS2API 446) writes where every thread of a process
is, with the return addresses on its stack.

### DirectWrite

W32DWRT.DLL is DWRITE.DLL, for programs that lay out their text themselves
and want fonts and glyphs only, as Chromium does (`userland/w32dwrt`):

- the installed fonts (Windows' Fonts folder) as collections, families,
  fonts and font sets, with their names, styles and characters; the font
  for characters another lacks; a GDI LOGFONT for a font and back;
- font files by path or from a loader of the program's own;
- a face's metrics, advances, tables and outlines, and a run of glyphs as
  an alpha texture. The outlines are TrueType's, drawn by `crates/gpi`
  without hinting.

Text formats, layouts and the text analyser are missing. A missing method
fails with E_NOTIMPL and logs its name; `SET W32DWRT=1` logs all calls. The
vtables come from `tools/scripts/gen_dwrite_vtbl.py`.

### Polite stubs

W32STUB.DLL exports a stub for each of 11,576 functions of the Windows
system DLLs, named `DLL.Function` (`OLE32.CoRegisterClassObject`). They
are generated by `tools/scripts/gen_w32_stubs.py` from MinGW-w64's import
libraries (the `@N` of a function's decorated name is its argument
bytes; an undecorated name is cdecl) and its headers (the return type).
A stub pops the arguments as the function would and sets
ERROR_CALL_NOT_IMPLEMENTED. It returns the failure value of the return
type: E_NOTIMPL for an HRESULT, the error itself for the registry's
LSTATUS, MMSYSERR_NOTSUPPORTED for a multimedia result, SOCKET_ERROR
(WSASYSNOTREADY for WSAStartup) for Winsock (W32SOCK's missing calls), ERROR_NO_NETWORK for MPR's
WNet calls, ERROR_CALL_NOT_IMPLEMENTED for a NET_API_STATUS (the Net*
calls: MDM.EXE read garbage from NetWkstaUserGetInfo's "success"), and 0
(FALSE, NULL) otherwise. The first call of each stub
is logged (`w32stub: OLE32.CoRegisterClassObject (not implemented)`).

The kernel's PE loader binds an import by name to the stub when the
system DLL lacks it, and logs it once at load time (`loader: ... import
KERNEL32.dll.GetDateFormatA is a stub`). The system DLLs rs2 has no DLL
for yet (the
`WIN32_MODULES` entries mapped to W32STUB) are wholly stubs. As on
Windows, where a program's imports are always loaded, W32KERN's
LoadLibrary and GetModuleHandle of such a DLL give a handle
(0xFFF00000 + 16 × its number in W32STUB's list). GetProcAddress with
that handle gives the stubs. Delphi's CommCtrl, for example, finds
COMCTL32's flat scroll bar calls that way, and calls them without
checking. For the DLLs rs2 implements, GetProcAddress of a missing
function stays NULL: programs probe for optional calls that way.
Imports by ordinal get no stub.

API sets (`api-ms-win-core-*` and the like) are names for system DLLs:
`api_set_host` and `win32_import` in `kernel/src/loader/mod.rs` say which,
W32KERN's `base_name` the same for LoadLibrary.

### Named objects

A named event, mutex or semaphore (Create/Open, A and W) is the same
object in every process that names it (shared.rs). Its state is a slot of
a table in named shared memory (`\SHAREMEM\W32\SYNC`, 256 slots) under a
named OS/2 mutex (`\SEM32\W32\SYNC`); a mutex's owner is a process and a
thread. Each slot has a named OS/2 event semaphore that whoever changes
the object posts. A wait checks the objects' state under the mutex
(sync.rs), and if it cannot be satisfied resets the semaphores of the
named objects it waits for while still holding it (so no change is lost)
and waits on a MuxWait of them and its thread's own semaphore. Creating a
name that is there opens it (ERROR_ALREADY_EXISTS); a name another kind
of object has is ERROR_INVALID_HANDLE; Open of a name nobody has is
ERROR_FILE_NOT_FOUND. "Global\" and "Local\" name the one namespace.
A slot counts each process's handles and is free when the last one is
closed; a process that ended without closing them is found when a name
is looked up. A mutex whose owner ended is abandoned: the next wait for
it gets WAIT_ABANDONED (a wait looks at the owner every 250 ms).
Unnamed objects stay in the process. ADV32's `synchild` checks it.

### Other processes' windows and handles

A Win32 HWND is a small number, and unique in the system: W32USER takes
each window's from a table in named shared memory (`\SHAREMEM\W32\HWNDS`,
foreign.rs) that maps it to the window's PM client (a slot whose PM
window is gone is free again). So a handle passed to another process as
a number is that window there too, as on Windows: SendMessage,
PostMessage, IsWindow and GetWindowThreadProcessId find it in the table
when it is not one of the process's own. Another process's window is
also found through PM, whose windows are the system's. FindWindow(Ex), when no window of this process
matches, walks PM's top-level windows of other processes that are Win32
windows (a `Win32Wnd` client, alone or a frame's FID_CLIENT) and
compares the class and title kept (hashed, without regard to case) beside
each HWND in the table. It asks no window, as on Windows: asking them
hung Access when one belonged to a thread that was waiting. A window
found so is its HWND from the table (else `0x40000000 | its PM client`,
which no window of ours has).
SendMessage (and the Timeout and Notify forms) to it is the cross-thread
send (XSEND_A/W: the owner's thread runs the procedure and its result
comes back), PostMessage the posted form (POSTED); IsWindow and
GetWindowThreadProcessId answer for it. The parameters go as they are,
so only messages without pointers mean the same there, but for
WM_COPYDATA: its COPYDATASTRUCT and data are copied into gettable shared
memory, which the receiver takes before its procedure has them (XCOPY)
and gives back after, as Windows copies them. (Firebird's local protocol
delivers database events so: its server sends WM_COPYDATA to the event
window whose HWND its client gave it.)

OpenProcess on a process that is not our child was signalled at once
(DosWaitChild said "not our child", taken as ended); it now ends when
the process no longer runs (DosQuerySysState). DuplicateHandle into
another process (a target process handle that is not this one) writes
the handle to a table in named shared memory (`\SHAREMEM\W32\DUPS`,
dup.rs): the process it is for, its value (from `0x400000` up, from a
counter) and what it is. That process takes it into its table when it
first uses the value. Handles of processes, files, pipes, file mappings
and named or shared objects pass so; a mapping can be passed on for reading
only. Chromium's processes get all they have from each other this way.

Firebird's local protocol (a database named without a host) needs all
of it: the client finds the server's window ("FB_Server", "Firebird
Server"), sends it WM_USER+1 with its process ID and gets the shared
memory area and slot to use; the server puts a handle to itself,
duplicated into the client, in the slot, and the client waits on it to
see the server end. Before, FindWindow did not find the window
("unavailable database"), and then the handle was signalled at once
("connection lost to database"). ADV32's `xwndchild` checks each part.

### Debugging

Windows' debug API is W32KERN's debug.rs over OS/2's DosDebug.
CreateProcess with DEBUG_PROCESS or DEBUG_ONLY_THIS_PROCESS starts the
program traced (DosExecPgm EXEC_TRACE) and a session thread in the
debugger that connects to it (DBG_C_Connect) and lets it run one
notification at a time (DBG_C_Go, DBG_C_Continue). Each notification
becomes a debug event on a queue that WaitForDebugEvent takes from (with
its time out); the session waits for ContinueDebugEvent before the
debuggee goes on, as Windows keeps a debuggee stopped from an event to
its continue.

A stopped debuggee's other threads stop on their way back to user mode,
except a thread in a must-complete section (DosEnterMustComplete): PMWIN
holds the PM lock, which every PM program shares, in one, and a debugger
that posts or draws before it continues would wait for that lock for
ever (Delphi 7 did, with a debuggee whose threads posted messages and
called OutputDebugString). Such a thread stops when DosExitMustComplete
returns. SuspendThread and another thread's critical section wait for it
the same way. ADV32 checks two threads' OutputDebugString under a debugger.

| DosDebug | Windows |
|----------|---------|
| the program's DBG_N_ModuleLoad | CREATE_PROCESS_DEBUG_EVENT (a handle to the file, the process and thread 1, the image base, the TEB, the entry point, lpImageName) |
| DBG_N_ModuleLoad / ModuleFree of a PE DLL | LOAD_DLL_DEBUG_EVENT (before its DllMain) / UNLOAD_DLL_DEBUG_EVENT; rs2's own DLLs (W32KERN...) are not reported |
| DBG_N_ThreadCreate / ThreadTerm | CREATE_THREAD_DEBUG_EVENT / EXIT_THREAD_DEBUG_EVENT |
| DBG_N_ProcTerm | EXIT_PROCESS_DEBUG_EVENT (the process handle is signalled) |
| DBG_N_Exception | EXCEPTION_DEBUG_EVENT, OS/2's codes as NT's (first chance for the pre-first and first chances, else last), or OUTPUT_DEBUG_STRING_EVENT |
| DBG_N_Watchpoint | EXCEPTION_SINGLE_STEP, its register's bit in the thread's DR6 |
| DBG_N_AsyncStop (DBG_C_Stop, for DebugBreakProcess) | EXCEPTION_BREAKPOINT |

- Windows' **loader breakpoint** (the first EXCEPTION_BREAKPOINT, in
  NTDLL once the DLLs a program imports are loaded) is an `int3; ret` in
  W32KERN that thread 1 starts on, its own first instruction pushed to
  return to: it stops after the static DLLs are reported (each is, before
  the thread's first instruction) and before any code of the program;
  no byte of the program changes (a debugger sets its own breakpoint at
  the entry point).
- A **breakpoint** is reported as Windows does on i386: the exception's
  address is the INT 3's, the thread's EIP is after it (DosDebug backs it
  up to the INT 3). The continue status is the exception's verdict:
  DBG_EXCEPTION_NOT_HANDLED passes it on to the program's handlers
  (XCPT_CONTINUE_SEARCH; for a breakpoint or single step its first
  chance report that follows goes on unreported), DBG_CONTINUE resumes
  (XCPT_CONTINUE_EXECUTION).
- **Software exceptions** (RaiseException, and OutputDebugString's
  DBG_PRINTEXCEPTION_C) give the debugger its first chance through
  `Rs2W32DebugRaise(record)` (RS2API 435), which W32NTDLL calls before it
  dispatches: the kernel posts a first chance DBG_N_Exception with the
  Win32 record as its Buffer (Len 0) and returns the verdict.
- **Another process's memory**, debugged or not: Read/WriteProcessMemory
  are `Rs2W32ProcessMemory` (RS2API 436), which reads what the pages let
  be read and writes as a debugger does, whatever their protection, a
  page at a time up to the first that is not there (ERROR_PARTIAL_COPY
  with what was done); VirtualQueryEx is VirtualQuery's answer from
  `Rs2W32QueryMemEx` (RS2API 437, DosQueryMem in that process).
- Registers go through DosDebug, whether the debuggee runs or not:
  Get/SetThreadContext (control, integer, segment, floating point and
  debug registers), Suspend/ResumeThread (DBG_C_Freeze/Resume),
  GetThreadSelectorEntry.
- TerminateProcess on a debuggee is DBG_C_Term; the debugger then gets
  its EXIT_PROCESS_DEBUG_EVENT with TerminateProcess's code.
- **Hardware breakpoints**: Windows' debug registers are per thread and
  stay set, DosDebug's watchpoints (DBG_C_SetWatch) are per process and
  one-shot. SetThreadContext(CONTEXT_DEBUG_REGISTERS) keeps each
  thread's DR0-DR3, DR6 and DR7; a register enabled in any thread's DR7
  is a watchpoint (execute, write or read/write; 1, 2 or 4 bytes; I/O
  breakpoints are not there). One that fires is EXCEPTION_SINGLE_STEP
  with its bit in DR6 (BS for a trace step), and is set again before
  the debuggee goes on; an instruction breakpoint's thread resumes with
  RF so it does not fire again on the instruction it is on (the
  kernel's DBG_C_WriteReg keeps RF).
- **DebugBreakProcess** stops the debuggee (DBG_C_Stop) and reports an
  EXCEPTION_BREAKPOINT on one of its threads at the loader breakpoint's
  INT 3, its registers unchanged (Windows runs a new thread on
  DbgBreakPoint).
- **Pausing a running program** (Delphi's Program Pause): the debugger
  suspends its threads, takes its code's access away with
  VirtualProtectEx(PAGE_NOACCESS), resumes them and posts a message to
  each thread's windows, and the thread that runs into its code stops
  with an access violation. VirtualProtectEx on a debuggee is rs2's
  DosDebug command 64 (RS2_PROTECT): a page without access is the kernel's
  PageState::NoAccess (any touch of the program's is an access violation;
  the debugger still reads and writes it), and PAGE_NOACCESS's opposite
  gives it back. A debuggee's windows are not the debugger's here, nor
  are thread IDs unique (Delphi's EnumThreadWindows found its own), so
  W32KERN posts a WM_NULL to a debuggee thread's window itself when it
  resumes it while its pages are taken away.
- **DebugActiveProcess** attaches to a process that runs: rs2's DosDebug
  command 65 (RS2_ATTACH) makes it a debuggee as DBG_C_Connect does one
  started traced; its threads stop as they enter the kernel, and the
  notifications Windows gives on an attach are queued (the program's and
  each DLL's DBG_N_ModuleLoad, a DBG_N_ThreadCreate per other thread, then
  DBG_N_AsyncStop): CREATE_PROCESS_DEBUG_EVENT (no loader breakpoint: it
  runs on where it is), LOAD_DLL_DEBUG_EVENTs, CREATE_THREAD_DEBUG_EVENTs
  and an EXCEPTION_BREAKPOINT. DebugActiveProcessStop (command 66,
  RS2_DETACH; any event pending is continued) lets it run on without
  its debugger. As on Windows XP a debuggee ends with its debugger.
- **NTDLL and KERNEL32 for debuggers**: rs2's are W32NTDLL and W32KERN,
  LX DLLs, which no Windows debugger can read. Before the loader
  breakpoint (or the attach breakpoint) a session reports them as
  `ntdll.dll` and `kernel32.dll` (LOAD_DLL_DEBUG_EVENT), as Wine shows
  its built-in DLLs: a PE image of each, headers and an export table of
  the rs2 DLL's names at their addresses, built once in a buffer of
  W32KERN's data (at the same address in every process) and written
  into the debuggee there, and to a file (`%TEMP%\RS2DBG\NTDLL.DLL`,
  `KERNEL32.DLL`) whose handle the event carries. Delphi's evaluator
  needs both: it has the debuggee call KERNEL32's VirtualAlloc for the
  page its function calls run on, and its call stub calls NTDLL's
  RtlUnwind; a module reported without a file handle it takes for the
  program's own.
- **Toolhelp32** (CreateToolhelp32Snapshot, Process32/Thread32/Module32
  First/Next, A and W, Toolhelp32ReadProcessMemory) and **PSAPI**
  (PSAPI.DLL is W32KERN: EnumProcesses, EnumProcessModules,
  GetModuleBaseName, GetModuleFileNameEx, GetModuleInformation,
  GetProcessImageFileName, and KERNEL32's K32 names; the rest are
  W32STUB's) list the processes, threads and modules from
  DosQuerySysState (toolhelp.rs). Thread IDs are OS/2's, numbered per
  process; a module's handle is its base.

ADV32 debugs a copy of itself (`ADV32 child`): the events, the loader
breakpoint and DebugBreak's, EIP after the INT 3, OutputDebugString,
ReadProcessMemory and the exit code; and another (`ADV32 hwchild`): a
data and an instruction breakpoint set at the loader breakpoint (each
hit, DR6), its code made PAGE_NOACCESS while it sleeps (an access
violation there, then its access back), DebugBreakProcess and
TerminateProcess's exit code; the KERNEL32 a debugger sees (its exports
read from the debuggee, VirtualAlloc where ours is); and `ADV32 attachchild`, attached to
while it runs: Toolhelp32 and PSAPI find it and its threads, the attach's
events and breakpoint with it stopped, DebugActiveProcessStop and it runs
on; before that, its memory read, written and queried while it runs
undebugged.

### Delphi 7

Delphi 7's command-line compiler runs from the Delphi 7 CD's
uncompressed `Install\program files\Borland\Delphi7` tree (`Bin` and
`Lib` copied to an HPFS disk: the units have long names). `DCC32.EXE
-Q -UE:\D7\LIB` compiles a console program (SysUtils, Classes, a
TStringList, exceptions, TRegistry) and a VCL form program; both run.
The form shows its label and button, and a click runs the button's
OnClick.

The IDE (`delphi32.exe`) runs up to its registration check. Its
installer needs Windows Installer (MSI), so the install is laid out by
hand on an HPFS disk at `E:\D7`:

- `Bin`, `Lib`, `Imports` and `Objrepos` from the CD's
  `Install\program files\Borland\Delphi7`, an empty `Projects\Bpl`,
  and `dent.slip` (the CD's licence slip, without which the IDE says the
  licence it found is not valid);
- the runtime packages of `Install\System32` (rtl70.bpl, vcl70.bpl, ...)
  in `Bin`, next to `delphi32.exe`;
- `delphi32.exe` and the three other packages that are only in the CD's
  CAB files (`DELPHI~1.cab`, `DCLMCN~1.cab`, `DSNAPC~1.cab`: Microsoft
  cabinets, which macOS's `tar` unpacks);
- the installer's HKLM settings (RootDir, Known Packages, the Library
  paths, the palette), from the Registry table of `Borland Delphi 7.msi`:
  `tools/scripts/msi2reg.py` turns it into a REGEDIT4 file
  (`INSTALLDIR=E:\D7\ ROOT_DIR=E:\D7\ SHARED_FILES_DIR=E:\D7\Shared\
  SystemFolder=E:\D7\Bin\`, skipping `^Software\\Microsoft`), which
  `REGIMP.EXE` (userland/win32test, `regedit /s` for rs2) merges before
  the IDE starts.

The IDE loads its packages and starts D7REG.EXE, Borland's registration
wizard, which asks for the product's serial number and authorization
key and writes the licence to `%USERPROFILE%\.borland`: GO.CMD sets
USERPROFILE to a folder on the HPFS disk (rs2 sets none, and the
fallback, C:\WIN32, is on a FAT disk where `.borland` is not a valid
name). Then the IDE comes up: its main window (menu bar, toolbars,
component palette), the Object TreeView, the Object Inspector, the form
designer and the code editor; components can be picked from the palette
and dropped on a form, and dialogs such as Tools > Environment Options
open (its Palette page lists components in a list view). The menus work
with the mouse and the keyboard: a plain pop-up window (WS_POPUP without
a caption or frame) is NOACTIVATE in PM, so a click does not activate it
by itself; W32USER sends WM_MOUSEACTIVATE first and activates it only
for MA_ACTIVATE(ANDEAT). Delphi's action bar popups answer
MA_NOACTIVATE; activated, they would hand the activation back to the
main window, which then came up over them. The design-time packages that use sockets
(dclnet70, dclsoap70, dclindy70...) load (Winsock) and so does the shell
controls' (dclshlctrls70, SHELL32): the IDE starts without an error.
`work/d7/TEST/shtest.dpr` shows ShellCtrls' tree and list views browsing
the drives. The Object Inspector's drop-down editors work: its popup list
is an owner-drawn variable list box (measured as each item goes in) moved
to the desktop with SetParent (it still reports to the window it was made
in, does not take the focus when told it has it, and a click on it
activates nothing, as on Windows).
Run (F9) compiles the project and runs it under the integrated debugger:
the debugger kernel, `BORDBK70.DLL` (from the CD's `Install\Common\
Borland Shared\Debugger`, put in `Bin`), is a COM server that GO.CMD
registers with `REGSVR32.EXE` (the IDE creates it with CreateComObject),
D7.REG sets the JIT debugger (AeDebug) as the installer does, and the
program runs under W32KERN's debug API ("Debugging"): the IDE says
[Running], and when the program ends it is back in design mode. The IDE
reads the program's resources with LoadLibraryEx(LOAD_LIBRARY_AS_DATAFILE).
Breakpoints (set before or while it runs) stop it with the execution
point in the editor, F8 steps, F9 goes on, Program Pause stops it (the
CPU view at the instruction) and Program Reset (Ctrl+F2) ends it. Run >
Attach to Process lists the processes (PSAPI) and attaches to one that
runs (DebugActiveProcess): Pause stops it in its code, F9 goes on, Program
Reset ends it. A data breakpoint (Run > Add Breakpoint > Data
Breakpoint, on a variable) stops the program after each write to it,
in the debug registers ("Hardware breakpoints"), and Program Reset with
one set returns to design mode. For it: SetThreadContext writes a
thread's registers back only when CONTEXT_CONTROL or CONTEXT_INTEGER
are given (Delphi sets the debug registers of a thread that runs, which
got its registers of a moment before back and went astray), and a
debuggee's thread that ended answers Get/SetThreadContext with its
registers as last seen (Delphi clears its data breakpoints from the
last thread's context at EXIT_PROCESS_DEBUG_EVENT, which Windows
reports while that thread is there; BORDBK70 stopped with Internal
Error BKP-323). The debugger's views work: Local Variables, Call Stack,
Threads, Modules (the program, ntdll.dll, kernel32.dll), Event Log, FPU,
CPU, Watches, and Evaluate/Modify, function calls included
(`Square(5)`, `IntToStr(Square(7))`, as watches too) and changing a
variable (test project `work/d7/TEST/dbgviews.dpr`). Help works (the
CD's `Help` folder in `D7\Help`): F1 on a word in the editor shows its
topic in whichever of the help files has it (WinHelp 4's ALink/KLink
across the files the contents file links, docs/WIN16.md "Windows
Help"), and Help > Delphi Help the Help Topics window. On a process state change the IDE shows the execution point's
file with ShowInEditor, an empty name when there is none:
GetFullPathName("") fails with ERROR_INVALID_NAME as on Windows (it gave
the current directory, which the IDE then could not open).
The database components work (test projects in `work/d7/TEST`):

- TClientDataSet (MIDAS.DLL) on the CD's `Data\*.cds`, in a DBGrid with
  a DBNavigator, DBImage and DBMemo (`cdstest.dpr`). MIDAS imports
  OLEAUT32 by ordinal: W32OLE pins Windows' ordinals (`exports.extra`),
  and an OLEAUT32 import by an ordinal it lacks binds to the named stub.
- The BDE (the CD's BDE files in `E:\BDE`, its registry keys in
  BDE.REG): a TTable on the Paradox `biolife.db` (with its pictures) and
  a TQuery's SQL on `customer.db` (`bdetest.dpr`). For it: LockFile/
  LockFileEx (over DosSetFileLocksL). The BDE loads ODBC32 if it is there
  and lists ODBC's drivers as its own; a TQuery on an ODBC data source
  works (with stubs for ODBC32 it corrupted its registers).
- InterBase Express (IBX) on Firebird 1.5.6 (the Win32 zip kit unpacked
  at `E:\FB`, `fbclient.dll` copied to `gds32.dll`, `fbserver -a`
  started by FB.CMD): a TIBDatabase over TCP to `localhost`, a
  TIBQuery's rows of EMPLOYEE.FDB in a DBGrid (`ibxtest.dpr`); Firebird's
  ISQL runs scripts too. Firebird is Visual C++ 6 code: it needed W32CRT's
  SEH and C++ exception support (above), positioned ReadFile/WriteFile
  (an OVERLAPPED's offset; the seek and the transfer are done under one
  lock, as the server's worker, cache-writer and garbage-collector threads
  read and write pages on one handle at once, and lost pages to each
  other as "Table unknown" and "BLOB not found"), and threads created suspended to stay
  suspended until resumed (the kernel let a new thread of a process
  nobody debugs run at once; Firebird registers a thread between
  creating it suspended and resuming it). InterBase 6.5 from the Delphi
  CD runs too (IBSERVER, its tools), but its server needs a server
  licence certificate the CD's `ib_license.dat` does not have.
- dbExpress on the same Firebird (`dbxtest.dpr`): a TSQLConnection
  through the InterBase driver (`dbexpint.dll` on `gds32.dll`), a
  TSQLQuery, and TSQLDataSet, TDataSetProvider and TClientDataSet in a
  grid, with an edit applied back to the database and put back. The
  driver and connection files are the CD's `Borland Shared\DBExpress`
  `.win` files installed as `dbxdrivers.ini` and `dbxconnections.ini`
  in `E:\D7\Shared\DBExpress`. The setup writes their registry key
  under HKEY_LOCAL_MACHINE, and the IDE copies it to HKEY_CURRENT_USER
  (where dbExpress reads it) on its first run, as on Windows. It needed
  SafeArrayCopy to copy an array from its descriptor (element size and
  features) rather than its element type: MIDAS makes its data packets
  with SafeArrayAllocDescriptor, which gives none. (The failure showed
  as "Format '%s' invalid": Delphi 7's message for a SafeArray error
  formats the HRESULT with %s.) The driver's index query for primary
  keys fails on Firebird 1.5 (SQLCODE -508, on Windows too), so a
  provider needs `upWhereAll` or key fields marked pfInKey.

At design time the IDE shows live data too: a form with an active
ClientDataSet (and a DBImage of its pictures) and an active BDE TTable
opens with the rows in its grids; the Fields Editor adds all fields
(and their declarations); Active toggles from the Object Inspector; a
ClientDataSet dropped from the palette takes a FileName typed in the
Object Inspector and opens; Save All writes the form with the data.
The Object TreeView lists the BDE session, alias and tables, and
follows the designer's selection both ways, multi-selections included:
VCL's multi-select tree views mark the extra nodes with TVM_SETITEM's
TVIS_SELECTED (the caret stays put), which the tree view used to
ignore, so after a rubber-band selection a click in the tree no longer
reached the Object Inspector.

dbExpress works at design time too (`E:\DX\dxdb.dpr`): a connected
TSQLConnection feeds a ClientDataSet's grid in the designer, the
Connection Editor lists the connections and its Test Connection
succeeds, and the CommandText Editor lists the server's tables and
fields. On the way: a mouse message from PM's queue goes to the window
with the capture, whatever PM addressed it to. The designer takes the
capture for its form when a component's icon is pressed, and the
release, already queued for the icon, never reached it, so the next
click anywhere (the Object Inspector) selected the form. And a click on
a top-level window that answers HTTRANSPARENT (VCL's hint windows: the
Inspector's hint over a long value) goes to the window beneath it.

The designer's context menu (an ActionBand pop-up) draws its frame in
its own non-client area, which needed WM_NCCALCSIZE and WM_NCPAINT
(Stage 2, "A program's own non-client area").

With no form open (a project that is only a .dpr) the palette shows
the CLX components as well as the VCL ones, as Delphi 7 does: the
Standard page has each button twice (VCL's, then CLX's) and there is a
Common Controls page (CLX's Win32 page). Its tooltips ("Edit
(StdCtrls)") show while the IDE is the active application.

The Object Inspector's values show from their start: Win32's EM_SETSEL
does not scroll the caret into view (EM_SCROLLCARET does), and the
Inspector's in-place editor selects all of a value wider than its box.
Windows 3.1's EM_SETSEL did scroll, unless its wParam said not to, so
the 16-bit message is translated to EM_SETSEL and EM_SCROLLCARET. GUI32
checks it.

Code Insight works: typing `Main.` in the editor lists the form's
fields and methods (filtered as one types, inserted with Enter), and an
open bracket after a routine shows its parameters. Its list is an
owner-drawn list box with LBS_NODATA that is told its item count with
LB_SETCOUNT, which the list box did not know (so the count stayed 0 and
the IDE never showed the list); the editor's key bindings also turn keys
into characters with ToAscii (was a stub). Found with `W32EXC=1` in the
environment, which logs every RaiseException (a Delphi exception with
its class and message) on the serial log, and `apitrace`, whose
DosQueryProcAddr lines now give the address found.

A key pressed alone, Shift, Ctrl, Alt or a lock key, reaches programs
as on Windows (WM_KEYDOWN VK_CONTROL...; PM's WM_CHAR with VK_CTRL...):
the kernel passed PM only their releases, and PM had no virtual keys for
them. The editor's key bindings need it: Ctrl+Space (Code Insight)
did nothing before.

Delphi's tools beside the IDE: the Image Editor (imagedit.exe) makes
bitmaps (16 and 256 colours) and draws with its tools; a new 256-colour
bitmap starts grey (A0A0A4), from the editor's own palette, whose last
entry that is, and its pixels of 0xFF (not checked against Windows).
SQL Explorer (dbexplor.exe) makes a BDE alias (writing IDAPI32.CFG),
lists its tables, shows a table's data and runs SQL. The CD's
IDAPI32.CFG has no aliases (Delphi's installer adds DBDEMOS and the
rest). An alias written by hand needs a PATH entry in its DB INFO, empty
for a server's: without it DbiOpenDatabaseList fails for all aliases
("Could not find object").

MastApp (Demos\Db\MastApp) may stop at its start with "Invalid floating
point operation" in QEMU: its QuickReport reads an 80-bit number that
crosses a page, which QEMU's TCG reads wrongly
(target/i386/tcg/access.c). It depends on where the heap puts the
report.

F1 in the editor works: the IDE asks WinHelp for
`IE(AL("ShowMessage",4),...,"JK(\"E:\D7\Help\d7.hlp\",\"ShowMessage\")")`
and WINHELP shows the ShowMessage topic of the Component Reference
(D7REF.HLP), in the default 512 MB machine. The help manager converts a
Windows help file a topic at a time (docs/WIN16.md "Windows Help"):
WINHELP opens the 18 MB D7REF.HLP reading only its lookup trees and
topic headers and allocates 24 MB in all (apitrace=WINHELP: 34
DosAllocMem calls, the largest 4.2 MB) where converting the whole file
to IPF took three 17 MB copies of it and a 16 MB topic stream besides
the conversion, which did not fit next to the IDE below 1 GB. When
committed memory finds no free page the kernel says so on the serial
log ("out of memory: ...") before the program's access violation.
W32USER logs every WinHelp request.

An ActionBand pop-up (TPopupActionBar, the IDE's context menus) works in
a program of one's own too, given an action bar style unit
(XPStyleActnCtrls or StdStyleActnCtrls) in its uses clause, as the IDE
adds when one drops the component (without one, creating the pop-up
fails, and freeing it then raises "does not allow hiding").

Selecting a control draws its outline on the form with an R2_XORPEN
pen, twice (drawn, then erased). SetROP2 now applies to everything the
pen draws (Rectangle, LineTo, polylines, ellipses...) as PM's line mix
(FM_XOR and the rest), for that call only. Before, only LineTo looked at
it and drew in the inverted colour, so the outline stayed: a grey line
beside the control after it was deselected. GUI32 checks it.

Speed button glyphs (the DBNavigator's among them) come from VCL's
glyph cache, which builds each image's mask by drawing it with
ILD_MASK onto a monochrome bitmap: StretchDIBits and SetDIBitsToDevice
take a colour DIB to the nearer of black and white there, white being
1. PM maps a pel of the target's background colour to 0, so the pels
are made black or white and the source is inverted in the ROP, as
BitBlt does (without it every glyph drew in its disabled look).

What it needed besides COMCTL32: VERSION (it wants COMCTL32 4.71), DLL
entry points for LoadLibrary (packages kept the program's HInstance
without them), built-in controls drawing into the DC WM_PAINT brings in
wParam (VCL's PaintHandler calls BeginPaint itself for a control with
child controls: the Object Inspector's edit box showed no text),
DrawText(DT_CALCRECT) in an empty rectangle (MessageDlg's
buttons), WM_WINDOWPOSCHANGING and WM_WINDOWPOSCHANGED (VCL applies size
constraints there: the main window came out 0 pels high), no exit unwind
through a Win32 thread's SEH chain when it ends (the kernel called
Delphi's handlers with an OS/2 termination exception, and one resumed
the thread after its DosExit), stubs for
OLEPRO32 and IMAGEHLP. The wizard is a CLX (Qt)
program, and needed two things of W32USER: SetWindowRgn (Qt shapes its
transparent labels to their text with window regions: PM's window tree
now has Windows-style regions, `Rs2WinSetWindowRgn`) and a real MaskBlt.

### Windows without a frame

A window made with WS_POPUP and no caption or border is a plain PM window.
Most of today's programs that draw their own title bar (winit, Electron,
Tauri) do it another way: the window keeps the styles of a caption and a
sizing border, and its WM_NCCALCSIZE leaves the whole window to the client
area. Since 2026-12-31 W32USER does as Windows does:

- **WM_NCCALCSIZE** is asked of a window with a PM frame whenever the frame
  places its controls (`nc_format` in wnd.rs, on WM_FORMATFRAME): between
  WM_NCCREATE and WM_CREATE with a RECT, then with NCCALCSIZE_PARAMS on
  SWP_FRAMECHANGED and every change of size. The client goes where the
  program says; the title bar and buttons it covers are hidden, and come
  back when it no longer does.
- **Styles.** SetWindowLong(GWL_STYLE) with SWP_FRAMECHANGED changes the
  border, the title bar and the buttons (`Rs2WinSetFrameFlags`, PMWIN
  9047). A window made without a frame gets one when its style gains a
  caption or a sizing border (`make_framed`).
- **The mouse.** Where WM_NCHITTEST answers HTCAPTION, a border or a
  button, the messages are WM_NCMOUSEMOVE, WM_NCLBUTTONDOWN and so on, in
  screen coordinates. DefWindowProc makes WM_SYSCOMMAND SC_MOVE or SC_SIZE
  of a press there, and maximizes or restores on a double click in the
  title bar. The same happens when the program sends WM_NCLBUTTONDOWN
  itself.
- **Moving and sizing** (`track_frame`) is a loop in the program, as
  Windows' is, also for a press on PM's own title bar or border (the frame
  gets WM_TRACKFRAME). PM follows the pointer (`Rs2WinStartDrag`,
  `Rs2WinDragPoint`, PMWIN 9046 and 9048). Between WM_ENTERSIZEMOVE and
  WM_EXITSIZEMOVE each step is kept in WM_GETMINMAXINFO's limits, shown to
  the program (WM_SIZING, WM_MOVING), which may change it, and made with
  SetWindowPos, so WM_WINDOWPOSCHANGING and CHANGED come too. Without full
  window drag an outline follows and the window goes there at the end;
  SPI_GETDRAGFULLWINDOWS and SPI_SETDRAGFULLWINDOWS are PM's setting.
  Windows 3.x programs hear neither WM_SIZING nor WM_MOVING.
- SC_MOVE and SC_SIZE without the mouse, and the system menu's Move and
  Size, are PM's own loop with the arrow keys: WM_GETMINMAXINFO's limits
  hold and WM_ENTERSIZEMOVE and WM_EXITSIZEMOVE come, WM_SIZING and
  WM_MOVING do not.

Not done: the limits when a program sizes its window itself, Esc to cancel a drag with the mouse, dragging a maximized window, HTMINBUTTON, HTMAXBUTTON and
HTCLOSE in DefWindowProc (programs with buttons of their own handle them),
and WM_NCPAINT for a strip a framed window's program keeps (PM paints it).
DWM's calls still say that there is no composition, so no shadows.

`FRAME32.EXE` and `FRAME64.EXE` (`frame32.c`) check all of it;
`python3 -I tools/scripts/frametest.py FRAME32` runs one in a VM and drives
the mouse.

### Sound

WINMM is W32MM.DLL (`userland/w32mm`). WIN16.DLL's MMSYSTEM and WAVEMIX
use the same code (docs/WIN16.md, "Sound"), so W32MM does not import
W32KERN: a Windows 3.x task has none and could not start it. `kern.rs`
looks W32KERN up when it is there and makes OS/2's calls otherwise.

- **Waves.** Each open waveOut device is a stream of the kernel's mixer,
  so several programs, or several devices in one, sound together. A
  thread feeds it, and gives a buffer back when it has been heard. PCM
  and the compressed formats of `crates/mmfmt` are played. Loops, pause,
  reset, position and volume work; changing the pitch or the playback
  rate is not supported. waveIn reads the kernel's capture stream.
- **MIDI.** midiOut and midiStream play on rs2's synthesizer
  (`crates/midi`). There is no MIDI input.
- **PlaySound** takes a file, memory, a resource or an alias. Aliases
  come from WIN.INI's [sounds] only, not from the registry's
  AppEvents.
- **The mixer** has one device, the loudspeakers: the system's master
  volume (Volume Control's too) and this program's wave and MIDI volumes.
- **RIFF files**: the mmio calls, on files, memory and a program's own I/O
  procedures.
- **MCI** goes to rs2's MDM.DLL: waveaudio, sequencer, cdaudio and
  avivideo, by command or string (`crates/winmci` turns a string into a
  parameter block). An AVI film plays in a window of its own or the
  program's. The codecs are MDM's (docs/MMPM.md): Microsoft Video 1, RLE
  and Ultimotion play, Cinepak and Indeo are refused.
- **Timers**: a thread for each timeSetEvent.
- **WASAPI** (MMDEVAPI.DLL, wasapi.rs; Win32 and Win64): one output and one
  input device, IAudioClient and IAudioClient2 in shared mode with events
  or polling, the clock and the stream's volume. The mix format is 48 kHz
  stereo float. Not there: exclusive mode, loopback, IAudioClient3,
  sessions, IAudioEndpointVolume. `WASAPI32.EXE` and `WASAPI64.EXE` check
  it, `mmcheck.py out.wav mm32 wasapi` what was played.

`SET W32MMTRACE=1` writes the MCI calls to the serial port.

`RS2\MM32.EXE` checks all of it, or one part: WAVE, MMIO, SOUND, MIDI,
MCI, REST; IN records (`--sound-in tone:440`), `AVI file` plays a film.
What was really played is checked from QEMU's recording, without a sound
from the machine it runs on:

    cargo xtask run --release --headless --timeout 60 --sound hda --sound-wav out.wav --init "RS2\MM32.EXE MCI"
    python3 -I tools/scripts/mmcheck.py out.wav mm32 mci

Klotz for NT plays its waves (WIN16.md "Games" has the 16-bit games).
Not tried yet: CD audio through MCI.

### Webcams

W32CAP.DLL (`userland/w32cap`, both widths) is AVICAP32, and the part of
DirectShow a webcam needs: DEVENUM, QCAP, QEDIT and QUARTZ. The pictures
come from `\DEV\CAMERA$` (docs/CAMERA.md), so several programs, Windows'
and OS/2's, can watch one camera; the first one's mode counts.

- **AVICAP32**: capGetDriverDescription gives the cameras,
  capCreateCaptureWindow the window. WM_CAP_* in ANSI and Unicode: connect
  and disconnect, the driver's name, version and capabilities, status, get
  and set the video format (every mode the camera has, as RGB 24 or as it
  is), preview with its rate and scaling, grab a frame, copy it, save it
  as a DIB, the callbacks (error, status, yield, frame, video stream,
  control), capture without a file (WM_CAP_SEQUENCE_NOFILE, also in a
  thread), stop and abort, and the Video Format and Video Source dialogs.
- **Devices**: ICreateDevEnum lists the video input category: a moniker for
  each camera, with FriendlyName and DevicePath in its property bag and a
  display name (`@device:pnp:...`) that MkParseDisplayName takes.
- **The capture filter** has one output pin, with IAMStreamConfig (the
  camera's sizes and rates as Motion JPEG or RGB 24, YUY2, NV12),
  IKsPropertySet (the pin's category), IAMVideoProcAmp and
  IAMCameraControl (what the camera has of them).
- **The graph**: IFilterGraph2 and IGraphBuilder, with Connect and Render
  that put the decoder in between (Motion JPEG, YUY2 and NV12 to RGB),
  IMediaControl, IMediaEventEx with a notify window, IMediaFilter,
  ICaptureGraphBuilder2's RenderStream and FindInterface, the system clock.
  Programs can put filters of their own in it.
- **The sample grabber** with BufferCB, SampleCB, one-shot and
  GetCurrentBuffer, and the null renderer.
- **The video renderer** with IVideoWindow (put_Owner, SetWindowPosition)
  and IBasicVideo (GetCurrentImage). W32USER does not change a window with
  a frame into a child, so the renderer makes its window again then.

Not done: recording to AVI (WM_CAP_SEQUENCE to a file, the file messages,
single frames), sound with the pictures, palettes, overlay and MCI
devices; in DirectShow the VMR and EVR renderers, property pages, the
Smart Tee and the filter mapper, playing files, full screen, late binding
(IDispatch::Invoke) and aggregation. Media Foundation is not there.
Only tried with the emulated camera and our own program, not with a real
camera or other Windows programs.

`SET W32CAP=1` traces the calls to the kernel log. `CAP32.EXE` and
`CAP64.EXE` (`cap32.c`) show both previews side by side, AVICAP32's on the
left; with `-test` they check the above (76 checks) and end with
`CAP32: PASS 76 checks`. They need a camera: `--usb-camera=bulk`.

## Out of scope

- Firebird's server ran an attach that failed (a database file that is
  not there, over TCP or the local protocol) again and again and never
  answered. Its catch block saved its own stack pointer in the frame's
  slot (EBP-0x10, for the try blocks inside it), and __CxxFrameHandler
  went on in the function with it: the epilogue popped EBX, ESI and EDI
  from the catch block's stack, and the caller looped. Visual C++'s
  runtime keeps the slot across the catch block; cxxeh.rs does now.
- The CD's DbxExplorer demo (CLX: Qt's QTINTF70.DLL) lists the drivers
  and IBConnection's tables, views and procedures and opens a table in
  its grid. CLX buttons' glyphs (TSpeedButton, TDBNavigator) showed their
  transparent colour (olive) with the glyph in the button's face colour:
  Qt makes a monochrome mask by drawing a 1-bit image, white first in its
  table, with StretchDIBits into a monochrome bitmap, and W32USER let PM
  take the bits as they are. A 1-bit DIB into a monochrome target now
  goes by its table's colours as SetDIBits already did (GUI32 checks
  StretchDIBits, SetDIBitsToDevice and CreateDIBitmap so).
- **Drivers and the native NT API beyond the few calls above**: kernel
  drivers (.SYS), VxDs, NTDLL's system calls, the Native API's object
  manager.
- **DirectX and OpenGL** at first; DirectDraw on rs2's display surfaces
  is a later possibility.
- **A .NET runtime of rs2's own**: managed programs run on Microsoft's
  (see ".NET 4 and Visual Studio 2010").
- **Programs that need Windows' own files** (Microsoft's DLLs beyond the
  C runtime, Internet Explorer's components).
- **Copy protection and anti-cheat** that inspect the system.
- **Win64 (PE32+)**: a plan of its own, docs/WIN64.md.

## Open questions

- **Where the shared core's text lives**: UTF-16 (Windows' own, cheap
  for the W facade and PM's UCS-2 calls) or UTF-8 (Rust's, cheap for
  WIN16 and the A facade).
- **One DLL or many**: WIN16 is one DLL for every Windows module, mapped
  by ordinal ranges. Win32 imports by name, so one DLL per Windows
  module (W32KERN, W32USER, ...) keeps the export tables Windows'; one
  big DLL with name-mapped tables would keep shared state simpler.
- **Mixing with Open32**: Open32 programs are OS/2 programs calling
  Win32-style functions in PMWINX. Once W32USER exists, PMWINX's
  functions could forward to it (IBM's Open32 programs would run on it
  too), with Open32's differences (its own handle types, `_System`
  calls) in PMWINX.
- **Window classes of other programs**: Win32 has process-local classes
  plus the system's; WIN16 makes them per process. RegisterClass with
  CS_GLOBALCLASS in a DLL is per process on NT too, so nothing changes.
