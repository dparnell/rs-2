//! The compound file (OLE structured storage, [MS-CFB]) that holds a
//! package: storages as a tree of streams and storages. Read only; a
//! database written back is made fresh by `write`.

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
        let mut out = Vec::new();
        for s in chain(start, &fat)? {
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
        let mut st = Storage { clsid: ents[at as usize].clsid, ..Default::default() };
        if depth > 64 {
            return Some(st);
        }
        let mut kids = Vec::new();
        walk(ents, ents[at as usize].child, &mut kids, 0);
        for k in kids {
            let e = &ents[k as usize];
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
    // The directory: each storage's children as a degenerate tree (all
    // right siblings), sorted as the format wants (length, then upper
    // case).
    let mut left = vec![NOSTREAM; ents.len()];
    let mut right = vec![NOSTREAM; ents.len()];
    let mut child = vec![NOSTREAM; ents.len()];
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
        if let Some(&f) = kids.first() {
            child[i] = f as u32;
        }
        for w in kids.windows(2) {
            right[w[0]] = w[1] as u32;
        }
        let _ = &mut left;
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
        d[67] = 1; // black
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
    // The FAT covers itself: find n with fat.len() + n entries in n sectors.
    let mut nfat = 1usize;
    while (fat.len() + nfat).div_ceil(SS / 4) > nfat {
        nfat += 1;
    }
    let fat_first = fat.len() as u32;
    for _ in 0..nfat {
        fat.push(0xFFFF_FFFD);
    }
    fat.resize(nfat * SS / 4, FREE);
    // DIFAT beyond 109 FAT sectors is not written (packages are small).
    assert!(nfat <= 109, "compound file too large");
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
    out[68..72].copy_from_slice(&END.to_le_bytes());
    for i in 0..109 {
        let v = if i < nfat { fat_first + i as u32 } else { FREE };
        out[76 + 4 * i..80 + 4 * i].copy_from_slice(&v.to_le_bytes());
    }
    out.extend_from_slice(&body);
    for v in &fat {
        out.extend_from_slice(&v.to_le_bytes());
    }
    out
}
