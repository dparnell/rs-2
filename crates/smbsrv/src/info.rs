//! The information classes of MS-FSCC that clients ask for.

use alloc::vec::Vec;

use smb::status::*;
use smb::wire::{oem, slice, u16_at, u32_at, utf16, Buf};

use crate::host::{Ea, Entry, Info, Result, Volume};

/// FileDirectory, FullDirectory, BothDirectory, Names, IdBothDirectory,
/// IdFullDirectory.
pub const DIRECTORY_CLASSES: [u8; 6] = [1, 2, 3, 12, 37, 38];

/// The attributes of a file: none is "normal".
pub fn attrs(i: &Info) -> u32 {
    match i.attrs & 0x37 {
        0 => 0x80,
        a => a,
    }
}

/// Creation, access, write and change time.
pub fn times(i: &Info) -> [u8; 32] {
    let mut t = [0; 32];
    for (n, v) in [i.created, i.accessed, i.written, i.written].into_iter().enumerate() {
        // Never zero, which some clients take for an error.
        let v = if v == 0 { smb::FILETIME_1970 } else { v };
        t[n * 8..n * 8 + 8].copy_from_slice(&v.to_le_bytes());
    }
    t
}

pub fn directory_entry(class: u8, e: &Entry) -> Vec<u8> {
    let i = &e.info;
    let name = utf16(&e.name);
    let mut b = Buf::new();
    b.u32(0).u32(0);
    if class == 12 {
        b.u32(name.len() as u32).bytes(&name);
        return b.0;
    }
    let size = if i.is_dir() { 0 } else { i.size };
    b.bytes(&times(i)).u64(size).u64(i.alloc).u32(attrs(i)).u32(name.len() as u32);
    if class != 1 {
        b.u32(i.ea_size);
    }
    if matches!(class, 3 | 37) {
        // No short name.
        b.u8(0).u8(0).zeros(24);
    }
    match class {
        37 => drop(b.u16(0).u64(i.id)),
        38 => drop(b.u32(0).u64(i.id)),
        _ => {}
    }
    b.bytes(&name);
    b.0
}

/// Whether `name` fits a wildcard pattern (MS-FSA 2.1.4.4): `*` and `?`,
/// and DOS's `<`, `>` and `"`.
pub fn matches(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.chars().map(|c| c.to_ascii_uppercase()).collect();
    let n: Vec<char> = name.chars().map(|c| c.to_ascii_uppercase()).collect();
    if p == ['*', '.', '*'] {
        return true;
    }
    // Where in the pattern one may be after each character of the name.
    let close = |set: &mut Vec<bool>| {
        for i in 0..p.len() {
            if set[i] && matches!(p[i], '*' | '<') {
                set[i + 1] = true;
            }
        }
    };
    let mut at = alloc::vec![false; p.len() + 1];
    at[0] = true;
    close(&mut at);
    let last_dot = n.iter().rposition(|&c| c == '.');
    for (k, &c) in n.iter().enumerate() {
        let mut next = alloc::vec![false; p.len() + 1];
        for i in 0..p.len() {
            if !at[i] {
                continue;
            }
            match p[i] {
                '*' => next[i] = true,
                // Anything up to the last dot.
                '<' => next[i] = last_dot.is_none_or(|d| k <= d),
                '?' => next[i + 1] = true,
                '>' if c != '.' => next[i + 1] = true,
                '"' if c == '.' => next[i + 1] = true,
                x if x == c => next[i + 1] = true,
                _ => {}
            }
        }
        close(&mut next);
        at = next;
    }
    // At the end `>` and `"` may stand for nothing.
    let mut i = p.len();
    loop {
        if at[i] {
            return true;
        }
        if i == 0 || !matches!(p[i - 1], '>' | '"' | '*' | '<') {
            return false;
        }
        i -= 1;
    }
}

pub fn file(class: u8, i: &Info, granted: u32, path: &str) -> Result<Vec<u8>> {
    let mut b = Buf::new();
    let links = |b: &mut Buf| {
        b.u64(i.alloc).u64(if i.is_dir() { 0 } else { i.size }).u32(1).u8(0).u8(i.is_dir() as u8).u16(0);
    };
    let name = utf16(&alloc::format!("\\{path}"));
    match class {
        4 => drop(b.bytes(&times(i)).u32(attrs(i)).u32(0)),
        5 => links(&mut b),
        6 => drop(b.u64(i.id)),
        7 => drop(b.u32(i.ea_size)),
        8 => drop(b.u32(granted)),
        9 => drop(b.u32(name.len() as u32).bytes(&name)),
        14 => drop(b.u64(0)),
        16 => drop(b.u32(0)),
        17 => drop(b.u32(0)),
        18 => {
            b.bytes(&times(i)).u32(attrs(i)).u32(0);
            links(&mut b);
            b.u64(i.id).u32(i.ea_size).u32(granted).u64(0).u32(0).u32(0).u32(name.len() as u32).bytes(&name);
        }
        // No short name.
        21 => return Err(OBJECT_NAME_NOT_FOUND),
        // One stream, the data.
        22 => {
            if !i.is_dir() {
                let s = utf16("::$DATA");
                b.u32(0).u32(s.len() as u32).u64(i.size).u64(i.alloc).bytes(&s);
            }
        }
        28 => drop(b.u64(i.size).u64(0)),
        34 => drop(b.bytes(&times(i)).u64(i.alloc).u64(if i.is_dir() { 0 } else { i.size }).u32(attrs(i)).u32(0)),
        35 => drop(b.u32(attrs(i)).u32(0)),
        48 => {
            let n = utf16(path);
            b.u32(n.len() as u32).bytes(&n);
        }
        59 => drop(b.u64(1).u64(i.id).u64(0)),
        _ => return Err(0xC000_0003),
    }
    Ok(b.0)
}

