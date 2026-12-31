//! Files whose pages are on a disk and only pass through memory.
//!
//! A page of a file is in memory, in a block of the disk, or in both. What
//! a program asks for and is not in memory makes [`Fs`]'s functions return
//! [`AWAY`]; the caller reads the blocks that [`Fs::absent`] or
//! [`Fs::edges`] name without holding the file system, hands them over with
//! [`Fs::install`] and tries again.
//!
//! What has changed goes out in a [`Batch`] ([`Fs::collect`]): every
//! changed page to a block that is free, never over the one it had, and
//! records that say so (log.rs). When all of it is on the disk
//! ([`Fs::landed`]) the old blocks can be used again. So the disk always
//! has a whole file system: the one before the batch or the one after it.
//!
//! A snapshot has blocks of two disks: its own, and ([`BASE`]) those of
//! what it was made from, which must not change any more.

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec::Vec;

use crate::errno::*;
use crate::fs::*;
use crate::log::{Rec, sum};

/// Not an error of Linux's: a page has to be read first.
pub const AWAY: Errno = 4090;
/// A page without a block.
pub const NONE: u32 = u32::MAX;
/// With this bit: a block of the disk below.
pub const BASE: u32 = 1 << 31;
/// Blocks a disk can have (4 TB).
pub const BLOCKS: u32 = 1 << 30;

/// Blocks not in use: runs of them, and all from `end` on.
#[derive(Default)]
pub struct Space {
    free: BTreeMap<u32, u32>,
    end: u32,
}

impl Space {
    /// All blocks but `used`, which are in order.
    fn new(used: &[u32]) -> Space {
        let mut s = Space::default();
        for &b in used {
            if b > s.end {
                s.free.insert(s.end, b - s.end);
            }
            s.end = b + 1;
        }
        s
    }

    /// Up to `n` blocks in a row.
    fn take(&mut self, n: u32) -> Option<(u32, u32)> {
        let good = n.min(16);
        let run = self.free.iter().find(|r| *r.1 >= good).map(|(&b, &l)| (b, l));
        // (Short ones are used before the disk grows by a lot.)
        let run = run.or_else(|| if self.free.len() > 4096 { self.free.iter().next().map(|(&b, &l)| (b, l)) } else { None });
        if let Some((b, l)) = run {
            self.free.remove(&b);
            let k = l.min(n);
            if l > k {
                self.free.insert(b + k, l - k);
            }
            return Some((b, k));
        }
        if n > BLOCKS - self.end {
            return None;
        }
        self.end += n;
        Some((self.end - n, n))
    }

    fn give(&mut self, b: u32) {
        let (mut b, mut n) = (b, 1);
        if let Some((&p, &l)) = self.free.range(..b).next_back() {
            if p + l == b {
                self.free.remove(&p);
                (b, n) = (p, l + 1);
            }
        }
        if let Some(l) = self.free.remove(&(b + n)) {
            n += l;
        }
        if b + n == self.end {
            self.end = b;
        } else {
            self.free.insert(b, n);
        }
    }

    /// The disk needs no more blocks than this.
    pub fn end(&self) -> u32 {
        self.end
    }
}

/// What a file system on a disk has besides its files.
#[derive(Default)]
pub struct Disk {
    pub space: Space,
    /// Pages whose block is not what they are.
    dirty: BTreeSet<(Ino, u64)>,
    /// Pages that programs may write without telling, and the sum of what
    /// each was when it was last looked at.
    pub(crate) loose: BTreeMap<(Ino, u64), u64>,
    /// Files whose size or time has changed without a record.
    sized: BTreeSet<Ino>,
    /// Files that have taken another's name: that is to be worth something
    /// after a power failure (they go out with the next batch).
    urgent: BTreeSet<Ino>,
    /// Blocks being written.
    flying: BTreeSet<u32>,
    /// Blocks given up since the last batch.
    gone: Vec<u32>,
    /// Blocks no file has any more, but a reader may be on its way to: the
    /// readers are counted in two groups, and the older blocks are free
    /// when the older group has gone.
    limbo: [Vec<u32>; 2],
    readers: [u32; 2],
    turn: usize,
    /// Pages in memory.
    pub(crate) resident: u64,
    hand: (Ino, u64),
}

