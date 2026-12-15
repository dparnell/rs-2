# exFAT

exFAT is the file system of SDXC cards and of most USB sticks and
external disks over 32 GB. rs2 reads and writes it, formats it
(`FORMAT d: /FS:EXFAT`) and checks it (`CHKDSK d: [/F]`).

The code is `crates/exfat` (no_std), shared by the kernel driver
(`kernel/src/fs/exfatfs.rs`), FORMAT and CHKDSK (`userland/utils`). It
was written from Microsoft's published *exFAT file system specification*;
no other implementation's code was used. Its tests read and write an
image Linux's exfatprogs made, and images it made itself were checked
with Linux's `fsck.exfat` (see "Tests").

The kernel calls the file system `EXFAT` in DosQueryFSAttach. It is
tried after FAT and HPFS on MBR partitions of type 0x07 (shared with HPFS
and NTFS) and of the FAT types (0x0B, 0x0C, 0x0E: exFAT sticks are often
labelled FAT), on GPT basic data partitions and on unpartitioned disks.
`mkfs.exfat` writes an MBR with one type 0x07 entry starting at sector 0
on a disk it formats whole; that works too.

All integers are little-endian.

## Volume layout

| Region | Where | What |
|--------|-------|------|
| Main boot region | sectors 0-11 | boot sector, 8 extended boot sectors, OEM parameters, reserved, checksum sector |
| Backup boot region | sectors 12-23 | a copy |
| FAT region | FatOffset | one FAT (two with TexFAT) |
| Cluster heap | ClusterHeapOffset | clusters 2 .. ClusterCount+1 |

The boot sector (sector 0):

| Offset | Size | Field |
|-------:|-----:|-------|
| 0 | 3 | jump `EB 76 90` |
| 3 | 8 | `EXFAT   ` |
| 11 | 53 | zero (where a FAT BPB would be) |
| 64 | 8 | PartitionOffset (sectors before the volume) |
| 72 | 8 | VolumeLength (sectors) |
| 80 | 4 | FatOffset (sectors) |
| 84 | 4 | FatLength (sectors) |
| 88 | 4 | ClusterHeapOffset (sectors) |
| 92 | 4 | ClusterCount |
| 96 | 4 | FirstClusterOfRootDirectory |
| 100 | 4 | VolumeSerialNumber (the OS/2 serial) |
| 104 | 2 | FileSystemRevision (1.00) |
| 106 | 2 | VolumeFlags: 1 ActiveFat, 2 VolumeDirty, 4 MediaFailure |
| 108 | 1 | BytesPerSectorShift (9-12) |
| 109 | 1 | SectorsPerClusterShift (cluster up to 32 MB) |
| 110 | 1 | NumberOfFats (1, or 2 for TexFAT) |
| 112 | 1 | PercentInUse (0xFF: not known) |
| 510 | 2 | `55 AA` |

**Boot checksum.** Sector 11 of each boot region is filled with one
32-bit value repeated: over the bytes of sectors 0-10, `sum =
sum.rotate_right(1) + byte`, skipping VolumeFlags (106, 107) and
PercentInUse (112), so that those can change without rewriting it.

**Dirty flag.** rs2 sets VolumeDirty at its first change to a volume and
clears it at DosShutdown (and after CHKDSK /F). A volume found dirty at
mount time is marked for CHKDSK, like JFS and HPFS volumes. Volumes with
two FATs (TexFAT) are mounted read-only.

## FAT and allocation bitmap

The FAT has a 32-bit entry per cluster: the next cluster of a chain,
0xFFFFFFFF at its end, 0xFFFFFFF7 a bad cluster. Entries 0 and 1 are
`F8FFFFFF`, `FFFFFFFF`.

Whether a cluster is in use is said by the **allocation bitmap** (a
file in the root directory, one bit per cluster from cluster 2), not by
the FAT: a file whose clusters are contiguous may set **NoFatChain** in
its stream extension and then has no FAT entries at all. rs2 allocates
contiguous runs when it can and keeps such files chain-less; a file that
grows past its run gets a FAT chain written for all its clusters (the
flag goes). The FAT is cached by sector and written back at the end of
each call, with the changed pieces of the bitmap.

## Directories

A directory is an array of 32-byte entries; byte 0 is the type (bit 7
"in use"; 0x00 ends the directory). A file or directory is an **entry
set** of consecutive entries:

