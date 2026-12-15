//! Cluster allocation: the allocation bitmap (one bit per cluster, the
//! only record of what is free), FAT chains, and contiguous runs that
//! need no chain.

use alloc::vec;
use alloc::vec::Vec;

use crate::layout::*;
use crate::{corrupt, BlockDevice, Chain, Error, Result, Volume, RUNS_KEPT};

impl<D: BlockDevice> Volume<D> {
    // ---- The FAT ----

    fn fat_sector(&mut self, c: u32) -> Result<(u64, usize)> {
        let off = self.fat_off + c as u64 * 4;
        let ss = self.ss as u64;
        let s = off / ss;
        if !self.fat_cache.contains_key(&s) {
            let mut b = vec![0u8; ss as usize];
            self.dev.read(s, &mut b)?;
            self.fat_cache.insert(s, (b, false));
        }
        Ok((s, (off % ss) as usize))
    }

    pub(crate) fn fat_get(&mut self, c: u32) -> Result<u32> {
        let (s, o) = self.fat_sector(c)?;
        Ok(rd32(&self.fat_cache[&s].0, o))
    }

    pub(crate) fn fat_set(&mut self, c: u32, v: u32) -> Result<()> {
        let (s, o) = self.fat_sector(c)?;
        let e = self.fat_cache.get_mut(&s).unwrap();
        wr32(&mut e.0, o, v);
        e.1 = true;
        Ok(())
    }

    /// The clusters of a chain, in order. A chain of size 0 (the root
    /// directory) runs to the FAT's end mark.
    pub(crate) fn chain_clusters(&mut self, ch: Chain) -> Result<Vec<u32>> {
        if ch.cluster == 0 {
            return Ok(Vec::new());
        }
        if !self.valid_cluster(ch.cluster) {
            return Err(corrupt!());
        }
        let want = ch.size.div_ceil(self.csize as u64);
        if ch.contiguous {
            if ch.cluster as u64 - FIRST as u64 + want > self.clusters as u64 {
                return Err(corrupt!());
            }
            return Ok((ch.cluster..ch.cluster + want as u32).collect());
        }
        if want > 0 {
            if let Some(r) = self.runs.get(&ch.cluster) {
                let n: u64 = r.iter().map(|&(_, n)| n as u64).sum();
                if n == want {
                    return Ok(r.iter().flat_map(|&(c, n)| c..c + n).collect());
                }
            }
        }
        let mut out = Vec::new();
        let mut c = ch.cluster;
        loop {
            out.push(c);
            if want > 0 && out.len() as u64 == want {
                break;
            }
            if out.len() > self.clusters as usize {
                return Err(corrupt!());
            }
            let n = self.fat_get(c)?;
            if n >= FAT_BAD {
                if want > 0 {
                    return Err(corrupt!());
                }
                break;
            }
            if !self.valid_cluster(n) {
                return Err(corrupt!());
            }
            c = n;
        }
        if want > 0 {
            if self.runs.len() >= RUNS_KEPT {
                self.runs.clear();
            }
            self.runs.insert(ch.cluster, to_runs(&out));
        }
        Ok(out)
    }

    /// A chain's clusters as (first cluster, count) runs.
    pub(crate) fn chain_runs(&mut self, ch: Chain) -> Result<Vec<(u32, u32)>> {
        if ch.contiguous && ch.cluster != 0 {
            let n = ch.size.div_ceil(self.csize as u64) as u32;
            return Ok(if n == 0 { Vec::new() } else { vec![(ch.cluster, n)] });
        }
        let want = ch.size.div_ceil(self.csize as u64);
        if want > 0 {
            if let Some(r) = self.runs.get(&ch.cluster) {
                if r.iter().map(|&(_, n)| n as u64).sum::<u64>() == want {
                    return Ok(r.clone());
                }
            }
        }
        Ok(to_runs(&self.chain_clusters(ch)?))
    }

    // ---- The bitmap ----

    pub(crate) fn is_free(&self, c: u32) -> bool {
        let i = (c - FIRST) as usize;
        self.bitmap[i / 8] & (1 << (i % 8)) == 0
    }

    pub(crate) fn mark(&mut self, c: u32, used: bool) {
        let i = (c - FIRST) as usize;
        let m = 1u8 << (i % 8);
        let was = self.bitmap[i / 8] & m != 0;
        if was == used {
            return;
        }
        if used {
            self.bitmap[i / 8] |= m;
            self.free -= 1;
        } else {
            self.bitmap[i / 8] &= !m;
            self.free += 1;
        }
        self.bitmap_dirty.insert((i / 8) as u64 / self.ss as u64);
    }

    pub(crate) fn free_run(&mut self, c: u32, n: u32) {
        for x in c..c + n {
            self.mark(x, false);
        }
        self.runs.remove(&c);
    }

