//! Directories: entry sets (a file entry, a stream extension entry and
//! the name entries, then any other secondary entries), read whole into
//! a cache and written back entry by entry.

use alloc::collections::BTreeSet;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::layout::*;
use crate::{corrupt, BlockDevice, Chain, DirData, Entry, Error, Result, Slot, Time, Volume, DIR_CACHE_BYTES};

/// An entry set found in a directory's data.
pub(crate) struct RawSet {
    /// Slot index of the file entry.
    pub at: usize,
    pub name: Vec<u16>,
    pub hash: u16,
}

/// What [`parse_sets`] finds wrong with a set (CHKDSK).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Bad {
    Checksum,
    Layout,
}

/// Walk a directory's entry sets. `f` gets each well-formed set (and the
/// set's bytes); sets that are not are reported to `bad` and skipped one
/// entry at a time.
pub(crate) fn parse_sets(d: &[u8], mut f: impl FnMut(RawSet, &[u8]), mut bad: impl FnMut(usize, Bad)) {
    let n = d.len() / DENTRY;
    let mut i = 0;
    while i < n {
        let t = d[i * DENTRY];
        if t == etype::END {
            break;
        }
        if t != etype::FILE {
            // Other primary entries (bitmap, up-case table, label, GUID),
            // unused entries and stray secondaries.
            i += 1;
            continue;
        }
        let count = d[i * DENTRY + 1] as usize;
        let total = count + 1;
        if count < 2 || i + total > n {
            bad(i, Bad::Layout);
            i += 1;
            continue;
        }
        let set = &d[i * DENTRY..(i + total) * DENTRY];
        let s = &set[DENTRY..2 * DENTRY];
        let len = s[stream::NAME_LEN] as usize;
        let names = len.div_ceil(NAME_CHARS);
        let layout_ok = s[0] == etype::STREAM
            && len > 0
            && count > names
            && (0..names).all(|k| set[(2 + k) * DENTRY] == etype::NAME)
            && set[DENTRY..].chunks_exact(DENTRY).all(|e| e[0] & etype::IN_USE != 0 && e[0] & etype::SECONDARY != 0);
        if !layout_ok {
            bad(i, Bad::Layout);
            i += 1;
            continue;
        }
        if rd16(set, file::CHECKSUM) != set_checksum(set) {
            bad(i, Bad::Checksum);
            i += 1;
            continue;
        }
        let mut name = Vec::with_capacity(len);
        for k in 0..names {
            let e = &set[(2 + k) * DENTRY..(3 + k) * DENTRY];
            for c in 0..NAME_CHARS {
                if name.len() < len {
                    name.push(rd16(e, 2 + 2 * c));
                }
            }
        }
        f(RawSet { at: i, name, hash: rd16(s, stream::NAME_HASH) }, set);
        i += total;
    }
}

/// The entry a set describes.
pub(crate) fn entry_of(set: &[u8], name: &[u16], dir: Chain, pos: u64) -> Entry {
    let s = &set[DENTRY..2 * DENTRY];
    let flags = s[stream::FLAGS];
    let size = rd64(s, stream::SIZE);
    let attr = rd16(set, file::ATTR);
    let cluster = rd32(s, stream::CLUSTER);
    Entry {
        name: String::from_utf16_lossy(name),
        attr,
        size,
        valid: rd64(s, stream::VALID).min(size),
        data: Chain { cluster, contiguous: flags & stream::NO_FAT_CHAIN != 0 && cluster != 0, size },
        created: Time { dos: rd32(set, file::CREATED), utc: set[file::CREATED_UTC] },
        modified: Time { dos: rd32(set, file::MODIFIED), utc: set[file::MODIFIED_UTC] },
        accessed: Time { dos: rd32(set, file::ACCESSED), utc: set[file::ACCESSED_UTC] },
        created_10ms: set[file::CREATED_10MS],
        modified_10ms: set[file::MODIFIED_10MS],
        slot: Some(Slot { dir, pos, entries: (set.len() / DENTRY) as u8 }),
    }
}

