//! The resources of a PE file read and replaced: what Windows'
//! UpdateResource does to a file.
//!
//! [`read`] lists a file's resources; [`write`] gives the file with
//! others. The resource section grows or shrinks where it is. Sections
//! behind it move in the file, and in memory too if it needs their room,
//! which only the base relocations (.reloc, what linkers put last) can;
//! with anything else there, the resources go to a new section at the
//! end. The file's checksum is made anew if it had one, and an
//! Authenticode signature is dropped (it would be of the old file).

#![no_std]

extern crate alloc;

use alloc::vec::Vec;

#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Id {
    /// (Sorted before the numbers, as in the file.)
    Name(Vec<u16>),
    Number(u16),
}

impl Ord for Id {
    fn cmp(&self, o: &Id) -> core::cmp::Ordering {
        use core::cmp::Ordering::*;
        match (self, o) {
            (Id::Name(a), Id::Name(b)) => a.cmp(b),
            (Id::Name(_), Id::Number(_)) => Less,
            (Id::Number(_), Id::Name(_)) => Greater,
            (Id::Number(a), Id::Number(b)) => a.cmp(b),
        }
    }
}

impl PartialOrd for Id {
    fn partial_cmp(&self, o: &Id) -> Option<core::cmp::Ordering> {
        Some(self.cmp(o))
    }
}

#[derive(Clone, PartialEq, Debug)]
pub struct Resource {
    pub ty: Id,
    pub name: Id,
    pub lang: u16,
    pub codepage: u32,
    pub data: Vec<u8>,
}

fn r16(b: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?) as usize)
}

fn r32(b: &[u8], at: usize) -> Option<usize> {
    Some(u32::from_le_bytes(b.get(at..at.checked_add(4)?)?.try_into().ok()?) as usize)
}

fn w16(b: &mut [u8], at: usize, v: usize) {
    b[at..at + 2].copy_from_slice(&(v as u16).to_le_bytes());
}

fn w32(b: &mut [u8], at: usize, v: usize) {
    b[at..at + 4].copy_from_slice(&(v as u32).to_le_bytes());
}

fn up(v: usize, to: usize) -> usize {
    v.div_ceil(to) * to
}

/// A PE file's headers.
struct Pe {
    /// The optional header.
    opt: usize,
    /// The data directories.
    dirs: usize,
    ndirs: usize,
    /// The section table.
    table: usize,
    sections: Vec<Section>,
    file_align: usize,
    sec_align: usize,
    headers: usize,
}

#[derive(Clone, Copy)]
struct Section {
    vsize: usize,
    va: usize,
    raw: usize,
    at: usize,
}

impl Pe {
    fn parse(f: &[u8]) -> Option<Pe> {
        if f.get(..2)? != b"MZ" {
            return None;
        }
        let pe = r32(f, 60)?;
        if f.get(pe..pe.checked_add(4)?)? != b"PE\0\0" {
            return None;
        }
        let opt = pe + 24;
        let dirs = opt + if r16(f, opt)? == 0x20b { 112 } else { 96 };
        let table = opt + r16(f, pe + 20)?;
        let mut sections = Vec::new();
        for i in 0..r16(f, pe + 6)? {
            let s = table + 40 * i;
            sections.push(Section { vsize: r32(f, s + 8)?, va: r32(f, s + 12)?, raw: r32(f, s + 16)?, at: r32(f, s + 20)? });
        }
        Some(Pe {
            opt,
            dirs,
            ndirs: r32(f, dirs - 4)?.min(16),
            table,
            sections,
            file_align: r32(f, opt + 36)?.max(1),
            sec_align: r32(f, opt + 32)?.max(1),
            headers: r32(f, opt + 60)?,
        })
    }

    fn dir(&self, f: &[u8], i: usize) -> (usize, usize) {
        if i >= self.ndirs {
            return (0, 0);
        }
        (r32(f, self.dirs + 8 * i).unwrap_or(0), r32(f, self.dirs + 8 * i + 4).unwrap_or(0))
    }

    /// Where an RVA is in the file.
    fn offset(&self, rva: usize) -> Option<usize> {
        self.sections.iter().find(|s| rva >= s.va && rva - s.va < s.raw).map(|s| s.at + rva - s.va)
    }
}

