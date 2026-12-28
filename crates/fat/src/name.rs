//! 8.3 names.

use alloc::string::String;

fn valid_char(c: u8) -> bool {
    c >= 0x80
        || c.is_ascii_alphanumeric()
        || b"!#$%&'()-@^_`{}~".contains(&c)
}

/// True if `name` is already a valid 8.3 name (case-insensitively).
pub fn valid_83(name: &str) -> bool {
    to_83(name).is_some()
}

/// The name's bytes: rs2 keeps OS/2 text one character per byte (code
/// page characters as U+0080..U+00FF), not UTF-8. None if a character is
/// beyond that.
fn os2_bytes(s: &str) -> Option<alloc::vec::Vec<u8>> {
    s.chars().map(|c| u8::try_from(c as u32).ok()).collect()
}

fn os2_string(b: &[u8]) -> String {
    b.iter().map(|&c| c as char).collect()
}

/// Normalise a name to upper-case `NAME.EXT`, or None if it does not fit
/// 8.3 or contains characters FAT does not allow. Code page characters
/// (bytes 0x80 and up) count as one each: UltiMail's mail store names
/// its files with 0xE0..0xED in them.
pub fn to_83(name: &str) -> Option<String> {
    if name.is_empty() || name == "." || name == ".." {
        return None;
    }
    let name = os2_bytes(name)?;
    let (base, ext) = match name.iter().rposition(|&c| c == b'.') {
        Some(0) => return None,
        Some(i) => (&name[..i], &name[i + 1..]),
        None => (&name[..], &[][..]),
    };
    // A trailing dot means "no extension" (OS/2 strips it).
    if base.is_empty() || base.len() > 8 || ext.len() > 3 {
        return None;
    }
    // OS/2 takes spaces inside FAT names (`EA DATA. SF`, `WP ROOT. SF`),
    // not at the start, nor at the end of a part (they would not come
    // back from the padded directory form).
    let ok = |p: &[u8]| p.iter().all(|&c| valid_char(c) || c == b' ') && p.last() != Some(&b' ');
    if !ok(base) || !ok(ext) || base[0] == b' ' {
        return None;
    }
    let mut s = os2_string(&base.to_ascii_uppercase());
    if !ext.is_empty() {
        s.push('.');
        s.push_str(&os2_string(&ext.to_ascii_uppercase()));
    }
    Some(s)
}

/// Pack `NAME.EXT` into the 11-byte directory form.
pub fn pack_83(name: &str) -> Option<[u8; 11]> {
    let mut out = [b' '; 11];
    let name = os2_bytes(name)?;
    let (base, ext) = match name.iter().rposition(|&c| c == b'.') {
        Some(i) if i > 0 => (&name[..i], &name[i + 1..]),
        _ => (&name[..], &[][..]),
    };
    if base.len() > 8 || ext.len() > 3 {
        return None;
    }
    for (d, s) in out.iter_mut().zip(base) {
        *d = s.to_ascii_uppercase();
    }
    for (d, s) in out[8..].iter_mut().zip(ext) {
        *d = s.to_ascii_uppercase();
    }
    if out[0] == 0xe5 {
        out[0] = 0x05;
    }
    Some(out)
}

/// Unpack an 11-byte directory name to `NAME.EXT`.
pub fn from_83(raw: &[u8]) -> String {
    let mut b = [0u8; 11];
    b.copy_from_slice(&raw[..11]);
    if b[0] == 0x05 {
        b[0] = 0xe5;
    }
    let base = trim(&b[..8]);
    let ext = trim(&b[8..11]);
    let mut s: String = base.iter().map(|&c| c as char).collect();
    if !ext.is_empty() {
        s.push('.');
        s.extend(ext.iter().map(|&c| c as char));
    }
    s
}

/// `hash` of the short name `raw` (11 bytes) as [`from_83`] reads it.
pub fn hash_83(raw: &[u8], hash: impl Fn(&mut dyn Iterator<Item = char>) -> u32) -> u32 {
    let mut b = [0u8; 11];
    b.copy_from_slice(&raw[..11]);
    if b[0] == 0x05 {
        b[0] = 0xe5;
    }
    let (base, ext) = (trim(&b[..8]), trim(&b[8..11]));
    let dot: &[u8] = if ext.is_empty() { &[] } else { b"." };
    hash(&mut base.iter().chain(dot).chain(ext).map(|&c| c as char))
}

/// Whether the short name `raw` (11 bytes) reads as `s` ([`from_83`]),
/// ASCII letters without case.
pub fn short_eq(raw: &[u8], s: &str) -> bool {
    let mut b = [0u8; 11];
    b.copy_from_slice(&raw[..11]);
    if b[0] == 0x05 {
        b[0] = 0xe5;
    }
    let base = trim(&b[..8]);
    let ext = trim(&b[8..11]);
    let dot: &[u8] = if ext.is_empty() { &[] } else { b"." };
    let mut it = base.iter().chain(dot).chain(ext).map(|&c| c as char);
    let mut cs = s.chars();
    loop {
        match (it.next(), cs.next()) {
            (None, None) => return true,
            (Some(a), Some(c)) if a.eq_ignore_ascii_case(&c) => {}
            _ => return false,
        }
    }
}

/// Whether the long name `w` (UTF-16) reads as `s`, ASCII letters without
/// case (bad UTF-16 reads as '?').
pub fn wide_eq(w: &[u16], s: &str) -> bool {
    let mut it = char::decode_utf16(w.iter().copied()).map(|r| r.unwrap_or('?'));
    let mut cs = s.chars();
    loop {
        match (it.next(), cs.next()) {
            (None, None) => return true,
            (Some(a), Some(c)) if a.eq_ignore_ascii_case(&c) => {}
            _ => return false,
        }
    }
}

fn trim(b: &[u8]) -> &[u8] {
    let n = b.iter().rposition(|&c| c != b' ').map_or(0, |i| i + 1);
    &b[..n]
}
