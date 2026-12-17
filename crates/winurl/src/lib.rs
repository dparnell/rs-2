//! URLs as Windows' SHLWAPI handles them, for W32SHLW (docs/WIN32.md):
//! canonical forms, combining a base and a relative URL, escapes, parts,
//! and files' paths. Text is UTF-16 without a NUL.

#![no_std]

extern crate alloc;

use alloc::vec::Vec;

pub const UNESCAPE: u32 = 0x1000_0000;
pub const ESCAPE_UNSAFE: u32 = 0x2000_0000;
pub const DONT_SIMPLIFY: u32 = 0x0800_0000;
pub const ESCAPE_SPACES_ONLY: u32 = 0x0400_0000;
/// Also URL_BROWSER_MODE: leave ?query and #fragment as they are.
pub const DONT_ESCAPE_EXTRA_INFO: u32 = 0x0200_0000;
pub const ESCAPE_PERCENT: u32 = 0x1000;
pub const ESCAPE_SEGMENT_ONLY: u32 = 0x2000;
/// UrlCanonicalize: file:C:\path rather than file:///C:/path.
pub const FILE_USE_PATHURL: u32 = 0x1_0000;

const fn w(c: u8) -> u16 {
    c as u16
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().collect()
}

fn letter(c: u16) -> bool {
    c < 128 && (c as u8).is_ascii_alphabetic()
}

fn slash(c: u16) -> bool {
    c == w(b'/') || c == w(b'\\')
}

fn lower(s: &[u16]) -> Vec<u16> {
    s.iter().map(|&c| if c < 128 { (c as u8).to_ascii_lowercase() as u16 } else { c }).collect()
}

fn is(s: &[u16], t: &str) -> bool {
    s.len() == t.len() && s.iter().zip(t.bytes()).all(|(&a, b)| a < 128 && (a as u8).eq_ignore_ascii_case(&b))
}

/// The length of a URL's scheme (before the colon), if it has one. One
/// letter is a drive, not a scheme.
pub fn scheme(u: &[u16]) -> Option<usize> {
    let n = u.iter().position(|&c| c == w(b':'))?;
    let ok = n > 1 && u[..n].iter().all(|&c| letter(c) || c < 128 && (c as u8).is_ascii_digit() || [w(b'+'), w(b'-'), w(b'.')].contains(&c));
    ok.then_some(n)
}

/// SHLWAPI's number of a scheme (URL_SCHEME): 0 for one it does not know.
pub fn scheme_number(s: &[u16]) -> u32 {
    const NAMES: [&str; 18] =
        ["ftp", "http", "gopher", "mailto", "news", "nntp", "telnet", "wais", "file", "mk", "https", "shell", "snews", "local", "javascript", "vbscript", "about", "res"];
    NAMES.iter().position(|n| is(s, n)).map_or(0, |i| i as u32 + 1)
}

/// A scheme whose rest is "//host/path".
fn hierarchical(s: &[u16]) -> bool {
    matches!(scheme_number(s), 1..=3 | 6..=9 | 11 | 18)
}

/// The parts of a URL, as ranges of it.
#[derive(Default, Clone, Debug, PartialEq)]
pub struct Parts {
    pub scheme: core::ops::Range<usize>,
    pub user: Option<core::ops::Range<usize>>,
    pub password: Option<core::ops::Range<usize>>,
    pub host: Option<core::ops::Range<usize>>,
    pub port: Option<core::ops::Range<usize>>,
    /// The path, up to the query.
    pub path: core::ops::Range<usize>,
    /// Without the '?' and '#'.
    pub query: Option<core::ops::Range<usize>>,
    pub fragment: Option<core::ops::Range<usize>>,
}

