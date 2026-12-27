//! A disk in memory whose sectors are damaged on the way.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeSet, HashMap};
use std::sync::Arc;

use crate::Rng;

/// Transfers one case may make; more is a loop.
const BUDGET: u32 = 3_000_000;

/// The contents of `base` with changed sectors on top.
pub struct Disk {
    base: Arc<Vec<u8>>,
    ss: usize,
    over: RefCell<HashMap<u64, Vec<u8>>>,
    left: Cell<u32>,
    /// The sectors read, when asked for.
    seen: Option<RefCell<BTreeSet<u64>>>,
}

impl Disk {
    pub fn new(base: Arc<Vec<u8>>, ss: usize) -> Disk {
        Disk { base, ss, over: RefCell::default(), left: Cell::new(BUDGET), seen: None }
    }

    /// Without a limit to what is transferred.
    pub fn plenty(base: Arc<Vec<u8>>) -> Disk {
        Disk { left: Cell::new(u32::MAX), ..Disk::new(base, 512) }
    }

    pub fn recording(base: Arc<Vec<u8>>, ss: usize) -> Disk {
        Disk { seen: Some(RefCell::default()), ..Disk::new(base, ss) }
    }

    pub fn seen(&self) -> Vec<u64> {
        self.seen.as_ref().map_or(Vec::new(), |s| s.borrow().iter().copied().collect())
    }

    fn sector(&self, n: u64) -> Vec<u8> {
        if let Some(s) = self.over.borrow().get(&n) {
            return s.clone();
        }
        let o = n as usize * self.ss;
        self.base[o..o + self.ss].to_vec()
    }

    fn spend(&self) {
        let l = self.left.get();
        assert!(l != 0, "endless reading or writing");
        self.left.set(l - 1);
    }

    pub fn sectors(&self) -> u64 {
        (self.base.len() / self.ss) as u64
    }

    pub fn ss(&self) -> usize {
        self.ss
    }

    fn fits(&self, lba: u64, len: usize) -> bool {
        len % self.ss == 0 && lba.checked_add((len / self.ss) as u64).is_some_and(|e| e <= self.sectors())
    }

    pub fn get(&self, lba: u64, buf: &mut [u8]) -> bool {
        self.spend();
        if !self.fits(lba, buf.len()) {
            return false;
        }
        for (i, b) in buf.chunks_mut(self.ss).enumerate() {
            let n = lba + i as u64;
            // The first few sectors of a long transfer say enough.
            if let Some(s) = self.seen.as_ref().filter(|_| i < 16) {
                s.borrow_mut().insert(n);
            }
            match self.over.borrow().get(&n) {
                Some(s) => b.copy_from_slice(s),
                None => b.copy_from_slice(&self.base[n as usize * self.ss..][..self.ss]),
            }
        }
        true
    }

    pub fn put(&self, lba: u64, buf: &[u8]) -> bool {
        self.spend();
        if !self.fits(lba, buf.len()) {
            return false;
        }
        let mut o = self.over.borrow_mut();
        for (i, b) in buf.chunks(self.ss).enumerate() {
            o.insert(lba + i as u64, b.to_vec());
        }
        true
    }

    /// Damages one to a dozen places in the sectors of `where_`.
    pub fn damage(&self, r: &mut Rng, where_: &[u64]) {
        let times = 1 + [0, 0, 1, 3, 11][r.below(5)];
        let mut n = where_[r.below(where_.len())];
        for _ in 0..times {
            // Often several in the same sector.
            if !r.one_in(3) {
                n = where_[r.below(where_.len())];
            }
            let mut s = self.sector(n);
            // Most of a sector is empty: prefer what holds something.
            let mut o = r.below(self.ss);
            for _ in 0..12 {
                if s[o] != 0 {
                    break;
                }
                o = r.below(self.ss);
            }
            match r.below(12) {
                0 | 1 => s[o] ^= 1 << r.below(8),
                2 => s[o] = r.odd() as u8,
                3..=5 => {
                    let v = (r.odd() as u16).to_le_bytes();
                    let o = o & !1;
                    s[o..o + 2].copy_from_slice(&v);
                }
                6 | 7 => {
                    let v = (r.odd() as u32).to_le_bytes();
                    let o = o & !3;
                    s[o..o + 4].copy_from_slice(&v);
                }
                // A number near the one there, or another number of the disk.
                8 => {
                    let o = o & !3;
                    let v = u32::from_le_bytes(s[o..o + 4].try_into().unwrap()).wrapping_add(r.below(9) as u32).wrapping_sub(4);
                    s[o..o + 4].copy_from_slice(&v.to_le_bytes());
                }
                9 => {
                    let v = (where_[r.below(where_.len())] as u32).to_le_bytes();
                    let o = o & !3;
                    s[o..o + 4].copy_from_slice(&v);
                }
                10 => s = self.sector(where_[r.below(where_.len())]),
                _ => match r.below(3) {
                    0 => s.fill(0),
                    1 => s.fill(0xff),
                    _ => s.iter_mut().for_each(|b| *b = r.next() as u8),
                },
            }
            self.over.borrow_mut().insert(n, s);
        }
    }
}

macro_rules! device {
    ($($c:ident)*) => {$(
        impl $c::BlockDevice for Disk {
            fn sector_size(&self) -> usize {
                self.ss()
            }
            fn sector_count(&self) -> u64 {
                self.sectors()
            }
            fn read(&self, lba: u64, buf: &mut [u8]) -> $c::Result<()> {
                if self.get(lba, buf) { Ok(()) } else { Err($c::Error::Io) }
            }
            fn write(&self, lba: u64, buf: &[u8]) -> $c::Result<()> {
                if self.put(lba, buf) { Ok(()) } else { Err($c::Error::Io) }
            }
        }
    )*};
}
device!(fat hpfs jfs ntfs exfat);

impl ext4::BlockDevice for Disk {
    fn sector_size(&self) -> usize {
        self.ss()
    }
    fn sector_count(&self) -> u64 {
        self.sectors()
    }
    fn read(&self, lba: u64, buf: &mut [u8]) -> ext4::Result<()> {
        if self.get(lba, buf) { Ok(()) } else { Err(ext4::Error::Io) }
    }
}

impl udf::BlockDevice for Disk {
    fn sector_count(&self) -> u64 {
        self.sectors()
    }
    fn read(&self, lba: u64, buf: &mut [u8]) -> udf::Result<()> {
        if self.get(lba, buf) { Ok(()) } else { Err(udf::Error::Io) }
    }
}
