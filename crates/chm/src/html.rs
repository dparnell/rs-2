//! An HTML topic as IPF source: the text with its paragraphs, headings,
//! lists, bold/italic/underline, links to other topics of the file and
//! pictures. What a help topic needs and no more:
//!
//! - Ignored: the head (but the title), scripts, styles, objects (Office's
//!   ALink "Additional resources" buttons, its popup control), forms;
//!   style sheets and most attributes. Text is code page 1252, written
//!   as the IPF file's code page 437 (`winhlp::cp`).
//! - `H1`..`H3`: bold, H1 and H2 in a larger Helv; `P`, `DIV`, `TR`,
//!   `DT`, `HR`, `BLOCKQUOTE`: a new paragraph; `BR`: a line break; `PRE`:
//!   Courier with its lines and spaces kept.
//! - `OL`, `UL`, `LI`: IPF's lists; `DD`: indented.
//! - Tables: a row a paragraph, its cells apart on the line.
//! - `A HREF` to a topic of this file: a link (`:link reftype=hd`);
//!   others (scripts, other files, the web) stay plain text.
//! - `IMG`: `:artwork runin` when the picture is in the file (BMP, GIF),
//!   else its ALT text.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use winhlp::cp;

/// What the converter asks about the file.
pub trait Files {
    /// The panel (`res`) of a topic, by its absolute path ("/html/a.htm").
    fn topic(&self, path: &str) -> Option<u16>;
    /// Whether a picture is in the file and can be shown.
    fn picture(&self, path: &str) -> bool;
}

/// A converted topic.
pub struct Topic {
    /// IPF source of the text (after the panel's heading).
    pub out: Vec<u8>,
    /// The `TITLE`, else the first heading (code page 437).
    pub title: Vec<u8>,
}

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Gap {
    None,
    Space,
    Break,
    Para,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum List {
    Ol,
    Ul,
    Dl,
}

struct W<'f> {
    files: &'f dyn Files,
    dir: String,
    out: Vec<u8>,
    gap: Gap,
    /// Something written since the last paragraph.
    content: bool,
    bold: u32,
    italic: u32,
    under: u32,
    /// The style written (bit 0 italic, 1 bold, 2 underline).
    style: u8,
    /// A heading's font is set.
    font: bool,
    pre: u32,
    lists: Vec<List>,
    /// In a link (written).
    link: bool,
    /// Cells of the table row so far.
    cells: u32,
    title: Vec<u8>,
    in_title: bool,
    heading_text: Option<Vec<u8>>,
}

