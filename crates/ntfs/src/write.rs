//! Writing, the low level: the device, MFT records (update sequence
//! fixups, `$MFTMirr`), attributes in a record, runlists, the cluster
//! bitmap, MFT record allocation (and growing the MFT), attribute values
//! and file data.
//!
//! Nothing is journalled. The first change empties `$LogFile` (all 0xFF,
//! which Windows takes as a fresh log, as it does after ntfs-3g) and sets
//! VOLUME_IS_DIRTY; [`Volume::mark_clean`] clears it again. Windows runs
//! CHKDSK on a volume left dirty.

use alloc::vec;
use alloc::vec::Vec;

use crate::filerec::Fr;
use crate::*;

/// `$VOLUME_INFORMATION` flags.
const VOLUME_IS_DIRTY: u16 = 0x0001;

/// MFT records below this are kept for the system (ntfs-3g and Windows
/// put files above).
const FIRST_FREE_RECORD: u64 = 64;

/// Compression units of new compressed files: 16 clusters, as Windows
/// makes them; only with clusters up to 4 KB, as on Windows.
pub(crate) const COMPRESSION_UNIT: u8 = 4;
pub(crate) const MAX_COMPRESSED_CLUSTER: u64 = 4096;

/// Attribute values up to this stay resident, in an extension record if
/// need be.
const SMALL_VALUE: usize = 256;

/// MFT records added at a time when the MFT is full.
const MFT_GROW_RECORDS: u64 = 64;

#[derive(Default)]
pub(crate) struct State {
    /// Why the volume stays read-only.
    pub ro: Option<&'static str>,
    pub enabled: bool,
    /// The log was emptied and the volume marked dirty.
    pub begun: bool,
    pub mirr_lcn: u64,
    pub mirr_recs: u64,
    /// Where the next cluster search starts.
    pub next_lcn: u64,
    pub usn: u16,
    /// Where `$Bitmap` lies.
    pub bitmap: Vec<Run>,
    /// `$MFT`'s `$BITMAP`, kept in memory once read.
    pub mft_bitmap: Option<Vec<u8>>,
}

/// Write the update sequence fixups of a fixed-up record or index block
/// (the inverse of [`fixup`]), with sequence number `usn`.
pub(crate) fn protect(r: &mut [u8], usn: u16) {
    let (uo, uc) = (rd16(r, 4) as usize, rd16(r, 6) as usize);
    let usn = if usn == 0 || usn == 0xffff { 1 } else { usn };
    wr16(r, uo, usn);
    for i in 1..uc {
        let end = i * 512 - 2;
        r[uo + 2 * i] = r[end];
        r[uo + 2 * i + 1] = r[end + 1];
        wr16(r, end, usn);
    }
}

/// Bytes of the smallest signed number holding `v`.
fn sbytes(v: i64) -> usize {
    (1..8).find(|&n| {
        let sh = 64 - 8 * n as u32;
        (v << sh) >> sh == v
    })
    .unwrap_or(8)
}

/// Runs put together where they continue each other.
pub(crate) fn merge_runs(runs: &[Run]) -> Vec<Run> {
    let mut out: Vec<Run> = Vec::new();
    for r in runs.iter().filter(|r| r.len > 0) {
        if let Some(l) = out.last_mut() {
            let joins = match (l.lcn, r.lcn) {
                (None, None) => true,
                (Some(a), Some(b)) => a + l.len == b,
                _ => false,
            };
            if joins && l.vcn + l.len == r.vcn {
                l.len += r.len;
                continue;
            }
        }
        out.push(*r);
    }
    out
}

/// A runlist as mapping pairs.
pub(crate) fn encode_runs(runs: &[Run]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut prev = 0i64;
    for r in merge_runs(runs) {
        let lb = sbytes(r.len as i64);
        match r.lcn {
            Some(l) => {
                let d = l as i64 - prev;
                let ob = sbytes(d);
                out.push((ob << 4 | lb) as u8);
                out.extend_from_slice(&r.len.to_le_bytes()[..lb]);
                out.extend_from_slice(&d.to_le_bytes()[..ob]);
                prev = l as i64;
            }
            None => {
                out.push(lb as u8);
                out.extend_from_slice(&r.len.to_le_bytes()[..lb]);
            }
        }
    }
    out.push(0);
    out
}

/// Clusters a runlist maps (holes included).
pub(crate) fn run_end(runs: &[Run]) -> u64 {
    runs.last().map_or(0, |r| r.vcn + r.len)
}

/// A resident attribute (the instance number is set when it is put in
/// a record).
pub(crate) fn res_attr(ty: u32, name: &[u16], value: &[u8], indexed: bool) -> Vec<u8> {
    let voff = (24 + 2 * name.len()).next_multiple_of(8);
    let len = (voff + value.len()).next_multiple_of(8);
    let mut a = vec![0u8; len];
    wr32(&mut a, 0, ty);
    wr32(&mut a, 4, len as u32);
    a[9] = name.len() as u8;
    wr16(&mut a, 10, 24);
    for (i, &c) in name.iter().enumerate() {
        wr16(&mut a, 24 + 2 * i, c);
    }
    wr32(&mut a, 16, value.len() as u32);
    wr16(&mut a, 20, voff as u16);
    a[22] = indexed as u8;
    a[voff..voff + value.len()].copy_from_slice(value);
    a
}

/// A non-resident attribute of one extent mapping `runs`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn nonres_attr(ty: u32, name: &[u16], flags: u16, cu: u8, runs: &[Run], cs: u64, alloc: u64, size: u64, init: u64) -> Vec<u8> {
    let stored: u64 = runs.iter().filter(|r| r.lcn.is_some()).map(|r| r.len).sum();
    extent_attr(ty, name, flags, cu, runs, Some((alloc, size, init, stored * cs)))
}

