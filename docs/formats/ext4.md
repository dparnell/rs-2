# ext2, ext3 and ext4 (Linux)

rs2 reads the Linux file systems ext2, ext3 and ext4, so that OS/2
programs can read a Linux partition on a dual-boot machine. It does not
write them: every change fails with ERROR_WRITE_PROTECT (SYS0019). JFS is
the format both systems can write (see [jfs.md](jfs.md)).

The reader is `crates/ext4` (no_std, used by the kernel driver
`kernel/src/fs/extfs.rs`). It was written from the published description
of the format (the Linux kernel's ext4 documentation and the e2fsprogs
headers' field lists); no GPL code was copied. Its tests read images that
Linux itself made (see "Tests").

The kernel calls the file system `EXT2`, `EXT3` (a journal) or `EXT4`
(extents, 64bit or flex_bg) in DosQueryFSAttach. It is tried after FAT,
HPFS and JFS on MBR partitions of type 0x83, GPT partitions of type Linux
file system data (`0FC63DAF-8483-4772-8E79-3D69D8477DE4`) or basic data,
LVM volumes with a letter, and unpartitioned disks.

All integers are little-endian, except in the journal (big-endian).

## Superblock

1024 bytes at byte 1024 of the volume, whatever the block size. The
fields read:

| Offset | Size | Field |
|-------:|-----:|-------|
| 0x00 | 4 | inodes count |
| 0x04 | 4 | blocks count (low 32 bits) |
| 0x0C | 4 | free blocks (low) |
| 0x14 | 4 | first data block (1 with 1 KB blocks, else 0) |
| 0x18 | 4 | log2(block size) - 10 |
| 0x20 | 4 | blocks per group |
| 0x28 | 4 | inodes per group |
| 0x38 | 2 | magic 0xEF53 |
| 0x3A | 2 | state (1 clean, 2 errors) |
| 0x4C | 4 | revision (0: 128-byte inodes, no features) |
| 0x58 | 2 | inode size |
| 0x5C | 4 | COMPAT features |
| 0x60 | 4 | INCOMPAT features |
| 0x64 | 4 | RO_COMPAT features |
| 0x68 | 16 | UUID (its first 4 bytes are the OS/2 volume serial) |
| 0x78 | 16 | volume label |
| 0xE0 | 4 | journal inode (normally 8) |
| 0xE4 | 4 | journal device (an external journal) |
| 0xFE | 2 | group descriptor size (64bit) |
| 0x104 | 4 | first meta block group (meta_bg) |
| 0x150 | 4 | blocks count (high, 64bit) |
| 0x158 | 4 | free blocks (high) |
| 0x24C | 8 | the two backup groups (sparse_super2) |

**Features.** INCOMPAT features change how the volume must be read; a
volume with one the reader does not know is not mounted (the console says
which). Known: FILETYPE 0x2, RECOVER 0x4, META_BG 0x10, EXTENTS 0x40,
64BIT 0x80, MMP 0x100 (ignored: rs2 does not write), FLEX_BG 0x200,
EA_INODE 0x400, CSUM_SEED 0x2000, LARGEDIR 0x4000, INLINE_DATA 0x8000,
ENCRYPT 0x10000 (encrypted files and directories are not listed) and
CASEFOLD 0x20000. Refused: COMPRESSION 0x1, JOURNAL_DEV 0x8 (a journal
device, no files), DIRDATA 0x1000 and any bit not assigned. RO_COMPAT
features only constrain writers and are ignored. Checksums
(metadata_csum, gdt_csum) are not verified.

## Block groups

Group `g` covers blocks `first_data_block + g * blocks_per_group` onwards.
Its descriptor (32 bytes, or `desc_size` with 64BIT) gives the inode
table's block at 0x08 (high 32 bits at 0x28 in 64-byte descriptors); the
bitmaps are not read.

Descriptors fill the blocks after the superblock (block 1 with 4 KB
blocks, 2 with 1 KB blocks). With META_BG, descriptor block `n` from
`first_meta_bg` on is instead in the first block of group
`n * (block_size / desc_size)`, after that group's superblock backup if it
has one. Groups with backups: 0 and 1 and the powers of 3, 5 and 7 with
sparse_super, every group without it, group 0 and the two named ones with
sparse_super2.

## Inodes

Inode `i` (from 1) is entry `(i - 1) % inodes_per_group` of the inode
table of group `(i - 1) / inodes_per_group`, `inode_size` bytes each. The
root directory is inode 2.

| Offset | Size | Field |
|-------:|-----:|-------|
| 0x00 | 2 | mode: type 0x4000 directory, 0x8000 file, 0xA000 symlink; others (devices, FIFOs, sockets) are not listed |
| 0x04 | 4 | size (low) |
| 0x08 | 4 | atime |
| 0x0C | 4 | ctime |
| 0x10 | 4 | mtime |
| 0x1C | 4 | 512-byte sectors used (fast symlinks have none) |
| 0x20 | 4 | flags: 0x800 encrypted, 0x1000 hashed directory, 0x80000 extents, 0x200000 EA inode, 0x10000000 inline data |
| 0x28 | 60 | i_block: block map, extent tree root, inline data or a symlink target |
| 0x68 | 4 | attribute block (low) |
| 0x6C | 4 | size (high) |
| 0x76 | 2 | attribute block (high) |
| 0x80 | 2 | extra inode size (the fields from 0x80 on that are used) |
| 0x84, 0x88, 0x8C | 4 each | ctime, mtime, atime extra: bits 0-1 extend the seconds past 2038 |
| 0x90 | 4 | crtime (creation), 0x94 its extra |

Times are seconds since 1970, UTC, shown in local time by the system's
time zone (docs/ARCHITECTURE.md "Time zone"). OS/2 is given crtime as the creation
time where the inode has one, else ctime. Files whose owner may not write
them (mode bit 0o200 clear) get FILE_READONLY, names starting with `.` get
FILE_HIDDEN.

## Where data is

**Block maps** (ext2, ext3): i_block holds 15 block numbers: 12 direct
blocks, then a single, a double and a triple indirect block, each holding
`block_size / 4` numbers. 0 is a hole (zeros), also for a whole missing
indirect block.

**Extents** (EXTENTS flag): i_block holds the root of a tree. Each node is
a 12-byte header (magic 0xF30A, entries, max entries, depth, generation)
and 12-byte entries. At depth 0 an entry is an extent: first logical block
(4), length (2; above 32768 it is an unwritten extent of length - 32768,
read as zeros), physical block high (2) and low (4). Above, an index
entry is the first logical block (4) and the child node's block, low (4)
and high (2). Blocks no extent covers are holes.

**Inline data** (INLINE_DATA flag): the first 60 bytes are in i_block, the
rest in the attribute `system.data` (index 7, name `data`).

**Symlinks** read as files holding their target. A target under 60 bytes
in an inode without extents, inline data or blocks is in i_block ("fast");
others are stored like file data.

## Directories

A directory's data is a sequence of entries: inode (4, 0 = unused), record
length (2), name length (1) and file type (1) with FILETYPE (else a 2-byte
name length), the name. Record lengths chain the entries through each
block; with 64 KB blocks a length of 65535 or 0 means 65536. `.` and `..`
are skipped (the kernel adds its own).

Hashed (htree) directories are read the same way: their index blocks
start with an entry whose inode is 0 and whose length covers the block,
and the root block's `..` entry covers the index root. The hash is not
used: lookups are case-insensitive, which the hash could not serve. The
reader keeps the entries of the last 64 directories read.

Inline directories hold the parent's inode number in i_block's first 4
bytes, then entries in the rest of i_block and in `system.data`.

**Names** are bytes, UTF-8 by convention. They are shown in code page 850:
characters it lacks (and control characters, and bytes that are not
UTF-8 and not Latin-1) become `_`. A lookup takes the exact name if there
is one, otherwise the first that differs only in case (Unicode upper
case, one character for one).

## Extended attributes

In the inode after the extra fields (magic 0xEA020000, then entries whose
values are counted from after the magic) and in one attribute block
(`i_file_acl`: a 32-byte header with magic 0xEA020000 and a block count of
1, entries from byte 32, values counted from the block's start). An entry
is name length (1), name index (1), value offset (2), value inode (4, with
EA_INODE: the value is that inode's data), value size (4), hash (4) and
the name, padded to 4 bytes; a zero word ends the list.

Name index 1 is `user.`: those are the OS/2 EAs of the file, the name
upper-cased (`user.comment` is `COMMENT`) and the value as stored. Others
(ACLs, `trusted.`, `security.`, `system.`) are not shown.

## The journal (ext3, ext4)

ext3 and ext4 write metadata to a jbd2 journal before putting it in
place. A volume Linux did not unmount has INCOMPAT_RECOVER set, and blocks
committed to the journal may not have reached their home yet.

rs2 replays the journal **into memory**: the disk is not written (rs2
mounts the volume read-only, and Linux will recover the journal itself on
its next mount). At mount the log is scanned and a map from each home
block to the journal block holding its newest committed copy is kept;
reads of such a block come from the journal. The console says how many
transactions and blocks that was. A journal that cannot be read, or on
another device, is not replayed: the volume is mounted as the disk holds
it, which may be inconsistent, with a warning on the console.

The journal inode's blocks are the log, in journal block numbers (its
logical blocks). Block 0 is the journal superblock (big-endian):

| Offset | Field |
|-------:|-------|
| 0x00 | magic 0xC03B3998, block type (3 or 4: superblock v1, v2), sequence |
| 0x0C | block size |
| 0x10 | blocks in the journal |
| 0x14 | first log block |
| 0x18 | sequence of the first transaction to replay |
| 0x1C | log block it starts at (0: the log is empty) |
| 0x28 | INCOMPAT: 0x1 revoke, 0x2 64-bit block numbers, 0x4 async commit, 0x8 checksum v2, 0x10 checksum v3, 0x20 fast commits |
| 0x60 | fast-commit blocks (at the end of the journal) |

From the start block on, each block of the log has a 12-byte header:
magic, type, transaction sequence. The scan stops at a block whose magic
or sequence is not the expected one. Types:

- **1, descriptor**: tags naming the home blocks of the data blocks that
  follow it, in order. A tag is the block number (4), with checksum v3 the
  flags (4), the high block number (4) and a checksum (4); otherwise a
  checksum (2) and the flags (2), and with 64-bit numbers the high number
  (4). Flags: 1 the block's first 4 bytes were the journal magic and were
  zeroed (put them back), 2 the same UUID as the previous tag (else 16
  bytes of UUID follow), 8 the last tag. With checksums the block's last
  4 bytes are its checksum.
- **2, commit**: the transaction is complete. Only complete transactions
  are replayed.
- **5, revoke**: a byte count (4) and block numbers (4, or 8 with 64-bit
  numbers): copies of those blocks in this and earlier transactions must
  not be replayed (the block was freed and may now hold file data).

The log wraps from its last block to the first log block. Checksums are
not verified, and fast commits are not replayed.

## Tests

`crates/ext4/tests/images/mkimages.py` builds the test images with Linux's
own `mkfs.ext2/3/4` in the Alpine VM of `work/linuxvm-scripts/vm.py` (an
aarch64 Alpine 3.25 live ISO, driven over its serial console):
`populate.sh` runs in the VM and puts the same files on each volume
(text, a 40 MB sparse file, a 600-entry htree directory, UTF-8 and
mixed-case names, symlinks, a FIFO, `user.` attributes in the inode, in a
block and in an EA inode, punched holes, an unwritten extent). The images:

| Image | Made with |
|-------|-----------|
| e2 | ext2, 1 KB blocks: block maps up to double indirect |
| e3 | ext3, 1 KB blocks, 32-byte descriptors |
| e4 | ext4, 4 KB blocks, 64bit, metadata_csum, ea_inode |
| e4i | ext4, 2 KB blocks, inline_data |
| e4m | ext4, 1 KB blocks, meta_bg, 64 groups |
| e4c | ext4 left needing recovery |

e4c is written through a device-mapper linear device with writeback off;
after the last fsync its table is swapped for an `error` target, so
nothing more reaches the disk (a crash with the journal in use). The
check boot attaches the images read-only: the live system's
`nlplug-findfs` mounts every disk it finds, which would replay the
journal. On e4c's disk only `before.txt` is in place; the tests read
`crash\` (51 files) and `reuse.bin` through the journal.
`journal_revoke_escape_wrap` writes a log by hand into e4's journal:
it wraps, has an escaped block, a revoke record and an uncommitted
transaction.

Checked in QEMU: `cargo xtask run --virtio-disk e4.img --virtio-disk
part.img` (part.img: e4c in an MBR type 0x83 partition) mounts them as D:
(`disk: unpartitioned EXT4 volume`) and F: (`ext: journal needs recovery:
2 transactions (27 blocks) read from it`); `DIR` and `TYPE` read
them, `ECHO X > D:\NEW.TXT` fails with SYS0019, and the image files are
unchanged afterwards.
