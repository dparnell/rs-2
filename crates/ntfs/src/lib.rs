//! NTFS: the file system of Windows NT and its successors, for disks
//! shared with Windows.
//!
//! Reads the master file table (records with their update sequence
//! fixups, attribute lists spreading a file over several records),
//! resident and non-resident attributes through their runlists, sparse
//! and LZNT1-compressed data, directories (`$I30` indexes: the
//! `$INDEX_ROOT` and the `INDX` blocks of `$INDEX_ALLOCATION`, searched
//! as B-trees in the volume's `$UpCase` order), long names (DOS 8.3
//! names are left out of listings but can be opened), `$EA` extended
//! attributes (the ones OS/2 and Windows' OS/2 subsystem keep), the
//! volume label and free space. Encrypted files are refused
//! ([`Error::Encrypted`]); metadata files (`$MFT`...) are not listed.
//!
//! Writing (after [`Volume::enable_write`]): files and directories are
//! created, written, truncated, renamed and deleted, with their B-tree
//! indexes, the cluster and MFT bitmaps, a growing MFT, `$MFTMirr`,
//! extended attributes and the label. There is no journal: the first
//! change empties `$LogFile` (as ntfs-3g does) and marks the volume dirty
//! until [`Volume::mark_clean`]; a volume Windows left unclean or
//! hibernated stays read-only. Compressed files are written compressed;
//! attributes that outgrow a record go on in extension records, listed
//! by an attribute list.
//!
//! Names are Unicode (`&str`); paths are relative to the root, components
//! separated by `\` or `/`, compared case-insensitively. Times are NT
//! times (100 ns units since 1601, UTC). The layout is described in
//! `docs/formats/ntfs.md`.

#![no_std]

#[cfg(test)]
extern crate std;

extern crate alloc;

mod filerec;
mod index;
mod ixwrite;
mod lznt1;
mod ops;
mod write;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_write;

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Io,
    /// The device holds no NTFS volume (or one rs2 cannot read).
    NotNtfs,
    NotFound,
    PathNotFound,
    NotADirectory,
    IsADirectory,
    Corrupt,
    /// The file is encrypted (EFS): its data cannot be read here.
    Encrypted,
    /// Data stored in a way rs2 does not read (an unknown compression),
    /// or a change rs2 does not make.
    Unsupported,
    /// The volume is mounted read-only (see [`Volume::read_only_reason`]).
    ReadOnly,
    Exists,
    DirectoryNotEmpty,
    InvalidName,
    /// A read-only file, or a directory moved into itself.
    AccessDenied,
    DiskFull,
    /// The file's MFT record has no room for the change.
    RecordFull,
}

pub type Result<T> = core::result::Result<T, Error>;

macro_rules! corrupt {
    () => {{
        #[cfg(test)]
        std::eprintln!("corrupt at {}:{}", file!(), line!());
        $crate::Error::Corrupt
    }};
}
pub(crate) use corrupt;

/// A block device. Reads are whole sectors and may span several.
pub trait BlockDevice {
    fn sector_size(&self) -> usize;
    fn sector_count(&self) -> u64;
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<()>;
    fn write(&self, _lba: u64, _buf: &[u8]) -> Result<()> {
        Err(Error::ReadOnly)
    }
}

impl<T: BlockDevice + ?Sized> BlockDevice for &T {
    fn sector_size(&self) -> usize {
        (**self).sector_size()
    }
    fn sector_count(&self) -> u64 {
        (**self).sector_count()
    }
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<()> {
        (**self).read(lba, buf)
    }
    fn write(&self, lba: u64, buf: &[u8]) -> Result<()> {
        (**self).write(lba, buf)
    }
}

/// Windows file attributes (the low bits are OS/2's).
pub mod attr {
    pub const READONLY: u32 = 0x01;
    pub const HIDDEN: u32 = 0x02;
    pub const SYSTEM: u32 = 0x04;
    pub const DIRECTORY: u32 = 0x10;
    pub const ARCHIVE: u32 = 0x20;
    pub const SPARSE: u32 = 0x200;
    pub const REPARSE: u32 = 0x400;
    pub const COMPRESSED: u32 = 0x800;
    pub const ENCRYPTED: u32 = 0x4000;
    /// In file name attributes and index keys: the file is a directory.
    pub const DUP_DIRECTORY: u32 = 0x1000_0000;
}

