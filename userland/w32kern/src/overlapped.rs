//! Named pipes with overlapped I/O (FILE_FLAG_OVERLAPPED): a connection,
//! read or write that cannot be done at once is pending
//! (ERROR_IO_PENDING) and ends later, with the OVERLAPPED's event and the
//! completion port told of it. (Transfers of files are done when their
//! calls return, file.rs; sockets have their own, W32SOCK.)
//!
//! Such a pipe is OS/2's in NP_NOWAIT mode, with an event semaphore of
//! this process that is posted on each change at its other end
//! (DosSetNPipeSem). A thread waits for that and tries the pending
//! requests again, those of a pipe in each direction in their order.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};

use crate::file::{overlapped_at_once, overlapped_done, OV_EVENT};
use crate::handles;
use crate::{err, fail, win_error, Global, FALSE, TRUE};

unsafe extern "C" {
    #[link_name = "DOSCALLS.251"]
    fn DosSetNPipeSem(h: u32, sem: u32, key: u32) -> u32;
    #[link_name = "RS2API.741"]
    fn Rs2PipeRoom(hf: u32, room: *mut u32) -> u32;
    #[link_name = "RS2API.742"]
    fn Rs2FileHandles(hf: u32, n: *mut u32) -> u32;
    #[link_name = "RS2API.439"]
    fn Rs2W32PeekPipe(hf: u32, buf: *mut u8, cb: u32, read: *mut u32, avail: *mut u32) -> u32;
}

const NP_NOWAIT: u32 = 0x8000;
const NP_READMODE_MESSAGE: u32 = 0x100;
const STATUS_PENDING: usize = 0x103;
const IO_PENDING: u32 = 997;
const IO_INCOMPLETE: u32 = 996;
const OPERATION_ABORTED: u32 = 995;
const PIPE_CONNECTED: u32 = 535;
const BROKEN_PIPE: u32 = 109;

#[derive(Clone, Copy, PartialEq)]
enum What {
    Connect,
    Read,
    Write,
}

struct Request {
    hf: u32,
    what: What,
    buf: usize,
    n: u32,
    done: u32,
    ov: usize,
    tid: u32,
    /// ReadFileEx's or WriteFileEx's completion routine: called in thread
    /// `tid`'s alertable wait; the OVERLAPPED's hEvent is the program's.
    routine: usize,
    /// NtReadFile's: `ov` is an IO_STATUS_BLOCK, this its event (0: none).
    event: Option<u32>,
}

impl Request {
    /// Ended after it was pending: tell of it.
    fn finish(&self, rc: u32) {
        if let Some(ev) = self.event {
            let p = self.ov as *mut usize;
            unsafe {
                p.add(1).write(self.done as usize);
                p.write_volatile(status_of(rc));
            }
            if ev != 0 {
                crate::sync::SetEvent(ev);
            }
            return;
        }
        if self.routine == 0 {
            return unsafe { overlapped_done(self.hf, self.ov, rc, self.done) };
        }
        let p = self.ov as *mut usize;
        unsafe {
            p.add(1).write(self.done as usize);
            p.write_volatile(status_of(rc));
        }
        crate::sync::queue_completion_for(self.tid, self.routine, win_error(rc), self.done, self.ov);
    }
}

/// The OS/2 handles of such pipes, and what is pending for them.
pub static PIPES: Global<Vec<u32>> = Global::new(Vec::new());
static PENDING: Global<Vec<Request>> = Global::new(Vec::new());
/// The event semaphore the pipes post.
static SEM: AtomicU32 = AtomicU32::new(0);

pub fn is(hf: u32) -> bool {
    PIPES.with(|v| v.contains(&hf))
}

/// Make a named pipe's handle one for overlapped I/O (others stay as
/// they are).
pub fn register(hf: u32) {
    let mut st = 0;
    if unsafe { os2::DosQueryNPHState(hf, &mut st) } != 0 {
        return;
    }
    let sem = PIPES.with(|v| {
        if !v.contains(&hf) {
            v.push(hf);
        }
        let s = SEM.load(Ordering::Acquire);
        if s != 0 {
            return s;
        }
        let mut s = 0;
        // DC_SEM_SHARED: the other end's process posts it.
        unsafe { os2::DosCreateEventSem(core::ptr::null(), &mut s, 1, 0) };
        SEM.store(s, Ordering::Release);
        let h = crate::sync::CreateThread(0, 0, retry as *const () as usize, s as usize, 0, core::ptr::null_mut());
        handles::CloseHandle(h as u32);
        s
    });
    unsafe {
        os2::DosSetNPHState(hf, st & NP_READMODE_MESSAGE | NP_NOWAIT);
        DosSetNPipeSem(hf, sem, 0);
    }
}

