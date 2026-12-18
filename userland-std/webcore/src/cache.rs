//! The HTTP cache: responses to GET kept in memory and, once a program
//! names a directory ([`set_dir`]), on disk, under the rules of RFC 9111
//! that matter to a browser of one user:
//!
//! - what is stored: 200 responses to GET that `Cache-Control: no-store`
//!   and `Vary: *` do not forbid, of up to 8 MB, that have a freshness
//!   lifetime or a validator (`ETag`, `Last-Modified`);
//! - how long it is fresh: `max-age` (`s-maxage` is for shared caches),
//!   else `Expires` minus `Date`, else a tenth of the time since
//!   `Last-Modified` (at most a day); `no-cache` makes it stale at once;
//!   its age counts from when it was stored, plus the `Age` header;
//! - a stale response with a validator is asked for again with
//!   `If-None-Match`/`If-Modified-Since`; a 304 answer refreshes it.
//!
//! Bodies are kept decoded (after gzip). On disk each response is a file
//! named by a 32-bit hash of its URL (8.3 names for FAT), holding the URL,
//! so a collision is a miss. The memory cache keeps 32 MB and the disk
//! 64 MB; the least recently used go first.

use std::collections::HashMap;
use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use url::Url;

use crate::http::Response;

const MEM_LIMIT: usize = 32 << 20;
const DISK_LIMIT: u64 = 64 << 20;
const MAX_BODY: usize = 8 << 20;

#[derive(Debug)]
pub struct Entry {
    pub url: String,
    pub status: u16,
    pub reason: String,
    /// Lower-case names; no Content-Encoding, Transfer-Encoding or
    /// Content-Length (the body is decoded).
    pub headers: Vec<(String, String)>,
    pub body: Arc<Vec<u8>>,
    /// When it was stored or last revalidated (Unix seconds).
    pub stored: u64,
}

impl Entry {
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers.iter().find(|(n, _)| n == name).map(|(_, v)| v.as_str())
    }

    /// A Cache-Control directive: None if absent, Some(value or "").
    fn directive(&self, name: &str) -> Option<String> {
        directive(&self.headers, name)
    }

    /// Seconds the response stays fresh after it was stored.
    pub fn lifetime(&self) -> u64 {
        if let Some(v) = self.directive("max-age") {
            return v.trim_matches('"').parse().unwrap_or(0);
        }
        let date = self.header("date").and_then(parse_date).unwrap_or(self.stored);
        if let Some(e) = self.header("expires") {
            return parse_date(e).map_or(0, |e| e.saturating_sub(date));
        }
        if let Some(lm) = self.header("last-modified").and_then(parse_date) {
            return (date.saturating_sub(lm) / 10).min(86400);
        }
        0
    }

    pub fn age(&self, now: u64) -> u64 {
        let extra: u64 = self.header("age").and_then(|a| a.trim().parse().ok()).unwrap_or(0);
        now.saturating_sub(self.stored) + extra
    }

    /// May it be used without asking the server?
    pub fn fresh(&self, now: u64) -> bool {
        self.directive("no-cache").is_none() && self.age(now) < self.lifetime()
    }

    pub fn etag(&self) -> Option<&str> {
        self.header("etag")
    }

    pub fn last_modified(&self) -> Option<&str> {
        self.header("last-modified")
    }

    pub fn response(&self, url: &Url) -> Response {
        let mut headers = self.headers.clone();
        headers.push(("x-rs2-cache".into(), "hit".into()));
        Response { url: url.clone(), status: self.status, reason: self.reason.clone(), headers, body: (*self.body).clone() }
    }

    fn size(&self) -> usize {
        self.body.len() + self.url.len() + self.headers.iter().map(|(a, b)| a.len() + b.len() + 8).sum::<usize>() + 64
    }

    fn to_bytes(&self) -> Vec<u8> {
        let mut out = format!("RS2CACHE1\n{}\n{} {}\n{}\n", self.url, self.status, self.reason, self.stored).into_bytes();
        for (n, v) in &self.headers {
            out.extend_from_slice(format!("{n}: {v}\n").as_bytes());
        }
        out.push(b'\n');
        out.extend_from_slice(&self.body);
        out
    }

    fn from_bytes(b: &[u8]) -> Option<Entry> {
        let mut lines = Vec::new();
        let mut pos = 0;
        loop {
            let end = b[pos..].iter().position(|&c| c == b'\n')? + pos;
            let line = std::str::from_utf8(&b[pos..end]).ok()?;
            pos = end + 1;
            if line.is_empty() {
                break;
            }
            lines.push(line);
        }
        if lines.len() < 4 || lines[0] != "RS2CACHE1" {
            return None;
        }
        let (status, reason) = lines[2].split_once(' ').unwrap_or((lines[2], ""));
        let headers = lines[4..].iter().filter_map(|l| l.split_once(": ").map(|(n, v)| (n.to_string(), v.to_string()))).collect();
        Some(Entry {
            url: lines[1].to_string(),
            status: status.parse().ok()?,
            reason: reason.to_string(),
            headers,
            body: Arc::new(b[pos..].to_vec()),
            stored: lines[3].parse().ok()?,
        })
    }
}

