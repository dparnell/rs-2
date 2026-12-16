//! What a Windows font file holds, as GetFontResourceInfo tells it: its
//! faces with what a LOGFONT says of each, and its description. Reads
//! TrueType and OpenType files (.TTF, .OTF), collections (.TTC) and
//! Windows' resource fonts (.FON: an NE module of FONT resources).

use alloc::vec::Vec;

/// One face of a file, as a LOGFONT selects it (strings UTF-16).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Face {
    /// The cell height and average width in pels (0 for a scalable
    /// face: any size).
    pub height: i32,
    pub width: i32,
    pub weight: i32,
    pub italic: bool,
    pub underline: bool,
    pub strikeout: bool,
    pub charset: u8,
    /// LOGFONT's lfPitchAndFamily: FIXED_PITCH 1 or VARIABLE_PITCH 2,
    /// and the FF_ family.
    pub pitch_family: u8,
    pub family: Vec<u16>,
    pub full_name: Vec<u16>,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct FontFile {
    pub faces: Vec<Face>,
    /// The file's description: TrueType faces' full names joined with
    /// " & ", a .FON module's description (after its "FONTRES ...:").
    pub description: Vec<u16>,
    pub truetype: bool,
}

fn u8_at(d: &[u8], o: usize) -> Option<u8> {
    d.get(o).copied()
}
fn be16(d: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*d.get(o)?, *d.get(o + 1)?]))
}
fn be32(d: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_be_bytes([*d.get(o)?, *d.get(o + 1)?, *d.get(o + 2)?, *d.get(o + 3)?]))
}
fn le16(d: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes([*d.get(o)?, *d.get(o + 1)?]))
}
fn le32(d: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes([*d.get(o)?, *d.get(o + 1)?, *d.get(o + 2)?, *d.get(o + 3)?]))
}

/// Latin-1 bytes (a .FON's names, a Mac name record) as UTF-16.
fn wide(b: &[u8]) -> Vec<u16> {
    b.iter().map(|&c| c as u16).collect()
}

/// What `d` holds (None: not a font file this reads).
pub fn parse(d: &[u8]) -> Option<FontFile> {
    match be32(d, 0)? {
        0x0001_0000 | 0x4f54_544f | 0x7472_7565 => {
            let f = sfnt(d, 0)?;
            Some(truetype(alloc::vec![f]))
        }
        0x7474_6366 => {
            let n = be32(d, 8)? as usize;
            let faces = (0..n.min(256)).map(|i| be32(d, 12 + 4 * i).and_then(|o| sfnt(d, o as usize))).collect::<Option<Vec<_>>>()?;
            (!faces.is_empty()).then(|| truetype(faces))
        }
        _ if d.starts_with(b"MZ") => fon(d),
        _ => None,
    }
}

/// A TrueType file cut down to what `parse` looks at (the names, the
/// weight, the pitch, which cmaps), given pieces of it by `read(offset,
/// length)`: naming the fonts of a machine with 15 MB Chinese, Japanese
/// and Korean ones takes a few KB of each. None: not a plain TrueType
/// file, or one that ends early.
pub fn head(read: &mut dyn FnMut(usize, usize) -> Option<Vec<u8>>) -> Option<Vec<u8>> {
    let start = read(0, 12)?;
    if !matches!(be32(&start, 0)?, 0x0001_0000 | 0x7472_7565) {
        return None;
    }
    let n = be16(&start, 4)? as usize;
    let dir = read(12, 16 * n)?;
    let mut out = start[..4].to_vec();
    let mut tables = Vec::new();
    for r in dir.chunks_exact(16) {
        let (at, len) = (be32(r, 8)? as usize, be32(r, 12)? as usize);
        // (Of post and cmap, the header and the list of subtables.)
        let want = match &r[..4] {
            b"name" | b"OS/2" | b"head" => len,
            b"post" => len.min(32),
            b"cmap" => len.min(4 + 8 * 64),
            _ => continue,
        };
        tables.push((&r[..4], read(at, want)?));
    }
    out.extend_from_slice(&(tables.len() as u16).to_be_bytes());
    out.extend_from_slice(&[0; 6]);
    let mut at = 12 + 16 * tables.len();
    for (tag, t) in &tables {
        out.extend_from_slice(tag);
        out.extend_from_slice(&[0; 4]);
        out.extend_from_slice(&(at as u32).to_be_bytes());
        out.extend_from_slice(&(t.len() as u32).to_be_bytes());
        at += t.len();
    }
    for (_, t) in tables {
        out.extend_from_slice(&t);
    }
    Some(out)
}

