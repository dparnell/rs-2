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

Images, containers and volumes are on an OS/2 drive, in CONTAINER's directory.
Memory has the pages in use, and what is known of the files: inodes, hard and
symbolic links, owners, modes, which block each page is in (`crates/linux`,
tested on the host; `kernel/src/linux/volume.rs`).

- An image is a file system that the layers' tar files are unpacked into,
  once: after a restart it is there again. A container is a snapshot of it:
  the inodes are copied, the image's blocks (and its pages in memory) shared,
  and what the container changes goes to files of its own. This takes the
  place of overlayfs.
- `/proc`, `/dev`, `/sys` (nearly empty) and `/dev/shm` are made for each
  container, in memory, as is any tmpfs.
- Volumes are file systems of their own, mounted where asked. One without a
  name lives as long as its container.

### On the disk

| Directory | What |
|---|---|
| `BLOBS` | layers and configurations as they were downloaded |
| `IMAGES` | unpacked images |
| `VOLUMES` | volumes with a name (`-v pgdata:/directory`) |
| `CONTAIN` | containers: `C12.*` are number 12's |
| `SCRATCH` | what containers run with `--rm` have changed; emptied after a restart |

An unpacked image, a volume or a container's own layer is a row of files: `PGDATA.001`, `.002`... with
the pages (1 GB each: HPFS and FAT have no files over 4 GB) and `PGDATA.VOL`,
a log of everything else (`crates/linux/src/log.rs`).

- A changed page goes to a free block, never over the one it had. Then a
  record with a checksum goes to the log, and only when the disk has both can
  the old block be used again.
- `fsync`, `fdatasync`, `sync`, `msync` and O_DSYNC do that and return when
  the disk has it. A thread does so every second for the rest; a container's
  end and DosShutdown do too. In `SCRATCH` nothing is waited for. A container's own
  files are as safe as a volume's, but go with `container rm`.
- The first use after a start reads the log. A last record that was not
  finished when the power failed, or whose pages did not arrive, is dropped:
  nobody was told it was written.
- A log over 4 MB and three times what it says is written anew beside the
  old one, which goes when the new one is on the disk.
- Pages that are on the disk too leave the memory when it gets short, for
  OS/2 programs' sake as well, before anything is swapped. More than 32 MB
  of changes are written out without being asked.
- On a full disk programs get "No space left on device"; deleting files in
  the container makes room again.

A container (`kernel/src/linux/saved.rs`) is there until `container rm`, also
after a restart or a power failure:

- `C12.CFG` has its settings, `C12.STA` whether it ran and how it ended,
  `C12.LOG` (and `C12.OLD`) the last 4 MB or more of its output, `C12.VOL` and
  `C12.001`... its own files, `C12V0.*` its first volume without a name. The
  settings are written last and deleted first: what has none was not finished
  and is deleted at the next start.
- After a restart only those with `--restart` run (below). `container ps -a` lists the containers,
  `container start` goes on with the files as they were. One that was running
  when the power failed shows `exited 255`.
- `--restart` says when a container starts by itself, as in Docker
  (`restart.rs`; a thread of the kernel does it, no program has to run):

  | Policy | After it ended | With the system |
  |---|---|---|
  | `no` | no | no |
  | `on-failure[:TIMES]` | if its exit code is not 0, TIMES at most | no |
  | `always` | yes, unless `stop` or `kill` ended it | yes, if it ever ran |
  | `unless-stopped` | the same | the same, unless it was stopped |

  Between two attempts are 0.1 seconds, then twice as long each time up to a
  minute; after a run of 10 seconds it is 0.1 again. `ps` shows `restarting`
  meanwhile, and `logs -f` and `wait` go on until it is really over.
- `container update --restart POLICY CONTAINER...` changes it for containers
  there are, running or not. It counts from the next time the container ends
  or the system starts: it starts nothing itself, and `no` also ends the
  attempts of one that is `restarting`. (`C<id>.STA` has the policy.)
- The system finds them in `\RS2\LINUX` on its own drive, or where
  `SET CONTAINER_ROOT=` in CONFIG.SYS says. (Set in a session only, they start
  with the first `container` command.) It waits up to 30 seconds for DHCP.
- DosShutdown sends running containers their stop signal and waits up to 8
  seconds before it kills them.
- A container needs the unpacked image it was made from: `rmi`, and `volume
  rm` for its volumes, are refused while it exists.

Put the directory on HPFS or JFS and give it room (`SET CONTAINER_ROOT=E:\LINUX`):
a PostgreSQL image takes about 110 MB packed and 300 MB unpacked. Volumes from
before 2026-12-30's change (a single `.VOL` file) are not read; none were in a
release.

### Network

