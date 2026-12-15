//! FORMAT /FS:EXFAT: boot regions (main and backup) with their
//! checksums, one FAT, the allocation bitmap, the up-case table and the
//! root directory, in that order on the cluster heap.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::layout::*;
use crate::upcase;
use crate::{BlockDevice, Error, Result};

/// The smallest volume FORMAT makes.
pub const MIN_BYTES: u64 = 1 << 20;

#[derive(Debug, Clone, Default)]
pub struct FormatParams {
    /// Volume label (up to 11 characters).
    pub label: String,
    pub serial: u32,
    /// Sectors before the volume on its disk (PartitionOffset).
    pub hidden_sectors: u64,
    /// Cluster size in bytes; 0 picks one by the volume's size.
    pub cluster_size: u32,
}

#[derive(Debug, Clone, Copy)]
pub struct Geometry {
    pub bytes_per_sector: u32,
    pub cluster_size: u32,
    pub clusters: u32,
    pub fat_offset: u32,
    pub fat_length: u32,
    pub heap_offset: u32,
}

/// The cluster size Windows picks for a volume of `bytes`.
pub fn default_cluster_size(bytes: u64) -> u32 {
    if bytes <= 256 << 20 {
        4096
    } else if bytes <= 32 << 30 {
        32 * 1024
    } else {
        128 * 1024
    }
}

