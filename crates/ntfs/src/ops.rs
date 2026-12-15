//! Writing, the file operations: create, mkdir, delete, rmdir, rename,
//! times and attributes, extended attributes and the label.
//!
//! New names go in the Win32 namespace (Win32-and-DOS when the name is a
//! valid upper-case 8.3 name already); no separate DOS name is made, as
//! on a Windows volume with 8.3 names turned off. A new file takes its
//! directory's security id. The index entries' copies of a file's times,
//! sizes and attributes are brought up to date by [`Volume::update_entry`];
//! the copies in the `$FILE_NAME` attributes only when the name changes,
//! as Windows does.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cmp::Ordering;

use crate::ixwrite::{coll_cmp, Coll, IEnt};
use crate::write::{res_attr, Rec};
use crate::*;

const I30: [u16; 4] = [b'$' as u16, b'I' as u16, b'3' as u16, b'0' as u16];

/// A file's duplicated information (in its `$FILE_NAME`s and index
/// entries).
#[derive(Default)]
struct Dup {
    created: u64,
    modified: u64,
    changed: u64,
    accessed: u64,
    alloc: u64,
    size: u64,
    attr: u32,
    ea: u32,
}

/// A `$FILE_NAME` value.
fn fname(parent: u64, name: &[u16], ns: u8, d: &Dup) -> Vec<u8> {
    let mut v = vec![0u8; 66 + 2 * name.len()];
    wr64(&mut v, 0, parent);
    wr64(&mut v, 8, d.created);
    wr64(&mut v, 16, d.modified);
    wr64(&mut v, 24, d.changed);
    wr64(&mut v, 32, d.accessed);
    wr64(&mut v, 40, d.alloc);
    wr64(&mut v, 48, d.size);
    wr32(&mut v, 56, d.attr);
    wr32(&mut v, 60, d.ea);
    v[64] = name.len() as u8;
    v[65] = ns;
    for (i, &c) in name.iter().enumerate() {
        wr16(&mut v, 66 + 2 * i, c);
    }
    v
}

/// A name's UTF-16, if Windows takes it.
fn valid_name(name: &str) -> Result<Vec<u16>> {
    let u: Vec<u16> = name.encode_utf16().collect();
    let bad = |c: char| (c as u32) < 0x20 || "\\/:*?\"<>|".contains(c);
    if u.is_empty() || u.len() > 255 || name == "." || name == ".." || name.chars().any(bad) || name.ends_with([' ', '.']) {
        return Err(Error::InvalidName);
    }
    Ok(u)
}

/// Is the name a DOS name as it is (8.3, upper case)?
fn is_dos_name(name: &str) -> bool {
    let ok = |s: &str, max: usize| {
        !s.is_empty() && s.len() <= max && s.chars().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || "!#$%&'()-@^_`{}~".contains(c))
    };
    match name.split_once('.') {
        Some((b, e)) => ok(b, 8) && ok(e, 3),
        None => ok(name, 8),
    }
}

/// A path's directory components and last component.
fn split(path: &str) -> Result<(String, &str)> {
    let parts = components(path);
    let Some((&last, dir)) = parts.split_last() else { return Err(Error::AccessDenied) };
    Ok((dir.join("\\"), last))
}

/// A `$FILE_NAME` of a file.
struct Name {
    value: Vec<u8>,
    parent: u64,
    ns: u8,
}

impl<D: BlockDevice> Volume<D> {
    fn dir_of(&mut self, path: &str) -> Result<Entry> {
        let d = self.lookup(path).map_err(|e| if e == Error::NotFound { Error::PathNotFound } else { e })?;
        if !d.is_dir() {
            return Err(Error::PathNotFound);
        }
        Ok(d)
    }

    fn file_ref(&mut self, n: u64) -> Result<u64> {
        Ok(n | (self.seq(n)? as u64) << 48)
    }

    fn names(&mut self, n: u64) -> Result<Vec<Name>> {
        Ok(self
            .all_attrs(n)?
            .into_iter()
            .filter(|a| a.ty == atype::FILE_NAME)
            .filter_map(|a| a.value)
            .filter(|v| v.len() >= 66)
            .map(|v| Name { parent: rd64(&v, 0) & REF_MASK, ns: v[65], value: v })
            .collect())
    }

