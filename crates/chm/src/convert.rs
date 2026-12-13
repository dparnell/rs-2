//! A CHM as an IPF help library, converted a topic at a time.
//!
//! - Panels: one for each item of the table of contents (`.hhc`), in its
//!   order and at its depth (`:h1`..`:h6`; an item without a topic, a
//!   book, lists its items' links); then every other HTML file of the
//!   CHM, hidden. A topic's panel is the first that shows it.
//! - The outline ([`open`]) has every panel's heading and the index's
//!   keywords (`.hhk`) as `:i1.` entries, no text; [`Lazy::topic`]
//!   converts a panel's HTML (`crate::html`) when it is shown.
//! - Lookups: topic paths, the context numbers of `#IVB` (HH_HELP_CONTEXT:
//!   `u32` length, then `u32` number and `u32` offset of the topic's path
//!   in `#STRINGS` pairs), the keywords.
//! - Titles: `#TOPICS` has 16 bytes a topic: `u32`, `i32` offset of its
//!   title in `#STRINGS` (-1: none), `u32` offset of its `#URLTBL` entry
//!   (`u32` hash, `u32` topic, `u32` offset in `#URLSTR`, where two `u32`s
//!   and then the topic's path are), `u16`, `u16`. The hidden panels take
//!   their titles from there (else their file names).
//! - `#SYSTEM` (`u32` version, then `u16` code, `u16` length, data
//!   records) gives the title (3), the default topic (2), the contents
//!   file (0) and the index file (1).

use crate::html::{self, Files};
use crate::itss::Chm;
use crate::sitemap;
use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;
use winhlp::{cp, Converted, Src};

#[derive(Debug, Clone)]
pub enum Error {
    File(crate::itss::Error),
    /// The IPF compiler refused the generated source.
    Compile { line: usize, msg: String },
    NoPanel,
}

/// A panel: a topic (its path) or a book, its heading, its level (0:
/// hidden), its items (books).
struct Panel {
    file: Option<String>,
    title: Vec<u8>,
    level: u8,
    children: Vec<u16>,
}

/// A converted CHM's lookups.
pub struct Opened {
    /// The outline and the lookups WinHelp files have too (map numbers
    /// are `#IVB`'s context numbers, keywords the index's).
    pub help: Converted,
    /// Topic paths (lower case, from the root) and their panels, sorted.
    pub paths: Vec<(String, u16)>,
}

/// A topic's path as the lookups keep it: from the root, lower case,
/// without the file ("x.chm::") and the anchor.
pub fn norm(p: &str) -> String {
    let p = p.rsplit("::").next().unwrap_or(p);
    let p = p.split('#').next().unwrap_or(p);
    let mut s = String::new();
    if !p.starts_with('/') {
        s.push('/');
    }
    s.push_str(&p.replace('\\', "/"));
    s.to_ascii_lowercase()
}

impl Opened {
    /// The panel of a topic path ("html/a.htm", "/html/a.htm#x",
    /// "file.chm::/html/a.htm").
    pub fn path(&self, p: &str) -> Option<u16> {
        let k = norm(p);
        self.paths.binary_search_by(|e| e.0.as_str().cmp(&k)).ok().map(|i| self.paths[i].1)
    }
}

/// The text of a heading or an index entry (code page 1252 in), as IPF
/// source.
fn heading_text(s: &[u8], max: usize) -> Vec<u8> {
    let mut v = Vec::new();
    for &c in s.iter() {
        let c = if c < 0x20 { b' ' } else { c };
        cp::push(&mut v, c);
    }
    let t = v.trim_ascii();
    let t = &t[..t.len().min(max)];
    let mut out = Vec::new();
    for &c in t {
        match c {
            b':' => out.extend_from_slice(b"&colon."),
            b'&' => out.extend_from_slice(b"&amp."),
            _ => out.push(c),
        }
    }
    out
}

