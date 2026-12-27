//! Directories: the `$I30` index of file names, a B-tree whose root is
//! the `$INDEX_ROOT` attribute and whose other nodes are the `INDX`
//! blocks of `$INDEX_ALLOCATION`. Keys are `$FILE_NAME` values, ordered
//! by the volume's up-case table.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cmp::Ordering;

use crate::*;

/// Index entry flags.
const HAS_SUB: u16 = 1;
const LAST: u16 = 2;

/// How deep a directory's B-tree may go.
const MAX_DEPTH: usize = 32;

/// An index entry's key, decoded.
struct Key {
    mft: u64,
    name: Vec<u16>,
    ns: u8,
    attr: u32,
    size: u64,
    alloc: u64,
    created: u64,
    modified: u64,
    accessed: u64,
    ea: u32,
}

/// An index node's entries: (key or None for the last entry, subnode).
fn node_entries(b: &[u8], h: usize) -> Result<Vec<(Option<Key>, Option<u64>)>> {
    if h + 16 > b.len() {
        return Err(corrupt!());
    }
    let start = h + rd32(b, h) as usize;
    let end = (h + rd32(b, h + 4) as usize).min(b.len());
    let mut out = Vec::new();
    let mut p = start;
    while p + 16 <= end {
        let len = rd16(b, p + 8) as usize;
        let klen = rd16(b, p + 10) as usize;
        let flags = rd16(b, p + 12);
        if len < 16 || p + len > end {
            return Err(corrupt!());
        }
        let sub = if flags & HAS_SUB != 0 { Some(rd64(b, p + len - 8)) } else { None };
        if flags & LAST != 0 {
            out.push((None, sub));
            break;
        }
        if klen < 66 || p + 16 + klen > p + len {
            return Err(corrupt!());
        }
        let k = &b[p + 16..p + 16 + klen];
        let nl = k[64] as usize;
        if 66 + 2 * nl > klen {
            return Err(corrupt!());
        }
        out.push((
            Some(Key {
                mft: rd64(b, p) & 0xffff_ffff_ffff,
                name: (0..nl).map(|i| rd16(k, 66 + 2 * i)).collect(),
                ns: k[65],
                attr: rd32(k, 56),
                size: rd64(k, 48),
                alloc: rd64(k, 40),
                created: rd64(k, 8),
                modified: rd64(k, 16),
                accessed: rd64(k, 32),
                ea: rd32(k, 60),
            }),
            sub,
        ));
        p += len;
    }
    Ok(out)
}

impl<D: BlockDevice> Volume<D> {
    fn collate(&self, a: &[u16], b: &[u16]) -> Ordering {
        for (&x, &y) in a.iter().zip(b) {
            match self.up[x as usize].cmp(&self.up[y as usize]) {
                Ordering::Equal => {}
                o => return o,
            }
        }
        a.len().cmp(&b.len())
    }

    /// The index root's value and the index allocation stream of a
    /// directory.
    fn index_of(&mut self, dir: u64) -> Result<(Vec<u8>, Option<Stream>)> {
        let i30: Vec<u16> = "$I30".encode_utf16().collect();
        let attrs = self.all_attrs(dir)?;
        let root = Self::stream_of(&attrs, atype::INDEX_ROOT, &i30).and_then(|s| s.value).ok_or(Error::NotADirectory)?;
        Ok((root, Self::stream_of(&attrs, atype::INDEX_ALLOCATION, &i30)))
    }

    /// An INDX block, fixed up.
    fn block(&mut self, alloc: &Stream, vcn: u64) -> Result<Vec<u8>> {
        let unit = if self.idx_size >= self.csize { self.csize } else { 512 } as u64;
        let mut b = vec![0u8; self.idx_size as usize];
        let at = vcn.checked_mul(unit).ok_or_else(|| corrupt!())?;
        if self.read_stream(alloc, at, &mut b)? != b.len() {
            return Err(corrupt!());
        }
        fixup(&mut b, b"INDX")?;
        Ok(b)
    }

    /// The node below an entry.
    fn sub(&mut self, alloc: &Option<Stream>, vcn: u64) -> Result<Vec<(Option<Key>, Option<u64>)>> {
        let a = alloc.as_ref().ok_or_else(|| corrupt!())?;
        let b = self.block(a, vcn)?;
        node_entries(&b, 24)
    }

