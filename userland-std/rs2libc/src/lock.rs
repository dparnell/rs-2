//! Record locks: fcntl's F_SETLK, F_SETLKW and F_GETLK (SQLite uses them),
//! on DosSetFileLocksL.
//!
//! As POSIX has it, locks are the process's, whichever handle took them;
//! a new one replaces what it covers of the old, which may be split; and
//! closing any handle of the file lets go of all. OS/2 unlocks only exactly
//! what was locked, by the handle that locked it, so this keeps a list.
//!
//! Differences: OS/2 also keeps other processes from reading and writing
//! what is locked, changing a lock lets go of the old one for a moment, and
//! F_GETLK does not know who holds a lock (l_pid is 0).

use alloc::vec::Vec;
use core::ffi::c_int;

use crate::errno::{fail, fail_os2};
use crate::spin::SpinLock;
use crate::sys::{APIRET, DosSetFileLocksL, DosSleep};

#[derive(Clone, Copy, PartialEq)]
struct Held {
    /// The file: st_dev and st_ino.
    file: (u64, u64),
    h: u32,
    /// The first byte, and the one after the last.
    start: i64,
    end: i64,
    shared: bool,
}

static HELD: SpinLock<Vec<Held>> = SpinLock::new(Vec::new());

fn range(l: &Held) -> [i64; 2] {
    [l.start, l.end - l.start]
}

fn lock(l: &Held) -> APIRET {
    unsafe { DosSetFileLocksL(l.h, &[0, 0], &range(l), 0, l.shared as u32) }
}

fn unlock(l: &Held) {
    unsafe { DosSetFileLocksL(l.h, &range(l), &[0, 0], 0, 0) };
}

/// Make [new.start, new.end) the process's as `new` says, or nobody's.
/// What cannot be had leaves all as it was.
fn set(held: &mut Vec<Held>, new: Held, locked: bool) -> APIRET {
    let overlaps = |l: &Held| l.file == new.file && l.start < new.end && new.start < l.end;
    if locked && held.iter().any(|l| overlaps(l) && l.shared == new.shared && l.start <= new.start && l.end >= new.end) {
        return 0;
    }
    let old: Vec<Held> = held.iter().copied().filter(overlaps).collect();
    old.iter().for_each(unlock);
    if locked {
        let rc = lock(&new);
        if rc != 0 {
            held.retain(|l| !overlaps(l) || lock(l) == 0);
            return rc;
        }
    }
    held.retain(|l| !overlaps(l));
    if locked {
        held.push(new);
    }
    for l in old {
        let parts = [Held { end: new.start, ..l }, Held { start: new.end, ..l }];
        held.extend(parts.into_iter().filter(|p| p.start < p.end && lock(p) == 0));
    }
    0
}

fn conflict(rc: APIRET) -> bool {
    matches!(rc, 33 | 36 | 95 | 232 | 640)
}

pub unsafe fn fcntl(fd: c_int, h: u32, cmd: c_int, f: *mut libc::flock) -> c_int {
    let mut st: libc::stat64 = unsafe { core::mem::zeroed() };
    if unsafe { crate::file::fstat64(fd, &mut st) } != 0 {
        return -1;
    }
    let f = unsafe { &mut *f };
    let base = match f.l_whence as c_int {
        libc::SEEK_SET => 0,
        libc::SEEK_CUR => unsafe { crate::file::lseek64(fd, 0, libc::SEEK_CUR) },
        libc::SEEK_END => st.st_size,
        _ => return fail(libc::EINVAL),
    };
    let Some(mut start) = base.checked_add(f.l_start) else { return fail(libc::EOVERFLOW) };
    let mut end = match f.l_len {
        0 => i64::MAX,
        n => match start.checked_add(n) {
            Some(e) => e,
            None => return fail(libc::EOVERFLOW),
        },
    };
    if end < start {
        (start, end) = (end, start);
    }
    if start < 0 {
        return fail(libc::EINVAL);
    }
    let kind = f.l_type as c_int;
    if ![libc::F_RDLCK, libc::F_WRLCK, libc::F_UNLCK].contains(&kind) {
        return fail(libc::EINVAL);
    }
    let new = Held { file: (st.st_dev, st.st_ino), h, start, end, shared: kind == libc::F_RDLCK };
    if cmd == libc::F_GETLK {
        let mut held = HELD.lock();
        let before = held.clone();
        // Ours do not count: let go of them, try, and take them again.
        let mine: Vec<Held> = before.iter().copied().filter(|l| l.file == new.file).collect();
        mine.iter().for_each(unlock);
        let try_it = |shared| {
            let l = Held { shared, ..new };
            let free = lock(&l) == 0;
            if free {
                unlock(&l);
            }
            free
        };
        f.l_type = if kind == libc::F_UNLCK || try_it(new.shared) {
            libc::F_UNLCK
        } else if !new.shared && try_it(true) {
            libc::F_RDLCK
        } else {
            libc::F_WRLCK
        } as _;
        held.retain(|l| l.file != new.file || lock(l) == 0);
        f.l_pid = 0;
        return 0;
    }
    loop {
        match set(&mut HELD.lock(), new, kind != libc::F_UNLCK) {
            0 => return 0,
            rc if conflict(rc) && cmd == libc::F_SETLKW => {}
            rc if conflict(rc) => return fail(libc::EAGAIN),
            rc => return fail_os2(rc),
        }
        unsafe { DosSleep(10) };
    }
}

/// Handle `fd` is about to be closed.
pub fn closing(fd: c_int, h: u32) {
    let mut held = HELD.lock();
    if held.is_empty() {
        return;
    }
    let mut st: libc::stat64 = unsafe { core::mem::zeroed() };
    let file = (unsafe { crate::file::fstat64(fd, &mut st) } == 0).then_some((st.st_dev, st.st_ino));
    held.retain(|l| {
        let gone = l.h == h || Some(l.file) == file;
        if gone {
            unlock(l);
        }
        !gone
    });
}