fn truetype(faces: Vec<Face>) -> FontFile {
    let mut description = Vec::new();
    for (i, f) in faces.iter().enumerate() {
        if i > 0 {
            description.extend(" & ".encode_utf16());
        }
        description.extend_from_slice(&f.full_name);
    }
    FontFile { faces, description, truetype: true }
}

/// The face of an sfnt (TrueType or OpenType) whose table directory is at
/// `base` (0, or a collection's offset; tables' offsets are the file's).
fn sfnt(d: &[u8], base: usize) -> Option<Face> {
    let n = be16(d, base + 4)? as usize;
    let table = |tag: &[u8; 4]| -> Option<usize> {
        (0..n).map(|i| base + 12 + 16 * i).find(|&r| d.get(r..r + 4) == Some(&tag[..])).and_then(|r| be32(d, r + 8)).map(|v| v as usize)
    };
    let name = table(b"name")?;
    let family = name_string(d, name, 1)?;
    let full_name = name_string(d, name, 4).unwrap_or_else(|| family.clone());
    let (mut weight, mut italic, mut panose) = (400, false, [0u8; 10]);
    if let Some(o) = table(b"OS/2") {
        weight = be16(d, o + 4)? as i32;
        italic = be16(d, o + 62)? & 1 != 0;
        panose.copy_from_slice(d.get(o + 32..o + 42)?);
    } else if let Some(h) = table(b"head") {
        let style = be16(d, h + 44)?;
        weight = if style & 1 != 0 { 700 } else { 400 };
        italic = style & 2 != 0;
    }
    let fixed = table(b"post").and_then(|p| be32(d, p + 12)).is_some_and(|v| v != 0);
    // A Windows symbol cmap (3, 0): SYMBOL_CHARSET.
    let symbol = table(b"cmap").is_some_and(|c| (0..be16(d, c + 2).unwrap_or(0) as usize).any(|i| be16(d, c + 4 + 8 * i) == Some(3) && be16(d, c + 6 + 8 * i) == Some(0)));
    // The FF_ family from PANOSE (kind, serif style).
    let ff = match (panose[0], panose[1]) {
        _ if fixed => 0x30,
        (3, _) => 0x40,
        (4, _) | (5, _) => 0x50,
        (2, 11..=13) => 0x20,
        (2, 2..=10) => 0x10,
        _ => 0,
    };
    Some(Face {
        weight,
        italic,
        charset: if symbol { 2 } else { 0 },
        pitch_family: if fixed { 1 } else { 2 } | ff,
        family,
        full_name,
        ..Default::default()
    })
}

/// A name table string by id: Windows' (US English first), else
/// Unicode's, else the Mac's (Roman, as Latin-1).
fn name_string(d: &[u8], t: usize, id: u16) -> Option<Vec<u16>> {
    let n = be16(d, t + 2)? as usize;
    let strings = t + be16(d, t + 4)? as usize;
    let mut best: Option<(u8, Vec<u16>)> = None;
    for i in 0..n {
        let r = t + 6 + 12 * i;
        if be16(d, r + 6)? != id {
            continue;
        }
        let (pid, lang) = (be16(d, r)?, be16(d, r + 4)?);
        let (len, off) = (be16(d, r + 8)? as usize, be16(d, r + 10)? as usize);
        let Some(s) = d.get(strings + off..strings + off + len) else { continue };
        let (rank, v) = match pid {
            3 => (if lang == 0x409 { 4 } else { 3 }, s.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect()),
            0 => (2, s.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect()),
            1 => (1, wide(s)),
            _ => continue,
        };
        if best.as_ref().is_none_or(|(r, _)| rank > *r) {
            best = Some((rank, v));
        }
    }
    best.map(|(_, v)| v).filter(|v| !v.is_empty())
}