impl Disk {
    /// A page goes for good.
    pub(crate) fn lose(&mut self, page: (Ino, u64), at: u32, had_page: bool) {
        self.dirty.remove(&page);
        if at & BASE == 0 {
            self.gone.push(at);
        }
        self.resident -= had_page as u64;
    }
    pub(crate) fn changed(&mut self, ino: Ino, index: u64) {
        self.dirty.insert((ino, index));
    }
    pub(crate) fn grown(&mut self, ino: Ino) {
        self.sized.insert(ino);
    }
    pub(crate) fn renamed(&mut self, ino: Ino) {
        self.urgent.insert(ino);
    }
}

/// What is to be written: first `pages`, each to its block, and `meta`
/// followed by the pages' records ([`Batch::records`]), in any order; then
/// the disk's own memory has to be emptied; then [`Fs::landed`].
pub struct Batch<P> {
    pub meta: Vec<u8>,
    /// (file, page, block, what it is)
    pub pages: Vec<(Ino, u64, u32, P)>,
    gone: Vec<u32>,
}

impl<P: Page> Batch<P> {
    pub fn is_empty(&self) -> bool {
        self.meta.is_empty() && self.pages.is_empty() && self.gone.is_empty()
    }

    /// All records. `sums`: of what was really written for each page.
    pub fn records(&self, sums: &[u64]) -> Vec<u8> {
        let mut b = self.meta.clone();
        let mut i = 0;
        while i < self.pages.len() {
            let (ino, index, block, _) = self.pages[i];
            let mut n = 1;
            while self.pages.get(i + n).is_some_and(|p| n < 4096 && (p.0, p.1, p.2) == (ino, index + n as u64, block + n as u32)) {
                n += 1;
            }
            let t: Vec<u8> = sums[i..i + n].iter().flat_map(|s| s.to_le_bytes()).collect();
            Rec::Pages { ino, index, block, sums: &t }.put(&mut b);
            i += n;
        }
        b
    }
}

impl<P: Page> Fs<P> {
    /// From here on its pages are on a disk of its own. For an empty file
    /// system, a replayed one ([`Fs::replay`], [`Fs::settled`]), or a
    /// snapshot of one on a disk. `log`: it is to be found there again (a
    /// snapshot's log starts with a [`Fs::dump`]).
    pub fn keep_on_disk(&mut self, log: bool) -> Result<(), Errno> {
        let mut used: Vec<u32> = self.slots().map(|s| s.2).filter(|&b| b & BASE == 0).collect();
        used.sort_unstable();
        if used.windows(2).any(|w| w[0] == w[1]) || used.last().is_some_and(|&b| b >= BLOCKS) {
            return Err(EPROTO);
        }
        self.disk = Some(Disk { space: Space::new(&used), ..Disk::default() });
        if log {
            self.start_log();
        }
        Ok(())
    }

    /// The pages among `n` from `first` on that have to be read: page and
    /// block.
    pub fn absent(&self, ino: Ino, first: u64, n: u64) -> Vec<(u64, u32)> {
        self.pages_of(ino).map_or(Vec::new(), |p| p.range(first..first.saturating_add(n)).filter(|(_, s)| s.page.is_none()).map(|(&i, s)| (i, s.at)).collect())
    }

    /// The same for a change that begins and ends at these bytes: of the
    /// pages there (and the file's last one) something stays.
    pub fn edges(&self, ino: Ino, at: &[u64]) -> Vec<(u64, u32)> {
        let size = self.stat(ino).map_or(0, |s| s.size);
        let mut v = Vec::new();
        for &b in at.iter().chain([&size]).filter(|b| **b % PAGE != 0) {
            v.extend(self.absent(ino, b / PAGE, 1));
        }
        v.sort_unstable();
        v.dedup();
        v
    }