impl<D: BlockDevice> Volume<D> {
    /// A directory chain as it is now (directories that grew since `d`
    /// was read are found by their first cluster).
    pub(crate) fn current(&self, d: Chain) -> Chain {
        self.dir_chains.get(&d.cluster).copied().unwrap_or(d)
    }

    /// Bring a directory's data into the cache.
    pub(crate) fn load_dir(&mut self, d: Chain) -> Result<()> {
        let d = self.current(d);
        if self.dirs.contains_key(&d.cluster) {
            return Ok(());
        }
        let cl = self.chain_clusters(d)?;
        if cl.is_empty() {
            return Err(corrupt!());
        }
        let mut data = vec![0u8; cl.len() << self.cshift];
        self.read_clusters(&cl, &mut data)?;
        if self.dir_bytes + data.len() > DIR_CACHE_BYTES {
            self.dirs.clear();
            self.dir_bytes = 0;
        }
        self.dir_bytes += data.len();
        self.dirs.insert(d.cluster, DirData { data, clusters: cl, index: None });
        Ok(())
    }

    /// Write `bytes` at `pos` in a directory (cache and disk).
    pub(crate) fn dir_write(&mut self, d: &Chain, pos: u64, bytes: &[u8]) -> Result<()> {
        self.load_dir(*d)?;
        let cs = self.csize as u64;
        let dd = self.dirs.get_mut(&d.cluster).unwrap();
        let p = pos as usize;
        if p + bytes.len() > dd.data.len() {
            return Err(corrupt!());
        }
        dd.data[p..p + bytes.len()].copy_from_slice(bytes);
        let mut pieces = Vec::new();
        let mut o = 0u64;
        while o < bytes.len() as u64 {
            let at = pos + o;
            let c = dd.clusters[(at / cs) as usize];
            let n = (cs - at % cs).min(bytes.len() as u64 - o);
            pieces.push((c, at % cs, o as usize, n as usize));
            o += n;
        }
        for (c, within, from, n) in pieces {
            self.write_at(self.cluster_off(c) + within, &bytes[from..from + n])?;
        }
        Ok(())
    }

    /// Every file and directory in a directory.
    pub fn read_dir(&mut self, dir: &Entry) -> Result<Vec<Entry>> {
        if !dir.is_dir() {
            return Err(Error::NotADirectory);
        }
        let d = self.current(Self::dir_chain(dir));
        self.load_dir(d)?;
        let data = &self.dirs[&d.cluster].data;
        let mut out = Vec::new();
        parse_sets(data, |s, set| out.push(entry_of(set, &s.name, d, (s.at * DENTRY) as u64)), |_, _| {});
        Ok(out)
    }

    /// The entry named `name` (case ignored) in directory `d`.
    pub fn find(&mut self, d: &Chain, name: &[u16]) -> Result<Option<Entry>> {
        let d = self.current(*d);
        // Answers kept until the next write.
        let w = self.writes.get();
        if self.names_at != w || self.names.len() >= 4096 {
            self.names.clear();
            self.names_at = w;
        }
        let key = (d.cluster, name.iter().map(|&c| self.up.up(c)).collect::<Vec<u16>>());
        if let Some(e) = self.names.get(&key) {
            return Ok(e.clone());
        }
        let r = self.find_scan(d, name)?;
        // (Reading the directory in writes nothing.)
        self.names.insert(key, r.clone());
        Ok(r)
    }