    /// The names of `e` in its directory: the one it was found by, and
    /// the DOS name paired with a Win32 one.
    fn names_of(&mut self, e: &Entry) -> Result<Vec<Name>> {
        let all = self.names(e.mft)?;
        let me: Vec<u16> = e.name.encode_utf16().collect();
        let mut key = vec![0u8; 66];
        key[64] = me.len() as u8;
        for c in &me {
            key.extend_from_slice(&c.to_le_bytes());
        }
        let found = all.iter().find(|x| x.parent == e.parent && x.ns != ns::DOS && coll_cmp(&self.up, Coll::FileName, &x.value, &key) == Ordering::Equal);
        let Some(found) = found else { return Err(corrupt!()) };
        let twin = found.ns == ns::WIN32;
        let fv = found.value.clone();
        Ok(all.into_iter().filter(|x| x.value == fv || (twin && x.parent == e.parent && x.ns == ns::DOS)).collect())
    }

    /// What the index entries of file `n` repeat of it.
    fn dup_of(&mut self, n: u64) -> Result<Dup> {
        let attrs = self.all_attrs(n)?;
        let r = self.record(n)?;
        let is_dir = rd16(&r, 22) & 2 != 0;
        let si = attrs.iter().find(|a| a.ty == atype::STANDARD_INFORMATION).and_then(|a| a.value.clone()).ok_or_else(|| corrupt!())?;
        if si.len() < 36 {
            return Err(corrupt!());
        }
        let mut d = Dup { created: rd64(&si, 0), modified: rd64(&si, 8), changed: rd64(&si, 16), accessed: rd64(&si, 24), attr: rd32(&si, 32), ..Dup::default() };
        if is_dir {
            d.attr |= attr::DUP_DIRECTORY;
        } else if let Some(s) = Self::stream_of(&attrs, atype::DATA, &[]) {
            d.size = s.size;
            d.alloc = match s.value {
                Some(_) => s.size.next_multiple_of(8),
                None => attrs.iter().find(|a| a.ty == atype::DATA && a.name.is_empty() && a.lowest_vcn == 0).map_or(0, |a| a.alloc),
            };
        }
        if let Some(v) = attrs.iter().find(|a| a.ty == atype::REPARSE_POINT).and_then(|a| a.value.clone()).filter(|v| v.len() >= 4) {
            d.ea = rd32(&v, 0);
        } else if let Some(v) = attrs.iter().find(|a| a.ty == atype::EA_INFORMATION).and_then(|a| a.value.clone()).filter(|v| v.len() >= 2) {
            d.ea = rd16(&v, 0) as u32;
        }
        Ok(d)
    }

    pub fn create_file(&mut self, path: &str, attrs: u32, now: u64) -> Result<Entry> {
        self.create(path, attrs, now, false)
    }

    pub fn mkdir(&mut self, path: &str, now: u64) -> Result<Entry> {
        self.create(path, 0, now, true)
    }

    fn create(&mut self, path: &str, attrs: u32, now: u64, dir: bool) -> Result<Entry> {
        let (pp, name) = split(path)?;
        let parent = self.dir_of(&pp)?;
        let un = valid_name(name)?;
        if self.find(parent.mft, &un)?.is_some() {
            return Err(Error::Exists);
        }
        self.begin()?;
        let pref = self.file_ref(parent.mft)?;
        let psi = self.stream(parent.mft, atype::STANDARD_INFORMATION, &[])?.value.ok_or_else(|| corrupt!())?;
        // In a compressed directory (a cluster of 4 KB or less), files
        // are compressed and directories marked so, as on Windows.
        let comp = psi.len() >= 36 && rd32(&psi, 32) & attr::COMPRESSED != 0 && self.csize as u64 <= write::MAX_COMPRESSED_CLUSTER;
        let fa = match (attrs & 0x27, comp) {
            (0, false) if !dir => 0x80,
            (a, true) => a | attr::COMPRESSED,
            (a, false) => a,
        };
        let mut si = vec![0u8; if psi.len() >= 72 { 72 } else { 48 }];
        for o in [0, 8, 16, 24] {
            wr64(&mut si, o, now);
        }
        wr32(&mut si, 32, fa);
        if si.len() >= 72 {
            wr32(&mut si, 52, rd32(&psi, 52));
        }
        let d = Dup { created: now, modified: now, changed: now, accessed: now, attr: fa | if dir { attr::DUP_DIRECTORY } else { 0 }, ..Dup::default() };
        let fnv = fname(pref, &un, if is_dos_name(name) { ns::WIN32_AND_DOS } else { ns::WIN32 }, &d);
        let mut ix = self.ix_load(parent.mft, &I30, Coll::FileName)?;
        let (n, seq) = self.alloc_record()?;
        let made = (|| {
            let mut r = Rec { n, b: self.blank_record(n, seq) };
            wr16(&mut r.b, 18, 1);
            wr16(&mut r.b, 22, if dir { 3 } else { 1 });
            r.set(atype::STANDARD_INFORMATION, &[], Some(res_attr(atype::STANDARD_INFORMATION, &[], &si, false)))?;
            r.set(atype::FILE_NAME, &[], Some(res_attr(atype::FILE_NAME, &[], &fnv, true)))?;
            if dir {
                r.set(atype::INDEX_ROOT, &I30, Some(res_attr(atype::INDEX_ROOT, &I30, &self.empty_root(), false)))?;
            } else {
                let mut d = res_attr(atype::DATA, &[], &[], false);
                if comp {
                    wr16(&mut d, 12, aflag::COMPRESSED);
                }
                r.set(atype::DATA, &[], Some(d))?;
            }
            self.put(r)?;
            self.ix_insert(&mut ix, IEnt::file(n | (seq as u64) << 48, fnv.clone()))?;
            self.ix_flush(&mut ix)
        })();
        if let Err(e) = made {
            if self.record(n).is_ok() {
                let _ = self.free_record(n);
            }
            return Err(e);
        }
        self.entry_of(n, parent.mft, String::from(name))
    }