/// Attribute types.
pub mod atype {
    pub const STANDARD_INFORMATION: u32 = 0x10;
    pub const ATTRIBUTE_LIST: u32 = 0x20;
    pub const FILE_NAME: u32 = 0x30;
    pub const OBJECT_ID: u32 = 0x40;
    pub const VOLUME_NAME: u32 = 0x60;
    pub const VOLUME_INFORMATION: u32 = 0x70;
    pub const DATA: u32 = 0x80;
    pub const INDEX_ROOT: u32 = 0x90;
    pub const INDEX_ALLOCATION: u32 = 0xa0;
    pub const BITMAP: u32 = 0xb0;
    pub const REPARSE_POINT: u32 = 0xc0;
    pub const EA_INFORMATION: u32 = 0xd0;
    pub const EA: u32 = 0xe0;
    pub const END: u32 = 0xffff_ffff;
}

/// Attribute flags.
pub mod aflag {
    pub const COMPRESSED: u16 = 0x0001;
    pub const ENCRYPTED: u16 = 0x4000;
    pub const SPARSE: u16 = 0x8000;
}

/// Well-known MFT records.
pub mod rec {
    pub const MFT: u64 = 0;
    pub const MFT_MIRR: u64 = 1;
    pub const LOGFILE: u64 = 2;
    pub const VOLUME: u64 = 3;
    pub const ROOT: u64 = 5;
    pub const BITMAP: u64 = 6;
    pub const UPCASE: u64 = 10;
    pub const EXTEND: u64 = 11;
    /// Records below this are metadata files.
    pub const FIRST_USER: u64 = 24;
}

/// File name namespaces.
pub mod ns {
    pub const POSIX: u8 = 0;
    pub const WIN32: u8 = 1;
    pub const DOS: u8 = 2;
    pub const WIN32_AND_DOS: u8 = 3;
}

pub(crate) fn rd16(b: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([b[o], b[o + 1]])
}

pub(crate) fn rd32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

pub(crate) fn rd64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

pub(crate) fn wr16(b: &mut [u8], o: usize, v: u16) {
    b[o..o + 2].copy_from_slice(&v.to_le_bytes());
}

pub(crate) fn wr32(b: &mut [u8], o: usize, v: u32) {
    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
}

pub(crate) fn wr64(b: &mut [u8], o: usize, v: u64) {
    b[o..o + 8].copy_from_slice(&v.to_le_bytes());
}

/// The record number in a file reference (the top 16 bits are the
/// record's sequence number).
pub(crate) const REF_MASK: u64 = 0xffff_ffff_ffff;

/// A run of clusters: `len` clusters from virtual cluster `vcn` lie at
/// `lcn` (None: sparse, reads as zeros).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Run {
    pub vcn: u64,
    pub lcn: Option<u64>,
    pub len: u64,
}

/// No runlist goes past this cluster (NTFS has 2^32 at most): byte offsets
/// in what it maps then fit 64 bits, with clusters of up to 2 MB.
const MAX_CLUSTER: u64 = 1 << 42;

/// Decode a runlist (mapping pairs) starting at virtual cluster `vcn`.
pub(crate) fn decode_runs(b: &[u8], mut vcn: u64) -> Result<Vec<Run>> {
    let mut out = Vec::new();
    let mut lcn: i64 = 0;
    let mut p = 0;
    while p < b.len() && b[p] != 0 {
        let h = b[p];
        let (ln, on) = ((h & 0xf) as usize, (h >> 4) as usize);
        if ln == 0 || ln > 8 || on > 8 || p + 1 + ln + on > b.len() {
            return Err(corrupt!());
        }
        let mut len = 0u64;
        for i in 0..ln {
            len |= (b[p + 1 + i] as u64) << (8 * i);
        }
        let run_lcn = if on == 0 {
            None
        } else {
            let mut d = 0i64;
            for i in 0..on {
                d |= (b[p + 1 + ln + i] as i64) << (8 * i);
            }
            // Sign-extend.
            let sh = 64 - 8 * on as u32;
            d = (d << sh) >> sh;
            lcn = lcn.checked_add(d).ok_or_else(|| corrupt!())?;
            if lcn < 0 || lcn as u64 > MAX_CLUSTER {
                return Err(corrupt!());
            }
            Some(lcn as u64)
        };
        if vcn > MAX_CLUSTER || len > MAX_CLUSTER - vcn {
            return Err(corrupt!());
        }
        out.push(Run { vcn, lcn: run_lcn, len });
        vcn += len;
        p += 1 + ln + on;
    }
    Ok(out)
}