    fn find_scan(&mut self, d: Chain, name: &[u16]) -> Result<Option<Entry>> {
        self.load_dir(d)?;
        let hash = self.up.hash(name);
        let dd = self.dirs.get_mut(&d.cluster).unwrap();
        let data = &dd.data;
        let index = dd.index.get_or_insert_with(|| {
            let mut x = BTreeSet::new();
            parse_sets(
                data,
                |s, _| {
                    x.insert((s.hash, s.at as u32));
                },
                |_, _| {},
            );
            x
        });
        let up = &self.up;
        let mut found = None;
        for &(_, at) in index.range((hash, 0)..=(hash, u32::MAX)) {
            // (What is at `at` now may be another set, or none.)
            let from = at as usize * DENTRY;
            let Some(set) = data.get(from..from + 2 * DENTRY).filter(|b| b[0] == etype::FILE) else { continue };
            let end = (from + (set[1] as usize + 1) * DENTRY).min(data.len());
            parse_sets(
                &data[from..end],
                |s, set| {
                    if found.is_none() && s.at == 0 && s.hash == hash && up.eq(&s.name, name) {
                        found = Some(entry_of(set, &s.name, d, from as u64));
                    }
                },
                |_, _| {},
            );
            if found.is_some() {
                break;
            }
        }
        Ok(found)
    }

    /// The byte offset of `n` free entries in a row, growing the
    /// directory if it has none. `dir` is updated when it grows.
    pub(crate) fn free_slots(&mut self, dir: &mut Entry, n: usize) -> Result<usize> {
        loop {
            let d = self.current(Self::dir_chain(dir));
            self.load_dir(d)?;
            let data = &self.dirs[&d.cluster].data;
            let mut run = 0;
            for (i, e) in data.chunks_exact(DENTRY).enumerate() {
                if e[0] & etype::IN_USE == 0 {
                    run += 1;
                    if run == n {
                        return Ok((i + 1 - n) * DENTRY);
                    }
                } else {
                    run = 0;
                }
            }
            self.grow_dir(dir)?;
        }
    }

    /// Add a zeroed cluster to a directory.
    fn grow_dir(&mut self, dir: &mut Entry) -> Result<()> {
        let root = dir.slot.is_none();
        let mut ch = self.current(Self::dir_chain(dir));
        let have = self.chain_clusters(ch)?;
        if (have.len() as u64 + 1) << self.cshift > 256 << 20 {
            return Err(Error::DiskFull);
        }
        let first = ch.cluster;
        self.resize(&mut ch, have.len() as u32 + 1, !root)?;
        let cl = self.chain_clusters(ch)?;
        let last = *cl.last().unwrap();
        let zero = vec![0u8; self.csize as usize];
        self.write_at(self.cluster_off(last), &zero)?;
        if let Some(dd) = self.dirs.get_mut(&first) {
            dd.data.extend_from_slice(&zero);
            dd.clusters = cl;
            self.dir_bytes += zero.len();
        }
        if root {
            ch.size = 0;
        } else {
            dir.data = ch;
            dir.size = ch.size;
            dir.valid = ch.size;
            self.write_set(dir)?;
        }
        self.dir_chains.insert(first, ch);
        Ok(())
    }

    /// Build the entry set of `e` named `name`.
    pub(crate) fn build_set(&self, e: &Entry, name: &[u16]) -> Vec<u8> {
        let names = name.len().div_ceil(NAME_CHARS);
        let total = 2 + names;
        let mut set = vec![0u8; total * DENTRY];
        set[0] = etype::FILE;
        set[file::COUNT] = (total - 1) as u8;
        self.fill_set(&mut set, e);
        let s = &mut set[DENTRY..2 * DENTRY];
        s[0] = etype::STREAM;
        s[stream::NAME_LEN] = name.len() as u8;
        wr16(s, stream::NAME_HASH, self.up.hash(name));
        for (k, chunk) in name.chunks(NAME_CHARS).enumerate() {
            let ne = &mut set[(2 + k) * DENTRY..(3 + k) * DENTRY];
            ne[0] = etype::NAME;
            for (i, &c) in chunk.iter().enumerate() {
                wr16(ne, 2 + 2 * i, c);
            }
        }
        let sum = set_checksum(&set);
        wr16(&mut set, file::CHECKSUM, sum);
        set
    }