    /// An empty `$I30` index root.
    fn empty_root(&self) -> Vec<u8> {
        let mut v = vec![0u8; 48];
        wr32(&mut v, 0, atype::FILE_NAME);
        wr32(&mut v, 4, 1);
        wr32(&mut v, 8, self.idx_size);
        v[12] = if self.idx_size >= self.csize { self.idx_size / self.csize } else { self.idx_size / 512 } as u8;
        wr32(&mut v, 16, 16);
        wr32(&mut v, 20, 32);
        wr32(&mut v, 24, 32);
        wr16(&mut v, 32 + 8, 16);
        wr16(&mut v, 32 + 12, 2);
        v
    }

    /// Delete a file.
    pub fn delete(&mut self, path: &str) -> Result<()> {
        let e = self.lookup(path)?;
        if e.is_dir() {
            return Err(Error::IsADirectory);
        }
        if e.mft < rec::FIRST_USER || e.attr & attr::READONLY != 0 {
            return Err(Error::AccessDenied);
        }
        self.begin()?;
        self.unlink(&e)
    }

    /// Remove an empty directory.
    pub fn rmdir(&mut self, path: &str) -> Result<()> {
        let e = self.lookup(path)?;
        if !e.is_dir() {
            return Err(Error::NotADirectory);
        }
        if e.mft < rec::FIRST_USER {
            return Err(Error::AccessDenied);
        }
        let mut ix = self.ix_load(e.mft, &I30, Coll::FileName)?;
        if !self.ix_empty(&mut ix)? {
            return Err(Error::DirectoryNotEmpty);
        }
        self.begin()?;
        self.unlink(&e)
    }

    /// Remove `e`'s name from its directory, and the file with its last
    /// name.
    fn unlink(&mut self, e: &Entry) -> Result<()> {
        let mine = self.names_of(e)?;
        let all = self.names(e.mft)?.len();
        let mut r = self.edit(e.mft)?;
        let rest = all - mine.len();
        if rest > 0 {
            for m in &mine {
                let o = r.list().into_iter().map(|(o, _)| o).find(|&o| rd32(&r.b, o) == atype::FILE_NAME && r.value(o) == &m.value[..]);
                let Some(o) = o else { return Err(Error::Unsupported) };
                r.set_at(Some(o), None)?;
            }
            wr16(&mut r.b, 18, rest as u16);
        }
        let mut ix = self.ix_load(e.parent, &I30, Coll::FileName)?;
        for m in &mine {
            match self.ix_remove(&mut ix, &m.value) {
                Ok(()) | Err(Error::NotFound) => {}
                Err(x) => return Err(x),
            }
        }
        self.ix_flush(&mut ix)?;
        if rest > 0 {
            return self.put(r);
        }
        self.free_file(e.mft)
    }