pub fn parts(u: &[u16]) -> Option<Parts> {
    let n = scheme(u)?;
    let mut p = Parts { scheme: 0..n, ..Default::default() };
    let end = u.iter().position(|&c| c == w(b'#')).unwrap_or(u.len());
    if end < u.len() {
        p.fragment = Some(end + 1..u.len());
    }
    let q = u[..end].iter().position(|&c| c == w(b'?')).unwrap_or(end);
    if q < end {
        p.query = Some(q + 1..end);
    }
    let mut at = n + 1;
    if at + 1 < q && slash(u[at]) && slash(u[at + 1]) {
        at += 2;
        let stop = (at..q).find(|&i| slash(u[i])).unwrap_or(q);
        let mut host = at;
        if let Some(a) = u[at..stop].iter().rposition(|&c| c == w(b'@')) {
            let a = at + a;
            match u[at..a].iter().position(|&c| c == w(b':')) {
                Some(c) => {
                    p.user = Some(at..at + c);
                    p.password = Some(at + c + 1..a);
                }
                None => p.user = Some(at..a),
            }
            host = a + 1;
        }
        let colon = u[host..stop].iter().rposition(|&c| c == w(b':')).map(|c| host + c);
        p.host = Some(host..colon.unwrap_or(stop));
        p.port = colon.map(|c| c + 1..stop);
        at = stop;
    }
    p.path = at.min(q)..q;
    Some(p)
}

fn unsafe_char(c: u16, flags: u32) -> bool {
    if flags & ESCAPE_SPACES_ONLY != 0 {
        return c == w(b' ');
    }
    if c <= 32 || c >= 127 {
        return true;
    }
    match c as u8 {
        b'<' | b'>' | b'"' | b'{' | b'}' | b'|' | b'\\' | b'^' | b'[' | b']' | b'`' | b'\'' => true,
        b'%' => flags & ESCAPE_PERCENT != 0,
        b'/' | b'?' | b'#' => flags & ESCAPE_SEGMENT_ONLY != 0,
        _ => false,
    }
}