fn system(chm: &Chm<'_>) -> Vec<(u16, Vec<u8>)> {
    let mut v = Vec::new();
    let Some(s) = chm.read("/#SYSTEM") else { return v };
    let mut p = 4;
    while p + 4 <= s.len() {
        let code = u16::from_le_bytes([s[p], s[p + 1]]);
        let len = u16::from_le_bytes([s[p + 2], s[p + 3]]) as usize;
        let Some(d) = s.get(p + 4..p + 4 + len) else { break };
        let d = d.split(|&c| c == 0).next().unwrap_or(d);
        v.push((code, d.to_vec()));
        p += 4 + len;
    }
    v
}

/// Each topic's title, by its path as [`norm`] makes it, sorted.
fn titles(chm: &Chm<'_>) -> Vec<(String, Vec<u8>)> {
    let mut v = Vec::new();
    let (Some(t), Some(s), Some(u), Some(us)) = (chm.read("/#TOPICS"), chm.read("/#STRINGS"), chm.read("/#URLTBL"), chm.read("/#URLSTR")) else { return v };
    let cstr = |b: &[u8], o: usize| -> Option<Vec<u8>> {
        let r = b.get(o..)?;
        Some(r.split(|&c| c == 0).next().unwrap_or(r).to_vec())
    };
    let rd = |b: &[u8], o: usize| -> Option<u32> { Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?)) };
    for e in t.chunks_exact(16) {
        let title = i32::from_le_bytes(e[4..8].try_into().unwrap());
        let url = u32::from_le_bytes(e[8..12].try_into().unwrap()) as usize;
        if title < 0 {
            continue;
        }
        let (Some(title), Some(off)) = (cstr(&s, title as usize), rd(&u, url + 8)) else { continue };
        let Some(path) = cstr(&us, off as usize + 8) else { continue };
        if !title.is_empty() && !path.is_empty() {
            v.push((norm(&String::from_utf8_lossy(&path)), title));
        }
    }
    v.sort_by(|a, b| a.0.cmp(&b.0));
    v.dedup_by(|a, b| a.0 == b.0);
    v
}

fn is_html(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    l.ends_with(".htm") || l.ends_with(".html")
}

fn is_picture(name: &str) -> bool {
    let l = name.to_ascii_lowercase();
    l.ends_with(".bmp") || l.ends_with(".gif") || l.ends_with(".jpg") || l.ends_with(".jpeg")
}

pub struct Lazy<'a> {
    chm: Chm<'a>,
    panels: Vec<Panel>,
    paths: Vec<(String, u16)>,
    title: Vec<u8>,
}

struct Lookup<'l, 'a> {
    chm: &'l Chm<'a>,
    paths: &'l [(String, u16)],
}

impl Files for Lookup<'_, '_> {
    fn topic(&self, path: &str) -> Option<u16> {
        let k = norm(path);
        self.paths.binary_search_by(|e| e.0.as_str().cmp(&k)).ok().map(|i| self.paths[i].1)
    }

    fn picture(&self, path: &str) -> bool {
        is_picture(path) && self.chm.entry(path).is_some()
    }
}

/// A picture of the file as a .BMP file.
fn picture(chm: &Chm<'_>, name: &[u8]) -> Option<Vec<u8>> {
    let name = core::str::from_utf8(name).ok()?;
    let d = chm.read(name)?;
    if d.starts_with(b"BM") {
        return Some(fix_palette(d));
    }
    let img = mmimage::decode(&d).ok()?;
    let img = if img.bits == 24 || img.bits == 8 || img.bits == 4 || img.bits == 1 { img } else { img.to_24() };
    Some(mmimage::bmp::encode(&img, mmimage::bmp::Kind::Win3))
}