fn directive(headers: &[(String, String)], name: &str) -> Option<String> {
    for (n, v) in headers {
        if n != "cache-control" && n != "pragma" {
            continue;
        }
        for d in v.split(',') {
            let (k, val) = d.split_once('=').unwrap_or((d, ""));
            if k.trim().eq_ignore_ascii_case(name) {
                return Some(val.trim().to_string());
            }
        }
    }
    None
}

#[derive(Default)]
struct Mem {
    map: HashMap<String, (Arc<Entry>, u64)>,
    size: usize,
    tick: u64,
    dir: Option<PathBuf>,
    disk_size: Option<u64>,
    pub hits: u64,
    pub revalidated: u64,
    pub stored: u64,
}

static CACHE: Mutex<Option<Mem>> = Mutex::new(None);

fn with<R>(f: impl FnOnce(&mut Mem) -> R) -> R {
    let mut g = CACHE.lock().unwrap_or_else(|e| e.into_inner());
    f(g.get_or_insert_with(Mem::default))
}

/// Keep responses on disk in `dir` too (made if need be).
pub fn set_dir(dir: PathBuf) {
    if std::fs::create_dir_all(&dir).is_ok() {
        with(|m| m.dir = Some(dir));
    }
}

/// Counts since the program started: (fresh hits, 304 revalidations, stored).
pub fn stats() -> (u64, u64, u64) {
    with(|m| (m.hits, m.revalidated, m.stored))
}

pub fn now() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

fn key(url: &Url) -> String {
    let mut u = url.clone();
    u.set_fragment(None);
    u.into()
}

fn file_name(key: &str) -> String {
    // FNV-1a, 32 bits.
    let mut h: u32 = 0x811c_9dc5;
    for b in key.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    format!("{h:08X}.WC")
}

impl Mem {
    fn insert(&mut self, k: String, e: Arc<Entry>) {
        self.tick += 1;
        self.size += e.size();
        if let Some((old, _)) = self.map.insert(k, (e, self.tick)) {
            self.size -= old.size();
        }
        while self.size > MEM_LIMIT && self.map.len() > 1 {
            let Some(oldest) = self.map.iter().min_by_key(|(_, (_, t))| *t).map(|(k, _)| k.clone()) else { break };
            if let Some((e, _)) = self.map.remove(&oldest) {
                self.size -= e.size();
            }
        }
    }

    fn write_disk(&mut self, k: &str, e: &Entry) {
        let Some(dir) = self.dir.clone() else { return };
        let path = dir.join(file_name(k));
        let bytes = e.to_bytes();
        let ok = std::fs::File::create(&path).and_then(|mut f| f.write_all(&bytes)).is_ok();
        if !ok {
            let _ = std::fs::remove_file(&path);
            return;
        }
        let total = match self.disk_size {
            Some(s) => s + bytes.len() as u64,
            None => dir_size(&dir),
        };
        self.disk_size = Some(total);
        if total > DISK_LIMIT {
            self.disk_size = Some(prune(&dir, DISK_LIMIT * 3 / 4));
        }
    }
}

fn dir_size(dir: &PathBuf) -> u64 {
    std::fs::read_dir(dir).map(|d| d.flatten().filter_map(|e| e.metadata().ok()).map(|m| m.len()).sum()).unwrap_or(0)
}

/// Delete the oldest files until the directory holds `to` bytes.
fn prune(dir: &PathBuf, to: u64) -> u64 {
    let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = std::fs::read_dir(dir)
        .map(|d| d.flatten().filter_map(|e| e.metadata().ok().map(|m| (m.modified().unwrap_or(std::time::UNIX_EPOCH), m.len(), e.path()))).collect())
        .unwrap_or_default();
    files.sort();
    let mut total: u64 = files.iter().map(|f| f.1).sum();
    for (_, len, p) in files {
        if total <= to {
            break;
        }
        if std::fs::remove_file(&p).is_ok() {
            total -= len;
        }
    }
    total
}

/// What the cache holds for `url`.
pub fn lookup(url: &Url) -> Option<Arc<Entry>> {
    let k = key(url);
    with(|m| {
        m.tick += 1;
        let tick = m.tick;
        if let Some((e, t)) = m.map.get_mut(&k) {
            *t = tick;
            return Some(e.clone());
        }
        let dir = m.dir.clone()?;
        let b = std::fs::read(dir.join(file_name(&k))).ok()?;
        let e = Arc::new(Entry::from_bytes(&b).filter(|e| e.url == k)?);
        m.insert(k, e.clone());
        Some(e)
    })
}