/// An extent of a non-resident attribute. The first has the sizes:
/// allocated, data, initialized, and (stored if it is compressed or
/// sparse) the clusters' bytes.
pub(crate) fn extent_attr(ty: u32, name: &[u16], flags: u16, cu: u8, runs: &[Run], sizes: Option<(u64, u64, u64, u64)>) -> Vec<u8> {
    let hl = if sizes.is_some() && flags & (aflag::COMPRESSED | aflag::SPARSE) != 0 { 72 } else { 64 };
    let mp = (hl + 2 * name.len()).next_multiple_of(8);
    let pairs = encode_runs(runs);
    let len = (mp + pairs.len()).next_multiple_of(8);
    let mut a = vec![0u8; len];
    wr32(&mut a, 0, ty);
    wr32(&mut a, 4, len as u32);
    a[8] = 1;
    a[9] = name.len() as u8;
    wr16(&mut a, 10, hl as u16);
    wr16(&mut a, 12, flags);
    for (i, &c) in name.iter().enumerate() {
        wr16(&mut a, hl + 2 * i, c);
    }
    wr64(&mut a, 16, runs.first().map_or(0, |r| r.vcn));
    wr64(&mut a, 24, run_end(runs).wrapping_sub(1));
    wr16(&mut a, 32, mp as u16);
    a[34] = cu;
    if let Some((alloc, size, init, stored)) = sizes {
        wr64(&mut a, 40, alloc);
        wr64(&mut a, 48, size);
        wr64(&mut a, 56, init);
        if hl == 72 {
            wr64(&mut a, 64, stored);
        }
    }
    a[mp..mp + pairs.len()].copy_from_slice(&pairs);
    a
}

/// A free record of `rs` bytes, formatted.
pub(crate) fn blank_record(rs: usize, n: u64, seq: u16) -> Vec<u8> {
    let uc = rs / 512 + 1;
    let ao = (0x30 + 2 * uc).next_multiple_of(8);
    let mut b = vec![0u8; rs];
    b[..4].copy_from_slice(b"FILE");
    wr16(&mut b, 4, 0x30);
    wr16(&mut b, 6, uc as u16);
    wr16(&mut b, 16, seq);
    wr16(&mut b, 20, ao as u16);
    wr32(&mut b, 24, ao as u32 + 8);
    wr32(&mut b, 28, rs as u32);
    wr32(&mut b, 44, n as u32);
    wr32(&mut b, ao, atype::END);
    b
}

/// An MFT record being changed (fixed up).
#[derive(Clone)]
pub(crate) struct Rec {
    pub n: u64,
    pub b: Vec<u8>,
}

impl Rec {
    /// The attributes: offset and length of each.
    pub fn list(&self) -> Vec<(usize, usize)> {
        let mut out = Vec::new();
        let mut p = rd16(&self.b, 20) as usize;
        let used = (rd32(&self.b, 24) as usize).min(self.b.len());
        while p + 8 <= used {
            if rd32(&self.b, p) == atype::END {
                break;
            }
            let len = rd32(&self.b, p + 4) as usize;
            if len < 24 || p + len > used {
                break;
            }
            out.push((p, len));
            p += len;
        }
        out
    }

    pub fn name_at(&self, o: usize) -> Vec<u16> {
        let (nl, no) = (self.b[o + 9] as usize, rd16(&self.b, o + 10) as usize);
        (0..nl).map(|i| rd16(&self.b, o + no + 2 * i)).collect()
    }

    /// The first extent of attribute `ty` named `name`.
    pub fn find(&self, ty: u32, name: &[u16]) -> Option<usize> {
        self.list().into_iter().map(|(o, _)| o).find(|&o| {
            rd32(&self.b, o) == ty && self.name_at(o) == name && (self.b[o + 8] == 0 || rd64(&self.b, o + 16) == 0)
        })
    }

    pub fn attr(&self, o: usize) -> Result<Attr> {
        let len = rd32(&self.b, o + 4) as usize;
        parse_attr(&self.b[o..o + len])
    }

    /// Bytes the record has left.
    pub fn room(&self) -> usize {
        self.b.len().saturating_sub(rd32(&self.b, 24) as usize)
    }

    /// The value of the resident attribute at `o`.
    pub fn value(&self, o: usize) -> &[u8] {
        let (vl, vo) = (rd32(&self.b, o + 16) as usize, rd16(&self.b, o + 20) as usize);
        &self.b[o + vo..o + vo + vl]
    }

    pub fn set(&mut self, ty: u32, name: &[u16], new: Option<Vec<u8>>) -> Result<()> {
        let at = self.find(ty, name);
        self.set_at(at, new)
    }

    /// Replace the attribute at `at` (None: add one) with `new` (None:
    /// remove it). Unchanged if it does not fit.
    pub fn set_at(&mut self, at: Option<usize>, new: Option<Vec<u8>>) -> Result<()> {
        let list = self.list();
        let mut attrs: Vec<Vec<u8>> = list.iter().map(|&(o, l)| self.b[o..o + l].to_vec()).collect();
        let idx = match at {
            Some(o) => Some(list.iter().position(|x| x.0 == o).ok_or_else(|| corrupt!())?),
            None => None,
        };
        let mut next = rd16(&self.b, 40);
        match (idx, new) {
            (Some(i), Some(mut a)) => {
                let inst = rd16(&attrs[i], 14);
                wr16(&mut a, 14, inst);
                attrs[i] = a;
            }
            (Some(i), None) => {
                attrs.remove(i);
            }
            (None, Some(mut a)) => {
                // The numbers run out after 65535 attributes: then any
                // free one.
                let used = |n: u16| attrs.iter().any(|x| rd16(x, 14) == n);
                if next == u16::MAX || used(next) {
                    next = (0..u16::MAX).find(|&n| !used(n)).unwrap();
                }
                wr16(&mut a, 14, next);
                next += 1;
                attrs.push(a);
            }
            (None, None) => return Ok(()),
        }
        let key = |a: &Vec<u8>| {
            let (nl, no) = (a[9] as usize, rd16(a, 10) as usize);
            (rd32(a, 0), (0..nl).map(|i| rd16(a, no + 2 * i)).collect::<Vec<u16>>())
        };
        attrs.sort_by_key(key);
        let ao = rd16(&self.b, 20) as usize;
        let mut nb = self.b[..ao].to_vec();
        for a in attrs {
            nb.extend_from_slice(&a);
        }
        let used = nb.len() + 8;
        if used > self.b.len() {
            return Err(Error::RecordFull);
        }
        nb.extend_from_slice(&[0xff, 0xff, 0xff, 0xff, 0, 0, 0, 0]);
        wr32(&mut nb, 24, used as u32);
        wr16(&mut nb, 40, next);
        nb.resize(self.b.len(), 0);
        self.b = nb;
        Ok(())
    }
}

