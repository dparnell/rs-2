//! A reader for UDF volumes (OSTA UDF 1.02 to 2.60 on ECMA-167): the file
//! system of DVDs whose ISO 9660 half is missing or only holds a README
//! (Microsoft's DVDs since about 2007).
//!
//! Read only. Physical partitions (pressed discs, DVD-ROM images) and the
//! metadata partition of UDF 2.50; not the virtual and sparable partitions
//! of packet-written CD-R and CD-RW.
#![no_std]

extern crate alloc;

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// UDF's logical block on optical discs; other block sizes are refused.
pub const BLOCK: usize = 2048;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    Io,
    /// No UDF volume here.
    NotUdf,
    Unsupported,
    Corrupt,
    NotFound,
    PathNotFound,
}

pub type Result<T> = core::result::Result<T, Error>;

/// A device of 2048-byte sectors.
pub trait BlockDevice {
    fn sector_count(&self) -> u64;
    fn read(&self, lba: u64, buf: &mut [u8]) -> Result<()>;
}

/// Local time as the disc has it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Time {
    pub year: u16,
    pub month: u8,
    pub day: u8,
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
}

#[derive(Debug, Clone, Copy)]
struct Icb {
    block: u32,
    part: u16,
}

#[derive(Debug, Clone, Copy)]
struct Extent {
    /// Where it starts; None reads as zeros.
    at: Option<Icb>,
    len: u32,
}

#[derive(Debug, Clone)]
enum Data {
    /// The contents are in the file entry itself.
    Inline(Vec<u8>),
    Extents(Vec<Extent>),
}

#[derive(Debug, Clone)]
pub struct Entry {
    pub name: String,
    pub dir: bool,
    pub hidden: bool,
    pub size: u64,
    pub modified: Time,
    pub accessed: Time,
    pub created: Time,
    data: Data,
}

#[derive(Debug, Clone)]
enum Part {
    /// First sector and length of a physical partition.
    Physical { start: u32, len: u32 },
    /// UDF 2.50: blocks of the metadata file, on a physical partition.
    Metadata { extents: Vec<Extent> },
}

pub struct Volume<D> {
    pub dev: D,
    parts: Vec<Part>,
    root: Entry,
    pub label: String,
    /// Blocks of the volume's partitions.
    pub blocks: u32,
    pub serial: u32,
}

fn u16_at(b: &[u8], o: usize) -> u16 {
    match b.get(o..o + 2) {
        Some(s) => u16::from_le_bytes([s[0], s[1]]),
        None => 0,
    }
}

fn u32_at(b: &[u8], o: usize) -> u32 {
    u16_at(b, o) as u32 | (u16_at(b, o + 2) as u32) << 16
}

fn u64_at(b: &[u8], o: usize) -> u64 {
    u32_at(b, o) as u64 | (u32_at(b, o + 4) as u64) << 32
}

/// The tag identifier of a descriptor whose tag's checksum is right.
fn tag(b: &[u8]) -> Option<u16> {
    let t = b.get(..16)?;
    let sum = t.iter().enumerate().filter(|(i, _)| *i != 4).fold(0u8, |a, (_, x)| a.wrapping_add(*x));
    (sum == t[4] && t.iter().any(|&x| x != 0)).then(|| u16_at(t, 0))
}

/// OSTA compressed Unicode: 8 or 16 bits a character after the first byte.
fn cs0(b: &[u8]) -> String {
    match b.first() {
        Some(8) => b[1..].iter().map(|&c| c as char).collect(),
        Some(16) => char::decode_utf16(b[1..].chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])))
            .map(|c| c.unwrap_or('?'))
            .collect(),
        _ => String::new(),
    }
}

/// A fixed-size field whose last byte is the length used.
fn dstring(b: &[u8]) -> String {
    let n = (b[b.len() - 1] as usize).min(b.len() - 1);
    cs0(&b[..n])
}

fn time(b: &[u8], o: usize) -> Time {
    let Some(t) = b.get(o..o + 12) else { return Time::default() };
    Time { year: u16_at(t, 2), month: t[4], day: t[5], hour: t[6], minute: t[7], second: t[8] }
}

fn long_ad(b: &[u8], o: usize) -> Icb {
    Icb { block: u32_at(b, o + 4), part: u16_at(b, o + 8) }
}

/// The largest directory read: hundreds of thousands of names.
const MAX_DIR: u64 = 32 << 20;