impl W<'_> {
    fn put(&mut self, s: &[u8]) {
        self.out.extend_from_slice(s);
    }

    fn line(&mut self) {
        if self.out.last().is_some_and(|&c| c != b'\n') {
            self.out.push(b'\n');
        }
    }

    fn want(&mut self, g: Gap) {
        if self.gap < g {
            self.gap = g;
        }
    }

    fn flush(&mut self) {
        match self.gap {
            Gap::None => {}
            Gap::Space => {
                if self.content && !self.out.last().is_some_and(|&c| c == b' ' || c == b'\n') {
                    self.out.push(b' ');
                }
            }
            Gap::Break if self.content => {
                self.line();
                self.put(b".br\n");
            }
            Gap::Para if self.content => {
                self.line();
                self.put(b":p.");
                self.content = false;
            }
            _ => {}
        }
        self.gap = Gap::None;
    }

    fn style(&mut self) {
        let want = (self.italic > 0) as u8 | ((self.bold > 0) as u8) << 1 | ((self.under > 0) as u8) << 2;
        if want == self.style {
            return;
        }
        if self.style != 0 {
            let hp = hp(self.style);
            self.put(format!(":ehp{hp}.").as_bytes());
        }
        if want != 0 {
            let hp = hp(want);
            self.put(format!(":hp{hp}.").as_bytes());
        }
        self.style = want;
    }

    fn begin(&mut self) {
        self.flush();
        self.style();
        self.content = true;
    }

    fn text(&mut self, s: &[u8]) {
        if self.in_title {
            for &c in s {
                if self.title.len() < 120 {
                    cp::push(&mut self.title, if c < 0x20 { b' ' } else { c });
                }
            }
            return;
        }
        for &c in s {
            if self.pre == 0 && (c == b' ' || c == b'\t' || c == b'\r' || c == b'\n') {
                if self.content {
                    self.want(Gap::Space);
                }
                continue;
            }
            if self.pre > 0 && c == b'\n' {
                self.want(Gap::Break);
                self.content = true;
                continue;
            }
            if c == b'\r' {
                continue;
            }
            self.begin();
            if let Some(h) = &mut self.heading_text {
                if h.len() < 120 {
                    cp::push(h, c);
                }
            }
            match c {
                b' ' | b'\t' => self.put(b"&rbl."),
                0xa0 => self.put(b"&rbl."),
                b':' => self.put(b"&colon."),
                b'&' => self.put(b"&amp."),
                b'.' if self.out.last().is_none_or(|&l| l == b'\n') => self.put(b"&per."),
                _ => {
                    let mut b = Vec::new();
                    cp::push(&mut b, c);
                    self.put(&b);
                }
            }
        }
    }

    fn end_link(&mut self) {
        if self.link {
            self.style_off();
            self.put(b":elink.");
            self.link = false;
        }
    }

    /// End the style (before a tag that cannot be inside it).
    fn style_off(&mut self) {
        if self.style != 0 {
            let hp = hp(self.style);
            self.put(format!(":ehp{hp}.").as_bytes());
            self.style = 0;
        }
    }

    /// The absolute path of `href` from this topic's folder; None for
    /// other files, scripts and the web.
    fn resolve(&self, href: &str) -> Option<String> {
        let h = href.split('#').next().unwrap_or("");
        if h.is_empty() || h.contains(':') {
            return None;
        }
        let mut parts: Vec<&str> = if h.starts_with('/') { Vec::new() } else { self.dir.split('/').filter(|p| !p.is_empty()).collect() };
        for p in h.split('/') {
            match p {
                "" | "." => {}
                ".." => {
                    parts.pop();
                }
                p => parts.push(p),
            }
        }
        let mut s = String::new();
        for p in parts {
            s.push('/');
            s.push_str(&unescape_url(p));
        }
        Some(s)
    }

    fn tag(&mut self, name: &str, close: bool, attrs: &[(String, String)]) {
        let attr = |n: &str| attrs.iter().find(|a| a.0 == n).map(|a| a.1.as_str());
        match (name, close) {
            ("title", false) => self.in_title = true,
            ("title", true) => self.in_title = false,
            ("p" | "div" | "center" | "blockquote" | "address" | "table" | "form", _) => self.want(Gap::Para),
            ("br", false) => {
                self.flush();
                self.line();
                self.put(b".br\n");
                self.content = true;
            }
            ("hr", false) => self.want(Gap::Para),
            ("h1" | "h2" | "h3" | "h4" | "h5" | "h6", false) => {
                self.end_link();
                self.want(Gap::Para);
                self.flush();
                self.style_off();
                let size = match name {
                    "h1" => Some(18),
                    "h2" => Some(14),
                    _ => None,
                };
                if let Some(s) = size {
                    self.put(format!(":font facename=Helv size={s}x{s}.").as_bytes());
                    self.font = true;
                }
                self.bold += 1;
                if self.heading_text.is_none() && self.title.is_empty() {
                    self.heading_text = Some(Vec::new());
                }
            }
            ("h1" | "h2" | "h3" | "h4" | "h5" | "h6", true) => {
                self.end_link();
                self.bold = self.bold.saturating_sub(1);
                self.style_off();
                if self.font {
                    self.put(b":font facename=default size=0x0.");
                    self.font = false;
                }
                if let Some(h) = self.heading_text.take() {
                    if self.title.is_empty() {
                        self.title = h.trim_ascii().to_vec();
                    }
                }
                self.want(Gap::Para);
            }
            ("b" | "strong", false) => self.bold += 1,
            ("b" | "strong", true) => self.bold = self.bold.saturating_sub(1),
            ("i" | "em" | "cite" | "var" | "dfn", false) => self.italic += 1,
            ("i" | "em" | "cite" | "var" | "dfn", true) => self.italic = self.italic.saturating_sub(1),
            ("u", false) => self.under += 1,
            ("u", true) => self.under = self.under.saturating_sub(1),
            ("pre" | "xmp" | "listing", false) => {
                self.want(Gap::Para);
                self.flush();
                self.style_off();
                self.put(b":font facename=Courier size=10x10.");
                self.pre += 1;
            }
            ("pre" | "xmp" | "listing", true) => {
                self.pre = self.pre.saturating_sub(1);
                self.style_off();
                self.put(b":font facename=default size=0x0.");
                self.want(Gap::Para);
            }
            ("ol" | "ul" | "dl" | "dir" | "menu", false) => {
                self.end_link();
                self.flush();
                self.style_off();
                self.line();
                let l = match name {
                    "ol" => List::Ol,
                    "dl" => List::Dl,
                    _ => List::Ul,
                };
                self.put(match l {
                    List::Ol => b":ol compact.\n",
                    List::Ul => b":ul compact.\n",
                    List::Dl => b":lm margin=1.\n",
                });
                self.lists.push(l);
                self.content = false;
                self.gap = Gap::None;
            }
            ("ol" | "ul" | "dl" | "dir" | "menu", true) => {
                self.end_link();
                self.style_off();
                if let Some(l) = self.lists.pop() {
                    self.line();
                    match l {
                        List::Ol => self.put(b":eol.\n"),
                        List::Ul => self.put(b":eul.\n"),
                        List::Dl => {
                            let m = self.margin();
                            self.put(format!(":lm margin={m}.\n").as_bytes());
                        }
                    }
                }
                self.content = true;
                self.gap = Gap::Para;
            }
            ("li", false) => {
                self.end_link();
                self.style_off();
                match self.lists.last() {
                    Some(List::Ol | List::Ul) => {
                        self.line();
                        self.put(b":li.");
                        self.content = false;
                        self.gap = Gap::None;
                    }
                    _ => {
                        self.want(Gap::Para);
                        self.flush();
                        self.begin();
                        self.put(b"o&rbl.");
                    }
                }
            }
            ("dt", false) => {
                self.end_link();
                self.style_off();
                self.want(Gap::Para);
                self.flush();
                let m = self.margin();
                self.put(format!(":lm margin={m}.").as_bytes());
            }
            ("dd", false) => {
                self.end_link();
                self.style_off();
                self.want(Gap::Break);
                self.flush();
                let m = self.margin() + 4;
                self.line();
                self.put(format!(":lm margin={m}.").as_bytes());
            }
            ("tr", false) => {
                self.want(Gap::Para);
                self.cells = 0;
            }
            ("td" | "th", false) => {
                if self.cells > 0 {
                    self.flush();
                    if self.content {
                        self.style_off();
                        self.put(b"&rbl.&rbl.&rbl.");
                    }
                }
                self.cells += 1;
                if name == "th" {
                    self.bold += 1;
                }
            }
            ("th", true) => self.bold = self.bold.saturating_sub(1),
            ("a", false) => {
                self.end_link();
                if let Some(res) = attr("href").and_then(|h| self.resolve(h)).and_then(|p| self.files.topic(&p)) {
                    self.flush();
                    self.style_off();
                    self.put(format!(":link reftype=hd res={res}.").as_bytes());
                    self.link = true;
                    self.content = true;
                }
            }
            ("a", true) => self.end_link(),
            ("img", false) => {
                let path = attr("src").and_then(|s| self.resolve(s));
                match path.filter(|p| self.files.picture(p)) {
                    Some(p) if !p.contains('\'') => {
                        self.begin();
                        self.style_off();
                        self.put(format!(":artwork runin name='{p}'.").as_bytes());
                    }
                    _ => {
                        if let Some(a) = attr("alt").map(|a| a.to_string()) {
                            self.text(&latin1(&a));
                        }
                    }
                }
            }
            _ => {}
        }
    }

    fn margin(&self) -> u32 {
        1 + 4 * self.lists.iter().filter(|&&l| l == List::Dl).count() as u32
    }
}