pub(crate) fn note_hit() {
    with(|m| m.hits += 1);
}

/// Keep a response (if it may be kept).
pub fn store(url: &Url, r: &Response) {
    if r.status != 200 || r.body.len() > MAX_BODY {
        return;
    }
    if directive(&r.headers, "no-store").is_some() || r.header("vary").is_some_and(|v| v.trim() == "*") {
        return;
    }
    let headers: Vec<(String, String)> = r
        .headers
        .iter()
        .filter(|(n, _)| !matches!(n.as_str(), "content-encoding" | "transfer-encoding" | "content-length" | "connection" | "keep-alive" | "set-cookie" | "x-rs2-cache"))
        .cloned()
        .collect();
    let k = key(url);
    let e = Entry { url: k.clone(), status: r.status, reason: r.reason.clone(), headers, body: Arc::new(r.body.clone()), stored: now() };
    if e.etag().is_none() && e.last_modified().is_none() && (e.lifetime() == 0 || e.directive("no-cache").is_some()) {
        return;
    }
    with(|m| {
        m.stored += 1;
        m.write_disk(&k, &e);
        m.insert(k, Arc::new(e));
    });
}

/// The server answered 304 Not Modified: the stored response is fresh
/// again, with the headers of the answer.
pub fn revalidated(url: &Url, old: &Entry, headers: &[(String, String)]) -> Arc<Entry> {
    let mut h = old.headers.clone();
    for (n, v) in headers {
        if matches!(n.as_str(), "content-length" | "content-encoding" | "transfer-encoding" | "connection" | "keep-alive" | "set-cookie") {
            continue;
        }
        h.retain(|(o, _)| o != n);
        h.push((n.clone(), v.clone()));
    }
    let k = key(url);
    let e = Arc::new(Entry { url: k.clone(), status: old.status, reason: old.reason.clone(), headers: h, body: old.body.clone(), stored: now() });
    with(|m| {
        m.revalidated += 1;
        m.write_disk(&k, &e);
        m.insert(k, e.clone());
    });
    e
}

/// Forget everything (memory and disk).
pub fn clear() {
    with(|m| {
        m.map.clear();
        m.size = 0;
        if let Some(dir) = &m.dir {
            prune(dir, 0);
            m.disk_size = Some(0);
        }
    });
}

/// Unix seconds of an HTTP date: IMF-fixdate ("Sun, 06 Nov 1994 08:49:37
/// GMT"), RFC 850 ("Sunday, 06-Nov-94 08:49:37 GMT") or asctime ("Sun Nov
/// 6 08:49:37 1994").
pub fn parse_date(s: &str) -> Option<u64> {
    const MONTHS: [&str; 12] = ["jan", "feb", "mar", "apr", "may", "jun", "jul", "aug", "sep", "oct", "nov", "dec"];
    let mut day = None;
    let mut month = None;
    let mut year = None;
    let mut time = None;
    for w in s.split(|c: char| c == ' ' || c == ',' || c == '-').filter(|w| !w.is_empty()) {
        let lw = w.to_ascii_lowercase();
        if let Some(m) = MONTHS.iter().position(|m| lw.starts_with(m)) {
            month = Some(m as u64 + 1);
        } else if w.contains(':') {
            let p: Vec<u64> = w.split(':').filter_map(|x| x.parse().ok()).collect();
            if p.len() == 3 {
                time = Some(p[0] * 3600 + p[1] * 60 + p[2]);
            }
        } else if let Ok(n) = w.parse::<u64>() {
            if day.is_none() && (1..=31).contains(&n) {
                day = Some(n);
            } else {
                year = Some(if n < 70 { 2000 + n } else if n < 100 { 1900 + n } else { n });
            }
        }
    }
    let (d, m, y, t) = (day?, month?, year?, time?);
    // Days from the civil date (Howard Hinnant's algorithm).
    let (y, m) = if m <= 2 { (y as i64 - 1, m + 9) } else { (y as i64, m - 3) };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * m as i64 + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146097 + doe - 719468;
    (days >= 0).then(|| days as u64 * 86400 + t)
}

/// An HTTP date of Unix seconds.
pub fn format_date(t: u64) -> String {
    const DAYS: [&str; 7] = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"];
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    let days = (t / 86400) as i64;
    let secs = t % 86400;
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + if m <= 2 { 1 } else { 0 };
    format!("{}, {:02} {} {} {:02}:{:02}:{:02} GMT", DAYS[(days % 7) as usize], d, MONTHS[m as usize - 1], y, secs / 3600, secs / 60 % 60, secs % 60)
}
