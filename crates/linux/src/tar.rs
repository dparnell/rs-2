//! An image's layer: a tar file (ustar, with pax and GNU long names)
//! unpacked into a [`Fs`], in pieces as they come. `.wh.NAME` removes NAME,
//! `.wh..wh..opq` empties its directory (the OCI image format's whiteouts).
//!
//! Layers come from the network: names are never followed out of the tree
//! (a link in the way is replaced or refused, `..` is an error).

use alloc::vec::Vec;

use crate::errno::*;
use crate::fs::{mode, Fs, Ino, Page, Who, ROOT};

/// Longest name record taken.
const LONG_MAX: u64 = 1 << 16;

enum State {
    Header,
    /// Data for a file: inode (None: skipped), offset, bytes left.
    File(Option<Ino>, u64, u64),
    /// A record about the next entry: its type, what came, bytes left.
    Meta(u8, Vec<u8>, u64),
    /// Bytes to skip up to the next block.
    Pad(u64),
    End,
}

pub struct Unpacker {
    state: State,
    block: Vec<u8>,
    /// From pax and GNU records, for the next entry.
    path: Option<Vec<u8>>,
    link: Option<Vec<u8>>,
    size: Option<u64>,
    uid: Option<u32>,
    gid: Option<u32>,
    mtime: Option<i64>,
    zeros: u32,
    pub entries: u32,
}

impl Default for Unpacker {
    fn default() -> Self {
        Self::new()
    }
}

fn octal(f: &[u8]) -> Option<u64> {
    // GNU: a big-endian number after a byte 80h.
    if f[0] & 0x80 != 0 {
        return f[1..].iter().try_fold(0u64, |v, &b| v.checked_mul(256)?.checked_add(b as u64));
    }
    let t = f.split(|&b| b == 0).next()?.trim_ascii();
    t.iter().try_fold(0u64, |v, &b| if (b'0'..=b'7').contains(&b) { v.checked_mul(8)?.checked_add((b - b'0') as u64) } else { None })
}

fn text(f: &[u8]) -> &[u8] {
    f.split(|&b| b == 0).next().unwrap_or(&[])
}

fn number(v: &[u8]) -> Option<u64> {
    core::str::from_utf8(v).ok()?.split('.').next()?.parse().ok()
}

impl Unpacker {
    pub fn new() -> Self {
        Unpacker {
            state: State::Header,
            block: Vec::new(),
            path: None,
            link: None,
            size: None,
            uid: None,
            gid: None,
            mtime: None,
            zeros: 0,
            entries: 0,
        }
    }

    /// The archive ended where one may end.
    pub fn complete(&self) -> bool {
        matches!(self.state, State::End) || matches!(self.state, State::Header) && self.block.is_empty() && self.entries > 0
    }

    /// The file and the place in it that is written next: that page must be
    /// in memory for [`Unpacker::feed`].
    pub fn place(&self) -> Option<(Ino, u64)> {
        if let State::File(Some(i), off, _) = self.state { Some((i, off)) } else { None }
    }

    /// The next piece of the archive.
    pub fn feed<P: Page>(&mut self, fs: &mut Fs<P>, mut d: &[u8]) -> Result<(), Errno> {
        while !d.is_empty() {
            match &mut self.state {
                State::End => return Ok(()),
                State::Pad(left) => {
                    let n = (*left).min(d.len() as u64);
                    *left -= n;
                    d = &d[n as usize..];
                    if *left == 0 {
                        self.state = State::Header;
                    }
                }
                State::File(ino, off, left) => {
                    let n = (*left).min(d.len() as u64);
                    if let Some(i) = *ino {
                        let now = fs.stat(i)?.mtime;
                        if fs.write(i, *off, &d[..n as usize], now)? as u64 != n {
                            return Err(ENOSPC);
                        }
                    }
                    *off += n;
                    *left -= n;
                    d = &d[n as usize..];
                    if *left == 0 {
                        let pad = off.next_multiple_of(512) - *off;
                        self.state = if pad == 0 { State::Header } else { State::Pad(pad) };
                    }
                }
                State::Meta(kind, v, left) => {
                    let n = (*left).min(d.len() as u64);
                    v.extend_from_slice(&d[..n as usize]);
                    *left -= n;
                    d = &d[n as usize..];
                    if *left == 0 {
                        let (kind, v) = (*kind, core::mem::take(v));
                        let pad = (v.len() as u64).next_multiple_of(512) - v.len() as u64;
                        self.state = if pad == 0 { State::Header } else { State::Pad(pad) };
                        self.meta(kind, &v)?;
                    }
                }
                State::Header => {
                    let n = (512 - self.block.len()).min(d.len());
                    self.block.extend_from_slice(&d[..n]);
                    d = &d[n..];
                    if self.block.len() == 512 {
                        let b = core::mem::take(&mut self.block);
                        self.header(fs, &b)?;
                    }
                }
            }
        }
        Ok(())
    }