/// A file's resources; None if it is no PE file (or a damaged one).
pub fn read(f: &[u8]) -> Option<Vec<Resource>> {
    let pe = Pe::parse(f)?;
    let mut out = Vec::new();
    let (rva, _) = pe.dir(f, 2);
    if rva == 0 {
        return Some(out);
    }
    let base = pe.offset(rva)?;
    let b = f.get(base..)?;
    let entries = |at: usize| -> Option<Vec<(Id, usize)>> {
        let n = r16(b, at + 12)? + r16(b, at + 14)?;
        (0..n)
            .map(|i| {
                let (id, to) = (r32(b, at + 16 + 8 * i)?, r32(b, at + 20 + 8 * i)?);
                let id = if id >> 31 != 0 {
                    let s = id & 0x7fff_ffff;
                    Id::Name((0..r16(b, s)?).map(|k| r16(b, s + 2 + 2 * k).map(|c| c as u16)).collect::<Option<_>>()?)
                } else {
                    Id::Number(id as u16)
                };
                Some((id, to))
            })
            .collect()
    };
    const SUB: usize = 0x7fff_ffff;
    for (ty, t) in entries(0)? {
        for (name, n) in entries(t & SUB)? {
            for (lang, l) in entries(n & SUB)? {
                let at = pe.offset(r32(b, l)?)?;
                let data = f.get(at..at.checked_add(r32(b, l + 4)?)?)?.to_vec();
                let lang = if let Id::Number(l) = lang { l } else { 0 };
                out.push(Resource { ty: ty.clone(), name: name.clone(), lang, codepage: r32(b, l + 8)? as u32, data });
            }
        }
    }
    Some(out)
}

/// The resource section's contents, for the address `rva`.
fn section(rs: &[Resource], rva: usize) -> Vec<u8> {
    let mut rs: Vec<&Resource> = rs.iter().collect();
    rs.sort_by(|a, b| (&a.ty, &a.name, a.lang).cmp(&(&b.ty, &b.name, b.lang)));
    // The tree's nodes, breadth first: types, names, languages.
    let mut types: Vec<(&Id, Vec<(&Id, Vec<&Resource>)>)> = Vec::new();
    for r in rs.iter().copied() {
        if types.last().is_none_or(|t| *t.0 != r.ty) {
            types.push((&r.ty, Vec::new()));
        }
        let names = &mut types.last_mut().unwrap().1;
        if names.last().is_none_or(|n| *n.0 != r.name) {
            names.push((&r.name, Vec::new()));
        }
        names.last_mut().unwrap().1.push(r);
    }
    let names: usize = types.iter().map(|t| t.1.len()).sum();
    let dirs = 16 * (1 + types.len() + names) + 8 * (types.len() + names + rs.len());
    // The directories, the data entries, the strings, the data.
    let entries = dirs;
    let mut strings = Vec::new();
    let strings_at = entries + 16 * rs.len();
    let mut b = alloc::vec![0u8; strings_at];
    let mut id = |i: &Id| match i {
        Id::Number(n) => *n as usize,
        Id::Name(s) => {
            let at = strings_at + strings.len();
            strings.extend_from_slice(&(s.len() as u16).to_le_bytes());
            s.iter().for_each(|c| strings.extend_from_slice(&c.to_le_bytes()));
            at | 1 << 31
        }
    };
    let head = |b: &mut [u8], at: usize, ids: &[(usize, usize)]| {
        let named = ids.iter().filter(|e| e.0 >> 31 != 0).count();
        w16(b, at + 12, named);
        w16(b, at + 14, ids.len() - named);
        for (i, (id, to)) in ids.iter().enumerate() {
            w32(b, at + 16 + 8 * i, *id);
            w32(b, at + 20 + 8 * i, *to);
        }
    };
    let mut next = 16 + 8 * types.len();
    let mut level = Vec::new();
    let mut pending = Vec::new();
    for (ty, ns) in &types {
        level.push((id(ty), next | 1 << 31));
        pending.push((next, ns));
        next += 16 + 8 * ns.len();
    }
    head(&mut b, 0, &level);
    let mut leaf = 0;
    for (at, ns) in pending {
        let mut level = Vec::new();
        for (name, ls) in ns {
            level.push((id(name), next | 1 << 31));
            let l: Vec<_> = ls.iter().enumerate().map(|(i, r)| (r.lang as usize, entries + 16 * (leaf + i))).collect();
            head(&mut b, next, &l);
            leaf += ls.len();
            next += 16 + 8 * ls.len();
        }
        head(&mut b, at, &level);
    }
    b.extend_from_slice(&strings);
    for (i, r) in rs.iter().enumerate() {
        b.resize(up(b.len(), 8), 0);
        let at = b.len();
        w32(&mut b, entries + 16 * i, rva + at);
        w32(&mut b, entries + 16 * i + 4, r.data.len());
        w32(&mut b, entries + 16 * i + 8, r.codepage as usize);
        b.extend_from_slice(&r.data);
    }
    b
}