    /// About to read blocks; [`Fs::done_reading`] gets the number back.
    pub fn reading(&mut self) -> usize {
        let Some(d) = &mut self.disk else { return 0 };
        d.readers[d.turn] += 1;
        d.turn
    }

    pub fn done_reading(&mut self, turn: usize) {
        if let Some(d) = &mut self.disk {
            d.readers[turn] -= 1;
        }
    }

    /// A page that was read from block `at` (between [`Fs::reading`] and
    /// [`Fs::done_reading`]), if it is still wanted.
    pub fn install(&mut self, ino: Ino, index: u64, at: u32, page: P) {
        if let Some(s) = self.slot_mut(ino, index) {
            if s.page.is_none() && s.at == at {
                // (Others have the page of a disk below too.)
                (s.page, s.cow, s.used) = (Some(page), at & BASE != 0, true);
                if let Some(d) = &mut self.disk {
                    d.resident += 1;
                }
            }
        }
    }

    /// Pages in memory; those among them that are not on the disk yet (at
    /// most).
    pub fn in_memory(&self) -> (u64, u64) {
        self.disk.as_ref().map_or((self.usage().0, 0), |d| (d.resident, d.dirty.len() as u64))
    }

    /// The disk has nothing from this block on.
    pub fn disk_end(&self) -> u32 {
        self.disk.as_ref().map_or(0, |d| d.space.end())
    }

    /// It needs this many blocks of the disk below.
    pub fn base_end(&self) -> u32 {
        self.slots().map(|s| s.2).filter(|&b| b != NONE && b & BASE != 0).map(|b| (b & !BASE) + 1).max().unwrap_or(0)
    }

    /// Blocks before that one that are free, or soon will be.
    pub fn disk_free(&self) -> u64 {
        self.disk.as_ref().map_or(0, |d| d.space.free.values().map(|&n| n as u64).sum::<u64>() + (d.gone.len() + d.limbo[0].len() + d.limbo[1].len()) as u64)
    }

    /// Everything that has changed (`only`: of the contents, this file's).
    /// The batch before must have landed.
    pub fn collect(&mut self, only: Option<Ino>, now: i64) -> Result<Batch<P>, Errno> {
        self.log_loose(only, now);
        let Some(d) = &mut self.disk else { return Ok(Batch { meta: Vec::new(), pages: Vec::new(), gone: Vec::new() }) };
        let mut files: Vec<Ino> = Vec::new();
        let (dirty, sized) = match only {
            None => (core::mem::take(&mut d.dirty), core::mem::take(&mut d.sized)),
            Some(i) => {
                files.push(i);
                files.extend(d.urgent.iter().copied().filter(|&u| u != i));
                let mut pages = BTreeSet::new();
                let mut sized = BTreeSet::new();
                for &f in &files {
                    let mut later = d.dirty.split_off(&(f, 0));
                    let mut rest = later.split_off(&(f + 1, 0));
                    d.dirty.append(&mut rest);
                    pages.append(&mut later);
                    if d.sized.remove(&f) {
                        sized.insert(f);
                    }
                }
                (pages, sized)
            }
        };
        d.urgent.clear();
        let mut pages: Vec<(Ino, u64, u32, P)> = Vec::with_capacity(dirty.len());
        for &(ino, index) in &dirty {
            if let Some(p) = self.slot_mut(ino, index).and_then(|s| s.page.clone()) {
                pages.push((ino, index, NONE, p));
            }
        }
        let mut done = 0;
        while done < pages.len() {
            let Some((b, n)) = self.disk.as_mut().unwrap().space.take((pages.len() - done) as u32) else {
                // No more blocks: as if nothing had happened.
                let d = self.disk.as_mut().unwrap();
                pages[..done].iter().for_each(|p| d.space.give(p.2));
                d.dirty.extend(dirty);
                d.sized.extend(sized);
                return Err(ENOSPC);
            };
            pages[done..done + n as usize].iter_mut().zip(b..).for_each(|(p, b)| p.2 = b);
            done += n as usize;
        }
        for &(ino, index, block, _) in &pages {
            let s = self.slot_mut(ino, index).unwrap();
            let old = core::mem::replace(&mut s.at, block);
            let d = self.disk.as_mut().unwrap();
            if old & BASE == 0 {
                d.gone.push(old);
            }
            d.flying.insert(block);
        }
        for ino in sized {
            if let Ok(st) = self.stat(ino) {
                self.record(Rec::Size { ino, size: st.size, now: st.mtime });
                self.record(Rec::Attr { st: &st });
            }
        }
        let meta = self.drain();
        Ok(Batch { meta, pages, gone: core::mem::take(&mut self.disk.as_mut().unwrap().gone) })
    }