    /// The first run of `n` free clusters from the hint on (wrapping),
    /// marked in use.
    pub(crate) fn alloc_contiguous(&mut self, n: u32) -> Option<u32> {
        if n == 0 || n > self.free {
            return None;
        }
        let total = self.clusters;
        let start = self.hint.max(FIRST) - FIRST;
        for pass in 0..2 {
            let (from, to) = if pass == 0 { (start, total) } else { (0, start.min(total)) };
            let mut i = from;
            while i < to {
                // Skip full bytes quickly.
                if i % 8 == 0 && i + 8 <= to && self.bitmap[(i / 8) as usize] == 0xff {
                    i += 8;
                    continue;
                }
                if !self.is_free(i + FIRST) {
                    i += 1;
                    continue;
                }
                let mut len = 1;
                while len < n && i + len < total && self.is_free(i + len + FIRST) {
                    len += 1;
                }
                if len == n {
                    for x in 0..n {
                        self.mark(i + x + FIRST, true);
                    }
                    self.hint = i + n + FIRST;
                    return Some(i + FIRST);
                }
                i += len;
            }
        }
        None
    }

    /// `n` free clusters, the first from `near` on, marked in use.
    fn alloc_pieces(&mut self, n: u32, near: u32) -> Result<Vec<u32>> {
        if n > self.free {
            return Err(Error::DiskFull);
        }
        let mut out = Vec::with_capacity(n as usize);
        let total = self.clusters;
        let start = if self.valid_cluster(near) { near - FIRST } else { self.hint.max(FIRST) - FIRST };
        let mut i = start;
        while out.len() < n as usize {
            if i % 8 == 0 && i + 8 <= total && self.bitmap[(i / 8) as usize] == 0xff {
                i += 8;
            } else {
                if self.is_free(i + FIRST) {
                    self.mark(i + FIRST, true);
                    out.push(i + FIRST);
                }
                i += 1;
            }
            if i >= total {
                i = 0;
            }
        }
        self.hint = out.last().map_or(self.hint, |&c| c + 1);
        Ok(out)
    }

    /// Give a chain `want` clusters, allocating or freeing at its end.
    /// `allow_contiguous`: a chain that starts empty may be a contiguous
    /// run without FAT entries (not for the root directory).
    pub(crate) fn resize(&mut self, ch: &mut Chain, want: u32, allow_contiguous: bool) -> Result<()> {
        let list = self.chain_clusters(*ch)?;
        let have = list.len() as u32;
        let cs = self.csize as u64;
        let root = ch.size == 0 && ch.cluster != 0;
        if want == have {
            if !root {
                ch.size = want as u64 * cs;
            }
            return Ok(());
        }
        self.runs.remove(&ch.cluster);
        if want < have {
            if ch.contiguous {
                self.free_run(ch.cluster + want, have - want);
            } else {
                for &c in &list[want as usize..] {
                    self.mark(c, false);
                    self.fat_set(c, 0)?;
                }
                if want > 0 {
                    self.fat_set(list[want as usize - 1], FAT_END)?;
                }
            }
            if want == 0 {
                ch.cluster = 0;
                ch.contiguous = false;
            }
            ch.size = want as u64 * cs;
            return Ok(());
        }
        let need = want - have;
        if need > self.free {
            return Err(Error::DiskFull);
        }
        if have == 0 {
            if allow_contiguous {
                if let Some(s) = self.alloc_contiguous(need) {
                    *ch = Chain { cluster: s, contiguous: true, size: want as u64 * cs };
                    return Ok(());
                }
            }
            let new = self.alloc_pieces(need, self.hint)?;
            self.link(&new)?;
            *ch = Chain { cluster: new[0], contiguous: false, size: want as u64 * cs };
            return Ok(());
        }
        let last = *list.last().unwrap();
        if ch.contiguous {
            let end = last as u64 + need as u64;
            if end < FIRST as u64 + self.clusters as u64 && (last + 1..=last + need).all(|c| self.is_free(c)) {
                for c in last + 1..=last + need {
                    self.mark(c, true);
                }
                ch.size = want as u64 * cs;
                return Ok(());
            }
            // No room after it: the run becomes a FAT chain.
            self.link(&list)?;
            ch.contiguous = false;
        }
        let new = self.alloc_pieces(need, last + 1)?;
        self.fat_set(last, new[0])?;
        self.link(&new)?;
        if !root {
            ch.size = want as u64 * cs;
        }
        Ok(())
    }

    /// Chain `cl` in the FAT, the last one ending the chain.
    fn link(&mut self, cl: &[u32]) -> Result<()> {
        for w in cl.windows(2) {
            self.fat_set(w[0], w[1])?;
        }
        if let Some(&l) = cl.last() {
            self.fat_set(l, FAT_END)?;
        }
        Ok(())
    }
}

pub(crate) fn to_runs(cl: &[u32]) -> Vec<(u32, u32)> {
    let mut r: Vec<(u32, u32)> = Vec::new();
    for &c in cl {
        match r.last_mut() {
            Some((s, n)) if *s + *n == c => *n += 1,
            _ => r.push((c, 1)),
        }
    }
    r
}
