//! What the volume remembers of directories that are searched more than
//! once: a hash of every name, so that a lookup reads the entries that may
//! be it instead of all of them, and creating a file in a directory of
//! thousands takes no longer than in an empty one.
//!
//! An index is never trusted for a hit: the entry on the disk is compared.
//! It is trusted for a miss, so it must know of every change: each one goes
//! through [`Volume::write_sector`], which tells [`Volume::sector_written`].
//! Changes that are not plainly one short name becoming another (long
//! names, several sectors at once, an end mark in the middle) make it
//! forget the index; the next lookup builds it again.

use super::*;
use alloc::collections::{BTreeMap, BTreeSet};

/// Directories and entries remembered at most.
const MAX_DIRS: usize = 64;
const MAX_ENTRIES: usize = 200_000;

/// What an entry is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Free,
    /// A file or directory without a long name.
    Short,
    /// One with (at least entries of one before it).
    Long,
    /// A part of a long name.
    Part,
    /// A label, "." or "..".
    Other,
}

#[derive(Default)]
pub(crate) struct DirIndex {
    /// Its clusters as far as read (none: the fixed root).
    clusters: Vec<u32>,
    /// By entry: what it is, and what tells it from another ([`Mark`]).
    entries: Vec<(Kind, Mark)>,
    /// Hashes of names, long and short, with their entries.
    names: BTreeSet<(u32, u32)>,
    /// An end mark follows `entries`; else there may be more.
    ended: bool,
}

/// The 11 bytes of a short name; of a part of a long one a hash of it all.
type Mark = [u8; 11];
const NONE: Mark = [0; 11];

/// All of them.
#[derive(Default)]
pub(crate) struct Indexes {
    /// By directory ([`dir_key`]). None: searched once, not indexed yet.
    dirs: BTreeMap<u32, Option<DirIndex>>,
    /// The sectors indexed, by the first of a run: directory, number of its
    /// first entry, sectors.
    runs: BTreeMap<u64, (u32, u32, u32)>,
    entries: usize,
}

impl Indexes {
    pub(crate) fn clear(&mut self) {
        self.dirs.clear();
        self.runs.clear();
        self.entries = 0;
    }

    pub(crate) fn drop_dir(&mut self, key: u32) {
        if let Some(Some(x)) = self.dirs.remove(&key) {
            self.entries -= x.entries.len();
            self.runs.retain(|_, r| r.0 != key);
        }
    }
}

fn hash(chars: impl Iterator<Item = char>) -> u32 {
    chars.fold(0x811c_9dc5, |h, c| (h ^ c.to_ascii_uppercase() as u32).wrapping_mul(0x0100_0193))
}

/// Of a short name, as it reads.
fn hash_short(m: &Mark) -> u32 {
    name::hash_83(m, |c| hash(c))
}

/// What `d` is, not knowing what is before it. None: the end mark.
fn classify(d: &[u8]) -> Option<(Kind, Mark)> {
    let mut m = NONE;
    let blank = |b: &[u8]| b.iter().all(|&c| c == b' ');
    Some(match d[0] {
        0 => return None,
        0xe5 => (Kind::Free, m),
        _ if d[11] == attr::LFN => {
            let h = d.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &c| (h ^ c as u64).wrapping_mul(0x100_0000_01b3));
            m[..8].copy_from_slice(&h.to_le_bytes());
            (Kind::Part, m)
        }
        _ if d[11] & attr::VOLUME != 0 => (Kind::Other, m),
        b'.' if blank(&d[1..11]) || (d[1] == b'.' && blank(&d[2..11])) => (Kind::Other, m),
        _ => {
            m.copy_from_slice(&d[..11]);
            (Kind::Short, m)
        }
    })
}

impl DirIndex {
    /// The first of the long-name parts right before entry `i`.
    fn parts_before(&self, i: usize) -> usize {
        self.entries[..i].iter().rposition(|e| e.0 != Kind::Part).map_or(0, |p| p + 1)
    }

