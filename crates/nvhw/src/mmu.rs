//! The page tables of Hopper and Blackwell (version 3): 57 address bits,
//! five levels of directories and the table of 4 KB pages. A directory
//! entry of the last level covers 2 MB: either one page, or a table.
//!
//! | Level | Address bits | Entries |
//! |---|---|---|
//! | 0 | 56 | 2 |
//! | 1 to 3 | 47, 38, 29 | 512 |
//! | 4 | 21 | 256 of 16 bytes: big pages' table or a 2 MB page, small pages' table |
//! | 5 | 12 | 512 |

use crate::{Error, Result};

pub const SMALL: u64 = 1 << 12;
pub const LARGE: u64 = 1 << 21;
const LIMIT: u64 = 1 << 57;
const SHIFT: [u32; 6] = [56, 47, 38, 29, 21, 12];
/// Entries of the topmost level.
pub const TOP: u32 = 2;

const ADDRESS: u64 = 0xf_ffff_ffff_f000;
const VALID: u64 = 1;
const APERTURE: u64 = 3 << 1;
/// A table in system memory, not kept in the GPU's cache.
const TABLE: u64 = 2 << 1 | 1 << 3;
/// Uncompressed memory.
const KIND: u64 = 6 << 8;

/// Where a page is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Video,
    /// System memory, the processor's caches included.
    System,
}

fn page(at: u64, place: Place) -> u64 {
    // Read, write and atomics, no access counting; video memory through
    // the GPU's cache, system memory past it.
    let (aperture, rights) = match place {
        Place::Video => (0, 0x10),
        Place::System => (2, 0x11),
    };
    VALID | aperture << 1 | rights << 3 | KIND | at
}

/// Tables in system memory, each one page: zeroed when new, reached by
/// their bus address.
pub trait Tables {
    fn new_table(&mut self) -> Result<u64>;
    fn get(&self, table: u64, entry: usize) -> u64;
    fn set(&mut self, table: u64, entry: usize, v: u64);
}

pub struct AddressSpace<T> {
    pub tables: T,
    /// The topmost table, which GSP-RM is told.
    pub root: u64,
}

/// The entry for `va` in a table of `level`, as an index of 8 bytes.
fn index(level: usize, va: u64) -> usize {
    let i = (va >> SHIFT[level]) as usize;
    match level {
        0 => i & 1,
        4 => (i & 0xff) * 2,
        _ => i & 0x1ff,
    }
}

impl<T: Tables> AddressSpace<T> {
    pub fn new(mut tables: T) -> Result<AddressSpace<T>> {
        let root = tables.new_table()?;
        Ok(AddressSpace { tables, root })
    }

    /// The table of `level` for `va`, made if it is not there.
    fn table(&mut self, va: u64, level: usize) -> Result<u64> {
        let mut t = self.root;
        for l in 0..level {
            // Of the two halves of the last directory's entries, the
            // second is the small pages' table.
            let i = index(l, va) + usize::from(l == 4);
            if l >= 3 && self.tables.get(t, index(l, va)) & VALID != 0 {
                return Err(Error::BadLayout);
            }
            let e = self.tables.get(t, i);
            t = if e & APERTURE != 0 {
                e & ADDRESS
            } else {
                let n = self.tables.new_table()?;
                self.tables.set(t, i, TABLE | n);
                n
            };
        }
        Ok(t)
    }

    /// Give `len` bytes at `at` the address `va`, in 2 MB pages where that
    /// fits. What is mapped already is an error. After changing a space in
    /// use, the caller has the GPU forget its cached entries.
    pub fn map(&mut self, va: u64, at: u64, len: u64, place: Place) -> Result<()> {
        let end = va.checked_add(len).filter(|&e| e <= LIMIT).ok_or(Error::BadLayout)?;
        let width = if place == Place::Video { 40 } else { 52 };
        if (va | at | len) % SMALL != 0 || at.checked_add(len).is_none_or(|e| e > 1 << width) {
            return Err(Error::BadLayout);
        }
        let mut va = va;
        let mut at = at;
        while va < end {
            let large = (va | at) % LARGE == 0 && end - va >= LARGE;
            let level = if large { 4 } else { 5 };
            let t = self.table(va, level)?;
            let i = index(level, va);
            let taken = self.tables.get(t, i) != 0 || large && self.tables.get(t, i + 1) != 0;
            if taken {
                return Err(Error::BadLayout);
            }
            self.tables.set(t, i, page(at, place));
            let step = if large { LARGE } else { SMALL };
            va += step;
            at += step;
        }
        Ok(())
    }

