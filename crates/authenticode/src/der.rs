//! DER, as far as certificates and signed data need it.

use alloc::string::String;
use alloc::vec::Vec;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Der<'a> {
    pub tag: u8,
    pub body: &'a [u8],
    /// With its tag and length.
    pub raw: &'a [u8],
}

pub const INTEGER: u8 = 2;
pub const BIT_STRING: u8 = 3;
pub const OCTET_STRING: u8 = 4;
pub const OID: u8 = 6;
pub const SEQUENCE: u8 = 0x30;
pub const SET: u8 = 0x31;

/// The element at the start of `d`, and what follows it.
pub fn next(d: &[u8]) -> Option<(Der<'_>, &[u8])> {
    let tag = *d.first()?;
    let l = *d.get(1)? as usize;
    let (head, len) = if l < 0x80 {
        (2, l)
    } else {
        let n = l & 0x7f;
        if n == 0 || n > 4 {
            return None;
        }
        (2 + n, d.get(2..2 + n)?.iter().fold(0usize, |a, &b| a << 8 | b as usize))
    };
    let end = head.checked_add(len)?;
    Some((Der { tag, body: d.get(head..end)?, raw: &d[..end] }, &d[end..]))
}

pub fn read(d: &[u8]) -> Option<Der<'_>> {
    next(d).map(|x| x.0)
}

impl<'a> Der<'a> {
    /// The elements inside.
    pub fn items(&self) -> Items<'a> {
        Items(self.body)
    }
    pub fn expect(self, tag: u8) -> Option<Der<'a>> {
        (self.tag == tag).then_some(self)
    }
}

pub struct Items<'a>(pub &'a [u8]);

impl<'a> Iterator for Items<'a> {
    type Item = Der<'a>;
    fn next(&mut self) -> Option<Der<'a>> {
        let (d, rest) = next(self.0)?;
        self.0 = rest;
        Some(d)
    }
}

/// An element around a body.
pub fn wrap(tag: u8, body: &[u8]) -> Vec<u8> {
    let mut v = alloc::vec![tag];
    let n = body.len();
    if n < 0x80 {
        v.push(n as u8);
    } else {
        let b = (n as u32).to_be_bytes();
        let skip = b.iter().take_while(|x| **x == 0).count();
        v.push(0x80 | (4 - skip) as u8);
        v.extend(&b[skip..]);
    }
    v.extend(body);
    v
}

/// "1.2.840.113549.1.1.5"
pub fn oid_text(b: &[u8]) -> String {
    use core::fmt::Write;
    let mut s = String::new();
    let mut v = 0u64;
    for &x in b {
        v = v << 7 | (x & 0x7f) as u64;
        if x & 0x80 == 0 {
            if s.is_empty() {
                let a = (v / 40).min(2);
                let _ = write!(s, "{a}.{}", v - 40 * a);
            } else {
                let _ = write!(s, ".{v}");
            }
            v = 0;
        }
    }
    s
}

/// A UTCTime or GeneralizedTime as a FILETIME.
pub fn time(d: &Der) -> Option<u64> {
    let two = |i: usize| -> Option<u64> {
        let b = d.body.get(i..i + 2)?;
        b.iter().all(u8::is_ascii_digit).then(|| ((b[0] - b'0') * 10 + b[1] - b'0') as u64)
    };
    let (year, at) = match d.tag {
        0x17 => {
            let y = two(0)?;
            (if y < 50 { 2000 + y } else { 1900 + y }, 2)
        }
        0x18 => (two(0)? * 100 + two(2)?, 4),
        _ => return None,
    };
    let (month, day) = (two(at)?, two(at + 2)?);
    let (h, m) = (two(at + 4)?, two(at + 6)?);
    let s = two(at + 8).unwrap_or(0);
    if year < 1601 || !(1..=12).contains(&month) {
        return None;
    }
    // Days since 1601-01-01, counting years from March.
    let (y, mo) = if month > 2 { (year, month - 3) } else { (year - 1, month + 9) };
    let days = 365 * y + y / 4 - y / 100 + y / 400 + (153 * mo + 2) / 5 + day - 1;
    let days = days - 584_694;
    Some(((days * 24 + h) * 60 + m) * 60 * 10_000_000 + s * 10_000_000)
}
