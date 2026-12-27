//! Changing indexes: the `$I30` B-trees of directories, and the view
//! indexes of `$Extend` (`$ObjId:$O`, `$Reparse:$R`) a deleted file
//! leaves entries in.
//!
//! An index is loaded node by node into an [`Ix`], changed there and
//! written back by [`Volume::ix_flush`]. Entries are inserted at a leaf;
//! a full node splits around its middle entry, which moves up; a full
//! root moves into a new block below a root that only points to it.
//! Deleting from a leaf that keeps entries just removes; any other delete
//! builds the whole tree again from its entries (rare: about one delete
//! in the size of a node).

use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec;
use alloc::vec::Vec;
use core::cmp::Ordering;

use crate::write::{protect, run_end};
use crate::*;

const HAS_SUB: u16 = 1;
const LAST: u16 = 2;

/// How entries are ordered.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Coll {
    /// `$FILE_NAME` keys: by the up-cased name, then the name as it is.
    FileName,
    /// Keys as arrays of 32-bit numbers ($O, $R).
    Ulongs,
}

/// An index entry: its first 8 bytes (a file reference, or in view
/// indexes the data's place), the key and anything after it, the node
/// below. The end entry of a node has no key.
#[derive(Clone, Debug)]
pub(crate) struct IEnt {
    pub head: [u8; 8],
    pub klen: usize,
    pub body: Vec<u8>,
    pub sub: Option<u64>,
    pub last: bool,
}

impl IEnt {
    /// A `$I30` entry: file reference and `$FILE_NAME` value.
    pub fn file(mref: u64, key: Vec<u8>) -> IEnt {
        IEnt { head: mref.to_le_bytes(), klen: key.len(), body: key, sub: None, last: false }
    }

    fn end(sub: Option<u64>) -> IEnt {
        IEnt { head: [0; 8], klen: 0, body: Vec::new(), sub, last: true }
    }

    pub fn key(&self) -> &[u8] {
        &self.body[..self.klen]
    }

    fn size(&self) -> usize {
        (16 + self.body.len()).next_multiple_of(8) + if self.sub.is_some() { 8 } else { 0 }
    }
}

fn parse_node(b: &[u8], h: usize) -> Result<Vec<IEnt>> {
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
        let sub = if flags & HAS_SUB != 0 {
            if len < 24 {
                return Err(corrupt!());
            }
            Some(rd64(b, p + len - 8))
        } else {
            None
        };
        if flags & LAST != 0 {
            out.push(IEnt::end(sub));
            return Ok(out);
        }
        let body_end = p + len - if sub.is_some() { 8 } else { 0 };
        if p + 16 + klen > body_end {
            return Err(corrupt!());
        }
        out.push(IEnt { head: b[p..p + 8].try_into().unwrap(), klen, body: b[p + 16..body_end].to_vec(), sub, last: false });
        p += len;
    }
    Err(corrupt!())
}

fn node_size(n: &[IEnt]) -> usize {
    n.iter().map(|e| e.size()).sum()
}

fn ser_node(n: &[IEnt]) -> Vec<u8> {
    let mut out = Vec::with_capacity(node_size(n));
    for e in n {
        let start = out.len();
        let len = e.size();
        out.extend_from_slice(&e.head);
        out.extend_from_slice(&(len as u16).to_le_bytes());
        out.extend_from_slice(&(e.klen as u16).to_le_bytes());
        let flags = if e.sub.is_some() { HAS_SUB } else { 0 } | if e.last { LAST } else { 0 };
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&[0, 0]);
        out.extend_from_slice(&e.body);
        out.resize(start + len - if e.sub.is_some() { 8 } else { 0 }, 0);
        if let Some(v) = e.sub {
            out.extend_from_slice(&v.to_le_bytes());
        }
    }
    out
}

/// The name in a `$FILE_NAME` key.
pub(crate) fn key_name(k: &[u8]) -> &[u8] {
    if k.len() < 66 {
        return &[];
    }
    let nl = k[64] as usize;
    &k[66..(66 + 2 * nl).min(k.len())]
}

