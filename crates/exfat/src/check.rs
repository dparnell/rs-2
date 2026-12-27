//! CHKDSK: walks the directory tree from the root, checks every entry
//! set (checksum, layout, name hash, sizes, cluster chain) and compares
//! the clusters owned with the allocation bitmap. [`Volume::repair`]
//! (CHKDSK /F) recomputes bad checksums and name hashes, drops sets that
//! make no sense, rewrites the bitmap from what is owned and marks the
//! volume clean.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::dir::{parse_sets, Bad};
use crate::layout::*;
use crate::{BlockDevice, Chain, Result, Volume};

#[derive(Debug, Default, Clone)]
pub struct Report {
    pub files: u64,
    pub dirs: u64,
    pub used_clusters: u64,
    /// Clusters of directories and of files.
    pub dir_clusters: u64,
    pub file_clusters: u64,
    pub free_clusters: u64,
    /// Clusters marked in use that nothing owns.
    pub lost_clusters: u64,
    pub problems: Vec<String>,
    /// Problems [`Volume::repair`] set right.
    pub fixed: u64,
}

impl Report {
    pub fn ok(&self) -> bool {
        self.problems.is_empty()
    }
}

/// A fix found while walking: (directory, byte offset of the set).
enum Fix {
    Checksum(Chain, usize),
    Hash(Chain, usize, u16),
    Drop(Chain, usize),
}

impl<D: BlockDevice> Volume<D> {
    /// Check the volume; changes nothing.
    pub fn check(&mut self) -> Result<Report> {
        Ok(self.walk()?.0)
    }

    /// Check and set right what can be (CHKDSK /F).
    pub fn repair(&mut self) -> Result<Report> {
        let ro = self.readonly;
        self.readonly = false;
        let r = self.repair_rw();
        self.readonly = ro;
        r
    }

    fn repair_rw(&mut self) -> Result<Report> {
        let (mut r, fixes, _) = self.walk()?;
        if r.ok() {
            return Ok(r);
        }
        self.check_writable()?;
        r.fixed = self.apply(fixes)?;
        // Sets fixed above own clusters too: walk again for the bitmap.
        let (_, _, owned) = self.walk()?;
        let mut changed = false;
        for c in 0..self.clusters {
            let i = c as usize;
            let used = owned[i / 8] & 1 << (i % 8) != 0;
            if self.is_free(c + FIRST) == used {
                self.mark(c + FIRST, used);
                changed = true;
            }
        }
        r.fixed += changed as u64;
        self.flush()?;
        self.mark_clean()?;
        r.free_clusters = self.free as u64;
        r.used_clusters = (self.clusters - self.free) as u64;
        Ok(r)
    }

