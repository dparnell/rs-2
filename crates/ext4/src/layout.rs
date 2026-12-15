//! On-disk structures: superblock, group descriptors, inodes, extents
//! (all little-endian). Described in `docs/formats/ext4.md`.

pub fn le16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

pub fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

pub fn be32(b: &[u8], o: usize) -> u32 {
    u32::from_be_bytes(b[o..o + 4].try_into().unwrap())
}

/// The superblock is 1024 bytes at byte 1024 of the volume.
pub const SB_OFFSET: u64 = 1024;
pub const SB_MAGIC: u16 = 0xef53;

pub const ROOT_INO: u32 = 2;

/// Feature flags.
pub mod feature {
    // COMPAT: nothing a reader needs to know about.
    pub const COMPAT_HAS_JOURNAL: u32 = 0x4;
    pub const COMPAT_SPARSE_SUPER2: u32 = 0x200;

    pub const RO_COMPAT_SPARSE_SUPER: u32 = 0x1;
    pub const RO_COMPAT_LARGE_FILE: u32 = 0x2;
    pub const RO_COMPAT_HUGE_FILE: u32 = 0x8;

    pub const INCOMPAT_COMPRESSION: u32 = 0x1;
    pub const INCOMPAT_FILETYPE: u32 = 0x2;
    pub const INCOMPAT_RECOVER: u32 = 0x4;
    pub const INCOMPAT_JOURNAL_DEV: u32 = 0x8;
    pub const INCOMPAT_META_BG: u32 = 0x10;
    pub const INCOMPAT_EXTENTS: u32 = 0x40;
    pub const INCOMPAT_64BIT: u32 = 0x80;
    pub const INCOMPAT_MMP: u32 = 0x100;
    pub const INCOMPAT_FLEX_BG: u32 = 0x200;
    pub const INCOMPAT_EA_INODE: u32 = 0x400;
    pub const INCOMPAT_DIRDATA: u32 = 0x1000;
    pub const INCOMPAT_CSUM_SEED: u32 = 0x2000;
    pub const INCOMPAT_LARGEDIR: u32 = 0x4000;
    pub const INCOMPAT_INLINE_DATA: u32 = 0x8000;
    pub const INCOMPAT_ENCRYPT: u32 = 0x10000;
    pub const INCOMPAT_CASEFOLD: u32 = 0x20000;

    /// INCOMPAT features this reader understands; a volume with any other
    /// is not mounted.
    pub const INCOMPAT_KNOWN: u32 = INCOMPAT_FILETYPE
        | INCOMPAT_RECOVER
        | INCOMPAT_META_BG
        | INCOMPAT_EXTENTS
        | INCOMPAT_64BIT
        | INCOMPAT_MMP
        | INCOMPAT_FLEX_BG
        | INCOMPAT_EA_INODE
        | INCOMPAT_CSUM_SEED
        | INCOMPAT_LARGEDIR
        | INCOMPAT_INLINE_DATA
        | INCOMPAT_ENCRYPT
        | INCOMPAT_CASEFOLD;
}

/// The fields of the superblock a reader uses.
#[derive(Debug, Clone)]
pub struct Super {
    pub inodes_count: u32,
    pub blocks_count: u64,
    pub free_blocks: u64,
    pub first_data_block: u32,
    pub block_size: u32,
    pub blocks_per_group: u32,
    pub inodes_per_group: u32,
    pub state: u16,
    pub rev_level: u32,
    pub inode_size: u32,
    pub compat: u32,
    pub incompat: u32,
    pub ro_compat: u32,
    pub uuid: [u8; 16],
    pub volume_name: [u8; 16],
    pub journal_inum: u32,
    pub journal_dev: u32,
    pub desc_size: u32,
    pub first_meta_bg: u32,
    /// Groups with superblock backups (sparse_super2).
    pub backup_bgs: [u32; 2],
}

impl Super {
    pub fn parse(b: &[u8]) -> Option<Super> {
        if le16(b, 0x38) != SB_MAGIC {
            return None;
        }
        let log = le32(b, 0x18);
        if log > 6 {
            return None;
        }
        let incompat = le32(b, 0x60);
        let is64 = incompat & feature::INCOMPAT_64BIT != 0;
        let rev = le32(b, 0x4c);
        let hi = |o: usize| if is64 { (le32(b, o) as u64) << 32 } else { 0 };
        let desc_size = if is64 { (le16(b, 0xfe) as u32).max(32) } else { 32 };
        let s = Super {
            inodes_count: le32(b, 0),
            blocks_count: le32(b, 4) as u64 | hi(0x150),
            free_blocks: le32(b, 0xc) as u64 | hi(0x158),
            first_data_block: le32(b, 0x14),
            block_size: 1024 << log,
            blocks_per_group: le32(b, 0x20),
            inodes_per_group: le32(b, 0x28),
            state: le16(b, 0x3a),
            rev_level: rev,
            inode_size: if rev == 0 { 128 } else { le16(b, 0x58) as u32 },
            compat: le32(b, 0x5c),
            incompat,
            ro_compat: le32(b, 0x64),
            uuid: b[0x68..0x78].try_into().unwrap(),
            volume_name: b[0x78..0x88].try_into().unwrap(),
            journal_inum: le32(b, 0xe0),
            journal_dev: le32(b, 0xe4),
            desc_size,
            first_meta_bg: le32(b, 0x104),
            backup_bgs: [le32(b, 0x24c), le32(b, 0x250)],
        };
        let sane = s.blocks_per_group != 0
            && s.inodes_per_group != 0
            && s.inode_size >= 128
            && s.inode_size <= s.block_size
            && s.inode_size.is_power_of_two()
            && s.desc_size <= 1024
            && s.desc_size.is_power_of_two();
        sane.then_some(s)
    }