/// An attribute as stored in a record.
#[derive(Debug, Clone)]
pub(crate) struct Attr {
    pub ty: u32,
    pub name: Vec<u16>,
    pub flags: u16,
    /// The value of a resident attribute.
    pub value: Option<Vec<u8>>,
    pub lowest_vcn: u64,
    pub runs: Vec<Run>,
    /// log2 of the compression unit in clusters (0: not compressed).
    pub cu: u8,
    pub alloc: u64,
    pub size: u64,
    pub init: u64,
}

/// The attributes of a fixed-up record.
pub(crate) fn parse_attrs(r: &[u8]) -> Result<Vec<Attr>> {
    let mut out = Vec::new();
    let mut p = rd16(r, 20) as usize;
    let used = (rd32(r, 24) as usize).min(r.len());
    if p > used {
        return Err(corrupt!());
    }
    while p + 8 <= used {
        let ty = rd32(r, p);
        if ty == atype::END {
            break;
        }
        let len = rd32(r, p + 4) as usize;
        if len < 24 || p + len > used {
            return Err(corrupt!());
        }
        out.push(parse_attr(&r[p..p + len])?);
        p += len;
    }
    Ok(out)
}

/// One attribute (its whole length).
pub(crate) fn parse_attr(a: &[u8]) -> Result<Attr> {
    let (ty, len) = (rd32(a, 0), a.len());
    let nonres = a[8] != 0;
    let (nlen, noff) = (a[9] as usize, rd16(a, 10) as usize);
    if noff + 2 * nlen > len {
        return Err(corrupt!());
    }
    let name = (0..nlen).map(|i| rd16(a, noff + 2 * i)).collect();
    let flags = rd16(a, 12);
    if !nonres {
        let (vlen, voff) = (rd32(a, 16) as usize, rd16(a, 20) as usize);
        if voff + vlen > len {
            return Err(corrupt!());
        }
        return Ok(Attr {
            ty,
            name,
            flags,
            value: Some(a[voff..voff + vlen].to_vec()),
            lowest_vcn: 0,
            runs: Vec::new(),
            cu: 0,
            alloc: vlen as u64,
            size: vlen as u64,
            init: vlen as u64,
        });
    }
    if len < 64 {
        return Err(corrupt!());
    }
    let lowest = rd64(a, 16);
    let mp = rd16(a, 32) as usize;
    // (Compression units are 16 clusters; a shift by more than 63 is
    // none at all.)
    if mp > len || a[34] > 16 {
        return Err(corrupt!());
    }
    Ok(Attr {
        ty,
        name,
        flags,
        value: None,
        lowest_vcn: lowest,
        runs: decode_runs(&a[mp..], lowest)?,
        cu: a[34],
        alloc: rd64(a, 40),
        size: rd64(a, 48),
        init: rd64(a, 56),
    })
}

/// A stream (an attribute's value, all its extents put together).
#[derive(Debug, Clone)]
pub struct Stream {
    pub size: u64,
    /// Bytes written; beyond, the stream reads as zeros.
    pub init: u64,
    pub flags: u16,
    pub(crate) cu: u8,
    pub(crate) value: Option<Vec<u8>>,
    pub(crate) runs: Vec<Run>,
}

impl Stream {
    pub fn is_compressed(&self) -> bool {
        self.flags & aflag::COMPRESSED != 0
    }

    pub fn is_encrypted(&self) -> bool {
        self.flags & aflag::ENCRYPTED != 0
    }

    pub fn is_sparse(&self) -> bool {
        self.flags & aflag::SPARSE != 0
    }
}

/// An extended attribute ($EA entry).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ea {
    pub flags: u8,
    pub name: String,
    pub value: Vec<u8>,
}

/// A file or directory.
#[derive(Debug, Clone)]
pub struct Entry {
    /// Name as stored; empty for the root.
    pub name: String,
    /// MFT record number.
    pub mft: u64,
    /// The directory it was found in (the root's own record for the root).
    pub parent: u64,
    /// Windows file attributes.
    pub attr: u32,
    pub size: u64,
    pub alloc: u64,
    pub created: u64,
    pub modified: u64,
    pub accessed: u64,
    /// Bytes of extended attributes (as OS/2 counts a FEA2 list), 0 if none.
    pub ea_size: u32,
}

