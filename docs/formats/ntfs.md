# NTFS

rs2 reads and writes NTFS, the file system of Windows NT and its
successors, so that OS/2 programs can use a Windows partition on a
dual-boot machine or an external disk. What it does not change and the
volumes it leaves read-only are under "Writing".

The code is `crates/ntfs` (no_std), used by the kernel driver
`kernel/src/fs/ntfsfs.rs`. It was written from published descriptions
of the on-disk format; no code of ntfs-3g or of the Linux drivers was
used. Its tests use an image that Linux's ntfs-3g made, and the images
it writes are checked with ntfs-3g's tools and Linux's ntfs3 driver (see
"Tests").

The kernel calls the file system `NTFS` in DosQueryFSAttach. It is tried
on MBR partitions of type 0x07 (after HPFS and exFAT, which share the
type), on GPT basic data partitions and on unpartitioned disks.

All integers are little-endian.

## Boot sector

| Offset | Size | Field |
|-------:|-----:|-------|
| 3 | 8 | `NTFS    ` |
| 11 | 2 | bytes per sector |
| 13 | 1 | sectors per cluster (values above 0x80 are `2^(256-n)`) |
| 40 | 8 | total sectors |
| 48 | 8 | cluster of $MFT |
| 56 | 8 | cluster of $MFTMirr |
| 64 | 1 | MFT record size: clusters, or `2^-n` bytes if negative |
| 68 | 1 | index block size, the same way |
| 72 | 8 | volume serial (its low 32 bits are the OS/2 serial) |

## MFT records

Every file is one or more records of the **master file table** ($MFT,
record 0), normally 1 KB each, starting `FILE`. A record is protected by
an **update sequence**: the last two bytes of each 512-byte stride hold
the sequence number, and the real bytes are kept in the update sequence
array (offset at record offset 4, count at 6); the reader checks and
puts them back before using the record (a mismatch is a torn write: the
record is corrupt).

| Offset | Size | Field |
|-------:|-----:|-------|
| 0 | 4 | `FILE` |
| 4 | 2 | update sequence offset |
| 6 | 2 | update sequence count (strides + 1) |
| 16 | 2 | sequence number |
| 20 | 2 | first attribute offset |
| 22 | 2 | flags: 1 in use, 2 directory |
| 32 | 8 | base record (0 in a base record; extension records point at theirs) |

Records 0-23 are the metafiles ($MFT, $MFTMirr, $LogFile, $Volume,
$AttrDef, the root directory (5), $Bitmap, $Boot, $BadClus, $Secure,
$UpCase, $Extend, reserved). They are never listed.

## Attributes

A record is a list of attributes up to type 0xFFFFFFFF. Each has a type,
a length, a resident flag, a name (for named streams and indexes) and
flags (0x0001 compressed, 0x4000 encrypted, 0x8000 sparse).

**Resident** attributes hold their value in the record. **Non-resident**
ones hold a **runlist**: a series of runs, each a header byte (low
nibble: size of the length field, high nibble: size of the offset
field), the run length in clusters and the run's start as a signed
offset from the previous run's. An offset field of size 0 is a sparse
run (zeros, no clusters). The attribute also gives its allocated size,
real size and **initialized size**; bytes past the initialized size read
as zeros.

| Type | Attribute | Used for |
|-----:|-----------|----------|
| 0x10 | $STANDARD_INFORMATION | times (created, modified, accessed), DOS attributes |
| 0x20 | $ATTRIBUTE_LIST | where the attributes of a file too big for one record are |
| 0x30 | $FILE_NAME | name, namespace, parent (also the key of directory indexes) |
| 0x60 | $VOLUME_NAME | the volume label ($Volume) |
| 0x80 | $DATA | the file's contents (unnamed stream) |
| 0x90 | $INDEX_ROOT | a directory's B-tree root |
| 0xA0 | $INDEX_ALLOCATION | its index blocks |
| 0xD0 | $EA_INFORMATION | sizes of the extended attributes |
| 0xE0 | $EA | the extended attributes themselves |

A file with many attributes or a very fragmented one keeps them in
**extension records**, listed by an $ATTRIBUTE_LIST in the base record
(each entry: type, name, starting VCN, record number). The reader
gathers a file's attributes from all its records, joining a
non-resident attribute's pieces by their starting VCN. The MFT itself
is found that way too: its own record is read first from the boot
sector's cluster and its $DATA may be in pieces.