    pub fn group_count(&self) -> u32 {
        let data = self.blocks_count.saturating_sub(self.first_data_block as u64);
        data.div_ceil(self.blocks_per_group as u64) as u32
    }

    /// Does group `g` hold a superblock and descriptor backup?
    pub fn has_super(&self, g: u32) -> bool {
        if g == 0 {
            return true;
        }
        if self.compat & feature::COMPAT_SPARSE_SUPER2 != 0 {
            return g == self.backup_bgs[0] || g == self.backup_bgs[1];
        }
        if g <= 1 || self.ro_compat & feature::RO_COMPAT_SPARSE_SUPER == 0 {
            return true;
        }
        if g & 1 == 0 {
            return false;
        }
        [3u32, 5, 7].iter().any(|&p| {
            let mut n = g;
            while n % p == 0 {
                n /= p;
            }
            n == 1
        })
    }

    /// The block holding group descriptor block `n` (descriptors of
    /// groups `n * per_block ..`).
    pub fn desc_block(&self, n: u32) -> u64 {
        let first = self.first_data_block as u64;
        if self.incompat & feature::INCOMPAT_META_BG == 0 || n < self.first_meta_bg {
            return first + 1 + n as u64;
        }
        // meta_bg: in the first group of its meta group (after the
        // superblock backup, if that group has one).
        let g = n * (self.block_size / self.desc_size);
        first + g as u64 * self.blocks_per_group as u64 + self.has_super(g) as u64
    }
}

/// Inode flags (i_flags).
pub mod iflag {
    pub const INDEX: u32 = 0x1000;
    pub const ENCRYPT: u32 = 0x800;
    pub const HUGE_FILE: u32 = 0x40000;
    pub const EXTENTS: u32 = 0x80000;
    pub const EA_INODE: u32 = 0x200000;
    pub const INLINE_DATA: u32 = 0x10000000;
}

/// File types (i_mode & S_IFMT).
pub const S_IFMT: u16 = 0xf000;
pub const S_IFDIR: u16 = 0x4000;
pub const S_IFREG: u16 = 0x8000;
pub const S_IFLNK: u16 = 0xa000;

/// An inode (the whole on-disk record).
#[derive(Debug, Clone)]
pub struct Inode {
    pub ino: u32,
    pub raw: alloc::vec::Vec<u8>,
}

impl Inode {
    pub fn mode(&self) -> u16 {
        le16(&self.raw, 0)
    }

    pub fn kind(&self) -> u16 {
        self.mode() & S_IFMT
    }

    pub fn is_dir(&self) -> bool {
        self.kind() == S_IFDIR
    }

    pub fn size(&self) -> u64 {
        le32(&self.raw, 4) as u64 | (le32(&self.raw, 0x6c) as u64) << 32
    }

    pub fn links(&self) -> u16 {
        le16(&self.raw, 0x1a)
    }

    pub fn flags(&self) -> u32 {
        le32(&self.raw, 0x20)
    }

    /// 512-byte sectors (or blocks with HUGE_FILE) the inode uses.
    pub fn blocks_lo(&self) -> u32 {
        le32(&self.raw, 0x1c)
    }

    pub fn i_block(&self) -> &[u8] {
        &self.raw[0x28..0x28 + 60]
    }

    pub fn file_acl(&self) -> u64 {
        le32(&self.raw, 0x68) as u64 | (le16(&self.raw, 0x76) as u64) << 32
    }

    /// i_extra_isize (0 in 128-byte inodes).
    pub fn extra_isize(&self) -> usize {
        if self.raw.len() > 128 { le16(&self.raw, 0x80) as usize } else { 0 }
    }

    /// A time field with its `_extra` epoch bits, in seconds since 1970
    /// (UTC), clamped to 0..=u32::MAX.
    fn time(&self, off: usize, extra: Option<usize>) -> u32 {
        let mut t = le32(&self.raw, off) as i32 as i64;
        if let Some(x) = extra.filter(|&x| x + 4 <= 128 + self.extra_isize() && x + 4 <= self.raw.len()) {
            t += ((le32(&self.raw, x) & 3) as i64) << 32;
        }
        t.clamp(0, u32::MAX as i64) as u32
    }

    pub fn atime(&self) -> u32 {
        self.time(0x8, Some(0x8c))
    }

    pub fn mtime(&self) -> u32 {
        self.time(0x10, Some(0x88))
    }

    pub fn ctime(&self) -> u32 {
        self.time(0xc, Some(0x84))
    }

    /// Creation time (crtime), or None in small inodes.
    pub fn crtime(&self) -> Option<u32> {
        (self.raw.len() > 128 && 0x94 <= 128 + self.extra_isize()).then(|| self.time(0x90, Some(0x94)))
    }
}

/// Extent tree node header magic.
pub const EXT_MAGIC: u16 = 0xf30a;
/// ee_len above this marks an uninitialized (preallocated) extent.
pub const EXT_INIT_MAX_LEN: u16 = 32768;
