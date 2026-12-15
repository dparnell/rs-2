//! jbd2 journal replay into memory.
//!
//! ext3 and ext4 journal metadata (and, with data=journal, file data)
//! in a circular log in the journal inode (normally inode 8). A volume
//! Linux did not unmount cleanly has INCOMPAT_RECOVER set and its log
//! holds committed transactions whose blocks may not be in place yet.
//!
//! Linux's recovery writes the logged blocks to their home locations.
//! This reader does not write: it scans the log as recovery does and keeps
//! a map from each home block to the journal block holding its newest
//! committed copy. Reads of a mapped block are served from the journal
//! (`Volume::read_block_into`). The log is scanned from `s_start` while
//! block headers carry the expected sequence number; a transaction counts
//! once its commit block is found. Revoke records cancel the copies of a
//! block in transactions up to and including the revoking one. Checksums
//! (CSUM_V2/V3) are not verified; fast-commit blocks are not replayed.
//! The journal's format is described in `docs/formats/ext4.md`.

use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;

use crate::layout::be32;
use crate::{BlockDevice, Error, Result, Volume};

/// The magic number in every journal block header (big-endian).
pub const MAGIC: u32 = 0xc03b_3998;

const DESCRIPTOR: u32 = 1;
const COMMIT: u32 = 2;
const SUPERBLOCK_V1: u32 = 3;
const SUPERBLOCK_V2: u32 = 4;
const REVOKE: u32 = 5;

const INCOMPAT_REVOKE: u32 = 0x1;
const INCOMPAT_64BIT: u32 = 0x2;
const INCOMPAT_ASYNC_COMMIT: u32 = 0x4;
const INCOMPAT_CSUM_V2: u32 = 0x8;
const INCOMPAT_CSUM_V3: u32 = 0x10;
const INCOMPAT_FAST_COMMIT: u32 = 0x20;
const INCOMPAT_KNOWN: u32 =
    INCOMPAT_REVOKE | INCOMPAT_64BIT | INCOMPAT_ASYNC_COMMIT | INCOMPAT_CSUM_V2 | INCOMPAT_CSUM_V3 | INCOMPAT_FAST_COMMIT;

const TAG_ESCAPE: u32 = 1;
const TAG_SAME_UUID: u32 = 2;
const TAG_LAST: u32 = 8;

/// Where the newest committed copy of a block is.
#[derive(Debug, Clone, Copy)]
pub struct Src {
    /// Volume block (in the journal inode) holding it.
    pub block: u64,
    /// Its first 4 bytes were the journal magic: put back.
    pub escaped: bool,
}

/// What was done with the journal when the volume was mounted.
#[derive(Debug, Clone, Default)]
pub enum Journal {
    /// No recovery needed (or no journal).
    #[default]
    Clean,
    /// Committed transactions were found and are read from the journal.
    Replayed {
        transactions: u32,
        /// Home blocks served from the journal.
        blocks: usize,
        overlay: BTreeMap<u64, Src>,
    },
    /// Recovery was needed but not done: the volume reads as the disk
    /// holds it, which may be inconsistent.
    NotReplayed(&'static str),
}

impl Journal {
    pub(crate) fn overlay(&self, n: u64) -> Option<Src> {
        match self {
            Journal::Replayed { overlay, .. } => overlay.get(&n).copied(),
            _ => None,
        }
    }

