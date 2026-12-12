//! Windows' short (8.3) names for long ones: "Program Files" is
//! PROGRA~1. HPFS and JFS keep no second name, so rs2 makes them up the
//! way Windows does at creation time, from the directory as it is: the
//! first six usable characters, ~N, the first three of the extension; N
//! counts the directory's earlier long names that make the same start.
//! GetShortPathName hands them out, and every path a program gives goes
//! back through `expand` (os2_path), so a short name opens its file.
//! Programs from the 8.3 days take them apart in fixed buffers (Office
//! 2000's setup hex-encodes the file name of one into 36 bytes).

use alloc::vec::Vec;

use crate::z;

/// A name already 8.3: up to 8 characters, a dot and up to 3 more, none
/// of them a space or one FAT refuses.
pub fn is_83(name: &[u8]) -> bool {
    if name == b"." || name == b".." {
        return true;
    }
    let bad = |c: &u8| *c <= b' ' || b"\"*+,/:;<=>?[\\]|".contains(c);
    if name.is_empty() || name.iter().any(bad) {
        return false;
    }
    match name.iter().position(|&c| c == b'.') {
        None => name.len() <= 8,
        Some(i) => i >= 1 && i <= 8 && name.len() - i - 1 <= 3 && !name[i + 1..].contains(&b'.'),
    }
}

/// The parts a long name's short one starts from: the base (upper case,
/// no spaces or dots, at most 6) and the extension (at most 3).
fn basis(name: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let clean = |s: &[u8], max: usize| -> Vec<u8> {
        s.iter()
            .filter(|&&c| c != b' ' && c != b'.')
            .map(|&c| if b"+,;=[]".contains(&c) { b'_' } else { c.to_ascii_uppercase() })
            .take(max)
            .collect()
    };
    let trimmed: &[u8] = {
        let mut s = name;
        while s.first() == Some(&b'.') {
            s = &s[1..];
        }
        s
    };
    match trimmed.iter().rposition(|&c| c == b'.') {
        Some(i) if i > 0 => (clean(&trimmed[..i], 6), clean(&trimmed[i + 1..], 3)),
        _ => (clean(trimmed, 6), Vec::new()),
    }
}

/// The short name for the `k`th (from 1) long name with this basis.
fn make(base: &[u8], ext: &[u8], k: usize) -> Vec<u8> {
    let tail = alloc::format!("~{}", k);
    let keep = base.len().min(8 - tail.len());
    let mut s = base[..keep].to_vec();
    if s.is_empty() {
        s.push(b'_');
    }
    s.extend_from_slice(tail.as_bytes());
    if !ext.is_empty() {
        s.push(b'.');
        s.extend_from_slice(ext);
    }
    s
}

/// A directory's entry names, in the file system's order.
fn entries(dir: &[u8]) -> Vec<Vec<u8>> {
    let mut spec = dir.to_vec();
    if !spec.is_empty() && !spec.ends_with(b"\\") && !spec.ends_with(b":") {
        spec.push(b'\\');
    }
    spec.push(b'*');
    let spec = z(&spec);
    let mut out = Vec::new();
    let mut hdir = 0xffff_ffffu32;
    let mut buf = [0u8; 300];
    let mut count = 1u32;
    let mut rc = unsafe { os2::DosFindFirst(spec.as_ptr(), &mut hdir, 0x37, buf.as_mut_ptr(), buf.len() as u32, &mut count, 1) };
    if rc != 0 {
        return out;
    }
    while rc == 0 && count > 0 {
        let n = buf[28] as usize;
        out.push(buf[29..29 + n.min(255)].to_vec());
        count = 1;
        rc = unsafe { os2::DosFindNext(hdir, buf.as_mut_ptr(), buf.len() as u32, &mut count) };
    }
    unsafe { os2::DosFindClose(hdir) };
    out
}

/// Short names for a directory's long ones: (long, short).
fn aliases(dir: &[u8]) -> Vec<(Vec<u8>, Vec<u8>)> {
    let all = entries(dir);
    let mut used: alloc::collections::BTreeSet<Vec<u8>> = all.iter().filter(|n| is_83(n)).map(|n| n.to_ascii_uppercase()).collect();
    let mut next: alloc::collections::BTreeMap<(Vec<u8>, Vec<u8>), usize> = alloc::collections::BTreeMap::new();
    let mut out = Vec::new();
    for name in all.iter().filter(|n| !is_83(n)) {
        let key = basis(name);
        let k = next.entry(key.clone()).or_insert(1);
        // Not one an 8.3 name (or an earlier alias) already has.
        let mut s = make(&key.0, &key.1, *k);
        while used.contains(&s) {
            *k += 1;
            s = make(&key.0, &key.1, *k);
        }
        *k += 1;
        used.insert(s.clone());
        out.push((name.clone(), s));
    }
    out
}

