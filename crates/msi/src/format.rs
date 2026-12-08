//! Formatted text (the Formatted column type, MsiFormatRecord): [Prop],
//! [1], [%ENV], [#file], [!file], [$component], [\c], [~], nested [[x]],
//! and {...} groups that vanish when a property in them is empty.

use alloc::string::String;
use alloc::vec::Vec;

use crate::record::Record;

pub trait Lookup {
    fn property(&self, name: &str) -> Option<String>;
    fn environment(&self, name: &str) -> Option<String>;
    /// The target path of a file (`short`: 8.3 form).
    fn file(&self, key: &str, short: bool) -> Option<String>;
    /// The directory a component installs into (with a trailing '\').
    fn component(&self, key: &str) -> Option<String>;
}

/// No installer: only fields and literal escapes resolve.
pub struct NoLookup;
impl Lookup for NoLookup {
    fn property(&self, _: &str) -> Option<String> {
        None
    }
    fn environment(&self, _: &str) -> Option<String> {
        None
    }
    fn file(&self, _: &str, _: bool) -> Option<String> {
        None
    }
    fn component(&self, _: &str) -> Option<String> {
        None
    }
}

/// One [...] reference's value; None when it is not a reference (the text
/// stays as it is).
fn resolve(l: &dyn Lookup, rec: Option<&Record>, inner: &str, empty: &mut bool) -> Option<String> {
    let mut c = inner.chars();
    let first = c.next()?;
    let rest: String = c.collect();
    let v = match first {
        '\\' => {
            // [\x]: the character x.
            return Some(rest.chars().next().map(String::from).unwrap_or_default());
        }
        '~' if rest.is_empty() => return Some(String::from("\0")),
        '%' => l.environment(&rest),
        '#' => l.file(&rest, false),
        '!' => l.file(&rest, true),
        '$' => l.component(&rest),
        _ if inner.chars().all(|ch| ch.is_ascii_digit()) => {
            let n: usize = inner.parse().ok()?;
            match rec {
                Some(r) if n <= r.count() => Some(r.get(n).to_text()),
                _ => None,
            }
        }
        _ if inner.chars().all(|ch| ch.is_alphanumeric() || ch == '_' || ch == '.') => l.property(inner),
        _ => return None,
    };
    let v = v.unwrap_or_default();
    if v.is_empty() {
        *empty = true;
    }
    Some(v)
}

fn expand(l: &dyn Lookup, rec: Option<&Record>, s: &[char], empty: &mut bool, depth: usize) -> String {
    let mut out = String::new();
    let mut i = 0;
    while i < s.len() {
        let ch = s[i];
        if ch == '[' && s.get(i + 1) == Some(&'\\') && s.get(i + 3) == Some(&']') {
            // [\x]: the character x, even a bracket.
            out.push(s[i + 2]);
            i += 4;
        } else if ch == '[' && depth < 16 {
            // The matching ']', with nested [ ].
            let mut d = 0;
            let mut j = i;
            while j < s.len() {
                if s[j] == '[' && s.get(j + 1) == Some(&'\\') && s.get(j + 3) == Some(&']') {
                    j += 4;
                    continue;
                }
                if s[j] == '[' {
                    d += 1;
                } else if s[j] == ']' {
                    d -= 1;
                    if d == 0 {
                        break;
                    }
                }
                j += 1;
            }
            if j >= s.len() {
                out.extend(&s[i..]);
                break;
            }
            let inner = &s[i + 1..j];
            // [\x] takes x literally, even '[' or ']'.
            let inner_s: String = if inner.first() == Some(&'\\') { inner.iter().collect() } else { expand(l, rec, inner, empty, depth + 1) };
            match resolve(l, rec, &inner_s, empty) {
                Some(v) => out.push_str(&v),
                None => {
                    out.push('[');
                    out.push_str(&inner_s);
                    out.push(']');
                }
            }
            i = j + 1;
        } else if ch == '{' && depth < 16 {
            let mut d = 0;
            let mut j = i;
            while j < s.len() {
                if s[j] == '{' {
                    d += 1;
                } else if s[j] == '}' {
                    d -= 1;
                    if d == 0 {
                        break;
                    }
                }
                j += 1;
            }
            if j >= s.len() {
                out.extend(&s[i..]);
                break;
            }
            let inner = &s[i + 1..j];
            if inner.first() == Some(&'{') && j + 1 < s.len() && s[j - 1] == '}' {
                // {{...}}: kept with one pair of braces, as Windows does.
                out.push('{');
                out.push_str(&expand(l, rec, &inner[1..inner.len() - 1], empty, depth + 1));
                out.push('}');
            } else if inner.contains(&'[') {
                let mut e = false;
                let v = expand(l, rec, inner, &mut e, depth + 1);
                if !e {
                    out.push_str(&v);
                }
            } else {
                out.push('{');
                out.extend(inner);
                out.push('}');
            }
            i = j + 1;
        } else {
            out.push(ch);
            i += 1;
        }
    }
    out
}

/// Format `text` (record fields for [n]).
pub fn format(l: &dyn Lookup, rec: Option<&Record>, text: &str) -> String {
    let s: Vec<char> = text.chars().collect();
    let mut e = false;
    expand(l, rec, &s, &mut e, 0)
}

/// MsiFormatRecord: field 0 as the template, or "1: x 2: y " without one.
pub fn format_record(l: &dyn Lookup, rec: &Record) -> String {
    if rec.get(0).is_null() || rec.get(0).to_text().is_empty() {
        let mut out = String::new();
        for i in 1..=rec.count() {
            out.push_str(&alloc::format!("{}: {} ", i, rec.get(i).to_text()));
        }
        return out;
    }
    format(l, Some(rec), &rec.get(0).to_text())
}