    /// Does the overlay hold any of blocks `n..n + count`?
    pub(crate) fn overlaps(&self, n: u64, count: u64) -> bool {
        match self {
            Journal::Replayed { overlay, .. } => overlay.range(n..n.saturating_add(count)).next().is_some(),
            _ => false,
        }
    }
}

struct Tx {
    seq: u32,
    /// (home block, journal block, escaped)
    blocks: Vec<(u64, u64, bool)>,
}

pub(crate) fn replay<D: BlockDevice>(v: &mut Volume<D>) -> Result<Journal> {
    let jino = v.inode(v.sb.journal_inum)?;
    let bs = v.bs as usize;
    // Journal block (logical, in the inode) to volume block.
    let phys = |v: &mut Volume<D>, lb: u32| -> Result<u64> {
        match v.map(&jino, lb)? {
            (Some(p), _) => Ok(p),
            (None, _) => Err(Error::Corrupt),
        }
    };
    let mut b = vec![0u8; bs];
    let p0 = phys(v, 0)?;
    v.disk_block(p0, &mut b)?;
    let btype = be32(&b, 4);
    if be32(&b, 0) != MAGIC || !(btype == SUPERBLOCK_V1 || btype == SUPERBLOCK_V2) {
        return Err(Error::Corrupt);
    }
    if be32(&b, 0xc) as usize != bs {
        return Err(Error::Corrupt);
    }
    let maxlen = be32(&b, 0x10);
    let first = be32(&b, 0x14);
    let mut seq = be32(&b, 0x18);
    let start = be32(&b, 0x1c);
    let (incompat, _compat) = if btype == SUPERBLOCK_V2 { (be32(&b, 0x28), be32(&b, 0x24)) } else { (0, 0) };
    if incompat & !INCOMPAT_KNOWN != 0 {
        return Err(Error::Corrupt);
    }
    // With fast commits the last s_num_fc_blks blocks are their area.
    let fc = if incompat & INCOMPAT_FAST_COMMIT != 0 {
        let n = be32(&b, 0x60);
        if n == 0 { 256 } else { n }
    } else {
        0
    };
    let last = maxlen.saturating_sub(fc);
    if start == 0 {
        // The log is empty: nothing to replay.
        return Ok(Journal::Replayed { transactions: 0, blocks: 0, overlay: BTreeMap::new() });
    }
    if first == 0 || first >= last || start < first || start >= last {
        return Err(Error::Corrupt);
    }
    let is64 = incompat & INCOMPAT_64BIT != 0;
    let csum3 = incompat & INCOMPAT_CSUM_V3 != 0;
    let csum2 = incompat & INCOMPAT_CSUM_V2 != 0;
    let tag_size = if csum3 {
        16
    } else {
        let mut s = 12 + if csum2 { 2 } else { 0 };
        if !is64 {
            s -= 4;
        }
        s
    };
    let tail = if csum2 || csum3 { 4 } else { 0 };
    let next = |n: u32| if n + 1 >= last { first } else { n + 1 };

    let mut txs: Vec<Tx> = Vec::new();
    // Block -> newest transaction revoking it.
    let mut revoked: BTreeMap<u64, u32> = BTreeMap::new();
    let mut cur = Tx { seq, blocks: Vec::new() };
    let mut cur_revokes: Vec<u64> = Vec::new();
    let mut pos = start;
    // Each block of the log is visited at most once.
    let mut budget = last - first;
    while budget > 0 {
        let p = phys(v, pos)?;
        v.disk_block(p, &mut b)?;
        if be32(&b, 0) != MAGIC || be32(&b, 8) != seq {
            break;
        }
        budget -= 1;
        match be32(&b, 4) {
            DESCRIPTOR => {
                let mut o = 12;
                let mut data = next(pos);
                let end = bs - tail;
                let mut ok = true;
                while o + tag_size <= end {
                    let lo = be32(&b, o) as u64;
                    let (flags, hi) = if csum3 {
                        (be32(&b, o + 4), be32(&b, o + 8) as u64)
                    } else {
                        let f = u16::from_be_bytes([b[o + 6], b[o + 7]]) as u32;
                        (f, if is64 { be32(&b, o + 8) as u64 } else { 0 })
                    };
                    let home = if is64 { hi << 32 | lo } else { lo };
                    if budget == 0 {
                        ok = false;
                        break;
                    }
                    let jp = phys(v, data)?;
                    cur.blocks.push((home, jp, flags & TAG_ESCAPE != 0));
                    data = next(data);
                    budget -= 1;
                    o += tag_size;
                    if flags & TAG_SAME_UUID == 0 {
                        o += 16;
                    }
                    if flags & TAG_LAST != 0 {
                        break;
                    }
                }
                if !ok {
                    break;
                }
                pos = data;
                continue;
            }
            COMMIT => {
                for r in cur_revokes.drain(..) {
                    let e = revoked.entry(r).or_insert(seq);
                    *e = (*e).max(seq);
                }
                txs.push(core::mem::replace(&mut cur, Tx { seq: seq.wrapping_add(1), blocks: Vec::new() }));
                seq = seq.wrapping_add(1);
            }
            REVOKE => {
                let count = (be32(&b, 12) as usize).min(bs - tail);
                let w = if is64 { 8 } else { 4 };
                let mut o = 16;
                while o + w <= count {
                    let n = if is64 { (be32(&b, o) as u64) << 32 | be32(&b, o + 4) as u64 } else { be32(&b, o) as u64 };
                    cur_revokes.push(n);
                    o += w;
                }
            }
            _ => break,
        }
        pos = next(pos);
    }

    let mut overlay = BTreeMap::new();
    for tx in &txs {
        for &(home, jb, escaped) in &tx.blocks {
            // Revoked by this transaction or a later one: not replayed.
            if revoked.get(&home).is_some_and(|&r| r.wrapping_sub(tx.seq) as i32 >= 0) {
                continue;
            }
            if home >= v.sb.blocks_count {
                continue;
            }
            overlay.insert(home, Src { block: jb, escaped });
        }
    }
    Ok(Journal::Replayed { transactions: txs.len() as u32, blocks: overlay.len(), overlay })
}