/// A .FON's (a Windows NE module's) FONT resources, each a size of a
/// face (FNT); empty for anything else.
pub fn fon_fonts(d: &[u8]) -> Vec<&[u8]> {
    const RT_FONT: u16 = 0x8008;
    let mut out = Vec::new();
    let Some(ne) = le32(d, 0x3c).map(|v| v as usize) else { return out };
    if !d.starts_with(b"MZ") || d.get(ne..ne + 2) != Some(b"NE") {
        return out;
    }
    let Some(res) = le16(d, ne + 0x24).map(|v| ne + v as usize) else { return out };
    let Some(shift) = le16(d, res).map(|v| v as u32) else { return out };
    let mut o = res + 2;
    while let (Some(ty), Some(n)) = (le16(d, o), le16(d, o + 2)) {
        if ty == 0 {
            break;
        }
        for i in 0..n as usize {
            let e = o + 8 + 12 * i;
            if ty != RT_FONT {
                continue;
            }
            let (Some(at), Some(len)) = (le16(d, e), le16(d, e + 2)) else { break };
            let (at, len) = ((at as usize) << shift, (len as usize) << shift);
            if let Some(b) = d.get(at..(at + len).min(d.len())) {
                out.push(b);
            }
        }
        o += 8 + 12 * n as usize;
    }
    out
}

/// A .FON: its fonts and its description (the first non-resident name).
fn fon(d: &[u8]) -> Option<FontFile> {
    let ne = le32(d, 0x3c)? as usize;
    let faces: Vec<Face> = fon_fonts(d).into_iter().filter_map(fnt).collect();
    if faces.is_empty() {
        return None;
    }
    let nres = le32(d, ne + 0x2c)? as usize;
    let text = u8_at(d, nres).and_then(|k| d.get(nres + 1..nres + 1 + k as usize)).unwrap_or(&[]);
    let text = match text.iter().position(|&c| c == b':') {
        Some(i) => &text[i + 1..],
        None => text,
    };
    let text = text.trim_ascii();
    let description = if text.is_empty() { faces[0].family.clone() } else { wide(text) };
    Some(FontFile { faces, description, truetype: false })
}

