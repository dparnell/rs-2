//! The pages that were visited: a text file, a line for each visit (local
//! time, title and address, with tabs between them), to which visits are
//! added as they happen. A line with the time and address of an earlier one
//! has a new title for it. No PM and no Servo here.

use std::io::Write;
use std::path::PathBuf;

/// Its name fits drives without long names.
pub const FILE: &str = "HISTORY.TXT";
/// Older visits go when the browser starts, and those beyond a number.
const DAYS: i64 = 90;
const MOST: usize = 5000;

#[derive(Clone, Debug, PartialEq)]
pub struct Visit {
    /// For as long as the browser runs.
    pub id: u32,
    /// "2026-12-24 13:05:59"
    pub time: String,
    pub title: String,
    pub url: String,
}

#[derive(Default)]
pub struct History {
    /// None: no drive here keeps it.
    file: Option<PathBuf>,
    /// The oldest first.
    pub list: Vec<Visit>,
    last: u32,
}

/// The number of a day ("2026-12-24...").
pub fn day(time: &str) -> Option<i64> {
    let mut n = time.get(..10)?.split('-').map(|p| p.parse::<i64>().ok());
    let (y, m, d) = (n.next()??, n.next()??, n.next()??);
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    // (Years from March on, so that the leap day is the last.)
    let (y, m) = if m > 2 { (y, m - 3) } else { (y - 1, m + 9) };
    Some(365 * y + y.div_euclid(4) - y.div_euclid(100) + y.div_euclid(400) + (153 * m + 2) / 5 + d)
}

/// What is kept: pages, without a name and password in their address.
pub fn address(url: &url::Url) -> Option<String> {
    if !matches!(url.scheme(), "http" | "https" | "file") {
        return None;
    }
    let mut u = url.clone();
    let _ = u.set_password(None);
    let _ = u.set_username("");
    Some(u.into())
}

fn without_fragment(url: &str) -> &str {
    url.split('#').next().unwrap_or(url)
}

fn line(v: &Visit) -> String {
    format!("{}\t{}\t{}\n", v.time, v.title, v.url)
}

fn parse(t: &str) -> Vec<Visit> {
    let mut list: Vec<Visit> = Vec::new();
    for l in t.lines() {
        let mut p = l.splitn(3, '\t');
        let (Some(time), Some(title), Some(url)) = (p.next(), p.next(), p.next()) else { continue };
        if time.len() != 19 || !time.is_ascii() || day(time).is_none() || url.is_empty() {
            continue;
        }
        // (A new title comes soon after its visit.)
        match list.iter_mut().rev().take(50).find(|v| v.time == time && v.url == url) {
            Some(v) => v.title = title.into(),
            None => list.push(Visit { id: 0, time: time.into(), title: title.into(), url: url.into() }),
        }
    }
    list
}

impl History {
    /// That of the file. An error: it is there and cannot be read (then
    /// nothing is written over it).
    pub fn load(file: Option<PathBuf>, now: &str) -> (History, Option<String>) {
        let mut h = History::default();
        let Some(f) = file else { return (h, None) };
        match std::fs::read(&f) {
            Ok(t) => {
                let t = String::from_utf8_lossy(&t);
                h.list = parse(&t);
                h.trim(now);
                h.file = Some(f);
                // (Without what is too old, and each visit once.)
                if t.lines().count() != h.list.len() {
                    let _ = h.save();
                }
                (h, None)
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                h.file = Some(f);
                (h, None)
            }
            Err(e) => (h, Some(format!("{}: {e}", f.display()))),
        }
    }

    fn trim(&mut self, now: &str) {
        if let Some(today) = day(now) {
            self.list.retain(|v| day(&v.time).is_some_and(|d| today - d < DAYS));
        }
        let over = self.list.len().saturating_sub(MOST);
        self.list.drain(..over);
        for v in &mut self.list {
            self.last += 1;
            v.id = self.last;
        }
    }

    pub fn kept(&self) -> bool {
        self.file.is_some()
    }

    fn save(&self) -> std::io::Result<()> {
        let Some(f) = &self.file else { return Ok(()) };
        // (Not over the old file at once: the drive may be full.)
        let new = f.with_extension("NEW");
        std::fs::write(&new, self.list.iter().map(line).collect::<String>())?;
        std::fs::rename(&new, f)
    }

    fn append(&self, v: &Visit) {
        // (A full drive is no reason to disturb: the list goes on in memory.)
        if let Some(f) = &self.file {
            let r = std::fs::OpenOptions::new().append(true).create(true).open(f).and_then(|mut f| f.write_all(line(v).as_bytes()));
            if let Err(e) = r {
                log::info!("history: {e}");
            }
        }
    }

    /// A page is shown. Not again for a reload or another place in it.
    pub fn visit(&mut self, now: &str, url: &str) {
        if self.list.last().is_some_and(|v| without_fragment(&v.url) == without_fragment(url)) {
            return;
        }
        self.last += 1;
        let v = Visit { id: self.last, time: now.into(), title: String::new(), url: url.into() };
        self.append(&v);
        self.list.push(v);
        if self.list.len() > MOST {
            self.list.remove(0);
        }
    }