impl<D: BlockDevice> Volume<D> {
    pub fn mount(dev: D) -> Result<Volume<D>> {
        let mut s = vec![0u8; BLOCK];
        // The volume recognition sequence names an NSR descriptor.
        let mut nsr = false;
        for lba in 16..48 {
            dev.read(lba, &mut s)?;
            match &s[1..6] {
                b"NSR02" | b"NSR03" => nsr = true,
                b"CD001" | b"BEA01" | b"BOOT2" | b"CDW02" => {}
                _ => break,
            }
        }
        if !nsr {
            return Err(Error::NotUdf);
        }
        let n = dev.sector_count();
        let mut vds = None;
        for lba in [256, n.wrapping_sub(257), n.wrapping_sub(1)] {
            if lba < n && dev.read(lba, &mut s).is_ok() && tag(&s) == Some(2) {
                vds = Some([(u32_at(&s, 20), u32_at(&s, 16)), (u32_at(&s, 28), u32_at(&s, 24))]);
                break;
            }
        }
        let vds = vds.ok_or(Error::NotUdf)?;
        let mut r = Err(Error::Corrupt);
        for (start, len) in vds {
            r = Self::sequence(&dev, start, len);
            if r.is_ok() {
                break;
            }
        }
        let (physical, lvd) = r?;
        if u32_at(&lvd, 212) != BLOCK as u32 {
            return Err(Error::Unsupported);
        }
        let nowhere = Entry {
            name: String::new(),
            dir: true,
            hidden: false,
            size: 0,
            modified: Time::default(),
            accessed: Time::default(),
            created: Time::default(),
            data: Data::Inline(Vec::new()),
        };
        let mut v = Volume { dev, parts: Vec::new(), root: nowhere, label: dstring(&lvd[84..212]), blocks: 0, serial: 0 };
        v.partitions(&physical, &lvd)?;
        // The file set descriptor leads to the root directory.
        let fsd = long_ad(&lvd, 248);
        v.block(fsd, &mut s)?;
        if tag(&s) != Some(256) {
            return Err(Error::Corrupt);
        }
        v.root = v.entry(long_ad(&s, 400), String::new(), false)?;
        v.serial = s[16..28].chunks(4).fold(v.blocks, |a, c| a.rotate_left(5) ^ u32_at(c, 0));
        Ok(v)
    }

    /// The partitions (number, start, length) and the logical volume
    /// descriptor of a volume descriptor sequence.
    #[allow(clippy::type_complexity)]
    fn sequence(dev: &D, start: u32, len: u32) -> Result<(Vec<(u16, u32, u32)>, Vec<u8>)> {
        let mut parts = Vec::new();
        let mut lvd = None;
        let mut s = vec![0u8; BLOCK];
        for i in 0..(len / BLOCK as u32).min(64) {
            dev.read(start as u64 + i as u64, &mut s)?;
            match tag(&s) {
                Some(5) => parts.push((u16_at(&s, 22), u32_at(&s, 188), u32_at(&s, 192))),
                Some(6) => lvd = Some(s.clone()),
                Some(8) | None => break,
                _ => {}
            }
        }
        match lvd {
            Some(l) if !parts.is_empty() => Ok((parts, l)),
            _ => Err(Error::Corrupt),
        }
    }

    fn partitions(&mut self, physical: &[(u16, u32, u32)], lvd: &[u8]) -> Result<()> {
        let find = |n: u16| physical.iter().position(|p| p.0 == n).ok_or(Error::Corrupt);
        let mut o = 440;
        let mut later = Vec::new();
        for i in 0..u32_at(lvd, 268) as usize {
            let len = *lvd.get(o + 1).ok_or(Error::Corrupt)? as usize;
            let map = lvd.get(o..o + len).filter(|m| m.len() >= 6).ok_or(Error::Corrupt)?;
            o += len;
            if map[0] == 1 {
                let p = physical[find(u16_at(map, 4))?];
                self.blocks = self.blocks.saturating_add(p.2);
                self.parts.push(Part::Physical { start: p.1, len: p.2 });
            } else if map.len() >= 48 && map[5..].starts_with(b"*UDF Metadata Partition") {
                let p = physical[find(u16_at(map, 38))?];
                later.push((i, p, u32_at(map, 40), u32_at(map, 44)));
                self.parts.push(Part::Metadata { extents: Vec::new() });
            } else {
                return Err(Error::Unsupported);
            }
        }
        for (i, (_, start, len), main, mirror) in later {
            // The metadata file's own extents are on the physical
            // partition whose map it shares a number with.
            let on = self.parts.iter().position(|p| matches!(p, Part::Physical { start: s, len: l } if (*s, *l) == (start, len)));
            let on = on.ok_or(Error::Corrupt)? as u16;
            let mut e = self.entry(Icb { block: main, part: on }, String::new(), false);
            if e.is_err() {
                e = self.entry(Icb { block: mirror, part: on }, String::new(), false);
            }
            let Data::Extents(extents) = e?.data else { return Err(Error::Corrupt) };
            self.parts[i] = Part::Metadata { extents };
        }
        Ok(())
    }