/// Whether nothing is left to read and the other end is closed.
pub fn broken(hf: u32) -> bool {
    let (mut got, mut avail) = (0, 0);
    unsafe { Rs2W32PeekPipe(hf, core::ptr::null_mut(), 0, &mut got, &mut avail) == BROKEN_PIPE }
}

/// Try a request: its error when it has ended, None while it has not.
fn attempt(r: &mut Request) -> Option<u32> {
    let mut n = 0;
    match r.what {
        What::Connect => match unsafe { os2::DosConnectNPipe(r.hf) } {
            // ERROR_PIPE_NOT_CONNECTED: listening.
            233 => None,
            rc => Some(rc),
        },
        What::Read => {
            let rc = unsafe { os2::DosRead(r.hf, r.buf as *mut u8, r.n, &mut n) };
            r.done = n;
            match rc {
                // ERROR_NO_DATA
                232 => None,
                0 if n == 0 && r.n != 0 && broken(r.hf) => Some(BROKEN_PIPE),
                rc => Some(rc),
            }
        }
        What::Write => {
            let rc = unsafe { os2::DosWrite(r.hf, (r.buf + r.done as usize) as *const u8, r.n - r.done, &mut n) };
            r.done += n;
            (rc != 0 || r.done == r.n).then_some(rc)
        }
    }
}

/// ReadFileEx and WriteFileEx: TRUE once the transfer has begun, its end
/// told by the routine alone.
pub fn with_routine(write: bool, hf: u32, buf: usize, n: u32, ov: usize, routine: usize) -> i32 {
    let what = if write { What::Write } else { What::Read };
    let mut r = Request { hf, what, buf, n, done: 0, ov, tid: crate::sync::GetCurrentThreadId(), routine, event: None };
    let ended = PENDING.with(|v| {
        if !v.iter().any(|x| x.hf == hf && x.what == what) {
            if let Some(rc) = attempt(&mut r) {
                return Some((rc, r));
            }
        }
        unsafe {
            (ov as *mut usize).add(1).write(0);
            (ov as *mut usize).write_volatile(STATUS_PENDING);
        }
        v.push(r);
        None
    });
    if let Some((rc, r)) = ended {
        if rc != 0 && rc != err::MORE_DATA {
            return fail(win_error(rc), FALSE);
        }
        r.finish(rc);
    }
    crate::set_error(0);
    TRUE
}

/// Rs2W32NtTransfer(handle, what (0 a connection, 1 reading, 2 writing),
/// event, status block, buffer, length), for NtReadFile and its kind: the
/// NTSTATUS, STATUS_PENDING while it has not ended. ~0: not a pipe for
/// overlapped I/O.
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2W32NtTransfer(h: u32, what: u32, event: u32, iosb: usize, buf: usize, n: u32) -> u32 {
    let Some(hf) = handles::file(h).filter(|&hf| is(hf)) else { return u32::MAX };
    let what = [What::Connect, What::Read, What::Write][what.min(2) as usize];
    let mut r = Request { hf, what, buf, n, done: 0, ov: iosb, tid: crate::sync::GetCurrentThreadId(), routine: 0, event: Some(event) };
    if event != 0 {
        crate::sync::ResetEvent(event);
    }
    let ended = PENDING.with(|v| {
        if !v.iter().any(|x| x.hf == hf && x.what == what) {
            if let Some(rc) = attempt(&mut r) {
                return Some((rc, r));
            }
        }
        unsafe {
            (iosb as *mut usize).add(1).write(0);
            (iosb as *mut usize).write_volatile(STATUS_PENDING);
        }
        v.push(r);
        None
    });
    let Some((rc, r)) = ended else {
        unsafe { os2::DosPostEventSem(SEM.load(Ordering::Acquire)) };
        return STATUS_PENDING as u32;
    };
    r.finish(rc);
    status_of(rc) as u32
}

/// Rs2W32NtOverlapped(handle): whether it is a pipe for overlapped I/O.
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2W32NtOverlapped(h: u32) -> i32 {
    handles::file(h).is_some_and(is) as i32
}