## Names

A $FILE_NAME carries a namespace: 0 POSIX, 1 Win32, 2 DOS, 3 Win32 and
DOS. A file with a long name that is not a valid 8.3 name has a second,
DOS-namespace name; those are not listed (as Windows does not list
them), but a lookup by the short name finds the file. Names are UTF-16
and compare case-insensitively through the volume's $UpCase table
(record 10, 65536 entries).

## Directories

A directory is a B-tree of $FILE_NAME keys ($I30). The root is in
$INDEX_ROOT (resident: an index header at offset 16 with the first entry
offset, the used size and a flag "has children"); further nodes are
index blocks (`INDX`, with their own update sequence, the header at
offset 24) in $INDEX_ALLOCATION, addressed by VCN: in clusters if the
block size is at least a cluster, else in 512-byte units. Each entry
has the file's MFT reference, its key, flags (1 has a subnode, 2 last
entry) and the subnode's VCN in its last 8 bytes. A lookup walks down
comparing with the up-case table; a listing walks the whole tree in
order.

## Compressed and sparse files

A $DATA with the compressed flag is in **compression units** of 16
clusters. A unit whose runs cover all 16 clusters is stored as is; one
with fewer clusters followed by a sparse run is compressed with
**LZNT1** (as in [MS-XCA]): 4 KB chunks, each with a 2-byte header (bit
15 compressed, low 12 bits the chunk's size minus 3), then groups of a
flag byte and 8 tokens, a literal byte or a 2-byte back-reference whose
split between offset and length bits depends on how far into the chunk
it is. A unit that is all sparse reads as zeros. Sparse files are plain
runlists with sparse runs.

**Encrypted** files (EFS) cannot be read without the user's keys: they
are listed, but opening one fails with ERROR_ACCESS_DENIED.

## Extended attributes

NTFS keeps OS/2-style extended attributes in $EA (written by the NT OS/2
subsystem, by Windows' NtSetEaFile, or by ntfs-3g's `system.ntfs_ea`):
a list of entries, each the offset of the next, flags, name length,
value length, the name (upper case, NUL-terminated) and the value. rs2
shows them as the file's EAs (DosQueryPathInfo level 3/4, DosEnumAttribute,
EAUTIL), with $EA_INFORMATION's size as the file's EA size.

## Times

Times are NT FILETIMEs: 100 ns units since 1601, in UTC. rs2
shows and sets them in local time by the system's time zone
(docs/ARCHITECTURE.md "Time zone"); without one they are shown as they
are.

## Writing

`Volume::enable_write` opens a volume for writing only if Windows left it
in a state that is safe to change. Otherwise the volume stays read-only,
and the kernel prints why when it mounts it (`ntfs: "LABEL" is read-only:
...`). Changes then fail with ERROR_WRITE_PROTECT (SYS0019). It stays
read-only when:
- $VOLUME_INFORMATION has a version other than 3.x, or VOLUME_IS_DIRTY set;
- $LogFile is in use: the newer of its two restart pages ("RSTR" or
  "CHKD") has clients in use and lacks RESTART_VOLUME_IS_CLEAN, as after a
  crash or Windows 8+ "fast startup". A log that is all 0xFF is clean;
- hiberfil.sys in the root starts with "hibr" (Windows is hibernated).

rs2 keeps no journal. The first change of a mount fills $LogFile with
0xFF, which Windows reads as an empty log and starts afresh (ntfs-3g does
the same). It then sets VOLUME_IS_DIRTY. DosShutdown clears the flag, so
Windows only runs CHKDSK on a volume rs2 did not shut down.

Records are written with new update sequence numbers. Records 0-3 go to
$MFTMirr as well. Clusters come from $Bitmap, searched from just after
the file's last cluster so growing files stay together. New files get a
record from $MFT's $BITMAP from record 64 up (below that is kept for the
system, as ntfs-3g and Windows do). When none is free, the MFT grows by
64 records: the clusters after it are added to its runlist, and the new
records are formatted. A freed record's sequence number moves on, so old
file references to it no longer match.