    /// The sector of a block, and how many blocks from it are contiguous.
    fn locate(&self, at: Icb) -> Result<(u64, u32)> {
        match self.parts.get(at.part as usize).ok_or(Error::Corrupt)? {
            Part::Physical { start, len } if at.block < *len => Ok((*start as u64 + at.block as u64, len - at.block)),
            Part::Physical { .. } => Err(Error::Corrupt),
            Part::Metadata { extents } => {
                let mut b = at.block;
                for e in extents {
                    let n = e.len.div_ceil(BLOCK as u32);
                    if b < n {
                        let p = e.at.ok_or(Error::Corrupt)?;
                        // Only physical partitions hold the metadata file.
                        let Some(Part::Physical { start, .. }) = self.parts.get(p.part as usize) else {
                            return Err(Error::Corrupt);
                        };
                        return Ok((*start as u64 + p.block as u64 + b as u64, n - b));
                    }
                    b -= n;
                }
                Err(Error::Corrupt)
            }
        }
    }

    fn block(&self, at: Icb, buf: &mut [u8]) -> Result<()> {
        self.dev.read(self.locate(at)?.0, buf)
    }

    /// Read a file entry (or an extended one).
    fn entry(&self, icb: Icb, name: String, hidden: bool) -> Result<Entry> {
        let mut b = vec![0u8; BLOCK];
        self.block(icb, &mut b)?;
        // Where the lengths of the EAs and the allocation descriptors are.
        let (times, lens) = match tag(&b) {
            Some(261) => ([84, 72, 84], 168),
            Some(266) => ([92, 80, 104], 208),
            _ => return Err(Error::Corrupt),
        };
        let size = u64_at(&b, 56);
        let ads = lens + 8 + u32_at(&b, lens) as usize;
        let ads = b.get(ads..ads.saturating_add(u32_at(&b, lens + 4) as usize)).ok_or(Error::Corrupt)?;
        let data = match u16_at(&b, 34) & 7 {
            3 => Data::Inline(ads[..ads.len().min(size as usize)].to_vec()),
            kind @ (0 | 1) => Data::Extents(self.extents(ads.to_vec(), kind, icb.part)?),
            _ => return Err(Error::Unsupported),
        };
        Ok(Entry {
            name,
            dir: b[27] == 4,
            hidden,
            size,
            modified: time(&b, times[0]),
            accessed: time(&b, times[1]),
            created: time(&b, times[2]),
            data,
        })
    }

    /// Allocation descriptors: short (kind 0) or long (1) ones, which may
    /// go on in other blocks.
    fn extents(&self, mut ads: Vec<u8>, kind: u16, part: u16) -> Result<Vec<Extent>> {
        let step = if kind == 0 { 8 } else { 16 };
        let mut out = Vec::new();
        for _ in 0..4096 {
            let mut next = None;
            for d in ads.chunks_exact(step) {
                let len = u32_at(d, 0) & 0x3fff_ffff;
                if len == 0 {
                    break;
                }
                let at = if kind == 0 { Icb { block: u32_at(d, 4), part } } else { long_ad(d, 0) };
                match u32_at(d, 0) >> 30 {
                    0 => out.push(Extent { at: Some(at), len }),
                    3 => {
                        next = Some(at);
                        break;
                    }
                    _ => out.push(Extent { at: None, len }),
                }
            }
            let Some(at) = next else { return Ok(out) };
            let mut b = vec![0u8; BLOCK];
            self.block(at, &mut b)?;
            if tag(&b) != Some(258) {
                return Err(Error::Corrupt);
            }
            let n = u32_at(&b, 20) as usize;
            ads = b.get(24..24usize.saturating_add(n)).ok_or(Error::Corrupt)?.to_vec();
        }
        Err(Error::Corrupt)
    }