/// A Windows bitmap whose palette is shorter than its bits per pixel
/// say (Office's toolbar pictures: the pixels start after 10 colours, as
/// Windows allows): the palette filled up to its full size, as the IPF
/// compiler copies it.
fn fix_palette(d: Vec<u8>) -> Vec<u8> {
    let u32_at = |d: &[u8], o: usize| d.get(o..o + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()));
    let off = u32_at(&d, 10) as usize;
    let hsize = u32_at(&d, 14) as usize;
    let bpp = d.get(28..30).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
    if hsize != 40 || !(1..=8).contains(&bpp) || off < 54 || off > d.len() {
        return d;
    }
    let full = 54 + (4usize << bpp);
    if off >= full {
        return d;
    }
    let mut out = d[..off].to_vec();
    out.resize(full, 0);
    out.extend_from_slice(&d[off..]);
    let size = out.len() as u32;
    out[2..6].copy_from_slice(&size.to_le_bytes());
    out[10..14].copy_from_slice(&(full as u32).to_le_bytes());
    out[46..50].copy_from_slice(&0u32.to_le_bytes());
    out
}

/// Open a CHM: its outline (every panel's heading and the index's
/// keywords, no text), its lookups, and the [`Lazy`] that converts a
/// panel's text.
pub fn open<'a>(src: Src<'a>) -> Result<(Opened, Lazy<'a>), Error> {
    let chm = Chm::open(src).map_err(Error::File)?;
    let sys = system(&chm);
    let get = |c: u16| sys.iter().find(|s| s.0 == c).map(|s| s.1.clone());
    let title = get(3).filter(|t| !t.is_empty()).unwrap_or_else(|| b"Help".to_vec());
    let find_ext = |ext: &str| chm.entries.iter().find(|e| e.name.to_ascii_lowercase().ends_with(ext)).map(|e| e.name.clone());
    let hhc = get(0).map(|n| String::from_utf8_lossy(&n).into_owned()).filter(|n| chm.entry(&norm(n)).is_some()).map(|n| norm(&n)).or_else(|| find_ext(".hhc"));
    let hhk = get(1).map(|n| String::from_utf8_lossy(&n).into_owned()).filter(|n| chm.entry(&norm(n)).is_some()).map(|n| norm(&n)).or_else(|| find_ext(".hhk"));

    let mut panels: Vec<Panel> = Vec::new();
    // The table of contents.
    if let Some(items) = hhc.and_then(|h| chm.read(&h)).map(|d| sitemap::parse(&d)) {
        // The open books: (depth, panel).
        let mut stack: Vec<(usize, u16)> = Vec::new();
        let mut prev = 0u8;
        for it in items {
            let name = it.names.first().cloned().unwrap_or_default();
            let file = it.locals.first().map(|l| norm(l)).filter(|l| chm.entry(l).is_some());
            let level = ((it.depth + 1).min(6) as u8).min(prev + 1).max(1);
            prev = level;
            while stack.last().is_some_and(|s| s.0 >= level as usize) {
                stack.pop();
            }
            let res = panels.len() as u16 + 1;
            if let Some(&(_, parent)) = stack.last() {
                panels[parent as usize - 1].children.push(res);
            }
            stack.push((level as usize, res));
            panels.push(Panel { file, title: name, level, children: Vec::new() });
            if panels.len() > 30000 {
                break;
            }
        }
    }
    let mut paths: Vec<(String, u16)> = Vec::new();
    for (i, p) in panels.iter().enumerate() {
        if let Some(f) = &p.file {
            paths.push((f.clone(), i as u16 + 1));
        }
    }
    paths.sort_by(|a, b| a.0.cmp(&b.0));
    paths.dedup_by(|a, b| a.0 == b.0);
    // The other topics, hidden.
    let titles = titles(&chm);
    for e in &chm.entries {
        if !is_html(&e.name) || e.length == 0 || panels.len() >= 60000 {
            continue;
        }
        let k = norm(&e.name);
        if paths.binary_search_by(|x| x.0.as_str().cmp(&k)).is_ok() {
            continue;
        }
        let title = match titles.binary_search_by(|t| t.0.as_str().cmp(&k)) {
            Ok(i) => titles[i].1.clone(),
            Err(_) => {
                let base = e.name.rsplit('/').next().unwrap_or(&e.name);
                base.rsplit_once('.').map_or(base, |b| b.0).as_bytes().to_vec()
            }
        };
        panels.push(Panel { file: Some(k.clone()), title, level: 0, children: Vec::new() });
        let res = panels.len() as u16;
        let i = paths.partition_point(|x| x.0 < k);
        paths.insert(i, (k, res));
    }
    if panels.is_empty() {
        return Err(Error::NoPanel);
    }
    let res_of = |p: &str| -> Option<u16> {
        let k = norm(p);
        paths.binary_search_by(|e| e.0.as_str().cmp(&k)).ok().map(|i| paths[i].1)
    };
    // Context numbers.
    let mut map: Vec<(u32, u16)> = Vec::new();
    if let (Some(ivb), Some(strs)) = (chm.read("/#IVB"), chm.read("/#STRINGS")) {
        let mut p = 4;
        while p + 8 <= ivb.len() {
            let id = u32::from_le_bytes(ivb[p..p + 4].try_into().unwrap());
            let off = u32::from_le_bytes(ivb[p + 4..p + 8].try_into().unwrap()) as usize;
            p += 8;
            let Some(s) = strs.get(off..) else { continue };
            let s = s.split(|&c| c == 0).next().unwrap_or(s);
            if let Some(r) = res_of(&String::from_utf8_lossy(s)) {
                map.push((id, r));
            }
        }
    }
    map.sort();
    map.dedup_by_key(|m| m.0);
    // The index.
    let mut keywords: Vec<(Vec<u8>, Vec<u16>)> = Vec::new();
    let mut kw_of: Vec<Vec<usize>> = (0..panels.len()).map(|_| Vec::new()).collect();
    if let Some(items) = hhk.and_then(|h| chm.read(&h)).map(|d| sitemap::parse(&d)) {
        for it in items {
            let Some(k) = it.names.first() else { continue };
            let rs: Vec<u16> = it.locals.iter().filter_map(|l| res_of(l)).collect();
            if rs.is_empty() || k.is_empty() {
                continue;
            }
            for &r in &rs {
                kw_of[r as usize - 1].push(keywords.len());
            }
            keywords.push((k.clone(), rs));
        }
    }
    let contents_res = get(2).and_then(|d| res_of(&String::from_utf8_lossy(&d))).unwrap_or(1);

    // The outline.
    let mut src = b":userdoc.\n:title.".to_vec();
    src.extend_from_slice(&heading_text(&title, 47));
    src.push(b'\n');
    for (i, p) in panels.iter().enumerate() {
        let hide = if p.level == 0 { " hide" } else { "" };
        src.extend_from_slice(format!(":h{} res={}{hide}.", p.level.max(1), i + 1).as_bytes());
        src.extend_from_slice(&heading_text(&p.title, 120));
        src.push(b'\n');
        for &k in &kw_of[i] {
            src.extend_from_slice(b":i1.");
            src.extend_from_slice(&heading_text(&keywords[k].0, 120));
            src.push(b'\n');
        }
        src.extend_from_slice(b":p.\n");
    }
    src.extend_from_slice(b":euserdoc.\n");
    let none = |_: &[u8]| -> Option<Vec<u8>> { None };
    let ipf = ipf::compile::compile_with(&src, true, &none).map_err(|e| Error::Compile { line: e.line, msg: e.msg })?;
    keywords.sort_by(|a, b| a.0.to_ascii_uppercase().cmp(&b.0.to_ascii_uppercase()));
    let title_437 = {
        let mut v = Vec::new();
        for &c in &title {
            cp::push(&mut v, c);
        }
        v
    };
    let help = Converted {
        ipf,
        title: title.clone(),
        contents_res,
        contexts: Vec::new(),
        map,
        keywords,
        akeywords: Vec::new(),
        warnings: Vec::new(),
        source: Vec::new(),
    };
    let opened = Opened { help, paths: paths.clone() };
    Ok((opened, Lazy { chm, panels, paths, title: title_437 }))
}

