//! ReadDirectoryChangesW: what changes in a directory (Java's
//! WatchService, IntelliJ's fsnotifier).
//!
//! The kernel logs every change this system's programs make
//! (Rs2FsChanges, kernel/src/api/fslog.rs). A thread reads the log and
//! gives each change to the directory handles it is for; one that nobody
//! is waiting for is kept until the next call, as on Windows.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::handles::{self, Obj};
use crate::text::to_wide;
use crate::{err, fail, Global, FALSE, TRUE};

unsafe extern "C" {
    #[link_name = "RS2API.732"]
    fn Rs2FsChanges(seq: *mut u64, buf: *mut u8, cb: u32, got: *mut u32, ms: u32) -> u32;
}

const MODIFIED: u16 = 3;
const OPERATION_ABORTED: u32 = 995;
/// ERROR_NOTIFY_ENUM_DIR: more changed than there was room for.
const NOTIFY_ENUM_DIR: u32 = 1022;
/// What a handle keeps for the next call.
const KEEP: usize = 4096;

struct Pending {
    buf: usize,
    size: u32,
    ov: usize,
    /// The completion routine (0: none) and the thread it runs in.
    done: usize,
    tid: u32,
}

struct Watch {
    h: u32,
    /// The directory with a backslash after it, in capitals.
    dir: Vec<u16>,
    subtree: bool,
    filter: u32,
    found: Vec<(u16, Vec<u16>)>,
    missed: bool,
    pending: Vec<Pending>,
}

static WATCHES: Global<Vec<Watch>> = Global::new(Vec::new());
static STARTED: AtomicBool = AtomicBool::new(false);

fn upper(v: &[u16]) -> Vec<u16> {
    v.iter().map(|&c| char::from_u32(c as u32).map_or(c, |x| { let mut u = x.to_uppercase(); match (u.next(), u.next()) { (Some(y), None) if (y as u32) < 0x1_0000 => y as u16, _ => c } })).collect()
}

/// What stands for the directory handle `h` in the ports' table of files
/// (OS/2 file handles are small).
pub fn port_key(h: u32) -> Option<u32> {
    matches!(handles::get(h), Some(Obj::Dir(_))).then_some(h | 0x4000_0000)
}

/// FILE_NOTIFY_INFORMATION for each change: the bytes, or None when they
/// do not fit.
fn lay_out(l: &[(u16, Vec<u16>)], size: usize) -> Option<Vec<u8>> {
    let mut b: Vec<u8> = Vec::new();
    let mut last = None;
    for (what, name) in l {
        b.resize(b.len().next_multiple_of(4), 0);
        let at = b.len();
        if let Some(p) = last {
            let p: usize = p;
            b[p..p + 4].copy_from_slice(&((at - p) as u32).to_le_bytes());
        }
        last = Some(at);
        b.extend_from_slice(&0u32.to_le_bytes());
        b.extend_from_slice(&(*what as u32).to_le_bytes());
        b.extend_from_slice(&(name.len() as u32 * 2).to_le_bytes());
        b.extend(name.iter().flat_map(|c| c.to_le_bytes()));
        if b.len() > size {
            return None;
        }
    }
    Some(b)
}

/// A request that has an answer: it, the bytes and the error.
fn answer(w: &mut Watch) -> Option<(Pending, Vec<u8>, u32)> {
    if w.pending.is_empty() || w.found.is_empty() && !w.missed {
        return None;
    }
    let p = w.pending.remove(0);
    let l = core::mem::take(&mut w.found);
    let missed = core::mem::take(&mut w.missed);
    // (Nothing written and no error is how Windows says that changes
    // were missed.)
    let b = if missed { None } else { lay_out(&l, p.size as usize) };
    Some((p, b.unwrap_or_default(), 0))
}

fn finish(h: u32, p: &Pending, b: &[u8], rc: u32) {
    unsafe {
        core::ptr::copy_nonoverlapping(b.as_ptr(), p.buf as *mut u8, b.len());
        if p.done == 0 {
            crate::file::overlapped_done(h | 0x4000_0000, p.ov, rc, b.len() as u32);
            return;
        }
        // (hEvent is the caller's own then.)
        let ov = p.ov as *mut usize;
        ov.add(1).write(b.len());
        ov.write_volatile(crate::overlapped::status_of(rc));
        crate::sync::queue_completion_for(p.tid, p.done, rc, b.len() as u32, p.ov);
    }
}

fn give(what: u16, path: &[u16]) {
    let up = upper(path);
    WATCHES.with(|v| {
        for w in v.iter_mut() {
            if what == 0 {
                w.missed = true;
                continue;
            }
            // FILE_NAME | DIR_NAME, or ATTRIBUTES to SECURITY.
            if w.filter & if what == MODIFIED { 0x1fc } else { 3 } == 0 || !up.starts_with(&w.dir) || up.len() == w.dir.len() {
                continue;
            }
            let rest = &path[w.dir.len()..];
            if !w.subtree && rest.contains(&(b'\\' as u16)) {
                continue;
            }
            if w.found.len() >= KEEP {
                w.found.clear();
                w.missed = true;
            }
            if !w.missed && w.found.last().is_none_or(|(k, n)| *k != what || n != rest) {
                w.found.push((what, rest.to_vec()));
            }
        }
    });
}