/// Data kept in the file's record is changed in memory up to this size;
/// what grows beyond goes to clusters first.
const MAX_VALUE: u64 = 0x1_0000;

impl<D: BlockDevice> Volume<D> {
    /// Why the volume cannot be written (None: it can).
    pub fn read_only_reason(&self) -> Option<&'static str> {
        if self.wr.enabled { None } else { Some(self.wr.ro.unwrap_or("not opened for writing")) }
    }

    /// Open the volume for writing, if Windows left it clean (else it
    /// stays read-only, and [`Volume::read_only_reason`] says why).
    pub fn enable_write(&mut self) -> Result<()> {
        match self.check_writable() {
            Ok(()) => {
                self.wr.enabled = true;
                self.wr.ro = None;
                Ok(())
            }
            Err(why) => {
                self.wr.ro = Some(why);
                Err(Error::ReadOnly)
            }
        }
    }

    fn check_writable(&mut self) -> core::result::Result<(), &'static str> {
        let vi = self.stream(rec::VOLUME, atype::VOLUME_INFORMATION, &[]).ok().and_then(|s| s.value).ok_or("no volume information")?;
        if vi.len() < 12 || vi[8] != 3 {
            return Err("an NTFS version other than 3.x");
        }
        if rd16(&vi, 10) & VOLUME_IS_DIRTY != 0 {
            return Err("marked dirty (check it on Windows)");
        }
        if !self.log_clean().map_err(|_| "unreadable $LogFile")? {
            return Err("Windows did not shut it down cleanly");
        }
        if self.hibernated() {
            return Err("Windows is hibernated on it");
        }
        let mut b = vec![0u8; self.ss as usize];
        self.dev.read(0, &mut b).map_err(|_| "unreadable boot sector")?;
        self.wr.mirr_lcn = rd64(&b, 56);
        let mirr = self.stream(rec::MFT_MIRR, atype::DATA, &[]).map_err(|_| "no $MFTMirr")?;
        self.wr.mirr_recs = (mirr.size / self.rec_size as u64).min(4);
        let bm = self.stream(rec::BITMAP, atype::DATA, &[]).map_err(|_| "no $Bitmap")?;
        if bm.value.is_some() || bm.size < self.clusters.div_ceil(8) {
            return Err("a damaged $Bitmap");
        }
        self.wr.bitmap = bm.runs;
        self.wr.next_lcn = self.mft.first().and_then(|r| r.lcn).unwrap_or(0);
        Ok(())
    }

    /// Is the log empty, or its restart area marked clean?
    fn log_clean(&mut self) -> Result<bool> {
        let s = self.stream(rec::LOGFILE, atype::DATA, &[])?;
        let mut best: Option<(u64, bool)> = None;
        let mut ps = 4096u64;
        for page in 0..2u64 {
            let mut b = vec![0u8; ps as usize];
            self.read_stream(&s, page * ps, &mut b)?;
            if b[..4] == [0xff; 4] {
                if page == 0 {
                    return Ok(true);
                }
                continue;
            }
            let magic: &[u8; 4] = match &b[..4] {
                b"RSTR" => b"RSTR",
                b"CHKD" => b"CHKD",
                _ => continue,
            };
            let sps = rd32(&b, 0x10) as u64;
            if !sps.is_power_of_two() || !(512..=65536).contains(&sps) {
                continue;
            }
            if sps != ps {
                if page != 0 {
                    continue;
                }
                ps = sps;
                b = vec![0u8; ps as usize];
                self.read_stream(&s, 0, &mut b)?;
            }
            if fixup(&mut b, magic).is_err() {
                continue;
            }
            let ra = rd16(&b, 0x18) as usize;
            if ra + 16 > b.len() {
                continue;
            }
            let lsn = rd64(&b, ra);
            let clean = rd16(&b, ra + 12) == 0xffff || rd16(&b, ra + 14) & 2 != 0;
            if best.is_none_or(|(l, _)| lsn >= l) {
                best = Some((lsn, clean));
            }
        }
        Ok(best.is_some_and(|(_, c)| c))
    }

    fn hibernated(&mut self) -> bool {
        let name: Vec<u16> = "hiberfil.sys".encode_utf16().collect();
        let Ok(Some((n, _))) = self.find(rec::ROOT, &name) else { return false };
        let Ok(s) = self.stream(n, atype::DATA, &[]) else { return false };
        let mut b = [0u8; 4];
        self.read_stream(&s, 0, &mut b).is_ok() && b.eq_ignore_ascii_case(b"hibr")
    }

    /// Before a change: the first one empties the log and marks the
    /// volume dirty.
    pub(crate) fn begin(&mut self) -> Result<()> {
        if !self.wr.enabled {
            return Err(Error::ReadOnly);
        }
        if self.wr.begun {
            return Ok(());
        }
        let s = self.stream(rec::LOGFILE, atype::DATA, &[])?;
        if s.value.is_some() {
            return Err(corrupt!());
        }
        let ff = vec![0xffu8; 1 << 20];
        let mut off = 0;
        while off < s.size {
            let n = (s.size - off).min(ff.len() as u64) as usize;
            self.write_runs(&s.runs, off, &ff[..n])?;
            off += n as u64;
        }
        self.set_volume_flag(VOLUME_IS_DIRTY, true)?;
        self.wr.begun = true;
        Ok(())
    }

    /// Mark the volume clean again (at shutdown).
    pub fn mark_clean(&mut self) -> Result<()> {
        if !self.wr.begun {
            return Ok(());
        }
        self.set_volume_flag(VOLUME_IS_DIRTY, false)?;
        self.wr.begun = false;
        Ok(())
    }

    /// Was anything changed since the volume was last marked clean?
    pub fn is_dirty(&self) -> bool {
        self.wr.begun
    }

    fn set_volume_flag(&mut self, f: u16, on: bool) -> Result<()> {
        let mut r = self.edit(rec::VOLUME)?;
        let o = r.find(atype::VOLUME_INFORMATION, &[]).ok_or_else(|| corrupt!())?;
        let vo = o + rd16(&r.b, o + 20) as usize;
        let mut fl = rd16(&r.b, vo + 10);
        if on {
            fl |= f;
        } else {
            fl &= !f;
        }
        wr16(&mut r.b, vo + 10, fl);
        self.put(r)
    }

    // ---- The device ----

    pub(crate) fn write_at(&self, off: u64, buf: &[u8]) -> Result<()> {
        self.writes.set(self.writes.get() + 1);
        let ss = self.ss as u64;
        if off % ss == 0 && buf.len() as u64 % ss == 0 {
            return self.dev.write(off / ss, buf);
        }
        let start = off / ss * ss;
        let end = (off + buf.len() as u64).next_multiple_of(ss);
        let mut t = vec![0u8; (end - start) as usize];
        let last = t.len() - ss as usize;
        self.dev.read(start / ss, &mut t[..ss as usize])?;
        if last > 0 {
            self.dev.read(end / ss - 1, &mut t[last..])?;
        }
        let o = (off - start) as usize;
        t[o..o + buf.len()].copy_from_slice(buf);
        self.dev.write(start / ss, &t)
    }

    /// Write bytes of a run-mapped stream; holes are skipped (callers
    /// allocate what they write first).
    pub(crate) fn write_runs(&self, runs: &[Run], off: u64, buf: &[u8]) -> Result<()> {
        let cs = self.csize as u64;
        let mut pos = 0usize;
        while pos < buf.len() {
            let at = off + pos as u64;
            let vcn = at / cs;
            let within = at % cs;
            let Some(r) = runs.iter().find(|r| vcn >= r.vcn && vcn < r.vcn + r.len) else {
                return Err(corrupt!());
            };
            let run_left = (r.vcn + r.len - vcn) * cs - within;
            let n = (run_left.min((buf.len() - pos) as u64)) as usize;
            if let Some(l) = r.lcn {
                if l + r.len > self.clusters {
                    return Err(corrupt!());
                }
                self.write_at((l + (vcn - r.vcn)) * cs + within, &buf[pos..pos + n])?;
            }
            pos += n;
        }
        Ok(())
    }

    /// Zeros over bytes `from..to` of a stream (holes skipped).
    fn zero_runs(&self, runs: &[Run], from: u64, to: u64) -> Result<()> {
        let z = vec![0u8; 1 << 16];
        let mut at = from;
        while at < to {
            let n = (to - at).min(z.len() as u64) as usize;
            self.write_runs(runs, at, &z[..n])?;
            at += n as u64;
        }
        Ok(())
    }

    // ---- MFT records ----

    /// Record `n` to change.
    pub(crate) fn edit(&mut self, n: u64) -> Result<Rec> {
        Ok(Rec { n, b: self.record(n)? })
    }

    pub(crate) fn put(&mut self, r: Rec) -> Result<()> {
        self.write_record(r.n, r.b)
    }

    /// Write record `n` (fixed up) with fresh fixups, and to `$MFTMirr`
    /// if it is mirrored.
    pub(crate) fn write_record(&mut self, n: u64, mut b: Vec<u8>) -> Result<()> {
        let rs = self.rec_size as u64;
        let usn = rd16(&b, rd16(&b, 4) as usize).wrapping_add(1);
        let mut raw = b.clone();
        protect(&mut raw, usn);
        let mft = core::mem::take(&mut self.mft);
        let res = self.write_runs(&mft, n * rs, &raw);
        self.mft = mft;
        res?;
        if n < self.wr.mirr_recs {
            self.write_at(self.wr.mirr_lcn * self.csize as u64 + n * rs, &raw)?;
        }
        let uo = rd16(&b, 4) as usize;
        b[uo..uo + 2].copy_from_slice(&raw[uo..uo + 2]);
        if self.records.len() >= RECORDS_KEPT {
            self.records.clear();
        }
        if rd16(&b, 22) & 1 != 0 {
            self.records.insert(n, b);
        } else {
            self.records.remove(&n);
        }
        Ok(())
    }

    /// The sequence number of record `n` as it is on disk (1 for a record
    /// never used).
    fn raw_seq(&mut self, n: u64) -> Result<u16> {
        let mut r = vec![0u8; self.rec_size as usize];
        let mft = core::mem::take(&mut self.mft);
        let res = self.read_runs(&mft, n * self.rec_size as u64, &mut r);
        self.mft = mft;
        res?;
        let s = if fixup(&mut r, b"FILE").is_ok() { rd16(&r, 16) } else { 0 };
        Ok(if s == 0 { 1 } else { s })
    }

    /// The sequence number of record `n` (in use).
    pub(crate) fn seq(&mut self, n: u64) -> Result<u16> {
        Ok(rd16(&self.record(n)?, 16))
    }

    fn mft_bitmap(&mut self) -> Result<Vec<u8>> {
        if let Some(b) = &self.wr.mft_bitmap {
            return Ok(b.clone());
        }
        let s = self.stream(rec::MFT, atype::BITMAP, &[])?;
        // No more bits than the volume has room for records, about.
        if s.size > self.clusters * self.csize as u64 / self.rec_size as u64 / 8 + 0x10000 {
            return Err(corrupt!());
        }
        let mut b = vec![0u8; s.size as usize];
        self.read_stream(&s, 0, &mut b)?;
        self.wr.mft_bitmap = Some(b.clone());
        Ok(b)
    }

    pub(crate) fn set_mft_bit(&mut self, n: u64, used: bool) -> Result<()> {
        let mut bm = self.mft_bitmap()?;
        let i = (n / 8) as usize;
        if i >= bm.len() {
            return Err(corrupt!());
        }
        if used {
            bm[i] |= 1 << (n % 8);
        } else {
            bm[i] &= !(1 << (n % 8));
        }
        let s = self.stream(rec::MFT, atype::BITMAP, &[])?;
        if s.value.is_some() {
            self.set_value(rec::MFT, atype::BITMAP, &[], &bm)?;
        } else {
            self.write_runs(&s.runs, i as u64, &bm[i..i + 1])?;
        }
        self.wr.mft_bitmap = Some(bm);
        Ok(())
    }

    /// Records the MFT holds.
    fn mft_records(&mut self) -> Result<u64> {
        Ok(self.stream(rec::MFT, atype::DATA, &[])?.init / self.rec_size as u64)
    }

    /// A free MFT record, marked used: its number and sequence number.
    pub(crate) fn alloc_record(&mut self) -> Result<(u64, u16)> {
        for _ in 0..2 {
            let bm = self.mft_bitmap()?;
            let total = self.mft_records()?.min(bm.len() as u64 * 8);
            if let Some(n) = (FIRST_FREE_RECORD..total).find(|&n| bm[(n / 8) as usize] >> (n % 8) & 1 == 0) {
                self.set_mft_bit(n, true)?;
                let seq = self.raw_seq(n)?;
                return Ok((n, seq));
            }
            self.grow_mft()?;
        }
        Err(Error::DiskFull)
    }

    /// Free record `n`: no longer in use, its sequence number moved on.
    pub(crate) fn free_record(&mut self, n: u64) -> Result<()> {
        let mut b = self.record(n)?;
        let f = rd16(&b, 22) & !1;
        wr16(&mut b, 22, f);
        let s = rd16(&b, 16).wrapping_add(1);
        wr16(&mut b, 16, if s == 0 { 1 } else { s });
        self.write_record(n, b)?;
        self.set_mft_bit(n, false)
    }

    /// Add records to the MFT (and bits for them to its bitmap).
    fn grow_mft(&mut self) -> Result<()> {
        let mut fr = self.fr_load(rec::MFT)?;
        let a = fr.attr(atype::DATA, &[])?.ok_or_else(|| corrupt!())?;
        let (cs, rs) = (self.csize as u64, self.rec_size as u64);
        let add = (MFT_GROW_RECORDS * rs).next_multiple_of(cs) / cs;
        let hint = a.runs.iter().rev().find_map(|x| x.lcn.map(|l| l + x.len)).unwrap_or(0);
        let mut runs = a.runs.clone();
        let mut vcn = run_end(&runs);
        let mut fresh = Vec::new();
        for (l, n) in self.alloc_clusters(add, hint)? {
            fresh.push(Run { vcn, lcn: Some(l), len: n });
            vcn += n;
        }
        runs.extend_from_slice(&fresh);
        let runs = merge_runs(&runs);
        let alloc = vcn * cs;
        let first_new = a.init / rs;
        // Its runlist may only go on in records the MFT has already.
        let n_ext = fr.ext.len();
        let fits = fr.set_non(atype::DATA, &[], a.flags, a.cu, &runs, alloc, alloc, alloc);
        if fits.is_err() || fr.ext.len() > n_ext {
            self.free_runs(&fresh)?;
            return Err(Error::DiskFull);
        }
        self.mft = runs.clone();
        for n in first_new..alloc / rs {
            let mut raw = blank_record(rs as usize, n, 1);
            protect(&mut raw, 1);
            let mft = core::mem::take(&mut self.mft);
            let res = self.write_runs(&mft, n * rs, &raw);
            self.mft = mft;
            res?;
        }
        self.fr_put(fr)?;
        let mut bm = self.mft_bitmap()?;
        let need = ((alloc / rs).div_ceil(64) * 8) as usize;
        if bm.len() < need {
            bm.resize(need, 0);
            self.set_value(rec::MFT, atype::BITMAP, &[], &bm)?;
            self.wr.mft_bitmap = Some(bm);
        }
        Ok(())
    }

    // ---- Clusters ----

    fn set_clusters(&mut self, lcn: u64, len: u64, used: bool) -> Result<()> {
        if len == 0 {
            return Ok(());
        }
        if lcn + len > self.clusters {
            return Err(corrupt!());
        }
        let (b0, b1) = (lcn / 8, (lcn + len - 1) / 8);
        let mut b = vec![0u8; (b1 - b0 + 1) as usize];
        self.read_runs(&self.wr.bitmap, b0, &mut b)?;
        for c in lcn..lcn + len {
            let (i, bit) = ((c / 8 - b0) as usize, c % 8);
            if used {
                b[i] |= 1 << bit;
            } else {
                b[i] &= !(1 << bit);
            }
        }
        self.write_runs(&self.wr.bitmap, b0, &b)?;
        if let Some(f) = self.free.as_mut() {
            *f = if used { f.saturating_sub(len) } else { *f + len };
        }
        Ok(())
    }

    /// `count` free clusters, marked used: (first, length) pieces,
    /// searched from `hint` on.
    pub(crate) fn alloc_clusters(&mut self, count: u64, hint: u64) -> Result<Vec<(u64, u64)>> {
        if count == 0 {
            return Ok(Vec::new());
        }
        if self.info()?.free_clusters < count {
            return Err(Error::DiskFull);
        }
        let total = self.clusters;
        let bytes = total.div_ceil(8);
        let start = if hint < total { hint } else { 0 };
        let mut pos = start;
        let mut wrapped = false;
        let mut got: Vec<(u64, u64)> = Vec::new();
        let mut need = count;
        const CHUNK: u64 = 8192;
        let mut chunk = vec![0u8; CHUNK as usize];
        let mut cbase = u64::MAX;
        while need > 0 {
            if pos >= total {
                if wrapped {
                    break;
                }
                pos = 0;
                wrapped = true;
            }
            if wrapped && pos >= start {
                break;
            }
            let byte = pos / 8;
            let cb = byte - byte % CHUNK;
            if cb != cbase {
                let n = (bytes - cb).min(CHUNK) as usize;
                chunk.fill(0xff);
                self.read_runs(&self.wr.bitmap, cb, &mut chunk[..n])?;
                cbase = cb;
            }
            let x = chunk[(byte - cb) as usize];
            if pos % 8 == 0 && x == 0xff {
                pos += 8;
                continue;
            }
            if x >> (pos % 8) & 1 == 0 {
                match got.last_mut() {
                    Some(l) if l.0 + l.1 == pos => l.1 += 1,
                    _ => got.push((pos, 1)),
                }
                need -= 1;
            }
            pos += 1;
        }
        if need > 0 {
            return Err(Error::DiskFull);
        }
        for &(l, n) in &got {
            self.set_clusters(l, n, true)?;
        }
        if let Some(&(l, n)) = got.last() {
            self.wr.next_lcn = l + n;
        }
        Ok(got)
    }

    pub(crate) fn free_runs(&mut self, runs: &[Run]) -> Result<()> {
        for r in runs {
            if let Some(l) = r.lcn {
                self.set_clusters(l, r.len, false)?;
            }
        }
        Ok(())
    }

    /// `runs` cut or grown to `clusters` clusters (allocated).
    pub(crate) fn resize_runs(&mut self, runs: &[Run], clusters: u64) -> Result<Vec<Run>> {
        let have = run_end(runs);
        let mut out = Vec::new();
        if clusters <= have {
            let mut freed = Vec::new();
            for r in runs {
                if r.vcn + r.len <= clusters {
                    out.push(*r);
                } else if r.vcn < clusters {
                    let keep = clusters - r.vcn;
                    out.push(Run { len: keep, ..*r });
                    freed.push(Run { vcn: clusters, lcn: r.lcn.map(|l| l + keep), len: r.len - keep });
                } else {
                    freed.push(*r);
                }
            }
            self.free_runs(&freed)?;
            return Ok(out);
        }
        out.extend_from_slice(runs);
        let hint = runs.iter().rev().find_map(|x| x.lcn.map(|l| l + x.len)).unwrap_or(self.wr.next_lcn);
        let mut vcn = have;
        for (l, n) in self.alloc_clusters(clusters - have, hint)? {
            out.push(Run { vcn, lcn: Some(l), len: n });
            vcn += n;
        }
        Ok(merge_runs(&out))
    }

    // ---- Attribute values ----

    /// Set the whole value of attribute `ty`/`name` of file `n`: resident
    /// while it fits in its record (small ones always), else in clusters.
    pub(crate) fn set_value(&mut self, n: u64, ty: u32, name: &[u16], data: &[u8]) -> Result<()> {
        let mut fr = self.fr_load(n)?;
        let old = fr.attr(ty, name)?;
        let cs = self.csize as u64;
        let mut runs = match &old {
            Some(a) if a.value.is_none() => {
                if run_end(&a.runs) * cs != a.alloc {
                    return Err(Error::Unsupported);
                }
                a.runs.clone()
            }
            _ => {
                let mut t = fr.clone();
                match t.set_res(ty, name, data, 0, data.len() <= SMALL_VALUE) {
                    Ok(()) => return self.fr_put(t),
                    Err(Error::RecordFull) => {}
                    Err(e) => return Err(e),
                }
                Vec::new()
            }
        };
        let fresh = runs.is_empty();
        let clusters = (data.len() as u64).div_ceil(cs);
        runs = self.resize_runs(&runs, clusters)?;
        let mut d = data.to_vec();
        d.resize((clusters * cs) as usize, 0);
        let flags = old.as_ref().map_or(0, |a| a.flags);
        let len = data.len() as u64;
        let done = self
            .write_runs(&runs, 0, &d)
            .and_then(|_| fr.set_non(ty, name, flags, 0, &runs, clusters * cs, len, len))
            .and_then(|_| self.fr_put(fr));
        if done.is_err() && fresh {
            self.free_runs(&runs)?;
        }
        done
    }

    /// Remove attribute `ty`/`name` of file `n` (and free its clusters).
    pub(crate) fn remove_attr(&mut self, n: u64, ty: u32, name: &[u16]) -> Result<()> {
        let mut fr = self.fr_load(n)?;
        let Some(a) = fr.attr(ty, name)? else { return Ok(()) };
        fr.remove(ty, name)?;
        self.fr_put(fr)?;
        self.free_runs(&a.runs)
    }

    // ---- File data ----

    /// Write to a file at `off`; its entry's size follows.
    pub fn write(&mut self, e: &mut Entry, off: u64, data: &[u8]) -> Result<usize> {
        if e.is_dir() {
            return Err(Error::IsADirectory);
        }
        if data.is_empty() {
            return Ok(0);
        }
        self.begin()?;
        let cs = self.csize as u64;
        let end = off.checked_add(data.len() as u64).ok_or(Error::DiskFull)?;
        self.fits_volume(end)?;
        let attrs = self.all_attrs(e.mft)?;
        let s = Self::stream_of(&attrs, atype::DATA, &[]).ok_or_else(|| corrupt!())?;
        if s.is_encrypted() {
            return Err(Error::Encrypted);
        }
        // Within what is written already: the record stays as it is
        // (not in compressed data, whose clusters hold units).
        if s.value.is_none() && !s.is_compressed() && end <= s.init && allocated(&s.runs, off / cs, (end - 1) / cs) {
            self.write_runs(&s.runs, off, data)?;
            return Ok(data.len());
        }
        let mut fr = self.fr_load(e.mft)?;
        let a = fr.attr(atype::DATA, &[])?.ok_or_else(|| corrupt!())?;
        if let Some(v) = &a.value {
            if end > (v.len() + data.len()) as u64 + MAX_VALUE {
                self.move_out(fr, &a, v, e)?;
                return self.write(e, off, data);
            }
            let mut nv = v.clone();
            if (nv.len() as u64) < end {
                nv.resize(end as usize, 0);
            }
            nv[off as usize..end as usize].copy_from_slice(data);
            self.set_data_value(fr, &a, &nv, e)?;
            return Ok(data.len());
        }
        if a.flags & aflag::COMPRESSED != 0 {
            self.write_compressed(fr, &a, off, data, e)?;
            return Ok(data.len());
        }
        let mut runs = a.runs.clone();
        let fresh = self.map_range(&mut runs, a.flags & aflag::SPARSE != 0, off, end)?;
        let done = (|| {
            if off > a.init {
                self.zero_runs(&runs, a.init, off)?;
            }
            self.write_runs(&runs, off, data)?;
            let size = a.size.max(end);
            let init = if off > a.init { end } else { a.init.max(end) };
            let alloc = run_end(&runs) * cs;
            fr.set_non(atype::DATA, &[], a.flags, a.cu, &runs, alloc, size, init)?;
            self.fr_put(fr)?;
            Ok((size, alloc))
        })();
        match done {
            Ok((size, alloc)) => {
                e.size = size;
                e.alloc = alloc;
                Ok(data.len())
            }
            Err(x) => {
                self.free_runs(&fresh)?;
                Err(x)
            }
        }
    }

    /// Store a file's data `v` (it was resident): resident if it fits,
    /// else moved to clusters.
    fn set_data_value(&mut self, fr: Fr, a: &Attr, v: &[u8], e: &mut Entry) -> Result<()> {
        let mut t = fr.clone();
        match t.set_res(atype::DATA, &[], v, a.flags, false) {
            Ok(()) => {
                self.fr_put(t)?;
                e.size = v.len() as u64;
                e.alloc = e.size.next_multiple_of(8);
                return Ok(());
            }
            Err(Error::RecordFull) => self.move_out(fr, a, v, e),
            Err(x) => Err(x),
        }
    }

    /// No file reaches past the clusters a volume can have.
    fn fits_volume(&self, end: u64) -> Result<()> {
        if end > u32::MAX as u64 * self.csize as u64 { Err(Error::DiskFull) } else { Ok(()) }
    }

    /// Store the data `v` of a file (it was resident) in clusters.
    fn move_out(&mut self, mut fr: Fr, a: &Attr, v: &[u8], e: &mut Entry) -> Result<()> {
        let cs = self.csize as u64;
        if a.flags & aflag::COMPRESSED != 0 && cs <= MAX_COMPRESSED_CLUSTER {
            let empty = Attr {
                ty: atype::DATA,
                name: Vec::new(),
                flags: (a.flags | aflag::COMPRESSED) & !aflag::SPARSE,
                value: None,
                lowest_vcn: 0,
                runs: Vec::new(),
                cu: COMPRESSION_UNIT,
                alloc: 0,
                size: 0,
                init: 0,
            };
            if v.is_empty() {
                fr.set_non(atype::DATA, &[], empty.flags, empty.cu, &[], 0, 0, 0)?;
                self.fr_put(fr)?;
                (e.size, e.alloc) = (0, 0);
                return Ok(());
            }
            return self.write_compressed(fr, &empty, 0, v, e);
        }
        let clusters = (v.len() as u64).div_ceil(cs);
        let runs = self.resize_runs(&[], clusters)?;
        let mut d = v.to_vec();
        d.resize((clusters * cs) as usize, 0);
        let len = v.len() as u64;
        // (No compression flag: clusters too large for it.)
        let flags = a.flags & !(aflag::SPARSE | aflag::COMPRESSED);
        let done = self
            .write_runs(&runs, 0, &d)
            .and_then(|_| fr.set_non(atype::DATA, &[], flags, 0, &runs, clusters * cs, len, len))
            .and_then(|_| self.fr_put(fr));
        if let Err(x) = done {
            self.free_runs(&runs)?;
            return Err(x);
        }
        e.size = len;
        e.alloc = clusters * cs;
        Ok(())
    }

    /// Write to compressed data: each compression unit the write touches
    /// (and any past the initialized size it skips over) is read, changed
    /// and stored again: compressed (LZNT1) in fewer clusters than the
    /// unit has, the rest sparse; as it is if that does not save a
    /// cluster; not at all (sparse) if it is all zeros.
    fn write_compressed(&mut self, mut fr: Fr, a: &Attr, off: u64, data: &[u8], e: &mut Entry) -> Result<()> {
        let cs = self.csize as u64;
        if a.cu == 0 || a.cu > 8 {
            return Err(Error::Unsupported);
        }
        let cuc = 1u64 << a.cu;
        let cub = cuc * cs;
        let end = off + data.len() as u64;
        let old = Stream { size: u64::MAX, init: u64::MAX, flags: a.flags, cu: a.cu, value: None, runs: a.runs.clone() };
        let mut runs = a.runs.clone();
        let mut freed = Vec::new();
        let mut fresh: Vec<Run> = Vec::new();
        let done = (|| {
            let mut next = off.min(a.init) / cub;
            while next <= (end - 1) / cub {
                let u = next;
                next += 1;
                let (v0, start) = (u * cuc, u * cub);
                let stored = runs.iter().any(|x| x.lcn.is_some() && x.vcn < v0 + cuc && x.vcn + x.len > v0);
                if !stored && (start >= end || start + cub <= off) {
                    // On to the next unit with something in it, or the
                    // first one written: far away in a sparse file.
                    let some = runs.iter().filter(|x| x.lcn.is_some() && x.vcn + x.len > v0 + cuc).map(|x| x.vcn / cuc).min();
                    next = some.map_or(off / cub, |s| s.min(off / cub)).max(next);
                    continue;
                }
                let mut buf = vec![0u8; cub as usize];
                if stored {
                    self.read_compressed(&old, start, &mut buf)?;
                }
                for (i, b) in buf.iter_mut().enumerate() {
                    let p = start + i as u64;
                    if p >= off && p < end {
                        *b = data[(p - off) as usize];
                    } else if p >= a.init {
                        *b = 0;
                    }
                }
                for x in runs.iter().filter(|x| x.vcn < v0 + cuc && x.vcn + x.len > v0) {
                    if let Some(l) = x.lcn {
                        let (s0, s1) = (x.vcn.max(v0), (x.vcn + x.len).min(v0 + cuc));
                        freed.push(Run { vcn: s0, lcn: Some(l + s0 - x.vcn), len: s1 - s0 });
                    }
                }
                splice(&mut runs, Run { vcn: v0, lcn: None, len: cuc });
                if buf.iter().all(|&b| b == 0) {
                    continue;
                }
                let c = lznt1::compress(&buf);
                let k = (c.len() as u64).div_ceil(cs);
                let mut d = if k < cuc { c } else { buf };
                let k = k.min(cuc);
                d.resize((k * cs) as usize, 0);
                let hint = runs.iter().filter(|x| x.vcn < v0).rev().find_map(|x| x.lcn.map(|l| l + x.len)).unwrap_or(self.wr.next_lcn);
                let mut vcn = v0;
                for (l, n) in self.alloc_clusters(k, hint)? {
                    let run = Run { vcn, lcn: Some(l), len: n };
                    splice(&mut runs, run);
                    fresh.push(run);
                    vcn += n;
                }
                self.write_runs(&runs, start, &d)?;
            }
            fill_gaps(&mut runs);
            runs = merge_runs(&runs);
            let size = a.size.max(end);
            let init = a.init.max(end);
            let alloc = run_end(&runs) * cs;
            let flags = (a.flags | aflag::COMPRESSED) & !aflag::SPARSE;
            fr.set_non(atype::DATA, &[], flags, a.cu, &runs, alloc, size, init)?;
            self.fr_put(fr)?;
            Ok((size, alloc))
        })();
        match done {
            Ok((size, alloc)) => {
                self.free_runs(&freed)?;
                e.size = size;
                e.alloc = alloc;
                Ok(())
            }
            Err(x) => {
                self.free_runs(&fresh)?;
                Err(x)
            }
        }
    }

    /// Allocate the clusters under bytes `off..end` of a stream that are
    /// not: holes, and (unless it is sparse) everything up to them. A
    /// cluster the write only covers part of is zeroed first. The new
    /// pieces.
    fn map_range(&mut self, runs: &mut Vec<Run>, sparse: bool, off: u64, end: u64) -> Result<Vec<Run>> {
        let cs = self.csize as u64;
        let (first, last) = (off / cs, (end - 1) / cs);
        let have = run_end(runs);
        if sparse && first > have {
            runs.push(Run { vcn: have, lcn: None, len: first - have });
        }
        let from = if sparse { first } else { first.min(have) };
        // The missing vcn ranges in from..=last.
        let mut missing: Vec<(u64, u64)> = Vec::new();
        let mut v = from;
        while v <= last {
            match runs.iter().find(|r| v >= r.vcn && v < r.vcn + r.len) {
                Some(r) if r.lcn.is_some() => v = r.vcn + r.len,
                Some(r) => {
                    let to = (r.vcn + r.len - 1).min(last);
                    missing.push((v, to));
                    v = to + 1;
                }
                None => {
                    missing.push((v, last));
                    break;
                }
            }
        }
        let mut fresh = Vec::new();
        for (a, b) in missing {
            let hint = runs.iter().filter(|r| r.vcn < a).rev().find_map(|r| r.lcn.map(|l| l + r.len)).unwrap_or(self.wr.next_lcn);
            let got = match self.alloc_clusters(b - a + 1, hint) {
                Ok(g) => g,
                Err(x) => {
                    self.free_runs(&fresh)?;
                    return Err(x);
                }
            };
            let mut vcn = a;
            for (l, n) in got {
                let run = Run { vcn, lcn: Some(l), len: n };
                splice(runs, run);
                fresh.push(run);
                vcn += n;
            }
        }
        for r in &fresh {
            for v in [first, last] {
                let partial = (v == first && off % cs != 0) || (v == last && end % cs != 0);
                if partial && v >= r.vcn && v < r.vcn + r.len {
                    self.write_at((r.lcn.unwrap() + v - r.vcn) * cs, &vec![0u8; cs as usize])?;
                }
            }
        }
        *runs = merge_runs(runs);
        Ok(fresh)
    }

    /// Change a file's size: cut (freeing clusters) or grow (allocated;
    /// what lies past the data written reads as zeros).
    pub fn set_size(&mut self, e: &mut Entry, size: u64) -> Result<()> {
        if e.is_dir() {
            return Err(Error::IsADirectory);
        }
        self.fits_volume(size)?;
        self.begin()?;
        let cs = self.csize as u64;
        let mut fr = self.fr_load(e.mft)?;
        let a = fr.attr(atype::DATA, &[])?.ok_or_else(|| corrupt!())?;
        if a.flags & aflag::ENCRYPTED != 0 {
            return Err(Error::Encrypted);
        }
        if let Some(v) = &a.value {
            if size > MAX_VALUE {
                self.move_out(fr, &a, v, e)?;
                return self.set_size(e, size);
            }
            let mut nv = v.clone();
            nv.resize(size as usize, 0);
            return self.set_data_value(fr, &a, &nv, e);
        }
        if size == a.size {
            return Ok(());
        }
        let clusters = size.div_ceil(cs);
        let runs = if a.flags & aflag::COMPRESSED != 0 {
            // Whole compression units; what is past the end of the last
            // one reads as zeros (past the initialized size).
            if a.cu == 0 {
                return Err(Error::Unsupported);
            }
            let cuc = 1u64 << a.cu;
            let clusters = size.div_ceil(cuc * cs) * cuc;
            let mut runs = a.runs.clone();
            let have = run_end(&runs);
            if clusters <= have {
                self.resize_runs(&runs, clusters)?
            } else {
                runs.push(Run { vcn: have, lcn: None, len: clusters - have });
                runs
            }
        } else if size < a.size || a.flags & aflag::SPARSE == 0 {
            self.resize_runs(&a.runs, clusters)?
        } else {
            let mut runs = a.runs.clone();
            let have = run_end(&runs);
            if clusters > have {
                runs.push(Run { vcn: have, lcn: None, len: clusters - have });
            }
            runs
        };
        let alloc = run_end(&runs) * cs;
        let init = a.init.min(size);
        fr.set_non(atype::DATA, &[], a.flags, a.cu, &runs, alloc, size, init)?;
        self.fr_put(fr)?;
        e.size = size;
        e.alloc = alloc;
        Ok(())
    }
}

