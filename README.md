# rs2

[![Build ISO](https://github.com/dparnell/rs-2/actions/workflows/build-iso.yml/badge.svg?branch=main)](https://github.com/dparnell/rs-2/actions/workflows/build-iso.yml?query=branch%3Amain)

A re-implementation of IBM OS/2 Warp 4.52 in Rust that runs existing OS/2
programs unmodified, natively, on 64-bit PCs.

- 64-bit kernel; OS/2 programs (16-bit NE, 16/32-bit LX) run in
  compatibility mode with the original OS/2 address space layout (tiled
  LDT, private/shared arenas), so 16:16 and flat code mix as on OS/2.
- The OS/2 kernel API (DOSCALLS: files, memory, processes, threads,
  semaphores, exceptions, timers, queues, shared memory, pipes, modules,
  resources, signals) plus VIO, KBD, MSG and NLS.
- UEFI or BIOS boot from CD, USB stick or hard disk; IDE, AHCI, NVMe, USB keyboard/mouse (xHCI),
  partitions (MBR/GPT), FAT, exFAT, HPFS, JFS, ISO 9660, UDF (read-only), NTFS and
  read-only Linux ext2/3/4, and host folders under QEMU (virtio-9p, virtio-fs).
- Runs as a guest in VMware (and QEMU's VMware device models): VMware
  absolute pointer (no mouse capture), PVSCSI and LSI Logic (MPT Fusion)
  SCSI disks and CD-ROMs, SVGA II resolutions (`video=WxH`); see
  [Virtual machines](#virtual-machines).
- virtio devices for KVM/QEMU, Proxmox, UTM and cloud VMs: block and SCSI
  disks (and booting from them), SCSI CD-ROMs, keyboards, mice and tablets
  (absolute pointer), entropy (`\DEV\RANDOM$`), console
  (`\DEV\VIOCON$`) and display (virtio-gpu, any `video=WxH`).
- Networking: a TCP/IP stack of its own (ARP, IPv4, ICMP, UDP, TCP, DHCP,
  DNS) on Intel e1000/e1000e and virtio-net adapters, a kernel socket API
  and OS/2's socket DLLs (TCPIP32, SO32DLL, TCP32DLL and the 16-bit
  TCPIPDLL) on it, so IBM's FTP, TELNET, TFTP and REXX RXSOCK run
  unmodified; `PING`, `IFCONFIG`, `NETSTAT`,
  `HOST`; see [docs/NETWORK.md](docs/NETWORK.md).
- A desktop: rs2's own desktop shell on Presentation Manager (folders,
  drives and file windows, program objects kept in OS2.INI, pop-up
  menus, a settings notebook, shutdown with power off); see
  [Using the desktop](#using-the-desktop).
- Presentation Manager on rs2's own PM DLLs, with text-mode programs
  such as CMD.EXE in PM windows ("OS/2 Window": `START /WIN CMD`,
  Alt+Home to full screen, Mark/Copy/Paste), containers, notebooks,
  icons and pointers, minimizing to desktop icons and profiles in real
  OS/2 INI files; see [docs/PM.md](docs/PM.md).
- Its own user space written in Rust and packed into genuine LX files:
  command interpreter, base utilities, installer.
- 64-bit native programs, Presentation Manager ones included, in C, C++
  and Rust; see [docs/API64.md](docs/API64.md).
- Windows programs without Windows: 16-bit Windows 3.x programs (NE) and
  32-bit and 64-bit Windows programs (PE, PE32+) run natively as OS/2
  processes on rs2's own Windows DLLs, written in Rust: Delphi 1.0 and 7,
  Office 2000 and Visual Studio 2010 among them, and in 64 bits so far
  7-Zip, PuTTY, Sublime Text 4, Git, IntelliJ IDEA and ArtCraft's apps ([docs/WIN64.md](docs/WIN64.md)). See
  [Tested programs](#tested-programs) and
  [Windows programs](#windows-programs).
- Self-hosting: clang, lld, rustc and cargo run on rs2, and rs2 builds
  its own live ISO there, which boots; see
  [Building rs2 on rs2](#building-rs2-on-rs2).

![The rs2 live system: the Workplace Shell desktop with the Programs folder and an OS/2 window running ver and dir](docs/images/rs2-live.png)

*The live ISO booted in QEMU: the Workplace Shell, the WarpCenter (top) and the LaunchPad (bottom), all rs2's own.*

![The OS/2 Toolkit's PM hello sample running on rs2's own PMWIN.DLL](docs/images/rs2-pm-hello.png)

*An unmodified Presentation Manager sample on rs2's own PMWIN/PMGPI.*

![IBM CMD.EXE in an OS/2 window next to the OS/2 System Editor, both on rs2](docs/images/rs2-pm-cmd.png)

*Booted straight into PM: IBM's CMD.EXE in an OS/2 window and the System Editor (E.EXE), both unmodified.*

See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) for the design,
[docs/COMPLETED.md](docs/COMPLETED.md) for what is done, [docs/ROADMAP.md](docs/ROADMAP.md) for what is next, and
[Tested programs](#tested-programs) for the OS/2 and Windows programs
tried so far.

## Tested programs

These are programs that were installed or copied onto rs2 unmodified and
used there. The lists are a summary; the linked documents say what was
tried in each, what is missing and how it was installed. Nothing here
comes with rs2: the programs are from the testers' own media or their
authors' downloads. Most of the testing is done in QEMU.

**works** = what was tested behaves as it should; **partly** = it runs
and is of use, but something tested is missing or wrong.

### OS/2 programs

![IBM Works' word processor on the rs2 desktop](docs/images/rs2-ibmworks-wp.png)

*IBM Works 3.0, from the Warp 4 BonusPak.*

| Program | State | What was tested |
|---------|-------|-----------------|
| IBM Works 3.0 (Warp 4 BonusPak) | works | Word processor, spreadsheet, appointments, file dialogs, its Workplace Shell objects |
| UltiMail Lite (Warp 4) | works | Fetching letters over POP3, reading them, the In-basket and Mail Cabinet |
| HyperACCESS Lite (Warp 4 BonusPak) | starts | The main window and the Phonebook |
| Firefox 45.9 ESR (bitwiseworks) | works | HTTP and HTTPS pages, CSS, JavaScript; slow to start in an emulator |
| Borland C++ 2.0 for OS/2 | works | The installer, the IDE and its debugger, Turbo Debugger, Resource Workshop, all 123 example makefiles |
| Open Watcom C/C++ and FORTRAN 77 1.9 | works | The installer, compilers, IDE, debuggers, profiler, help books; DOS, Windows 3.x and Win32 targets |
| Open Watcom 2.0 | partly | As 1.9; the debuggers and the profiler have gaps, some from bugs of its own ([list](docs/OPENWATCOM-BUGS.md)) |
| IBM VisualAge Smalltalk Enterprise 6.0 | works | Both installers and the development environment, on a 256-colour display |
| OS/2's own applets | works | Solitaire, Chess, Mahjongg, Icon Editor, Pulse, EPM, PMREXX, Clipboard Viewer, Registry Editor and more |
| IBM's CMD.EXE, the System Editor, VIEW | works | Batch files, editing, the OS/2 books |
| IBM's TCP/IP programs: FTP, TELNET, TFTP, INETD, SYSLOGD | works | Transfers checked byte for byte; LPR, LPD and BOOTP fail (rs2 has its own LPR and LPD) |
| OS/2 Toolkit 4.5: ALP, LINK386, NMAKE, the PM, SOM and socket samples | works | A few samples only partly |
| bash, coreutils, git, wget, Python 2.7, RPM and yum (kLIBC ports) | works | Installing packages from the network inside rs2 |
| WarpIN 1.0.19, ANPM 1.1.2 | works | Installing packages from their windows |
| Qt 5.15 Designer, Assistant, Linguist | works | Designing a form, previewing, saving and reopening it; the main windows of Assistant and Linguist |
| Dooble 2022.10.15 (Qt 5 WebEngine browser) | works | An HTTPS page; no fonts for some non-Latin scripts |

| | |
|---|---|
| ![Firefox 45.9 for OS/2 showing a test page](docs/images/rs2-os2-firefox.png)<br>*Firefox 45.9 for OS/2* | ![Open Watcom's debugger stopped in a C program](docs/images/rs2-os2-watcom-debugger.png)<br>*Open Watcom 1.9's windowed debugger* |
| ![Borland C++'s clock example and its help](docs/images/rs2-bcos2-clock.png)<br>*Borland C++'s clock example, built on rs2, and its help* | ![UltiMail Lite's In-basket](docs/images/rs2-ultimail-inbasket.png)<br>*UltiMail Lite with a letter fetched over POP3* |
| ![OS/2 Chess with its Rotate Board dialog](docs/images/rs2-os2-chess.png)<br>*OS/2 Chess* | ![IBM's CMD.EXE next to the System Editor](docs/images/rs2-pm-cmd.png)<br>*IBM's CMD.EXE and System Editor* |

Every program, with notes: [docs/COMPATIBILITY.md](docs/COMPATIBILITY.md)
(DOS programs too).

### Win16 programs (Windows 3.x)

![Delphi 1.0 stopped at a breakpoint on rs2](docs/images/rs2-win16-delphi-step.png)

*Delphi 1.0 stepping through a program in its integrated debugger.*

| Program | State | What was tested |
|---------|-------|-----------------|
| Delphi 1.0, and its 1.01 patch | works | Installing from the CD, designing forms, compiling, running, debugging, help |
| Delphi RAD Pack: Resource Workshop 4.5, Visual Solutions Pack, VCL source | works | Their installers, editing a dialog, a VBX control in a compiled program |
| Turbo Debugger for Windows 4.6 | starts | Stops in its display DLL, which uses the VGA directly |
| Open Watcom's Windows tools: editor, image, resource and dialog editors, Zoom, Spy, DDE Spy, Heap Walker | works | Opening, editing and saving; Dr. Watcom only partly |
| Programmer's File Editor 1.01 | works | Several documents, File Open, printing |
| Calmira 2.2 | works | The desktop, the Computer window |
| GNU Chess 3.21, KLOTZ, BoxWorld, Columns, Hextris, Mines, WinTrek, Euchre, Cribbage | works | |
| Multipad, WinASCII, Magic, WinCode, PEGIF, WinPong, FSR | works | |
| ProShape 1.1 (Windows 2.x), Neko, Notebook, MegaEdit and others | starts | Not checked in depth |
| Hyperoid, LIFEAPP | partly | Hyperoid's title bar is misplaced; LIFEAPP cannot load a snapshot |
| Games of 1993 to 1995: Jewels, MicroMan, Runner, Loopz, Missile Attack, Amazeing and others | works | Played with their sound effects or MIDI music; some games' sounds were not heard yet |
| Visual Basic 1 programs: Dare to Dream, CardShark Hearts | works | Played. They need Microsoft's VBRUN100.DLL, which is not part of rs2 |
| IBM's Win-OS/2 (the real Windows 3.1) | works | Full screen, in a window and seamless: Program Manager, Clock, Notepad. No clipboard or DDE with OS/2 programs yet |

| | |
|---|---|
| ![Programmer's File Editor with its Window menu open](docs/images/rs2-win16-pfe.png)<br>*Programmer's File Editor* | ![GNU Chess for Windows](docs/images/rs2-win16-gnuchess.png)<br>*GNU Chess* |
| ![Calmira's Computer window and task bar](docs/images/rs2-win16-calmira.png)<br>*Calmira* | ![Win-OS/2's Program Manager, Notepad and Clock as windows on the rs2 desktop](docs/images/rs2-winos2-seamless.png)<br>*Win-OS/2, seamless* |

Every program, with notes:
[docs/WIN16.md](docs/WIN16.md#compatibility) and, for Win-OS/2,
[docs/WINOS2.md](docs/WINOS2.md).

### Win32 programs

![Visual Studio 2010 on rs2, stopped at a breakpoint in a C# program](docs/images/rs2-win32-vs2010.png)

*Visual Studio 2010 debugging a C# program on rs2.*

| Program | State | What was tested |
|---------|-------|-----------------|
| Visual Studio 2010 Professional | partly | Command-line C++, C#, Visual Basic and MSBuild; in the IDE, C# projects, the forms designer, IntelliSense and debugging. The C++ wizards do not work, and some optional parts of setup fail |
| .NET Framework 4 | works | Console, Windows Forms, GDI+ and WPF programs, on Microsoft's runtime |
| Delphi 7 | works | The form designer, compiling, the debugger, help, most of its demos; databases through the BDE, dbExpress and InterBase Express |
| Firebird 1.5 | works | The server, with Delphi 7's database programs as its clients |
| Word 2000 | works | Typing, tables, print preview, the Office Assistant and help, embedded and linked Excel sheets and charts |
| Excel 2000 | works | Formulas, charts, saving and opening again |
| PowerPoint 2000 | works | Slides, the slide show, linked Excel cells |
| Access 2000 | works | Tables, queries, forms, reports, VBA, the Northwind sample. No data access pages |
| FrontPage 2000 | partly | Pages, pictures, themes, webs, the Preview tab |
| Outlook 2000 | partly | Setup in Internet Mail Only mode and the Inbox |
| Office 97 | partly | Installs (as the qualifying product for Office 2000) |
| Oracle 11.2 client | works | Its installer, SQL*Plus, TNSPING and ODBC against a real database |
| Oracle JDK 8u191 | works | Both installers, `java`, `javac`, AWT and Swing windows |

| | |
|---|---|
| ![Word 2000 with the Office Assistant and a help topic](docs/images/rs2-win32-word.png)<br>*Word 2000, its help and the Office Assistant* | ![An Excel 2000 sheet with a bar chart](docs/images/rs2-win32-excel.png)<br>*Excel 2000* |
| ![PowerPoint 2000 editing a slide](docs/images/rs2-win32-powerpoint.png)<br>*PowerPoint 2000* | ![Access 2000 with a PivotTable form of the Northwind database](docs/images/rs2-win32-access.png)<br>*Access 2000, Northwind's Sales Analysis form* |
| ![FrontPage 2000 with a page holding a picture](docs/images/rs2-win32-frontpage.png)<br>*FrontPage 2000* | ![The Delphi 7 IDE with the Object Inspector and code editor](docs/images/rs2-win32-delphi7.png)<br>*Delphi 7* |
| ![Oracle's client installer: the installation was successful](docs/images/rs2-win32-oracle.png)<br>*The Oracle 11.2 client's installer* | ![A Java Swing window with a text area, list, button, check box, combo box and progress bar](docs/images/rs2-win32-java-swing.png)<br>*A Swing (Metal) window, Oracle JDK 8u191* |

Every program, with notes: [docs/WIN32.md](docs/WIN32.md#office-2000).
Which Windows functions are there: [Windows programs](#windows-programs).

### Win64 programs

| Program | State | What was tested |
|---------|-------|-----------------|
| 7-Zip 25.01 (x64) | works | `7z.exe`: packing, testing and extracting .7z, .zip, .tar, .gz, .bz2 and .xz, volumes, encryption, the benchmark; the file manager. Its editor and viewer want Notepad, which rs2 does not have |
| PuTTY 0.85 (x64) | works | An SSH session with a key, its settings. Serial lines and password logins were not tried |
| Sublime Text 4 (build 4215, x64, the portable zip) | works | Editing and saving with syntax colours, find, the command palette, a folder in the side bar, the menus, the Open and Save As dialogs, the question before closing a changed file, the Python console with its plug-ins (Python 3.8 and 3.14). A file another program changes is loaded again and the side bar follows. Not tried: installing packages, build systems, printing. Python's `asyncio` does not load |
| IntelliJ IDEA 2026.3.2 (x64, the portable zip) | partly | Opening a project, editing, code analysis, building and running a Java program and debugging it (breakpoint, stack, variables, stepping), the terminal (with `cmd.exe` set as its shell), the built-in browser (Markdown preview, HTML pages), Git (commit, push, log, branches), building and testing with Maven and Gradle; needs 6 GB of memory. Not tried: anything that needs an account |
| Git for Windows 2.56.1 (x64, the installer and MinGit) | works | The installer, `git` from rs2's CMD and in Git Bash: commits, local repositories, hooks, HTTPS with Windows' own TLS (the default) and with OpenSSL. Not tried: SSH, Git Credential Manager, `git gui` |
| Maven 3 and Gradle 9.9.4 (with Java 25) | work | On the command line and in IntelliJ IDEA: compiling, JUnit tests and packing a small Java project |
| ArtCraft GridCraft 0.20.0 (x64, the portable zip) | works | Typing, formulas, the clipboard, undo, the Open and Save As dialogs, saving and opening .xlsx. Slow: software OpenGL. Not tried: charts, printing, import and export of other formats |
| ArtCraft Launcher 0.21.3 (x64, the portable zip) | works | The lists of apps and fonts, the search, the settings; installs, opens, updates and uninstalls apps, on a JFS drive. Not tried: installing a font, the community's apps |
| ArtCraft's other 17 apps (x64: AniCraft, CADCraft, DeckCraft, FilmCraft, PhotoCraft, VectorCraft, WordCraft, ...) | start | Install, open their first window and uninstall. Little tried beyond that. Slow: software OpenGL |

These, and SBCL ([docs/LISP.md](docs/LISP.md)), are the only 64-bit Windows
programs of others tried so far; the rest is checked with rs2's own test
programs. Notes: [docs/WIN64.md](docs/WIN64.md#what-stage-2-showed),
[Sublime Text](docs/WIN64.md#sublime-text-4),
[Git](docs/WIN64.md#git), [IntelliJ IDEA](docs/WIN64.md#intellij-idea) and
[ArtCraft](docs/WIN64.md#artcraft).

### Webcams

USB webcams work through a driver for the USB Video Class and the Camera program in
Programs > Utilities, which shows the picture and takes photographs
([docs/CAMERA.md](docs/CAMERA.md)). Web pages can use them in the Web Browser, which
asks first ([docs/SERVO.md](docs/SERVO.md#cameras)), and Windows programs through
AVICAP32 and DirectShow ([docs/WIN32.md](docs/WIN32.md#webcams)). Tested in QEMU with an
emulated camera; no real one was tried yet.

### Linux containers

The `container` command runs images made for Docker (`linux/amd64`): rs2's kernel
answers Linux's system calls itself, without a virtual machine
([docs/LINUX.md](docs/LINUX.md)). The Containers window in Programs > Utilities
manages containers, images and volumes with the mouse.

| Image | State | What was tested |
|-------|-------|-----------------|
| hello-world | works | Pulled from Docker Hub and run |
| alpine | works | The shell with its jobs, pipes and tools, `vi` on `-it` |
| postgres:17-alpine, postgres:18-alpine | works | A new database, queries, pgbench, stop and start, clients from other machines, data on a volume through power failures |

No other image was tried.

## Building

### Requirements

- **Rust**, stable, through [rustup](https://rustup.rs), with five
  extra targets: the UEFI loader, the kernel, the 32-bit and 64-bit
  OS/2 programs and DLLs, and the DLLs for 64-bit Windows programs (without
  the last one the build goes on, and rs2 cannot run those programs):

  ```bash
  rustup target add x86_64-unknown-uefi x86_64-unknown-none i686-unknown-linux-gnu x86_64-unknown-linux-gnu x86_64-pc-windows-gnullvm
  ```

  and the `llvm-tools` component (its `llvm-ar` archives the C code
  below; an `llvm-ar` on `PATH` also works):

  ```bash
  rustup component add llvm-tools
  ```

- **clang**, for the C code in `userland-std` (the `ring` crate, compiled
  freestanding for i686 against rs2's own C library headers):
  - macOS: the Xcode command line tools (`xcode-select --install`) or
    `brew install llvm`.
  - Debian/Ubuntu: `sudo apt install clang`.
  - Fedora: `sudo dnf install clang`.
  - Arch: `sudo pacman -S clang`.

- **QEMU** (`qemu-system-x86_64`) and its **UEFI firmware** (OVMF, from
  the EDK II project), only for running rs2 here:
  - macOS: `brew install qemu` (the firmware comes with it).
  - Debian/Ubuntu: `sudo apt install qemu-system-x86 ovmf`.
  - Fedora: `sudo dnf install qemu-system-x86 edk2-ovmf`.
  - Arch: `sudo pacman -S qemu-system-x86 edk2-ovmf`.

  (`cargo xtask run` needs macOS or Linux; the ISO itself can be used
  anywhere.)

  `cargo xtask run` finds the firmware in those packages' usual folders
  (QEMU's own `edk2-x86_64-code.fd` + `edk2-i386-vars.fd`, or the
  distributions' `OVMF_CODE*.fd` + `OVMF_VARS*.fd`, never the Secure
  Boot builds). If none is installed, the same two files are in every
  QEMU source release (download.qemu.org, `qemu-*.tar.xz`, compressed
  as `pc-bios/edk2-x86_64-code.fd.bz2` and `pc-bios/edk2-i386-vars.fd.bz2`:
  unpack them with `bunzip2`); put them in a folder and point
  `RS2_OVMF_DIR` at it. Any x86-64 OVMF build without Secure Boot works.

Nothing else: no ISO tools and no IBM files. The build
writes the ISO itself, and the live ISO contains only rs2's own code.

### Building the live ISO

Each [GitHub release](https://github.com/dparnell/rs-2/releases) has a
ready-built `rs2-live.iso` (and its SHA-256), made by
[.github/workflows/release-iso.yml](.github/workflows/release-iso.yml)
when a `v*` tag is pushed (`git tag v0.0.2 && git push origin v0.0.2`
creates the release). Every push is built too
([build-iso.yml](.github/workflows/build-iso.yml)); its run keeps the ISO
for a week as the artifact `rs2-live`. Mesa and the web browsers are built
there too, or taken from a cache; without them `--complete` makes the
command below fail. To build one yourself, from the
repository root:

```bash
cargo xtask iso --dist --release -o rs2.iso
```

This builds everything in release mode (loader, kernel, the OS/2
programs and DLLs listed in `dist/manifest.txt`) and writes `rs2.iso`,
about 77 MB, or 480 MB with
Mesa and the two 64-bit browsers. Without `-o` it goes to `work/rs2.iso`. The first build
takes a few minutes; later ones only rebuild what changed.

The image is a hybrid: attach it to a virtual machine as a CD (see
[Virtual machines](#virtual-machines) for settings), or write it to a
USB stick for a real PC with UEFI firmware (Secure Boot off) or a BIOS
(or UEFI's legacy/CSM mode), e.g. on
macOS `diskutil list` to find the stick, then `sudo dd if=rs2.iso
of=/dev/rdiskN bs=4m`; on Linux `sudo dd if=rs2.iso of=/dev/sdX bs=4M
status=progress`. `dd` overwrites the whole device: check its name.

### Building rs2 on rs2

rs2 can build itself: kernel, boot loader, all 32-bit and 64-bit programs
and DLLs, and the live ISO, with the same command as elsewhere, running
on rs2:

```text
cargo run -p xtask -- iso --dist --release -o E:/rs2.iso
```

The compilers are on the optional developer disk, `rs2-dev.iso`, which each
release has too: its installer sets up everything to develop 64-bit programs
in Rust, C and C++ on rs2 and, if wanted, rs2's sources
([docs/DEVDISK.md](docs/DEVDISK.md)). GNU Emacs 31.1 is on it as well, with
Presentation Manager windows ([docs/EMACS.md](docs/EMACS.md)).

![GNU Emacs on rs2](docs/images/rs2-emacs.png)

The compilers are not on the live ISO. They are LLVM's clang and lld and
Rust's rustc and cargo, cross-built for rs2 once on another system
(`userland64/llvm/build.sh`, `userland64/rustc/build.sh`,
`userland64/cargo/build.sh`, then `userland64/rustc/sdk.sh`).
`tests/selfhost/iso.sh` does the rest on macOS: it puts them and
the sources (dependencies included, as cargo is offline only there) on a
disk, builds the ISO on rs2 in QEMU (about an hour with 8 emulated
CPUs; 8 GB of memory), runs the test programs on the result and boots the
ISO. See [docs/SELF-HOSTING.md](docs/SELF-HOSTING.md) for how it works
and what is still missing, such as rustdoc and git.

### Trying it in QEMU

```bash
cargo xtask run --iso rs2.iso
```

boots it in a QEMU window (UEFI, q35, 2 CPUs; `--bios` for QEMU's
BIOS, SeaBIOS, instead). With a blank disk to
install onto:

```bash
qemu-img create -f raw disk.img 1G
```

```bash
cargo xtask run --iso rs2.iso --hdd disk.img
```

and afterwards `cargo xtask run --boot-hdd --hdd disk.img` boots the
installed system. Other useful options: `--smp N`, `--vmware`,
`--virtio-gpu`, `--virtio-scsi IMG`, `--net`, `--headless` (see the top
of `xtask/src/main.rs` for all of them).

The ISO boots into the live system's desktop; open Programs > Install
rs2 (PMINSTAL.EXE) to install onto a hard disk, or run `INSTALL` at a
command prompt. The installer stays on the live media: an installed
system gets no copy of it (an update removes an earlier one) and no
"Install rs2" object. A new installation erases the disk and lays it
out in one of two ways (GPT, booted by UEFI, or by a BIOS through the
loader the installer puts into the protective MBR and the gap after the
GPT):

- one FAT32 partition holding everything (the boot loader, the kernel and
  the system, drive C:);
- a 256 MB FAT32 boot partition (the EFI system partition, with the boot
  loader, the kernel and `\RS2\CMDLINE`, whose `root=` names the system
  partition) and the system on a partition of its own, which becomes
  C:: HPFS (at most 64 GB; the rest of a larger disk stays free) or JFS
  (journaled, any size).

The installer lists each disk's installed rs2 version (from
`\RS2\VERSION`, which builds stamp with the commit and date) and offers
to update one in place: the system files are replaced, while
`CONFIG.SYS`, the `.INI` files (desktop, settings), `\MPTN\ETC`,
`\RS2\CMDLINE` and everything that is not part of rs2 are kept; new
`SET` variables and new `PATH`/`LIBPATH`/`DPATH`/`HELP`/`BOOKSHELF`
entries are merged into the existing `CONFIG.SYS`. On the command line,
`INSTALL /LIST` shows the disks, and `INSTALL /DISK:1 /NEW:HPFS /YES` (or `/NEW:JFS`)
or `INSTALL /DISK:1 /UPDATE /YES` (also `/NEW:FAT32`, `/NORESTART`)
install without asking.

An installed rs2 also updates itself: **Update rs2** in System Setup, or
`RS2UPD` at a command prompt, downloads the latest release and applies it at
the next start ([docs/UPDATE.md](docs/UPDATE.md)). Versions without it are
updated from the ISO once more.

A live ISO can also be made to start with Secure Boot on
([docs/SECURE-BOOT.md](docs/SECURE-BOOT.md)).

The web browser and the JavaScript engine
(`userland-std/servo/web64.sh` builds them, docs/SERVO.md and
docs/JAVASCRIPT.md) and the browser Ombrine
(`userland64/ombrine/build.sh`, docs/GO.md) are copied from the disc. Development builds (`cargo xtask run` without `--iso`) take extra
files for drive C: from `work/modules.txt`, which is how original OS/2
programs are tested.

`cargo xtask run` keeps the ESP, the serial log (`serial.log`), the
QEMU monitor and QMP sockets, screenshots and the UEFI variables in
`work/`; with `RS2_RUN_DIR=work/somewhere` (or an absolute path) it keeps
them there instead, so that two runs from one checkout do not get in each
other's way.

## Windows programs

rs2 runs Windows programs the way Wine does on Unix: as ordinary OS/2
processes whose Windows DLLs are rs2's own, on top of its Presentation
Manager, with no Microsoft or IBM files. All kinds share one window
manager (W32USER), so Windows 3.x, Win32 and Win64 windows behave alike.

**Win16 (Windows 3.x NE programs)**, [docs/WIN16.md](docs/WIN16.md):
KERNEL, USER, GDI and COMMDLG as WIN16.DLL; windows, painting, menus,
dialogs and controls, MDI, bitmaps and DIBs, fonts, resources, Windows
DLLs and profiles, the common dialogs, printing on rs2's spooler, DDE
and DDEML, the clipboard shared with PM programs, TOOLHELP (debuggers
work), STRESS, DPMI's selector calls, sound (MMSYSTEM: waves, MIDI and
MCI; WAVEMIX). Real programs: Delphi 1.0 (the IDE
and its debugger) and the Delphi RAD Pack, Borland's OWL samples, Open
Watcom's Windows tools (the editor, image, resource and dialog
editors), Calmira, PFE, Multipad, GNU Chess, games, Visual Basic 1
programs. Not yet: OLE 2. IBM's Win-OS/2 also runs, from the user's own OS/2 CD
([docs/WINOS2.md](docs/WINOS2.md)).

**Win32 (PE programs)**, [docs/WIN32.md](docs/WIN32.md):

| Windows DLL | rs2 | State |
|-------------|-----|-------|
| KERNEL32, NTDLL, VERSION, PSAPI | W32KERN, W32NTDLL | files, memory, processes and threads, synchronisation (named objects shared between processes), structured exceptions, TLS, the console, file mappings, INI files, Toolhelp32, the debug API (breakpoints, single steps, hardware breakpoints, attaching, pausing) |
| USER32, GDI32, MSIMG32, COMDLG32 | W32USER | windows, messages, painting, menus, dialogs and the standard controls, the common dialogs |
| COMCTL32 | W32CCTL | list and tree views, toolbars, rebars, tabs, status bars, up-downs, trackbars, progress bars, tooltips, hot keys, date/time and month calendars, image lists, the animation control |
| RICHED32, RICHED20 | W32RICH | the rich edit control (TRichEdit): formatted text, RTF in and out, printing |
| MSXML, MSXML2, MSXML3 | W32XML | the XML DOM (TXMLDocument), XPath, XSLT, late binding and XMLHTTP, as a COM server |
| SHDOCVW, IEFRAME | W32IE | Internet Explorer's WebBrowser control: pages drawn by WebRS2 in a helper process, navigation, its events and properties, res:// pages, HTML from the program (document.write, IPersistStreamInit), window.external, script dialogs, the page's DOM (MSHTML's interfaces and IDispatch) |
| ADVAPI32 | W32ADV | the registry (on rs2's REGISTRY.DLL), security calls, crypto |
| OLE32, OLEAUT32 | W32OLE | COM with in-process (REGSVR32) and local servers, type libraries, IMalloc, BSTRs, VARIANTs, SAFEARRAYs |
| SHELL32 | W32SHELL | the shell namespace (IShellFolder), SHGetFileInfo and system image lists, SHBrowseForFolder, SHFileOperation, ShellExecute |
| WSOCK32, WS2_32 | W32SOCK | Winsock 1.1 and 2 on rs2's TCP/IP (async select, events) |
| MSVCRT, MSVCR70-120, UCRTBASE, MSVCP60 | W32CRT | the C runtimes (MinGW-w64 C and C++ programs; Visual C++'s SEH and C++ exceptions) |
| AVICAP32, QUARTZ, DEVENUM, QCAP, QEDIT | W32CAP | webcams: the capture window, and DirectShow from the camera to a window or a sample grabber |
| other system DLLs | W32STUB | polite stubs, so programs that import them load |

The Delphi 7 IDE (Client/Server, from its CD) runs: designing forms, the
Object Inspector, the component palette, compiling, its integrated
debugger (breakpoints, stepping, data breakpoints, Program Pause, Attach
to Process, Evaluate/Modify with function calls, watches, the CPU view)
and its help (F1, Help Topics) on rs2's WinHelp, and its database
components: ClientDataSet (MIDAS), the BDE (Paradox tables, SQL
queries) and InterBase Express on a Firebird 1.5 server running on rs2.
OpenGL programs (OPENGL32, WGL) draw through Mesa
([docs/GPU.md](docs/GPU.md)), and sound plays (WINMM). Not yet: DirectX,
the rest of the long tail. The test programs W32TEST,
GUI32, ADV32, MTEST and W16TEST check it on every change.

**Win64 (PE32+ programs for x64)**, [docs/WIN64.md](docs/WIN64.md): the
Win32 DLLs above, built from the same sources for 64-bit programs
(`C:\RS2\DLL64`), so nearly all of the table holds for them too:

- console and GUI programs, C++ exceptions and SEH (MinGW's and Visual
  C++'s), OLE between 32- and 64-bit programs, MSI packages for x64
  (`MSIEX64.EXE`), ODBC, sound;
- the registry's 64-bit view, with the 32-bit one as `Wow6432Node`;
- OpenGL (OPENGL32, GLU32, WGL) through Mesa;
- AVX, for 32-bit programs too;
- the debug API, for 64-bit debuggers and programs.

Not yet, or not tried:

- programs that cannot be moved from their address above 4 GB (without
  relocations) do not load, and a program's memory stays below 4 GB;
- a debugger cannot debug a program of the other width;
- no DirectX, AVX-512, 64-bit .NET or Windows 8 and later interfaces;
- only the test package was installed as an x64 MSI, no real installer; no
  real 64-bit OpenGL program or debugger was tried.

## Using the desktop

![The rs2 desktop (the Workplace Shell): the Programs folder open](docs/images/rs2-desktop.png)

*The live ISO's desktop (the Workplace Shell) with the Programs folder open.*

Text is drawn anti-aliased in the Liberation fonts (rs2 has its own
TrueType and Type 1 renderer); installing "OS/2 fonts" with APPINST
from the OS/2 CD switches to IBM's WarpSans, Helvetica, Times New Roman
and Courier. The live system and installed systems start Presentation
Manager with
rs2's Workplace Shell (`C:\OS2\PMSHELL.EXE` with rs2's SOM.DLL and
PMWP.DLL, binary compatible with IBM's, so Workplace Shell class DLLs
work). Double click an object (or select it and press Enter) to open
it: Drives (a drive opens its root folder; programs run, text files
open in the System Editor when it is installed), Command Prompts (an
OS/2 window or full screen), Programs, Startup (its objects open at
each boot), the Minimized Window Viewer (minimized windows go there),
System Setup (Display; System: where minimized windows go; Keyboard:
repeat rate and delay, cursor blink rate; Mouse: double-click time,
left-handed; Sound: the warning beep; the Color Palette: drag a colour
onto a folder; the Scheme Palette: drag a colour scheme onto a window
to change every window's colours; the Font Palette: drag a font onto a
folder or a window), the
Window List, Shut Down, Templates (drag a template where you want a
new data file, folder or program object) and the Assistance Center
(Information and Troubleshooting, where the OS/2 books go, the Help
Index and Glossary, which merge the indexes of the help files on HELP
and GLOSSARY, and an Internet object). The LaunchPad, at the bottom
of the screen, opens objects with one click, has drawers above its
buttons and takes objects dropped on it. Mouse button 2 opens pop-up
menus (Open as icon, tree or details view, Settings, Find..., Sort,
Rename, Copy..., Move..., Create shadow..., Create another...,
Delete; Window list and Shut down on the desktop); settings notebooks
set titles, programs, folder views (icon format and size, tree
lines, details columns), sort order, what a folder
includes and backgrounds; icons drag (Ctrl copies, Ctrl+Shift makes a
shadow) and keep their places; copies and moves show their progress
and ask when a name is taken; F2 renames, F5 refreshes, Delete
deletes. Ctrl+Esc shows the window list; if the desktop stops
responding, Ctrl+Alt+W shows the rescue screen, which ends the stuck
program (or restarts the desktop) and saves a report to C:\RS2HANG.TXT. Shut
Down closes the programs (they may ask about unsaved work), flushes
the disks and turns the machine off. Details: [docs/WPS.md](docs/WPS.md).
RS2SHELL (`C:\OS2\RS2SHELL.EXE`), rs2's earlier desktop, is still there:
`PROTSHELL=C:\OS2\RS2SHELL.EXE` in CONFIG.SYS starts it instead
([docs/PM.md](docs/PM.md#the-desktop-shell-rs2shell)).
In a virtual machine (QEMU, Proxmox, libvirt, UTM, VirtualBox, VMware) the clipboard's text is
shared with the host's by the guest agent, which the desktop starts by
itself, and Proxmox and libvirt can shut it down, see its addresses and back
it up through the QEMU guest agent: [docs/AGENT.md](docs/AGENT.md).
F1 shows help in PM programs that have it (rs2's help manager reads
OS/2 `.HLP` files along HELP), and `VIEW book [topic]` shows OS/2 books
(`.INF`, along BOOKSHELF): [docs/PM.md](docs/PM.md#the-help-manager-helpmgrdll-and-viewexe).
"Install OS/2 Applications" in the Programs folder installs the OS/2
applications rs2 runs (Solitaire, Chess, Mahjongg, Icon Editor, Pulse,
Locale, REXX, command line tools, the books) from your OS/2 Warp 4.52 CD:
[docs/PM.md](docs/PM.md#installing-os2s-applications-appinstexe).

**The text-mode command prompt instead:** press T while the boot loader
shows "Press T for a text-mode boot", or put `textmode` in
`\RS2\CMDLINE`, or in CONFIG.SYS replace `PROTSHELL=C:\OS2\PMSHELL.EXE`
with `PROTSHELL=C:\OS2\CMD.EXE`. Development runs (`cargo xtask run`)
use `work/cmdline.txt` as before; `cargo xtask run --desktop` boots into
the Workplace Shell.

## Virtual machines

rs2 boots in any VM with UEFI firmware and a GOP framebuffer, or with a
BIOS and VESA (VBE 2.0+) graphics (tested with QEMU's SeaBIOS). Storage:
IDE (PIIX: disks and CD drives), SATA (AHCI), NVMe, VMware PVSCSI, LSI
Logic Parallel (53c1030) and LSI Logic SAS (SAS1068), USB sticks. CD
drives have their letter with or without a disc, so one inserted or
changed later is read. `video=1280x1024` (or any WxH) in
`\RS2\CMDLINE` picks the resolution: through the firmware if it offers
that mode, otherwise through the VMware SVGA II driver. With a virtio-gpu
display the kernel's driver always takes over and sets any size: the
`video=` one, else the firmware's mode, else the display's preferred
size. On both, the Display settings (`C:\OS2\DISPLAY.EXE`) change the
resolution while the desktop runs and save it as `VIDEO=WxH` in
CONFIG.SYS for the next start.

- **VMware** (Workstation/ESXi on x86; Fusion on Apple Silicon only runs
  ARM guests): guest OS type **Other 64-bit** with UEFI firmware and
  Secure Boot off; with other guest types VMware's firmware reports "No
  compatible bootloader found". The VMware pointer (vmmouse) follows the
  host cursor without capturing it; the boot log shows "mouse: VMware
  absolute pointer". The live ISO boots and installs on VMware Workstation
  17 (Windows 11 host), and the installed system boots from its disk; QEMU's
  VMware models (`cargo xtask run --vmware --pvscsi IMG --pvscsi-cd ISO`,
  `--scsi-hba mptsas1068`) are what the tests use.
- **Proxmox**: BIOS OVMF (UEFI) with "Pre-Enroll keys" unticked (Secure
  Boot off); VirtIO SCSI, VirtIO Block or SATA disks; VirtIO or E1000
  network. Installing from the live ISO and booting the installed disk
  work there.
- **VirtualBox**: enable EFI; use SATA or NVMe disks (VirtualBox's LSI
  Logic controllers use the same MPT interface and may work too). The
  mouse works in relative (captured) mode: VirtualBox's absolute pointer
  needs its VMMDev guest device, which rs2 does not drive yet.
- **QEMU**: `-machine q35` with OVMF, as `cargo xtask run` does. For
  virtio-gpu use `-vga none -device virtio-vga` (`cargo xtask run
  --virtio-gpu`): OVMF draws on its VGA side until the kernel takes over.
  With `virtio-gpu-pci` (`--virtio-gpu-pci`) the firmware has no
  framebuffer for the loader, so the screen only starts with the driver
  (earlier boot messages are on the serial port).

Network: Intel e1000 (82540EM, 82545EM: QEMU, VirtualBox, VMware's
`e1000`), e1000e (82574L) and virtio-net adapters are configured by DHCP
at boot (`net=off` or `net=ADDR/PREFIX,GATEWAY,DNS` on the kernel command
line, or NETWORK= in CONFIG.SYS, change that); `cargo xtask run --net` or
`--virtio-net` attaches one on QEMU's user network. Other adapters
(vmxnet3, pcnet, ...) are listed in the serial log but not used.

## Repository

| Path | Contents |
|------|----------|
| `kernel/` | the kernel |
| `boot/` | UEFI loader |
| `boot-bios/` | BIOS loader (MBR code, real-mode stage, the rest in Rust) |
| `crates/` | shared libraries: executable formats, FAT, exFAT, HPFS, JFS, NTFS, ext2/3/4, 9P and FUSE clients, Linux containers' files, installer unpacking, boot hand-off |
| `userland/` | OS/2 programs in Rust (CMD, utilities, installer, tests), and the Windows DLLs |
| `userland-win64/` | the Windows DLLs' builds for 64-bit programs |
| `tools/` | `elf2lx`, `lxdump`, Ghidra scripts, analysis scripts |
| `xtask/` | build tool: images, ISO, QEMU |
| `dist/` | files of the distributed system (CONFIG.SYS, README) |