pub fn volume(class: u8, v: &Volume) -> Result<Vec<u8>> {
    let unit = v.unit.max(512);
    let (total, free) = (v.total / unit as u64, v.free / unit as u64);
    let mut b = Buf::new();
    match class {
        1 => {
            let l = utf16(&v.label);
            b.u64(0).u32(v.serial).u32(l.len() as u32).u16(0).bytes(&l);
            // smbclient wants 24 bytes, as the C structure takes.
            while b.0.len() < 24 {
                b.u8(0);
            }
        }
        3 => drop(b.u64(total).u64(free).u32(unit / 512).u32(512)),
        // A disk, remote.
        4 => drop(b.u32(7).u32(0x10)),
        5 => {
            // Names keep their case; Windows does more with what it calls
            // NTFS, and the server does what it then asks.
            let n = utf16("NTFS");
            b.u32(2 | 4).u32(254).u32(n.len() as u32).bytes(&n);
        }
        7 => drop(b.u64(total).u64(free).u64(free).u32(unit / 512).u32(512)),
        11 => drop(b.u32(512).u32(512).u32(512).u32(512).u32(0).u32(0).u32(0)),
        _ => return Err(0xC000_0003),
    }
    Ok(b.0)
}

/// A security descriptor that says what is so: everybody who got here may
/// do what the share allows. `parts`: 1 owner, 2 group, 4 DACL.
pub fn security(mask: u32, parts: u32) -> Vec<u8> {
    const ADMINISTRATORS: [u8; 16] = [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 32, 2, 0, 0];
    const EVERYONE: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0];
    let mut b = Buf::new();
    b.u8(1).u8(0).u16(0x8000 | if parts & 4 != 0 { 4 } else { 0 }).zeros(16);
    for (bit, at) in [(1, 4), (2, 8)] {
        if parts & bit != 0 {
            let o = b.len() as u32;
            b.put_u32(at, o);
            b.bytes(&ADMINISTRATORS);
        }
    }
    if parts & 4 != 0 {
        let o = b.len() as u32;
        b.put_u32(16, o);
        b.u8(2).u8(0).u16(28).u16(1).u16(0).u8(0).u8(3).u16(20).u32(mask).bytes(&EVERYONE);
    }
    b.0
}

/// FILE_FULL_EA_INFORMATION.
pub fn build_eas(eas: &[Ea]) -> Vec<u8> {
    let mut b = Buf::new();
    for (i, (name, flags, value)) in eas.iter().enumerate() {
        let at = b.len();
        let n = oem(name);
        b.u32(0).u8(*flags).u8(n.len() as u8).u16(value.len() as u16).bytes(&n).u8(0).bytes(value);
        if i + 1 < eas.len() {
            b.align(4);
            let next = (b.len() - at) as u32;
            b.put_u32(at, next);
        }
    }
    b.0
}

pub fn parse_eas(d: &[u8]) -> Vec<Ea> {
    let mut v = Vec::new();
    let mut at = 0;
    while at + 8 < d.len() && v.len() < 4096 {
        let (n, l) = (d[at + 5] as usize, u16_at(d, at + 6) as usize);
        let name = smb::wire::from_oem(slice(d, at + 8, n));
        let value = slice(d, at + 9 + n, l);
        if value.len() != l || name.is_empty() {
            break;
        }
        v.push((name, d[at + 4], value.to_vec()));
        match u32_at(d, at) as usize {
            0 => break,
            x => at += x,
        }
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wildcards() {
        for (p, n, yes) in [
            ("*", "a", true),
            ("*.TXT", "read.me.txt", true),
            ("*.txt", "a.txt2", false),
            ("a?c", "ABC", true),
            ("a?c", "ac", false),
            ("<.DOC", "x.y.doc", true),
            ("a>>", "ab", true),
            ("a>>", "abcd", false),
            ("file\"", "file", true),
            ("file.txt", "FILE.TXT", true),
            ("", "a", false),
            ("*.*", "noext", true),
        ] {
            assert_eq!(matches(p, n), yes, "{p} {n}");
        }
    }

    #[test]
    fn ea_list() {
        let v: Vec<Ea> = alloc::vec![(".TYPE".into(), 0, b"Plain Text".to_vec()), ("X".into(), 0x80, Vec::new())];
        let b = build_eas(&v);
        assert_eq!(parse_eas(&b), v);
        for i in 0..b.len() {
            let mut z = b.clone();
            z[i] ^= 0xff;
            parse_eas(&z);
        }
    }
}
