# Win64

All stages are done ("What stage 0 showed" and so on): 64-bit console and
GUI programs run, 7-Zip's file manager, PuTTY and Sublime Text 4 among them, with OLE, MSI,
OpenGL and the other DLLs, AVX, and debuggers for them. This is for running
64-bit Windows programs (PE32+, x86-64) as rs2 processes, as [WIN32.md](WIN32.md) does
for 32-bit ones and with the same rule: only rs2's own code ships, and
Windows programs are tested locally.

The first goal is programs written for Windows XP x64 to Windows 7:
console tools, then GUI programs of the PuTTY and 7-Zip kind. Current
programs that need Direct3D 11, Direct2D, WinRT or AVX-512
are not part of this plan ("Not in this plan").

## What there is to build on

- 64-bit processes, 64-bit DLLs as a namespace of their own
  (`C:\RS2\DLL64`), memory above 4 GB, kernel calls from long mode
  ([API64.md](API64.md)).
- A 64-bit PMWIN that calls the 32-bit one, and window procedures called
  the other way.
- The Win32 DLLs (`userland/w32*`): 229,000 lines written by hand and
  about 5,800 exports through generated thunks. They are built only for
  i686.
- The kernel's Win32 support: the PE loader, the PEB and TEBs, exceptions
  handed to W32NTDLL (`kernel/src/api/win32.rs`). All of it assumes i386
  layouts and 32-bit addresses.

## The design

### One source, two builds

The `w32*` crates are compiled for x86-64 as well as i686. A Win64
program's KERNEL32 is then a 64-bit W32KERN.DLL in `C:\RS2\DLL64`, from
the same source as the 32-bit one, and a fix to one is a fix to both.

The alternative, 64-bit stubs that call the 32-bit DLLs, is right for PM
and wrong here: Win32 passes callbacks, COM interfaces and structures
with pointers nearly everywhere, and each would need its own conversion.
The 32-bit boundary stays where it is, at PMWIN.

### The 64-bit DLLs are PE files

rs2's other 64-bit DLLs are ELF. These should be PE, built for one of
Rust's x86-64 Windows targets (`no_std`: only `core` and `alloc` are
used, nothing of Windows). Checked on the host with rustc 1.100.1 and
the UEFI target, which has the same object format and calling convention:

| | ELF target | Windows-style target |
|-|------------|----------------------|
| `extern "stdcall"`, which the sources use throughout | error E0570 | taken as the x64 convention, with a warning that it will become an error |
| `.pdata` and `.xdata`, which exceptions need to pass through a frame | none | written by the compiler |
| Calls to the kernel and PMWIN (System V) | `extern "C"` | `extern "sysv64"` |

Stage 0 showed that this works; the ELF fallback is not needed:

- The sources import by names such as `W32KERN.CreateFileA` and
  `DOSCALLS.291`, which `elf2lx` resolves for the 32-bit build. For a PE
  link, `userland-win64/w64rt/build.rs` scans the sources for them and
  writes import libraries (the `ar_archive_writer` crate; no MinGW).
  `raw-dylib` cannot do it: it refuses `extern "sysv64"`.
- `rust-lld` links, with empty archives in place of the MinGW libraries
  the target always names.
- Imports of kernel modules (the gate stubs) bind by ordinal. Those of
  the ELF PMWIN use the same path, but nothing has tried it yet.
- The target has to be added with
  `rustup target add x86_64-pc-windows-gnullvm`. Without it a development
  image goes without the DLLs. The CI workflow does not have it yet:
  distribution builds leave them out until stage 2.

The warning is a debt: `extern "stdcall"` has to become an ABI that is
right for both builds before rustc makes it an error. `extern "system"`
means stdcall only on Windows targets, so it would break the i686 build
as it is now.

### The process, the PEB and the TEB

- A Win64 process is a 64-bit process with a Win32 area. **A TEB takes
  two pages**, not one: the x64 TEB's TLS slots are at 0x1480.
- **GS** points at the TEB. As with FS in [STD64.md](STD64.md), it is an
  LDT selector, which the kernel already saves and restores. A
  descriptor's base has 32 bits, so the area must be below 4 GB. FS stays
  the 32-bit TIB's, which the 32-bit PMWIN needs.
- The fields programs and compilers read directly: StackBase 0x08,
  StackLimit 0x10 (`__chkstk`), Self 0x30, the TLS array 0x58, the PEB
  0x60, the last error 0x68; in the PEB the image base 0x10, Ldr 0x18,
  the process parameters 0x20, the heap 0x30.
- The version reported is Windows 7 SP1 (6.1.7601), not XP as for 32-bit
  programs: current compilers' run-time libraries expect it.
  `__COMPAT_LAYER` works as before.

### Exceptions

x64 has no chain at FS:[0]. The dispatcher finds each frame's handler in
its module's `.pdata`:

- The kernel gives W32NTDLL the 64-bit EXCEPTION_RECORD and CONTEXT
  (1232 bytes, 16-byte aligned), placed past the interrupted code's red
  zone, since rs2's ELF code has one. The calls that take a context
  (`Rs2W32Continue`, `Rs2W32ThreadContext`...) get 64-bit forms.
- W32NTDLL gets RtlLookupFunctionEntry, RtlVirtualUnwind, RtlUnwindEx,
  RtlCaptureContext, RtlRestoreContext and RtlAddFunctionTable (for
  programs that generate code), and vectored handlers.
- W32CRT gets `__C_specific_handler`, the x64 `setjmp` and `longjmp`,
  and Visual C++'s `__CxxFrameHandler3`, later `__CxxFrameHandler4`.
  MinGW's C++ brings its own handler and needs only the Rtl calls: a
  static test program imports RtlUnwindEx, RtlVirtualUnwind,
  RtlLookupFunctionEntry, RtlCaptureContext and `__C_specific_handler`.
- **Frames without tables**: an unwind cannot pass the 32-bit PMWIN. The
  callback from PM into W32USER is a boundary. An exception that nothing
  above it handles is unhandled there, and an unwind to a frame below it
  drops PM's frames as `longjmp` out of a window procedure would. How PM
  copes with that has to be tested.

