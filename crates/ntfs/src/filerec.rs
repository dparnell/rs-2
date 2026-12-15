//! A file's MFT records taken together: its base record and the
//! extension records an `$ATTRIBUTE_LIST` names.
//!
//! An [`Fr`] is loaded, changed in memory, then written by
//! [`Volume::fr_put`]. Setting an attribute replaces all its extents:
//! it goes back where it was if it fits, else into another of the file's
//! records or a new one; a runlist too long for one record is split into
//! extents. `fr_put` builds the attribute list anew (resident in the base
//! record, or in clusters), moving attributes out of the base record when
//! the list needs the room, and drops the list when no extension record is
//! left. New records get their numbers only there, so a change that fails
//! before leaves the disk as it was.

use alloc::vec;
use alloc::vec::Vec;

use crate::write::{extent_attr, merge_runs, nonres_attr, res_attr, Rec};
use crate::*;

/// An extension record: its number, or None before it has one.
#[derive(Clone)]
pub(crate) struct Ext {
    pub n: Option<u64>,
    pub r: Rec,
}

#[derive(Clone)]
pub(crate) struct Fr {
    pub base: Rec,
    pub ext: Vec<Ext>,
    cs: u64,
}

/// Fewest runs worth an extent in a record that has other attributes.
const MIN_EXTENT_RUNS: usize = 16;

/// The records an attribute list's value names.
pub(crate) fn list_records(data: &[u8]) -> Vec<u64> {
    let mut out = Vec::new();
    let mut p = 0;
    while p + 26 <= data.len() {
        let len = rd16(data, p + 4) as usize;
        if len < 26 {
            break;
        }
        let rn = rd64(data, p + 16) & REF_MASK;
        if !out.contains(&rn) {
            out.push(rn);
        }
        p += len;
    }
    out
}

impl Fr {
    fn rec(&self, i: usize) -> &Rec {
        if i == 0 { &self.base } else { &self.ext[i - 1].r }
    }

    fn rec_mut(&mut self, i: usize) -> &mut Rec {
        if i == 0 { &mut self.base } else { &mut self.ext[i - 1].r }
    }

    /// Where the extents of `ty`/`name` are: (record, offset, first vcn),
    /// in vcn order. Record 0 is the base record.
    pub fn extents(&self, ty: u32, name: &[u16]) -> Vec<(usize, usize, u64)> {
        let mut out = Vec::new();
        for i in 0..=self.ext.len() {
            let r = self.rec(i);
            for (o, _) in r.list() {
                if rd32(&r.b, o) == ty && r.name_at(o) == name {
                    let lowest = if r.b[o + 8] != 0 { rd64(&r.b, o + 16) } else { 0 };
                    out.push((i, o, lowest));
                }
            }
        }
        out.sort_by_key(|x| x.2);
        out
    }

    /// Attribute `ty`/`name`, its extents put together.
    pub fn attr(&self, ty: u32, name: &[u16]) -> Result<Option<Attr>> {
        let mut out: Option<Attr> = None;
        for (i, o, lowest) in self.extents(ty, name) {
            let a = self.rec(i).attr(o)?;
            match &mut out {
                None if lowest == 0 => out = Some(a),
                Some(x) if x.value.is_none() && a.value.is_none() && write::run_end(&x.runs) == lowest => x.runs.extend_from_slice(&a.runs),
                _ => return Err(corrupt!()),
            }
        }
        Ok(out)
    }

    /// Bytes used by the record that holds `ty`/`name`, and the
    /// attribute's own length.
    pub fn usage(&self, ty: u32, name: &[u16]) -> Option<(usize, usize)> {
        let &(i, o, _) = self.extents(ty, name).first()?;
        let b = &self.rec(i).b;
        Some((rd32(b, 24) as usize, rd32(b, o + 4) as usize))
    }

    pub fn remove(&mut self, ty: u32, name: &[u16]) -> Result<()> {
        while let Some(&(i, o, _)) = self.extents(ty, name).first() {
            self.rec_mut(i).set_at(Some(o), None)?;
        }
        Ok(())
    }