impl Entry {
    pub fn is_dir(&self) -> bool {
        self.attr & attr::DIRECTORY != 0
    }
}

#[derive(Debug, Clone, Copy)]
pub struct Info {
    pub cluster_size: u32,
    pub clusters: u64,
    pub free_clusters: u64,
    pub serial: u64,
    pub bytes_per_sector: u32,
}

/// Records kept in memory.
const RECORDS_KEPT: usize = 1024;

pub struct Volume<D: BlockDevice> {
    pub dev: D,
    pub(crate) ss: u32,
    pub(crate) bps: u32,
    pub(crate) csize: u32,
    pub(crate) rec_size: u32,
    pub(crate) idx_size: u32,
    pub(crate) clusters: u64,
    pub serial: u64,
    /// Where the MFT lies.
    pub(crate) mft: Vec<Run>,
    pub(crate) up: Vec<u16>,
    pub label: String,
    pub(crate) free: Option<u64>,
    pub(crate) records: BTreeMap<u64, Vec<u8>>,
    pub(crate) wr: write::State,
    /// Device writes so far (`write_at`): what `kept` remembers is good
    /// while this has not moved since.
    pub(crate) writes: core::cell::Cell<u64>,
    pub(crate) kept: Kept,
}

/// Lookups remembered between writes.
#[derive(Default)]
pub(crate) struct Kept {
    /// `Volume::writes` when these were found.
    at: u64,
    /// (directory, name up-cased) → (record, name as stored), or not there.
    pub(crate) names: BTreeMap<(u64, Vec<u16>), Option<(u64, String)>>,
    /// What `entry_of` made of a record (name and parent aside).
    entries: BTreeMap<u64, Entry>,
    /// Files' data streams, as `read` found them.
    streams: BTreeMap<u64, alloc::sync::Arc<Stream>>,
}

/// Names and entries kept before starting again.
const KEPT: usize = 4096;

pub(crate) fn components(path: &str) -> Vec<&str> {
    path.split(['\\', '/']).filter(|s| !s.is_empty() && *s != ".").collect()
}

impl<D: BlockDevice> Volume<D> {
    pub fn mount(dev: D) -> Result<Self> {
        let ss = dev.sector_size() as u32;
        if !ss.is_power_of_two() || !(512..=4096).contains(&ss) {
            return Err(Error::NotNtfs);
        }
        let mut b = vec![0u8; ss as usize];
        dev.read(0, &mut b)?;
        if &b[3..11] != b"NTFS    " || rd16(&b, 510) != 0xaa55 {
            return Err(Error::NotNtfs);
        }
        let bps = rd16(&b, 11) as u32;
        let spc = match b[13] {
            v @ 1..=0x80 => v as u32,
            v => 1u32.checked_shl(256 - v as u32).ok_or(Error::NotNtfs)?,
        };
        if !bps.is_power_of_two() || !(256..=4096).contains(&bps) || !spc.is_power_of_two() {
            return Err(Error::NotNtfs);
        }
        let csize = bps * spc;
        let size_of = |v: u8| -> Option<u32> {
            let v = v as i8;
            if v > 0 { (v as u32).checked_mul(csize) } else { 1u32.checked_shl(-(v as i32) as u32) }
        };
        let rec_size = size_of(b[64]).ok_or(Error::NotNtfs)?;
        let idx_size = size_of(b[68]).ok_or(Error::NotNtfs)?;
        if !(512..=65536).contains(&rec_size) || !(512..=65536).contains(&idx_size) || csize > 2 << 20 {
            return Err(Error::NotNtfs);
        }
        let total = rd64(&b, 40);
        let mut v = Volume {
            ss,
            bps,
            csize,
            rec_size,
            idx_size,
            clusters: total / spc as u64,
            serial: rd64(&b, 72),
            mft: Vec::new(),
            up: (0..=0xffffu32).map(|c| c as u16).collect(),
            label: String::new(),
            free: None,
            records: BTreeMap::new(),
            writes: core::cell::Cell::new(0),
            kept: Kept::default(),
            wr: write::State::default(),
            dev,
        };
        // $MFT's own record, from where the boot sector says.
        let mft_lcn = rd64(&b, 48);
        let mut r = vec![0u8; rec_size as usize];
        v.read_at(mft_lcn * csize as u64, &mut r)?;
        fixup(&mut r, b"FILE").map_err(|_| Error::NotNtfs)?;
        let attrs = parse_attrs(&r)?;
        let data = attrs.iter().find(|a| a.ty == atype::DATA && a.name.is_empty() && a.lowest_vcn == 0).ok_or(Error::NotNtfs)?;
        v.mft = data.runs.clone();
        // A fragmented MFT continues in extension records the first
        // extent maps.
        if attrs.iter().any(|a| a.ty == atype::ATTRIBUTE_LIST) {
            let all = v.all_attrs_of(0, Some(&r))?;
            let mut ext: Vec<&Attr> = all.iter().filter(|a| a.ty == atype::DATA && a.name.is_empty()).collect();
            ext.sort_by_key(|a| a.lowest_vcn);
            v.mft = ext.iter().flat_map(|a| a.runs.iter().copied()).collect();
            v.records.clear();
        }
        // The up-case table and the label.
        if let Ok(s) = v.stream(rec::UPCASE, atype::DATA, &[]) {
            let mut t = vec![0u8; s.size.min(0x20000) as usize];
            v.read_stream(&s, 0, &mut t)?;
            for (i, c) in t.chunks_exact(2).enumerate() {
                v.up[i] = u16::from_le_bytes([c[0], c[1]]);
            }
        }
        if let Ok(s) = v.stream(rec::VOLUME, atype::VOLUME_NAME, &[]) {
            let mut t = vec![0u8; s.size.min(256) as usize];
            v.read_stream(&s, 0, &mut t)?;
            let u: Vec<u16> = t.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            v.label = String::from_utf16_lossy(&u);
        }
        Ok(v)
    }