### Visual C++ 2015 and later

Their programs import VCRUNTIME140 (x64 also VCRUNTIME140_1, with
`__CxxFrameHandler4`), MSVCP140 and API sets such as
`api-ms-win-core-synch-l1-2-0`. The loader's table (`WIN32_MODULES`) has
none of these: only the C runtime's sets are mapped. Stage 1 maps
VCRUNTIME140 to W32CRT and the core sets to W32KERN, for both widths.
MSVCP140 is the program's own copy, as MSVCP100 is.

### Pointer size

This is most of the work: about 5,200 casts to `u32` or `i32`, and
structures that hold addresses as `u32`. The rules:

- Addresses, `WPARAM`, `LPARAM`, `LRESULT`, `SIZE_T` and procedures become
  `usize` or `isize`. On i686 nothing changes.
- Handles are 64 bits wide at the exports and 32 bits inside, as every
  handle rs2 gives out fits. Going out they are sign-extended, so that
  INVALID_HANDLE_VALUE and HKEY_LOCAL_MACHINE are Windows' values.
- A DLL is converted in this order: exports' signatures, structures
  programs see, then its insides.
- Structures in memory shared between processes (`\SHAREMEM\W32\...`:
  named objects, HWNDs, duplicated handles, COM classes) keep fixed-size
  fields, so 32- and 64-bit programs share them.

Three checks find what review misses:

1. **Layouts**: a generated C file with `sizeof` and `offsetof` of every
   shared structure, compiled with MinGW for both targets and compared
   with Rust's.
2. **Clippy's** `cast_possible_truncation` and
   `fn_to_numeric_cast_with_truncation`, DLL by DLL.
3. **A high-memory switch**: a debug setting that puts images, stacks and
   heaps above 4 GB. A truncated pointer then faults at once instead of
   working by luck.

### Memory above 4 GB

PM takes no pointer above 4 GB, and only a few kernel calls do. So at
first everything goes low: images that can move, stacks, heaps, and
VirtualAlloc without an address while there is room. MinGW's and Visual
C++'s x64 programs normally can move (MinGW's default is base
0x140000000 with DYNAMIC_BASE and a `.reloc` section).

A program without relocations stays at its base above 4 GB, and so do
its strings and tables. For those:

- file and other frequent kernel calls take high pointers in the kernel
  (`Ctx::uptr`, `HIGH_OK`), which helps every 64-bit program;
- W32USER copies what it hands to PM and GPI (strings, points, bitmap
  bits) into low memory. It knows the sizes, where PMWIN's generic layer
  does not.

Large reservations go up as well: a VirtualAlloc of 16 MB or more, and
any that finds no room below (RS2API 460 `Rs2W64Reserve` and 461
`Rs2W64QueryMem`; the sizes are 64-bit all the way). SBCL reserves 8 GB
for its heap that way. Only VirtualAlloc and mapped files do this; the C
heap, stacks and images stay below 4 GB.

Below 4 GB there are two kinds of room. DLLs and shared memory have the
same address in every process, below VIRTUALADDRESSLIMIT (1 GB); a program
that fills that takes it from DLLs everywhere. So a Win64 program's blocks
of 256 KB and more, its heaps' pieces and its threads' stacks go between
the limit and 4 GB, and only what is left over goes lower (`alloc_above`,
`alloc_low64` in `kernel/src/vm.rs`). IntelliJ has 700 buffers of 1 MB.

A thread's GS is the selector 1513h of the GDT, whose base is set at every
thread switch, as FS is for 32-bit code. (A selector of the LDT would take
a 64 KB tile below 512 MB for each thread.)

### Mapped files

MapViewOfFile of a file on disk is a view above 4 GB that the kernel fills
as it is touched (`kernel/src/vmfile.rs`), so that a file of a gigabyte
costs only what is read of it. The pages belong to the file: all processes
that map it have the same ones, so what one writes the others see at once,
and locks in such memory work (boost::interprocess, by which IntelliJ and
its browser hand each other pictures). ReadFile and WriteFile see what a
program wrote into a view and the other way round.

A view of shared memory (a mapping of the paging file) is at one address
in all processes, below 4 GB. When a program maps the same memory again,
the second view gets an address of its own above 4 GB (Rs2MapShared):
Chromium keeps its views by address.

RS2API, 64-bit programs only:

| No. | Call |
|-----|------|
| 729 | `Rs2MapFile(ppv, hf, off, cb, fl)`: `off` a multiple of 64 KB; `fl` 1 to write, 2 for a private copy |
| 730 | `Rs2SyncFile(pv, cb)`: writes back what was changed there |
| 731 | `Rs2UnmapFile(pv, cb)`: the view goes |
| 732 | `Rs2FsChanges`: what has changed below a directory, for ReadDirectoryChangesW |
| 738 | `Rs2MapShared(ppv, addr, cb, prot)`: another view of shared memory the process has; Rs2UnmapFile ends it |

Two more are for all programs: 737, `Rs2DupFileHandle(pidFrom, hf, pidTo,
phfNew)`, a file handle for another process, and 739, `ULONG Rs2MemBase(pid,
addr)`, the start of the memory object that `addr` is in (0: none; pid 0:
the caller). VirtualQuery has to tell that, and DosQueryMem only says
whether an address is one: a question about the last page of a DLL of
260 MB took 60,000 calls.

### Programs with large sections

Of a program with sections of more than 4 MB the file system hands the
loader a copy without these (`fs::load_module_file`); the loader reads them
into the program's memory and puts the file's own section table back, by
which GraalVM's native programs find their data in the file. BIG32 and
BIG64 test this.

### 32- and 64-bit programs together

- A process loads DLLs of its own width only. Starting programs, pipes,
  named objects, window messages, DDE and WM_COPYDATA work across.
- COM across widths goes through local servers. A 64-bit program cannot
  load a 32-bit in-process server or control, as on Windows.
- The registry has a view of its own for 64-bit programs, with
  `Wow6432Node` and the KEY_WOW64 flags ("What stage 3 showed").
