# rs2 roadmap

What is still to do. Everything already finished is in
[COMPLETED.md](COMPLETED.md).

## Milestone 1: unmodified text-mode programs

- parallel ports: try ECP/EPP transfers, IEEE 1284 device IDs and PCI
  cards on real hardware (only host-tested: QEMU has none); ECP reverse
  transfers and DMA, PCI combo cards that put the parallel port behind
  other BARs (NetMos 9835/9845 serial+parallel)
- power management: try the battery and the EC on the Surface Pro 4
  (only QEMU with a test SSDT so far), the SCI and GPEs (EC events
  without polling, the lid, power and sleep buttons), `_CST`/`_PSS`
  and thermal zones through the AML interpreter, a tickless boot CPU (deadlines for the per-tick pollers), an
  idle governor with per-model C-state latencies, AMD CPPC; check MWAIT,
  HWP and RAPL on real Intel hardware (QEMU's TCG has none of them)
- APM suspend and standby: ACPI S3/S1 with the firmware's waking vector
  and every device set up again on resume (APM$ refuses them now); the
  diskette driver's DMA mode (real controllers without non-DMA support)

## Milestone 2: storage and installed systems

- next: run the VirtualBox and VMware guest agent backends on those
  hosts; bitmaps on the shared clipboard
- VirtualBox VMMDev (absolute pointer), testing on real VMware
- VMware "fit guest" resizing (`Resolution_Set` over the GuestRPC
  channel VMAGENT already uses for the clipboard), write-combining (PAT) mappings of framebuffers on
  real hardware
- networking: DBCS translation in TNLS32/TNLS16, a BOOTP/DHCP server, a
  SLIP/PPP dialer, multicast/IGMP
- virtio-scsi hot-plug events
- sound: jack sensing, codec volume controls, MMPM/2's audio device
  driver interface for IBM's own drivers
- the other kernel performance blocks (memory, file system, threads,
  perfview's message queue), taking processors offline
- several requests in flight per disk (the drivers still run one command
  at a time), interrupt coalescing, per-CPU queues, INTx for the other
  devices without MSI (done for the NICs: `msi::setup_intx`)
- caching: giving cache memory back to programs, the cost left in
  DosFindFirst, lazy writing for JFS in the order its log needs
- LVM volumes spanning partitions
- writing ext4 (jbd2 journal, metadata_csum crc32c, flex_bg allocation),
  verifying its checksums when reading, replaying fast commits; until then
  Linux volumes are read-only and JFS is the format both systems write
- NTFS: a journal in $LogFile instead of emptying it; a check of rs2's
  images by Windows CHKDSK; new extension records for the MFT itself when
  it is very fragmented; named streams and reparse points (symbolic
  links, junctions)
- exFAT: TexFAT volumes (two FATs) for writing; an up-case table that
  matches Windows' exactly for newer Unicode characters
- host folders: EAs as host xattrs, virtio-fs's DAX window, several
  requests in flight
- names outside code page 850 on Unicode file systems (exFAT, NTFS, JFS,
  ext4, host folders): such files show `_` and cannot be opened by name

## Milestone 3: rs2 user space

All of the milestone's planned work is done (COMPLETED.md). Left are
checks and follow-ups:

- UNDELETE: deletes from DOS sessions (INT 21h) and Win32 `DeleteFile`
  through DELDIR, NTFS and exFAT, 64-bit programs that change DELDIR
  while running, concurrent deletes under load
- Boot Manager: real BIOS hardware and VMware's BIOS firmware, IBM's LVM
  on an rs2 Boot Manager disk, drive swapping for systems on a second
  disk, a "last booted" default, rs2's own FAT boot sector (so IBM's Boot
  Manager or a plain MBR can start rs2), a boot menu for UEFI machines
- keyboards: BG241 and GK220, IBM's own Latin/national toggle keys (rs2
  uses Right/Left Ctrl), right-to-left display for Hebrew, OS/2 bitmap
  fonts from disk following the code page in PM, MK and SR typed in a VM
- web browsers (BROWSER.md, "Not done"): layout sizes for scripts
  (offsetWidth, getBoundingClientRect, getComputedStyle), MutationObserver,
  CORS, mouse-move and wheel events, module scripts, gradients and several
  background layers, box-shadow, transforms, web fonts, :hover,
  persistent cookies; WEBTEXT's size with Boa (16 MB)
- the 64-bit browser WEB64 (SERVO.md, done): measure frame
  times on a real machine, fonts for more scripts, printing
- JavaScript programs (JAVASCRIPT.md, "Not done"): callbacks from other
  threads, structures by value
- Qt 5: fonts for non-Latin scripts, QtWebEngine on script-heavy sites,
  typing into pages and video; sound (uniaud)
- a PM program started as the init program gets no keys until its window
  is clicked (seen while testing keyboards, not yet checked on main)

## Milestone 4: Presentation Manager

