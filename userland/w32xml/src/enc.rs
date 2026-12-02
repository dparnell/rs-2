//! Bytes to text and back: UTF-8, UTF-16 (either order, by its byte order
//! mark or its first `<`), and the single-byte encodings a declaration
//! may name (ISO-8859-1, Windows-1252, US-ASCII).

use alloc::string::String;
use alloc::vec::Vec;

use crate::dom::pseudo_attr;

/// Windows-1252's 0x80..0x9F.
const CP1252: [u16; 32] = [
    0x20AC, 0x81, 0x201A, 0x0192, 0x201E, 0x2026, 0x2020, 0x2021, 0x02C6, 0x2030, 0x0160, 0x2039, 0x0152, 0x8D, 0x017D, 0x8F, 0x90, 0x2018, 0x2019, 0x201C, 0x201D, 0x2022, 0x2013, 0x2014, 0x02DC, 0x2122, 0x0161, 0x203A, 0x0153, 0x9D, 0x017E, 0x0178,
];

pub fn decode(b: &[u8]) -> String {
    if b.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&b[3..]).into_owned();
    }
    if b.starts_with(&[0xFF, 0xFE]) {
        return utf16(&b[2..], false);
    }
    if b.starts_with(&[0xFE, 0xFF]) {
        return utf16(&b[2..], true);
    }
    if b.len() >= 2 && b[0] == b'<' && b[1] == 0 {
        return utf16(b, false);
    }
    if b.len() >= 2 && b[0] == 0 && b[1] == b'<' {
        return utf16(b, true);
    }
    // The declaration's encoding, read as ASCII.
    let head: String = b.iter().take(200).take_while(|&&c| c != b'>').map(|&c| c as char).collect();
    let enc = if head.starts_with("<?xml") { pseudo_attr(&head, "encoding").unwrap_or_default() } else { String::new() };
    let e = enc.to_ascii_lowercase();
    if e == "iso-8859-1" || e == "latin1" || e == "us-ascii" || e == "ascii" || e.starts_with("iso-8859") {
        return b.iter().map(|&c| c as char).collect();
    }
    if e == "windows-1252" || e == "cp1252" {
        return b.iter().map(|&c| if (0x80..0xA0).contains(&c) { char::from_u32(CP1252[c as usize - 0x80] as u32).unwrap_or('?') } else { c as char }).collect();
    }
    match core::str::from_utf8(b) {
        Ok(s) => s.into(),
        // Not UTF-8 after all: MSXML fails; Latin-1 is kinder.
        Err(_) => b.iter().map(|&c| c as char).collect(),
    }
}

fn utf16(b: &[u8], be: bool) -> String {
    let units = b.chunks_exact(2).map(|c| if be { u16::from_be_bytes([c[0], c[1]]) } else { u16::from_le_bytes([c[0], c[1]]) });
    char::decode_utf16(units).map(|r| r.unwrap_or('\u{fffd}')).collect()
}

/// The bytes of a document saved in `encoding` (the declaration's; UTF-8
/// when it names none).
pub fn encode(s: &str, encoding: &str) -> Vec<u8> {
    let e = encoding.to_ascii_lowercase();
    if e == "utf-16" || e == "ucs-2" || e == "unicode" || e == "utf-16le" {
        let mut v = alloc::vec![0xFF, 0xFE];
        for u in s.encode_utf16() {
            v.extend_from_slice(&u.to_le_bytes());
        }
        return v;
    }
    let single = |max: u32, map1252: bool| {
        let mut v = Vec::with_capacity(s.len());
        for c in s.chars() {
            let u = c as u32;
            if u < 0x80 || (u <= max && !(map1252 && (0x80..0xA0).contains(&u))) {
                v.push(u as u8);
            } else if let Some(k) = CP1252.iter().position(|&m| map1252 && m as u32 == u && !(0x80..0xA0).contains(&u)) {
                v.push(0x80 + k as u8);
            } else {
                v.extend_from_slice(alloc::format!("&#{u};").as_bytes());
            }
        }
        v
    };
    if e == "iso-8859-1" || e == "latin1" {
        return single(0xFF, false);
    }
    if e == "us-ascii" || e == "ascii" {
        return single(0x7F, false);
    }
    if e == "windows-1252" || e == "cp1252" {
        return single(0xFF, true);
    }
    s.as_bytes().to_vec()
}