- IsWow64Process goes on answering no for 32-bit programs, so installers
  take rs2 for 32-bit Windows and install their 32-bit version, which is
  the better tested one. A `__COMPAT_LAYER`-like switch can say otherwise.

## Stages

Each stage ends with its tests passing and the 32-bit tests (W32TEST,
MTEST, MCPP, GUI32...) still passing.

| Stage | What | Done when |
|-------|------|-----------|
| 0 | Spike: PE32+ in the loader, GS and the TEB, a tiny 64-bit PE W32NTDLL and W32KERN | HELLO64W (MinGW) prints, catches a C++ exception and an access violation, and ends with exit code 3. The PE or ELF question is settled |
| 1 | Console programs: W32NTDLL, W32KERN, W32CRT, W32STUB, and W32ADV as far as they need it | x64 builds of W32TEST, MTEST, MTESTM and MCPP pass, also with the high-memory switch; a real console tool runs (7-Zip's `7z.exe`) |
| 2 | GUI programs: W32USER (USER32, GDI32, COMDLG32), W32CCTL, W32SHELL, W32SHLW, W32SOCK | x64 GUI32 passes; 64-bit PuTTY connects, 7-Zip's file manager and an old Notepad++ work |
| 3 | The rest: W32OLE, W32XML, W32MSI, W32CAB, W32GDIP, W32WIC, W32RICH, W32MM, W32ODBC, W32IE; the registry views | An x64 MSI package installs; OLE automation between a 32- and a 64-bit program |
| 4 | OpenGL for Win64, debugging 64-bit programs, AVX | x64 GL32 passes; an x64 debugger stops, reads and changes an x64 program; a program's YMM registers survive everything |

Hand-written lines per stage, as a measure of what has to be gone
through:

| Stage | Lines |
|-------|-------|
| 1 | W32KERN 17,800, W32CRT 10,700, W32ADV 7,300, W32NTDLL 2,200, W32STUB 26,000 (nearly all a table) |
| 2 | W32USER 45,700, W32CCTL 18,500, W32SHELL 4,300, W32SHLW 2,300, W32SOCK 2,300 |
| 3 | W32OLE 31,600 and the other DLLs |

### Stage 0 in steps

1. Add the Rust target; build a trivial DLL as PE that imports a DOSCALLS
   ordinal and exports a function.
2. `crates/os2-exe`: PE32+ headers, 64-bit thunk tables, TLS directory and
   DIR64 relocations, with host tests.
3. `peload.rs`: accept x86-64 images, as 64-bit modules; bind imports to
   PE and ELF DLLs and to the gate.
4. exec: a 64-bit process with the Win32 area, two-page TEBs, GS.
5. W32NTDLL64 as small as it can be: start, TLS, RtlVirtualUnwind and
   RtlUnwindEx. W32KERN64: GetStdHandle, WriteFile, ExitProcess and what
   MinGW's start-up code calls.
6. HELLO64W.

Steps 1 and 5 are where the design can turn out wrong, so nothing of the
large DLLs is touched before step 6 works.

### What stage 0 showed

`C:\RS2\HELLO64W.EXE` (userland/win32test/hello64w.cpp and hello64s.c,
built with x86_64-w64-mingw32-g++ and clang) prints, catches C++ and
structured exceptions, CPU ones included, and ends with code 3.
`HELLO64W crash` is an exception nobody handles.

```
cargo xtask run --headless --timeout 30 --init "RS2\HELLO64W.EXE"
```

- The kernel's part: `loader/peload64.rs`, `api/win64.rs` (RS2API 448 to
  450), and the PEB and TEBs in `task/process.rs`.
- The unwinder is a crate of its own with host tests, `crates/winunwind`.
- The DLLs in `userland-win64/` are small ones for this program only.
  Stage 1 replaced them with the 64-bit builds of `userland/w32*`. A
  function that is not implemented says so in the serial log and fails.
- **The dispatcher needs a machine frame.** An unwind starts in the
  handler and has to cross from the dispatcher into the interrupted code.
  `rs2_w64_dispatch` pushes the exception's RIP, RSP and saved registers
  and describes them with `.seh_pushframe`.
- GCC's `__thread` goes through winpthreads, so even a small program
  needs events and DuplicateHandle.

Not done in stage 0: a second thread in a Win64 process (its TEB is made,
but there is no CreateThread to try it with), vectored handlers, nested
exceptions and collided unwinds, programs without relocations, and
Visual C++ programs.

### What stage 1 showed

`C:\RS2\DLL64` has W32NTDLL, W32KERN, W32CRT, W32ADV and W32STUB, built
from the 32-bit sources, and **parts** of W32USER and W32OLE: the
functions console programs import from USER32 and OLEAUT32 (character
functions, wsprintf, LoadString; BSTRs, simple VARIANTs, CoTaskMem). A
part has a small `lib.rs` of its own in `userland-win64/` that takes in
shared files of `userland/`.

