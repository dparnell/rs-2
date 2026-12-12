//! Windows setup INF files as SETUPAPI reads them: `[sections]` of lines,
//! a line an optional `key =` and comma-separated fields, `;` comments,
//! `"quoted"` text (`""` a quote), `\` at a line's end joining the next.
//! `%name%` in a field is the `[Strings]` section's `name`, or a
//! directory id (`%10%`) the caller resolves; `%%` is a percent sign.
//! Substitution happens when a field is read, so a file appended later
//! (SetupOpenAppendInfFile) can supply strings. W32CAB's SETUPAPI uses it.

#![no_std]

extern crate alloc;

use alloc::vec::Vec;

/// A line: its key (text before `=`), and its fields as written (quotes
/// removed, `%...%` left for [`Inf::subst`]).
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    pub key: Option<Vec<u8>>,
    pub fields: Vec<Vec<u8>>,
}

impl Line {
    /// The key it is found by: its key, or a lone field when it has none
    /// (as SETUPAPI matches `[Section]` lines such as `File.dll`).
    pub fn match_key(&self) -> Option<&[u8]> {
        match &self.key {
            Some(k) => Some(k),
            None if self.fields.len() == 1 => Some(&self.fields[0]),
            None => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Section {
    pub name: Vec<u8>,
    pub lines: Vec<Line>,
}

#[derive(Clone, Debug, Default)]
pub struct Inf {
    pub sections: Vec<Section>,
}

fn eq(a: &[u8], b: &[u8]) -> bool {
    a.eq_ignore_ascii_case(b)
}

/// The text as bytes: UTF-16 (with its byte order mark) becomes 8-bit,
/// characters past 255 as '?'; a UTF-8 mark is dropped.
fn decode(data: &[u8]) -> Vec<u8> {
    if data.len() >= 2 && data[0] == 0xff && data[1] == 0xfe {
        return data[2..]
            .chunks_exact(2)
            .map(|c| {
                let u = u16::from_le_bytes([c[0], c[1]]);
                if u < 0x100 { u as u8 } else { b'?' }
            })
            .collect();
    }
    if data.starts_with(&[0xef, 0xbb, 0xbf]) {
        return data[3..].to_vec();
    }
    data.to_vec()
}

fn trim(mut s: &[u8]) -> &[u8] {
    while let [b' ' | b'\t', rest @ ..] = s {
        s = rest;
    }
    while let [rest @ .., b' ' | b'\t'] = s {
        s = rest;
    }
    s
}

/// One logical line split: (key, fields). `None` for an empty one.
fn split_line(text: &[u8]) -> Option<Line> {
    // Fields as (text, whether anything of it was quoted); whitespace
    // outside quotes is trimmed from each end.
    let mut fields: Vec<Vec<u8>> = Vec::new();
    let mut key: Option<Vec<u8>> = None;
    let mut cur: Vec<u8> = Vec::new();
    // Where unquoted trailing whitespace may be trimmed from.
    let mut hard = 0usize;
    let mut quoted = false;
    let mut any = false;
    let mut i = 0;
    let finish = |cur: &mut Vec<u8>, hard: usize| -> Vec<u8> {
        let mut end = cur.len();
        while end > hard && matches!(cur[end - 1], b' ' | b'\t') {
            end -= 1;
        }
        let v = cur[..end].to_vec();
        cur.clear();
        v
    };
    while i < text.len() {
        let c = text[i];
        if quoted {
            if c == b'"' {
                if text.get(i + 1) == Some(&b'"') {
                    cur.push(b'"');
                    i += 2;
                    hard = cur.len();
                    continue;
                }
                quoted = false;
                hard = cur.len();
            } else {
                cur.push(c);
                hard = cur.len();
            }
            i += 1;
            continue;
        }
        match c {
            b';' => break,
            b'"' => {
                quoted = true;
                any = true;
                hard = cur.len();
            }
            b'=' if key.is_none() && fields.is_empty() => {
                key = Some(finish(&mut cur, hard));
                hard = 0;
                any = true;
            }
            b',' => {
                fields.push(finish(&mut cur, hard));
                hard = 0;
                any = true;
            }
            b' ' | b'\t' if cur.is_empty() => {}
            _ => {
                cur.push(c);
                any = true;
            }
        }
        i += 1;
    }
    if !any {
        return None;
    }
    fields.push(finish(&mut cur, hard));
    Some(Line { key, fields })
}

impl Inf {
    /// Read a file's text.
    pub fn parse(data: &[u8]) -> Inf {
        let mut inf = Inf::default();
        inf.append(data);
        inf
    }

    /// Add a file's sections: lines of a section already here go after
    /// its own.
    pub fn append(&mut self, data: &[u8]) {
        let text = decode(data);
        let mut cur: Option<usize> = None;
        let mut pending: Vec<u8> = Vec::new();
        for raw in text.split(|&c| c == b'\n') {
            let raw = raw.strip_suffix(b"\r").unwrap_or(raw);
            if raw.contains(&0x1a) && trim(raw) == [0x1a] {
                break;
            }
            // A `\` ending the line (outside quotes and comments) joins
            // the next one.
            let body = strip_comment(raw);
            let t = trim(body);
            if let Some(stripped) = t.strip_suffix(b"\\") {
                pending.extend_from_slice(stripped);
                continue;
            }
            let joined;
            let line: &[u8] = if pending.is_empty() {
                raw
            } else {
                pending.extend_from_slice(body);
                joined = core::mem::take(&mut pending);
                &joined
            };
            let lt = trim(line);
            if lt.first() == Some(&b'[') {
                if let Some(end) = lt.iter().position(|&c| c == b']') {
                    let name = trim(&lt[1..end]).to_vec();
                    cur = Some(match self.sections.iter().position(|s| eq(&s.name, &name)) {
                        Some(k) => k,
                        None => {
                            self.sections.push(Section { name, lines: Vec::new() });
                            self.sections.len() - 1
                        }
                    });
                    continue;
                }
            }
            let Some(s) = cur else { continue };
            if let Some(l) = split_line(line) {
                self.sections[s].lines.push(l);
            }
        }
    }

    pub fn section(&self, name: &[u8]) -> Option<usize> {
        self.sections.iter().position(|s| eq(&s.name, name))
    }

    /// The first line of section `s` from line `from` on whose key is `key`.
    pub fn find(&self, s: usize, from: usize, key: &[u8]) -> Option<usize> {
        let lines = &self.sections.get(s)?.lines;
        (from..lines.len()).find(|&i| lines[i].match_key().is_some_and(|k| eq(k, key)))
    }

    pub fn line(&self, s: usize, l: usize) -> Option<&Line> {
        self.sections.get(s)?.lines.get(l)
    }

    /// `[Strings]`' value for `name` (a language's `[Strings.xxxx]` first).
    pub fn string(&self, name: &[u8]) -> Option<&[u8]> {
        let mut found = None;
        for (k, s) in self.sections.iter().enumerate() {
            if eq(&s.name, b"Strings") {
                found = Some(k);
            }
        }
        let s = found?;
        let l = self.find(s, 0, name)?;
        let line = self.line(s, l)?;
        Some(if line.key.is_some() { line.fields.first().map_or(&[][..], |f| f) } else { &[] })
    }

    /// A field's text with `%name%`s replaced: a `[Strings]` value, or for
    /// a number `dirid(n)`'s directory; unknown names stay as they are.
    pub fn subst(&self, text: &[u8], dirid: &dyn Fn(i32) -> Option<Vec<u8>>) -> Vec<u8> {
        let mut out = Vec::with_capacity(text.len());
        let mut i = 0;
        while i < text.len() {
            if text[i] != b'%' {
                out.push(text[i]);
                i += 1;
                continue;
            }
            let Some(len) = text[i + 1..].iter().position(|&c| c == b'%') else {
                out.extend_from_slice(&text[i..]);
                break;
            };
            let name = &text[i + 1..i + 1 + len];
            i += len + 2;
            if name.is_empty() {
                out.push(b'%');
                continue;
            }
            if let Some(v) = self.string(name) {
                out.extend_from_slice(v);
                continue;
            }
            if let Some(n) = parse_int(name) {
                if let Some(d) = dirid(n) {
                    out.extend_from_slice(&d);
                    continue;
                }
            }
            out.push(b'%');
            out.extend_from_slice(name);
            out.push(b'%');
        }
        out
    }
}

/// The part of a line before its comment (a `;` outside quotes).
fn strip_comment(s: &[u8]) -> &[u8] {
    let mut q = false;
    for (i, &c) in s.iter().enumerate() {
        match c {
            b'"' => q = !q,
            b';' if !q => return &s[..i],
            _ => {}
        }
    }
    s
}

/// A number as SETUPAPI reads one: decimal, `0x` hexadecimal, a sign.
pub fn parse_int(s: &[u8]) -> Option<i32> {
    let s = trim(s);
    let (neg, s) = match s {
        [b'-', r @ ..] => (true, r),
        [b'+', r @ ..] => (false, r),
        _ => (false, s),
    };
    let (radix, digits) = if s.len() > 2 && s[0] == b'0' && (s[1] | 0x20) == b'x' { (16, &s[2..]) } else { (10, s) };
    if digits.is_empty() {
        return None;
    }
    let mut v: u32 = 0;
    for &c in digits {
        let d = (c as char).to_digit(radix)?;
        v = v.wrapping_mul(radix).wrapping_add(d);
    }
    Some(if neg { (v as i32).wrapping_neg() } else { v as i32 })
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use alloc::vec;

    const TEXT: &[u8] = b"; a comment\r\n\
[Version]\r\n\
Signature=\"$CHICAGO$\"\r\n\
\r\n\
[DefaultInstall]\r\n\
AddReg = Reg.One, Reg.Two ; trailing\r\n\
\r\n\
[Reg.One]\r\n\
HKCR,\"CLSID\\{1}\",,,\"%Name%\"\r\n\
HKLM,Software\\X,Path,0x00020000,\"%10%\\a \"\"q\"\"\"\r\n\
HKLM,Software\\Y,Long,,one,\\\r\n\
    two\r\n\
[Files]\r\n\
file.dll\r\n\
[Strings]\r\n\
Name = \"Some Name\"\r\n";

    fn dirs(n: i32) -> Option<Vec<u8>> {
        (n == 10).then(|| b"C:\\WIN".to_vec())
    }

    #[test]
    fn parses() {
        let inf = Inf::parse(TEXT);
        let s = inf.section(b"defaultinstall").unwrap();
        let l = inf.line(s, 0).unwrap();
        assert_eq!(l.key.as_deref(), Some(&b"AddReg"[..]));
        assert_eq!(l.fields, vec![b"Reg.One".to_vec(), b"Reg.Two".to_vec()]);
        let r = inf.section(b"Reg.One").unwrap();
        let l = inf.line(r, 0).unwrap();
        assert_eq!(l.key, None);
        assert_eq!(l.fields.len(), 5);
        assert_eq!(l.fields[1], b"CLSID\\{1}");
        assert_eq!(l.fields[2], b"");
        assert_eq!(inf.subst(&l.fields[4], &dirs), b"Some Name");
        let l = inf.line(r, 1).unwrap();
        assert_eq!(inf.subst(&l.fields[4], &dirs), b"C:\\WIN\\a \"q\"");
        assert_eq!(parse_int(&l.fields[3]), Some(0x20000));
        let l = inf.line(r, 2).unwrap();
        assert_eq!(l.fields.len(), 6);
        assert_eq!(l.fields[5], b"two");
        let f = inf.section(b"Files").unwrap();
        assert_eq!(inf.find(f, 0, b"FILE.DLL"), Some(0));
        assert_eq!(inf.subst(b"%%x%unknown%", &dirs), b"%x%unknown%");
    }

    #[test]
    fn appends() {
        let mut inf = Inf::parse(b"[A]\nx=1\n");
        inf.append(b"[a]\ny=2\n[Strings]\nk=v\n");
        let s = inf.section(b"A").unwrap();
        assert_eq!(inf.sections[s].lines.len(), 2);
        assert_eq!(inf.subst(b"%K%", &dirs), b"v");
    }

    #[test]
    fn utf16() {
        let mut d = vec![0xff, 0xfe];
        for c in b"[S]\r\na=b\r\n" {
            d.extend_from_slice(&[*c, 0]);
        }
        let inf = Inf::parse(&d);
        assert_eq!(inf.line(0, 0).unwrap().fields[0], b"b");
    }
}