    pub(crate) fn read_at(&self, off: u64, buf: &mut [u8]) -> Result<()> {
        let ss = self.ss as u64;
        if off % ss == 0 && buf.len() as u64 % ss == 0 {
            return self.dev.read(off / ss, buf);
        }
        let start = off / ss * ss;
        let end = (off + buf.len() as u64).next_multiple_of(ss);
        let mut t = vec![0u8; (end - start) as usize];
        self.dev.read(start / ss, &mut t)?;
        let o = (off - start) as usize;
        buf.copy_from_slice(&t[o..o + buf.len()]);
        Ok(())
    }

    /// Read bytes of a run-mapped (uncompressed) stream; sparse parts
    /// and parts past the runs read as zeros.
    pub(crate) fn read_runs(&self, runs: &[Run], off: u64, buf: &mut [u8]) -> Result<()> {
        let cs = self.csize as u64;
        let mut pos = 0usize;
        while pos < buf.len() {
            let at = off + pos as u64;
            let vcn = at / cs;
            let within = at % cs;
            let r = runs.iter().find(|r| vcn >= r.vcn && vcn < r.vcn + r.len);
            let Some(r) = r else {
                buf[pos..].fill(0);
                break;
            };
            let run_left = (r.vcn + r.len - vcn) * cs - within;
            let n = (run_left.min((buf.len() - pos) as u64)) as usize;
            match r.lcn {
                Some(l) => {
                    if l + r.len > self.clusters + 1 {
                        return Err(corrupt!());
                    }
                    self.read_at((l + (vcn - r.vcn)) * cs + within, &mut buf[pos..pos + n])?
                }
                None => buf[pos..pos + n].fill(0),
            }
            pos += n;
        }
        Ok(())
    }

    /// MFT record `n`, fixed up.
    pub(crate) fn record(&mut self, n: u64) -> Result<Vec<u8>> {
        if let Some(r) = self.records.get(&n) {
            return Ok(r.clone());
        }
        let mut r = vec![0u8; self.rec_size as usize];
        let mft = core::mem::take(&mut self.mft);
        let res = self.read_runs(&mft, n * self.rec_size as u64, &mut r);
        self.mft = mft;
        res?;
        fixup(&mut r, b"FILE")?;
        if rd16(&r, 22) & 1 == 0 {
            return Err(Error::NotFound);
        }
        // Whoever changes the record relies on its attributes lying in it.
        parse_attrs(&r)?;
        if self.records.len() >= RECORDS_KEPT {
            self.records.clear();
        }
        self.records.insert(n, r.clone());
        Ok(r)
    }