pub(crate) fn coll_cmp(up: &[u16], c: Coll, a: &[u8], b: &[u8]) -> Ordering {
    match c {
        Coll::FileName => {
            let (x, y) = (key_name(a), key_name(b));
            let u = |s: &[u8], i: usize| u16::from_le_bytes([s[2 * i], s[2 * i + 1]]);
            let (n, m) = (x.len() / 2, y.len() / 2);
            for i in 0..n.min(m) {
                match up[u(x, i) as usize].cmp(&up[u(y, i) as usize]) {
                    Ordering::Equal => {}
                    o => return o,
                }
            }
            n.cmp(&m).then_with(|| {
                for i in 0..n {
                    match u(x, i).cmp(&u(y, i)) {
                        Ordering::Equal => {}
                        o => return o,
                    }
                }
                Ordering::Equal
            })
        }
        Coll::Ulongs => {
            for (p, q) in a.chunks(4).zip(b.chunks(4)) {
                let f = |c: &[u8]| c.iter().rev().fold(0u32, |v, &x| v << 8 | x as u32);
                match f(p).cmp(&f(q)) {
                    Ordering::Equal => {}
                    o => return o,
                }
            }
            a.len().cmp(&b.len())
        }
    }
}

/// An index being changed.
pub(crate) struct Ix {
    n: u64,
    name: Vec<u16>,
    coll: Coll,
    /// The index root's first 16 bytes (type, collation, block size).
    hdr: Vec<u8>,
    root: Vec<IEnt>,
    root_dirty: bool,
    blocks: BTreeMap<u64, Vec<IEnt>>,
    dirty: BTreeSet<u64>,
    /// `$INDEX_ALLOCATION`.
    alloc: Option<Attr>,
    alloc_dirty: bool,
    bitmap: Vec<u8>,
    bitmap_dirty: bool,
    root_room: usize,
    block_room: usize,
    /// Bytes per vcn of the blocks, and vcns per block.
    unit: u64,
    vpb: u64,
}

impl<D: BlockDevice> Volume<D> {
    /// Index `name` of file `n`, ordered by `coll`.
    pub(crate) fn ix_load(&mut self, n: u64, name: &[u16], coll: Coll) -> Result<Ix> {
        let fr = self.fr_load(n)?;
        let v = fr.attr(atype::INDEX_ROOT, name)?.and_then(|a| a.value).ok_or(Error::NotADirectory)?;
        if v.len() < 32 {
            return Err(corrupt!());
        }
        let root = parse_node(&v, 16)?;
        let alloc = fr.attr(atype::INDEX_ALLOCATION, name)?;
        if alloc.as_ref().is_some_and(|a| a.value.is_some() || run_end(&a.runs) * self.csize as u64 != a.alloc) {
            return Err(Error::Unsupported);
        }
        let bitmap = match fr.attr(atype::BITMAP, name)? {
            Some(Attr { value: Some(v), .. }) => v,
            Some(a) => {
                let s = Self::stream_of(core::slice::from_ref(&a), atype::BITMAP, name).ok_or_else(|| corrupt!())?;
                let mut b = vec![0u8; s.size as usize];
                self.read_stream(&s, 0, &mut b)?;
                b
            }
            None => Vec::new(),
        };
        let (used, root_len) = fr.usage(atype::INDEX_ROOT, name).ok_or_else(|| corrupt!())?;
        let reserve = if alloc.is_none() { 128 } else { 16 };
        let root_room = (self.rec_size as usize + root_len).saturating_sub(used + 32 + 32 + reserve);
        let is = self.idx_size as u64;
        let unit = if is >= self.csize as u64 { self.csize as u64 } else { 512 };
        let uc = is as usize / 512 + 1;
        let eo = (0x28 + 2 * uc).next_multiple_of(8);
        Ok(Ix {
            n,
            name: name.to_vec(),
            coll,
            hdr: v[..16].to_vec(),
            root,
            root_dirty: false,
            blocks: BTreeMap::new(),
            dirty: BTreeSet::new(),
            alloc,
            alloc_dirty: false,
            bitmap,
            bitmap_dirty: false,
            root_room,
            block_room: is as usize - eo,
            unit,
            vpb: is / unit,
        })
    }

