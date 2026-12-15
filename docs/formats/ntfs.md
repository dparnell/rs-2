# NTFS

rs2 reads NTFS, the file system of Windows NT and its successors, so
that OS/2 programs can read a Windows partition on a dual-boot machine or
an external disk. It does not write it: every change fails with
ERROR_WRITE_PROTECT (SYS0019).

The reader is `crates/ntfs` (no_std), used by the kernel driver
`kernel/src/fs/ntfsfs.rs`. It was written from published descriptions
of the on-disk format; no code of ntfs-3g or of the Linux drivers was
used. Its tests read an image that Linux's ntfs-3g made (see "Tests").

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

Times are NT FILETIMEs: 100 ns units since 1601, in UTC. rs2 keeps local
time and has no time zone setting, so they are shown as they are.

## Tests

`cargo test -p ntfs` (5 tests) reads `testdata/linux.img.gz`, a 16 MB
volume ntfs-3g made in an Alpine Linux VM (`testdata/mklinux.sh`): long,
Unicode and hidden names with their DOS names, nested directories, a
directory of 150 long names (index blocks), fragmented files, a sparse
file, a file ntfs-3g compressed (LZNT1), a file with extended
attributes, and a file with 21 hard links (whose names make it need an
attribute list). One test makes a file look encrypted and checks it is
refused; one checks LZNT1 chunks by hand.

In QEMU (`cargo xtask run --virtio-disk ntfs.img`): DIR (no DOS names or
metafiles), TYPE, COPY of the compressed and the fragmented file to C:
and COMP with no differences, VOL; a write gets SYS0019.

## Limits

Read-only. Names translate through code page 850: a character it lacks
(say `€`) shows as `_`, and the file cannot be opened by that name.
Named streams are not shown. Reparse points (symbolic links, junctions,
deduplicated files) are not followed.