/// Write an empty exFAT volume over all of `dev`.
pub fn format<D: BlockDevice>(dev: &D, p: &FormatParams) -> Result<Geometry> {
    let bps = dev.sector_size() as u32;
    let total = dev.sector_count();
    if !bps.is_power_of_two() || !(512..=4096).contains(&bps) || total * bps as u64 / bps as u64 != total {
        return Err(Error::NotExfat);
    }
    let bytes = total * bps as u64;
    if bytes < MIN_BYTES {
        return Err(Error::DiskFull);
    }
    let label: Vec<u16> = p.label.encode_utf16().collect();
    if label.len() > MAX_LABEL {
        return Err(Error::InvalidName);
    }
    let cs = if p.cluster_size == 0 { default_cluster_size(bytes) } else { p.cluster_size }.max(bps);
    if !cs.is_power_of_two() || cs > 32 << 20 {
        return Err(Error::InvalidName);
    }
    let spc = (cs / bps) as u64;
    let fat_off = 24u64.next_multiple_of(spc.min(2048));
    let mut clusters = (total - fat_off) / spc;
    let (fat_len, heap) = loop {
        let fat_len = ((clusters + 2) * 4).div_ceil(bps as u64);
        let heap = (fat_off + fat_len).next_multiple_of(spc);
        let c = total.saturating_sub(heap) / spc;
        if c >= clusters {
            break (fat_len, heap);
        }
        clusters = c;
    };
    let clusters = clusters.min(0xffff_fff5) as u32;
    let table = upcase::generate();
    let bm_bytes = (clusters as u64).div_ceil(8);
    let nb = bm_bytes.div_ceil(cs as u64) as u32;
    let nu = (table.len() as u64).div_ceil(cs as u64) as u32;
    if nb + nu + 1 >= clusters {
        return Err(Error::DiskFull);
    }
    let (bm_c, up_c, root_c) = (FIRST, FIRST + nb, FIRST + nb + nu);
    let used = nb + nu + 1;

    // The boot regions.
    let b = bps as usize;
    let mut r = vec![0u8; 12 * b];
    r[0..3].copy_from_slice(&[0xeb, 0x76, 0x90]);
    r[boot::NAME..boot::NAME + 8].copy_from_slice(FS_NAME);
    wr64(&mut r, boot::PARTITION_OFFSET, p.hidden_sectors);
    wr64(&mut r, boot::VOLUME_LENGTH, total);
    wr32(&mut r, boot::FAT_OFFSET, fat_off as u32);
    wr32(&mut r, boot::FAT_LENGTH, fat_len as u32);
    wr32(&mut r, boot::HEAP_OFFSET, heap as u32);
    wr32(&mut r, boot::CLUSTER_COUNT, clusters);
    wr32(&mut r, boot::ROOT_CLUSTER, root_c);
    wr32(&mut r, boot::SERIAL, p.serial);
    wr16(&mut r, boot::REVISION, 0x0100);
    r[boot::SECTOR_SHIFT] = bps.trailing_zeros() as u8;
    r[boot::CLUSTER_SHIFT] = (spc as u32).trailing_zeros() as u8;
    r[boot::NUMBER_OF_FATS] = 1;
    r[boot::DRIVE_SELECT] = 0x80;
    r[boot::PERCENT_IN_USE] = (used as u64 * 100 / clusters as u64) as u8;
    r[boot::BOOT_CODE..boot::SIGNATURE].fill(0xf4);
    r[boot::SIGNATURE..boot::SIGNATURE + 2].copy_from_slice(&[0x55, 0xaa]);
    for s in 1..=8 {
        r[s * b + b - 2..(s + 1) * b].copy_from_slice(&[0x55, 0xaa]);
    }
    let sum = boot_checksum(&r, b);
    for c in r[11 * b..].chunks_exact_mut(4) {
        c.copy_from_slice(&sum.to_le_bytes());
    }
    dev.write(0, &r)?;
    dev.write(BOOT_REGION, &r)?;

    // The FAT: media and end marks, then the three chains.
    let mut fat = vec![0u8; fat_len as usize * b];
    wr32(&mut fat, 0, 0xffff_fff8);
    wr32(&mut fat, 4, FAT_END);
    for (first, n) in [(bm_c, nb), (up_c, nu), (root_c, 1)] {
        for c in first..first + n {
            wr32(&mut fat, c as usize * 4, if c + 1 == first + n { FAT_END } else { c + 1 });
        }
    }
    // Between the boot regions and the FAT.
    let gap = vec![0u8; (fat_off as usize - 24) * b];
    if !gap.is_empty() {
        dev.write(24, &gap)?;
    }
    for (i, ch) in fat.chunks(1 << 20).enumerate() {
        dev.write(fat_off + (i as u64 * (1 << 20) / bps as u64), ch)?;
    }

    // The bitmap, the up-case table and the root directory.
    let at = |c: u32| heap + (c - FIRST) as u64 * spc;
    let mut bm = vec![0u8; nb as usize * cs as usize];
    for i in 0..used as usize {
        bm[i / 8] |= 1 << (i % 8);
    }
    for (i, ch) in bm.chunks(1 << 20).enumerate() {
        dev.write(at(bm_c) + i as u64 * (1 << 20) / bps as u64, ch)?;
    }
    let mut t = table.clone();
    t.resize(nu as usize * cs as usize, 0);
    dev.write(at(up_c), &t)?;
    let mut root = vec![0u8; cs as usize];
    let mut e = 0;
    if !label.is_empty() {
        root[0] = etype::LABEL;
        root[1] = label.len() as u8;
        for (i, &c) in label.iter().enumerate() {
            wr16(&mut root, 2 + 2 * i, c);
        }
        e += DENTRY;
    }
    root[e] = etype::BITMAP;
    wr32(&mut root, e + 20, bm_c);
    wr64(&mut root, e + 24, bm_bytes);
    e += DENTRY;
    root[e] = etype::UPCASE;
    wr32(&mut root, e + 4, table_checksum(&table));
    wr32(&mut root, e + 20, up_c);
    wr64(&mut root, e + 24, table.len() as u64);
    dev.write(at(root_c), &root)?;
    Ok(Geometry {
        bytes_per_sector: bps,
        cluster_size: cs,
        clusters,
        fat_offset: fat_off as u32,
        fat_length: fat_len as u32,
        heap_offset: heap as u32,
    })
}
