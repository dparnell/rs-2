//! A TrueType font under another name. Windows programs that read font
//! files themselves (WPF) look for "Arial" in the files' name tables; rs2
//! has the Liberation fonts, which measure the same, and its Win32 layer
//! gives them those names in the Fonts folder (docs/WIN32.md).

#![cfg_attr(not(test), no_std)]

extern crate alloc;

use alloc::string::String;
use alloc::vec::Vec;

fn be16(d: &[u8], i: usize) -> Option<usize> {
    d.get(i..i + 2).map(|b| u16::from_be_bytes([b[0], b[1]]) as usize)
}

fn be32(d: &[u8], i: usize) -> Option<usize> {
    d.get(i..i + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]) as usize)
}

fn sum(d: &[u8]) -> u32 {
    d.chunks(4).fold(0u32, |a, c| {
        let mut w = [0u8; 4];
        w[..c.len()].copy_from_slice(c);
        a.wrapping_add(u32::from_be_bytes(w))
    })
}

/// A name table with a family, a style and what follows from them, for
/// Windows and the Macintosh. The copyright and licence names of `old`
/// stay.
fn name_table(old: &[u8], family: &str, style: &str) -> Vec<u8> {
    let full = if style == "Regular" { String::from(family) } else { alloc::format!("{family} {style}") };
    let ps = alloc::format!("{}{}", family.replace(' ', ""), if style == "Regular" { String::new() } else { alloc::format!("-{}", style.replace(' ', "")) });
    let mut recs: Vec<([u16; 4], Vec<u8>)> = Vec::new();
    for (id, s) in [(1, family), (2, style), (3, &full), (4, &full), (6, &ps)] {
        recs.push(([1, 0, 0, id], s.bytes().collect()));
        recs.push(([3, 1, 0x409, id], s.encode_utf16().flat_map(|c| c.to_be_bytes()).collect()));
    }
    let (n, strings) = (be16(old, 2).unwrap_or(0), be16(old, 4).unwrap_or(0));
    for i in 0..n {
        let r = 6 + i * 12;
        let v: Vec<usize> = (0..6).filter_map(|k| be16(old, r + k * 2)).collect();
        // Copyright, version, trademark, maker, designer, licence...
        if v.len() == 6
            && matches!(v[3], 0 | 5 | 7..=14)
            && let Some(s) = old.get(strings + v[5]..strings + v[5] + v[4])
        {
            recs.push(([v[0] as u16, v[1] as u16, v[2] as u16, v[3] as u16], s.to_vec()));
        }
    }
    recs.sort_by_key(|r| r.0);
    recs.dedup_by_key(|r| r.0);
    let mut o = Vec::new();
    let w = |o: &mut Vec<u8>, v: usize| o.extend_from_slice(&(v as u16).to_be_bytes());
    w(&mut o, 0);
    w(&mut o, recs.len());
    w(&mut o, 6 + recs.len() * 12);
    let mut s: Vec<u8> = Vec::new();
    for (k, v) in &recs {
        k.iter().for_each(|&x| w(&mut o, x as usize));
        w(&mut o, v.len());
        w(&mut o, s.len());
        s.extend_from_slice(v);
    }
    o.extend_from_slice(&s);
    o
}

/// `font` as `family` in `style` ("Regular", "Bold", "Italic", "Bold
/// Italic"); none when it is not a TrueType file.
pub fn renamed(font: &[u8], family: &str, style: &str) -> Option<Vec<u8>> {
    if be32(font, 0)? != 0x10000 {
        return None;
    }
    let n = be16(font, 4)?;
    let mut tables: Vec<([u8; 4], Vec<u8>)> = Vec::new();
    for i in 0..n {
        let r = 12 + i * 16;
        let tag: [u8; 4] = font.get(r..r + 4)?.try_into().ok()?;
        let (at, len) = (be32(font, r + 8)?, be32(font, r + 12)?);
        let t = font.get(at..at.checked_add(len)?)?;
        match &tag {
            // The signature does not hold any more.
            b"DSIG" => {}
            b"name" => tables.push((tag, name_table(t, family, style))),
            _ => tables.push((tag, t.to_vec())),
        }
    }
    let n = tables.len();
    let e = n.checked_ilog2()?;
    let mut o = font[..4].to_vec();
    for v in [n, 16 << e, e as usize, n * 16 - (16 << e)] {
        o.extend_from_slice(&(v as u16).to_be_bytes());
    }
    let mut at = 12 + n * 16;
    let mut head = None;
    for (tag, t) in &mut tables {
        if tag == b"head" && t.len() >= 12 {
            t[8..12].fill(0);
            head = Some(at + 8);
        }
        o.extend_from_slice(tag);
        for v in [sum(t), at as u32, t.len() as u32] {
            o.extend_from_slice(&v.to_be_bytes());
        }
        at += t.len().next_multiple_of(4);
    }
    for (_, t) in &tables {
        o.extend_from_slice(t);
        o.resize(o.len().next_multiple_of(4), 0);
    }
    let adj = 0xb1b0_afbau32.wrapping_sub(sum(&o));
    let h = head?;
    o[h..h + 4].copy_from_slice(&adj.to_be_bytes());
    Some(o)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn font() -> Vec<u8> {
        // A font of three tables: enough for the table directory.
        let mut head = vec![0u8; 54];
        head[12..16].copy_from_slice(&0x5f0f_3cf5u32.to_be_bytes());
        let name = {
            let mut t = vec![0, 0, 0, 2, 0, 30];
            for (id, len, at) in [(0u16, 4u16, 0u16), (1, 2, 4)] {
                for v in [1, 0, 0, id, len, at] {
                    t.extend_from_slice(&v.to_be_bytes());
                }
            }
            t.extend_from_slice(b"FreeXX");
            t
        };
        let tabs: [(&[u8; 4], Vec<u8>); 4] = [(b"DSIG", vec![1; 8]), (b"glyf", vec![7; 33]), (b"head", head), (b"name", name)];
        let mut o = vec![0, 1, 0, 0, 0, 4, 0, 64, 0, 2, 0, 0];
        let mut at = 12 + 64;
        for (tag, t) in &tabs {
            o.extend_from_slice(*tag);
            for v in [sum(t), at as u32, t.len() as u32] {
                o.extend_from_slice(&v.to_be_bytes());
            }
            at += t.len().next_multiple_of(4);
        }
        for (_, t) in &tabs {
            o.extend_from_slice(t);
            o.resize(o.len().next_multiple_of(4), 0);
        }
        o
    }

    #[test]
    fn another_name() {
        let f = renamed(&font(), "Times New Roman", "Bold").unwrap();
        // The whole file adds up as it must.
        assert_eq!(sum(&f), 0xb1b0_afba);
        assert_eq!(be16(&f, 4), Some(3));
        let has = |s: &str| f.windows(s.len()).any(|w| w == s.as_bytes());
        assert!(has("Times New Roman Bold") && has("TimesNewRoman-Bold") && has("Free") && !has("XX"));
        let again = renamed(&f, "Arial", "Regular").unwrap();
        assert_eq!(sum(&again), 0xb1b0_afba);
        assert!(renamed(b"OTTO", "x", "y").is_none());
        for i in 0..font().len() {
            let mut b = font();
            b[i] ^= 0xff;
            renamed(&b, "a", "b");
            renamed(&font()[..i], "a", "b");
        }
    }
}
