//! The compound file (OLE structured storage, [MS-CFB]): Windows
//! Installer packages, Office documents. Read whole into a tree of
//! storages and streams; written back whole by `write`.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

const FREE: u32 = 0xFFFF_FFFF;
const END: u32 = 0xFFFF_FFFE;
const NOSTREAM: u32 = 0xFFFF_FFFF;

/// A storage: its streams and the storages in it, by name as stored
/// (UTF-16 decoded; MSI's packed table and stream names are left packed,
/// see [`decode_name`]).
#[derive(Debug, Default, Clone)]
pub struct Storage {
    pub streams: BTreeMap<String, Vec<u8>>,
    pub storages: BTreeMap<String, Storage>,
    pub clsid: [u8; 16],
    /// As read (not written): the state bits, and those with the times of
    /// creation and change (4, 8 and 8 bytes) of what is in it, by name.
    pub state: [u8; 4],
    pub details: BTreeMap<String, [u8; 20]>,
}

fn u16_at(d: &[u8], o: usize) -> u16 {
    u16::from_le_bytes([d[o], d[o + 1]])
}
fn u32_at(d: &[u8], o: usize) -> u32 {
    u32::from_le_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]])
}

struct Entry {
    name: String,
    kind: u8,
    left: u32,
    right: u32,
    child: u32,
    clsid: [u8; 16],
    details: [u8; 20],
    start: u32,
    size: u64,
}

