//! Bookmarks: a list kept in one file, in the format that other browsers
//! export and import (Netscape's bookmark file, HTML). Each has a folder's
//! name or none; folders within folders become one name, "outer / inner".
//! No PM and no Servo here.

use std::path::{Path, PathBuf};

/// Its name fits drives without long names.
pub const FILE: &str = "BOOKMARK.HTM";

#[derive(Clone, Debug, PartialEq)]
pub struct Bookmark {
    /// For as long as the browser runs.
    pub id: u32,
    pub title: String,
    pub url: String,
    pub folder: String,
}

#[derive(Default)]
pub struct Bookmarks {
    /// None: no drive here keeps them.
    file: Option<PathBuf>,
    pub list: Vec<Bookmark>,
    last: u32,
}

/// What can be a bookmark: pages, not scripts ("javascript:") nor what other
/// browsers have for themselves ("place:").
pub fn allowed(url: &str) -> bool {
    ["http://", "https://", "file://", "about:"].iter().any(|s| url.get(..s.len()).is_some_and(|u| u.eq_ignore_ascii_case(s)))
}

impl Bookmarks {
    /// Those of the file. An error: it is there and cannot be read (then
    /// nothing is written over it).
    pub fn load(file: Option<PathBuf>) -> (Bookmarks, Option<String>) {
        let mut b = Bookmarks::default();
        let mut wrong = None;
        if let Some(f) = file {
            match std::fs::read(&f) {
                Ok(t) => {
                    b.merge(parse(&String::from_utf8_lossy(&t)));
                    b.file = Some(f);
                }
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => b.file = Some(f),
                Err(e) => wrong = Some(format!("{}: {e}", f.display())),
            }
        }
        (b, wrong)
    }

    pub fn kept(&self) -> bool {
        self.file.is_some()
    }

    pub fn save(&self) -> std::io::Result<()> {
        let Some(f) = &self.file else { return Ok(()) };
        // (Not over the old file at once: the drive may be full.)
        let new = f.with_extension("NEW");
        self.export(&new)?;
        std::fs::rename(&new, f)
    }

    pub fn export(&self, file: &Path) -> std::io::Result<()> {
        std::fs::write(file, render(&self.list))
    }

    pub fn find(&self, url: &str) -> Option<&Bookmark> {
        self.list.iter().find(|b| b.url == url)
    }

    pub fn get(&self, id: u32) -> Option<&Bookmark> {
        self.list.iter().find(|b| b.id == id)
    }

    /// Add one, or change the one with this id.
    pub fn put(&mut self, id: Option<u32>, title: &str, url: &str, folder: &str) {
        let one = |s: &str| s.split_whitespace().collect::<Vec<_>>().join(" ");
        let (title, folder) = (one(title), one(folder));
        let title = if title.is_empty() { url.to_string() } else { title };
        if let Some(b) = self.list.iter_mut().find(|b| Some(b.id) == id) {
            (b.title, b.url, b.folder) = (title, url.into(), folder);
        } else {
            self.last += 1;
            self.list.push(Bookmark { id: self.last, title, url: url.into(), folder });
        }
    }

    pub fn remove(&mut self, id: u32) {
        self.list.retain(|b| b.id != id);
    }

    /// Add those that are not there yet: how many.
    pub fn merge(&mut self, new: Vec<Bookmark>) -> usize {
        let before = self.list.len();
        for b in new {
            if !self.list.iter().any(|o| o.url == b.url && o.folder == b.folder) {
                self.put(None, &b.title, &b.url, &b.folder);
            }
        }
        self.list.len() - before
    }

    /// The folders' names, in the order they came: "" first.
    pub fn folders(&self) -> Vec<String> {
        let mut names = vec![String::new()];
        for b in &self.list {
            if !names.contains(&b.folder) {
                names.push(b.folder.clone());
            }
        }
        names
    }

    pub fn within<'a>(&'a self, folder: &'a str) -> impl Iterator<Item = &'a Bookmark> {
        self.list.iter().filter(move |b| b.folder == folder)
    }
}

fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

fn unescape(s: &str) -> String {
    let mut out = String::new();
    let mut rest = s;
    while let Some(i) = rest.find('&') {
        out += &rest[..i];
        rest = &rest[i..];
        let known = rest.find(';').filter(|&n| n <= 10).and_then(|n| {
            let c = match &rest[1..n] {
                "amp" => '&',
                "lt" => '<',
                "gt" => '>',
                "quot" => '"',
                "apos" => '\'',
                "nbsp" => ' ',
                name => {
                    let number = name.strip_prefix('#')?;
                    let code = match number.strip_prefix(['x', 'X']) {
                        Some(hex) => u32::from_str_radix(hex, 16),
                        None => number.parse(),
                    };
                    char::from_u32(code.ok()?)?
                }
            };
            Some((c, n + 1))
        });
        let (c, n) = known.unwrap_or(('&', 1));
        out.push(c);
        rest = &rest[n..];
    }
    out + rest
}

fn render(list: &[Bookmark]) -> String {
    let mut t = String::from("<!DOCTYPE NETSCAPE-Bookmark-file-1>\n<META HTTP-EQUIV=\"Content-Type\" CONTENT=\"text/html; charset=UTF-8\">\n<TITLE>Bookmarks</TITLE>\n<H1>Bookmarks</H1>\n<DL><p>\n");
    let mut done: Vec<&str> = Vec::new();
    for b in list {
        if done.contains(&b.folder.as_str()) {
            continue;
        }
        done.push(&b.folder);
        let inside = !b.folder.is_empty();
        let space = if inside { "        " } else { "    " };
        if inside {
            t += &format!("    <DT><H3>{}</H3>\n    <DL><p>\n", escape(&b.folder));
        }
        for b in list.iter().filter(|o| o.folder == b.folder) {
            t += &format!("{space}<DT><A HREF=\"{}\">{}</A>\n", escape(&b.url), escape(&b.title));
        }
        if inside {
            t += "    </DL><p>\n";
        }
    }
    t + "</DL><p>\n"
}

/// The value of an attribute in a tag's text.
fn attribute<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let lower = tag.to_ascii_lowercase();
    let mut from = 0;
    loop {
        let at = from + lower[from..].find(name)?;
        from = at + name.len();
        let rest = tag[from..].trim_start();
        if !lower[..at].ends_with(|c: char| c.is_ascii_whitespace()) || !rest.starts_with('=') {
            continue;
        }
        let v = rest[1..].trim_start();
        return match v.chars().next()? {
            q @ ('"' | '\'') => v[1..].split(q).next(),
            _ => v.split(|c: char| c.is_ascii_whitespace()).next(),
        };
    }
}

