//! The changes of a file system as records, for one that is to be found on
//! its disk again: what a batch ([`Fs::collect`]) says is appended to a
//! file, and [`Fs::replay`] makes the same file system of it. The records
//! say where data is, they do not hold it. Inodes keep their numbers; the
//! counts of names are not in the records but made again at the end
//! ([`Fs::settled`]), where files without a name go.
//!
//! What programs write through shared mappings passes nobody by: pages they
//! can write are "loose", and compared with a sum of what they were last.
//!
//! In the file the records are in frames ([`frame`]) with a sum over the
//! file's own number and the place, so that neither the torn end of the last
//! one nor what an older file left on the disk is taken for one. The data
//! the last frame speaks of may not have arrived either: its records have
//! sums of it ([`written`]).

use alloc::vec::Vec;

use crate::disk::{BASE, BLOCKS, NONE};
use crate::errno::*;
use crate::fs::*;

pub enum Rec<'a> {
    Inode { st: &'a Stat, link: &'a [u8] },
    Enter { dir: Ino, name: &'a [u8], ino: Ino, now: i64 },
    Leave { dir: Ino, name: &'a [u8], now: i64 },
    /// Pages that were written to blocks in a row, with a sum of each.
    Pages { ino: Ino, index: u64, block: u32, sums: &'a [u8] },
    /// Pages in blocks in a row since before this log (or of the disk below).
    Run { ino: Ino, index: u64, block: u32, n: u32 },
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
            Rec::Pages { ino, index, block, sums } => w(b, 4, &[ino, index, block as u64], sums),
            Rec::Run { ino, index, block, n } => w(b, 9, &[ino, index, block as u64, n as u64], &[]),
            Rec::Attr { st } => w(b, 5, &[st.ino, st.mode as u64, owner(st), st.atime as u64, st.mtime as u64, st.ctime as u64], &[]),
            Rec::Size { ino, size, now } => w(b, 6, &[ino, size, now as u64], &[]),
            Rec::Punch { ino, off, len, now } => w(b, 7, &[ino, off, len, now as u64], &[]),
            Rec::Gone { ino } => w(b, 8, &[ino], &[]),
        }
    }
}

/// How many numbers each kind of record has.
const WORDS: [usize; 10] = [0, 4, 3, 2, 3, 6, 3, 4, 1, 4];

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

/// The next record: its kind, numbers, bytes.
fn next<'a>(b: &mut &'a [u8]) -> Result<Option<(u8, [u64; 6], &'a [u8])>, Errno> {
    let Some(&kind) = b.first() else { return Ok(None) };
    let n = *WORDS.get(kind as usize).filter(|n| **n > 0).ok_or(EPROTO)?;
    let head = 1 + n * 8 + 4;
    let h = b.get(..head).ok_or(EPROTO)?;
    let mut v = [0; 6];
    v.iter_mut().zip(h[1..].chunks_exact(8)).take(n).for_each(|(v, c)| *v = u64::from_le_bytes(c.try_into().unwrap()));
    let len = u32::from_le_bytes(h[head - 4..].try_into().unwrap()) as usize;
    let tail = b.get(head..).and_then(|t| t.get(..len)).ok_or(EPROTO)?;
    *b = &b[head + len..];
    Ok(Some((kind, v, tail)))
}

fn block(v: u64) -> Result<u32, Errno> {
    u32::try_from(v).ok().filter(|b| *b <= BLOCKS).ok_or(EPROTO)
}

/// The blocks that were written with a frame, and the sums of what they
/// should have.
pub fn written(mut b: &[u8]) -> Result<Vec<(u32, u64)>, Errno> {
    let mut r = Vec::new();
    while let Some((kind, v, tail)) = next(&mut b)? {
        if kind == 4 {
            let first = block(v[2])?;
            r.extend(tail.chunks_exact(8).zip(first..).map(|(s, b)| (b, u64::from_le_bytes(s.try_into().unwrap()))));
        }
    }
    Ok(r)
}

impl<P: Page> Fs<P> {
    /// From here on, what changes is logged.
    pub fn start_log(&mut self) {
        self.log = Some(Vec::new());
    }