/// Read a compound file. None if it is not one or is damaged.
pub fn read(d: &[u8]) -> Option<Storage> {
    if d.len() < 512 || d[..8] != [0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1] {
        return None;
    }
    let major = u16_at(d, 26);
    let shift = u16_at(d, 30);
    if !(7..=16).contains(&shift) {
        return None;
    }
    let ssz = 1usize << shift;
    let mshift = u16_at(d, 32);
    let mssz = 1usize << mshift.min(15);
    let nfat = u32_at(d, 44) as usize;
    let dir_start = u32_at(d, 48);
    let cutoff = u32_at(d, 56) as u64;
    let minifat_start = u32_at(d, 60);
    let mut difat = u32_at(d, 68);
    let mut ndifat = u32_at(d, 72);
    let sec = |i: u32| -> Option<&[u8]> {
        let o = (i as usize + 1).checked_mul(ssz)?;
        d.get(o..o + ssz).or_else(|| {
            // The last sector may be cut short.
            d.get(o..).filter(|s| !s.is_empty())
        })
    };
    let mut fat_secs: Vec<u32> = (0..109).map(|i| u32_at(d, 76 + 4 * i)).collect();
    let mut guard = 0;
    while difat != END && difat != FREE && ndifat > 0 && guard < 1 << 20 {
        let s = sec(difat)?;
        let n = ssz / 4;
        for i in 0..n - 1 {
            fat_secs.push(u32_at(s, 4 * i));
        }
        difat = u32_at(s, 4 * (n - 1));
        ndifat -= 1;
        guard += 1;
    }
    let mut fat: Vec<u32> = Vec::with_capacity(nfat * ssz / 4);
    for &f in fat_secs.iter().take(nfat) {
        let s = sec(f)?;
        for i in 0..s.len() / 4 {
            fat.push(u32_at(s, 4 * i));
        }
    }
    let chain = |start: u32, fat: &[u32]| -> Option<Vec<u32>> {
        let mut v = Vec::new();
        let mut s = start;
        while s != END && s != FREE {
            if v.len() > fat.len() {
                return None; // a loop
            }
            v.push(s);
            s = *fat.get(s as usize)?;
        }
        Some(v)
    };
    let read_chain = |start: u32, size: Option<u64>| -> Option<Vec<u8>> {
        let secs = chain(start, &fat)?;
        // All of it at once: growing a package's cabinet by doubling takes
        // a block of twice its size next to the old one.
        let mut out = Vec::with_capacity(size.map_or(secs.len() * ssz, |n| n as usize + ssz).min(secs.len() * ssz).min(d.len()));
        for s in secs {
            out.extend_from_slice(sec(s)?);
            if let Some(sz) = size {
                if out.len() as u64 >= sz {
                    break;
                }
            }
        }
        if let Some(sz) = size {
            if (out.len() as u64) < sz {
                return None;
            }
            out.truncate(sz as usize);
        }
        Some(out)
    };
    let dirs = read_chain(dir_start, None)?;
    let mut ents = Vec::new();
    for e in dirs.chunks_exact(128) {
        let nl = (u16_at(e, 64) as usize).min(64);
        let units: Vec<u16> = (0..nl.saturating_sub(2) / 2).map(|i| u16_at(e, 2 * i)).collect();
        let name = String::from_utf16_lossy(&units);
        let mut clsid = [0u8; 16];
        clsid.copy_from_slice(&e[80..96]);
        let mut size = u32_at(e, 120) as u64;
        if major >= 4 {
            size |= (u32_at(e, 124) as u64) << 32;
        }
        ents.push(Entry {
            name,
            kind: e[66],
            left: u32_at(e, 68),
            right: u32_at(e, 72),
            child: u32_at(e, 76),
            clsid,
            details: e[96..116].try_into().ok()?,
            start: u32_at(e, 116),
            size,
        });
    }
    let root = ents.first()?;
    if root.kind != 5 {
        return None;
    }
    let ministream = if root.start != END && root.start != FREE { read_chain(root.start, Some(root.size))? } else { Vec::new() };
    let minifat: Vec<u32> = match read_chain(minifat_start, None) {
        Some(m) => m.chunks_exact(4).map(|c| u32_at(c, 0)).collect(),
        None => Vec::new(),
    };
    let stream = |e: &Entry| -> Option<Vec<u8>> {
        if e.size == 0 {
            return Some(Vec::new());
        }
        if e.size < cutoff {
            let mut out = Vec::with_capacity(e.size as usize);
            for s in chain(e.start, &minifat)? {
                let o = s as usize * mssz;
                out.extend_from_slice(ministream.get(o..o + mssz)?);
            }
            if (out.len() as u64) < e.size {
                return None;
            }
            out.truncate(e.size as usize);
            Some(out)
        } else {
            read_chain(e.start, Some(e.size))
        }
    };
    fn walk(ents: &[Entry], at: u32, out: &mut Vec<u32>, depth: usize) {
        if at == NOSTREAM || at as usize >= ents.len() || depth > 4096 || out.contains(&at) {
            return;
        }
        out.push(at);
        let e = &ents[at as usize];
        walk(ents, e.left, out, depth + 1);
        walk(ents, e.right, out, depth + 1);
    }
    fn build(ents: &[Entry], at: u32, stream: &dyn Fn(&Entry) -> Option<Vec<u8>>, depth: usize) -> Option<Storage> {
        let mut st = Storage { clsid: ents[at as usize].clsid, state: ents[at as usize].details[..4].try_into().ok()?, ..Default::default() };
        if depth > 64 {
            return Some(st);
        }
        let mut kids = Vec::new();
        walk(ents, ents[at as usize].child, &mut kids, 0);
        for k in kids {
            let e = &ents[k as usize];
            st.details.insert(e.name.clone(), e.details);
            match e.kind {
                2 => {
                    st.streams.insert(e.name.clone(), stream(e)?);
                }
                1 => {
                    st.storages.insert(e.name.clone(), build(ents, k, stream, depth + 1)?);
                }
                _ => {}
            }
        }
        Some(st)
    }
    build(&ents, 0, &stream, 0)
}

const ALPHA: &[u8; 64] = b"0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz._";

/// MSI packs table and stream names two characters to a UTF-16 unit; a
/// table's name starts with U+4840. Gives ("!Table" style is not used):
/// (name, is a table).
pub fn decode_name(n: &str) -> (String, bool) {
    let mut out = String::new();
    let mut table = false;
    for (i, ch) in n.chars().enumerate() {
        let c = ch as u32;
        if (0x3800..0x4800).contains(&c) {
            let c = c - 0x3800;
            out.push(ALPHA[(c & 0x3f) as usize] as char);
            out.push(ALPHA[((c >> 6) & 0x3f) as usize] as char);
        } else if (0x4800..0x4840).contains(&c) {
            out.push(ALPHA[(c - 0x4800) as usize] as char);
        } else if c == 0x4840 && i == 0 {
            table = true;
        } else {
            out.push(ch);
        }
    }
    (out, table)
}