A new file has $STANDARD_INFORMATION (72 bytes, with the security id of
its directory, so it gets the directory's access rights), one
$FILE_NAME and an empty resident $DATA. A new directory has an empty
$I30 $INDEX_ROOT instead of $DATA. A name that is a valid upper-case 8.3
name goes in the Win32-and-DOS namespace; any other goes in POSIX, as
ntfs-3g and Linux's ntfs3 do. It must not be Win32: that promises a DOS
name beside it, which rs2 does not make, and ntfs-3g cannot delete a file
whose DOS name is missing. Names Windows refuses (`\ / : * ? " < > |`, control characters, a trailing dot or
space) give ERROR_FILENAME_EXCED_RANGE.

Data stays resident in the record while it fits, then moves to clusters.
A write past the end zeroes the gap up to it on disk, because data past
the valid data length (initialized size) reads as zeros, and so must
everything below it. Writing into a sparse file's hole allocates
clusters there and keeps the file sparse. A file shrinks by freeing its
clusters past the new end. Times and sizes go into the record as the
file changes; the copies in the directory's index entry are brought up to
date when the file is closed (Windows also updates these lazily). The
copies in $FILE_NAME change only when the file is renamed, as on Windows.

Compressed files are written compressed. A write reads each compression
unit it touches (16 clusters), changes it and stores it again in one of
three ways:
- compressed with LZNT1, in fewer clusters than the unit, with the rest
  of the unit a sparse run;
- as it is, in all 16 clusters, when compressing saves no cluster;
- not at all (a sparse run) when the unit is all zeros.

Units past the initialized size that the write skips over are zeroed the
same way. The compressor (`lznt1::compress`) was written from Microsoft's
MS-XCA description. It uses hash chains over 3-byte sequences, and keeps a
chunk as it is when compressing makes it no smaller. Truncating and
growing keep whole units. The old clusters of a unit are freed only after
the record has been written. A new file in a compressed directory is
compressed, and a new directory there is marked compressed, as on
Windows. As on Windows, this only applies to clusters of 4 KB or less.
Every small write recompresses a 64 KB unit, so many small writes to a
compressed file are slower than to a plain one.

Directories are changed as B-trees. An entry is added at a leaf. A node
that is too full splits around its middle entry, which moves up into the
parent. When the root no longer fits in its record, its entries move into
a new INDX block and the root keeps a single entry that points to it.
$INDEX_ALLOCATION and the $I30 $BITMAP grow as blocks are needed.
Removing from a leaf that keeps other entries is done in place. Any
other removal (an entry in an inner node, or a leaf left empty) builds
the directory's tree again from its sorted entries.

Deleting a file removes the name it was found by from the directory,
together with its DOS name if it has one. When no names remain, the
file's clusters and records are freed, and its entries in $Extend's
$ObjId ($O) and $Reparse ($R) indexes are removed. Rename and move add
the new name first, then remove the old one. A directory cannot be moved
into itself. Extended attributes are written as $EA entries (names upper
case, each entry padded to 4 bytes) with $EA_INFORMATION: the packed size
as OS/2 counts it, the number of NEED_EA entries, and $EA's size. The
label is $VOLUME_NAME in record 3.

A file's base record and its extension records are loaded, changed in
memory and written together (`filerec.rs`):
- An attribute that grows stays in its record if it fits. If not, it goes
  to another of the file's records with room, or to a new one.
- A runlist too long for one record is split into extents over several.
- The attribute list is then built anew, sorted by type, name and first
  VCN. It is resident while it fits in the base record, else in clusters.
  If the base record has no room even for that, its largest attributes
  move out ($STANDARD_INFORMATION never, an index root last).
- Once everything fits in the base record again with 64 bytes to spare, it
  moves back there, the extension records are freed and the list goes.

Extension records are written before the base record that names them, and
freed after it.

Encrypted files are not changed (ERROR_ACCESS_DENIED). The MFT's own
runlist may go on in extension records it already has, but gets no new
ones: an MFT fragmented beyond that (well over a hundred pieces) cannot grow, and
creating a file then gives ERROR_DISK_FULL. Quotas ($Quota) and the
change journal ($UsnJrnl) are not updated; Windows tolerates both, as it
does after ntfs-3g.

## Tests

`cargo test -p ntfs` (16 tests) reads `testdata/linux.img.gz`, a 16 MB
volume ntfs-3g made in an Alpine Linux VM (`testdata/mklinux.sh`): long,
Unicode and hidden names with their DOS names, nested directories, a
directory of 150 long names (index blocks), fragmented files, a sparse
file, a file ntfs-3g compressed (LZNT1), a file with extended
attributes, and a file with 21 hard links (whose names make it need an
attribute list). One test makes a file look encrypted and checks it is
refused; one checks LZNT1 chunks by hand.

The writing tests (`tests_write.rs`) change that image. Each scenario
ends with a check of the whole volume: every cluster the records use is
set in $Bitmap and every set bit is used; every record in use is set in
the MFT bitmap; and every directory's B-tree is checked for key order,
leaves all at one depth, file references whose sequence numbers match,
and files that carry the name. An attribute list must name every
attribute of the file's records exactly once, in order, and every
extension record in use must be in its file's list. A Win32 name must
have its DOS name.
- Write: a new file growing out of its record in odd-sized pieces, a write
  past the end, an overwrite of ntfs-3g's data, cutting and growing, a
  write into a sparse hole.
- Many files: 600 files with long names in a new directory and 100 more
  in an existing one. This splits nodes over several levels and grows the
  MFT. Then every other file is deleted (deletes from inner nodes rebuild
  the tree), the rest are deleted, and RD.
- Rename, attributes, EAs, label: moves between directories, a
  case-only rename, renames that must fail, a Win32 name deleted with its
  DOS name, READONLY and HIDDEN, EAs resident and then too big for the
  record, and the label.
- Compressed files: writes into ntfs-3g's compressed file (in the
  middle, across a unit boundary, and past the end with a gap), cut and
  grown again, all checked against a model. New files in the compressed
  directory, both compressible and random data (stored as it is). Then an
  LZNT1 round trip on text, noise, mixed data, runs and zeros.