A container uses rs2's own TCP/IP stack and addresses (Docker's
`--network host`). `-p 8080:80` makes the container's `bind` to port 80 take
port 8080. Unix domain sockets are inside the container. IPv6 is refused
(EAFNOSUPPORT), which programs take as "not there".

### The `CONTAINER` command

`CONTAINE.EXE` (`userland-std/container`) is rs2's own program with Docker's
subcommands and options. FAT drives have only 8.3 names, so the file's is
short; rs2's CMD cuts a longer name to eight letters when it finds no such
program, as DOS does, and `container` works. (From IBM's CMD.EXE, or for
DosExecPgm, it is `CONTAINE`.) It gets images from a registry over HTTPS, checks every digest,
keeps the layers in `\RS2\LINUX` (or `CONTAINER_ROOT`), and has the kernel do the rest through
one call, `Rs2Linux` (RS2API 740). The real Docker daemon does not run: it
needs cgroups, namespaces, overlayfs and netfilter from the kernel.

```
container run hello-world
container run -it alpine sh
container run -d --restart always --name pg -p 5432:5432 ^
           -e POSTGRES_PASSWORD=secret ^
           -v pgdata:/var/lib/postgresql postgres:18-alpine
container exec -it pg psql -U postgres
```

(PostgreSQL 17 and older keep their data in `/var/lib/postgresql/data`: name
that directory with `-v`.)

`run`, `create`, `start`, `stop`, `kill`, `rm`, `exec`, `ps`, `logs`, `wait`,
`top`, `cp`, `pull`, `images`, `rmi` and `volume ls/rm` exist. A program started with `exec` has the container's variables, directory and
user if none are given. `-it` gives the
program this session as its terminal, with TELNET's emulation; Ctrl+P Ctrl+Q
leaves it running. `container trace 2` writes system calls rs2 does not have to
the log, `container trace 1` every call.

### The Containers window

`PMCONT.EXE` (`userland/pmcont`) is the same in a window: "Containers" in the
Utilities folder (PM.md). It asks the kernel for the containers every second
or so (`Rs2Linux` 9; 25 gives a container's restart policy and volumes) and
runs `CONTAINE.EXE` for everything it changes, so both always agree. Two
things in the command are for it:

- `container list` writes the images and volumes for programs, a line each
  with tabs: `image`, name, ID, bytes, ports, directories it keeps data in;
  `volume`, name, bytes; `end`.
- `container --window ...` keeps the session's window open at the end of
  `run` and after an error, until Enter.

## What works

Tested in QEMU (`tests/container`, 2026-12-30). Apart from `hello-world` the
images were Docker Hub's, from a registry on the host:

- `hello-world`, pulled from Docker Hub inside the VM.
- `alpine`: the shell, its jobs, pipes and tools; `vi` on `-it`.
- `postgres:17-alpine` (17.12) and `postgres:18-alpine` (18.7): initdb,
  queries, parallel query, pgbench with 8 clients, VACUUM FULL, stop and
  start, SCRAM logins from outside the VM (`run.sh`). No system call was
  missing.
- Power failures: QEMU killed while rows are added; every confirmed row was
  there each time (`crash.sh`), also when the volume's log was being written
  anew (`churn.sh`).
- Containers after two power failures and a shutdown: settings, files, output,
  exit codes, unnamed volumes; on HPFS and FAT (`keep.sh`). PostgreSQL 18 in
  a container's own files, started again after each power failure
  (`OWN=own crash.sh`): no confirmed row was lost.
- `--restart`: each policy through failures, `stop`, two power failures and a
  shutdown (`again.sh`); changed with `update`, with a power failure right
  after it (`update.sh`); `rm -f` and `stop` while the system starts them
  (`race.sh`). PostgreSQL 18 with `always` answered from outside after
  each power failure without a command, with every confirmed row
  (`OWN=auto crash.sh`).
- 800 MB on a volume and as much in a container's own files, on a machine
  with 512 MB; a disk that gets full (`big.sh`). PostgreSQL 17 runs with
  512 MB too. The drive was HPFS, for `big.sh` also FAT32; JFS is untested.

- The Containers window (2027-01-01): `PMCONT /SELFTEST`, and by mouse and
  keyboard with `alpine` and `postgres:18-alpine`: fetching, breaking it off,
  making (also with wrong values), terminal, output, details, start, stop,
  restart policy, removing.

## What is not there

- Other images are untested; expect missing system calls.
- Images are `linux/amd64` only.
- OS/2 directories as volumes (`-v C:\DATA:/data`), `docker build`,
  networks, Compose, `update` for anything but `--restart`, the Docker API socket.
- IPv6, `io_uring` (PostgreSQL 18 uses it only if told to), limits on
  memory and processor time.

## Security

A container is not a strong boundary. Its programs reach the kernel only
through these calls and see only their own files and processes, but this
code is new, there are no limits on memory or processor time yet, and the
network is the machine's. Run images you trust.
