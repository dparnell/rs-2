# Linux programs and containers

rs2 runs x86-64 Linux programs, and images made for Docker, as processes of
its own: the kernel answers Linux's system calls. There is no virtual
machine and no Linux kernel; nothing of Linux ships with rs2. This is how
rs2 runs Windows programs too ([WIN64.md](WIN64.md)), one level lower:
Linux's interface is the system call, not a DLL.

The goal is server programs from Docker Hub's `linux/amd64` images.
PostgreSQL 17 and 18 (the `alpine` images) are the measure.

Why not a virtual machine running real Linux: it would need VT-x or SVM on
the machine, nested virtualization under VMware, memory set aside, and a
Linux kernel to ship. What it would give is near-complete compatibility:
here, a program that needs a system call rs2 does not have fails until it is
written.

## The design

### Processes

A Linux process is an rs2 `Process` with threads the scheduler knows, so
the Task Manager and `PSTAT` show it. What makes it Linux's is
`Thread::linux` (`kernel/src/linux`): with it set, traps, system calls and
the way back to user mode go to `linux::` instead of the OS/2 code.

- **Entry**: `syscall` (LSTAR, on every CPU). It builds the same `TrapFrame`
  as the interrupt gates and calls `trap::dispatch` with vector 0x100. An
  OS/2 or Windows program that executes `syscall` gets an invalid opcode
  exception. A Linux program that executes `int 99h` gets SIGSEGV: neither
  side can reach the other's calls.
- **FS and GS** have 64-bit bases (`arch_prctl`, CLONE_SETTLS), which no
  selector can hold. Bit 32 of the frame's DS slot tells `trap_return` to
  load the bases from the frame's FS and GS slots.
- **Process IDs** are the container's own, from 1. `/proc` shows only the
  container's processes.

### Memory

`linux/mm.rs`, apart from the OS/2 arenas: a Linux process has none of them
(no gate, no information segments), so a program at 0x400000 fits.

- Areas (`Vma`) in a tree, pages taken in when touched, from 64 KB up to
  128 TB.
- `Frame` is a counted reference to a page frame. A page table entry holds
  one, a file in memory holds one per page. `fork` shares the private pages
  read-only; the first write copies, or takes the page if nobody else has it.
- `MAP_SHARED` maps the file's own pages. Anonymous shared memory (what
  PostgreSQL's buffers are) is a file without a name.
- The kernel never touches a user address: it looks the page up, takes it
  in if need be, and copies through the physical map.
- These pages do not go to the swap file.

### Files

A container's file system is in memory (`crates/linux`, tested on the
host): inodes, hard and symbolic links, owners, modes, sparse files.

- An image is a file system the layers' tar files were unpacked into. A
  container is a snapshot of it: the inodes are copied, the pages shared
  until written. This takes the place of overlayfs.
- `/proc`, `/dev`, `/sys` (nearly empty) and `/dev/shm` are made for each
  container.
- Volumes are file systems of their own, mounted where asked.

### Network

A container uses rs2's own TCP/IP stack and addresses (Docker's
`--network host`). `-p 8080:80` makes the container's `bind` to port 80 take
port 8080. Unix domain sockets are inside the container. IPv6 is refused
(EAFNOSUPPORT), which programs take as "not there".

### The `DOCKER` command

`DOCKER.EXE` (`userland-std/docker`) is rs2's own program with the usual
subcommands. It gets images from a registry over HTTPS, checks every digest,
keeps the layers in `C:\RS2\DOCKER`, and has the kernel do the rest through
one call, `Rs2Linux` (RS2API 740). The real Docker daemon does not run: it
needs cgroups, namespaces, overlayfs and netfilter from the kernel.

## Stages

- **Stage 0**: system call entry, ELF loader, `hello-world`.
- **Stage 1**: fork, exec, signals, threads, files, pipes, terminals; the
  Alpine shell and its tools.
- **Stage 2**: sockets, epoll, shared memory, users; PostgreSQL 17 and 18
  start, make their database and answer queries from outside.
- **Stage 3**: volumes that survive a restart.
- **Stage 4**: more images; `io_uring` (PostgreSQL 18 can use it, but does
  not by default); limits.

## Security

A container is not a strong boundary. Its programs reach the kernel only
through these calls and see only their own files and processes, but this
code is new, there are no limits on memory or processor time yet, and the
network is the machine's. Run images you trust.