    /// Remove the resident attribute `ty` with this value.
    pub fn remove_value(&mut self, ty: u32, value: &[u8]) -> Result<()> {
        for i in 0..=self.ext.len() {
            let r = self.rec(i);
            let o = r.list().into_iter().map(|(o, _)| o).find(|&o| rd32(&r.b, o) == ty && r.b[o + 8] == 0 && r.value(o) == value);
            if let Some(o) = o {
                return self.rec_mut(i).set_at(Some(o), None);
            }
        }
        Err(corrupt!())
    }

    /// Set a resident attribute. With `spill` it may move to another
    /// record; without, it stays where it is or [`Error::RecordFull`].
    pub fn set_res(&mut self, ty: u32, name: &[u16], value: &[u8], flags: u16, spill: bool) -> Result<()> {
        let mut a = res_attr(ty, name, value, false);
        wr16(&mut a, 12, flags);
        self.replace(ty, name, a, spill)
    }

    /// Put the one-piece attribute `a` in place of `ty`/`name`.
    fn replace(&mut self, ty: u32, name: &[u16], a: Vec<u8>, spill: bool) -> Result<()> {
        let at = self.extents(ty, name);
        let home = at.first().map_or(0, |x| x.0);
        if at.len() <= 1 {
            match self.rec_mut(home).set_at(at.first().map(|x| x.1), Some(a.clone())) {
                Err(Error::RecordFull) if spill => {}
                r => return r,
            }
        }
        self.remove(ty, name)?;
        self.place(a, home, spill)
    }

    /// Add attribute `a` (beside others of its type).
    pub fn add(&mut self, a: Vec<u8>) -> Result<()> {
        self.place(a, 0, true)
    }

    fn place(&mut self, a: Vec<u8>, home: usize, spill: bool) -> Result<()> {
        match self.rec_mut(home).set_at(None, Some(a.clone())) {
            Err(Error::RecordFull) if spill => {}
            r => return r,
        }
        for i in 1..=self.ext.len() {
            if i != home && self.rec_mut(i).set_at(None, Some(a.clone())).is_ok() {
                return Ok(());
            }
        }
        let mut x = self.new_ext();
        x.r.set_at(None, Some(a))?;
        self.ext.push(x);
        Ok(())
    }

    fn new_ext(&self) -> Ext {
        let mut b = write::blank_record(self.base.b.len(), 0, 1);
        wr16(&mut b, 22, 1);
        Ext { n: None, r: Rec { n: 0, b } }
    }

    /// Set a non-resident attribute, in as many extents as it takes.
    #[allow(clippy::too_many_arguments)]
    pub fn set_non(&mut self, ty: u32, name: &[u16], flags: u16, cu: u8, runs: &[Run], alloc: u64, size: u64, init: u64) -> Result<()> {
        let runs = merge_runs(runs);
        let whole = nonres_attr(ty, name, flags, cu, &runs, self.cs, alloc, size, init);
        let home = self.extents(ty, name).first().map_or(0, |x| x.0);
        if whole.len() < self.base.b.len() {
            let mut t = self.clone();
            // Not into a new record when the runlist can go on in its own.
            if t.replace(ty, name, whole, true).is_ok() && t.ext.len() == self.ext.len() {
                *self = t;
                return Ok(());
            }
        }
        self.remove(ty, name)?;
        let mut rest: &[Run] = &runs;
        let mut first = true;
        let mut order: Vec<usize> = vec![home];
        order.extend((1..=self.ext.len()).filter(|&i| i != home));
        let stored: u64 = runs.iter().filter(|r| r.lcn.is_some()).map(|r| r.len).sum();
        let mut next = 0;
        while first || !rest.is_empty() {
            let i = match order.get(next) {
                Some(&i) => i,
                None => {
                    let x = self.new_ext();
                    self.ext.push(x);
                    order.push(self.ext.len());
                    self.ext.len()
                }
            };
            next += 1;
            let build = |n: usize| extent_attr(ty, name, flags, cu, &rest[..n], if first { Some((alloc, size, init, stored * self.cs)) } else { None });
            let room = self.rec(i).room();
            // The longest prefix that fits (its length grows with n).
            let (mut lo, mut hi) = (0, rest.len());
            while lo < hi {
                let mid = (lo + hi).div_ceil(2);
                if build(mid).len() <= room { lo = mid } else { hi = mid - 1 }
            }
            let fresh = self.rec(i).list().is_empty();
            if lo == 0 && !(rest.is_empty() && build(0).len() <= room) {
                if fresh {
                    return Err(Error::RecordFull);
                }
                continue;
            }
            if !fresh && lo < rest.len() && lo < MIN_EXTENT_RUNS {
                continue;
            }
            let a = build(lo);
            self.rec_mut(i).set_at(None, Some(a))?;
            rest = &rest[lo..];
            first = false;
        }
        Ok(())
    }