    fn ix_node<'a>(&mut self, ix: &'a mut Ix, id: Option<u64>) -> Result<&'a mut Vec<IEnt>> {
        let Some(vcn) = id else { return Ok(&mut ix.root) };
        if !ix.blocks.contains_key(&vcn) {
            let a = ix.alloc.as_ref().ok_or_else(|| corrupt!())?;
            let mut b = vec![0u8; self.idx_size as usize];
            if (vcn * ix.unit + b.len() as u64) > a.alloc {
                return Err(corrupt!());
            }
            self.read_runs(&a.runs, vcn * ix.unit, &mut b)?;
            fixup(&mut b, b"INDX")?;
            ix.blocks.insert(vcn, parse_node(&b, 24)?);
        }
        Ok(ix.blocks.get_mut(&vcn).unwrap())
    }

    #[cfg(test)]
    pub(crate) fn ix_node_pub(&mut self, ix: &mut Ix, id: Option<u64>) -> Result<Vec<IEnt>> {
        Ok(self.ix_node(ix, id)?.clone())
    }

    fn ix_mark(ix: &mut Ix, id: Option<u64>) {
        match id {
            Some(v) => {
                ix.dirty.insert(v);
            }
            None => ix.root_dirty = true,
        }
    }

    /// Where `key` is, or would go: the path of (node, position) down to
    /// it, and whether it was found.
    fn ix_path(&mut self, ix: &mut Ix, key: &[u8]) -> Result<(Vec<(Option<u64>, usize)>, bool)> {
        let mut path = Vec::new();
        let mut cur = None;
        for _ in 0..64 {
            let coll = ix.coll;
            let node = self.ix_node(ix, cur)?;
            let mut pos = node.len() - 1;
            let mut found = false;
            for (i, x) in node.iter().enumerate() {
                if x.last {
                    pos = i;
                    break;
                }
                match coll_cmp(&self.up, coll, key, x.key()) {
                    Ordering::Greater => {}
                    o => {
                        pos = i;
                        found = o == Ordering::Equal;
                        break;
                    }
                }
            }
            let sub = node[pos].sub;
            path.push((cur, pos));
            if found {
                return Ok((path, true));
            }
            match sub {
                Some(v) => cur = Some(v),
                None => return Ok((path, false)),
            }
        }
        Err(corrupt!())
    }

    /// Insert an entry (an equal key is [`Error::Exists`]).
    pub(crate) fn ix_insert(&mut self, ix: &mut Ix, e: IEnt) -> Result<()> {
        let (path, found) = self.ix_path(ix, e.key())?;
        if found {
            return Err(Error::Exists);
        }
        let (leaf, pos) = *path.last().unwrap();
        self.ix_node(ix, leaf)?.insert(pos, e);
        Self::ix_mark(ix, leaf);
        self.ix_fit(ix, &path)
    }

    /// The nodes of `path` may have grown: split those that are too large,
    /// from the last up.
    fn ix_fit(&mut self, ix: &mut Ix, path: &[(Option<u64>, usize)]) -> Result<()> {
        for lvl in (0..path.len()).rev() {
            match path[lvl].0 {
                Some(vcn) => {
                    if node_size(self.ix_node(ix, Some(vcn))?) > ix.block_room {
                        let (p, ppos) = path[lvl - 1];
                        self.ix_split(ix, vcn, p, ppos)?;
                    }
                }
                None => {
                    if node_size(&ix.root) > ix.root_room {
                        let nv = self.ix_new_block(ix)?;
                        let ents = core::mem::replace(&mut ix.root, vec![IEnt::end(Some(nv))]);
                        ix.blocks.insert(nv, ents);
                        ix.dirty.insert(nv);
                        ix.root_dirty = true;
                        if node_size(&ix.blocks[&nv]) > ix.block_room {
                            self.ix_split(ix, nv, None, 0)?;
                        }
                    }
                }
            }
        }
        Ok(())
    }

    /// Split block `vcn` (below entry `ppos` of node `parent`): its first
    /// half moves to a new block, its middle entry up into the parent.
    fn ix_split(&mut self, ix: &mut Ix, vcn: u64, parent: Option<u64>, ppos: usize) -> Result<()> {
        let node = ix.blocks.remove(&vcn).unwrap();
        let total = node_size(&node);
        let mut acc = 0;
        let mut m = 0;
        for (i, x) in node.iter().enumerate() {
            if x.last {
                break;
            }
            acc += x.size();
            if acc > total / 2 {
                m = i;
                break;
            }
        }
        if node.len() < 3 {
            ix.blocks.insert(vcn, node);
            return Err(corrupt!());
        }
        let m = m.clamp(1, node.len() - 2);
        let mut med = node[m].clone();
        let mut left = node[..m].to_vec();
        left.push(IEnt::end(med.sub));
        let right = node[m + 1..].to_vec();
        let nv = match self.ix_new_block(ix) {
            Ok(v) => v,
            Err(e) => {
                ix.blocks.insert(vcn, node);
                return Err(e);
            }
        };
        ix.blocks.insert(nv, left);
        ix.blocks.insert(vcn, right);
        ix.dirty.insert(nv);
        ix.dirty.insert(vcn);
        med.sub = Some(nv);
        self.ix_node(ix, parent)?.insert(ppos, med);
        Self::ix_mark(ix, parent);
        Ok(())
    }

    /// A free block: its vcn.
    fn ix_new_block(&mut self, ix: &mut Ix) -> Result<u64> {
        let is = self.idx_size as u64;
        let nblocks = ix.alloc.as_ref().map_or(0, |a| a.alloc / is);
        let free = (0..nblocks).find(|&k| ix.bitmap.get((k / 8) as usize).is_none_or(|b| b >> (k % 8) & 1 == 0));
        let k = match free {
            Some(k) => k,
            None => {
                self.ix_grow(ix)?;
                nblocks
            }
        };
        let need = ((k / 64 + 1) * 8) as usize;
        if ix.bitmap.len() < need {
            ix.bitmap.resize(need, 0);
        }
        ix.bitmap[(k / 8) as usize] |= 1 << (k % 8);
        ix.bitmap_dirty = true;
        Ok(k * ix.vpb)
    }

    /// Add a block's worth of clusters to `$INDEX_ALLOCATION`.
    fn ix_grow(&mut self, ix: &mut Ix) -> Result<()> {
        let cs = self.csize as u64;
        let is = self.idx_size as u64;
        let mut a = ix.alloc.take().unwrap_or(Attr {
            ty: atype::INDEX_ALLOCATION,
            name: ix.name.clone(),
            flags: 0,
            value: None,
            lowest_vcn: 0,
            runs: Vec::new(),
            cu: 0,
            alloc: 0,
            size: 0,
            init: 0,
        });
        let add = is.div_ceil(cs).max(1);
        let hint = a.runs.iter().rev().find_map(|x| x.lcn.map(|l| l + x.len)).unwrap_or(self.wr.next_lcn);
        let got = match self.alloc_clusters(add, hint) {
            Ok(g) => g,
            Err(e) => {
                if a.alloc > 0 {
                    ix.alloc = Some(a);
                }
                return Err(e);
            }
        };
        let mut vcn = run_end(&a.runs);
        for (l, n) in got {
            a.runs.push(Run { vcn, lcn: Some(l), len: n });
            vcn += n;
        }
        a.runs = write::merge_runs(&a.runs);
        a.alloc = vcn * cs;
        a.size = a.alloc;
        a.init = a.alloc;
        ix.alloc = Some(a);
        ix.alloc_dirty = true;
        Ok(())
    }

    /// Remove the entry with `key`.
    pub(crate) fn ix_remove(&mut self, ix: &mut Ix, key: &[u8]) -> Result<()> {
        let (mut path, found) = self.ix_path(ix, key)?;
        if !found {
            return Err(Error::NotFound);
        }
        let (id, pos) = *path.last().unwrap();
        let Some(mut cur) = self.ix_node(ix, id)?[pos].sub else {
            return self.ix_take(ix, &path).map(|_| ());
        };
        // In an inner node the entry before it, which is in a leaf, takes
        // its place.
        loop {
            let node = self.ix_node(ix, Some(cur))?;
            let last = node.len() - 1;
            let sub = node[last].sub;
            if path.len() > 64 {
                return Err(corrupt!());
            }
            match sub {
                Some(v) => {
                    path.push((Some(cur), last));
                    cur = v;
                }
                // (Others may leave empty leaves.)
                None if last == 0 => return self.ix_rebuild(ix, Some(key)),
                None => {
                    path.push((Some(cur), last - 1));
                    break;
                }
            }
        }
        let before = self.ix_take(ix, &path)?;
        // That may have moved it.
        let (path, found) = self.ix_path(ix, key)?;
        if !found {
            return Err(corrupt!());
        }
        let (id, pos) = *path.last().unwrap();
        let node = self.ix_node(ix, id)?;
        if node[pos].sub.is_none() {
            self.ix_take(ix, &path)?;
            return self.ix_insert(ix, before);
        }
        node[pos] = IEnt { sub: node[pos].sub, ..before };
        Self::ix_mark(ix, id);
        self.ix_fit(ix, &path)
    }

    /// Take the entry at the end of `path`, in a leaf, out of the tree. A
    /// node left without entries goes: what separates it from its
    /// neighbour moves down into that.
    fn ix_take(&mut self, ix: &mut Ix, path: &[(Option<u64>, usize)]) -> Result<IEnt> {
        let (id, pos) = *path.last().unwrap();
        let out = self.ix_node(ix, id)?.remove(pos);
        Self::ix_mark(ix, id);
        for lvl in (1..path.len()).rev() {
            let id = path[lvl].0.ok_or_else(|| corrupt!())?;
            let node = self.ix_node(ix, Some(id))?;
            if node.len() > 1 {
                break;
            }
            let below = node[0].sub;
            let (pid, ppos) = path[lvl - 1];
            let p = self.ix_node(ix, pid)?;
            if p.len() == 1 {
                if pid.is_some() {
                    // (Not a tree this code makes.)
                    self.ix_rebuild(ix, None)?;
                    break;
                }
                // The only node below the root: the tree gets lower.
                p[0].sub = below;
                ix.root_dirty = true;
                Self::ix_free_block(ix, id);
                break;
            }
            let (to, tpos) = if p[ppos].last {
                let mut x = p.remove(ppos - 1);
                let left = x.sub.ok_or_else(|| corrupt!())?;
                p[ppos - 1].sub = Some(left);
                let l = self.ix_node(ix, Some(left))?;
                let end = l.last_mut().ok_or_else(|| corrupt!())?;
                x.sub = end.sub;
                end.sub = below;
                let at = l.len() - 1;
                l.insert(at, x);
                (left, ppos - 1)
            } else {
                let mut x = p.remove(ppos);
                let right = p[ppos].sub.ok_or_else(|| corrupt!())?;
                x.sub = below;
                self.ix_node(ix, Some(right))?.insert(0, x);
                (right, ppos)
            };
            Self::ix_mark(ix, pid);
            Self::ix_mark(ix, Some(to));
            Self::ix_free_block(ix, id);
            if node_size(&ix.blocks[&to]) > ix.block_room {
                self.ix_split(ix, to, pid, tpos)?;
                self.ix_fit(ix, &path[..lvl])?;
                break;
            }
        }
        Ok(out)
    }

    fn ix_free_block(ix: &mut Ix, vcn: u64) {
        let k = vcn / ix.vpb;
        if let Some(b) = ix.bitmap.get_mut((k / 8) as usize) {
            *b &= !(1 << (k % 8));
        }
        ix.bitmap_dirty = true;
        ix.blocks.remove(&vcn);
        ix.dirty.remove(&vcn);
    }

    /// Build the tree again, without the entry `key`.
    fn ix_rebuild(&mut self, ix: &mut Ix, key: Option<&[u8]>) -> Result<()> {
        let mut all = Vec::new();
        self.ix_collect(ix, None, &mut all, 0)?;
        let (up, coll) = (&self.up, ix.coll);
        all.retain(|x| key.is_none_or(|k| coll_cmp(up, coll, x.key(), k) != Ordering::Equal));
        ix.blocks.clear();
        ix.dirty.clear();
        ix.bitmap.fill(0);
        ix.bitmap_dirty = true;
        ix.root = vec![IEnt::end(None)];
        ix.root_dirty = true;
        for mut x in all {
            x.sub = None;
            self.ix_insert(ix, x)?;
        }
        Ok(())
    }

    /// Every entry, in order.
    pub(crate) fn ix_collect(&mut self, ix: &mut Ix, id: Option<u64>, out: &mut Vec<IEnt>, depth: usize) -> Result<()> {
        if depth > 32 {
            return Err(corrupt!());
        }
        let node = self.ix_node(ix, id)?.clone();
        for x in node {
            if let Some(v) = x.sub {
                self.ix_collect(ix, Some(v), out, depth + 1)?;
            }
            if !x.last {
                out.push(x);
            }
        }
        Ok(())
    }

    /// Replace the key (and what follows it) of the entry with `key`.
    pub(crate) fn ix_update(&mut self, ix: &mut Ix, key: &[u8], body: Vec<u8>, klen: usize) -> Result<()> {
        let (path, found) = self.ix_path(ix, key)?;
        if !found {
            return Err(Error::NotFound);
        }
        let (id, pos) = *path.last().unwrap();
        let node = self.ix_node(ix, id)?;
        let fits = node[pos].size() >= (16 + body.len()).next_multiple_of(8) + if node[pos].sub.is_some() { 8 } else { 0 };
        if !fits {
            return Err(Error::Unsupported);
        }
        node[pos].body = body;
        node[pos].klen = klen;
        Self::ix_mark(ix, id);
        Ok(())
    }

    /// Write the changed blocks, then the root, `$INDEX_ALLOCATION` and
    /// `$BITMAP`.
    pub(crate) fn ix_flush(&mut self, ix: &mut Ix) -> Result<()> {
        let is = self.idx_size as usize;
        let uc = is / 512 + 1;
        let eo = (0x28 + 2 * uc).next_multiple_of(8) - 24;
        let dirty: Vec<u64> = ix.dirty.iter().copied().collect();
        for vcn in dirty {
            let Some(node) = ix.blocks.get(&vcn) else { continue };
            let nb = ser_node(node);
            let mut b = vec![0u8; is];
            b[..4].copy_from_slice(b"INDX");
            wr16(&mut b, 4, 0x28);
            wr16(&mut b, 6, uc as u16);
            wr64(&mut b, 16, vcn);
            wr32(&mut b, 24, eo as u32);
            wr32(&mut b, 28, (eo + nb.len()) as u32);
            wr32(&mut b, 32, (is - 24) as u32);
            b[36] = node.iter().any(|e| e.sub.is_some()) as u8;
            b[24 + eo..24 + eo + nb.len()].copy_from_slice(&nb);
            self.wr.usn = self.wr.usn.wrapping_add(1);
            protect(&mut b, self.wr.usn);
            let a = ix.alloc.as_ref().ok_or_else(|| corrupt!())?;
            self.write_runs(&a.runs, vcn * ix.unit, &b)?;
        }
        ix.dirty.clear();
        if ix.root_dirty || ix.alloc_dirty {
            let mut fr = self.fr_load(ix.n)?;
            if ix.root_dirty {
                let nb = ser_node(&ix.root);
                let mut v = ix.hdr.clone();
                v.resize(32, 0);
                wr32(&mut v, 16, 16);
                wr32(&mut v, 20, 16 + nb.len() as u32);
                wr32(&mut v, 24, 16 + nb.len() as u32);
                v[28] = ix.root.iter().any(|e| e.sub.is_some()) as u8;
                v.extend_from_slice(&nb);
                fr.set_res(atype::INDEX_ROOT, &ix.name, &v, 0, true)?;
            }
            if ix.alloc_dirty {
                let a = ix.alloc.as_ref().unwrap();
                fr.set_non(atype::INDEX_ALLOCATION, &ix.name, 0, 0, &a.runs, a.alloc, a.size, a.init)?;
            }
            self.fr_put(fr)?;
            ix.root_dirty = false;
            ix.alloc_dirty = false;
        }
        if ix.bitmap_dirty {
            let bm = ix.bitmap.clone();
            self.set_value(ix.n, atype::BITMAP, &ix.name, &bm)?;
            ix.bitmap_dirty = false;
        }
        Ok(())
    }

    /// The first entry `pred` accepts, in index `name` of file `n`.
    pub(crate) fn ix_find_by(&mut self, ix: &mut Ix, pred: impl Fn(&IEnt) -> bool) -> Result<Option<IEnt>> {
        let mut all = Vec::new();
        self.ix_collect(ix, None, &mut all, 0)?;
        Ok(all.into_iter().find(|e| pred(e)))
    }

    /// Is the index empty?
    pub(crate) fn ix_empty(&mut self, ix: &mut Ix) -> Result<bool> {
        let mut all = Vec::new();
        self.ix_collect(ix, None, &mut all, 0)?;
        Ok(all.is_empty())
    }
}