/// The file `f` with `rs` for its resources.
pub fn write(f: &[u8], rs: &[Resource]) -> Option<Vec<u8>> {
    let mut pe = Pe::parse(f)?;
    let mut f = f.to_vec();
    if pe.ndirs < 5 {
        return None;
    }
    // A signature: the file ends before it.
    let (cert, cert_size) = pe.dir(&f, 4);
    if cert != 0 {
        if cert + cert_size >= f.len() && cert < f.len() {
            f.truncate(cert);
        }
        let d = pe.dirs + 32;
        w32(&mut f, d, 0);
        w32(&mut f, d + 4, 0);
    }
    let (rva, _) = pe.dir(&f, 2);
    let mut here = pe.sections.iter().position(|s| rva != 0 && s.va == rva);
    if let Some(i) = here {
        // Room in memory up to the next section, or only .reloc behind it.
        let size = section(rs, rva).len();
        let next = pe.sections.iter().map(|s| s.va).filter(|&v| v > rva).min();
        let behind: Vec<_> = pe.sections.iter().filter(|s| s.va > rva).collect();
        let reloc = pe.dir(&f, 5).0;
        let movable = behind.len() == 1 && behind[0].va == reloc;
        if next.is_some_and(|n| rva + size > n) && !movable || pe.sections[i].at == 0 {
            here = None;
        }
    }
    let i = match here {
        Some(i) => i,
        None => {
            // A new section, if the headers have room for it.
            let t = pe.table + 40 * pe.sections.len();
            let first = pe.sections.iter().filter(|s| s.at != 0).map(|s| s.at).min().unwrap_or(pe.headers);
            if t + 40 > first || f.get(t..t + 40)?.iter().any(|&b| b != 0) {
                return None;
            }
            let va = pe.sections.iter().map(|s| up(s.va + s.vsize.max(s.raw), pe.sec_align)).max()?;
            let at = up(pe.sections.iter().map(|s| s.at + s.raw).max()?, pe.file_align);
            if f.len() < at {
                f.resize(at, 0);
            }
            f[t..t + 8].copy_from_slice(b".rsrc\0\0\0");
            w32(&mut f, t + 12, va);
            w32(&mut f, t + 20, at);
            w32(&mut f, t + 36, 0x4000_0040);
            pe.sections.push(Section { vsize: 0, va, raw: 0, at });
            let n = pe.sections.len();
            w16(&mut f, pe.opt - 18, n);
            w32(&mut f, pe.opt + 60, up(t + 40, pe.file_align).max(pe.headers));
            n - 1
        }
    };
    let s = pe.sections[i];
    let mut b = section(rs, s.va);
    let size = b.len();
    b.resize(up(size, pe.file_align), 0);
    // In the file: what is behind moves by the difference.
    let end = (s.at + s.raw).min(f.len());
    let shift = b.len() as isize - (end - s.at) as isize;
    let grown = b.len();
    f.splice(s.at..end, b);
    let moved = |v: usize| if v >= end && v != 0 { (v as isize + shift) as usize } else { v };
    let t = |k: usize| pe.table + 40 * k;
    w32(&mut f, t(i) + 8, size);
    w32(&mut f, t(i) + 16, grown);
    w32(&mut f, pe.dirs + 16, s.va);
    w32(&mut f, pe.dirs + 20, size);
    for k in 0..pe.sections.len() {
        if k != i && pe.sections[k].at >= end && pe.sections[k].raw != 0 {
            pe.sections[k].at = moved(pe.sections[k].at);
            w32(&mut f, t(k) + 20, pe.sections[k].at);
        }
    }
    let sym = r32(&f, pe.opt - 12)?;
    w32(&mut f, pe.opt - 12, moved(sym));
    // In memory: the section behind (.reloc) comes right after it.
    let after = up(s.va + size, pe.sec_align);
    if let Some(k) = (0..pe.sections.len()).filter(|&k| pe.sections[k].va > s.va).min_by_key(|&k| pe.sections[k].va) {
        if here.is_some() && pe.sections[k].va == pe.dir(&f, 5).0 && pe.sections[k].va != after {
            pe.sections[k].va = after;
            w32(&mut f, t(k) + 12, after);
            w32(&mut f, pe.dirs + 40, after);
        }
    }
    pe.sections[i].vsize = size;
    pe.sections[i].raw = grown;
    let image = pe.sections.iter().map(|s| up(s.va + s.vsize.max(1), pe.sec_align)).max()?;
    w32(&mut f, pe.opt + 56, image);
    // SizeOfInitializedData.
    let init = r32(&f, pe.opt + 8)? as isize + shift;
    w32(&mut f, pe.opt + 8, init.max(0) as usize);
    // The debug directory has places in the file.
    let (d, n) = pe.dir(&f, 6);
    if let Some(at) = pe.offset(d).filter(|_| d != 0) {
        for e in (at..at + n / 28 * 28).step_by(28) {
            if let Some(p) = r32(&f, e + 24) {
                w32(&mut f, e + 24, moved(p));
            }
        }
    }
    let sum = pe.opt + 64;
    if r32(&f, sum)? != 0 {
        w32(&mut f, sum, 0);
        let mut c = 0u64;
        for w in f.chunks(2) {
            c += w[0] as u64 | (*w.get(1).unwrap_or(&0) as u64) << 8;
            c = (c & 0xffff) + (c >> 16);
        }
        let n = f.len();
        w32(&mut f, sum, c as usize + n);
    }
    Some(f)
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    /// A PE file of .text, perhaps .rsrc, .reloc.
    fn file(rsrc: bool) -> Vec<u8> {
        let mut f = vec![0u8; 0x200];
        f[..2].copy_from_slice(b"MZ");
        w32(&mut f, 60, 0x40);
        f[0x40..0x44].copy_from_slice(b"PE\0\0");
        let names: &[&[u8]] = if rsrc { &[b".text", b".rsrc", b".reloc"] } else { &[b".text", b".reloc"] };
        w16(&mut f, 0x46, names.len());
        w16(&mut f, 0x54, 224);
        let opt = 0x58;
        w16(&mut f, opt, 0x10b);
        w32(&mut f, opt + 32, 0x1000);
        w32(&mut f, opt + 36, 0x200);
        w32(&mut f, opt + 60, 0x200);
        w32(&mut f, opt + 64, 1);
        w32(&mut f, opt + 92, 16);
        for (i, n) in names.iter().enumerate() {
            let s = opt + 224 + 40 * i;
            f[s..s + n.len()].copy_from_slice(n);
            w32(&mut f, s + 8, 0x10);
            w32(&mut f, s + 12, 0x1000 * (i + 1));
            w32(&mut f, s + 16, 0x200);
            w32(&mut f, s + 20, 0x200 * (i + 1));
            f.extend(core::iter::repeat_n(if *n == b".rsrc" { 0 } else { i as u8 + 1 }, 0x200));
        }
        w32(&mut f, opt + 96 + 40, 0x1000 * names.len());
        if rsrc {
            w32(&mut f, opt + 96 + 16, 0x2000);
            w32(&mut f, opt + 96 + 20, 16);
        }
        f.extend_from_slice(b"overlay");
        f
    }

    fn some() -> Vec<Resource> {
        let r = |ty, name, lang, n: usize| Resource { ty, name, lang, codepage: 0, data: vec![n as u8; n] };
        let s = |t: &str| Id::Name(t.encode_utf16().collect());
        vec![r(s("AVI"), Id::Number(3), 0, 5), r(Id::Number(16), Id::Number(1), 1033, 7000), r(Id::Number(16), Id::Number(1), 1031, 1), r(Id::Number(24), s("ABC"), 0, 9)]
    }

    fn check(f: &[u8], want: &[Resource]) {
        let mut want = want.to_vec();
        want.sort_by(|a, b| (&a.ty, &a.name, a.lang).cmp(&(&b.ty, &b.name, b.lang)));
        assert_eq!(read(f).unwrap(), want);
        assert!(f.ends_with(b"overlay"));
        // The relocations are where their directory says, unchanged.
        let pe = Pe::parse(f).unwrap();
        let at = pe.offset(pe.dir(f, 5).0).unwrap();
        assert!(f[at] >= 2 && f[at..at + 0x200].iter().all(|&b| b == f[at]));
        // Sections do not overlap, in the file or in memory.
        let mut s = pe.sections.clone();
        s.sort_by_key(|s| s.va);
        assert!(s.windows(2).all(|w| w[0].va + w[0].vsize <= w[1].va && w[0].at + w[0].raw <= w[1].at));
        assert_eq!(r32(f, pe.opt + 56).unwrap() % 0x1000, 0);
    }

    #[test]
    fn replaced() {
        let f = file(true);
        assert_eq!(read(&f).unwrap(), vec![]);
        let g = write(&f, &some()).unwrap();
        check(&g, &some());
        // Fewer again: the file shrinks back.
        let h = write(&g, &some()[..1]).unwrap();
        check(&h, &some()[..1]);
        assert_eq!(h.len(), f.len());
        assert_eq!(write(&h, &some()).unwrap(), g);
    }

    #[test]
    fn added() {
        let g = write(&file(false), &some()).unwrap();
        check(&g, &some());
        assert_eq!(Pe::parse(&g).unwrap().sections.len(), 3);
        check(&write(&g, &some()[1..]).unwrap(), &some()[1..]);
    }
}