- Attribute lists:
  - the file with 21 hard links is written, cut, grown and renamed, then
    its names are deleted one by one until the list is gone;
  - a file written one cluster at a time in turn with another (1000 runs,
    its $DATA in 4 extents) and a compressed one get 400 random writes and
    size changes against a model;
  - a file and a directory get 80 named streams each, so that their lists
    go into clusters, and the directory then 200 files;
  - the disk fills up while runlists spill.
- Dirty flag: the volume stays dirty until `mark_clean`, and another
  mount of it in between stays read-only.

With `NTFS_OUT=dir` the tests keep their images. In the Alpine VM, on
every image, `ntfsfix -n` and `ntfsresize -i -f` (its consistency check
and cluster accounting) find nothing wrong. Both ntfs-3g and the kernel's
ntfs3 driver list and read everything back with the same contents: the
600-file tree, md5s of the written files, attributes, EAs and the label.
ntfs-3g also writes into and deletes the files rs2 made, the fragmented
and the many-streamed ones included, and the volumes stay consistent.
Windows CHKDSK has not been run on rs2's images.

In QEMU, a REXX script on the NTFS disk runs the following, logging to a
file on the same disk:
- MD, then XCOPY of 107 EXEs. The 102 that have a host original to
  compare with match it byte for byte; the other 5 were not compared.
- COPY to C: and back into the directory with long names, REN, TYPE,
  DEL, MD/RD and LABEL.
- SysPutEA and SysGetEA.
- CACHETEST MODEL: 3000 rounds of random reads and writes against a copy
  in memory, with no failures.
- CACHETEST SHUTDOWN.

A second run does the same in the compressed directory: CACHETEST MODEL
(3000 rounds, no failures), then COPY of a 300 KB file (76 KB on disk)
and XCOPY of the 107 EXEs, all compressed. ntfs-3g and ntfs3 both
decompress them to the same bytes as the originals.

A third run uses three of the unit tests' images, whose files have
attribute lists: CACHETEST MODEL in the directory whose list is in
clusters (3000 rounds, no failures), then REXX CHAROUT into and past the
end of the file in 4 extents and into the fragmented compressed file,
COPY, SysPutEA, REN, and DEL of 10 of the hard links. The contents match
what the same changes give on the host.

From Linux after each run, the volumes are clean (flags 0) and
consistent, and read back the same.

Reading in QEMU (`cargo xtask run --virtio-disk ntfs.img`): DIR (no DOS
names or metafiles), TYPE, COPY of the compressed and the fragmented file
to C: and COMP with no differences, VOL.

## Limits

See "Writing" for what is not changed. Names translate through code page
850: a character it lacks (say `€`) shows as `_`, and the file cannot be
opened by that name.
Named streams are not shown. Reparse points (symbolic links, junctions,
deduplicated files) are not followed.