    /// The attribute list's value for the attributes as they are now.
    fn list_value(&self) -> Vec<u8> {
        let mut es: Vec<(u32, Vec<u16>, u64, u64, u16)> = Vec::new();
        for i in 0..=self.ext.len() {
            let r = self.rec(i);
            let mref = r.n | (rd16(&r.b, 16) as u64) << 48;
            for (o, _) in r.list() {
                let ty = rd32(&r.b, o);
                if ty == atype::ATTRIBUTE_LIST {
                    continue;
                }
                let lowest = if r.b[o + 8] != 0 { rd64(&r.b, o + 16) } else { 0 };
                es.push((ty, r.name_at(o), lowest, mref, rd16(&r.b, o + 14)));
            }
        }
        es.sort_by(|a, b| (a.0, &a.1, a.2).cmp(&(b.0, &b.1, b.2)));
        let mut v = Vec::new();
        for (ty, name, lowest, mref, inst) in es {
            let p = v.len();
            let len = (26 + 2 * name.len()).next_multiple_of(8);
            v.resize(p + len, 0);
            wr32(&mut v, p, ty);
            wr16(&mut v, p + 4, len as u16);
            v[p + 6] = name.len() as u8;
            v[p + 7] = 26;
            wr64(&mut v, p + 8, lowest);
            wr64(&mut v, p + 16, mref);
            wr16(&mut v, p + 24, inst);
            for (k, &c) in name.iter().enumerate() {
                wr16(&mut v, p + 26 + 2 * k, c);
            }
        }
        v
    }

    /// Everything back into the base record, if it fits with some room
    /// left (the list is out of it already).
    fn gather(&mut self) {
        let len: usize = self.ext.iter().flat_map(|x| x.r.list()).map(|(_, l)| l).sum();
        // The records of the MFT itself stay as they are; so does an
        // attribute in several extents.
        let split = self.ext.iter().any(|x| x.r.list().iter().any(|&(o, _)| x.r.b[o + 8] != 0 && rd64(&x.r.b, o + 16) != 0));
        if self.base.n == rec::MFT || split || len + 64 > self.base.room() {
            return;
        }
        let mut base = self.base.clone();
        for x in &self.ext {
            for (o, l) in x.r.list() {
                if base.set_at(None, Some(x.r.b[o..o + l].to_vec())).is_err() {
                    return;
                }
            }
        }
        self.base = base;
        for x in &mut self.ext {
            while let Some(&(o, _)) = x.r.list().first() {
                if x.r.set_at(Some(o), None).is_err() {
                    return;
                }
            }
        }
    }

    /// Move the base record's largest attribute that may leave it to
    /// another record (an index root only when nothing else is left).
    fn evict(&mut self) -> Result<()> {
        let o = self
            .base
            .list()
            .into_iter()
            .filter(|&(o, _)| !matches!(rd32(&self.base.b, o), atype::STANDARD_INFORMATION | atype::ATTRIBUTE_LIST))
            .max_by_key(|&(o, l)| (rd32(&self.base.b, o) != atype::INDEX_ROOT, l))
            .map(|(o, _)| o)
            .ok_or(Error::RecordFull)?;
        let len = rd32(&self.base.b, o + 4) as usize;
        let a = self.base.b[o..o + len].to_vec();
        self.base.set_at(Some(o), None)?;
        for x in &mut self.ext {
            if x.r.set_at(None, Some(a.clone())).is_ok() {
                return Ok(());
            }
        }
        let mut x = self.new_ext();
        x.r.set_at(None, Some(a))?;
        self.ext.push(x);
        Ok(())
    }
}