    /// Add short entries and free ones from `d` on; false if one is more
    /// than that.
    fn append(&mut self, sec: &[u8]) -> bool {
        for d in sec.chunks_exact(32) {
            let Some((k, m)) = classify(d) else {
                self.ended = true;
                return true;
            };
            if k == Kind::Part || (k == Kind::Short && self.entries.last().is_some_and(|e| e.0 == Kind::Part)) {
                return false;
            }
            if k == Kind::Short {
                self.names.insert((hash_short(&m), self.entries.len() as u32));
            }
            self.entries.push((k, m));
        }
        true
    }

    /// Whether entry `i` is still what it was with `d` on the disk.
    fn same(&self, i: usize, d: &[u8]) -> bool {
        self.entries.get(i).is_some_and(|e| e.0 == Kind::Short && e.1 == d[..11] && d[11] & attr::VOLUME == 0)
    }

    /// The sector with entries from `first` on is now `sec`; false if the
    /// index cannot follow.
    fn sector(&mut self, first: usize, sec: &[u8]) -> bool {
        let known = self.entries.len();
        for (i, d) in sec.chunks_exact(32).enumerate().map(|(i, d)| (first + i, d)).take_while(|x| x.0 < known) {
            let Some(new) = classify(d) else { return false };
            let old = self.entries[i];
            let new = if old.0 == Kind::Long && new.0 == Kind::Short { (Kind::Long, new.1) } else { new };
            if old == new {
                continue;
            }
            let long = |k| matches!(k, Kind::Long | Kind::Part);
            if long(old.0) || long(new.0) || (i > 0 && self.entries[i - 1].0 == Kind::Part) {
                return false;
            }
            if old.0 == Kind::Short {
                self.names.remove(&(hash_short(&old.1), i as u32));
            }
            if new.0 == Kind::Short {
                self.names.insert((hash_short(&new.1), i as u32));
            }
            self.entries[i] = new;
        }
        if self.ended && (first..first + sec.len() / 32).contains(&known) {
            self.ended = false;
            return self.append(&sec[(known - first) * 32..]);
        }
        true
    }
}

impl<D: BlockDevice> Volume<D> {
    /// `buf` was written to `lba`; `only` the entry there is new, if known.
    pub(crate) fn sector_written(&self, lba: u64, buf: &[u8], only: Option<usize>) {
        let mut g = self.indexes.borrow_mut();
        let x = &mut *g;
        let n = (buf.len() / self.bps as usize).max(1) as u64;
        while let Some((&at, &(key, first, sectors))) = x.runs.range(..lba + n).next_back() {
            if at + sectors as u64 <= lba {
                return;
            }
            if n == 1 && buf.len() == self.bps as usize {
                if let Some(Some(d)) = x.dirs.get_mut(&key) {
                    let before = d.entries.len();
                    let first = (first as u64 + (lba - at) * (self.bps / 32) as u64) as usize;
                    // A file's size or date: most writes are that.
                    if only.is_some_and(|o| d.same(first + o / 32, &buf[o..o + 32])) {
                        return;
                    }
                    let ok = d.sector(first, buf);
                    x.entries += d.entries.len() - before;
                    if ok {
                        return;
                    }
                }
            }
            x.runs.remove(&at);
            x.drop_dir(key);
        }
    }

