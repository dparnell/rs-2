//! Sitemaps: the table of contents (`.hhc`) and the index (`.hhk`), HTML
//! lists of `<OBJECT type="text/sitemap">` items whose `<PARAM>`s name
//! them (`Name`; in an index, a keyword, then each topic's title) and
//! their topics (`Local`). `<UL>` nests them.

use crate::html::decode_text;
use alloc::string::String;
use alloc::vec::Vec;

#[derive(Debug, Clone, Default)]
pub struct Item {
    /// Nesting: 0 at the top.
    pub depth: usize,
    /// `Name` values (code page 1252).
    pub names: Vec<Vec<u8>>,
    /// `Local` values (paths in the file, as written).
    pub locals: Vec<String>,
}

fn attr<'a>(tag: &'a [u8], name: &[u8]) -> Option<&'a [u8]> {
    let low: Vec<u8> = tag.to_ascii_lowercase();
    let mut from = 0;
    while let Some(p) = low[from..].windows(name.len()).position(|w| w == name).map(|p| p + from) {
        from = p + name.len();
        if p > 0 && !low[p - 1].is_ascii_whitespace() {
            continue;
        }
        let mut q = from;
        while q < tag.len() && tag[q].is_ascii_whitespace() {
            q += 1;
        }
        if tag.get(q) != Some(&b'=') {
            continue;
        }
        q += 1;
        while q < tag.len() && tag[q].is_ascii_whitespace() {
            q += 1;
        }
        return Some(match tag.get(q) {
            Some(&c) if c == b'"' || c == b'\'' => {
                let e = tag[q + 1..].iter().position(|&x| x == c).map_or(tag.len(), |e| q + 1 + e);
                &tag[q + 1..e]
            }
            _ => {
                let e = tag[q..].iter().position(|x| x.is_ascii_whitespace() || *x == b'>').map_or(tag.len(), |e| q + e);
                &tag[q..e]
            }
        });
    }
    None
}

/// The items of a sitemap, in order.
pub fn parse(s: &[u8]) -> Vec<Item> {
    let mut items = Vec::new();
    let mut depth = 0usize;
    let mut cur: Option<Item> = None;
    let mut i = 0;
    while let Some(p) = s[i..].iter().position(|&c| c == b'<') {
        let st = i + p + 1;
        let e = s[st..].iter().position(|&c| c == b'>').map_or(s.len(), |e| st + e);
        let tag = &s[st..e];
        i = (e + 1).min(s.len());
        let name: Vec<u8> = tag.iter().take_while(|c| !c.is_ascii_whitespace()).map(|c| c.to_ascii_lowercase()).collect();
        match &name[..] {
            b"ul" => depth += 1,
            b"/ul" => depth = depth.saturating_sub(1),
            b"object" => {
                if attr(tag, b"type").is_some_and(|t| t.eq_ignore_ascii_case(b"text/sitemap")) {
                    cur = Some(Item { depth: depth.saturating_sub(1), ..Default::default() });
                }
            }
            b"param" => {
                if let (Some(c), Some(n), Some(v)) = (cur.as_mut(), attr(tag, b"name"), attr(tag, b"value")) {
                    let v = decode_text(v);
                    if n.eq_ignore_ascii_case(b"name") || n.eq_ignore_ascii_case(b"keyword") {
                        c.names.push(v);
                    } else if n.eq_ignore_ascii_case(b"local") {
                        c.locals.push(String::from_utf8_lossy(&v).into_owned());
                    }
                }
            }
            b"/object" => {
                if let Some(c) = cur.take() {
                    items.push(c);
                }
            }
            _ => {}
        }
        if i >= s.len() {
            break;
        }
    }
    items
}