/// Rs2W32PipeRoom(handle, room): what a write would take without waiting.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Rs2W32PipeRoom(h: u32, room: *mut u32) -> i32 {
    let Some(hf) = handles::file(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    match unsafe { Rs2PipeRoom(hf, room) } {
        0 => TRUE,
        rc => fail(win_error(rc), FALSE),
    }
}

/// Rs2W32HandleCount(handle): how many handles there are for its file, pipe
/// end or named object, in all processes.
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2W32HandleCount(h: u32) -> u32 {
    let mut n = 1;
    if let Some(hf) = handles::file(h) {
        unsafe { Rs2FileHandles(hf, &mut n) };
    }
    n
}

/// A new request: TRUE or its error when it ends at once.
fn submit(mut r: Request, count: *mut u32) -> i32 {
    let (hf, ov) = (r.hf, r.ov);
    let end = PENDING.with(|v| {
        if !v.iter().any(|x| x.hf == r.hf && x.what == r.what) {
            if let Some(rc) = attempt(&mut r) {
                return Some((rc, r.done));
            }
        }
        let p = ov as *mut usize;
        unsafe {
            p.add(1).write(0);
            p.write_volatile(STATUS_PENDING);
            let ev = p.add(OV_EVENT).read() as u32 & !1;
            if ev != 0 && r.routine == 0 {
                crate::sync::ResetEvent(ev);
            }
        }
        v.push(r);
        None
    });
    let Some((rc, n)) = end else { return fail(IO_PENDING, FALSE) };
    if !count.is_null() {
        unsafe { *count = n };
    }
    unsafe { overlapped_at_once(hf, ov, rc, n) };
    if rc == 0 { TRUE } else { fail(win_error(rc), FALSE) }
}

/// Take the pending requests `f` says away, ended with `rc`.
fn end(rc: u32, f: impl Fn(&Request) -> bool) -> bool {
    let mut gone = Vec::new();
    PENDING.with(|v| {
        while let Some(i) = v.iter().position(&f) {
            gone.push(v.remove(i));
        }
    });
    for r in &gone {
        r.finish(rc);
    }
    !gone.is_empty()
}

/// The thread that ends what was pending.
extern "stdcall" fn retry(sem: usize) -> u32 {
    let sem = sem as u32;
    loop {
        // An end that another process has too (Cygwin's fork) may post
        // that one's semaphore instead: looked at now and then.
        let nt = PENDING.with(|v| v.iter().any(|r| r.event.is_some()));
        unsafe {
            os2::DosWaitEventSem(sem, if nt { 20 } else { 0xffff_ffff });
            let mut n = 0;
            os2::DosResetEventSem(sem, &mut n);
        }
        // One at a time: what waits for the first may ask for more.
        let mut from = 0;
        loop {
            let next = PENDING.with(|v| {
                while from < v.len() {
                    let (hf, what) = (v[from].hf, v[from].what);
                    if !v[..from].iter().any(|x| x.hf == hf && x.what == what) {
                        if let Some(rc) = attempt(&mut v[from]) {
                            return Some((v.remove(from), rc));
                        }
                    }
                    from += 1;
                }
                None
            });
            let Some((r, rc)) = next else { break };
            r.finish(rc);
            // (Requests may have gone from before it.)
            from = 0;
        }
    }
}

/// A call without an OVERLAPPED waits for its end.
fn waiting(what: What, hf: u32, buf: usize, n: u32, count: *mut u32) -> i32 {
    let mut ov = [0usize; 8];
    let ev = crate::sync::CreateEventA(0, 1, 0, core::ptr::null());
    ov[OV_EVENT] = ev;
    let p = ov.as_mut_ptr() as usize;
    let mut r = submit(Request { hf, what, buf, n, done: 0, ov: p, tid: crate::sync::GetCurrentThreadId(), routine: 0, event: None }, count);
    if r == FALSE && crate::last_error() == IO_PENDING {
        r = result(p, count, true);
    }
    let e = crate::last_error();
    handles::CloseHandle(ev as u32);
    crate::set_error(e);
    r
}

fn request(what: What, hf: u32, buf: usize, n: u32, count: *mut u32, ov: usize) -> i32 {
    if !count.is_null() {
        unsafe { *count = 0 };
    }
    if ov == 0 {
        return waiting(what, hf, buf, n, count);
    }
    submit(Request { hf, what, buf, n, done: 0, ov, tid: crate::sync::GetCurrentThreadId(), routine: 0, event: None }, count)
}