    pub fn read(&self, e: &Entry, off: u64, buf: &mut [u8]) -> Result<usize> {
        if off >= e.size {
            return Ok(0);
        }
        let want = (buf.len() as u64).min(e.size - off) as usize;
        let buf = &mut buf[..want];
        let extents = match &e.data {
            Data::Inline(d) => {
                let d = d.get(off as usize..off as usize + want).ok_or(Error::Corrupt)?;
                buf.copy_from_slice(d);
                return Ok(want);
            }
            Data::Extents(x) => x,
        };
        let mut done = 0;
        let mut start = 0u64;
        for x in extents {
            let end = start + x.len as u64;
            while done < want && off + (done as u64) < end {
                let into = off + done as u64 - start;
                let n = (want - done).min((end - start - into) as usize);
                let out = &mut buf[done..done + n];
                let Some(at) = x.at else {
                    out.fill(0);
                    done += n;
                    continue;
                };
                let block = at.block.checked_add((into / BLOCK as u64) as u32).ok_or(Error::Corrupt)?;
                let (lba, run) = self.locate(Icb { block, part: at.part })?;
                let skip = (into % BLOCK as u64) as usize;
                if skip == 0 && n >= BLOCK {
                    let whole = (n / BLOCK).min(run as usize) * BLOCK;
                    self.dev.read(lba, &mut out[..whole])?;
                    done += whole;
                } else {
                    let mut b = vec![0u8; BLOCK];
                    self.dev.read(lba, &mut b)?;
                    let n = n.min(BLOCK - skip);
                    out[..n].copy_from_slice(&b[skip..skip + n]);
                    done += n;
                }
            }
            start = end;
        }
        // Beyond the extents a file reads as zeros.
        buf[done..].fill(0);
        Ok(want)
    }

    /// A directory's names and where their file entries are.
    fn names(&self, dir: &Entry) -> Result<Vec<(String, Icb, bool)>> {
        // No directory is larger than the disc (nor, to be read in one
        // piece, than makes sense).
        if dir.size > MAX_DIR.min(self.dev.sector_count().saturating_mul(BLOCK as u64)) {
            return Err(Error::Corrupt);
        }
        let mut b = vec![0u8; dir.size as usize];
        self.read(dir, 0, &mut b)?;
        let mut out = Vec::new();
        let mut o = 0;
        while o + 38 <= b.len() {
            if tag(&b[o..]) != Some(257) {
                return Err(Error::Corrupt);
            }
            let flags = b[o + 18];
            let name = o + 38 + u16_at(&b, o + 36) as usize;
            let end = name + b[o + 19] as usize;
            let bytes = b.get(name..end).ok_or(Error::Corrupt)?;
            // Not the deleted ones (4) nor the parent (8).
            if flags & 0xc == 0 {
                out.push((cs0(bytes), long_ad(&b, o + 20), flags & 1 != 0));
            }
            o += (end - o).next_multiple_of(4);
        }
        Ok(out)
    }

    pub fn read_dir(&self, dir: &Entry) -> Result<Vec<Entry>> {
        self.names(dir)?.into_iter().map(|(name, icb, hidden)| self.entry(icb, name, hidden)).collect()
    }

    /// Find a file or directory by its path ('\' or '/' between names),
    /// without regard to case.
    pub fn lookup(&self, path: &str) -> Result<Entry> {
        let mut cur = self.root.clone();
        let mut parts = path.split(['\\', '/']).filter(|s| !s.is_empty()).peekable();
        while let Some(p) = parts.next() {
            if !cur.dir {
                return Err(Error::PathNotFound);
            }
            let same = |n: &str| n.eq_ignore_ascii_case(p) || n.chars().flat_map(char::to_lowercase).eq(p.chars().flat_map(char::to_lowercase));
            let Some((name, icb, hidden)) = self.names(&cur)?.into_iter().find(|n| same(&n.0)) else {
                return Err(if parts.peek().is_none() { Error::NotFound } else { Error::PathNotFound });
            };
            cur = self.entry(icb, name, hidden)?;
        }
        Ok(cur)
    }
}

#[cfg(test)]
mod tests;