fn hp(style: u8) -> u8 {
    match style {
        1 => 1,
        2 => 2,
        3 => 3,
        4 => 5,
        5 => 6,
        _ => 7,
    }
}

/// `%20` and the like in a URL's path.
fn unescape_url(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(v) = u8::from_str_radix(core::str::from_utf8(&b[i + 1..i + 3]).unwrap_or("x"), 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// A Rust string's characters as code page 1252 bytes.
fn latin1(s: &str) -> Vec<u8> {
    s.chars().map(|c| uni_to_1252(c as u32)).collect()
}

/// A Unicode character as code page 1252 ('?' when it has none).
pub fn uni_to_1252(u: u32) -> u8 {
    match u {
        0..=0x7f | 0xa0..=0xff => u as u8,
        0x20ac => 0x80,
        0x201a => 0x82,
        0x192 => 0x83,
        0x201e => 0x84,
        0x2026 => 0x85,
        0x2020 => 0x86,
        0x2021 => 0x87,
        0x2c6 => 0x88,
        0x2030 => 0x89,
        0x160 => 0x8a,
        0x2039 => 0x8b,
        0x152 => 0x8c,
        0x17d => 0x8e,
        0x2018 => 0x91,
        0x2019 => 0x92,
        0x201c => 0x93,
        0x201d => 0x94,
        0x2022 => 0x95,
        0x2013 => 0x96,
        0x2014 => 0x97,
        0x2dc => 0x98,
        0x2122 => 0x99,
        0x161 => 0x9a,
        0x203a => 0x9b,
        0x153 => 0x9c,
        0x17e => 0x9e,
        0x178 => 0x9f,
        _ => b'?',
    }
}

/// A named or numbered character reference (without `&` and `;`), as
/// code page 1252.
fn entity(name: &[u8]) -> Option<u8> {
    if let Some(n) = name.strip_prefix(b"#") {
        let s = core::str::from_utf8(n).ok()?;
        let v = if let Some(h) = s.strip_prefix('x').or_else(|| s.strip_prefix('X')) { u32::from_str_radix(h, 16).ok()? } else { s.parse().ok()? };
        // Numbers 0x80..0x9F are code page 1252 in old pages.
        return Some(if (0x80..0xa0).contains(&v) { v as u8 } else { uni_to_1252(v) });
    }
    Some(match name {
        b"nbsp" => 0xa0,
        b"amp" => b'&',
        b"lt" => b'<',
        b"gt" => b'>',
        b"quot" => b'"',
        b"apos" => b'\'',
        b"copy" => 0xa9,
        b"reg" => 0xae,
        b"trade" => 0x99,
        b"deg" => 0xb0,
        b"middot" => 0xb7,
        b"bull" => 0x95,
        b"hellip" => 0x85,
        b"ndash" => 0x96,
        b"mdash" => 0x97,
        b"lsquo" => 0x91,
        b"rsquo" => 0x92,
        b"ldquo" => 0x93,
        b"rdquo" => 0x94,
        b"laquo" => 0xab,
        b"raquo" => 0xbb,
        b"times" => 0xd7,
        b"divide" => 0xf7,
        b"plusmn" => 0xb1,
        b"frac12" => 0xbd,
        b"frac14" => 0xbc,
        b"frac34" => 0xbe,
        b"sect" => 0xa7,
        b"para" => 0xb6,
        b"shy" => 0xad,
        b"euro" => 0x80,
        _ => {
            // Latin letters with accents: agrave, eacute, ouml...
            let s = core::str::from_utf8(name).ok()?;
            let (base, acc) = s.split_at(1);
            let b = base.as_bytes()[0];
            let up = b.is_ascii_uppercase();
            let row: &[u8] = match acc {
                "grave" => b"AEIOUaeiou",
                "acute" => b"AEIOUYaeiouy",
                "circ" => b"AEIOUaeiou",
                "tilde" => b"ANOano",
                "uml" => b"AEIOUaeiouy",
                "ring" => b"Aa",
                "cedil" => b"Cc",
                "slash" => b"Oo",
                _ => return None,
            };
            let _ = up;
            row.iter().position(|&c| c == b)?;
            let code: &[(u8, u8)] = match acc {
                "grave" => &[(b'A', 0xc0), (b'E', 0xc8), (b'I', 0xcc), (b'O', 0xd2), (b'U', 0xd9), (b'a', 0xe0), (b'e', 0xe8), (b'i', 0xec), (b'o', 0xf2), (b'u', 0xf9)],
                "acute" => &[(b'A', 0xc1), (b'E', 0xc9), (b'I', 0xcd), (b'O', 0xd3), (b'U', 0xda), (b'Y', 0xdd), (b'a', 0xe1), (b'e', 0xe9), (b'i', 0xed), (b'o', 0xf3), (b'u', 0xfa), (b'y', 0xfd)],
                "circ" => &[(b'A', 0xc2), (b'E', 0xca), (b'I', 0xce), (b'O', 0xd4), (b'U', 0xdb), (b'a', 0xe2), (b'e', 0xea), (b'i', 0xee), (b'o', 0xf4), (b'u', 0xfb)],
                "tilde" => &[(b'A', 0xc3), (b'N', 0xd1), (b'O', 0xd5), (b'a', 0xe3), (b'n', 0xf1), (b'o', 0xf5)],
                "uml" => &[(b'A', 0xc4), (b'E', 0xcb), (b'I', 0xcf), (b'O', 0xd6), (b'U', 0xdc), (b'a', 0xe4), (b'e', 0xeb), (b'i', 0xef), (b'o', 0xf6), (b'u', 0xfc), (b'y', 0xff)],
                "ring" => &[(b'A', 0xc5), (b'a', 0xe5)],
                "cedil" => &[(b'C', 0xc7), (b'c', 0xe7)],
                _ => &[(b'O', 0xd8), (b'o', 0xf8)],
            };
            code.iter().find(|c| c.0 == b)?.1
        }
    })
}

/// Text with its character references replaced (code page 1252).
pub fn decode_text(s: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(s.len());
    let mut i = 0;
    while i < s.len() {
        if s[i] == b'&' {
            let end = s[i + 1..].iter().take(10).position(|&c| c == b';' || !(c.is_ascii_alphanumeric() || c == b'#'));
            if let Some(n) = end {
                let name = &s[i + 1..i + 1 + n];
                if let Some(c) = entity(name) {
                    out.push(c);
                    i += 1 + n + (s.get(i + 1 + n) == Some(&b';')) as usize;
                    continue;
                }
            }
        }
        out.push(s[i]);
        i += 1;
    }
    out
}

/// The parts of a tag: lowercase name, closing, attributes (lowercase
/// names, values with references decoded).
fn parse_tag(t: &[u8]) -> (String, bool, Vec<(String, String)>) {
    let mut p = 0;
    let close = t.first() == Some(&b'/');
    if close {
        p = 1;
    }
    let start = p;
    while p < t.len() && !t[p].is_ascii_whitespace() && t[p] != b'/' {
        p += 1;
    }
    let name = String::from_utf8_lossy(&t[start..p]).to_ascii_lowercase();
    let mut attrs = Vec::new();
    loop {
        while p < t.len() && (t[p].is_ascii_whitespace() || t[p] == b'/') {
            p += 1;
        }
        if p >= t.len() {
            break;
        }
        let s = p;
        while p < t.len() && !t[p].is_ascii_whitespace() && t[p] != b'=' {
            p += 1;
        }
        let an = String::from_utf8_lossy(&t[s..p]).to_ascii_lowercase();
        while p < t.len() && t[p].is_ascii_whitespace() {
            p += 1;
        }
        let mut val = Vec::new();
        if t.get(p) == Some(&b'=') {
            p += 1;
            while p < t.len() && t[p].is_ascii_whitespace() {
                p += 1;
            }
            match t.get(p) {
                Some(&q) if q == b'"' || q == b'\'' => {
                    let e = t[p + 1..].iter().position(|&c| c == q).map_or(t.len(), |e| p + 1 + e);
                    val = t[p + 1..e].to_vec();
                    p = (e + 1).min(t.len());
                }
                _ => {
                    let s = p;
                    while p < t.len() && !t[p].is_ascii_whitespace() {
                        p += 1;
                    }
                    val = t[s..p].to_vec();
                }
            }
        }
        let v: String = decode_text(&val).iter().map(|&c| c as char).collect();
        attrs.push((an, v));
    }
    (name, close, attrs)
}

/// The elements whose content is skipped.
fn skipped(name: &str) -> bool {
    matches!(name, "script" | "style" | "object" | "applet" | "select" | "textarea" | "map" | "head" | "xml" | "comment")
}

/// Convert an HTML topic in folder `dir` ("/html/").
pub fn convert(html: &[u8], dir: &str, files: &dyn Files) -> Topic {
    let mut w = W {
        files,
        dir: dir.to_string(),
        out: Vec::new(),
        gap: Gap::None,
        content: false,
        bold: 0,
        italic: 0,
        under: 0,
        style: 0,
        font: false,
        pre: 0,
        lists: Vec::new(),
        link: false,
        cells: 0,
        title: Vec::new(),
        in_title: false,
        heading_text: None,
    };
    let mut i = 0;
    // The element whose content is being skipped, and the TITLE inside
    // the head.
    let mut skip: Option<String> = None;
    while i < html.len() {
        if html[i] == b'<' {
            if html[i + 1..].starts_with(b"!--") {
                let e = find(&html[i + 4..], b"-->").map_or(html.len(), |e| i + 4 + e + 3);
                i = e;
                continue;
            }
            let next = html.get(i + 1).copied().unwrap_or(0);
            if next.is_ascii_alphabetic() || next == b'/' || next == b'!' || next == b'?' {
                let e = tag_end(html, i + 1);
                let body = &html[i + 1..e.min(html.len())];
                i = (e + 1).min(html.len());
                if next == b'!' || next == b'?' {
                    continue;
                }
                let (name, close, attrs) = parse_tag(body);
                if let Some(s) = &skip {
                    if close && &name == s {
                        skip = None;
                    } else if s == "head" && name == "title" {
                        w.tag("title", close, &attrs);
                    } else if s == "head" && (name == "body") {
                        skip = None;
                    }
                    continue;
                }
                if !close && skipped(&name) && !body.ends_with(b"/") {
                    skip = Some(name);
                    continue;
                }
                if name == "body" || name == "html" {
                    continue;
                }
                w.tag(&name, close, &attrs);
                continue;
            }
        }
        let e = html[i..].iter().position(|&c| c == b'<').map_or(html.len(), |e| i + e).max(i + 1);
        if skip.is_none() || w.in_title {
            let t = decode_text(&html[i..e]);
            w.text(&t);
        }
        i = e;
    }
    w.end_link();
    w.style_off();
    if w.font {
        w.put(b":font facename=default size=0x0.");
    }
    while let Some(l) = w.lists.pop() {
        w.line();
        match l {
            List::Ol => w.put(b":eol.\n"),
            List::Ul => w.put(b":eul.\n"),
            List::Dl => w.put(b":lm margin=1.\n"),
        }
    }
    w.line();
    let title = w.title.trim_ascii().to_vec();
    Topic { out: w.out, title }
}

fn find(h: &[u8], n: &[u8]) -> Option<usize> {
    h.windows(n.len()).position(|w| w == n)
}

/// Where a tag that starts at `p` ends (its `>`), past quoted values.
fn tag_end(h: &[u8], mut p: usize) -> usize {
    let mut q = 0u8;
    while p < h.len() {
        let c = h[p];
        if q != 0 {
            if c == q {
                q = 0;
            }
        } else if c == b'"' || c == b'\'' {
            // Only a quote that starts a value.
            if p > 0 && (h[p - 1] == b'=' || h[p - 1].is_ascii_whitespace()) {
                q = c;
            }
        } else if c == b'>' {
            return p;
        }
        p += 1;
    }
    h.len()
}