/// A name shaped like a made-up short one: 8.3 with ~ and digits.
fn looks_short(c: &[u8]) -> bool {
    if !is_83(c) {
        return false;
    }
    let base = c.split(|&b| b == b'.').next().unwrap_or(c);
    match base.iter().rposition(|&b| b == b'~') {
        Some(i) => i + 1 < base.len() && base[i + 1..].iter().all(u8::is_ascii_digit),
        None => false,
    }
}

/// Split after a drive ("C:", "C:\\") or UNC root: (root, rest).
fn root(p: &[u8]) -> (&[u8], &[u8]) {
    if p.len() >= 2 && p[1] == b':' {
        let n = if p.len() >= 3 && p[2] == b'\\' { 3 } else { 2 };
        return p.split_at(n);
    }
    if p.starts_with(b"\\\\") {
        // \\server\share\
        let mut seps = 0;
        for (i, &c) in p.iter().enumerate().skip(2) {
            if c == b'\\' {
                seps += 1;
                if seps == 2 {
                    return p.split_at(i + 1);
                }
            }
        }
        return (p, &[]);
    }
    if p.starts_with(b"\\") {
        return p.split_at(1);
    }
    (&[], p)
}

fn join(dir: &[u8], name: &[u8]) -> Vec<u8> {
    let mut v = dir.to_vec();
    if !v.is_empty() && !v.ends_with(b"\\") && !v.ends_with(b":") {
        v.push(b'\\');
    }
    v.extend_from_slice(name);
    v
}

fn exists(p: &[u8]) -> bool {
    let p = z(p);
    let mut info = [0u8; 32];
    unsafe { os2::DosQueryPathInfo(p.as_ptr(), 1, info.as_mut_ptr(), info.len() as u32) == 0 }
}

/// A path with its short names (components with a ~ that do not exist as
/// they are) replaced by the long names they stand for.
pub fn expand(p: Vec<u8>) -> Vec<u8> {
    if !p.contains(&b'~') {
        return p;
    }
    let (r, rest) = root(&p);
    let mut out = r.to_vec();
    let comps: Vec<&[u8]> = rest.split(|&c| c == b'\\').collect();
    for (i, c) in comps.iter().enumerate() {
        let mut name = c.to_vec();
        if looks_short(c) && !exists(&join(&out, c)) {
            if let Some((l, _)) = aliases(&out).into_iter().find(|(_, s)| s.eq_ignore_ascii_case(c)) {
                name = l;
            }
        }
        if i > 0 {
            out.push(b'\\');
        }
        out.extend_from_slice(&name);
    }
    out
}

/// The short form of a path whose parts exist; None (file not found) if
/// one does not.
pub fn shorten(p: &[u8]) -> Option<Vec<u8>> {
    let (r, rest) = root(p);
    let mut real = r.to_vec(); // the long path so far, for listing
    let mut out = r.to_vec();
    let trailing = rest.ends_with(b"\\");
    let comps: Vec<&[u8]> = rest.split(|&c| c == b'\\').filter(|c| !c.is_empty()).collect();
    for (i, c) in comps.iter().enumerate() {
        // The component as the directory has it (a short one given: its
        // long name).
        let long = if exists(&join(&real, c)) {
            entries(&real).into_iter().find(|n| n.eq_ignore_ascii_case(c)).unwrap_or_else(|| c.to_vec())
        } else {
            aliases(&real).into_iter().find(|(_, s)| s.eq_ignore_ascii_case(c))?.0
        };
        let short = if is_83(&long) {
            c.to_vec()
        } else {
            aliases(&real).into_iter().find(|(l, _)| l.eq_ignore_ascii_case(&long)).map(|(_, s)| s).unwrap_or(long.clone())
        };
        real = join(&real, &long);
        if i > 0 {
            out.push(b'\\');
        }
        out.extend_from_slice(&short);
    }
    if comps.is_empty() && !exists(p) && !p.is_empty() {
        return None;
    }
    if trailing && !comps.is_empty() {
        out.push(b'\\');
    }
    Some(out)
}

/// The long form of a path whose parts exist.
pub fn lengthen(p: &[u8]) -> Option<Vec<u8>> {
    let e = expand(p.to_vec());
    let (r, rest) = root(&e);
    let mut out = r.to_vec();
    let trailing = rest.ends_with(b"\\");
    let comps: Vec<&[u8]> = rest.split(|&c| c == b'\\').filter(|c| !c.is_empty()).collect();
    for (i, c) in comps.iter().enumerate() {
        let full = join(&out, c);
        if !exists(&full) {
            return None;
        }
        let name = if *c == b"." || *c == b".." { c.to_vec() } else { entries(&out).into_iter().find(|n| n.eq_ignore_ascii_case(c)).unwrap_or_else(|| c.to_vec()) };
        if i > 0 {
            out.push(b'\\');
        }
        out.extend_from_slice(&name);
    }
    if trailing && !comps.is_empty() {
        out.push(b'\\');
    }
    Some(out)
}