    /// Find `name` (case ignored) in directory `dir`: its record number
    /// and its name as stored (the long one, if `name` was the DOS name).
    pub fn find(&mut self, dir: u64, name: &[u16]) -> Result<Option<(u64, String)>> {
        let key = (dir, name.iter().map(|&c| self.up[c as usize]).collect::<Vec<u16>>());
        if let Some(r) = self.kept().names.get(&key) {
            return Ok(r.clone());
        }
        let r = self.find_in_index(dir, name)?;
        self.kept().names.insert(key, r.clone());
        Ok(r)
    }

    fn find_in_index(&mut self, dir: u64, name: &[u16]) -> Result<Option<(u64, String)>> {
        let (root, alloc) = self.index_of(dir)?;
        let mut node = node_entries(&root, 16)?;
        for _ in 0..MAX_DEPTH {
            let mut next = None;
            for (k, sub) in &node {
                let Some(k) = k else {
                    next = *sub;
                    break;
                };
                match self.collate(name, &k.name) {
                    Ordering::Greater => continue,
                    Ordering::Equal => {
                        let stored = if k.ns == ns::DOS { self.long_name(k.mft, dir)? } else { String::from_utf16_lossy(&k.name) };
                        return Ok(Some((k.mft, stored)));
                    }
                    Ordering::Less => {
                        next = *sub;
                        break;
                    }
                }
            }
            match next {
                Some(vcn) => node = self.sub(&alloc, vcn)?,
                None => return Ok(None),
            }
        }
        Err(corrupt!())
    }

    /// A file's Windows name in directory `dir`.
    fn long_name(&mut self, n: u64, dir: u64) -> Result<String> {
        let attrs = self.all_attrs(n)?;
        let mut best = None;
        for a in attrs.iter().filter(|a| a.ty == atype::FILE_NAME) {
            let Some(v) = &a.value else { continue };
            if v.len() < 66 || rd64(v, 0) & 0xffff_ffff_ffff != dir {
                continue;
            }
            let nl = v[64] as usize;
            if 66 + 2 * nl > v.len() {
                continue;
            }
            let u: Vec<u16> = (0..nl).map(|i| rd16(v, 66 + 2 * i)).collect();
            if v[65] != ns::DOS || best.is_none() {
                best = Some(String::from_utf16_lossy(&u));
            }
        }
        best.ok_or_else(|| corrupt!())
    }

    /// Every file and directory in a directory (DOS names and, in the
    /// root, metadata files left out), with what the index keeps of each.
    pub fn read_dir(&mut self, dir: &Entry) -> Result<Vec<Entry>> {
        if !dir.is_dir() {
            return Err(Error::NotADirectory);
        }
        let (root, alloc) = self.index_of(dir.mft)?;
        let mut keys = Vec::new();
        self.walk(node_entries(&root, 16)?, &alloc, &mut keys, 0)?;
        let mut out = Vec::new();
        for k in keys {
            if k.ns == ns::DOS || k.mft < rec::FIRST_USER || k.mft == dir.mft {
                continue;
            }
            let is_dir = k.attr & attr::DUP_DIRECTORY != 0;
            let a = (k.attr & 0xffff & !attr::DIRECTORY) | if is_dir { attr::DIRECTORY } else { 0 };
            out.push(Entry {
                name: String::from_utf16_lossy(&k.name),
                mft: k.mft,
                parent: dir.mft,
                attr: a,
                size: if is_dir { 0 } else { k.size },
                alloc: if is_dir { 0 } else { k.alloc },
                created: k.created,
                modified: k.modified,
                accessed: k.accessed,
                ea_size: if k.attr & attr::REPARSE == 0 && k.ea != 0 { k.ea + 4 } else { 0 },
            });
        }
        Ok(out)
    }

    fn walk(&mut self, node: Vec<(Option<Key>, Option<u64>)>, alloc: &Option<Stream>, out: &mut Vec<Key>, depth: usize) -> Result<()> {
        if depth > MAX_DEPTH {
            return Err(corrupt!());
        }
        for (k, sub) in node {
            if let Some(vcn) = sub {
                let n = self.sub(alloc, vcn)?;
                self.walk(n, alloc, out, depth + 1)?;
            }
            if let Some(k) = k {
                out.push(k);
            }
        }
        Ok(())
    }
}