    /// Free a file's clusters and records, and its entries in `$Extend`'s
    /// indexes.
    fn free_file(&mut self, n: u64) -> Result<()> {
        let attrs = self.all_attrs(n)?;
        let fref = self.file_ref(n)?;
        if let Some(v) = attrs.iter().find(|a| a.ty == atype::OBJECT_ID).and_then(|a| a.value.clone()).filter(|v| v.len() >= 16) {
            let id = v[..16].to_vec();
            self.drop_extend_entry("$ObjId", "$O", |e| e.key().len() >= 16 && e.key()[..16] == id[..])?;
        }
        if let Some(v) = attrs.iter().find(|a| a.ty == atype::REPARSE_POINT).and_then(|a| a.value.clone()).filter(|v| v.len() >= 4) {
            let tag = v[..4].to_vec();
            self.drop_extend_entry("$Reparse", "$R", |e| e.key().len() >= 12 && e.key()[..4] == tag[..] && rd64(e.key(), 4) & REF_MASK == fref & REF_MASK)?;
        }
        let mut recs = vec![n];
        if let Some(list) = attrs.iter().find(|a| a.ty == atype::ATTRIBUTE_LIST) {
            let data = match &list.value {
                Some(v) => v.clone(),
                None => {
                    let mut d = vec![0u8; list.size.min(1 << 24) as usize];
                    self.read_runs(&list.runs, 0, &mut d)?;
                    d
                }
            };
            let mut p = 0;
            while p + 26 <= data.len() {
                let len = rd16(&data, p + 4) as usize;
                if len < 26 {
                    break;
                }
                let rn = rd64(&data, p + 16) & REF_MASK;
                if !recs.contains(&rn) {
                    recs.push(rn);
                }
                p += len;
            }
        }
        for a in &attrs {
            self.free_runs(&a.runs)?;
        }
        for rn in recs {
            self.free_record(rn)?;
        }
        Ok(())
    }

    /// Remove the entry `pred` picks from view index `ix` of the `$Extend`
    /// file `file` (if there is one).
    fn drop_extend_entry(&mut self, file: &str, ix: &str, pred: impl Fn(&IEnt) -> bool) -> Result<()> {
        let f: Vec<u16> = file.encode_utf16().collect();
        let Some((n, _)) = self.find(rec::EXTEND, &f)? else { return Ok(()) };
        let name: Vec<u16> = ix.encode_utf16().collect();
        let mut x = match self.ix_load(n, &name, Coll::Ulongs) {
            Ok(x) => x,
            Err(Error::NotADirectory) => return Ok(()),
            Err(e) => return Err(e),
        };
        if let Some(e) = self.ix_find_by(&mut x, pred)? {
            self.ix_remove(&mut x, &e.body[..e.klen])?;
            self.ix_flush(&mut x)?;
        }
        Ok(())
    }

    /// Rename or move a file or directory.
    pub fn rename(&mut self, from: &str, to: &str) -> Result<()> {
        let src = self.lookup(from)?;
        if src.mft < rec::FIRST_USER {
            return Err(Error::AccessDenied);
        }
        let (tp, tname) = split(to)?;
        let tdir = self.dir_of(&tp)?;
        let un = valid_name(tname)?;
        if let Some((n, stored)) = self.find(tdir.mft, &un)? {
            if n != src.mft {
                return Err(Error::Exists);
            }
            if tdir.mft == src.parent && stored == tname {
                return Ok(());
            }
        }
        if src.is_dir() {
            let mut d = tdir.mft;
            for _ in 0..256 {
                if d == src.mft {
                    return Err(Error::AccessDenied);
                }
                if d == rec::ROOT {
                    break;
                }
                d = self.names(d)?.iter().find(|x| x.ns != ns::DOS).map(|x| x.parent).ok_or_else(|| corrupt!())?;
            }
        }
        self.begin()?;
        let mine = self.names_of(&src)?;
        let all = self.names(src.mft)?.len();
        let mut r = self.edit(src.mft)?;
        for m in &mine {
            let o = r.list().into_iter().map(|(o, _)| o).find(|&o| rd32(&r.b, o) == atype::FILE_NAME && r.value(o) == &m.value[..]);
            let Some(o) = o else { return Err(Error::Unsupported) };
            r.set_at(Some(o), None)?;
        }
        let tref = self.file_ref(tdir.mft)?;
        let d = self.dup_of(src.mft)?;
        let fnv = fname(tref, &un, if is_dos_name(tname) { ns::WIN32_AND_DOS } else { ns::WIN32 }, &d);
        r.set_at(None, Some(res_attr(atype::FILE_NAME, &[], &fnv, true)))?;
        wr16(&mut r.b, 18, (all - mine.len() + 1) as u16);
        let sref = self.file_ref(src.mft)?;
        let mut tix = self.ix_load(tdir.mft, &I30, Coll::FileName)?;
        self.ix_insert(&mut tix, IEnt::file(sref, fnv))?;
        if tdir.mft == src.parent {
            for m in &mine {
                self.ix_remove(&mut tix, &m.value)?;
            }
            self.ix_flush(&mut tix)?;
        } else {
            self.ix_flush(&mut tix)?;
            let mut six = self.ix_load(src.parent, &I30, Coll::FileName)?;
            for m in &mine {
                self.ix_remove(&mut six, &m.value)?;
            }
            self.ix_flush(&mut six)?;
        }
        self.put(r)
    }