/// Characters that are not safe as %XX (those past 255 as UTF-8's bytes).
pub fn escape(u: &[u16], flags: u32) -> Vec<u16> {
    let mut out = Vec::with_capacity(u.len());
    let slashes = flags & (ESCAPE_SEGMENT_ONLY | ESCAPE_SPACES_ONLY) == 0 && scheme(u).is_some_and(|n| hierarchical(&u[..n]));
    let mut extra = false;
    for &c in u {
        // The query and the fragment as they are, when asked.
        extra |= flags & DONT_ESCAPE_EXTRA_INFO != 0 && (c == w(b'?') || c == w(b'#'));
        if extra {
            out.push(c);
        } else if slashes && c == w(b'\\') {
            out.push(w(b'/'));
        } else if unsafe_char(c, flags) {
            let mut b = [0u8; 4];
            let bytes: &[u8] = if c < 256 {
                b[0] = c as u8;
                &b[..1]
            } else {
                char::from_u32(c as u32).unwrap_or('?').encode_utf8(&mut b).as_bytes()
            };
            for x in bytes {
                out.push(w(b'%'));
                out.push(w(b"0123456789ABCDEF"[(x >> 4) as usize]));
                out.push(w(b"0123456789ABCDEF"[(x & 15) as usize]));
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn hex(c: u16) -> Option<u16> {
    char::from_u32(c as u32)?.to_digit(16).map(|d| d as u16)
}

pub fn unescape(u: &[u16], flags: u32) -> Vec<u16> {
    let mut out = Vec::with_capacity(u.len());
    let (mut i, mut extra) = (0, false);
    while i < u.len() {
        let c = u[i];
        extra |= flags & DONT_ESCAPE_EXTRA_INFO != 0 && (c == w(b'?') || c == w(b'#'));
        if c == w(b'%')
            && !extra
            && i + 2 < u.len()
            && let (Some(h), Some(l)) = (hex(u[i + 1]), hex(u[i + 2]))
        {
            out.push(h << 4 | l);
            i += 3;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out
}

/// "/a/./b/../c" as "/a/c".
fn simplify(path: &[u16]) -> Vec<u16> {
    let mut out: Vec<&[u16]> = Vec::new();
    let segs: Vec<&[u16]> = path.split(|&c| c == w(b'/')).collect();
    let last = segs.len() - 1;
    for (i, s) in segs.iter().enumerate() {
        if *s == [w(b'.')] {
            if i == last {
                out.push(&[]);
            }
        } else if *s == [w(b'.'), w(b'.')] {
            if out.len() > 1 {
                out.pop();
            }
            if i == last {
                out.push(&[]);
            }
        } else {
            out.push(s);
        }
    }
    let mut v = Vec::new();
    for (i, s) in out.iter().enumerate() {
        if i > 0 {
            v.push(w(b'/'));
        }
        v.extend_from_slice(s);
    }
    v
}

/// Is this a file's path: "C:..." or "\\server..."?
pub fn dos_path(u: &[u16]) -> bool {
    u.len() >= 2 && (letter(u[0]) && u[1] == w(b':') || u[0] == w(b'\\') && u[1] == w(b'\\'))
}

/// UrlCanonicalize: blanks around it and line ends in it gone, the scheme
/// in lower case, slashes one way, "." and ".." resolved, a file's path
/// as a file: URL; then the escapes the flags ask for.
pub fn canonicalize(u: &[u16], flags: u32) -> Vec<u16> {
    let blank = |c: &u16| *c <= 32;
    let a = u.iter().position(|c| !blank(c)).unwrap_or(u.len());
    let b = u.iter().rposition(|c| !blank(c)).map_or(a, |i| i + 1);
    let mut v: Vec<u16> = u[a..b].iter().copied().filter(|&c| !matches!(c, 9 | 10 | 13)).collect();
    if dos_path(&v) {
        v = file_url(&v, flags);
    }
    if let Some(p) = parts(&v)
        && hierarchical(&v[p.scheme.clone()])
    {
        let mut out = lower(&v[..p.scheme.end + 1]);
        let file = is(&v[p.scheme.clone()], "file");
        if file && flags & FILE_USE_PATHURL != 0 {
            let path = path_of(&v).unwrap_or_default();
            out.extend(path);
            return out;
        }
        let mut path: Vec<u16> = v[p.path.clone()].iter().map(|&c| if slash(c) { w(b'/') } else { c }).collect();
        if let Some(h) = &p.host {
            out.extend(wide("//"));
            if let Some(user) = &p.user {
                out.extend(&v[user.clone()]);
                if let Some(x) = &p.password {
                    out.push(w(b':'));
                    out.extend(&v[x.clone()]);
                }
                out.push(w(b'@'));
            }
            if file && is(&v[h.clone()], "localhost") {
                // The same as none.
            } else {
                out.extend(lower(&v[h.clone()]));
            }
            if let Some(x) = &p.port
                && !is(&v[x.clone()], match scheme_number(&v[p.scheme.clone()]) {
                    1 => "21",
                    2 => "80",
                    11 => "443",
                    _ => "-",
                })
            {
                out.push(w(b':'));
                out.extend(&v[x.clone()]);
            }
            if path.is_empty() && !file {
                path.push(w(b'/'));
            }
        } else if file {
            // file:C:/path, file:/C:/path
            out.extend(wide("//"));
            if path.first().is_none_or(|&c| c != w(b'/')) {
                path.insert(0, w(b'/'));
            }
        }
        if flags & DONT_SIMPLIFY == 0 {
            path = simplify(&path);
        }
        out.extend(path);
        out.extend(&v[p.path.end..]);
        v = out;
    } else if let Some(n) = scheme(&v) {
        let s = lower(&v[..n]);
        v[..n].copy_from_slice(&s);
    }
    if flags & UNESCAPE != 0 {
        v = unescape(&v, flags);
    }
    if flags & (ESCAPE_UNSAFE | ESCAPE_SPACES_ONLY | ESCAPE_PERCENT) != 0 {
        v = escape(&v, flags);
    }
    v
}

/// UrlCombine: `rel` as seen from `base`.
pub fn combine(base: &[u16], rel: &[u16], flags: u32) -> Vec<u16> {
    let rel: Vec<u16> = rel.iter().copied().skip_while(|&c| c <= 32).collect();
    if scheme(&rel).is_some() || dos_path(&rel) || base.is_empty() {
        return canonicalize(&rel, flags);
    }
    let base = canonicalize(base, flags & !(UNESCAPE | ESCAPE_UNSAFE | ESCAPE_SPACES_ONLY | ESCAPE_PERCENT));
    let Some(p) = parts(&base) else { return canonicalize(&rel, flags) };
    if !hierarchical(&base[p.scheme.clone()]) && rel.first().is_none_or(|&c| c != w(b'#')) {
        return canonicalize(&rel, flags);
    }
    let mut v;
    match rel.as_slice() {
        [] => v = base.clone(),
        [c, ..] if *c == w(b'#') => {
            let end = p.fragment.as_ref().map_or(base.len(), |f| f.start - 1);
            v = base[..end].to_vec();
            v.extend(&rel);
        }
        [c, ..] if *c == w(b'?') => {
            v = base[..p.path.end].to_vec();
            v.extend(&rel);
        }
        [a, b, ..] if slash(*a) && slash(*b) => {
            v = base[..p.scheme.end + 1].to_vec();
            v.extend(&rel);
        }
        [a, ..] if slash(*a) => {
            v = base[..p.path.start].to_vec();
            // A file's root is its drive's.
            let path = &base[p.path.clone()];
            if path.len() >= 3 && letter(path[1]) && matches!(path[2] as u8, b':' | b'|') && !(rel.len() > 2 && rel[2] == w(b':')) {
                v.extend(&path[..3]);
            }
            v.extend(&rel);
        }
        _ => {
            let path = &base[p.path.clone()];
            let dir = path.iter().rposition(|&c| slash(c)).map_or(0, |i| i + 1);
            v = base[..p.path.start + dir].to_vec();
            if dir == 0 && p.host.is_some() {
                v.push(w(b'/'));
            }
            v.extend(&rel);
        }
    }
    canonicalize(&v, flags)
}

/// A file's path as a file: URL, not escaped.
fn file_url(path: &[u16], flags: u32) -> Vec<u16> {
    if flags & FILE_USE_PATHURL != 0 {
        let mut v = wide("file:");
        v.extend(path);
        return v;
    }
    let mut v;
    let rest = if path.starts_with(&[w(b'\\'), w(b'\\')]) {
        v = wide("file://");
        &path[2..]
    } else {
        v = wide("file:///");
        path
    };
    v.extend(rest.iter().map(|&c| if slash(c) { w(b'/') } else { c }));
    v
}

/// UrlCreateFromPath: escaped, '%' and '#' and '?' too.
pub fn from_path(path: &[u16]) -> Vec<u16> {
    let mut v = Vec::new();
    for c in file_url(path, 0) {
        if c == w(b'#') || c == w(b'?') {
            v.extend(escape(&[c], ESCAPE_SEGMENT_ONLY));
        } else {
            v.extend(escape(&[c], ESCAPE_PERCENT));
        }
    }
    v
}

/// PathCreateFromUrl: a file: URL's path.
pub fn path_of(u: &[u16]) -> Option<Vec<u16>> {
    let n = scheme(u)?;
    if !is(&u[..n], "file") {
        return None;
    }
    let mut r = &u[n + 1..];
    let count = r.iter().take_while(|&&c| slash(c)).count();
    let local = wide("localhost");
    let mut unc = false;
    if count >= 2 {
        r = &r[2..];
        if r.len() > local.len() && is(&r[..local.len()], "localhost") && slash(r[local.len()]) {
            r = &r[local.len()..];
        }
        // file://server/share, or file:////server/share
        let here = r.iter().take_while(|&&c| slash(c)).count();
        if here == 0 {
            unc = !(r.len() >= 2 && letter(r[0]) && matches!(r[1] as u8, b':' | b'|'));
        } else if here >= 2 {
            r = &r[here..];
            unc = true;
        }
    }
    // /C:/path
    if r.len() >= 3 && slash(r[0]) && letter(r[1]) && matches!(r[2] as u8, b':' | b'|') {
        r = &r[1..];
    }
    let mut v: Vec<u16> = unescape(r, 0).iter().map(|&c| if c == w(b'/') { w(b'\\') } else { c }).collect();
    if v.len() >= 2 && letter(v[0]) && v[1] == w(b'|') {
        v[1] = w(b':');
    }
    if unc {
        v.splice(0..0, [w(b'\\'), w(b'\\')]);
    }
    Some(v)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use alloc::string::String;

    fn t(v: Vec<u16>) -> String {
        String::from_utf16(&v).unwrap()
    }
    fn canon(u: &str, f: u32) -> String {
        t(canonicalize(&wide(u), f))
    }
    fn comb(b: &str, r: &str) -> String {
        t(combine(&wide(b), &wide(r), 0))
    }

    #[test]
    fn canonical() {
        assert_eq!(canon("HTTP://Www.Example.com", 0), "http://www.example.com/");
        assert_eq!(canon(" http://a/b/../c/./d?x=../y ", 0), "http://a/c/d?x=../y");
        assert_eq!(canon("http://a:80/b\\c", 0), "http://a/b/c");
        assert_eq!(canon("C:\\a b\\c.dll", 0), "file:///C:/a b/c.dll");
        assert_eq!(canon("C:\\a b\\c.dll", ESCAPE_UNSAFE), "file:///C:/a%20b/c.dll");
        assert_eq!(canon("\\\\srv\\share\\f", 0), "file://srv/share/f");
        assert_eq!(canon("file:C:\\x", 0), "file:///C:/x");
        assert_eq!(canon("file:///C:/a%20b", FILE_USE_PATHURL), "file:C:\\a b");
        assert_eq!(canon("Mailto:a@b", 0), "mailto:a@b");
        assert_eq!(canon("http://a/b%20c", UNESCAPE), "http://a/b c");
    }

    #[test]
    fn combined() {
        assert_eq!(comb("http://a/b/c?q", "d/../e"), "http://a/b/e");
        assert_eq!(comb("http://a/b/c?q", "/d"), "http://a/d");
        assert_eq!(comb("http://a/b/c?q", "?z"), "http://a/b/c?z");
        assert_eq!(comb("http://a/b/c?q#f", "#z"), "http://a/b/c?q#z");
        assert_eq!(comb("http://a/b/c", "//h/x"), "http://h/x");
        assert_eq!(comb("http://a", "x"), "http://a/x");
        assert_eq!(comb("file:///C:/d/e.exe", "f.config"), "file:///C:/d/f.config");
        assert_eq!(comb("file:///C:/d/e.exe", "\\f"), "file:///C:/f");
        assert_eq!(comb("http://a/b", "ftp://x/y"), "ftp://x/y");
    }

    #[test]
    fn files() {
        let p = |u: &str| path_of(&wide(u)).map(t);
        assert_eq!(p("file:///C:/a%20b/c").unwrap(), "C:\\a b\\c");
        assert_eq!(p("file://C:/a").unwrap(), "C:\\a");
        assert_eq!(p("file:C|/a").unwrap(), "C:\\a");
        assert_eq!(p("file://localhost/C:/a").unwrap(), "C:\\a");
        assert_eq!(p("file://srv/share/f").unwrap(), "\\\\srv\\share\\f");
        assert_eq!(p("file://///srv/share").unwrap(), "\\\\srv\\share");
        assert_eq!(p("http://a/b"), None);
        assert_eq!(t(from_path(&wide("C:\\a b\\100%#.x"))), "file:///C:/a%20b/100%25%23.x");
        assert_eq!(p(&t(from_path(&wide("C:\\a b\\100%#.x")))).unwrap(), "C:\\a b\\100%#.x");
    }

    #[test]
    fn split() {
        let u = wide("http://me:pw@host:81/a/b?q=1#f");
        let p = parts(&u).unwrap();
        let g = |r: &core::ops::Range<usize>| t(u[r.clone()].to_vec());
        assert_eq!((g(&p.scheme), g(p.user.as_ref().unwrap()), g(p.password.as_ref().unwrap())), ("http".into(), "me".into(), "pw".into()));
        assert_eq!((g(p.host.as_ref().unwrap()), g(p.port.as_ref().unwrap()), g(&p.path)), ("host".into(), "81".into(), "/a/b".into()));
        assert_eq!((g(p.query.as_ref().unwrap()), g(p.fragment.as_ref().unwrap())), ("q=1".into(), "f".into()));
        assert_eq!(scheme(&wide("C:\\x")), None);
        assert_eq!(t(escape(&wide("http://a/b c?d e"), DONT_ESCAPE_EXTRA_INFO)), "http://a/b%20c?d e");
        assert_eq!(t(escape(&wide("a/b?c"), ESCAPE_SEGMENT_ONLY)), "a%2Fb%3Fc");
    }
}
