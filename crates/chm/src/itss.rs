//! The CHM container (InfoTech Storage, "ITSF"): a directory of files,
//! stored plainly (section 0) or LZX-compressed (section 1).
//!
//! All numbers little-endian.
//!
//! - Header: "ITSF", u32 version (2 or 3), u32 header length, u32 1,
//!   u32 time stamp, u32 LCID, two GUIDs, then (u64 offset, u64 length)
//!   of header section 0 and of the directory; version 3 adds the u64
//!   offset of the content (version 2: right after the directory).
//! - Directory: an "ITSP" header (0x54 bytes: u32 version, u32 length,
//!   u32, u32 chunk size at 0x10, ..., i32 first listing chunk at 0x20),
//!   then chunks of that size. Listing chunks ("PMGL": u32 free space at
//!   the chunk's end, u32 0, i32 previous, i32 next) hold entries:
//!   encint name length, the name (UTF-8, "/" paths), encint section,
//!   encint offset, encint length. An encint is big-endian 7-bit groups,
//!   the top bit set on all but the last. Index chunks ("PMGI") are not
//!   needed: the listing chunks are walked in order.
//! - Section 0 files are at content offset + offset.
//! - Section 1 is the file `::DataSpace/Storage/MSCompressed/Content`,
//!   LZX-compressed as cabinets' LZX is (32 KB frames, realigned to 16
//!   bits after each). `.../ControlData`: u32 count, "LZXC", u32 version,
//!   u32 reset interval, u32 window size (version 2: both in 32 KB
//!   units). The reset table (`.../Transform/{7FC28940-9D31-11D0-9B27-
//!   00A0C91E9C7C}/InstanceData/ResetTable`): u32 version, u32 entries,
//!   u32 entry size (8), u32 table offset, u64 uncompressed length, u64
//!   compressed length, u64 frame length (0x8000), then each frame's
//!   compressed offset. The decoder starts afresh at every reset
//!   interval, so a file is read from the reset point before it.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use cab::lzx::{Input, Lzx};
use core::cell::RefCell;
use winhlp::Src;

const FRAME: usize = 0x8000;
const CONTENT: &str = "::DataSpace/Storage/MSCompressed/Content";
const CONTROL: &str = "::DataSpace/Storage/MSCompressed/ControlData";
const RESET: &str = "::DataSpace/Storage/MSCompressed/Transform/{7FC28940-9D31-11D0-9B27-00A0C91E9C7C}/InstanceData/ResetTable";

#[derive(Debug, PartialEq, Eq, Clone)]
pub enum Error {
    BadMagic,
    Truncated,
    Invalid(&'static str),
}

/// A file in the directory.
#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    pub section: u32,
    pub offset: u64,
    pub length: u64,
}

/// Section 1's parameters.
struct Lzxs {
    /// The compressed data's offset in the CHM.
    base: u64,
    comp_len: u64,
    uncomp_len: u64,
    window_bits: u32,
    /// Frames per reset interval.
    reset_frames: usize,
    /// Each frame's compressed offset.
    table: Vec<u64>,
}

/// The last reset interval decoded: its first frame and its bytes.
struct Cache {
    first: usize,
    data: Vec<u8>,
}

pub struct Chm<'a> {
    src: Src<'a>,
    content: u64,
    /// Sorted by name, ignoring ASCII case.
    pub entries: Vec<Entry>,
    lzx: Option<Lzxs>,
    cache: RefCell<Option<Cache>>,
}

fn u32_at(d: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(d.get(o..o + 4)?.try_into().ok()?))
}

fn u64_at(d: &[u8], o: usize) -> Option<u64> {
    Some(u64::from_le_bytes(d.get(o..o + 8)?.try_into().ok()?))
}

fn encint(d: &[u8], p: &mut usize) -> Option<u64> {
    let mut v = 0u64;
    for _ in 0..10 {
        let b = *d.get(*p)?;
        *p += 1;
        v = (v << 7) | (b & 0x7f) as u64;
        if b & 0x80 == 0 {
            return Some(v);
        }
    }
    None
}

