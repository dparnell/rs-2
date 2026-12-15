//! On-disk layout of exFAT (Microsoft's exFAT specification, 2019):
//! the boot sector's fields, directory entry types and their fields.

/// Boot sector fields (byte offsets).
pub mod boot {
    pub const JUMP: usize = 0;
    pub const NAME: usize = 3;
    /// 53 bytes that must be zero (where FAT's BPB would be).
    pub const ZERO: usize = 11;
    pub const PARTITION_OFFSET: usize = 64;
    pub const VOLUME_LENGTH: usize = 72;
    pub const FAT_OFFSET: usize = 80;
    pub const FAT_LENGTH: usize = 84;
    pub const HEAP_OFFSET: usize = 88;
    pub const CLUSTER_COUNT: usize = 92;
    pub const ROOT_CLUSTER: usize = 96;
    pub const SERIAL: usize = 100;
    pub const REVISION: usize = 104;
    pub const VOLUME_FLAGS: usize = 106;
    pub const SECTOR_SHIFT: usize = 108;
    pub const CLUSTER_SHIFT: usize = 109;
    pub const NUMBER_OF_FATS: usize = 110;
    pub const DRIVE_SELECT: usize = 111;
    pub const PERCENT_IN_USE: usize = 112;
    pub const BOOT_CODE: usize = 120;
    pub const SIGNATURE: usize = 510;
}

pub const FS_NAME: &[u8; 8] = b"EXFAT   ";

/// Volume flags.
pub mod vflag {
    pub const ACTIVE_FAT: u16 = 1;
    pub const DIRTY: u16 = 2;
    pub const MEDIA_FAILURE: u16 = 4;
}

/// Sectors of a boot region (boot sector, 8 extended boot sectors, OEM
/// parameters, a reserved sector and the checksum sector); the backup
/// region follows the main one.
pub const BOOT_REGION: u64 = 12;

/// FAT entry values.
pub const FAT_BAD: u32 = 0xffff_fff7;
pub const FAT_END: u32 = 0xffff_ffff;
/// The first data cluster.
pub const FIRST: u32 = 2;

/// Directory entry size.
pub const DENTRY: usize = 32;

/// Entry types (with the in-use bit).
pub mod etype {
    pub const END: u8 = 0x00;
    pub const IN_USE: u8 = 0x80;
    pub const BITMAP: u8 = 0x81;
    pub const UPCASE: u8 = 0x82;
    pub const LABEL: u8 = 0x83;
    pub const FILE: u8 = 0x85;
    pub const GUID: u8 = 0xa0;
    pub const STREAM: u8 = 0xc0;
    pub const NAME: u8 = 0xc1;
    /// Category bit: secondary entry.
    pub const SECONDARY: u8 = 0x40;
    /// Importance bit: benign (may be skipped by implementations that do
    /// not know the type).
    pub const BENIGN: u8 = 0x20;
}

/// File directory entry fields.
pub mod file {
    pub const COUNT: usize = 1;
    pub const CHECKSUM: usize = 2;
    pub const ATTR: usize = 4;
    pub const CREATED: usize = 8;
    pub const MODIFIED: usize = 12;
    pub const ACCESSED: usize = 16;
    pub const CREATED_10MS: usize = 20;
    pub const MODIFIED_10MS: usize = 21;
    pub const CREATED_UTC: usize = 22;
    pub const MODIFIED_UTC: usize = 23;
    pub const ACCESSED_UTC: usize = 24;
}

/// Stream extension entry fields.
pub mod stream {
    pub const FLAGS: usize = 1;
    pub const NAME_LEN: usize = 3;
    pub const NAME_HASH: usize = 4;
    pub const VALID: usize = 8;
    pub const CLUSTER: usize = 20;
    pub const SIZE: usize = 24;
    /// Flag: clusters may be allocated (always set).
    pub const ALLOC_POSSIBLE: u8 = 1;
    /// Flag: the clusters are contiguous and the FAT holds no chain.
    pub const NO_FAT_CHAIN: u8 = 2;
}

/// Characters per file name entry.
pub const NAME_CHARS: usize = 15;
/// Longest name.
pub const MAX_NAME: usize = 255;
/// Longest volume label (characters).
pub const MAX_LABEL: usize = 11;

pub fn rd16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

pub fn rd32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

pub fn rd64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

pub fn wr16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_le_bytes());
}

pub fn wr32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}

pub fn wr64(b: &mut [u8], o: usize, v: u64) {
    b[o..o + 8].copy_from_slice(&v.to_le_bytes());
}

/// The boot region checksum over sectors 0-10 (VolumeFlags and
/// PercentInUse left out: they change without the checksum).
pub fn boot_checksum(region: &[u8], bps: usize) -> u32 {
    let mut c = 0u32;
    for (i, &b) in region[..bps * 11].iter().enumerate() {
        if i == boot::VOLUME_FLAGS || i == boot::VOLUME_FLAGS + 1 || i == boot::PERCENT_IN_USE {
            continue;
        }
        c = c.rotate_right(1).wrapping_add(b as u32);
    }
    c
}

/// The checksum of a directory entry set (its checksum field left out).
pub fn set_checksum(set: &[u8]) -> u16 {
    let mut c = 0u16;
    for (i, &b) in set.iter().enumerate() {
        if i == file::CHECKSUM || i == file::CHECKSUM + 1 {
            continue;
        }
        c = c.rotate_right(1).wrapping_add(b as u16);
    }
    c
}

/// The checksum of an up-case table.
pub fn table_checksum(t: &[u8]) -> u32 {
    t.iter().fold(0u32, |c, &b| c.rotate_right(1).wrapping_add(b as u32))
}