pub fn read(hf: u32, buf: *mut u8, n: u32, count: *mut u32, ov: usize) -> i32 {
    request(What::Read, hf, buf as usize, n, count, ov)
}

pub fn write(hf: u32, buf: *const u8, n: u32, count: *mut u32, ov: usize) -> i32 {
    request(What::Write, hf, buf as usize, n, count, ov)
}

/// ConnectNamedPipe: ERROR_PIPE_CONNECTED when the client was there
/// first (and nothing is told then).
pub fn connect(hf: u32, ov: usize) -> i32 {
    if unsafe { os2::DosConnectNPipe(hf) } == 0 {
        return fail(PIPE_CONNECTED, FALSE);
    }
    request(What::Connect, hf, 0, 0, core::ptr::null_mut(), ov)
}

/// How a transfer ended (GetOverlappedResult).
pub fn result(ov: usize, count: *mut u32, wait: bool) -> i32 {
    let p = ov as *const usize;
    let status = || unsafe { p.read_volatile() } & 0xffff_ffff;
    if status() == STATUS_PENDING {
        if !wait {
            return fail(IO_INCOMPLETE, FALSE);
        }
        let ev = unsafe { p.add(OV_EVENT).read() } as u32 & !1;
        while status() == STATUS_PENDING {
            // (Without an event the file itself is signalled, on Windows.)
            if ev == 0 || crate::sync::WaitForSingleObject(ev, 1000) == 0 && status() == STATUS_PENDING {
                unsafe { os2::DosSleep(2) };
            }
        }
    }
    if !count.is_null() {
        unsafe { *count = p.add(1).read() as u32 };
    }
    let e = match status() {
        0 => return TRUE,
        0xc000_0011 => err::HANDLE_EOF,
        0xc000_0120 => OPERATION_ABORTED,
        0xc000_014b => BROKEN_PIPE,
        0x8000_0005 => err::MORE_DATA,
        // Sockets' (W32SOCK's ovl.rs).
        0xc000_020d => 64,
        0xc000_00b5 => 121,
        0xc000_0236 => 1225,
        0xc000_023c => 1231,
        0xc000_023d => 1232,
        0xc000_0241 => 1236,
        0xc000_00c4 => 59,
        _ => err::GEN_FAILURE,
    };
    fail(e, FALSE)
}

/// The status of an OVERLAPPED for an error.
pub fn status_of(rc: u32) -> usize {
    match rc {
        0 => 0,
        err::HANDLE_EOF => 0xc000_0011,
        OPERATION_ABORTED => 0xc000_0120,
        BROKEN_PIPE => 0xc000_014b,
        err::MORE_DATA => 0x8000_0005,
        _ => 0xc000_0001,
    }
}

/// The handle is closed: what is pending ends.
pub fn closed(hf: u32) {
    let was = PIPES.with(|v| {
        let n = v.len();
        v.retain(|&x| x != hf);
        v.len() != n
    });
    if was {
        end(OPERATION_ABORTED, |r| r.hf == hf);
    }
}

/// CancelIo: what this thread asked of a file.
#[unsafe(no_mangle)]
pub extern "stdcall" fn CancelIo(h: u32) -> i32 {
    if crate::dirwatch::cancel(h, 0) {
        return TRUE;
    }
    let me = crate::sync::GetCurrentThreadId();
    if crate::pool::cancel_socket(h, 0, me).is_some() {
        return TRUE;
    }
    let Some(hf) = handles::file(h) else { return if handles::get(h).is_some() { TRUE } else { fail(err::INVALID_HANDLE, FALSE) } };
    end(OPERATION_ABORTED, |r| r.hf == hf && r.tid == me);
    TRUE
}

/// CancelIoEx: one request, or all of a file's.
#[unsafe(no_mangle)]
pub extern "stdcall" fn CancelIoEx(h: u32, ov: usize) -> i32 {
    if crate::dirwatch::cancel(h, ov) {
        return TRUE;
    }
    if let Some(any) = crate::pool::cancel_socket(h, ov, 0) {
        return if any { TRUE } else { fail(1168, FALSE) };
    }
    let hf = handles::file(h);
    // ERROR_NOT_FOUND
    if end(OPERATION_ABORTED, |r| Some(r.hf) == hf && (ov == 0 || r.ov == ov)) { TRUE } else { fail(1168, FALSE) }
}