/// Read a bookmark file of any browser's.
pub fn parse(t: &str) -> Vec<Bookmark> {
    let mut list = Vec::new();
    // The lists that are open, with their folders' names, and the name that
    // the next one gets.
    let mut open: Vec<String> = Vec::new();
    let mut next = String::new();
    let mut rest = t;
    // The text up to the end tag `end` (without tags in it).
    let text = |rest: &str, end: &str| -> String {
        let n = rest.to_ascii_lowercase().find(end).unwrap_or(0);
        let (mut out, mut tag) = (String::new(), false);
        for c in rest[..n].chars() {
            match c {
                '<' => tag = true,
                '>' if tag => tag = false,
                c if !tag => out.push(c),
                _ => {}
            }
        }
        unescape(out.trim())
    };
    while let Some(i) = rest.find('<') {
        rest = &rest[i + 1..];
        if let Some(r) = rest.strip_prefix("!--") {
            rest = r.find("-->").map_or("", |n| &r[n + 3..]);
            continue;
        }
        // (A > in quotes does not end the tag.)
        let mut quote = None;
        let Some(end) = rest.char_indices().find_map(|(i, c)| {
            match (quote, c) {
                (None, '>') => return Some(i),
                (None, '"' | '\'') => quote = Some(c),
                (Some(q), c) if q == c => quote = None,
                _ => {}
            }
            None
        }) else {
            break;
        };
        let tag = &rest[..end];
        rest = &rest[end + 1..];
        let name = tag.split(|c: char| c.is_ascii_whitespace()).next().unwrap_or("").to_ascii_lowercase();
        match name.as_str() {
            "h3" => next = text(rest, "</h3"),
            "dl" => open.push(std::mem::take(&mut next)),
            "/dl" => drop(open.pop()),
            "a" => {
                if let Some(url) = attribute(tag, "href").map(|u| unescape(u.trim())).filter(|u| allowed(u)) {
                    let folder: Vec<&str> = open.iter().map(String::as_str).filter(|f| !f.is_empty()).collect();
                    list.push(Bookmark { id: 0, title: text(rest, "</a"), url, folder: folder.join(" / ") });
                }
            }
            _ => {}
        }
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn written_and_read() {
        let mut b = Bookmarks::default();
        b.put(None, "A & B <c> \"d\"", "https://a.example/?x=1&y=2", "");
        b.put(None, "  caf\u{e9}\n one ", "http://b.example/", "News & more");
        b.put(None, "", "file:///C:/X.HTM", "");
        b.put(None, "second", "http://c.example/", "News & more");
        let mut c = Bookmarks::default();
        assert_eq!(c.merge(parse(&render(&b.list))), 4);
        let plain = |b: &Bookmarks| b.folders().iter().flat_map(|f| b.within(f).map(|b| (b.title.clone(), b.url.clone(), b.folder.clone())).collect::<Vec<_>>()).collect::<Vec<_>>();
        assert_eq!(plain(&b), plain(&c));
        assert_eq!(plain(&c)[1].0, "file:///C:/X.HTM");
        assert_eq!(plain(&c)[2].0, "caf\u{e9} one");
        assert_eq!(c.merge(parse(&render(&b.list))), 0);
    }

    #[test]
    fn others() {
        // As Chrome and Firefox write them.
        let t = "<!DOCTYPE NETSCAPE-Bookmark-file-1>\n<!-- <A HREF=\"http://no/\">no</A> -->\n<H1>Bookmarks</H1>\n<DL><p>\n<DT><H3 ADD_DATE=\"1\" PERSONAL_TOOLBAR_FOLDER=\"true\">Bookmarks bar</H3>\n<DL><p>\n<DT><A HREF=\"https://x.example/a>b\" ADD_DATE=\"1\" ICON=\"data:image/png;base64,AA==\">It&#39;s &#x263A; &amp;c</A>\n<DD>words\n<DT><H3>Inner</H3>\n<DL><p>\n<dt><a add_date=1 href=http://y.example/>Y</a>\n</DL><p>\n<DT><A HREF=\"javascript:alert(1)\">bad</A>\n<DT><A HREF=\"place:sort=8\">bad</A></DL><p>\n<DT><A HREF=\"HTTP://z.example/\"><b>Z</b></A>\n</DL>";
        let got: Vec<_> = parse(t).into_iter().map(|b| (b.title, b.url, b.folder)).collect();
        let want = [("It's \u{263a} &c", "https://x.example/a>b", "Bookmarks bar"), ("Y", "http://y.example/", "Bookmarks bar / Inner"), ("Z", "HTTP://z.example/", "")];
        assert_eq!(got, want.map(|(a, b, c)| (a.to_string(), b.to_string(), c.to_string())));
        assert!(parse("<a href=\"http://x/").is_empty() && parse("<").is_empty() && parse("<a>").is_empty());
    }

    #[test]
    fn changes() {
        let mut b = Bookmarks::default();
        b.put(None, "a", "http://a/", "");
        b.put(None, "b", "http://b/", "F");
        let id = b.find("http://b/").unwrap().id;
        b.put(Some(id), "c", "http://c/", "G");
        assert_eq!(b.folders(), ["", "G"]);
        b.remove(id);
        assert!(b.find("http://c/").is_none() && b.list.len() == 1 && b.get(id).is_none());
    }
}