    /// Store `e`'s times and attributes (the OS/2 ones: read-only,
    /// hidden, system, archive) in its record, and copy them with its
    /// size to its directory's index entries. `now` is the change time.
    pub fn update_entry(&mut self, e: &Entry, now: u64) -> Result<()> {
        self.begin()?;
        let mut r = self.edit(e.mft)?;
        let o = r.find(atype::STANDARD_INFORMATION, &[]).ok_or_else(|| corrupt!())?;
        let mut si = r.value(o).to_vec();
        if si.len() < 36 {
            return Err(corrupt!());
        }
        wr64(&mut si, 0, e.created);
        wr64(&mut si, 8, e.modified);
        wr64(&mut si, 16, now);
        wr64(&mut si, 24, e.accessed);
        let mut a = (rd32(&si, 32) & !0x27 & !0x80) | (e.attr & 0x27);
        if a == 0 && !e.is_dir() {
            a = 0x80;
        }
        wr32(&mut si, 32, a);
        r.set_at(Some(o), Some(res_attr(atype::STANDARD_INFORMATION, &[], &si, false)))?;
        self.put(r)?;
        self.update_dup(e)
    }

    /// Bring `e`'s index entries in its directory up to date.
    fn update_dup(&mut self, e: &Entry) -> Result<()> {
        if e.mft == rec::ROOT {
            return Ok(());
        }
        let d = self.dup_of(e.mft)?;
        let mine = self.names_of(e)?;
        let mut ix = self.ix_load(e.parent, &I30, Coll::FileName)?;
        for m in mine {
            let nl = m.value[64] as usize;
            let name: Vec<u16> = (0..nl).map(|i| rd16(&m.value, 66 + 2 * i)).collect();
            let v = fname(rd64(&m.value, 0), &name, m.ns, &d);
            let klen = v.len();
            match self.ix_update(&mut ix, &m.value, v, klen) {
                Ok(()) | Err(Error::NotFound) => {}
                Err(x) => return Err(x),
            }
        }
        self.ix_flush(&mut ix)
    }

    /// Replace a file's extended attributes (`$EA` and its
    /// `$EA_INFORMATION`); none removes them.
    pub fn write_eas(&mut self, e: &Entry, eas: &[Ea]) -> Result<()> {
        self.begin()?;
        if eas.is_empty() {
            self.remove_attr(e.mft, atype::EA, &[])?;
            self.remove_attr(e.mft, atype::EA_INFORMATION, &[])?;
            return self.update_dup(e);
        }
        let mut v = Vec::new();
        let (mut packed, mut need) = (0usize, 0u16);
        for x in eas {
            let name: Vec<u8> = x.name.chars().map(|c| c.to_ascii_uppercase() as u8).collect();
            if name.is_empty() || name.len() > 255 || x.value.len() > 0xffff {
                return Err(Error::InvalidName);
            }
            let len = (8 + name.len() + 1 + x.value.len()).next_multiple_of(4);
            let p = v.len();
            v.resize(p + len, 0);
            wr32(&mut v, p, len as u32);
            v[p + 4] = x.flags;
            v[p + 5] = name.len() as u8;
            wr16(&mut v, p + 6, x.value.len() as u16);
            v[p + 8..p + 8 + name.len()].copy_from_slice(&name);
            let vo = p + 8 + name.len() + 1;
            v[vo..vo + x.value.len()].copy_from_slice(&x.value);
            packed += 5 + name.len() + x.value.len();
            need += (x.flags & 0x80 != 0) as u16;
        }
        if v.len() > 0x10000 || packed > 0xffff {
            return Err(Error::DiskFull);
        }
        let mut info = vec![0u8; 8];
        wr16(&mut info, 0, packed as u16);
        wr16(&mut info, 2, need);
        wr32(&mut info, 4, v.len() as u32);
        self.set_value(e.mft, atype::EA_INFORMATION, &[], &info)?;
        self.set_value(e.mft, atype::EA, &[], &v)?;
        self.update_dup(e)
    }

    /// Set the volume label.
    pub fn set_label(&mut self, label: &str) -> Result<()> {
        let u: Vec<u16> = label.encode_utf16().collect();
        if u.len() > 32 {
            return Err(Error::InvalidName);
        }
        self.begin()?;
        let b: Vec<u8> = u.iter().flat_map(|c| c.to_le_bytes()).collect();
        self.set_value(rec::VOLUME, atype::VOLUME_NAME, &[], &b)?;
        self.label = String::from(label);
        Ok(())
    }
}
