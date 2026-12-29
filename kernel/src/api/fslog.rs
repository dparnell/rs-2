//! What changed in the file systems, for programs that watch directories
//! (W32KERN's ReadDirectoryChangesW): a log of the last changes with the
//! full paths, kept from the first look at it on.
//!
//! RS2API 732, `Rs2FsChanges(PULONGLONG seq, PVOID buf, ULONG cb, PULONG
//! pcb, ULONG ms)`: the changes after number `*seq`, waiting up to `ms` for
//! one; `*seq` becomes the last one given. All ones for `*seq`: from now
//! on. An entry is a USHORT with what happened (Windows' FILE_ACTION_*: 1
//! made, 2 deleted, 3 changed, 4 renamed from, 5 renamed to), a USHORT with
//! the path's length in characters and the path in UTF-16. An entry 0
//! without a path: changes were missed.
//!
//! What is here is what this system's programs do. Changes a server or
//! QEMU's host makes to its files are not.

use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use super::{err, Ctx};
use crate::fs::FullPath;
use crate::sync::SpinLock;
use crate::task::WaitQueue;

pub const ADDED: u16 = 1;
pub const REMOVED: u16 = 2;
pub const MODIFIED: u16 = 3;
pub const OLD_NAME: u16 = 4;
pub const NEW_NAME: u16 = 5;

/// How many changes are kept.
const KEEP: usize = 4096;

struct Log {
    /// The number of the newest entry.
    last: u64,
    /// The number of the newest entry somebody was given.
    given: u64,
    entries: VecDeque<(u16, String)>,
}

static LOG: SpinLock<Log> = SpinLock::new(Log { last: 0, given: 0, entries: VecDeque::new() });
static ON: AtomicBool = AtomicBool::new(false);
static WAIT: WaitQueue = WaitQueue::new();

pub fn note(what: u16, p: &FullPath) {
    if ON.load(Ordering::Relaxed) {
        push(&[(what, p)]);
    }
}

/// A new name in the same directory; a move to another one is a file gone
/// here and made there, as Windows tells it.
pub fn renamed(from: &FullPath, to: &FullPath) {
    if ON.load(Ordering::Relaxed) {
        let dir = |p: &FullPath| p.parts.iter().take(p.parts.len().saturating_sub(1)).map(|s| s.to_uppercase()).collect::<Vec<_>>();
        let same = from.drive == to.drive && dir(from) == dir(to);
        push(&if same { [(OLD_NAME, from), (NEW_NAME, to)] } else { [(REMOVED, from), (ADDED, to)] });
    }
}

fn push(l: &[(u16, &FullPath)]) {
    let new: Vec<(u16, String)> = l.iter().map(|(w, p)| (*w, p.display())).collect();
    let mut old = Vec::new();
    {
        let mut g = LOG.lock();
        for e in new {
            // (A file written piece by piece: once until it is read.)
            if e.0 == MODIFIED && g.given < g.last && g.entries.back() == Some(&e) {
                continue;
            }
            g.last += 1;
            g.entries.push_back(e);
            if g.entries.len() > KEEP {
                old.push(g.entries.pop_front());
            }
        }
    }
    drop(old);
    WAIT.wake_all();
}

pub fn rs2_fs_changes(c: &mut Ctx) -> u32 {
    let (pseq, buf, cb, pcb, ms) = (c.uptr(0), c.uptr(1), c.arg(2) as usize, c.uptr(3), c.arg(4));
    let mut b = [0u8; 8];
    if !c.uread(pseq, &mut b) {
        return err::INVALID_ADDRESS;
    }
    let mut seq = u64::from_le_bytes(b);
    ON.store(true, Ordering::Relaxed);
    if seq == u64::MAX {
        let mut g = LOG.lock();
        g.given = g.last;
        let last = g.last;
        drop(g);
        return if c.uwrite(pseq, &last.to_le_bytes()) && c.uwrite_u32(pcb, 0) { 0 } else { err::INVALID_ADDRESS };
    }
    let deadline = (ms != u32::MAX).then(|| crate::irq::ticks() + (ms as u64 * crate::irq::HZ).div_ceil(1000));
    WAIT.wait_until(deadline, || LOG.lock().last > seq);
    let mut out: Vec<u8> = Vec::new();
    {
        // (Room for them first: nothing is allocated with the lock held.)
        if out.try_reserve_exact(cb.min(0x2_0000)).is_err() {
            return err::NOT_ENOUGH_MEMORY;
        }
        let room = out.capacity().min(cb);
        let mut g = LOG.lock();
        let first = g.last - g.entries.len() as u64 + 1;
        if seq + 1 < first && g.last > seq {
            if room < 4 {
                return err::BUFFER_OVERFLOW;
            }
            out.extend_from_slice(&[0; 4]);
            seq = first - 1;
        }
        while seq < g.last {
            let (what, path) = &g.entries[(seq + 1 - first) as usize];
            let n = path.encode_utf16().count();
            if out.len() + 4 + n * 2 > room {
                break;
            }
            out.extend_from_slice(&what.to_le_bytes());
            out.extend_from_slice(&(n as u16).to_le_bytes());
            for u in path.encode_utf16() {
                out.extend_from_slice(&u.to_le_bytes());
            }
            seq += 1;
        }
        g.given = g.given.max(seq);
    }
    if out.is_empty() && (c.thread.exit_requested() || c.thread.interrupted()) {
        return err::INTERRUPT;
    }
    if (!out.is_empty() && !c.uwrite(buf, &out)) || !c.uwrite(pseq, &seq.to_le_bytes()) || !c.uwrite_u32(pcb, out.len() as u32) {
        return err::INVALID_ADDRESS;
    }
    0
}
