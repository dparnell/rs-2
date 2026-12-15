# Host folders: virtio-9p and virtio-fs

Under QEMU (and other KVM hosts), a folder of the host machine can be
shared with rs2 and appears as a drive letter. Two paravirtual devices
carry such folders, and rs2 drives both:

| | virtio-9p | virtio-fs |
|-|-----------|-----------|
| Protocol | 9P2000.L | FUSE (7.31) |
| Server | QEMU itself (`-virtfs`, `-fsdev local`) | virtiofsd, a separate process (vhost-user-fs) |
| Hosts | Linux, macOS, Windows builds of QEMU | Linux only |
| Device | type 9 (1af4:1049, transitional 1af4:1009) | type 26 (1af4:105a) |
| rs2 code | `crates/ninep`, `kernel/src/drivers/virtio/p9.rs` | `crates/fuse`, `kernel/src/drivers/virtio/vfs.rs` |
| DosQueryFSAttach | `9P` | `VIRTIOFS` |

Both protocols name files and directories by path components, so one
file system sits on top of either: `kernel/src/fs/hostfs.rs`, with the
transport behind a small trait (`Host`: lookup, forget, getattr,
readdir, open, create, read, write, fsync, release, mkdir, remove,
rename, setattr, statfs; errors are Linux errno values).

The drivers are built into the kernel, on its virtio transport, like the
virtio disk drivers: the DDK has no file system class (see MODULES.md).
Host folders get the drive letters after the disks and CD drives. The
volume label is the device's **mount tag**.

## Running

```bash
cargo xtask run --virtfs work/share
```

```bash
cargo xtask run --virtfs ~/src,src --virtiofs /srv/data,data
```

`--virtfs DIR[,TAG]` adds `-fsdev local,path=DIR,security_model=none`
and a `virtio-9p-pci` device. `--virtiofs DIR[,TAG]` starts virtiofsd
(`--cache=never --sandbox=none`) on a socket in the run directory, adds a
`vhost-user-fs-pci` device and backs guest memory with a shared memfd,
which vhost-user needs. Without a tag the folders are `host0`, `host1`...

QEMU on macOS has no vhost-user-fs device and virtiofsd is Linux-only, so
on a Mac only `--virtfs` works; xtask says so. virtio-fs was tested with
QEMU 11.1 and virtiofsd 1.13 inside an Alpine Linux VM (see "Tests").

## How it behaves

**Lookups.** A path is resolved one component at a time from the root.
Each component is looked up as given first, then case-insensitively in
a listing of its directory, so `TYPE F:\README.TXT` finds `readme.txt`
on a Linux host. A new file or directory keeps the case it was given;
creating a name that exists in another case fails (FILE_EXISTS), as on
any OS/2 volume.

**Names** are UTF-8 on the host and code page 850 in rs2
(`fs::unicode`): a character the code page lacks shows as `_`, and such
a file cannot be opened by that name.

**Attributes.** Directories are DIRECTORY; files are ARCHIVED, and
READONLY when the owner has no write permission (setting or clearing
READONLY changes the owner's write bit). Names starting with `.` are HIDDEN. Setting SYSTEM or
HIDDEN does nothing.

**Times** are the host's, in UTC, shown in local time by the system's
time zone (docs/ARCHITECTURE.md "Time zone"; without one, as they are). Modification and access times can be set (Tsetattr / FUSE
SETATTR); the creation time cannot.

**No extended attributes.** Both protocols could carry them (as host
xattrs), but host folders usually live on file systems that would keep
them in ways other host programs do not expect. Writing EAs fails with
ERROR_EAS_NOT_SUPPORTED (as on network drives); COPY and XCOPY copy
files without them.

**Nothing is cached.** The host can change the folder at any time, so
every call goes to the device (the path cache above local volumes is not
used either). Files are opened read-write when the host allows it,
else read-only.

**Space.** VOL and DIR show the host file system's free space (statfs).

## virtio-9p

The device's configuration holds the mount tag (a 16-bit length, then
the bytes). One request queue; each request is one descriptor holding
the T-message and one with room for the R-message (`msize`, negotiated
in Tversion: rs2 offers 132 KB, so a read or write moves up to 128 KB).

Messages used: Tversion, Tattach, Twalk (one name at a time, or none to
clone a fid), Tgetattr, Tlopen, Tlcreate, Tread, Twrite, Treaddir,
Tmkdir, Tunlinkat, Trenameat, Tsetattr, Tfsync, Tstatfs, Tclunk.
Errors come back as Rlerror with a Linux errno, whatever the host (QEMU
translates). A node is a fid; an open file keeps the fid it walked to.

## virtio-fs

The device's configuration holds the tag (36 bytes) and the number of
request queues. Queue 0 is the high-priority queue (set up, not used),
queue 1 the first request queue; all requests go there, FORGET
included. A request is the `fuse_in_header` and its arguments in one
descriptor and room for the `fuse_out_header` and the results in
another. A node is a FUSE node ID (the root is 1); lookups are given
back with FORGET.

**Reply room.** virtiofsd reads a file into the whole reply buffer
offered, whatever size the READ asked for, and fails the request with
EIO if that is more than asked. So each request offers exactly the room
its reply can need: 16 + size for READ and READDIR, a few hundred bytes
for the rest.

The DAX window (shared memory for mapping files) is not used.

## Tests

`cargo test -p ninep` and `cargo test -p fuse` run the clients against
small in-memory servers: listing, reading across many messages,
creating, writing past one message, renaming, deleting, `ENOTEMPTY`,
`EEXIST`, and (9P) that every fid is clunked.

In QEMU on macOS (`cargo xtask run --virtfs work/share9p`): DIR, TYPE
(case-insensitive), COPY of a 300 KB file to C: and back (md5 equal),
XCOPY of 107 programs to the folder (all identical on the host), MD, RD
(RD of a non-empty directory refused), REN, DEL, VOL.

virtio-fs in QEMU 11.1 with virtiofsd 1.13, both inside an Alpine Linux
VM (aarch64, HVF) running x86-64 QEMU under TCG, booting an rs2 ISO whose
`init` runs a batch file from the shared folder: the same commands, with
the results checked on the Linux side.