fn read(src: &Src, off: u64, len: usize) -> Result<Vec<u8>, Error> {
    let off = usize::try_from(off).map_err(|_| Error::Truncated)?;
    match src {
        Src::Mem(d) => d.get(off..off.checked_add(len).ok_or(Error::Truncated)?).map(|s| s.to_vec()).ok_or(Error::Truncated),
        Src::File(f) => {
            let mut b = vec![0u8; len];
            if f.read_at(off, &mut b) { Ok(b) } else { Err(Error::Truncated) }
        }
    }
}

/// Whether `data` starts a CHM.
pub fn is_chm(data: &[u8]) -> bool {
    data.starts_with(b"ITSF")
}

fn key(s: &str) -> impl Iterator<Item = u8> + '_ {
    s.bytes().map(|b| b.to_ascii_lowercase())
}

impl<'a> Chm<'a> {
    pub fn open(src: Src<'a>) -> Result<Chm<'a>, Error> {
        let h = read(&src, 0, 0x60.min(src.size()))?;
        if !is_chm(&h) {
            return Err(Error::BadMagic);
        }
        let ver = u32_at(&h, 4).ok_or(Error::Truncated)?;
        let dir = u64_at(&h, 0x48).ok_or(Error::Truncated)?;
        let dir_len = u64_at(&h, 0x50).ok_or(Error::Truncated)?;
        let content = if ver >= 3 { u64_at(&h, 0x58).ok_or(Error::Truncated)? } else { dir + dir_len };
        let itsp = read(&src, dir, 0x54)?;
        if !itsp.starts_with(b"ITSP") {
            return Err(Error::Invalid("no ITSP directory"));
        }
        let chunk = u32_at(&itsp, 0x10).ok_or(Error::Truncated)? as usize;
        let hlen = u32_at(&itsp, 8).ok_or(Error::Truncated)? as u64;
        let mut next = u32_at(&itsp, 0x20).ok_or(Error::Truncated)? as i32;
        let nchunks = u32_at(&itsp, 0x2c).ok_or(Error::Truncated)? as i32;
        if !(0x100..=0x10_0000).contains(&chunk) {
            return Err(Error::Invalid("chunk size"));
        }
        let mut entries = Vec::new();
        let mut seen = 0;
        while next >= 0 && next < nchunks && seen <= nchunks {
            seen += 1;
            let c = read(&src, dir + hlen + next as u64 * chunk as u64, chunk)?;
            if !c.starts_with(b"PMGL") {
                return Err(Error::Invalid("listing chunk"));
            }
            let free = u32_at(&c, 4).unwrap_or(0) as usize;
            let end = chunk.saturating_sub(free);
            let mut p = 20;
            while p < end {
                let Some(n) = encint(&c, &mut p) else { break };
                let Some(name) = c.get(p..p + n as usize) else { break };
                p += n as usize;
                let (Some(section), Some(offset), Some(length)) = (encint(&c, &mut p), encint(&c, &mut p), encint(&c, &mut p)) else { break };
                entries.push(Entry { name: String::from_utf8_lossy(name).into_owned(), section: section as u32, offset, length });
            }
            next = u32_at(&c, 16).unwrap_or(u32::MAX) as i32;
        }
        entries.sort_by(|a, b| key(&a.name).cmp(key(&b.name)));
        let mut chm = Chm { src, content, entries, lzx: None, cache: RefCell::new(None) };
        chm.lzx = chm.section1().ok();
        Ok(chm)
    }

    fn section1(&self) -> Result<Lzxs, Error> {
        let content = self.entry(CONTENT).ok_or(Error::Invalid("no compressed section"))?;
        let ctl = self.read(CONTROL).ok_or(Error::Invalid("no control data"))?;
        if ctl.get(4..8) != Some(b"LZXC") {
            return Err(Error::Invalid("not LZX"));
        }
        let ver = u32_at(&ctl, 8).ok_or(Error::Truncated)?;
        let mut reset = u32_at(&ctl, 12).ok_or(Error::Truncated)? as usize;
        let mut window = u32_at(&ctl, 16).ok_or(Error::Truncated)? as usize;
        if ver == 2 {
            reset *= FRAME;
            window *= FRAME;
        }
        let window_bits = window.max(1 << 15).trailing_zeros();
        let reset_frames = (reset / FRAME).max(1);
        let rt = self.read(RESET).ok_or(Error::Invalid("no reset table"))?;
        let n = u32_at(&rt, 4).ok_or(Error::Truncated)? as usize;
        let esize = u32_at(&rt, 8).ok_or(Error::Truncated)? as usize;
        let toff = u32_at(&rt, 12).ok_or(Error::Truncated)? as usize;
        let uncomp_len = u64_at(&rt, 16).ok_or(Error::Truncated)?;
        let comp_len = u64_at(&rt, 24).ok_or(Error::Truncated)?;
        let mut table = Vec::with_capacity(n);
        for i in 0..n {
            let o = toff + i * esize;
            table.push(if esize == 8 { u64_at(&rt, o) } else { u32_at(&rt, o).map(|v| v as u64) }.ok_or(Error::Truncated)?);
        }
        Ok(Lzxs { base: self.content + content.offset, comp_len, uncomp_len, window_bits, reset_frames, table })
    }

    /// A file's directory entry, by its name ignoring case.
    pub fn entry(&self, name: &str) -> Option<&Entry> {
        let i = self.entries.binary_search_by(|e| key(&e.name).cmp(key(name))).ok()?;
        Some(&self.entries[i])
    }

    /// A file's bytes, by its name ("/html/topic.htm") ignoring case.
    pub fn read(&self, name: &str) -> Option<Vec<u8>> {
        let e = self.entry(name)?.clone();
        let len = usize::try_from(e.length).ok()?;
        match e.section {
            0 => read(&self.src, self.content + e.offset, len).ok(),
            1 => self.read_compressed(e.offset, len),
            _ => None,
        }
    }

    fn read_compressed(&self, off: u64, len: usize) -> Option<Vec<u8>> {
        let l = self.lzx.as_ref()?;
        if off.checked_add(len as u64)? > l.uncomp_len {
            return None;
        }
        let mut out = Vec::with_capacity(len);
        let mut pos = off as usize;
        let end = pos + len;
        while pos < end {
            let frame = pos / FRAME;
            let first = frame - frame % l.reset_frames;
            let mut cache = self.cache.borrow_mut();
            if cache.as_ref().map(|c| c.first) != Some(first) {
                *cache = Some(Cache { first, data: self.decode_interval(l, first)? });
            }
            let c = cache.as_ref()?;
            let start = pos - first * FRAME;
            let take = (end - pos).min(c.data.len().checked_sub(start)?);
            if take == 0 {
                return None;
            }
            out.extend_from_slice(&c.data[start..start + take]);
            pos += take;
        }
        Some(out)
    }

    /// Decode the reset interval starting at frame `first`.
    fn decode_interval(&self, l: &Lzxs, first: usize) -> Option<Vec<u8>> {
        let start = *l.table.get(first)?;
        let last = (first + l.reset_frames).min(l.table.len());
        let stop = l.table.get(last).copied().unwrap_or(l.comp_len);
        let mut lzx = Box::new(Lzx::new(l.window_bits)?);
        lzx.start_at_frame(first as u32);
        let mut input = Piece { src: &self.src, at: l.base + start, end: l.base + stop + 8, done: false };
        let (mut carry, mut carry_pos) = (Vec::new(), 0usize);
        let mut out = Vec::new();
        let mut frame = Vec::new();
        for f in first..last {
            let size = (l.uncomp_len as usize - f * FRAME).min(FRAME);
            lzx.frame(&mut input, &mut carry, &mut carry_pos, size, &mut frame).ok()?;
            out.extend_from_slice(&frame);
        }
        Some(out)
    }
}

/// The compressed bytes of a reset interval, 16 KB at a time.
struct Piece<'s, 'a> {
    src: &'s Src<'a>,
    at: u64,
    end: u64,
    done: bool,
}

impl Input for Piece<'_, '_> {
    fn more(&mut self, buf: &mut Vec<u8>) -> bool {
        let size = self.src.size() as u64;
        let end = self.end.min(size);
        if self.done || self.at >= end {
            return false;
        }
        let n = (end - self.at).min(0x4000) as usize;
        match read(self.src, self.at, n) {
            Ok(b) => {
                *buf = b;
                self.at += n as u64;
                true
            }
            Err(_) => {
                self.done = true;
                false
            }
        }
    }
}