/// Sparse runs where a runlist skips clusters.
fn fill_gaps(runs: &mut Vec<Run>) {
    runs.sort_by_key(|r| r.vcn);
    let mut out = Vec::new();
    let mut v = 0;
    for r in runs.iter() {
        if r.vcn > v {
            out.push(Run { vcn: v, lcn: None, len: r.vcn - v });
        }
        out.push(*r);
        v = r.vcn + r.len;
    }
    *runs = out;
}

/// Are clusters `first..=last` all allocated?
fn allocated(runs: &[Run], first: u64, last: u64) -> bool {
    let mut v = first;
    while v <= last {
        match runs.iter().find(|r| v >= r.vcn && v < r.vcn + r.len) {
            Some(r) if r.lcn.is_some() => v = r.vcn + r.len,
            _ => return false,
        }
    }
    true
}

/// Put `run` into a runlist, replacing what mapped its clusters.
fn splice(runs: &mut Vec<Run>, run: Run) {
    let (a, b) = (run.vcn, run.vcn + run.len);
    let mut out = Vec::new();
    for r in runs.iter() {
        let (ra, rb) = (r.vcn, r.vcn + r.len);
        if rb <= a || ra >= b {
            out.push(*r);
            continue;
        }
        if ra < a {
            out.push(Run { vcn: ra, lcn: r.lcn, len: a - ra });
        }
        if rb > b {
            out.push(Run { vcn: b, lcn: r.lcn.map(|l| l + (b - ra)), len: rb - b });
        }
    }
    out.push(run);
    out.sort_by_key(|r| r.vcn);
    *runs = out;
}