    fn walk(&mut self) -> Result<(Report, Vec<Fix>, Vec<u8>)> {
        let mut r = Report::default();
        let mut owned = vec![0u8; self.bitmap.len()];
        let mut dup = 0u64;
        let mut claim = |v: &Self, cl: &[u32], what: &str, r: &mut Report| {
            for &c in cl {
                if !v.valid_cluster(c) {
                    r.problems.push(format!("{what}: cluster {c} out of range"));
                    return;
                }
                let i = (c - FIRST) as usize;
                if owned[i / 8] & 1 << (i % 8) != 0 {
                    dup += 1;
                    if dup <= 10 {
                        r.problems.push(format!("{what}: cluster {c} used twice"));
                    }
                }
                owned[i / 8] |= 1 << (i % 8);
            }
        };
        let bm = self.bitmap_chain.clone();
        claim(self, &bm, "allocation bitmap", &mut r);
        let uc = self.chain_clusters(self.upcase_chain)?;
        claim(self, &uc, "up-case table", &mut r);
        let mut fixes = Vec::new();
        let mut stack: Vec<(Chain, String)> = vec![(self.root_chain(), String::from("\\"))];
        // (A damaged directory can contain itself.)
        let mut seen = alloc::collections::BTreeSet::new();
        while let Some((d, path)) = stack.pop() {
            if !seen.insert(d.cluster) {
                r.problems.push(format!("{path}: the same directory as another"));
                continue;
            }
            let cl = match self.chain_clusters(d) {
                Ok(c) => c,
                Err(_) => {
                    r.problems.push(format!("{path}: directory's cluster chain is broken"));
                    continue;
                }
            };
            claim(self, &cl, &path, &mut r);
            r.dirs += 1;
            r.dir_clusters += cl.len() as u64;
            self.load_dir(d)?;
            let data = self.dirs[&d.cluster].data.clone();
            let mut sets = Vec::new();
            parse_sets(
                &data,
                |s, set| sets.push((s, set.to_vec())),
                |at, why| {
                    let p = at * DENTRY;
                    match why {
                        Bad::Checksum => {
                            r.problems.push(format!("{path}: entry set at {p} has a bad checksum"));
                            fixes.push(Fix::Checksum(d, p));
                        }
                        Bad::Layout => {
                            r.problems.push(format!("{path}: entry set at {p} is malformed"));
                            fixes.push(Fix::Drop(d, p));
                        }
                    }
                },
            );
            // A checksum fix makes the set readable: look at it again.
            for (s, set) in sets {
                let name = String::from_utf16_lossy(&s.name);
                let full = if path.ends_with('\\') { format!("{path}{name}") } else { format!("{path}\\{name}") };
                let p = s.at * DENTRY;
                let h = self.up.hash(&s.name);
                if h != s.hash {
                    r.problems.push(format!("{full}: name hash is wrong"));
                    fixes.push(Fix::Hash(d, p, h));
                }
                let e = crate::dir::entry_of(&set, &s.name, d, p as u64);
                if e.valid > e.size || rd64(&set[DENTRY..], stream::VALID) > e.size {
                    r.problems.push(format!("{full}: valid data length beyond the size"));
                }
                if e.data.cluster == 0 && e.size != 0 {
                    r.problems.push(format!("{full}: has a size but no clusters"));
                    continue;
                }
                match self.chain_clusters(e.data) {
                    Ok(cl) => {
                        if e.is_dir() {
                            if e.size % self.csize as u64 != 0 || e.size == 0 {
                                r.problems.push(format!("{full}: directory size {} is not whole clusters", e.size));
                            }
                            stack.push((e.data, full));
                        } else {
                            r.files += 1;
                            r.file_clusters += cl.len() as u64;
                            claim(self, &cl, &full, &mut r);
                        }
                    }
                    Err(_) => r.problems.push(format!("{full}: cluster chain is broken")),
                }
            }
        }
        // The bitmap against what is owned.
        let (mut lost, mut missing) = (0u64, 0u64);
        for c in 0..self.clusters as usize {
            let (o, m) = (owned[c / 8] & 1 << (c % 8) != 0, self.bitmap[c / 8] & 1 << (c % 8) != 0);
            match (o, m) {
                (true, false) => missing += 1,
                (false, true) => lost += 1,
                _ => {}
            }
        }
        if missing > 0 {
            r.problems.push(format!("{missing} clusters in use are marked free in the bitmap"));
        }
        if lost > 0 {
            r.problems.push(format!("{lost} clusters are marked in use but belong to nothing"));
        }
        r.lost_clusters = lost;
        if self.was_dirty() {
            r.problems.push(String::from("the volume is marked dirty"));
        }
        r.free_clusters = self.free as u64;
        r.used_clusters = (self.clusters - self.free) as u64;
        Ok((r, fixes, owned))
    }

    fn apply(&mut self, fixes: Vec<Fix>) -> Result<u64> {
        let mut n = 0;
        for f in fixes {
            let (d, p) = match f {
                Fix::Checksum(d, p) | Fix::Hash(d, p, _) | Fix::Drop(d, p) => (d, p),
            };
            self.load_dir(d)?;
            let data = &self.dirs[&d.cluster].data;
            let count = data[p + 1] as usize + 1;
            let end = (p + count * DENTRY).min(data.len());
            let mut set = data[p..end].to_vec();
            match f {
                Fix::Drop(..) => {
                    set.truncate(DENTRY);
                    set[0] &= !etype::IN_USE;
                }
                Fix::Hash(_, _, h) => {
                    wr16(&mut set[DENTRY..], stream::NAME_HASH, h);
                    let s = set_checksum(&set);
                    wr16(&mut set, file::CHECKSUM, s);
                }
                Fix::Checksum(..) => {
                    let s = set_checksum(&set);
                    wr16(&mut set, file::CHECKSUM, s);
                }
            }
            self.check_writable()?;
            self.dir_write(&d, p as u64, &set)?;
            // (A set that could not be found before can be now.)
            if let Some(dd) = self.dirs.get_mut(&d.cluster) {
                dd.index = None;
            }
            n += 1;
        }
        Ok(n)
    }
}