All of the milestone's planned work is done (COMPLETED.md). Left are
checks and follow-ups:

- OpenDoc (OPENDOC.md, "Not done"): ODTranslation and translators,
  CF_BITMAP and CF_METAFILE on the clipboard, the link info dialogs and
  links to parts of documents that are not open, IBM's MMAudioPart
  dragged onto another program; the link and ODUndo ordinals are guessed
  (no program on the CDs imports them)
- Touch on real touch hardware (pressure thresholds, filters, report
  rate, sound feedback), touch settings kept across a restart
- Selective Install from a real CD, USB stick or plain directory;
  removing a program while it runs

## Printing

- the server's own queue listing for network printers (RAP or MS-RPRN)
- other printer languages (PCL)
- Win-OS/2 printing checked in a QEMU session
- block characters in separator pages

## DOS sessions

- DPMI 1.0
- CPU speed: a decode or block cache for the emulator
- true colour for VESA modes
- more DOS settings (DOS_DEVICE, DOS_FILES, VIDEO_*)

## Native Win16

Windows 3.x programs as OS/2 processes, without Win-OS/2 or any
Microsoft file (docs/WIN16.md).

- stage 4: OLE 2, self-loading programs, the rest of the
  compatibility tail (DPMI's selector calls, WIN87EM and TOOLHELP work)

## Native Win32

32-bit Windows (PE) programs as OS/2 processes, on rs2 DLLs that share
WIN16's USER and GDI core (plan: docs/WIN32.md).

- stage 1's rest: the PEB's loader lists, Ctrl+C handlers
  (SetConsoleCtrlHandler only answers TRUE) and mouse input in the
  console, FreeLibrary unloading (modules stay loaded), W32CRT locales
  other than "C"
- stage 2's rest: Explorer-style file dialogs that look like Explorer's
  (their hooks and CDN_ messages work), printers for PrintDlg and
  PageSetupDlg, the window manager's tables locked for windows on several
  threads, world transforms (SetWorldTransform fails), the hook kinds
  other than MSGFILTER, KEYBOARD, GETMESSAGE, CALLWNDPROC and CBT
- sound's rest (WINMM and WIN16's MMSYSTEM and WAVEMIX are done): MIDI
  input, joysticks, PlaySound's aliases from the registry, CD audio
  through MCI tried
- stage 3: ADVAPI32, OLE32/OLEAUT32, COMCTL32, SHELL32, VERSION, Winsock,
  registry COM classes and GetDateFormat/GetTimeFormat are done

## Linux containers

CONTAINER and Linux's system calls in the kernel (docs/LINUX.md):
PostgreSQL 17 and 18 work. Left: more images; OS/2 directories as volumes; limits on memory and
processor time; IPv6; io_uring.

## Win64

64-bit Windows (PE32+) programs, on the Win32 DLLs built for x86-64
(docs/WIN64.md). All stages are done: console and GUI programs, OLE, MSI and
the other DLLs, the registry's 64-bit view, OpenGL, AVX, and debugging.
Left: a real x64 installer, debugger and OpenGL program have not been
tried; debugging a program of the other width.

## Milestone 5: install media

- installing beside other partitions (the installer erases the whole
  disk; FAT32, HPFS or JFS is chosen), with the installer setting up
  Boot Manager (done in Milestone 3) for the other systems
- a window for updates (RS2UPD is a command), and trying them on real
  hardware ([UPDATE.md](UPDATE.md))
- BIOS boot on real hardware and VMware (only QEMU's SeaBIOS so far)

## Later

- LAN (docs/LAN.md): leases and change notification in the server, checks
  with Windows, Kerberos, IBM's NET.EXE on rs2's NETAPI, NFS
- MMPM/2: MPEG and Indeo video, IBM's Ultimotion codebook (rs2 draws
  those blocks flat), multiple images per file, compound files (RIFF CF)
- self-hosting: rs2 builds its own ISO; left: rustdoc, cargo's network
  (registry and git dependencies), git and curl; see
  [SELF-HOSTING.md](SELF-HOSTING.md)
- 3D graphics (OpenGL, Vulkan and WebGPU on Mesa, rendered by the CPU,
  are done): virgl on virtio-gpu finished, Venus run for the first time,
  VMware SVGA3D, then native GPUs (Intel Gen9 first); see [GPU.md](GPU.md)
- drivers in processes of their own (ring 3), so that one that crashes is
  started again while the system goes on: works in QEMU, opt-in; left: real
  machines; see
  [DRIVER-PROCESSES.md](DRIVER-PROCESSES.md)
- other architectures (AArch64 on QEMU `virt` and the Raspberry Pi 4,
  then RISC-V): an architecture layer in the kernel, a native kernel,
  OS/2 programs on an x86 runner built from x86emu, native system DLLs
  behind thunks, later a JIT; see [PORTING.md](PORTING.md)