    /// The title of a page that was visited just now.
    pub fn title(&mut self, url: &str, title: &str) {
        let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
        let Some(at) = self.list.iter().rposition(|v| v.url == url) else { return };
        if title.is_empty() || self.list[at].title == title {
            return;
        }
        self.list[at].title = title;
        // (Only lines near the file's end are looked at for one.)
        if self.list.len() - at <= 40 {
            self.append(&self.list[at]);
        }
    }

    pub fn get(&self, id: u32) -> Option<&Visit> {
        self.list.iter().find(|v| v.id == id)
    }

    /// Forget a page's visits on the day of this one: the row of the page of
    /// all.
    pub fn remove(&mut self, id: u32) -> std::io::Result<()> {
        let Some(v) = self.get(id).cloned() else { return Ok(()) };
        self.list.retain(|o| o.url != v.url || o.time[..10] != v.time[..10]);
        self.save()
    }

    pub fn clear(&mut self) -> std::io::Result<()> {
        self.list.clear();
        match &self.file {
            Some(f) => std::fs::remove_file(f).or_else(|e| if e.kind() == std::io::ErrorKind::NotFound { Ok(()) } else { Err(e) }),
            None => Ok(()),
        }
    }

    /// The newest first, each page once a day; those with all these words in
    /// their title or address.
    pub fn find(&self, words: &str) -> impl Iterator<Item = &Visit> {
        let words: Vec<String> = words.split_whitespace().map(str::to_lowercase).collect();
        let mut seen = std::collections::HashSet::new();
        self.list.iter().rev().filter(move |v| {
            let text = format!("{} {}", v.title, v.url).to_lowercase();
            words.iter().all(|w| text.contains(w.as_str())) && seen.insert((v.time[..10].to_string(), v.url.clone()))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days() {
        let d = |s| day(s).unwrap();
        assert_eq!(d("2026-12-24 01:02:03") - d("2026-12-23 23:59:59"), 1);
        assert_eq!(d("2027-01-01") - d("2026-12-31"), 1);
        assert_eq!(d("2028-03-01") - d("2028-02-28"), 2);
        assert_eq!(d("2027-03-01") - d("2027-02-28"), 1);
        assert_eq!(d("2027-12-24") - d("2026-12-24"), 365);
        assert!(day("2026-13-01").is_none() && day("x").is_none() && day("\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}\u{e9}").is_none());
    }

    #[test]
    fn kept() {
        let f = std::env::temp_dir().join(format!("web64-history-{}.TXT", std::process::id()));
        let _ = std::fs::remove_file(&f);
        let (mut h, e) = History::load(Some(f.clone()), "2026-12-24 10:00:00");
        assert!(e.is_none() && h.kept());
        h.visit("2026-09-01 10:00:00", "http://old/");
        h.visit("2026-12-23 10:00:00", "http://a/");
        h.title("http://a/", "Page\tA\n one");
        h.visit("2026-12-23 10:00:05", "http://a/#part");
        h.visit("2026-12-24 10:00:00", "http://b/");
        h.visit("2026-12-24 10:01:00", "http://a/");
        h.visit("2026-12-24 10:02:00", "http://b/");
        h.title("http://b/", "Caf\u{e9}");
        assert_eq!(h.list.len(), 5);
        let (mut h, _) = History::load(Some(f.clone()), "2026-12-24 11:00:00");
        assert_eq!(h.list.len(), 4);
        assert_eq!(std::fs::read_to_string(&f).unwrap().lines().count(), 4);
        assert_eq!(h.list[0].title, "Page A one");
        let urls = |h: &History, w: &str| h.find(w).map(|v| v.url.clone()).collect::<Vec<_>>();
        assert_eq!(urls(&h, ""), ["http://b/", "http://a/", "http://a/"]);
        assert_eq!(urls(&h, "CAF\u{c9} b/"), ["http://b/"]);
        assert!(urls(&h, "caf\u{e9} nothing").is_empty());
        // Both visits of the day go, and stay away.
        let id = h.find("").next().unwrap().id;
        h.remove(id).unwrap();
        let (mut h, _) = History::load(Some(f.clone()), "2026-12-24 11:00:00");
        assert_eq!(urls(&h, ""), ["http://a/", "http://a/"]);
        h.clear().unwrap();
        h.clear().unwrap();
        assert!(!f.exists() && h.list.is_empty());
    }

    #[test]
    fn addresses() {
        let a = |u: &str| address(&url::Url::parse(u).unwrap());
        assert_eq!(a("https://me:secret@x.example/p?q#f").unwrap(), "https://x.example/p?q#f");
        assert_eq!(a("file:///C:/X.HTM").unwrap(), "file:///C:/X.HTM");
        assert!(a("data:text/html,x").is_none() && a("about:blank").is_none());
    }
}