    /// Every attribute of file `n`, those in extension records (by its
    /// attribute list) included.
    pub(crate) fn all_attrs(&mut self, n: u64) -> Result<Vec<Attr>> {
        self.all_attrs_of(n, None)
    }

    fn all_attrs_of(&mut self, n: u64, base: Option<&[u8]>) -> Result<Vec<Attr>> {
        let r = match base {
            Some(b) => b.to_vec(),
            None => self.record(n)?,
        };
        let mut attrs = parse_attrs(&r)?;
        let Some(list) = attrs.iter().find(|a| a.ty == atype::ATTRIBUTE_LIST).cloned() else {
            return Ok(attrs);
        };
        let data = self.list_data(&list)?;
        let others = filerec::list_records(&data).into_iter().filter(|&rn| rn != n);
        for rn in others {
            let r = self.record(rn)?;
            attrs.extend(parse_attrs(&r)?);
        }
        Ok(attrs)
    }

    /// Attribute `ty` named `name` of file `n` as one stream.
    pub fn stream(&mut self, n: u64, ty: u32, name: &[u16]) -> Result<Stream> {
        let attrs = self.all_attrs(n)?;
        Self::stream_of(&attrs, ty, name).ok_or(Error::NotFound)
    }

    pub(crate) fn stream_of(attrs: &[Attr], ty: u32, name: &[u16]) -> Option<Stream> {
        let mut ext: Vec<&Attr> = attrs.iter().filter(|a| a.ty == ty && a.name == name).collect();
        ext.sort_by_key(|a| a.lowest_vcn);
        let first = *ext.first()?;
        if let Some(v) = &first.value {
            return Some(Stream { size: v.len() as u64, init: v.len() as u64, flags: first.flags, cu: 0, value: Some(v.clone()), runs: Vec::new() });
        }
        Some(Stream {
            size: first.size,
            init: first.init.min(first.size),
            flags: first.flags,
            cu: first.cu,
            value: None,
            runs: ext.iter().flat_map(|a| a.runs.iter().copied()).collect(),
        })
    }

    /// Read from a stream at `off`; the number of bytes read.
    pub fn read_stream(&mut self, s: &Stream, off: u64, buf: &mut [u8]) -> Result<usize> {
        if s.is_encrypted() {
            return Err(Error::Encrypted);
        }
        if off >= s.size {
            return Ok(0);
        }
        let n = (buf.len() as u64).min(s.size - off) as usize;
        if let Some(v) = &s.value {
            buf[..n].copy_from_slice(&v[off as usize..off as usize + n]);
            return Ok(n);
        }
        let valid = s.init.saturating_sub(off).min(n as u64) as usize;
        if s.is_compressed() && s.cu != 0 {
            self.read_compressed(s, off, &mut buf[..valid])?;
        } else {
            self.read_runs(&s.runs, off, &mut buf[..valid])?;
        }
        buf[valid..n].fill(0);
        Ok(n)
    }

    /// Read compressed data: compression unit by compression unit, each
    /// stored as is (all clusters allocated), as LZNT1 (some), or not at
    /// all (sparse: zeros).
    fn read_compressed(&mut self, s: &Stream, off: u64, buf: &mut [u8]) -> Result<()> {
        let cs = self.csize as u64;
        let cu_clusters = 1u64 << s.cu;
        let cu_bytes = cu_clusters * cs;
        if cu_bytes > 1 << 20 {
            return Err(Error::Unsupported);
        }
        let mut pos = 0usize;
        let mut unit = vec![0u8; cu_bytes as usize];
        let mut raw = vec![0u8; cu_bytes as usize];
        while pos < buf.len() {
            let at = off + pos as u64;
            let u = at / cu_bytes;
            let first_vcn = u * cu_clusters;
            // How many of the unit's clusters are stored.
            let mut stored = 0u64;
            for v in first_vcn..first_vcn + cu_clusters {
                match s.runs.iter().find(|r| v >= r.vcn && v < r.vcn + r.len) {
                    Some(r) if r.lcn.is_some() => stored += 1,
                    _ => break,
                }
            }
            if stored == cu_clusters {
                self.read_runs(&s.runs, u * cu_bytes, &mut unit)?;
            } else if stored == 0 {
                unit.fill(0);
            } else {
                let c = &mut raw[..(stored * cs) as usize];
                self.read_runs(&s.runs, u * cu_bytes, c)?;
                unit.fill(0);
                lznt1::decompress(c, &mut unit)?;
            }
            let within = (at - u * cu_bytes) as usize;
            let n = (cu_bytes as usize - within).min(buf.len() - pos);
            buf[pos..pos + n].copy_from_slice(&unit[within..within + n]);
            pos += n;
        }
        Ok(())
    }

