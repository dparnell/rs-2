//! OS/2 path handling: canonicalisation and wildcards.

use alloc::string::String;
use alloc::vec::Vec;

pub const MAX_PATH: usize = 260;

/// A fully qualified path: drive (0 = A:) and components.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FullPath {
    pub drive: u8,
    pub parts: Vec<String>,
}

impl FullPath {
    /// The path below the drive root, `\`-separated without a leading `\`.
    pub fn rel(&self) -> String {
        self.parts.join("\\")
    }

    pub fn display(&self) -> String {
        let mut s = String::new();
        if let Some((server, share)) = super::redir::unc_name(self.drive) {
            // A UNC path's pseudo-drive.
            s.push_str("\\\\");
            s.push_str(&server);
            s.push('\\');
            s.push_str(&share);
            if !self.parts.is_empty() {
                s.push('\\');
            }
        } else {
            s.push((b'A' + self.drive) as char);
            s.push_str(":\\");
        }
        s.push_str(&self.rel());
        s
    }

    /// True for a `\\SERVER\SHARE` path.
    pub fn is_unc(&self) -> bool {
        self.drive >= super::redir::UNC_BASE
    }

    pub fn file_name(&self) -> &str {
        self.parts.last().map_or("", |s| s.as_str())
    }

    pub fn parent(&self) -> FullPath {
        let mut p = self.clone();
        p.parts.pop();
        p
    }
}

/// Resolve `path` against the current drive and directories.
///
/// `cwd` holds the current directory for each drive (relative to the root,
/// no leading backslash). Applies OS/2 rules: `/` equals `\`, `.` and `..`
/// components, and trailing dots and blanks of a component are dropped.
pub fn canonical(path: &str, cur_drive: u8, cwd: &[String; 26]) -> Result<FullPath, u32> {
    let b = path.as_bytes();
    // \\SERVER\SHARE\...: the share's pseudo-drive (fs::redir).
    if b.len() >= 2 && matches!(b[0], b'\\' | b'/') && matches!(b[1], b'\\' | b'/') {
        let mut it = path[2..].splitn(3, ['\\', '/']);
        let server = it.next().unwrap_or("");
        let share = it.next().unwrap_or("");
        if server.is_empty() || share.is_empty() || server.contains(['*', '?']) || share.contains(['*', '?']) {
            return Err(53); // ERROR_BAD_NETPATH
        }
        let drive = super::redir::unc_drive(server, share)?;
        let empty: [String; 26] = Default::default();
        let rest = alloc::format!("\\{}", it.next().unwrap_or(""));
        let p = canonical_in(&rest, drive, &empty)?;
        return Ok(p);
    }
    canonical_in(path, cur_drive, cwd)
}

fn canonical_in(path: &str, cur_drive: u8, cwd: &[String; 26]) -> Result<FullPath, u32> {
    let b = path.as_bytes();
    let (drive, rest) = if b.len() >= 2 && b[1] == b':' && b[0].is_ascii_alphabetic() {
        (b[0].to_ascii_uppercase() - b'A', &path[2..])
    } else {
        (cur_drive, path)
    };
    if drive >= 26 && drive < super::redir::UNC_BASE {
        return Err(15); // ERROR_INVALID_DRIVE
    }
    let absolute = rest.starts_with(['\\', '/']);
    let mut all: Vec<&str> = Vec::new();
    if !absolute && (drive as usize) < cwd.len() {
        all.extend(cwd[drive as usize].split('\\').filter(|s| !s.is_empty()));
    }
    all.extend(rest.split(['\\', '/']));
    let mut out: Vec<String> = Vec::new();
    for comp in all {
        let t = comp.trim_end_matches(' ');
        if t.is_empty() || t == "." {
            continue;
        }
        if t.bytes().all(|c| c == b'.') {
            // "..", "...": each dot after the first goes up one level.
            for _ in 1..t.len() {
                if out.pop().is_none() {
                    break;
                }
            }
            continue;
        }
        if t.chars().any(|c| matches!(c, '<' | '>' | '|' | '"' | ':') || (c as u32) < 0x20) {
            return Err(123); // ERROR_INVALID_NAME
        }
        let mut c = String::from(t.trim_end_matches(['.', ' ']));
        // (*. asks for the names without an extension)
        if t.ends_with('.') && has_wildcards(t) {
            c.push('.');
        }
        out.push(c);
    }
    let fp = FullPath { drive, parts: out };
    if fp.display().len() >= MAX_PATH {
        return Err(206); // ERROR_FILENAME_EXCED_RANGE
    }
    Ok(fp)
}

pub fn has_wildcards(s: &str) -> bool {
    s.contains(['*', '?'])
}

/// OS/2 wildcard match (case-insensitive). `*` matches any run of
/// characters, `?` one character (or none at the end of a name part), and
/// `*.*` matches names without an extension as well.
pub fn matches(pattern: &str, name: &str) -> bool {
    if pattern == "*" || pattern == "*.*" {
        return true;
    }
    let p: Vec<u8> = pattern.bytes().map(|c| c.to_ascii_uppercase()).collect();
    let n: Vec<u8> = name.bytes().map(|c| c.to_ascii_uppercase()).collect();
    if glob(&p, &n) {
        return true;
    }
    // "NAME.*" also matches "NAME" (no extension); "NAME." matches "NAME".
    if !n.contains(&b'.') {
        if let Some(stripped) = p.strip_suffix(b".*") {
            return glob(stripped, &n);
        }
        if let Some(stripped) = p.strip_suffix(b".") {
            return glob(stripped, &n);
        }
    }
    false
}

/// `*` stands for any characters, `?` for one or none. Follows all the
/// places in the pattern a name can be at once, so its time is at most
/// pattern times name: trying them one after the other took for ever with
/// a pattern of many stars (and the kernel does not stop for it).
fn glob(p: &[u8], n: &[u8]) -> bool {
    const WORDS: usize = 5;
    // Longer than any path.
    if p.len() >= WORDS * 64 {
        return false;
    }
    // Bit i: what came so far matches the first i characters of `p`.
    let mut at = [0u64; WORDS];
    let set = |s: &mut [u64; WORDS], mut i: usize| {
        // (A wildcard may also stand for nothing.)
        loop {
            s[i / 64] |= 1 << (i % 64);
            match p.get(i) {
                Some(b'*' | b'?') => i += 1,
                _ => break,
            }
        }
    };
    set(&mut at, 0);
    for &c in n {
        let mut next = [0u64; WORDS];
        for (w, &word) in at.iter().enumerate() {
            let mut bits = word;
            while bits != 0 {
                let i = w * 64 + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                match p.get(i) {
                    Some(b'*') => set(&mut next, i),
                    Some(b'?') => set(&mut next, i + 1),
                    Some(&x) if x == c => set(&mut next, i + 1),
                    _ => {}
                }
            }
        }
        if next == [0; WORDS] {
            return false;
        }
        at = next;
    }
    at[p.len() / 64] >> (p.len() % 64) & 1 != 0
}
