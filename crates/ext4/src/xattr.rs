//! Extended attributes: in the inode (after i_extra_isize) and in one
//! attribute block (i_file_acl); a value may be in an inode of its own
//! (EA_INODE).

use alloc::vec;
use alloc::vec::Vec;

use crate::layout::{iflag, le16, le32, Inode};
use crate::{BlockDevice, Error, Result, Volume};

const MAGIC: u32 = 0xea02_0000;

/// One attribute: name index (1 user, 2/3 POSIX ACLs, 4 trusted,
/// 6 security, 7 system), the name without its prefix, and the value.
pub(crate) struct Xattr {
    pub index: u8,
    pub name: Vec<u8>,
    pub value: Vec<u8>,
}

/// Largest value read (the kernel's limit is 64 KB, larger with EA inodes).
const MAX_VALUE: u32 = 1 << 20;
/// Most value bytes kept of one inode's attributes.
const MAX_TOTAL: usize = 4 << 20;

impl<D: BlockDevice> Volume<D> {
    pub(crate) fn xattrs(&mut self, ino: &Inode) -> Result<Vec<Xattr>> {
        let mut out = Vec::new();
        let start = 128 + ino.extra_isize();
        if ino.raw.len() > 128 && start + 4 <= ino.raw.len() && le32(&ino.raw, start) == MAGIC {
            let area = ino.raw[start + 4..].to_vec();
            self.parse(&area, 0, &area, &mut out)?;
        }
        let acl = ino.file_acl();
        if acl != 0 && acl < self.sb.blocks_count {
            let b = self.block(acl)?;
            if le32(&b, 0) == MAGIC && le32(&b, 8) == 1 {
                self.parse(&b, 32, &b, &mut out)?;
            }
        }
        Ok(out)
    }

    /// Entries from `area[at..]`; value offsets are relative to `base`.
    fn parse(&mut self, area: &[u8], mut at: usize, base: &[u8], out: &mut Vec<Xattr>) -> Result<()> {
        while at + 16 <= area.len() && le32(area, at) != 0 {
            let nlen = area[at] as usize;
            let index = area[at + 1];
            let voff = le16(area, at + 2) as usize;
            let vino = le32(area, at + 4);
            let vsize = le32(area, at + 8);
            if at + 16 + nlen > area.len() {
                return Err(Error::Corrupt);
            }
            let name = area[at + 16..at + 16 + nlen].to_vec();
            at = (at + 16 + nlen + 3) & !3;
            if vsize > MAX_VALUE || out.iter().map(|x| x.value.len()).sum::<usize>() + vsize as usize > MAX_TOTAL {
                continue;
            }
            let value = if vino != 0 {
                let vi = self.inode(vino)?;
                // (Inline data is itself an attribute, perhaps this one.)
                if vi.flags() & iflag::EA_INODE == 0 || vi.flags() & iflag::INLINE_DATA != 0 {
                    return Err(Error::Corrupt);
                }
                let mut v = vec![0u8; vsize as usize];
                let n = self.read_data(&vi, 0, &mut v)?;
                v.truncate(n);
                v
            } else {
                let end = voff + vsize as usize;
                if end > base.len() {
                    return Err(Error::Corrupt);
                }
                base[voff..end].to_vec()
            };
            out.push(Xattr { index, name, value });
        }
        Ok(())
    }
}