    /// The unnamed data stream of a file.
    pub fn data(&mut self, e: &Entry) -> Result<Stream> {
        if e.is_dir() {
            return Err(Error::IsADirectory);
        }
        let s = self.stream(e.mft, atype::DATA, &[])?;
        if s.is_encrypted() || e.attr & attr::ENCRYPTED != 0 {
            return Err(Error::Encrypted);
        }
        Ok(s)
    }

    /// Read a file at `off` (its data stream is kept until the next
    /// write).
    pub fn read(&mut self, e: &Entry, off: u64, buf: &mut [u8]) -> Result<usize> {
        let s = match self.kept().streams.get(&e.mft) {
            Some(s) if !e.is_dir() && e.attr & attr::ENCRYPTED == 0 => s.clone(),
            _ => {
                let s = alloc::sync::Arc::new(self.data(e)?);
                self.kept().streams.insert(e.mft, s.clone());
                s
            }
        };
        self.read_stream(&s, off, buf)
    }

    /// Forget what was found and the records kept (the disk may have been
    /// written behind the volume's back).
    pub fn forget_lookups(&mut self) {
        self.records.clear();
        self.writes.set(self.writes.get() + 1);
    }

    /// What is kept, after forgetting it if anything was written since.
    pub(crate) fn kept(&mut self) -> &mut Kept {
        let w = self.writes.get();
        let k = &self.kept;
        if k.at != w || k.names.len() >= KEPT || k.entries.len() >= KEPT || k.streams.len() >= KEPT {
            self.kept.names.clear();
            self.kept.entries.clear();
            self.kept.streams.clear();
            self.kept.at = w;
        }
        &mut self.kept
    }

    /// The entry for record `n`, from its own attributes.
    pub(crate) fn entry_of(&mut self, n: u64, parent: u64, name: String) -> Result<Entry> {
        if let Some(e) = self.kept().entries.get(&n) {
            return Ok(Entry { name, parent, ..e.clone() });
        }
        let e = self.entry_read(n, parent, name)?;
        self.kept().entries.insert(n, e.clone());
        Ok(e)
    }

    fn entry_read(&mut self, n: u64, parent: u64, name: String) -> Result<Entry> {
        let attrs = self.all_attrs(n)?;
        let r = self.record(n)?;
        let is_dir = rd16(&r, 22) & 2 != 0;
        let si = attrs.iter().find(|a| a.ty == atype::STANDARD_INFORMATION).and_then(|a| a.value.clone()).unwrap_or_default();
        let t = |o: usize| if si.len() >= o + 8 { rd64(&si, o) } else { 0 };
        let mut a = if si.len() >= 36 { rd32(&si, 32) } else { 0 };
        a = if is_dir { a | attr::DIRECTORY } else { a & !attr::DIRECTORY };
        let (size, alloc) = match Self::stream_of(&attrs, atype::DATA, &[]) {
            Some(s) if !is_dir => (s.size, attrs.iter().find(|x| x.ty == atype::DATA && x.name.is_empty() && x.lowest_vcn == 0).map_or(s.size, |x| x.alloc)),
            _ => (0, 0),
        };
        Ok(Entry {
            name,
            mft: n,
            parent,
            attr: a,
            size,
            alloc,
            created: t(0),
            modified: t(8),
            accessed: t(24),
            ea_size: ea_size_of(&attrs),
        })
    }

    pub fn root_entry(&mut self) -> Result<Entry> {
        self.entry_of(rec::ROOT, rec::ROOT, String::new())
    }

    pub fn lookup(&mut self, path: &str) -> Result<Entry> {
        let parts = components(path);
        let mut stack = vec![self.root_entry()?];
        for (i, p) in parts.iter().enumerate() {
            if *p == ".." {
                if stack.len() > 1 {
                    stack.pop();
                }
                continue;
            }
            let cur = stack.last().unwrap();
            if !cur.is_dir() {
                return Err(Error::PathNotFound);
            }
            let name: Vec<u16> = p.encode_utf16().collect();
            let last = i + 1 == parts.len();
            match self.find(cur.mft, &name)? {
                Some((n, stored)) => {
                    let parent = cur.mft;
                    stack.push(self.entry_of(n, parent, stored)?)
                }
                None => return Err(if last { Error::NotFound } else { Error::PathNotFound }),
            }
        }
        Ok(stack.pop().unwrap())
    }

