//! Named pipes (OS/2's own: \\.\pipe\NAME is \PIPE\NAME), mailslots
//! (OS/2 has none) and waitable timers.

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::handles::{self, Obj};
use crate::sync::{Kind, Waitable, INFINITE};
use crate::{cstr, err, fail, Global, FALSE, TRUE};

const INVALID_HANDLE_VALUE: u32 = u32::MAX;

/// A pipe name for OS/2: "\\.\pipe\x" and "\\server\pipe\x" are
/// "\PIPE\x" (pipes are local here).
pub fn pipe_name(n: &[u8]) -> Option<Vec<u8>> {
    let s: Vec<u8> = n.iter().map(|&c| if c == b'/' { b'\\' } else { c }).collect();
    let rest = s.strip_prefix(b"\\\\")?;
    let i = rest.iter().position(|&c| c == b'\\')?;
    let tail = &rest[i + 1..];
    if tail.len() < 5 || !tail[..5].eq_ignore_ascii_case(b"pipe\\") {
        return None;
    }
    let mut v = b"\\PIPE\\".to_vec();
    v.extend_from_slice(&tail[5..]);
    Some(v)
}

fn a(s: *const u16) -> Vec<u8> {
    if s.is_null() {
        return Vec::new();
    }
    crate::z(&crate::text::from_wide(unsafe { crate::wstr(s) }))
}

fn ptr(v: &[u8]) -> *const u8 {
    if v.is_empty() { core::ptr::null() } else { v.as_ptr() }
}

/// Signal an OVERLAPPED's event: the operations here are synchronous, so
/// done when they return.
unsafe fn overlapped_done(ov: *mut u32) {
    let ov = ov as *mut usize;
    if !ov.is_null() {
        unsafe {
            *ov = 0;
            *ov.add(1) = 0;
            let ev = *ov.add(2 + 8 / size_of::<usize>()) as u32;
            if ev != 0 {
                crate::sync::SetEvent(ev);
            }
        }
    }
}