    /// Store `e`'s attributes, times, sizes and chain in its set's file
    /// and stream extension entries (not the checksum).
    fn fill_set(&self, set: &mut [u8], e: &Entry) {
        wr16(set, file::ATTR, e.attr);
        for (t, at, utc) in [
            (e.created, file::CREATED, file::CREATED_UTC),
            (e.modified, file::MODIFIED, file::MODIFIED_UTC),
            (e.accessed, file::ACCESSED, file::ACCESSED_UTC),
        ] {
            wr32(set, at, t.dos);
            set[utc] = t.utc;
        }
        set[file::CREATED_10MS] = e.created_10ms;
        set[file::MODIFIED_10MS] = e.modified_10ms;
        let s = &mut set[DENTRY..2 * DENTRY];
        s[stream::FLAGS] = stream::ALLOC_POSSIBLE | if e.data.contiguous { stream::NO_FAT_CHAIN } else { 0 };
        wr64(s, stream::VALID, e.valid);
        wr32(s, stream::CLUSTER, e.data.cluster);
        wr64(s, stream::SIZE, e.size);
    }

    /// Put `e` in directory `dir` as `name`; sets `e.slot`.
    pub(crate) fn insert(&mut self, dir: &Entry, name: &[u16], e: &mut Entry) -> Result<()> {
        let set = self.build_set(e, name);
        let mut dir = dir.clone();
        let pos = self.free_slots(&mut dir, set.len() / DENTRY)?;
        let d = self.current(Self::dir_chain(&dir));
        self.dir_write(&d, pos as u64, &set)?;
        if let Some(x) = self.dirs.get_mut(&d.cluster).and_then(|dd| dd.index.as_mut()) {
            x.insert((rd16(&set[DENTRY..], stream::NAME_HASH), (pos / DENTRY) as u32));
        }
        e.slot = Some(Slot { dir: d, pos: pos as u64, entries: (set.len() / DENTRY) as u8 });
        if e.is_dir() {
            self.dir_chains.insert(e.data.cluster, e.data);
        }
        Ok(())
    }

    /// The set of `e` as it is on disk.
    fn read_set(&mut self, e: &Entry) -> Result<(Slot, Vec<u8>)> {
        let slot = e.slot.ok_or(Error::AccessDenied)?;
        let d = self.current(slot.dir);
        self.load_dir(d)?;
        let data = &self.dirs[&d.cluster].data;
        let p = slot.pos as usize;
        let len = slot.entries as usize * DENTRY;
        if p + len > data.len() || data[p] != etype::FILE || data[p + 1] as usize + 1 != slot.entries as usize {
            return Err(corrupt!());
        }
        Ok((Slot { dir: d, ..slot }, data[p..p + len].to_vec()))
    }

    /// Write `e`'s fields back to its set.
    pub(crate) fn write_set(&mut self, e: &Entry) -> Result<()> {
        let (slot, mut set) = self.read_set(e)?;
        self.fill_set(&mut set, e);
        let sum = set_checksum(&set);
        wr16(&mut set, file::CHECKSUM, sum);
        self.dir_write(&slot.dir, slot.pos, &set)
    }

    /// Mark `e`'s set unused; with `free_data` its clusters go too.
    pub(crate) fn remove(&mut self, e: &Entry, free_data: bool) -> Result<()> {
        let (slot, mut set) = self.read_set(e)?;
        for k in 0..slot.entries as usize {
            set[k * DENTRY] &= !etype::IN_USE;
        }
        self.dir_write(&slot.dir, slot.pos, &set)?;
        if let Some(x) = self.dirs.get_mut(&slot.dir.cluster).and_then(|dd| dd.index.as_mut()) {
            x.remove(&(rd16(&set[DENTRY..], stream::NAME_HASH), (slot.pos / DENTRY as u64) as u32));
        }
        if free_data && e.data.cluster != 0 {
            let mut ch = if e.is_dir() { self.current(e.data) } else { e.data };
            self.resize(&mut ch, 0, true)?;
            self.dir_chains.remove(&e.data.cluster);
        }
        Ok(())
    }
}
