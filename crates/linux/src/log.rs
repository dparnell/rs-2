//! The changes of a file system as records, for one that outlasts the
//! machine's memory: what [`Fs::drain`] gives is appended to a file, and
//! [`Fs::replay`] makes the same file system of it again. Inodes keep their
//! numbers; the counts of names are not in the records but made again at
//! the end ([`Fs::settled`]), where files without a name go.
//!
//! What programs write through shared mappings passes nobody by: pages they
//! can write are "loose", and compared with a sum of what was logged last.
//!
//! In the file the records are in frames ([`frame`]) with a sum over the
//! file's own number and the place, so that neither the torn end of the last
//! one nor what an older file left on the disk is taken for one.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use crate::errno::*;
use crate::fs::*;

#[derive(Default)]
pub struct Log {
    pub buf: Vec<u8>,
    /// Bytes logged since the start.
    pub total: u64,
    /// Pages that programs may write without telling, and the sum of what
    /// was last logged of each.
    pub loose: BTreeMap<(Ino, u64), u64>,
}

pub enum Rec<'a> {
    Inode { st: &'a Stat, link: &'a [u8] },
    Enter { dir: Ino, name: &'a [u8], ino: Ino, now: i64 },
    Leave { dir: Ino, name: &'a [u8], now: i64 },
    Data { ino: Ino, off: u64, data: &'a [u8], now: i64 },
    Attr { st: &'a Stat },
    Size { ino: Ino, size: u64, now: i64 },
    Punch { ino: Ino, off: u64, len: u64, now: i64 },
    Gone { ino: Ino },
}

impl Rec<'_> {
    pub fn put(&self, b: &mut Vec<u8>) {
        fn w(b: &mut Vec<u8>, kind: u8, v: &[u64], tail: &[u8]) {
            b.push(kind);
            v.iter().for_each(|v| b.extend_from_slice(&v.to_le_bytes()));
            b.extend_from_slice(&(tail.len() as u32).to_le_bytes());
            b.extend_from_slice(tail);
        }
        let owner = |s: &Stat| s.uid as u64 | (s.gid as u64) << 32;
        match *self {
            Rec::Inode { st, link } => w(b, 1, &[st.ino, st.mode as u64 | (st.rdev as u64) << 32, owner(st), st.mtime as u64], link),
            Rec::Enter { dir, name, ino, now } => w(b, 2, &[dir, ino, now as u64], name),
            Rec::Leave { dir, name, now } => w(b, 3, &[dir, now as u64], name),
            Rec::Data { ino, off, data, now } => w(b, 4, &[ino, off, now as u64], data),
            Rec::Attr { st } => w(b, 5, &[st.ino, st.mode as u64, owner(st), st.atime as u64, st.mtime as u64, st.ctime as u64], &[]),
            Rec::Size { ino, size, now } => w(b, 6, &[ino, size, now as u64], &[]),
            Rec::Punch { ino, off, len, now } => w(b, 7, &[ino, off, len, now as u64], &[]),
            Rec::Gone { ino } => w(b, 8, &[ino], &[]),
        }
    }
}

/// How many numbers each kind of record has.
const WORDS: [usize; 9] = [0, 4, 3, 2, 3, 6, 3, 4, 1];

/// A sum of 64 bits (against accidents, not against people).
pub fn sum(seed: u64, d: &[u8]) -> u64 {
    const K: u64 = 0x9e37_79b9_7f4a_7c15;
    let mix = |h: u64, v: u64| {
        let h = (h ^ v).wrapping_mul(K);
        h ^ h >> 29
    };
    let mut h = mix(seed ^ K, d.len() as u64);
    let mut c = d.chunks_exact(8);
    for w in &mut c {
        h = mix(h, u64::from_le_bytes(w.try_into().unwrap()));
    }
    let mut last = [0u8; 8];
    last[..c.remainder().len()].copy_from_slice(c.remainder());
    mix(mix(h, u64::from_le_bytes(last)), K)
}

pub const FRAME_HEAD: usize = 16;
pub const FRAME_MAX: usize = 64 << 20;
const MAGIC: u32 = u32::from_le_bytes(*b"VOLF");

/// `data` as a frame for the place `at` of the file with the number `id`.
pub fn frame(id: u64, at: u64, data: &[u8], out: &mut Vec<u8>) {
    out.extend_from_slice(&MAGIC.to_le_bytes());
    out.extend_from_slice(&(data.len() as u32).to_le_bytes());
    out.extend_from_slice(&sum(id ^ at.rotate_left(32), data).to_le_bytes());
    out.extend_from_slice(data);
}

/// The length of the data whose frame starts with `head`.
pub fn frame_len(head: &[u8; FRAME_HEAD]) -> Option<usize> {
    let w = |o: usize| u32::from_le_bytes(head[o..o + 4].try_into().unwrap());
    (w(0) == MAGIC && w(4) as usize <= FRAME_MAX).then_some(w(4) as usize)
}

pub fn frame_whole(id: u64, at: u64, head: &[u8; FRAME_HEAD], data: &[u8]) -> bool {
    u64::from_le_bytes(head[8..].try_into().unwrap()) == sum(id ^ at.rotate_left(32), data)
}

impl<P: Page> Fs<P> {
    /// From here on, what changes is logged.
    pub fn start_log(&mut self) {
        self.log = Some(Log::default());
    }

    /// Bytes that wait to be drained.
    pub fn log_waiting(&self) -> usize {
        self.log.as_ref().map_or(0, |l| l.buf.len())
    }

    pub fn has_loose(&self) -> bool {
        self.log.as_ref().is_some_and(|l| !l.loose.is_empty())
    }

    /// Log what programs changed through mappings (of one file, or all).
    /// The bytes logged since the start.
    pub fn log_loose(&mut self, only: Option<Ino>, now: i64) -> u64 {
        let Some(l) = &self.log else { return 0 };
        let range = only.map_or((0, 0)..=(u64::MAX, u64::MAX), |i| (i, 0)..=(i, u64::MAX));
        let all: Vec<((Ino, u64), u64)> = l.loose.range(range).map(|(&k, &v)| (k, v)).collect();
        for (k, old) in all {
            let page = self.page_at(k.0, k.1);
            let Some((page, size)) = page else {
                self.log.as_mut().unwrap().loose.remove(&k);
                continue;
            };
            // (Asked first: a page nobody maps does not change after.)
            let free = page.sole();
            let mut b = [0u8; PAGE as usize];
            page.read(0, &mut b);
            let new = sum(0, &b);
            let off = k.1 * PAGE;
            if new != old {
                let n = PAGE.min(size.saturating_sub(off)) as usize;
                if n > 0 {
                    self.touched(k.0, now);
                    self.record(Rec::Data { ino: k.0, off, data: &b[..n], now });
                }
            }
            let l = &mut self.log.as_mut().unwrap().loose;
            if free { l.remove(&k) } else { l.insert(k, new) };
        }
        self.log.as_ref().unwrap().total
    }

    /// What has been logged since the last time, and the bytes logged since
    /// the start.
    pub fn drain(&mut self) -> (Vec<u8>, u64) {
        self.log.as_mut().map_or((Vec::new(), 0), |l| (core::mem::take(&mut l.buf), l.total))
    }

    /// Do what records say.
    pub fn replay(&mut self, mut b: &[u8]) -> Result<(), Errno> {
        while let Some(&kind) = b.first() {
            let n = *WORDS.get(kind as usize).filter(|n| **n > 0).ok_or(EPROTO)?;
            let head = 1 + n * 8 + 4;
            let h = b.get(..head).ok_or(EPROTO)?;
            let v = |i: usize| u64::from_le_bytes(h[1 + i * 8..9 + i * 8].try_into().unwrap());
            let len = u32::from_le_bytes(h[head - 4..].try_into().unwrap()) as usize;
            let tail = b.get(head..head + len).ok_or(EPROTO)?;
            b = &b[head + len..];
            let now = v(n - 1) as i64;
            let owner = |w: u64| (w as u32, (w >> 32) as u32);
            match kind {
                1 => {
                    let (uid, gid) = owner(v(2));
                    let st = Stat { ino: v(0), mode: v(1) as u32, rdev: (v(1) >> 32) as u32, uid, gid, atime: now, mtime: now, ctime: now, ..Stat::default() };
                    self.raw_inode(st, tail)?;
                }
                2 => self.raw_enter(v(0), tail, v(1), now)?,
                3 => self.raw_leave(v(0), tail, now)?,
                4 => {
                    if self.write(v(0), v(1), tail, now)? < tail.len() {
                        return Err(ENOSPC);
                    }
                }
                5 => {
                    let (uid, gid) = owner(v(2));
                    self.raw_attr(Stat { ino: v(0), mode: v(1) as u32, uid, gid, atime: v(3) as i64, mtime: v(4) as i64, ctime: v(5) as i64, ..Stat::default() })?;
                }
                6 => self.truncate(v(0), v(1), now)?,
                7 => self.punch(v(0), v(1), v(2), now)?,
                _ => self.raw_gone(v(0)),
            }
        }
        Ok(())
    }

    /// The whole file system as records, in pieces of about `piece` bytes.
    pub fn dump(&self, piece: usize, sink: &mut dyn FnMut(&[u8]) -> Result<(), Errno>) -> Result<(), Errno> {
        let mut b = Vec::new();
        let mut page = [0u8; PAGE as usize];
        for st in self.stats() {
            if st.ino != ROOT {
                let link = if st.is_link() { self.readlink(st.ino)? } else { Vec::new() };
                Rec::Inode { st: &st, link: &link }.put(&mut b);
            }
            if st.is_file() {
                for i in self.page_numbers(st.ino) {
                    let n = self.read(st.ino, i * PAGE, &mut page)?;
                    if n > 0 {
                        Rec::Data { ino: st.ino, off: i * PAGE, data: &page[..n], now: st.mtime }.put(&mut b);
                    }
                    if b.len() >= piece {
                        sink(&b)?;
                        b.clear();
                    }
                }
                Rec::Size { ino: st.ino, size: st.size, now: st.mtime }.put(&mut b);
            }
        }
        for st in self.stats().filter(|s| s.is_dir()) {
            for (name, ino, _) in self.list(st.ino, None, usize::MAX)? {
                Rec::Enter { dir: st.ino, name: &name, ino, now: st.mtime }.put(&mut b);
            }
            if b.len() >= piece {
                sink(&b)?;
                b.clear();
            }
        }
        self.stats().for_each(|st| Rec::Attr { st: &st }.put(&mut b));
        if b.is_empty() { Ok(()) } else { sink(&b) }
    }
}