impl<D: BlockDevice> Volume<D> {
    /// File `n`'s records, to change.
    pub(crate) fn fr_load(&mut self, n: u64) -> Result<Fr> {
        let base = self.edit(n)?;
        let mut fr = Fr { base, ext: Vec::new(), cs: self.csize as u64 };
        if let Some(o) = fr.base.find(atype::ATTRIBUTE_LIST, &[]) {
            let data = self.list_data(&fr.base.attr(o)?)?;
            for rn in list_records(&data) {
                if rn == n {
                    continue;
                }
                let r = self.edit(rn)?;
                if rd64(&r.b, 32) & REF_MASK != n {
                    return Err(corrupt!());
                }
                fr.ext.push(Ext { n: Some(rn), r });
            }
        }
        Ok(fr)
    }

    /// An attribute list's value.
    pub(crate) fn list_data(&self, list: &Attr) -> Result<Vec<u8>> {
        match &list.value {
            Some(v) => Ok(v.clone()),
            None => {
                let mut d = vec![0u8; list.size.min(1 << 24) as usize];
                self.read_runs(&list.runs, 0, &mut d)?;
                Ok(d)
            }
        }
    }

    /// Write a file's changed records, its attribute list brought up to
    /// date.
    pub(crate) fn fr_put(&mut self, mut fr: Fr) -> Result<()> {
        let mut list_runs = Vec::new();
        if let Some(o) = fr.base.find(atype::ATTRIBUTE_LIST, &[]) {
            list_runs = fr.base.attr(o)?.runs;
            fr.base.set_at(Some(o), None)?;
        }
        fr.gather();
        let mut gone = Vec::new();
        fr.ext.retain(|x| {
            let empty = x.r.list().is_empty();
            if empty {
                gone.extend(x.n);
            }
            !empty
        });
        let mut made = Vec::new();
        let mut kept = list_runs.clone();
        if !fr.ext.is_empty() {
            match self.fr_list(&mut fr, &mut made, &list_runs) {
                Ok(runs) => kept = runs,
                Err(e) => {
                    for n in made {
                        self.set_mft_bit(n, false)?;
                    }
                    return Err(e);
                }
            }
        } else {
            kept.clear();
        }
        for x in fr.ext {
            self.write_record(x.r.n, x.r.b)?;
        }
        self.put(fr.base)?;
        for n in gone {
            self.free_record(n)?;
        }
        if kept.is_empty() {
            self.free_runs(&list_runs)?;
        }
        Ok(())
    }

    /// Number the new records and store the attribute list in the base
    /// record; the clusters it uses (its old ones, `old`, kept and
    /// resized) if it is non-resident.
    fn fr_list(&mut self, fr: &mut Fr, made: &mut Vec<u64>, old: &[Run]) -> Result<Vec<Run>> {
        let base_ref = fr.base.n | (rd16(&fr.base.b, 16) as u64) << 48;
        for _ in 0..64 {
            for x in &mut fr.ext {
                if x.n.is_none() {
                    // The MFT's own records have to lie where its first
                    // extent maps them: not done.
                    if fr.base.n == rec::MFT {
                        return Err(Error::Unsupported);
                    }
                    let (n, seq) = self.alloc_record()?;
                    made.push(n);
                    x.n = Some(n);
                    x.r.n = n;
                    wr16(&mut x.r.b, 16, seq);
                    wr32(&mut x.r.b, 44, n as u32);
                    wr64(&mut x.r.b, 32, base_ref);
                }
            }
            let v = fr.list_value();
            let mut t = fr.base.clone();
            if t.set_at(None, Some(res_attr(atype::ATTRIBUTE_LIST, &[], &v, false))).is_ok() {
                fr.base = t;
                return Ok(Vec::new());
            }
            // In clusters, if their runlist (one or two pieces) fits.
            if v.len() > 512 && fr.base.room() >= 96 {
                let cs = self.csize as u64;
                let clusters = (v.len() as u64).div_ceil(cs);
                let runs = self.resize_runs(old, clusters)?;
                let mut d = v.clone();
                d.resize((clusters * cs) as usize, 0);
                self.write_runs(&runs, 0, &d)?;
                let a = nonres_attr(atype::ATTRIBUTE_LIST, &[], 0, 0, &runs, cs, clusters * cs, v.len() as u64, v.len() as u64);
                fr.base.set_at(None, Some(a))?;
                return Ok(runs);
            }
            fr.evict()?;
        }
        Err(Error::RecordFull)
    }
}