/// A FONT resource's (FNT, version 2 or 3) header.
fn fnt(f: &[u8]) -> Option<Face> {
    let face_at = le32(f, 105)? as usize;
    let rest = f.get(face_at..)?;
    let name = &rest[..rest.iter().position(|&c| c == 0).unwrap_or(rest.len()).min(64)];
    let pf = u8_at(f, 90)?;
    Some(Face {
        height: le16(f, 88)? as i32,
        width: le16(f, 91)? as i32,
        weight: le16(f, 83)? as i32,
        italic: u8_at(f, 80)? != 0,
        underline: u8_at(f, 81)? != 0,
        strikeout: u8_at(f, 82)? != 0,
        charset: u8_at(f, 85)?,
        // FNT's bit 0 is set for a variable pitch.
        pitch_family: if pf & 1 != 0 { 2 } else { 1 } | (pf & 0xf0),
        family: wide(name),
        full_name: wide(name),
        ..Default::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    extern crate std;

    fn s(v: &[u16]) -> std::string::String {
        std::string::String::from_utf16_lossy(v)
    }

    #[test]
    fn liberation() {
        let p = concat!(env!("CARGO_MANIFEST_DIR"), "/../../dist/fonts/LIBSANSB.TTF");
        let Ok(d) = std::fs::read(p) else { return };
        let f = parse(&d).expect("parses");
        assert!(f.truetype);
        assert_eq!(f.faces.len(), 1);
        assert_eq!(s(&f.faces[0].family), "Liberation Sans");
        assert_eq!(s(&f.description), "Liberation Sans Bold");
        assert_eq!(f.faces[0].weight, 700);
        assert_eq!(f.faces[0].pitch_family, 0x22);
        let p = concat!(env!("CARGO_MANIFEST_DIR"), "/../../dist/fonts/LIBMONO.TTF");
        if let Ok(d) = std::fs::read(p) {
            assert_eq!(parse(&d).unwrap().faces[0].pitch_family, 0x31);
        }
    }

    /// The cut-down file says the same as the whole.
    #[test]
    fn heads() {
        for n in ["LIBSANSB.TTF", "LIBMONO.TTF", "LIBSANS.TTF"] {
            let p = std::format!("{}/../../dist/fonts/{n}", env!("CARGO_MANIFEST_DIR"));
            let Ok(d) = std::fs::read(p) else { return };
            let h = head(&mut |at, len| d.get(at..at + len).map(|s| s.to_vec())).expect("a TrueType file");
            assert!(h.len() < d.len() / 8, "{} of {}", h.len(), d.len());
            assert_eq!(parse(&h), parse(&d));
        }
        assert_eq!(head(&mut |_, _| Some(b"MZ\0\0\0\0\0\0\0\0\0\0".to_vec())), None);
    }

    /// A collection: two sfnts over the same tables.
    #[test]
    fn collection() {
        let p = concat!(env!("CARGO_MANIFEST_DIR"), "/../../dist/fonts/LIBSANS.TTF");
        let Ok(t) = std::fs::read(p) else { return };
        let n = be16(&t, 4).unwrap() as usize;
        let mut c = std::vec::Vec::new();
        c.extend_from_slice(b"ttcf\0\x01\0\0\0\0\0\x02");
        c.extend_from_slice(&20u32.to_be_bytes());
        c.extend_from_slice(&20u32.to_be_bytes());
        let dir = 12 + 16 * n;
        let mut d = t[..dir].to_vec();
        for i in 0..n {
            let r = 12 + 16 * i + 8;
            let o = be32(&t, r).unwrap() + 20 + dir as u32;
            d[r..r + 4].copy_from_slice(&o.to_be_bytes());
        }
        c.extend_from_slice(&d);
        c.extend_from_slice(&t[..]);
        // Tables at their offset + 20 + dir: the font's own bytes follow
        // the directory.
        let f = parse(&c).expect("parses");
        assert_eq!(f.faces.len(), 2);
        assert_eq!(s(&f.description), "Liberation Sans & Liberation Sans");
    }

    /// Windows 3.1's MS Serif (IBM's WIN-OS/2 copy), where unpacked.
    #[test]
    fn fon() {
        let p = concat!(env!("CARGO_MANIFEST_DIR"), "/../../work/unpacked/disk_w1/SYSTEM/SERIFE.FON");
        let Ok(d) = std::fs::read(p) else { return };
        let f = parse(&d).expect("parses");
        assert!(!f.truetype);
        assert!(f.faces.len() >= 4);
        assert_eq!(s(&f.faces[0].family), "MS Serif");
        assert_eq!(f.faces[0].pitch_family & 0xf, 2);
        assert!(f.faces.windows(2).all(|w| w[0].height <= w[1].height));
        assert!(s(&f.description).starts_with("MS Serif"));
        // As PM draws them: placed by code page 850.
        let fonts: std::vec::Vec<_> = fon_fonts(&d).into_iter().filter_map(crate::font::Font::from_fnt).collect();
        assert_eq!(fonts.len(), f.faces.len());
        let (font, info) = &fonts[0];
        assert_eq!(font.height, f.faces[0].height);
        assert_eq!(info.fields[13] as i32, font.height);
        assert!(font.char_width(b'W') > font.char_width(b'i'));
        // 850's é (0x82) is 1252's (0xe9): the same width as e's family.
        assert!(font.char_width(0x82) > 0);
        assert!((0..font.height).any(|r| (0..font.char_width(b'A')).any(|c| font.pixel(b'A', r, c))));
    }
}

/// Code page 1252's character `b`.
pub fn cp1252(b: u8) -> char {
    const HIGH: [u16; 32] = [
        0x20ac, 0xfffd, 0x201a, 0x0192, 0x201e, 0x2026, 0x2020, 0x2021, 0x02c6, 0x2030, 0x0160, 0x2039, 0x0152, 0xfffd, 0x017d, 0xfffd,
        0xfffd, 0x2018, 0x2019, 0x201c, 0x201d, 0x2022, 0x2013, 0x2014, 0x02dc, 0x2122, 0x0161, 0x203a, 0x0153, 0xfffd, 0x017e, 0x0178,
    ];
    match b {
        0x80..=0x9f => char::from_u32(HIGH[(b - 0x80) as usize] as u32).unwrap_or('?'),
        _ => b as char,
    }
}