/// The packed form of a name (for writing).
pub fn encode_name(n: &str, table: bool) -> String {
    let idx = |c: u8| ALPHA.iter().position(|&a| a == c);
    let b = n.as_bytes();
    let mut out = String::new();
    if table {
        out.push('\u{4840}');
    }
    let mut i = 0;
    while i < b.len() {
        match idx(b[i]) {
            Some(x) => {
                if let Some(y) = b.get(i + 1).and_then(|&c| idx(c)) {
                    out.push(char::from_u32(0x3800 + x as u32 + ((y as u32) << 6)).unwrap());
                    i += 2;
                } else {
                    out.push(char::from_u32(0x4800 + x as u32).unwrap());
                    i += 1;
                }
            }
            None => {
                // Not packable: the rest as it is (MSI never does this for
                // valid names).
                for ch in n[i..].chars() {
                    out.push(ch);
                }
                return out;
            }
        }
    }
    out
}

/// Write a storage as a compound file (version 3, 512-byte sectors; every
/// stream in the regular FAT, which readers accept).
pub fn write(st: &Storage) -> Vec<u8> {
    // Directory entries, flattened: (name, kind, clsid, child list, data).
    struct E<'a> {
        name: String,
        kind: u8,
        clsid: [u8; 16],
        kids: Vec<usize>,
        data: Option<&'a [u8]>,
    }
    let mut ents: Vec<E> = vec![E { name: String::from("Root Entry"), kind: 5, clsid: st.clsid, kids: Vec::new(), data: None }];
    fn add<'a>(ents: &mut Vec<E<'a>>, me: usize, st: &'a Storage) {
        for (n, d) in &st.streams {
            ents.push(E { name: n.clone(), kind: 2, clsid: [0; 16], kids: Vec::new(), data: Some(d) });
            let k = ents.len() - 1;
            ents[me].kids.push(k);
        }
        for (n, s) in &st.storages {
            ents.push(E { name: n.clone(), kind: 1, clsid: s.clsid, kids: Vec::new(), data: None });
            let k = ents.len() - 1;
            ents[me].kids.push(k);
            add(ents, k, s);
        }
    }
    add(&mut ents, 0, st);
    const SS: usize = 512;
    // Sectors: streams first (each padded), then the directory, then the FAT.
    let mut body: Vec<u8> = Vec::new();
    let mut fat: Vec<u32> = Vec::new();
    let mut starts = vec![END; ents.len()];
    let place = |data: &[u8], fat: &mut Vec<u32>, body: &mut Vec<u8>| -> u32 {
        if data.is_empty() {
            return END;
        }
        let first = fat.len() as u32;
        let n = data.len().div_ceil(SS);
        for i in 0..n {
            fat.push(if i + 1 == n { END } else { first + i as u32 + 1 });
        }
        body.extend_from_slice(data);
        body.resize(body.len().div_ceil(SS) * SS, 0);
        first
    };
    // Streams under 4096 bytes would belong in the mini stream; a cutoff
    // of 0 is not allowed, so pad small streams? No: readers look at the
    // header's cutoff, and 4096 is required by the format. Put small
    // streams in the mini stream.
    let mut mini: Vec<u8> = Vec::new();
    let mut minifat: Vec<u32> = Vec::new();
    for (i, e) in ents.iter().enumerate() {
        if let Some(d) = e.data {
            if d.len() < 4096 {
                if d.is_empty() {
                    continue;
                }
                let first = minifat.len() as u32;
                let n = d.len().div_ceil(64);
                for k in 0..n {
                    minifat.push(if k + 1 == n { END } else { first + k as u32 + 1 });
                }
                mini.extend_from_slice(d);
                mini.resize(mini.len().div_ceil(64) * 64, 0);
                starts[i] = first;
            } else {
                starts[i] = place(d, &mut fat, &mut body);
            }
        }
    }
    starts[0] = place(&mini, &mut fat, &mut body);
    let mut mf = Vec::new();
    for v in &minifat {
        mf.extend_from_slice(&v.to_le_bytes());
    }
    let minifat_start = place(&mf, &mut fat, &mut body);
    let nminifat = mf.len().div_ceil(SS) as u32;
    // The directory: each storage's children as a balanced red-black tree,
    // sorted as the format wants (length, then upper case).
    let mut left = vec![NOSTREAM; ents.len()];
    let mut right = vec![NOSTREAM; ents.len()];
    let mut child = vec![NOSTREAM; ents.len()];
    let mut red = vec![false; ents.len()];
    for i in 0..ents.len() {
        let mut kids = ents[i].kids.clone();
        kids.sort_by(|&a, &b| {
            let (x, y) = (&ents[a].name, &ents[b].name);
            let (lx, ly) = (x.encode_utf16().count(), y.encode_utf16().count());
            lx.cmp(&ly).then_with(|| {
                let ux: Vec<u16> = x.encode_utf16().map(|c| if (b'a' as u16..=b'z' as u16).contains(&c) { c - 32 } else { c }).collect();
                let uy: Vec<u16> = y.encode_utf16().map(|c| if (b'a' as u16..=b'z' as u16).contains(&c) { c - 32 } else { c }).collect();
                ux.cmp(&uy)
            })
        });
        // Middle elements as roots: every leaf is at depth `full` or one
        // below, and those below the complete levels are red.
        let full = (usize::BITS - 1 - (kids.len() + 1).leading_zeros()) as usize;
        fn build(kids: &[usize], depth: usize, full: usize, left: &mut [u32], right: &mut [u32], red: &mut [bool]) -> u32 {
            if kids.is_empty() {
                return NOSTREAM;
            }
            let m = kids.len() / 2;
            let me = kids[m];
            red[me] = depth >= full;
            left[me] = build(&kids[..m], depth + 1, full, left, right, red);
            right[me] = build(&kids[m + 1..], depth + 1, full, left, right, red);
            me as u32
        }
        child[i] = build(&kids, 0, full, &mut left, &mut right, &mut red);
    }
    let mut dir = Vec::new();
    for (i, e) in ents.iter().enumerate() {
        let mut d = [0u8; 128];
        let units: Vec<u16> = e.name.encode_utf16().take(31).collect();
        for (k, u) in units.iter().enumerate() {
            d[2 * k..2 * k + 2].copy_from_slice(&u.to_le_bytes());
        }
        d[64..66].copy_from_slice(&((units.len() as u16 + 1) * 2).to_le_bytes());
        d[66] = e.kind;
        d[67] = if red[i] { 0 } else { 1 };
        d[68..72].copy_from_slice(&left[i].to_le_bytes());
        d[72..76].copy_from_slice(&right[i].to_le_bytes());
        d[76..80].copy_from_slice(&child[i].to_le_bytes());
        d[80..96].copy_from_slice(&e.clsid);
        d[116..120].copy_from_slice(&starts[i].to_le_bytes());
        let size = match e.data {
            Some(x) => x.len() as u32,
            None if i == 0 => mini.len() as u32,
            None => 0,
        };
        d[120..124].copy_from_slice(&size.to_le_bytes());
        dir.extend_from_slice(&d);
    }
    let dir_start = place(&dir, &mut fat, &mut body);
    // The FAT covers itself and the DIFAT sectors that list FAT sectors
    // past the header's 109: find n FAT sectors holding everything.
    let per = SS / 4;
    let ndifat_for = |n: usize| n.saturating_sub(109).div_ceil(per - 1);
    let mut nfat = 1usize;
    while (fat.len() + nfat + ndifat_for(nfat)).div_ceil(per) > nfat {
        nfat += 1;
    }
    let ndifat = ndifat_for(nfat);
    let fat_first = fat.len() as u32;
    for _ in 0..nfat {
        fat.push(0xFFFF_FFFD);
    }
    let difat_first = fat.len() as u32;
    for _ in 0..ndifat {
        fat.push(0xFFFF_FFFC);
    }
    fat.resize(nfat * per, FREE);
    let mut out = vec![0u8; SS];
    out[..8].copy_from_slice(&[0xD0, 0xCF, 0x11, 0xE0, 0xA1, 0xB1, 0x1A, 0xE1]);
    out[24..26].copy_from_slice(&0x3Eu16.to_le_bytes());
    out[26..28].copy_from_slice(&3u16.to_le_bytes());
    out[28..30].copy_from_slice(&0xFFFEu16.to_le_bytes());
    out[30..32].copy_from_slice(&9u16.to_le_bytes());
    out[32..34].copy_from_slice(&6u16.to_le_bytes());
    out[44..48].copy_from_slice(&(nfat as u32).to_le_bytes());
    out[48..52].copy_from_slice(&dir_start.to_le_bytes());
    out[56..60].copy_from_slice(&4096u32.to_le_bytes());
    out[60..64].copy_from_slice(&minifat_start.to_le_bytes());
    out[64..68].copy_from_slice(&nminifat.to_le_bytes());
    out[68..72].copy_from_slice(&(if ndifat > 0 { difat_first } else { END }).to_le_bytes());
    out[72..76].copy_from_slice(&(ndifat as u32).to_le_bytes());
    for i in 0..109 {
        let v = if i < nfat { fat_first + i as u32 } else { FREE };
        out[76 + 4 * i..80 + 4 * i].copy_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&body);
    for v in &fat {
        out.extend_from_slice(&v.to_le_bytes());
    }
    // The DIFAT sectors (they follow the FAT): 127 FAT sector numbers
    // each, then the next one's.
    let mut rest = (109..nfat).map(|i| fat_first + i as u32);
    for k in 0..ndifat {
        for _ in 0..per - 1 {
            out.extend_from_slice(&rest.next().unwrap_or(FREE).to_le_bytes());
        }
        let next = if k + 1 < ndifat { difat_first + k as u32 + 1 } else { END };
        out.extend_from_slice(&next.to_le_bytes());
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tree() -> Storage {
        let mut st = Storage::default();
        st.clsid = [7; 16];
        for i in 0..40 {
            st.streams.insert(alloc::format!("s{i}"), vec![i as u8; i * 300]);
        }
        let mut sub = Storage::default();
        sub.streams.insert(String::from("\u{1}CompObj"), vec![1, 2, 3]);
        sub.clsid = [9; 16];
        st.storages.insert(String::from("ObjectPool"), sub);
        st
    }

    #[test]
    fn round_trip() {
        let st = tree();
        let back = read(&write(&st)).expect("readable");
        assert_eq!(back.clsid, st.clsid);
        assert_eq!(back.streams, st.streams);
        assert_eq!(back.storages["ObjectPool"].streams, st.storages["ObjectPool"].streams);
        assert_eq!(back.storages["ObjectPool"].clsid, [9; 16]);
    }

    /// Every path from a storage's tree root to a missing child passes the
    /// same number of black nodes, and no red node has a red child.
    #[test]
    fn red_black() {
        let d = write(&tree());
        let dir_start = u32_at(&d, 48) as usize;
        let ent = |i: u32| {
            // The directory is contiguous in what `write` makes.
            let o = 512 + dir_start * 512 + i as usize * 128;
            (d[o + 67], u32_at(&d, o + 68), u32_at(&d, o + 72))
        };
        fn walk(ent: &dyn Fn(u32) -> (u8, u32, u32), n: u32, parent_red: bool) -> usize {
            if n == NOSTREAM {
                return 1;
            }
            let (color, l, r) = ent(n);
            let is_red = color == 0;
            assert!(!(is_red && parent_red), "red under red");
            let (a, b) = (walk(ent, l, is_red), walk(ent, r, is_red));
            assert_eq!(a, b, "black heights");
            a + !is_red as usize
        }
        let root_child = u32_at(&d, 512 + dir_start * 512 + 76);
        walk(&ent, root_child, false);
    }

    /// More than 109 FAT sectors: DIFAT sectors list the rest.
    #[test]
    fn difat() {
        let mut st = Storage::default();
        st.streams.insert(String::from("big"), (0..9_000_000u32).map(|i| (i * 7 + i / 513) as u8).collect());
        let d = write(&st);
        assert!(u32_at(&d, 72) > 0, "DIFAT sectors");
        let back = read(&d).expect("readable");
        assert_eq!(back.streams["big"], st.streams["big"]);
    }
}