    /// The batch is on the disk.
    pub fn landed(&mut self, b: Batch<P>) {
        let Some(d) = &mut self.disk else { return };
        for p in &b.pages {
            d.flying.remove(&p.2);
        }
        let new = d.turn;
        d.limbo[new].extend(b.gone);
        let old = new ^ 1;
        if d.readers[old] == 0 {
            core::mem::take(&mut d.limbo[old]).into_iter().for_each(|b| d.space.give(b));
            d.turn = old;
        }
    }

    /// Without a log no batch has to be waited for before blocks that were
    /// given up are free.
    pub fn tidy(&mut self) {
        if self.log.is_none() {
            let gone = self.disk.as_mut().map_or(Vec::new(), |d| core::mem::take(&mut d.gone));
            self.landed(Batch { meta: Vec::new(), pages: Vec::new(), gone });
        }
    }

    /// The batch cannot be written (nothing of it counts, whatever has
    /// arrived): its pages are changed ones again, for the next batch.
    pub fn failed(&mut self, b: Batch<P>) {
        for &(ino, index, block, _) in &b.pages {
            let still = self.slot_mut(ino, index).filter(|s| s.at == block).map(|s| s.at = NONE).is_some();
            let Some(d) = &mut self.disk else { return };
            d.flying.remove(&block);
            // (If not, the block is among d.gone.)
            if still {
                d.dirty.insert((ino, index));
                d.space.give(block);
            }
        }
        let Some(d) = &mut self.disk else { return };
        match &mut self.log {
            // The disk still says that these are in use.
            Some(l) => {
                d.gone.extend(b.gone);
                l.splice(..0, b.meta);
            }
            None => self.landed(Batch { meta: b.meta, pages: Vec::new(), gone: b.gone }),
        }
    }

    /// Take pages that have not been used lately and are on the disk out
    /// of memory: how many. Looks at `look` pages at most.
    pub fn evict(&mut self, want: u64, look: u64) -> u64 {
        let Some(mut d) = self.disk.take() else { return 0 };
        let (mut got, mut seen) = (0, 0);
        let mut from = d.hand;
        let mut around = false;
        while got < want && seen < look && d.resident > 0 {
            let mut stop = None;
            for (ino, p) in pages_from(&mut self.inodes, from.0) {
                let first = if ino == from.0 { from.1 } else { 0 };
                for (&i, s) in p.range_mut(first..) {
                    if got >= want || seen >= look {
                        stop = Some((ino, i));
                        break;
                    }
                    let Some(page) = &s.page else {
                        // (Quick, but not free.)
                        seen += (i % 16 == 0) as u64;
                        continue;
                    };
                    seen += 1;
                    let k = (ino, i);
                    if s.at == NONE || s.at & BASE == 0 && page.users() > 1 || d.flying.contains(&s.at) || d.dirty.contains(&k) || d.loose.contains_key(&k) {
                        continue;
                    }
                    if core::mem::take(&mut s.used) {
                        continue;
                    }
                    s.page = None;
                    d.resident -= 1;
                    got += 1;
                }
                if stop.is_some() {
                    break;
                }
            }
            match stop {
                Some(k) => from = k,
                // The end: once more from the start.
                None if around => {
                    from = (0, 0);
                    break;
                }
                None => (from, around) = ((0, 0), true),
            }
        }
        d.hand = from;
        self.disk = Some(d);
        got
    }
}

/// The sum that [`Batch::records`] wants of a page.
pub fn page_sum(d: &[u8]) -> u64 {
    sum(0, d)
}