    /// Bring the index of `dir` up to its end. Ok(false): it has none.
    fn fill_index(&self, dir: Dir, key: u32, x: &mut Indexes) -> Result<bool> {
        let (per_sector, per_cluster) = (self.bps / 32, self.bps / 32 * self.spc);
        let mut sec = vec![0u8; self.bps as usize];
        loop {
            let Some(Some(d)) = x.dirs.get_mut(&key) else { return Ok(false) };
            if d.ended {
                return Ok(true);
            }
            let i = d.entries.len() as u32;
            if i % per_sector != 0 {
                return Ok(false);
            }
            let mut at = d.clusters.len().checked_sub(1).map(|n| (n as u32, d.clusters[n]));
            let Some((lba, _)) = self.entry_pos_from(dir, i, &mut at)? else { return Ok(true) };
            let run = match (dir, at) {
                (Dir::FixedRoot, _) if i == 0 => Some((self.root_start as u64, self.root_sectors)),
                (Dir::Cluster(_), Some((_, c))) if i % per_cluster == 0 => {
                    d.clusters.push(c);
                    Some((lba, self.spc))
                }
                _ => None,
            };
            if let Some((lba, n)) = run {
                // (On a damaged disk directories may share clusters.)
                if x.runs.insert(lba, (key, i, n)).is_some_and(|old| old.0 != key || old.1 != i) {
                    x.clear();
                    return Ok(false);
                }
            }
            self.read_sector(lba, &mut sec)?;
            for (k, e) in sec.chunks_exact(32).enumerate() {
                let Some((mut kind, m)) = classify(e) else {
                    d.ended = true;
                    break;
                };
                let n = i as usize + k;
                if kind == Kind::Short {
                    d.names.insert((hash_short(&m), n as u32));
                    let p = d.parts_before(n);
                    if p < n {
                        kind = Kind::Long;
                        self.scan_from(dir, p as u32, d.place(p as u32, per_cluster), |_, lfn, _| {
                            if !lfn.is_empty() {
                                d.names.insert((hash(char::decode_utf16(lfn.iter().copied()).map(|r| r.unwrap_or('?'))), n as u32));
                            }
                            true
                        })?;
                    }
                }
                d.entries.push((kind, m));
                x.entries += 1;
            }
            if x.entries > MAX_ENTRIES {
                x.clear();
                return Ok(false);
            }
        }
    }

    /// Look for `component` with the index of `dir`; None: there is none
    /// (yet), all entries must be looked at.
    pub(crate) fn find_indexed(&self, dir: Dir, key: u32, component: &str) -> Option<Option<Entry>> {
        let mut g = self.indexes.borrow_mut();
        let x = &mut *g;
        match x.dirs.get_mut(&key) {
            // A directory searched once is not worth it.
            None => {
                if x.dirs.len() >= MAX_DIRS {
                    x.clear();
                }
                x.dirs.insert(key, None);
                return None;
            }
            Some(d) => _ = d.get_or_insert_default(),
        }
        if !matches!(self.fill_index(dir, key, x), Ok(true)) {
            x.drop_dir(key);
            return None;
        }
        let Some(Some(d)) = x.dirs.get(&key) else { return None };
        let want83 = to_83(component);
        let mut at: Vec<u32> = Vec::new();
        for h in [Some(hash(component.chars())), want83.as_deref().map(|w| hash(w.chars()))].into_iter().flatten() {
            at.extend(d.names.range((h, 0)..=(h, u32::MAX)).map(|n| n.1));
        }
        // The first in the directory counts.
        at.sort_unstable();
        at.dedup();
        for i in at {
            let p = d.parts_before(i as usize) as u32;
            let mut found = None;
            let r = self.scan_from(dir, p, d.place(p, self.bps / 32 * self.spc), |raw, lfn, n| {
                if n == i && is_named(raw, lfn, component, want83.as_deref()) {
                    found = Some(self.entry_from(dir, raw, lfn, n));
                }
                true
            });
            if r.is_err() {
                return None;
            }
            if found.is_some() {
                return Some(found);
            }
        }
        Some(None)
    }

    /// Where the walk to entry `index` of `dir` may begin.
    pub(crate) fn indexed_place(&self, dir: Dir, index: u32) -> Option<(u32, u32)> {
        let g = self.indexes.try_borrow().ok()?;
        g.dirs.get(&dir_key(dir)?)?.as_ref()?.place(index, self.bps / 32 * self.spc)
    }

    /// The first free entry of `dir`, or the first behind those in use.
    pub(crate) fn indexed_free(&self, key: u32) -> Option<u32> {
        let g = self.indexes.borrow();
        let d = g.dirs.get(&key)?.as_ref()?;
        Some(d.entries.iter().position(|e| e.0 == Kind::Free).unwrap_or(d.entries.len()) as u32)
    }
}

impl DirIndex {
    fn place(&self, index: u32, per_cluster: u32) -> Option<(u32, u32)> {
        let n = (index / per_cluster).min((self.clusters.len() as u32).checked_sub(1)?);
        Some((n, self.clusters[n as usize]))
    }
}