    /// Where the GPU finds `va`: what its page walk gives.
    pub fn find(&self, va: u64) -> Option<(u64, Place)> {
        if va >= LIMIT {
            return None;
        }
        let mut t = self.root;
        for l in 0..6 {
            let i = index(l, va);
            let e = self.tables.get(t, i);
            if e & VALID != 0 {
                let place = if e & APERTURE == 0 { Place::Video } else { Place::System };
                return (l >= 4).then(|| ((e & ADDRESS) + va % (1 << SHIFT[l]), place));
            }
            let e = if l == 4 { self.tables.get(t, i + 1) } else { e };
            if l == 5 || e & APERTURE == 0 {
                return None;
            }
            t = e & ADDRESS;
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use alloc::vec::Vec;

    use super::*;

    #[derive(Default)]
    struct Mem(Vec<[u64; 512]>);
    impl Tables for Mem {
        fn new_table(&mut self) -> Result<u64> {
            if self.0.len() == 40 {
                return Err(Error::Truncated);
            }
            self.0.push([0; 512]);
            Ok(self.0.len() as u64 * 0x1000)
        }
        fn get(&self, table: u64, entry: usize) -> u64 {
            self.0[table as usize / 0x1000 - 1][entry]
        }
        fn set(&mut self, table: u64, entry: usize, v: u64) {
            self.0[table as usize / 0x1000 - 1][entry] = v;
        }
    }

    #[test]
    fn small_and_large() {
        let mut s = AddressSpace::new(Mem::default()).unwrap();
        s.map(0x1_0000_0000, 0x1234_5000, 0x3000, Place::System).unwrap();
        // Root, four directories, a table.
        assert_eq!(s.tables.0.len(), 6);
        assert_eq!(s.find(0x1_0000_2abc), Some((0x1234_7abc, Place::System)));
        assert_eq!(s.find(0x1_0000_3000), None);
        // 4 MB and 8 KB: two large pages, then small ones.
        s.map(0x1_0020_0000, 0x4000_0000, 0x40_2000, Place::Video).unwrap();
        assert_eq!(s.tables.0.len(), 7);
        assert_eq!(s.find(0x1_0055_5555), Some((0x4035_5555, Place::Video)));
        assert_eq!(s.find(0x1_0060_1fff), Some((0x4040_1fff, Place::Video)));
        assert_eq!(s.find(0x1_0060_2000), None);
        // Nothing twice, neither small in large nor large over small.
        for (va, len) in [(0x1_0000_2000, 0x1000), (0x1_0020_0000, 0x1000), (0x1_0000_0000, 0x20_0000)] {
            assert!(s.map(va, 0x8000_0000, len, Place::Video).is_err());
        }
        // The highest address.
        s.map(LIMIT - 0x1000, 0, 0x1000, Place::Video).unwrap();
        assert_eq!(s.find(LIMIT - 1), Some((0xfff, Place::Video)));
        assert!(s.map(LIMIT, 0, 0x1000, Place::Video).is_err());
        assert!(s.map(0x1000, 1 << 40, 0x1000, Place::Video).is_err());
        assert!(s.map(0x1001, 0, 0x1000, Place::Video).is_err());
    }

    /// The entries themselves, as NVIDIA's uvm_hopper_mmu.c makes them.
    #[test]
    fn entries() {
        let mut s = AddressSpace::new(Mem::default()).unwrap();
        s.map(0x20_3000, 0xabc_d000, 0x1000, Place::System).unwrap();
        assert_eq!(s.tables.0[0][0], 0x2000 | 0xc);
        assert_eq!((s.tables.0[4][2], s.tables.0[4][3]), (0, 0x6000 | 0xc));
        assert_eq!(s.tables.0[5][3], 0xabc_d000 | 0x600 | 0x11 << 3 | 5);
        s.map(0x40_0000, 0x20_0000, LARGE, Place::Video).unwrap();
        assert_eq!((s.tables.0[4][4], s.tables.0[4][5]), (0x20_0000 | 0x600 | 0x80 | 1, 0));
    }

    #[test]
    fn no_memory() {
        let mut s = AddressSpace::new(Mem::default()).unwrap();
        let r = (0..40).try_for_each(|i| s.map(i << 38, 0, 0x1000, Place::Video));
        assert_eq!(r, Err(Error::Truncated));
    }
}