// ---- Named pipes ----

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateNamedPipeA(name: *const u8, open_mode: u32, pipe_mode: u32, max: u32, out_size: u32, in_size: u32, timeout: u32, sa: usize) -> usize {
    let Some(n) = (!name.is_null()).then(|| pipe_name(unsafe { cstr(name) })).flatten() else {
        return fail(err::INVALID_NAME, crate::handle(INVALID_HANDLE_VALUE));
    };
    // PIPE_ACCESS_INBOUND 1, OUTBOUND 2, DUPLEX 3 are OS/2's 0, 1, 2;
    // FILE_FLAG_WRITE_THROUGH is NP_NOWRITEBEHIND.
    let access = (open_mode & 3).saturating_sub(1);
    let mut om = access;
    if open_mode & 0x8000_0000 != 0 {
        om |= 0x4000;
    }
    // PIPE_TYPE_MESSAGE 4, PIPE_READMODE_MESSAGE 2, PIPE_NOWAIT 1;
    // OS/2: NP_WMESG 0x400, NP_RMESG 0x100, NP_NOWAIT 0x8000, the
    // instance count in the low byte (0xff: unlimited).
    let mut pm = if max == 0 || max >= 255 { 0xff } else { max };
    if pipe_mode & 4 != 0 {
        pm |= 0x400;
    }
    if pipe_mode & 2 != 0 {
        pm |= 0x100;
    }
    if pipe_mode & 1 != 0 {
        pm |= 0x8000;
    }
    let mut hf = 0;
    let rc = unsafe { os2::DosCreateNPipe(crate::z(&n).as_ptr(), &mut hf, om, pm, out_size, in_size, timeout) };
    if rc != 0 {
        return fail(crate::win_error(rc), crate::handle(INVALID_HANDLE_VALUE));
    }
    let h = handles::with_sa(crate::handle(handles::add(Obj::File { hf })), sa);
    // FILE_FLAG_OVERLAPPED
    if open_mode & 0x4000_0000 != 0 {
        crate::overlapped::register(hf);
    }
    crate::set_error(0);
    h
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateNamedPipeW(name: *const u16, open_mode: u32, pipe_mode: u32, max: u32, out_size: u32, in_size: u32, timeout: u32, sa: usize) -> usize {
    let n = a(name);
    unsafe { CreateNamedPipeA(ptr(&n), open_mode, pipe_mode, max, out_size, in_size, timeout, sa) }
}

/// ConnectNamedPipe: waits for a client (OS/2 blocks unless the pipe is
/// PIPE_NOWAIT); ERROR_PIPE_CONNECTED when one came before.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ConnectNamedPipe(h: u32, ov: *mut u32) -> i32 {
    let Some(hf) = handles::file(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    if crate::overlapped::is(hf) {
        return crate::overlapped::connect(hf, ov as usize);
    }
    let rc = unsafe { os2::DosConnectNPipe(hf) };
    unsafe { overlapped_done(ov) };
    match rc {
        0 => TRUE,
        // ERROR_PIPE_NOT_CONNECTED for a PIPE_NOWAIT pipe with no client
        // yet: Windows says ERROR_PIPE_LISTENING.
        233 => fail(536, FALSE),
        rc => fail(crate::win_error(rc), FALSE),
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DisconnectNamedPipe(h: u32) -> i32 {
    let Some(hf) = handles::file(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    match unsafe { os2::DosDisConnectNPipe(hf) } {
        0 => TRUE,
        rc => fail(crate::win_error(rc), FALSE),
    }
}

/// WaitNamedPipe: NMPWAIT_WAIT_FOREVER and NMPWAIT_USE_DEFAULT_WAIT are
/// OS/2's -1 and 0 too.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WaitNamedPipeA(name: *const u8, timeout: u32) -> i32 {
    let Some(n) = (!name.is_null()).then(|| pipe_name(unsafe { cstr(name) })).flatten() else {
        return fail(err::INVALID_NAME, FALSE);
    };
    match unsafe { os2::DosWaitNPipe(crate::z(&n).as_ptr(), timeout) } {
        0 => TRUE,
        // ERROR_SEM_TIMEOUT
        rc => fail(crate::win_error(rc), FALSE),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WaitNamedPipeW(name: *const u16, timeout: u32) -> i32 {
    let n = a(name);
    unsafe { WaitNamedPipeA(ptr(&n), timeout) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CallNamedPipeA(name: *const u8, inb: *const u8, cb_in: u32, out: *mut u8, cb_out: u32, read: *mut u32, timeout: u32) -> i32 {
    let Some(n) = (!name.is_null()).then(|| pipe_name(unsafe { cstr(name) })).flatten() else {
        return fail(err::INVALID_NAME, FALSE);
    };
    let mut got = 0;
    let rc = unsafe { os2::DosCallNPipe(crate::z(&n).as_ptr(), inb, cb_in, out, cb_out, &mut got, timeout) };
    if !read.is_null() {
        unsafe { *read = got };
    }
    match rc {
        0 => TRUE,
        rc => fail(crate::win_error(rc), FALSE),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CallNamedPipeW(name: *const u16, inb: *const u8, cb_in: u32, out: *mut u8, cb_out: u32, read: *mut u32, timeout: u32) -> i32 {
    let n = a(name);
    unsafe { CallNamedPipeA(ptr(&n), inb, cb_in, out, cb_out, read, timeout) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn TransactNamedPipe(h: u32, inb: *const u8, cb_in: u32, out: *mut u8, cb_out: u32, read: *mut u32, ov: *mut u32) -> i32 {
    let Some(hf) = handles::file(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    if crate::overlapped::is(hf) {
        if crate::overlapped::write(hf, inb, cb_in, core::ptr::null_mut(), 0) == FALSE {
            return FALSE;
        }
        return crate::overlapped::read(hf, out, cb_out, read, ov as usize);
    }
    let mut got = 0;
    let rc = unsafe { os2::DosTransactNPipe(hf, inb, cb_in, out, cb_out, &mut got) };
    if !read.is_null() {
        unsafe { *read = got };
    }
    unsafe { overlapped_done(ov) };
    match rc {
        0 => TRUE,
        rc => fail(crate::win_error(rc), FALSE),
    }
}

/// PIPEINFO level 1: cbOut, cbIn (USHORTs), cbMaxInst, cbCurInst.
fn pipe_info(hf: u32) -> Option<(u32, u32, u32, u32)> {
    let mut b = [0u8; 300];
    (unsafe { os2::DosQueryNPipeInfo(hf, 1, b.as_mut_ptr(), b.len() as u32) } == 0)
        .then(|| (u16::from_le_bytes([b[0], b[1]]) as u32, u16::from_le_bytes([b[2], b[3]]) as u32, b[4] as u32, b[5] as u32))
}

unsafe fn handle_state(h: u32, state: *mut u32, cur: *mut u32, max_coll: *mut u32, coll_timeout: *mut u32, user: &mut dyn FnMut() -> i32) -> i32 {
    let Some(hf) = handles::file(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    let mut st = 0;
    let rc = unsafe { os2::DosQueryNPHState(hf, &mut st) };
    if rc != 0 {
        return fail(crate::win_error(rc), FALSE);
    }
    unsafe {
        if !state.is_null() {
            *state = (st & 0x8000 != 0 && !crate::overlapped::is(hf)) as u32 | if st & 0x100 != 0 { 2 } else { 0 };
        }
        if !cur.is_null() {
            *cur = pipe_info(hf).map_or(1, |i| i.3.max(1));
        }
        // Collection applies to client ends on other machines only.
        if !max_coll.is_null() {
            *max_coll = 0;
        }
        if !coll_timeout.is_null() {
            *coll_timeout = 0;
        }
    }
    user()
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetNamedPipeHandleStateA(h: u32, state: *mut u32, cur: *mut u32, max_coll: *mut u32, coll_timeout: *mut u32, user: *mut u8, size: u32) -> i32 {
    // The client's user name: the one user.
    unsafe { handle_state(h, state, cur, max_coll, coll_timeout, &mut || if user.is_null() || size == 0 { TRUE } else { crate::put_str(b"", user, size); TRUE }) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetNamedPipeHandleStateW(h: u32, state: *mut u32, cur: *mut u32, max_coll: *mut u32, coll_timeout: *mut u32, user: *mut u16, size: u32) -> i32 {
    unsafe { handle_state(h, state, cur, max_coll, coll_timeout, &mut || if user.is_null() || size == 0 { TRUE } else { crate::put_wstr(&[], user, size); TRUE }) }
}

/// SetNamedPipeHandleState: the read mode and wait mode (the collection
/// settings do not apply here).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetNamedPipeHandleState(h: u32, mode: *const u32, _max_coll: usize, _timeout: usize) -> i32 {
    let Some(hf) = handles::file(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    if mode.is_null() {
        return TRUE;
    }
    let m = unsafe { *mode };
    let st = (if m & 1 != 0 || crate::overlapped::is(hf) { 0x8000 } else { 0 }) | if m & 2 != 0 { 0x100 } else { 0 };
    match unsafe { os2::DosSetNPHState(hf, st) } {
        0 => TRUE,
        rc => fail(crate::win_error(rc), FALSE),
    }
}

/// GetNamedPipeInfo: PIPE_SERVER_END (1) is not told apart from a client
/// end here; the type, buffer sizes and instance count are OS/2's.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetNamedPipeInfo(h: u32, flags: *mut u32, out_size: *mut u32, in_size: *mut u32, max: *mut u32) -> i32 {
    let Some(hf) = handles::file(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    let Some((o, i, m, _)) = pipe_info(hf) else { return fail(err::INVALID_HANDLE, FALSE) };
    let mut st = 0;
    unsafe { os2::DosQueryNPHState(hf, &mut st) };
    unsafe {
        if !flags.is_null() {
            // NP_TYPE_MESSAGE 0x400: PIPE_TYPE_MESSAGE 4.
            *flags = if st & 0x400 != 0 { 4 } else { 0 } | if st & 0x4000 != 0 { 1 } else { 0 };
        }
        if !out_size.is_null() {
            *out_size = o;
        }
        if !in_size.is_null() {
            *in_size = i;
        }
        if !max.is_null() {
            *max = if m == 0xff { 255 } else { m };
        }
    }
    TRUE
}

// ---- Mailslots: OS/2 has none ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateMailslotA(_name: *const u8, _max: u32, _timeout: u32, _sa: usize) -> usize {
    fail(err::NOT_SUPPORTED, crate::handle(INVALID_HANDLE_VALUE))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateMailslotW(_name: *const u16, _max: u32, _timeout: u32, _sa: usize) -> usize {
    fail(err::NOT_SUPPORTED, crate::handle(INVALID_HANDLE_VALUE))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetMailslotInfo(_h: u32, _max: usize, _next: usize, _count: usize, _timeout: usize) -> i32 {
    fail(err::INVALID_HANDLE, FALSE)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetMailslotInfo(_h: u32, _timeout: u32) -> i32 {
    fail(err::INVALID_HANDLE, FALSE)
}

// ---- Waitable timers: events the process's timer thread sets when they
// are due (and again each period). A completion routine is not called. A
// timer's name is known in its process only. ----

struct Timer {
    ev: Arc<Waitable>,
    /// When it is due ([`now`]), while it is set.
    due: Option<u64>,
    /// In 100 ns; 0: once.
    period: u64,
}

struct Timers {
    list: Vec<Timer>,
    /// What wakes the timer thread, once there is one, and when it wakes
    /// by itself.
    wake: Option<Arc<Waitable>>,
    next: u64,
}

static TIMERS: Global<Timers> = Global::new(Timers { list: Vec::new(), wake: None, next: 0 });
static NAMES: Global<Vec<(Vec<u8>, Arc<Waitable>)>> = Global::new(Vec::new());

fn timer_of(h: u32) -> Option<Arc<Waitable>> {
    let o = handles::waitable(h)?;
    TIMERS.with(|t| t.list.iter().any(|x| Arc::ptr_eq(&x.ev, &o))).then_some(o)
}

/// The time in 100 ns, from the performance counter.
fn now() -> u64 {
    let mut t = 0;
    unsafe { crate::win8::QueryUnbiasedInterruptTime(&mut t) };
    t
}

/// Timers without a handle (and without anybody waiting) go.
fn forget_closed() {
    NAMES.with(|n| n.retain(|(_, ev)| Arc::strong_count(ev) > 2));
    TIMERS.with(|t| t.list.retain(|x| Arc::strong_count(&x.ev) > 1));
}

fn signal(ev: &Waitable, on: bool) {
    ev.update(|k| {
        if let Kind::Event { signaled, .. } = k {
            *signaled = on;
        }
    });
}

fn new_timer(manual: bool, name: &[u8]) -> u32 {
    forget_closed();
    if !name.is_empty() {
        if let Some(ev) = NAMES.with(|n| n.iter().find(|(k, _)| k.eq_ignore_ascii_case(name)).map(|x| x.1.clone())) {
            // ERROR_ALREADY_EXISTS
            let h = handles::add(Obj::Wait(ev));
            crate::set_error(183);
            return h;
        }
    }
    let ev = Waitable::new(Kind::Event { manual, signaled: false });
    if !name.is_empty() {
        NAMES.with(|n| n.push((name.to_vec(), ev.clone())));
    }
    TIMERS.with(|t| t.list.push(Timer { ev: ev.clone(), due: None, period: 0 }));
    crate::set_error(0);
    handles::add(Obj::Wait(ev))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateWaitableTimerA(_sa: usize, manual: i32, name: *const u8) -> usize {
    let n = if name.is_null() { &[][..] } else { unsafe { cstr(name) } };
    crate::handle(new_timer(manual != 0, n))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateWaitableTimerW(sa: usize, manual: i32, name: *const u16) -> usize {
    let n = a(name);
    unsafe { CreateWaitableTimerA(sa, manual, ptr(&n)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OpenWaitableTimerA(_access: u32, inherit: i32, name: *const u8) -> usize {
    handles::inheritable(unsafe { open_waitable_timer(name) }, inherit)
}

unsafe fn open_waitable_timer(name: *const u8) -> usize {
    if name.is_null() {
        return fail(err::INVALID_PARAMETER, 0);
    }
    let n = unsafe { cstr(name) };
    forget_closed();
    match NAMES.with(|t| t.iter().find(|(k, _)| k.eq_ignore_ascii_case(n)).map(|x| x.1.clone())) {
        Some(ev) => crate::handle(handles::add(Obj::Wait(ev))),
        None => fail(err::FILE_NOT_FOUND, 0),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn OpenWaitableTimerW(access: u32, inherit: i32, name: *const u16) -> usize {
    let n = a(name);
    unsafe { OpenWaitableTimerA(access, inherit, ptr(&n)) }
}

extern "stdcall" fn timer_thread(_: usize) -> u32 {
    let Some(wake) = TIMERS.with(|t| t.wake.clone()) else { return 0 };
    loop {
        let ms = TIMERS.with(|t| {
            let n = now();
            t.next = u64::MAX;
            for x in &mut t.list {
                let Some(due) = x.due else { continue };
                if due <= n {
                    // (Under the lock: SetWaitableTimer after this makes
                    // it non-signaled again.)
                    signal(&x.ev, true);
                    x.due = (x.period != 0).then(|| (due + x.period).max(n + 1));
                }
                t.next = t.next.min(x.due.unwrap_or(u64::MAX));
            }
            if t.next == u64::MAX { INFINITE } else { (t.next - n).div_ceil(10_000).min(INFINITE as u64 - 1) as u32 }
        });
        crate::sync::wait(core::slice::from_ref(&wake), false, ms);
    }
}

/// SetWaitableTimer: `due` in 100 ns units, negative from now, else a
/// UTC FILETIME; `period` in milliseconds (0: once).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetWaitableTimer(h: u32, due: *const i64, period: i32, _routine: usize, _arg: usize, _resume: i32) -> i32 {
    let Some(ev) = timer_of(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    if due.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let d = unsafe { due.read_unaligned() };
    let ticks = if d < 0 {
        d.saturating_neg()
    } else {
        let mut now = [0u32; 2];
        unsafe { crate::time::GetSystemTimeAsFileTime(now.as_mut_ptr()) };
        (d - ((now[1] as i64) << 32 | now[0] as i64)).max(0)
    };
    let started = TIMERS.with(|t| {
        if t.wake.is_some() {
            return true;
        }
        t.wake = Some(Waitable::new(Kind::Event { manual: false, signaled: false }));
        t.next = u64::MAX;
        false
    });
    if !started {
        let th = crate::sync::CreateThread(0, 0, timer_thread as *const () as usize, 0, 0, core::ptr::null_mut());
        if th == 0 {
            TIMERS.with(|t| t.wake = None);
            return FALSE;
        }
        crate::handles::CloseHandle(th as u32);
    }
    let due = now().saturating_add(ticks as u64);
    let wake = TIMERS.with(|t| {
        if let Some(x) = t.list.iter_mut().find(|x| Arc::ptr_eq(&x.ev, &ev)) {
            // Setting a timer makes it non-signaled.
            signal(&ev, false);
            x.due = Some(due);
            x.period = period.max(0) as u64 * 10_000;
        }
        if due < t.next { t.wake.clone() } else { None }
    });
    if let Some(w) = wake {
        signal(&w, true);
    }
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CancelWaitableTimer(h: u32) -> i32 {
    let Some(ev) = timer_of(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    TIMERS.with(|t| {
        if let Some(x) = t.list.iter_mut().find(|x| Arc::ptr_eq(&x.ev, &ev)) {
            x.due = None;
        }
    });
    TRUE
}