fn answer_all() {
    while let Some((h, (p, b, rc))) = WATCHES.with(|v| v.iter_mut().find_map(|w| answer(w).map(|a| (w.h, a)))) {
        finish(h, &p, &b, rc);
    }
}

extern "C" fn rs2_w32_dir_watcher(_: u32) {
    let mut buf = alloc::vec![0u8; 0x1_0000];
    let (mut seq, mut got) = (u64::MAX, 0u32);
    unsafe { Rs2FsChanges(&mut seq, buf.as_mut_ptr(), 0, &mut got, 0) };
    STARTED.store(true, Ordering::Release);
    loop {
        got = 0;
        if unsafe { Rs2FsChanges(&mut seq, buf.as_mut_ptr(), buf.len() as u32, &mut got, u32::MAX) } != 0 {
            unsafe { os2::DosSleep(100) };
            continue;
        }
        let b = &buf[..got as usize];
        let mut at = 0;
        while at + 4 <= b.len() {
            let what = u16::from_le_bytes([b[at], b[at + 1]]);
            let n = u16::from_le_bytes([b[at + 2], b[at + 3]]) as usize * 2;
            let path: Vec<u16> = b[at + 4..at + 4 + n].chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            give(what, &path);
            at += 4 + n;
        }
        answer_all();
    }
}

fn start() {
    static ONCE: AtomicBool = AtomicBool::new(false);
    if !ONCE.swap(true, Ordering::AcqRel) {
        let mut t = 0u32;
        let entry: os2::ThreadFn = unsafe { core::mem::transmute(rs2_w32_dir_watcher as *const ()) };
        unsafe { os2::DosCreateThread(&mut t, entry, 0, 2, 0x2_0000) };
    }
    // (Changes made after the call returns must be seen.)
    while !STARTED.load(Ordering::Acquire) {
        unsafe { os2::DosSleep(1) };
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ReadDirectoryChangesW(h: u32, buf: usize, size: u32, subtree: i32, filter: u32, got: *mut u32, ov: usize, done: usize) -> i32 {
    let Some(Obj::Dir(dir)) = handles::get(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    if buf == 0 || filter & 0x1ff == 0 {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    start();
    let tid = crate::sync::GetCurrentThreadId();
    WATCHES.with(|v| {
        if !v.iter().any(|w| w.h == h) {
            let mut d = upper(&to_wide(&dir));
            if d.last() != Some(&(b'\\' as u16)) {
                d.push(b'\\' as u16);
            }
            // (These two are the first call's.)
            v.push(Watch { h, dir: d, subtree: subtree != 0, filter, found: Vec::new(), missed: false, pending: Vec::new() });
        }
    });
    if ov != 0 {
        unsafe { (ov as *mut usize).write_volatile(0x103) };
        let ev = unsafe { (ov as *const usize).add(crate::file::OV_EVENT).read() } as u32 & !1;
        if ev != 0 && done == 0 {
            crate::sync::ResetEvent(ev);
        }
        WATCHES.with(|v| v.iter_mut().filter(|w| w.h == h).for_each(|w| w.pending.push(Pending { buf, size, ov, done, tid })));
        answer_all();
        return TRUE;
    }
    loop {
        let r = WATCHES.with(|v| {
            let w = v.iter_mut().find(|w| w.h == h)?;
            w.pending.insert(0, Pending { buf, size, ov: 0, done: 0, tid });
            let a = answer(w);
            if a.is_none() {
                w.pending.remove(0);
            }
            Some(a)
        });
        match r {
            None => return fail(OPERATION_ABORTED, FALSE),
            Some(Some((_, b, _))) => {
                unsafe {
                    core::ptr::copy_nonoverlapping(b.as_ptr(), buf as *mut u8, b.len());
                    if !got.is_null() {
                        *got = b.len() as u32;
                    }
                }
                return if b.is_empty() { fail(NOTIFY_ENUM_DIR, FALSE) } else { TRUE };
            }
            Some(None) => unsafe {
                os2::DosSleep(50);
            },
        }
    }
}

/// CancelIo(Ex): the requests of a directory handle (one, with `ov`).
/// False: it has none.
pub fn cancel(h: u32, ov: usize) -> bool {
    let gone: Vec<Pending> = WATCHES.with(|v| {
        let Some(w) = v.iter_mut().find(|w| w.h == h) else { return Vec::new() };
        let (gone, stay) = core::mem::take(&mut w.pending).into_iter().partition(|p| ov == 0 || p.ov == ov);
        w.pending = stay;
        gone
    });
    for p in &gone {
        finish(h, p, &[], OPERATION_ABORTED);
    }
    !gone.is_empty()
}

pub fn closed(h: u32) {
    if !STARTED.load(Ordering::Relaxed) {
        return;
    }
    cancel(h, 0);
    let was = WATCHES.with(|v| {
        let n = v.len();
        v.retain(|w| w.h != h);
        n != v.len()
    });
    if was {
        crate::pool::file_closed(h | 0x4000_0000);
    }
}