    /// Find what programs changed through mappings (of one file, or all).
    pub(crate) fn log_loose(&mut self, only: Option<Ino>, now: i64) {
        let Some(l) = &self.disk else { return };
        let range = only.map_or((0, 0)..=(u64::MAX, u64::MAX), |i| (i, 0)..=(i, u64::MAX));
        let all: Vec<((Ino, u64), u64)> = l.loose.range(range).map(|(&k, &v)| (k, v)).collect();
        for (k, old) in all {
            let page = self.slot_mut(k.0, k.1).and_then(|s| s.page.clone());
            let Some(page) = page else {
                self.disk.as_mut().unwrap().loose.remove(&k);
                continue;
            };
            // (Asked first: a page nobody maps does not change after. Two
            // have it, the file and this.)
            let free = page.users() <= 2;
            let mut b = [0u8; PAGE as usize];
            page.read(0, &mut b);
            let new = sum(0, &b);
            if new != old {
                self.touched(k.0, now);
                if let Some(d) = &mut self.disk {
                    d.changed(k.0, k.1);
                }
            }
            let l = &mut self.disk.as_mut().unwrap().loose;
            if free { l.remove(&k) } else { l.insert(k, new) };
        }
    }

    pub(crate) fn drain(&mut self) -> Vec<u8> {
        self.log.as_mut().map_or(Vec::new(), core::mem::take)
    }

    /// Do what records say, of a disk with this many blocks.
    pub fn replay(&mut self, mut b: &[u8], blocks: u32) -> Result<(), Errno> {
        while let Some((kind, v, tail)) = next(&mut b)? {
            let n = WORDS[kind as usize];
            let v = |i: usize| v[i];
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
                4 => self.raw_pages(v(0), v(1), block(v(2))?, (tail.len() / 8) as u32, blocks)?,
                9 => self.raw_pages(v(0), v(1), block(v(2) & !(BASE as u64))? | v(2) as u32 & BASE, block(v(3))?, blocks)?,
                5 => {
                    let (uid, gid) = owner(v(2));
                    self.raw_attr(Stat { ino: v(0), mode: v(1) as u32, uid, gid, atime: v(3) as i64, mtime: v(4) as i64, ctime: v(5) as i64, ..Stat::default() })?;
                }
                6 => self.raw_size(v(0), v(1), now)?,
                7 => self.raw_punch(v(0), v(1), v(2), now)?,
                _ => self.raw_gone(v(0)),
            }
        }
        Ok(())
    }

    /// The whole file system as records, in pieces of about `piece` bytes:
    /// the start of a new log, for right after a [`Fs::collect`] of
    /// everything (whose pages it takes for written).
    pub fn dump(&self, piece: usize) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        let mut b = Vec::new();
        let mut full = |b: &mut Vec<u8>| {
            if b.len() >= piece {
                out.push(core::mem::take(b));
            }
        };
        for st in self.stats() {
            if st.ino != ROOT {
                let link = if st.is_link() { self.readlink(st.ino).unwrap_or_default() } else { Vec::new() };
                Rec::Inode { st: &st, link: &link }.put(&mut b);
            }
            if let Some(p) = self.pages_of(st.ino) {
                // (page, block, how many)
                let mut run: Option<(u64, u32, u32)> = None;
                let put = |b: &mut Vec<u8>, r: Option<(u64, u32, u32)>| {
                    if let Some((index, block, n)) = r {
                        Rec::Run { ino: st.ino, index, block, n }.put(b);
                    }
                };
                for (&i, s) in p.iter().filter(|(_, s)| s.at != NONE) {
                    match &mut run {
                        Some((a, at, n)) if *a + *n as u64 == i && *at + *n == s.at => *n += 1,
                        _ => {
                            put(&mut b, run.replace((i, s.at, 1)));
                            full(&mut b);
                        }
                    }
                }
                put(&mut b, run);
                Rec::Size { ino: st.ino, size: st.size, now: st.mtime }.put(&mut b);
            }
            full(&mut b);
        }
        for st in self.stats().filter(|s| s.is_dir()) {
            for (name, ino, _) in self.list(st.ino, None, usize::MAX).unwrap_or_default() {
                Rec::Enter { dir: st.ino, name: &name, ino, now: st.mtime }.put(&mut b);
            }
            full(&mut b);
        }
        for st in self.stats() {
            Rec::Attr { st: &st }.put(&mut b);
            full(&mut b);
        }
        if !b.is_empty() {
            out.push(b);
        }
        out
    }
}