    fn meta(&mut self, kind: u8, v: &[u8]) -> Result<(), Errno> {
        match kind {
            b'L' => self.path = Some(text(v).to_vec()),
            b'K' => self.link = Some(text(v).to_vec()),
            // pax: "LENGTH KEY=VALUE\n" records.
            b'x' => {
                let mut r = v;
                while !r.is_empty() {
                    let sp = r.iter().position(|&b| b == b' ').ok_or(EINVAL)?;
                    let len = number(&r[..sp]).ok_or(EINVAL)? as usize;
                    if len <= sp + 1 || len > r.len() {
                        return Err(EINVAL);
                    }
                    let rec = &r[sp + 1..len - 1];
                    r = &r[len..];
                    let eq = rec.iter().position(|&b| b == b'=').ok_or(EINVAL)?;
                    let val = &rec[eq + 1..];
                    match &rec[..eq] {
                        b"path" => self.path = Some(val.to_vec()),
                        b"linkpath" => self.link = Some(val.to_vec()),
                        b"size" => self.size = Some(number(val).ok_or(EINVAL)?),
                        b"uid" => self.uid = number(val).map(|n| n as u32),
                        b"gid" => self.gid = number(val).map(|n| n as u32),
                        b"mtime" => self.mtime = number(val).and_then(|s| i64::try_from(s).ok()?.checked_mul(1_000_000_000)),
                        _ => {}
                    }
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn header<P: Page>(&mut self, fs: &mut Fs<P>, b: &[u8]) -> Result<(), Errno> {
        if b.iter().all(|&x| x == 0) {
            self.zeros += 1;
            if self.zeros == 2 {
                self.state = State::End;
            }
            return Ok(());
        }
        self.zeros = 0;
        let sum: u64 = b.iter().enumerate().map(|(i, &x)| if (148..156).contains(&i) { 32 } else { x as u64 }).sum();
        if octal(&b[148..156]) != Some(sum) {
            return Err(EINVAL);
        }
        let kind = b[156];
        let size = octal(&b[124..136]).ok_or(EINVAL)?;
        if matches!(kind, b'x' | b'g' | b'L' | b'K') {
            if size > LONG_MAX {
                return Err(EINVAL);
            }
            if size > 0 {
                self.state = State::Meta(kind, Vec::new(), size);
            }
            return Ok(());
        }
        let path = self.path.take().unwrap_or_else(|| {
            let mut p = Vec::new();
            if &b[257..262] == b"ustar" && b[345] != 0 && &b[257..265] != b"ustar  \0" {
                p.extend_from_slice(text(&b[345..500]));
                p.push(b'/');
            }
            p.extend_from_slice(text(&b[..100]));
            p
        });
        let link = self.link.take().unwrap_or_else(|| text(&b[157..257]).to_vec());
        let size = self.size.take().unwrap_or(size);
        let who = Who {
            uid: self.uid.take().or_else(|| octal(&b[108..116]).map(|v| v as u32)).unwrap_or(0),
            gid: self.gid.take().or_else(|| octal(&b[116..124]).map(|v| v as u32)).unwrap_or(0),
            now: self.mtime.take().or_else(|| i64::try_from(octal(&b[136..148])?).ok()?.checked_mul(1_000_000_000)).unwrap_or(0),
        };
        let perm = octal(&b[100..108]).ok_or(EINVAL)? as u32 & 0o7777;
        let rdev = (octal(&b[329..337]).unwrap_or(0) as u32) << 8 | octal(&b[337..345]).unwrap_or(0) as u32 & 0xff;
        self.entries += 1;
        let has_data = matches!(kind, 0 | b'0' | b'7');
        let file = self.entry(fs, kind, &path, &link, perm, rdev, who)?;
        if size > 0 {
            // (Other kinds have no data, whatever their size says; a hard
            // link's is the file's.)
            if has_data {
                self.state = State::File(file, 0, size);
            } else if !matches!(kind, b'1' | b'2' | b'3' | b'4' | b'5' | b'6') {
                self.state = State::File(None, 0, size);
            }
        }
        Ok(())
    }

    /// Make the entry; the inode its data goes to.
    #[allow(clippy::too_many_arguments)]
    fn entry<P: Page>(&mut self, fs: &mut Fs<P>, kind: u8, path: &[u8], link: &[u8], perm: u32, rdev: u32, who: Who) -> Result<Option<Ino>, Errno> {
        let parts = split(path)?;
        let Some((name, dirs)) = parts.split_last() else {
            // The root itself.
            if kind == b'5' {
                fs.chmod(ROOT, perm, who.now)?;
                fs.chown(ROOT, Some(who.uid), Some(who.gid), who.now)?;
            }
            return Ok(None);
        };
        let mut dir = ROOT;
        for d in dirs {
            dir = match fs.lookup(dir, d) {
                Ok(i) if fs.stat(i)?.is_dir() => i,
                // A link to a directory of a lower layer (/bin -> usr/bin):
                // followed inside the tree.
                Ok(i) if fs.stat(i)?.is_link() => follow(fs, dir, i, 0)?,
                Ok(_) => return Err(ENOTDIR),
                Err(ENOENT) => fs.mkdir(dir, d, 0o755, Who { now: who.now, ..Who::default() })?,
                Err(e) => return Err(e),
            };
        }
        if *name == b".wh..wh..opq" {
            for (n, _, _) in fs.list(dir, None, usize::MAX)? {
                fs.remove_all(dir, &n, who.now)?;
            }
            return Ok(None);
        }
        if let Some(n) = name.strip_prefix(b".wh.") {
            return match fs.remove_all(dir, n, who.now) {
                Ok(()) | Err(ENOENT) => Ok(None),
                Err(e) => Err(e),
            };
        }
        let old = fs.lookup(dir, name).ok();
        if kind == b'5' {
            let i = match old {
                Some(i) if fs.stat(i)?.is_dir() => i,
                // A directory entry over a link to a directory leaves the
                // link (as tar does).
                Some(i) if fs.stat(i)?.is_link() && follow(fs, dir, i, 0).is_ok() => return Ok(None),
                Some(_) => {
                    fs.unlink(dir, name, who.now)?;
                    fs.mkdir(dir, name, perm, who)?
                }
                None => fs.mkdir(dir, name, perm, who)?,
            };
            fs.chown(i, Some(who.uid), Some(who.gid), who.now)?;
            fs.chmod(i, perm, who.now)?;
            fs.utimes(i, None, Some(who.now), who.now)?;
            return Ok(None);
        }
        if kind == b'1' {
            let mut at = ROOT;
            for p in split(link)? {
                at = fs.lookup(at, p)?;
                if fs.stat(at)?.is_link() && fs.stat(at)?.nlink == 0 {
                    return Err(ENOENT);
                }
            }
            if old == Some(at) {
                return Ok(None);
            }
            if old.is_some() {
                fs.remove_all(dir, name, who.now)?;
            }
            fs.link(at, dir, name, who.now)?;
            return Ok(None);
        }
        if old.is_some() {
            fs.remove_all(dir, name, who.now)?;
        }
        let m = match kind {
            0 | b'0' | b'7' => mode::REG,
            b'2' => {
                fs.symlink(dir, name, link, who)?;
                return Ok(None);
            }
            b'3' => mode::CHR,
            b'4' => mode::BLK,
            b'6' => mode::FIFO,
            _ => return Ok(None),
        };
        let i = fs.create(dir, name, m | perm, if m == mode::CHR || m == mode::BLK { rdev } else { 0 }, who)?;
        // (create gives a set-group-ID directory's group.)
        fs.chown(i, Some(who.uid), Some(who.gid), who.now)?;
        fs.chmod(i, perm, who.now)?;
        Ok(Some(i))
    }
}

fn split(p: &[u8]) -> Result<Vec<&[u8]>, Errno> {
    let v: Vec<&[u8]> = p.split(|&b| b == b'/').filter(|c| !c.is_empty() && *c != b".").collect();
    if v.contains(&&b".."[..]) { Err(EINVAL) } else { Ok(v) }
}

/// The directory link `i` (in `dir`) leads to; the root is the tree's.
fn follow<P: Page>(fs: &Fs<P>, dir: Ino, i: Ino, depth: u32) -> Result<Ino, Errno> {
    if depth > 16 {
        return Err(ELOOP);
    }
    let t = fs.readlink(i)?;
    let mut d = if t.first() == Some(&b'/') { ROOT } else { dir };
    for n in t.split(|&b| b == b'/').filter(|c| !c.is_empty()) {
        let x = fs.lookup(d, n)?;
        d = if fs.stat(x)?.is_link() { follow(fs, d, x, depth + 1)? } else { x };
    }
    if fs.stat(d)?.is_dir() { Ok(d) } else { Err(ENOTDIR) }
}