| Type | Entry |
|-----:|-------|
| 0x85 | File: SecondaryCount, SetChecksum, FileAttributes, created / modified / accessed timestamps with 10 ms increments and UTC offsets |
| 0xC0 | Stream extension: GeneralSecondaryFlags (1 AllocationPossible, 2 NoFatChain), NameLength, NameHash, ValidDataLength, FirstCluster, DataLength |
| 0xC1 | File name: 15 UTF-16 code units (as many entries as the name needs, up to 17 for 255 characters) |

**SetChecksum** (file entry offset 2) covers every byte of the set except
itself, with the same rotate-and-add as the boot checksum, 16 bits wide.
**NameHash** is the same 16-bit sum over the up-cased name, two bytes a
code unit. A lookup compares the hash first, then the up-cased names.

**ValidDataLength** is how much of the file has been written; reads past
it return zeros without reading the disk. rs2 zero-fills the gap when a
write starts past it.

**Timestamps** are a DOS date (high 16 bits) and time (low 16 bits) in
local time, and a byte with that local time's offset from UTC: bit 7 set
when it is known, bits 0-6 a signed count of quarter hours east. rs2
writes its time zone's offset (docs/ARCHITECTURE.md "Time zone") and
converts times another system stored with an offset. Without a time zone
it writes none and shows the times as stored.

The root directory has no set of its own. It holds three special
entries: the **volume label** (0x83, up to 11 UTF-16 characters), the
**allocation bitmap** (0x81) and the **up-case table** (0x82, with the
table's checksum). Deleting clears bit 7 of each entry of the set; new
sets go into the first run of free entries that fits, and a full
directory grows by a cluster (zeroed).

## Up-case table

Names keep their case but compare case-insensitively through the
volume's up-case table: 65536 UTF-16 code units, stored compressed (a
run of characters that map to themselves is `FFFF count`). FORMAT writes
a table made from Unicode's simple upper-case mappings, for the
characters whose lower-case form maps back (so that `µ` and the like are
left alone). It is close to, but not the same as, the table Windows and
exfatprogs write: they leave about 330 characters of newer Unicode
versions out. Every volume carries its own table and is compared by it,
so this only matters for names using those characters.

## FORMAT and CHKDSK

`FORMAT d: /FS:EXFAT [/V:label]` lays out the volume as above: one FAT,
then the bitmap, the up-case table and the root directory as the first
clusters of the heap. The cluster size is 4 KB up to 256 MB, 32 KB up to
32 GB, 128 KB above (the sizes Windows picks); volumes under 1 MB are
refused.

`CHKDSK d:` walks the tree from the root and checks each entry set (its
checksum, layout, name hash, sizes and cluster chain) and then compares
the clusters owned with the bitmap: lost clusters (marked but not owned)
and clusters owned twice or not marked are reported. `CHKDSK d: /F`
rewrites bad checksums and name hashes, drops sets that make no sense,
rebuilds the bitmap from what is owned and marks the volume clean.

## Tests

`cargo test -p exfat` (6 tests):

- `testdata/linux.img.gz`: a 16 MB volume made in an Alpine Linux VM with
  `mkfs.exfat` and the Linux exFAT driver (`testdata/mklinux.sh`): long
  and Unicode names, a contiguous and a fragmented file, nested
  directories, a sparse file. Read back and checked against the contents
  the script wrote.
- Writes on that image (create, grow, shrink, rename across directories,
  delete), then the crate's own CHKDSK. With `EXFAT_OUT2=FILE` the result
  is saved; Linux's `fsck.exfat` found it clean.
- A volume formatted by the crate, filled (100 files, large files,
  directories), then checked; `EXFAT_OUT=FILE` saves it, and
  `fsck.exfat` found that clean too.
- Repair: a corrupted set checksum and bitmap, fixed by `repair`.
- Names: the up-case table compared with Linux's (differences printed).

In QEMU (`cargo xtask run --virtio-disk exfat.img`): DIR, TYPE, COPY both
ways, MD, VOL, FORMAT /FS:EXFAT and CHKDSK [/F], XCOPY of 107 files, with
`fsck.exfat` clean afterwards.

## Limits

Names translate through code page 850: a character it lacks shows as
`_` and such a file cannot be opened by that name (as on JFS). No
extended attributes (exFAT has none). TexFAT (two FATs) is read-only.