impl Lazy<'_> {
    /// The IPF source of panel `res`'s text (for a look, and tests).
    pub fn source(&self, res: u16) -> Result<Vec<u8>, Error> {
        let i = (res as usize).checked_sub(1).filter(|&i| i < self.panels.len()).ok_or(Error::NoPanel)?;
        let p = &self.panels[i];
        let mut src = b":userdoc.\n:title.".to_vec();
        src.extend_from_slice(&heading_text(&self.title, 47));
        src.push(b'\n');
        let mut body = Vec::new();
        let mut title = p.title.clone();
        match &p.file {
            Some(f) => {
                let html = self.chm.read(f).ok_or(Error::NoPanel)?;
                let dir = f.rsplit_once('/').map_or("/".to_string(), |d| format!("{}/", d.0));
                let files = Lookup { chm: &self.chm, paths: &self.paths };
                let t = html::convert(&html, &dir, &files);
                if p.level == 0 && !t.title.is_empty() {
                    // A hidden topic's heading: its own title (the
                    // window's caption), not its file name.
                    title = t.title.iter().map(|&c| c).collect();
                    body = t.out;
                    src.extend_from_slice(format!(":h1 res={res}.").as_bytes());
                    src.extend_from_slice(&escape_437(&title));
                    src.extend_from_slice(b"\n:p.");
                    src.extend_from_slice(&body);
                    src.extend_from_slice(b"\n:euserdoc.\n");
                    return Ok(src);
                }
                body = t.out;
            }
            None => {
                // A book's page: its title as a heading (as a topic's
                // H1), then its topics.
                body.extend_from_slice(b":font facename=Helv size=18x18.:hp2.");
                body.extend_from_slice(&escape_437(&title));
                body.extend_from_slice(b":ehp2.:font facename=default size=0x0.\n:p.\n");
                body.extend_from_slice(b":ul compact.\n");
                for &c in &p.children {
                    let ct = &self.panels[c as usize - 1].title;
                    body.extend_from_slice(format!(":li.:link reftype=hd res={c}.").as_bytes());
                    body.extend_from_slice(&heading_text(ct, 200));
                    body.extend_from_slice(b":elink.\n");
                }
                body.extend_from_slice(b":eul.\n");
            }
        }
        src.extend_from_slice(format!(":h1 res={res}.").as_bytes());
        src.extend_from_slice(&heading_text(&title, 120));
        src.extend_from_slice(b"\n:p.");
        src.extend_from_slice(&body);
        src.extend_from_slice(b"\n:euserdoc.\n");
        Ok(src)
    }

    /// Panel `res`'s IPF help library: that panel alone, its links
    /// numbered as the outline's panels.
    pub fn topic(&self, res: u16) -> Result<Vec<u8>, Error> {
        let src = self.source(res)?;
        let chm = &self.chm;
        let load = |name: &[u8]| -> Option<Vec<u8>> { picture(chm, name) };
        let toc = |r: u16| -> Option<u16> { r.checked_sub(1) };
        let mut comp = ipf::compile::Compiler::new(true, &load);
        comp.number_links(&toc);
        comp.feed(&src).and_then(|_| comp.finish()).map_err(|e| Error::Compile { line: e.line, msg: e.msg })
    }
}

/// Code page 437 text as IPF source (`:` and `&` escaped).
fn escape_437(t: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    for &c in t.trim_ascii() {
        match c {
            b':' => out.extend_from_slice(b"&colon."),
            b'&' => out.extend_from_slice(b"&amp."),
            c if c < 0x20 => out.push(b' '),
            _ => out.push(c),
        }
    }
    out
}
