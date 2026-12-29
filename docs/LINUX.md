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
- Volumes are file systems of their own, mounted where asked. One without a
  name lives as long as its container.

### Volumes with a name

`-v pgdata:/var/lib/postgresql/data` is the file `VOLUMES\PGDATA.VOL` in
DOCKER's directory. The volume's files are in memory while it is used (so it
has to fit), and the `.VOL` file is a log of the changes
(`crates/linux/src/log.rs`, `kernel/src/linux/volume.rs`):

- `fsync`, `fdatasync`, `sync`, `msync` and O_DSYNC append what has changed,
  with a checksum, and return when the disk has it. A thread does so every
  second for the rest; a container's end and DosShutdown do too.
- The first use after a start replays the log. A last record that was not
  finished when the power failed is dropped: nobody was told it was written.
- A log over 64 MB and three times what the volume holds is written anew
  beside the old one, which goes when the new one is on the disk.

Put the directory on HPFS or JFS and give it room (`SET DOCKER_ROOT=E:\DOCKER`):
a PostgreSQL image is about 110 MB packed.

### Network

A container uses rs2's own TCP/IP stack and addresses (Docker's
`--network host`). `-p 8080:80` makes the container's `bind` to port 80 take
port 8080. Unix domain sockets are inside the container. IPv6 is refused
(EAFNOSUPPORT), which programs take as "not there".

### The `DOCKER` command

`DOCKER.EXE` (`userland-std/docker`) is rs2's own program with the usual
subcommands. It gets images from a registry over HTTPS, checks every digest,
keeps the layers in `\RS2\DOCKER` (or `DOCKER_ROOT`), and has the kernel do the rest through
one call, `Rs2Linux` (RS2API 740). The real Docker daemon does not run: it
needs cgroups, namespaces, overlayfs and netfilter from the kernel.

```
docker run hello-world
docker run -it alpine sh
docker run -d --name pg -p 5432:5432 -e POSTGRES_PASSWORD=secret ^
           -v pgdata:/var/lib/postgresql postgres:18-alpine
docker exec -it pg psql -U postgres
```

(PostgreSQL 17 and older keep their data in `/var/lib/postgresql/data`: name
that directory with `-v`.)

`run`, `create`, `start`, `stop`, `kill`, `rm`, `exec`, `ps`, `logs`, `wait`,
`top`, `cp`, `pull`, `images`, `rmi` and `volume ls/rm` exist. `-it` gives the
program this session as its terminal, with TELNET's emulation; Ctrl+P Ctrl+Q
leaves it running. `docker trace 2` writes system calls rs2 does not have to
the log, `docker trace 1` every call.

## What works

Tested in QEMU (`tests/docker`, 2026-12-30). Apart from `hello-world` the
images were Docker Hub's, from a registry on the host:

- `hello-world`, pulled from Docker Hub inside the VM.
- `alpine`: the shell, its jobs, pipes and tools; `vi` on `-it`.
- `postgres:17-alpine` (17.12) and `postgres:18-alpine` (18.7): initdb,
  queries, parallel query, pgbench with 8 clients, VACUUM FULL, stop and
  start, SCRAM logins from outside the VM (`run.sh`). No system call was
  missing.
- Power failures: QEMU killed while rows are added; every confirmed row was
  there each time (`crash.sh`), also when the volume's file was being written
  anew (`churn.sh`).

## What is not there

- Other images are untested; expect missing system calls.
- Images (`linux/amd64` only) are unpacked into memory at each start of the
  machine, and containers are gone after a restart: only named volumes and
  the downloaded layers stay.
- OS/2 directories as volumes (`-v C:\DATA:/data`), `docker build`,
  networks, Compose, restart policies, the Docker API socket.
- IPv6, `io_uring` (PostgreSQL 18 uses it only if told to), limits on
  memory and processor time.

## Security

A container is not a strong boundary. Its programs reach the kernel only
through these calls and see only their own files and processes, but this
code is new, there are no limits on memory or processor time yet, and the
network is the machine's. Run images you trust.