| Check | Result |
|-------|--------|
| W32TST64 (W32TEST) | 198 checks, 0 failures |
| MTEST64, MTESTM64 | 47 checks each, 0 failures |
| MCPP64 (MinGW C++) | 7 checks, 0 failures |
| MSCXX64 (Visual C++'s exceptions, compiled by clang) | 22 checks, 0 failures |
| All of these and HELLO64W with `w64high` | the same |
| 7-Zip 25.01 x64, `7z.exe`, with and without `w64high` | works, below |
| 32-bit W32TEST, MTEST, MTESTM, MCPP, POOL32, ADV32, SHLW32, GUI32 | 0 failures |

7-Zip makes, tests, lists, updates and extracts .7z archives, reads and
writes .zip, .tar, .gz, .bz2 and .xz, splits volumes, encrypts (a wrong
password is refused), hashes, and runs its benchmark; exit codes are
right and extracted files have the originals' SHA-256. Long names need a
disk that has them for OS/2 programs (HPFS, JFS...). On FAT a search
lists long names but opening one fails, for 32-bit programs too.

- **`w64high`** on the kernel's command line (`xtask run --cmdline
  w64high`) puts what a Win64 program and its DLLs allocate above 4 GB:
  heaps, VirtualAlloc, views of files. **Images and stacks stay below**:
  the loader's addresses are 32 bits wide. So programs without
  relocations do not load yet.
- Kernel calls take pointers above 4 GB in every argument now
  ([API64.md](API64.md)), from every 64-bit program.
- REGISTRY.DLL is 32-bit and called in compatibility mode: W32ADV copies
  buffers above 4 GB for it (`reg/registry.rs`).
- A 64-bit system DLL that does not exist yet is W32STUB for the loader,
  and a missing function a stub that logs its name and fails.

Left out:

- W32ADV's services, CRYPT32 and WinTrust.
- `__CxxFrameHandler4` (Visual C++ 2019 and later use it by default) and
  arrays and records in VARIANTs.
- Debugging 64-bit programs (done in stage 4), and duplicating handles into
  another 64-bit process is untested.
- USER32's MessageBox writes to standard error until there is a W32USER.
- No program compiled by Microsoft's own compiler except 7-Zip was tried.

### What stage 2 showed

`C:\RS2\DLL64` has W32USER (USER32, GDI32, COMDLG32, WINSPOOL), W32CCTL,
W32SHELL, W32SHLW and W32SOCK too, whole, from the 32-bit sources. The
64-bit DLLs (6.5 MB) are on the live ISO from this stage on.

| Check | Result |
|-------|--------|
| GUI64 (GUI32: windows, dialogs, GDI, printing) | 364 checks, 0 failures |
| LIB64 (new: Winsock, SHELL32, SHLWAPI, COMCTL32) | 103 checks, 0 failures |
| SHLW64 (SHLW32) | 62 checks, 0 failures |
| MCPP64, now with an exception thrown out of a window procedure | 9 checks, 0 failures |
| 7-Zip 25.01 x64, `7zFM.exe` | browses, makes and extracts archives, properties, options |
| PuTTY 0.85 x64 | connects by SSH with a key: host key dialog, colours, UTF-8, scrolling, maximizing |
| The 32-bit builds of all these, and stage 1's checks | 0 failures |

- **Handles stay 32 bits inside the DLLs** and are sign-extended where a
  program gets them, as Windows does. Addresses, WPARAM, LPARAM, LRESULT,
  window procedures and what a program stores (item data, lParams) are
  `usize`. On i686 nothing changes.
- **Ordinals.** COMCTL32, WS2_32, SHELL32 and SHLWAPI are imported by
  number too. A DLL lists Windows' numbers in `exports.extra` (`NAME @N`);
  w64build puts them in a table in the DLL (`Rs2Ordinals`), and the
  kernel's loader gives those exports their numbers.
- **PM stays 32-bit.** W32USER calls PMWIN and PMGPI in compatibility mode
  on the caller's stack, and PM's window procedures enter 64-bit code by a
  callback gate.
- **The stack limit in the TEB can be behind**: 32-bit code and the kernel
  grow the stack too. The unwinder allows for that; before, an exception
  after PM had used the stack deeply was lost.
- **Offsets written as numbers** (`p + 8` in a structure) are what the
  type checker cannot find. One was left (TVM_INSERTITEM); LIB64 found it.
- `w64high` is for programs without windows: PM takes no pointer above
  4 GB. GUI64 and LIB64 fail with it. Without the switch nothing a Win64
  program allocates is there.

What the two programs needed, all of it missing for 32-bit programs too:

- the PEB's ProcessParameters. Visual C++'s static runtime reads their
  flags when a program ends (on x64 PuTTY ended in a trap);
- WSAEWOULDBLOCK from a non-blocking `connect`, and FD_CONNECT for one
  that is done at once;
- CreateToolbarEx, CBEN_BEGINEDIT and CBEN_ENDEDIT, and a ComboBoxEx as
  high as its field;
- a caret made with a black bitmap does not show;
- ExtTextOut with an advance for each character was one PM call for each;
  characters with the font's own advances go together now (a line of 126:
  2 to 3 ms, before 33 to 38 ms, in QEMU).

Left out:

- **Notepad++ was not tried.** No other GUI program was either.
- OLE: drag and drop (7-Zip's RegisterDragDrop is a stub), and
  CoCreateInstance finds no class (stage 3).
- 7-Zip's editor (F4, F3) starts Notepad, which rs2 does not have; another
  one can be set in its options. Large pages and file streams are stubs.
- PuTTY's serial connections (the COMM functions are stubs), GSSAPI, and
  password logins were not tried.
- Programs without relocations do not load yet.

### What stage 3 showed

`C:\RS2\DLL64` has every Win32 DLL now but OpenGL's: W32OLE, W32XML, W32MSI
(and MSIEX64.EXE), W32CAB, W32GDIP, W32WIC, W32RICH, W32MM, W32ODBC,
W32ODBCP and W32IE joined, whole, from the 32-bit sources (W32CAP, for
webcams, since 2027-01-02).

| Check | Result |
|-------|--------|
| An x64 MSI package (`crates/msi`'s test makes it: files, shortcut, registry) | installs and removes with MSIEX64 and with MSIEXEC; nothing is left |
| COM between a 32- and a 64-bit program (`com_other_width`), both ways | passes: automation, events, structures, type libraries |
| ADV64 (all of ADV32's checks but debugging, the registry's views too) | 0 failures |
| VAR64, CLIP64, HLINK64, SIG64 | 0 failures |
| GDIP64, 500 checks; MM64, 217 checks and the recorded sound | 0 failures |
| ODBC64 (688 checks, with x64 drivers), IE64 | 0 failures |
| 7-Zip's file manager and PuTTY; the live ISO by UEFI and BIOS | start as before |
| The 32-bit builds of all these, and the earlier stages' checks | 0 failures |

- **The registry's views** (`userland/registry/src/view.rs`) are the other
  way round than on Windows: the 32-bit programs' keys stay where they
  always were, in `HKLM\SOFTWARE`, and what 64-bit programs have for
  themselves is in `HKLM\SOFTWARE64`. So existing installations need no
  change, and 32-bit and OS/2 programs see none. A 64-bit program sees
  its keys as `SOFTWARE` and the 32-bit ones as `SOFTWARE\Wow6432Node`,
  or with KEY_WOW64_32KEY; a key opened in one view stays there. Classes,
  Policies, `Microsoft\Windows` and `Windows NT` and some others are
  common to both, but CLSID, Interface and Uninstall are not, as in
  Windows 7. For a 32-bit program the KEY_WOW64 flags mean nothing: it is
  told it runs on 32-bit Windows.
- rs2's own classes (ShellLink, MSXML, the WebBrowser control...) are
  copied to the 64-bit view when the first 64-bit program uses it.
- **Directories.** GetSystemDirectory is `<windir>\SYSTEM64` in a 64-bit
  program and GetSystemWow64Directory `<windir>\SYSTEM32`. PE32+ DLLs are
  looked for in SYSTEM64, the Windows directory and PATH too. A program
  that has `System32` written into it gets the 32-bit directory.
- **MSIEXEC** gives x64 packages to MSIEX64, and MSIEX64 gives 32-bit
  ones to MSIEXEC, so either can be started with any package.
- **COM** looks up classes and interfaces in the other view too, except
  an in-process server's DLL, which must have the program's own width.

Bugs found on the way, in 32-bit programs too:

- FlushFileBuffers on a pipe, and OS/2's DosResetBuffer, did not wait
  until the other end had read; a server that answers and disconnects
  could lose its answer.
- An icon made from a DIB section missed what was drawn last.
- Removing an MSI package left empty registry keys.

And in 64-bit ones, VarBstrFromI8 wrote half of its result's address.

Left out or not tried:

- **No real x64 installer** was tried, only the test's package and 7-Zip's
  and PuTTY's programs. 32-bit custom actions and self-registering 32-bit
  DLLs in an x64 package fail: MSIEX64 cannot load them.
- **Above 4 GB** (`w64high`): the registry (REGISTRY.DLL is 32-bit and
  gets the lower half of an address) and what uses it (class lookups,
  ODBC's data sources), windows, and MCI strings. Nothing is allocated
  there without the switch.
- `HKCU\Software\Classes` is common to both views.
- W32STUB's stubs return 0 for arguments they do not look at; those that
  give something back take 32-bit parameters.
- Not tested in 64-bit programs: SAX, GDI+ on windows and printers and
  its metafiles and effects, floating-point parameters and windows
  through MSHTML's IDispatch.

### What stage 4 showed

| Check | Result |
|-------|--------|
| GL64 (GL32 for x64: GL, GLSL, GLU, WGL and its extensions, fonts, color index mode), 161 checks | 0 failures |
| AVX64 and AVX32, 11 checks each; 2 each with `noavx` | 0 failures |
| DBG64 (12 checks), DBG32 (10), ADV64's debugger groups (`debugging`, `hw_breakpoints`, `attaching`) | 0 failures |
| GL32, PGLTEST, GLDEMO64, and the 32-bit and 64-bit checks of the earlier stages | 0 failures |
| 7-Zip, PuTTY; the live ISO by UEFI and BIOS | as before |

- **AVX.** The kernel saves threads' state with XSAVE where the processor
  has it, x87, SSE and AVX (XCR0 = 7), for every kind of program; `noavx`
  on its command line goes back to FXSAVE and hides AVX. CONTEXTs of
  exceptions and of GetThreadContext have the upper halves of the YMM
  registers as Windows' do (CONTEXT_XSTATE: a CONTEXT_EX behind the
  CONTEXT). InitializeContext, CopyContext, LocateXStateFeature,
  Get- and SetXStateFeaturesMask and GetEnabledXStateFeatures are there.
- **Debugging.** W32KERN's debug API is one source for both widths, on
  DosDebug. The kernel has commands of its own for what DosDebug's
  32-bit registers and addresses cannot say: a thread's x64 CONTEXT read
  and written, watchpoints of 8 bytes anywhere, a process's width. An
  exception goes to the debugger with its EXCEPTION_RECORD at the first
  chance and at the last.
- **OpenGL.** The 64-bit W32GL.DLL (OPENGL32, GLU32) is a list of jumps
  into OGL64.DLL, which has every entry a second time in Windows' x64
  convention. See "OPENGL32" in [GPU.md](GPU.md).

Bugs found on the way:

- TerminateProcess left the stack off by its arguments when a program
  ended another one.
- Mesa (26.3.1, its own code): fixed-function drawing from the program's
  memory while the generic vertex attribute 0 of a shader is still enabled
  ends in an access violation (`_mesa_get_derived_vao_masks` takes the
  arrays for buffer objects). In 32-bit programs too. Fixed in
  `userland64/mesa/rs2.patch`; GL32 and GL64 test it.

Left out or not tried:

- **A debugger of the other width**: a 64-bit one for 32-bit programs, or
  the reverse, gets ERROR_NOT_SUPPORTED.
- No UNLOAD_DLL_DEBUG_EVENT for FreeLibrary: rs2 keeps the DLL.
- VirtualQueryEx and VirtualProtectEx above 4 GB.
- 32-bit OS/2 programs' exception contexts have the x87 registers only, as
  OS/2's do; a 32-bit debugger does not get another program's XMM and YMM
  registers.
- No real x64 debugger, game or other OpenGL program was tried, only the
  checks here.

### SBCL for Windows

Tried 2026-12-29: the official 2.6.11 x64 build (`sbcl.exe`, unpacked
from its MSI, no rs2 port) under QEMU. What it needed, for all programs:

- reservations above 4 GB (see "Memory above 4 GB");
- PAGE_NOACCESS that faults: the page keeps its contents with user access
  off (RS2API 462 `Rs2W32NoAccess`). SBCL stops its threads for the
  garbage collector with such a page;
- WaitOnAddress, WakeByAddressSingle and WakeByAddressAll (Windows 8),
  which its locks are made of, and condition variables;
- an overlapped call that fails in the call itself leaves its event reset
  (`run-program` waits for the child's output and its end together).

What works: the compiler, `compile-file` and `load`, bignums and floats,
garbage collection, threads with mutexes, semaphores, `terminate-thread`
and `with-timeout`, stack overflow and null pointers as Lisp errors,
`run-program` with its output, the REPL and its debugger, `require` of
ASDF, sb-posix, sb-bsd-sockets, sb-cltl2, sb-introspect and sb-md5.

- After a stack overflow SBCL sets its guard page again, over pages the
  stack has used. The guard then moves down only with the stack pointer:
  its garbage collector reads and clears the unused stack far below, which
  must not look like another overflow (`guard_default`, task/mod.rs).
- `(/ 1d0 0d0)` gives infinity in place of DIVISION-BY-ZERO: SBCL has the
  exception unmasked and MXCSR shows its flag, but none is raised. That
  looks like QEMU's emulation (TCG); not checked on a real processor.
- `--script` ends the program at a null pointer: SBCL's own choice.
- ASDF reads LOCALAPPDATA, APPDATA and ALLUSERSPROFILE. W32KERN gives
  every program them now, when nothing else has set them: SHGetFolderPath's
  folders.
- The developer disk had it, as 2.7.0, until SBCL was ported to rs2
  ([LISP.md](LISP.md)).
- Not tried: its MSI with rs2's MSIEXEC, a socket connection, GUI
  programs, Quicklisp.
- A Win64 program cannot call PM or other OS/2 DLLs.

## Sublime Text 4

Build 4215 (x64, `sublime_text_build_4215_x64.zip` from
download.sublimetext.com, unpacked onto an HPFS disk) runs. It is a program
of today: Visual C++ 2022, its own drawing, a crash reporter (Crashpad)
and two plug-in hosts, processes with Python 3.8 and 3.14 that talk to it
over named pipes. Tested in QEMU: opening, editing and saving a C file,
find, the command palette, a folder, the menus and file dialogs, closing
with changes, the Python console (`print(6*7)`), File - Exit. The two
Pythons were also run alone: files, subprocesses, threads, sockets, SSL
contexts, sqlite3, ctypes, mmap, the compression modules.

What it needed that rs2 lacked:

- The Vista and later KERNEL32: condition variables, InitOnce,
  GetFileInformationByHandleEx, GetFinalPathNameByHandle, thread attribute
  lists and more (`w32kern/src/vista.rs`); NtQueryDirectoryFile;
  PathCchCombineEx; inet_pton; DWMAPI (there is no composition).
- Overlapped named pipes (`w32kern/src/overlapped.rs`): a connect or read
  is pending, ends at an event or a completion port, and can be cancelled.
- Handles a child inherits by value: events, mutexes, semaphores,
  processes and mappings, not only files.
- TaskDialog and TaskDialogIndirect (`w32cctl/src/taskdlg.rs`).
- Delete-on-close, which rs2 had ignored: temporary files stayed.
- A heap that does not search its blocks: HeapFree and the DLLs' own
  allocator took time by the number of blocks, which made starting slow.
- The PEB's LoaderLock, and CreateFile for attributes only, which works
  whoever has the file open.

Found on the way, not Sublime's: a dialog as a program's first window call
failed (the dialog class was not there yet), and the PM server sent
programs WM_DRAWITEM with an address in its own stack (GUI32 crashed on it
now and then).

KERN64 and KERN32 (`userland/win32test/kern32.c`) test these, among 103
and 96 checks.

ReadDirectoryChangesW (`w32kern/src/dirwatch.rs`) came after: the kernel
keeps a log of the last 4096 changes to files from the first look at it on
(`kernel/src/api/fslog.rs`, Rs2FsChanges, RS2API 732), and a thread of the
watching process gives each to the directory handles it is for. An answer
comes by event, completion port or completion routine, or to a call that
waits. Sublime Text loads a file again that another program wrote, and
its side bar shows new and renamed files.

Open:

- ReadDirectoryChangesW does not see changes that a server or QEMU's host
  makes to its files, nor writes through a mapped file; with only one of
  FILE_NOTIFY_CHANGE_FILE_NAME and DIR_NAME asked for it tells of both.
- No `platform.machine()` in its Python. (`asyncio` was not tried again
  since Winsock has AcceptEx and ConnectEx.)
- UXTHEME's themes, the locale functions by name (GetLocaleInfoEx...) and
  WININET are missing or stubs; Sublime does without them.

## Git

Git for Windows 2.56.1.2, by its installer (`Git-2.56.1.2-64-bit.exe`) and
as MinGit. Checked in QEMU on 2027-01-01: the installer from its licence
page to the end, `git` from rs2's CMD (init, add, commit, log, a local
bare repository pushed to and cloned from), Git's own shell with its tools
and hooks, HTTPS, and Git Bash's window (colours,
the branch in the prompt, a commit).

**HTTPS** works with either of the installer's "HTTPS transport backends",
Windows' own (Secure Channel, the default and MinGit's) and OpenSSL. Git
has Secure Channel ask whether a certificate was withdrawn; where that
cannot be found out Git refuses the server, as on Windows
(`http.schannelCheckRevoke`). Checked with a server on the host (clone and
push; a server of an unknown authority, an old certificate and a withdrawn
one are refused) and by listing a repository's branches at GitHub, GitLab
and Bitbucket. More about it: "TLS" in [WIN32.md](WIN32.md).

Git's shell, `bash`, and its tools are MSYS2's, that is Cygwin's runtime,
which talks to NTDLL more than to KERNEL32. What it needed, for any
program built with it:

- NTDLL's objects with names (directories, symbolic links), files by the
  Nt functions, tokens and security descriptors.
- **The current directory**: the runtime puts its own record of it in
  NTDLL, behind KERNEL32's back, and finds the place by reading the code
  of RtlGetCurrentDirectory_U (`userland/w32ntdll/src/curdir.rs`).
- **The stack.** The runtime moves a program's first thread to a stack at
  0x7_0000_0000. rs2's 64-bit Win32 DLLs call 32-bit OS/2 DLLs on the
  stack of their caller, which then has to be below 4 GB. So each function
  they export has a stub that looks at the stack pointer and, if that is
  higher, runs the function on a low stack of the thread's own
  (`userland-win64/w64build/src/compat.rs`, `rs2_w64_low`; the stubs are
  written by `cargo xtask build`). The StackBase of the TEB stays: the
  runtime finds its thread's data by it.
- **Named pipes that two processes have an end of** (fork): each has an
  event semaphore of its own for its overlapped transfers
  (`kernel/src/npipe.rs`, `set_sem`).
- AUTHZ.DLL: everything is allowed to the one user there is.

Known gaps:

- In an emulated processor the first prompt of Git Bash's window has an
  `R` in front of what one types. It is the end of the window's answer to
  a question of the runtime, which waits for it for 0.1 seconds only. It
  has not been tried on a real processor.
- Git Credential Manager (.NET) was not tried.

## IntelliJ IDEA

IntelliJ IDEA 2026.3.2 (`idea-2026.3.2.win.zip`, unpacked, no installer)
with the Java 25 it comes with. It needs 6 GB of memory.

Checked in QEMU: the start, opening a folder, the editor with syntax
colours and code analysis, saving, a JDK added from disk, building a Java
project and running it with its output in the Run window, debugging it (a
breakpoint, the stack and variables, a step, resuming), the terminal (a
prompt, `dir` with a long listing, a Java program, Ctrl+C, another window
size, `exit`), leaving the IDE with Alt+F4, and the built-in browser: the
preview beside a Markdown file with its links, and an HTML page with a
script and SVG (View, Open in Browser, IDE Browser).

Git, Maven and Gradle, on 2027-01-01, with Git for Windows (the section
above) on the PATH and no network:

- **Git**: the IDE finds it, marks changed lines and files, commits,
  pushes to a repository on the same disk, shows the log and makes a
  branch.
- **Maven**: the one in the IDE; a `pom.xml` is imported with its
  dependencies, and `test` from the Maven window compiles and runs JUnit.
  On the command line `mvn.cmd` needs JAVA_HOME and nothing else.
- **Gradle** 9.9.4: a project with a wrapper is synchronised through
  Gradle's daemon, and `build` from the Gradle window compiles, tests and
  packs. On the command line `gradle.bat` does the same.
A project needs a JDK (File, Project Structure), as on Windows; the Java 25
that comes with the IDE, its folder `jbr`, will do.

**The terminal** needs one setting: Settings, Tools, Terminal, Shell path:
`cmd.exe`. IntelliJ's own choice on Windows is always `powershell.exe`,
which rs2 does not have, and the tab then stays empty. (The drop-down
beside the tabs offers only shells it finds on the PATH inside
`%SystemRoot%`, so not rs2's CMD.)

**The built-in browser** is Chromium 150 (JCEF) in processes of its own
(`cef_server.exe`), which hand the IDE their pictures through shared
memory. The IDE gives it a time to start, too short for an emulated
processor: there add
`-Dide.browser.jcef.out-of-process.startup_test.timeout_sec=900` with Help,
Edit Custom VM Options. In QEMU without hardware virtualization a preview
comes some 17 minutes after the IDE's start. With it open, 1.9 of 6 GB of
memory were free.

It finds rs2's sound devices (WASAPI). Checked with the same Chromium
outside the IDE: a page's 440 Hz tone is in QEMU's recording, with gaps,
because the emulated processor is late with it. In the IDE itself no sound
was heard in QEMU: Chromium waits 10 seconds for the sound device and then
plays to none, and there it always took longer.

**Leaving with a terminal open**: the IDE first asks how many programs the
terminal's console has (AttachConsole and GetConsoleProcessList, in a small
Java program of its own). It waits 5 seconds for the answer, a fixed time,
and if it is late the IDE stays open. In QEMU without hardware
virtualization it is late: close the terminal's tab first. With the time
made longer in a test copy, the IDE ended as it should.

What it needed of rs2, for other programs of this size:

- memory: the sections "Memory above 4 GB", "Mapped files" and "Programs
  with large sections" above, and pages without access (PAGE_NOACCESS)
  that Java's threads are stopped at;
- `__CxxFrameHandler4`, and the UCRT's layout of `stdout`;
- WaitOnAddress, thread pool work, job objects, ReadDirectoryChangesW,
  AF_UNIX sockets, the AFD driver's polls (Java's selectors, wepoll),
  overlapped sockets with AcceptEx ("Winsock" in [WIN32.md](WIN32.md));
- Vista's file dialogs (IFileOpenDialog), QISearch;
- a DLL's thread-local data in threads that were there before it;
- pseudo consoles ("The console" in [WIN32.md](WIN32.md)) for the terminal,
  and for its emulator (libghostty-vt, written in Zig) NTDLL's own memory
  and file calls and C99's float functions;
- for Chromium, a DLL of 260 MB in ten processes without ten copies (a
  DLL's own data, in [ARCHITECTURE.md](ARCHITECTURE.md)), shared memory
  that stays until a process is gone, DirectWrite, and connect as Windows
  does it.

Running it in QEMU without hardware virtualization: use
`-accel tcg,thread=single`. With one host thread for each processor QEMU
now and then runs code that Java has just changed in its old form, and Java
ends with "A fatal error has been detected". That is QEMU's, not rs2's:
the same crash comes at random places at the start of compiled methods and
never with one thread. The price is that all processors share one of the
host's, and starting the IDE takes minutes.

Known gaps:

- The browser draws without the graphics card: Chromium's ANGLE wants
  Direct3D 11, and its GPU process ends and leaves the work to the
  processor. It asks KERNEL32.DLL's version resource which Windows it is
  on, and rs2 answers a Chromium with Windows 10's; it refuses 7.
- The background program for JetBrains accounts (jetbrainsd) runs and
  answers its launcher. The IDE's first question to it failed with a socket
  error; no later one is in the log, so whether the two talk is not known.
- The IDE's list of running processes (Run, Attach to Process) is empty:
  `WinProcessListHelper.exe` wants WMI, and the IDE's other ways are
  `wmic` and `tasklist`, which rs2 does not have.
- Nothing that needs a JetBrains account or a subscription was tried.

## ArtCraft

[ArtCraft](https://getartcraft.com/)'s programs are written in Rust with
egui, winit and wgpu. Tried on 2026-12-31: the launcher 0.21.3 (the x64
portable zip) and all 18 official apps, from their x64 zips or packages.
All of them start and draw. The launcher downloads, checks, installs,
opens and changes the version of apps. How much of each app was tried is
below.

wgpu wants Direct3D 12 or OpenGL. The programs try one after the other
and end with "software OpenGL": W32GL, which is Mesa's llvmpipe. A
window's first picture takes about 20 seconds in QEMU.

Checked:

- GridCraft: typing, a formula, bold, copy and paste, undo and redo, the
  File pages, Save As and Open (COMDLG32's dialogs), a workbook on the
  command line, the question before closing, saving then.
- The launcher: the list of apps and of fonts (over HTTPS, with the
  server's certificate checked), the search, the settings, its own close
  button.
- The launcher's Install, Open, "Choose version" (0.4.0 back to 0.3.0 with
  its helper program, which runs "as administrator", and forward again)
  and Uninstall, on a system installed on JFS. Installing a font was not
  tried, nor the community's apps.
- The other apps only as far as their first window: AniCraft, CADCraft,
  Craft Anything, DeckCraft, DesignCraft, EffectCraft, FigCraft,
  FilmCraft, LightCraft, MaterialCraft, PDFCraft, PhotoCraft, SoundCraft,
  StencilCraft, TextureCraft, VectorCraft, WordCraft. FilmCraft's music
  is heard. PhotoCraft and FilmCraft put pictures together on the
  processor: their own choice with software OpenGL.

An installation takes one to three minutes in QEMU on a Mac: the launcher
draws its moving bar with llvmpipe on the same four emulated processors.
`MSIEX64 /i` alone is much faster: five VMs side by side installed and
removed all 18 packages in under three minutes, and nothing was left
(`C:\Program Files`, the Start menu).

What they needed, all of it for any program built with these crates:

- Stub DLLs for DXGI, D3D11, D2D1, UIAUTOMATIONCORE and the Windows
  Runtime: the import table names them, and the programs go on
  when the calls fail.
- **DWRITE** (W32DWRT.DLL; WIN32.md, "DirectWrite"): the fonts there are,
  with their names, files and tables.
- **RedrawWindow(RDW_INTERNALPAINT)**: a WM_PAINT with nothing invalid,
  once the queue is empty. winit's loop is made of them. BeginPaint sends
  no WM_ERASEBKGND then, or its hidden window would paint for ever.
- **WM_CHAR** comes next after TranslateMessage, before all input that
  waits. winit looks for it right after WM_KEYDOWN.
- **Waitable timers** share one thread. Rust's `sleep` sets one each time;
  with a thread for each the launcher reached the limit of 1020.
- **Sockets**: SO_RCVTIMEO and SO_SNDTIMEO in milliseconds, WSAETIMEDOUT
  when the time is over.
- **CRYPT32** for web servers: WIN32.md, "Web servers' certificates".
- ImpersonateAnonymousToken (the clipboard crate, arboard, calls it).
- **OpenGL chosen for them**: a Win64 program gets `WGPU_BACKEND=gl` unless
  CONFIG.SYS or the command line sets it. Without it some of the apps gave
  up at Direct3D.
- **Programs of 100 to 400 MB** are loaded above 512 MB; below, they left
  no room for PM's shared memory.
- **WASAPI** (cpal): WIN32.md, "Sound".
- **Signatures**: the launcher installs nothing whose Authenticode
  signature WinVerifyTrust does not accept, with time stamp and
  revocation: WIN32.md, "Signatures".
- **Windows Installer's keys**: before it changes a version the launcher
  looks in `HKLM\SOFTWARE\Classes\Installer` for who the app is installed
  for. W32MSI writes `Products` and `UpgradeCodes` there.
- PathCchStripPrefix, GetTimeZoneInformationForYear, GetUserProfileDirectory
  and USERPROFILE, about fifty of C99's mathematical functions.

RUST32 and RUST64 (`userland/win32test/rust32.c`) check these.

Open:

- Keys typed fast right after Enter, or as a cell's first ones, can get
  lost in GridCraft. They reach the program in order (RUST64 checks it);
  they then belong to one slow picture, and it seems to take only the first.
- The title bars have no minimize and maximize buttons: winit sets these
  styles after the window is made.
- On a FAT drive C: the programs cannot make their folders with long names
  under \WIN32 ("Flatpak apps won't see version choices" in the
  launcher's log), and installing fails. Use JFS.
- A second start of CADCraft does not find the first (it listens on an
  AF_UNIX socket, which rs2 has not).
- The launcher's desktop notifications fail (Windows Runtime).
- Input methods and screen readers (UI Automation) are stubs.

## Risks

- **Unwinding** is unforgiving: one wrong unwind code shows as a crash
  far away. RtlVirtualUnwind can be tested on the host against frames
  MinGW and clang compile.
- **Breaking the 32-bit side** while changing types in code that Office,
  Delphi and Visual Studio run on. Hence one DLL at a time, i686 tests
  after each, and `usize` rather than new types where that is enough.
- **Missing newer functions**: x64 programs are younger on average and
  import more of the Vista and Windows 7 API. W32STUB's stubs show which.
- **Size**: a second set of DLLs on the live ISO. It could be an optional
  package.

## Not in this plan

- Direct3D, Direct2D, DXGI, UI Automation, WinRT: their DLLs are stubs, so
  that programs which can do without them start. DirectWrite is there in
  part ([WIN32.md](WIN32.md#directwrite)).
- 64-bit .NET, and 64-bit Office or Visual Studio.
- AVX-512: the kernel leaves it off, and programs are told it is not there.
- Drivers and the native NT API, as for Win32.

## To decide

| Question | Proposed |
|----------|----------|
| Windows version reported | Windows 7 SP1 |
| 32-bit programs told they are on 64-bit Windows | no, with a switch |
| Where the DLLs ship | on the live ISO, since stage 2 |
| Real programs to aim at | 7-Zip, PuTTY, Sublime Text (done); Notepad++; others as wanted |