    pub fn info(&mut self) -> Result<Info> {
        if self.free.is_none() {
            let s = self.stream(rec::BITMAP, atype::DATA, &[])?;
            let bytes = self.clusters.div_ceil(8);
            let mut used = 0u64;
            let mut b = vec![0u8; 1 << 16];
            let mut off = 0u64;
            while off < bytes {
                let n = (bytes - off).min(b.len() as u64) as usize;
                self.read_stream(&s, off, &mut b[..n])?;
                for (i, &x) in b[..n].iter().enumerate() {
                    let base = (off + i as u64) * 8;
                    if base + 8 <= self.clusters {
                        used += x.count_ones() as u64;
                    } else {
                        for bit in 0..(self.clusters - base) {
                            used += (x >> bit & 1) as u64;
                        }
                    }
                }
                off += n as u64;
            }
            self.free = Some(self.clusters - used.min(self.clusters));
        }
        Ok(Info {
            cluster_size: self.csize,
            clusters: self.clusters,
            free_clusters: self.free.unwrap_or(0),
            serial: self.serial,
            bytes_per_sector: self.bps,
        })
    }

    /// The extended attributes of a file or directory.
    pub fn read_eas(&mut self, e: &Entry) -> Result<Vec<Ea>> {
        let Ok(s) = self.stream(e.mft, atype::EA, &[]) else { return Ok(Vec::new()) };
        let mut d = vec![0u8; s.size.min(1 << 20) as usize];
        self.read_stream(&s, 0, &mut d)?;
        Ok(parse_eas(&d))
    }
}

/// $EA entries: next entry offset (0 or past the end: the last), flags,
/// name length, value length, the name with a NUL, the value.
pub(crate) fn parse_eas(d: &[u8]) -> Vec<Ea> {
    let mut out = Vec::new();
    let mut p = 0;
    while p + 8 <= d.len() {
        let next = rd32(d, p) as usize;
        let (nl, vl) = (d[p + 5] as usize, rd16(d, p + 6) as usize);
        if p + 8 + nl + 1 + vl > d.len() {
            break;
        }
        out.push(Ea {
            flags: d[p + 4],
            name: d[p + 8..p + 8 + nl].iter().map(|&b| b as char).collect(),
            value: d[p + 9 + nl..p + 9 + nl + vl].to_vec(),
        });
        if next == 0 {
            break;
        }
        p += next;
    }
    out
}

/// The size OS/2 gives an EA list (FEA2LIST: a 4-byte length, then per
/// EA 4+1+1+2 bytes, the name, a NUL and the value, each padded to 4).
fn ea_size_of(attrs: &[Attr]) -> u32 {
    let Some(a) = attrs.iter().find(|a| a.ty == atype::EA_INFORMATION) else { return 0 };
    let Some(v) = &a.value else { return 0 };
    if v.len() < 8 {
        return 0;
    }
    // EA_INFORMATION: packed size (u16), need-EA count (u16), unpacked
    // size (u32): the unpacked size is the list as Windows' NtQueryEa
    // gives it, close to OS/2's FEA2 list.
    rd32(v, 4).max(1) + 4
}

/// Apply the update sequence fixups of a record ("FILE" or "INDX").
pub(crate) fn fixup(r: &mut [u8], magic: &[u8; 4]) -> Result<()> {
    if &r[0..4] != magic {
        return Err(corrupt!());
    }
    let (uo, uc) = (rd16(r, 4) as usize, rd16(r, 6) as usize);
    if uc == 0 || uo + 2 * uc > r.len() || (uc - 1) * 512 > r.len() {
        return Err(corrupt!());
    }
    let usn = [r[uo], r[uo + 1]];
    for i in 1..uc {
        let end = i * 512 - 2;
        if r[end..end + 2] != usn {
            return Err(corrupt!());
        }
        r[end] = r[uo + 2 * i];
        r[end + 1] = r[uo + 2 * i + 1];
    }
    Ok(())
}
