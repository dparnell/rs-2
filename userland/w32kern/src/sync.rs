//! Threads and synchronisation.
//!
//! Events, mutexes, semaphores, threads and processes are
//! [`Waitable`]s: their state is kept here under one lock, and a thread
//! that has to wait puts its own OS/2 event semaphore on the objects'
//! waiter lists (reset under the lock, so no wakeup is lost) and waits on
//! it; whoever changes an object posts its waiters. A process is not told
//! when a child ends, so waits on processes look every 20 ms.
//!
//! Named events, mutexes and semaphores are shared between processes
//! (shared.rs): their state is in shared memory, and a wait that includes
//! one waits on a MuxWait of the thread's semaphore and theirs.

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicI32, AtomicU32, AtomicUsize, Ordering};

use crate::handles::{self, Obj, CURRENT_THREAD};
use crate::{err, fail, teb_get, Global, Lock, FALSE, TEB_TID, TEB_TLS_SLOTS, TRUE};

pub const INFINITE: u32 = 0xffff_ffff;
pub const WAIT_OBJECT_0: u32 = 0;
pub const WAIT_ABANDONED_0: u32 = 0x80;
pub const WAIT_IO_COMPLETION: u32 = 0xc0;
pub const WAIT_TIMEOUT: u32 = 258;
pub const WAIT_FAILED: u32 = 0xffff_ffff;
pub const STILL_ACTIVE: u32 = 259;

pub enum Kind {
    Event { manual: bool, signaled: bool },
    Mutex { owner: u32, count: u32 },
    Semaphore { count: i32, max: i32 },
    Thread { tid: u32, done: bool, code: u32 },
    Process { pid: u32, done: bool, code: u32 },
    /// The console's input: signalled while a key waits to be read.
    Input { ready: bool },
    /// A named event, mutex or semaphore (shared.rs).
    Shared(crate::shared::Shared),
}

pub struct Waitable {
    pub kind: UnsafeCell<Kind>,
    pub waiters: UnsafeCell<Vec<u32>>,
}

unsafe impl Sync for Waitable {}
unsafe impl Send for Waitable {}

/// The lock over every Waitable's state.
pub static SYNC: Lock = Lock::new();

impl Waitable {
    pub fn new(k: Kind) -> Arc<Waitable> {
        Arc::new(Waitable { kind: UnsafeCell::new(k), waiters: UnsafeCell::new(Vec::new()) })
    }

    /// Change the state under the lock and wake the waiters.
    pub fn update<R>(&self, f: impl FnOnce(&mut Kind) -> R) -> R {
        let _g = SYNC.lock();
        let r = f(unsafe { &mut *self.kind.get() });
        for &ev in unsafe { &*self.waiters.get() } {
            unsafe { os2::DosPostEventSem(ev) };
        }
        r
    }

    pub fn read<R>(&self, f: impl FnOnce(&Kind) -> R) -> R {
        let _g = SYNC.lock();
        f(unsafe { &*self.kind.get() })
    }
}

fn tid() -> u32 {
    teb_get(TEB_TID)
}

/// Can a wait by `tid` be satisfied now? (Under the lock.)
fn ready(k: &Kind, tid: u32) -> bool {
    match k {
        Kind::Event { signaled, .. } => *signaled,
        Kind::Mutex { owner, .. } => *owner == 0 || *owner == tid,
        Kind::Semaphore { count, .. } => *count > 0,
        Kind::Thread { done, .. } | Kind::Process { done, .. } => *done,
        Kind::Input { ready } => *ready,
        Kind::Shared(_) => false,
    }
}

/// Can a wait by (`pid`, `tid`) on a shared object be satisfied now?
/// (Under the table's mutex.)
fn shared_ready(e: &crate::shared::Entry, pid: u32, tid: u32) -> bool {
    match e.kind {
        crate::shared::EVENT | crate::shared::SEMAPHORE => e.state > 0,
        crate::shared::MUTEX => e.owner_pid == 0 || (e.owner_pid == pid && e.owner_tid == tid),
        _ => false,
    }
}

/// Take what a satisfied wait takes from a shared object: true if it was
/// a mutex abandoned by its owner.
fn shared_consume(e: &mut crate::shared::Entry, pid: u32, tid: u32) -> bool {
    match e.kind {
        crate::shared::EVENT if e.manual == 0 => e.state = 0,
        crate::shared::SEMAPHORE => e.state -= 1,
        crate::shared::MUTEX => {
            e.owner_pid = pid;
            e.owner_tid = tid;
            e.count += 1;
            return core::mem::take(&mut e.abandoned) != 0;
        }
        _ => {}
    }
    false
}

/// Take what a satisfied wait takes. (Under the lock.)
fn consume(k: &mut Kind, tid: u32) {
    match k {
        Kind::Event { manual: false, signaled } => *signaled = false,
        Kind::Mutex { owner, count } => {
            *owner = tid;
            *count += 1;
        }
        Kind::Semaphore { count, .. } => *count -= 1,
        _ => {}
    }
}

/// Look whether children waited on have ended, and whether the console has
/// input (outside the lock).
fn poll_processes(objs: &[Arc<Waitable>]) -> bool {
    let mut any = false;
    for o in objs {
        if o.read(|k| matches!(k, Kind::Input { .. })) {
            let now = crate::console::input_waits();
            o.update(|k| *k = Kind::Input { ready: now });
            any = true;
            continue;
        }
        let pid = o.read(|k| match k {
            Kind::Process { pid, done: false, .. } => Some(*pid),
            _ => None,
        });
        if let Some(pid) = pid {
            any = true;
            if let Some(code) = crate::process::child_ended(pid) {
                o.update(|k| {
                    if let Kind::Process { done, code: c, .. } = k {
                        *done = true;
                        *c = code;
                    }
                });
            }
        }
    }
    any
}

/// Each thread's OS/2 event semaphore for its waits, by thread ID.
static EVENTS: Global<Vec<u32>> = Global::new(Vec::new());

fn thread_event() -> u32 {
    let t = tid() as usize;
    let ev = EVENTS.with(|v| v.get(t).copied().unwrap_or(0));
    if ev != 0 {
        return ev;
    }
    let mut h = 0;
    unsafe { os2::DosCreateEventSem(core::ptr::null(), &mut h, 0, 0) };
    EVENTS.with(|v| {
        if v.len() <= t {
            v.resize(t + 1, 0);
        }
        v[t] = h;
    });
    h
}

fn now_ms() -> u32 {
    let mut ms = 0u32;
    unsafe { os2::DosQuerySysInfo(14, 14, &mut ms, 4) };
    ms
}

/// Wait for one (`all` false) or all of `objs`: WAIT_OBJECT_0 + i,
/// WAIT_TIMEOUT.
pub fn wait(objs: &[Arc<Waitable>], all: bool, timeout: u32) -> u32 {
    wait_for(objs, all, timeout, false)
}

/// As [`wait`]; an alertable wait also ends (WAIT_IO_COMPLETION) when
/// there are asynchronous procedure calls for the thread, having run
/// them.
fn wait_for(objs: &[Arc<Waitable>], all: bool, timeout: u32, alertable: bool) -> u32 {
    let me = tid();
    let start = now_ms();
    let has_process = objs.iter().any(|o| o.read(|k| matches!(k, Kind::Process { .. } | Kind::Input { .. })));
    let me_pid = crate::shared::pid();
    loop {
        if has_process {
            poll_processes(objs);
        }
        let ev;
        // The shared objects' semaphores to wait on too, and whether a
        // mutex another process owns is among them (its owner may end).
        let mut sems: Vec<u32> = Vec::new();
        let mut foreign_owner = false;
        {
            let _g = SYNC.lock();
            // (An object can become a shared one meanwhile: dup.rs.)
            let has_shared = objs.iter().any(|o| matches!(unsafe { &*o.kind.get() }, Kind::Shared(_)));
            let mut check = |mut t: Option<&mut [crate::shared::Entry]>| -> Option<u32> {
                let shared = |o: &Arc<Waitable>| match unsafe { &*o.kind.get() } {
                    Kind::Shared(s) => Some(s.slot),
                    _ => None,
                };
                let mut states: Vec<bool> = Vec::new();
                for o in objs {
                    states.push(match (shared(o), t.as_deref_mut()) {
                        (Some(i), Some(t)) => {
                            let e = &mut t[i];
                            // A mutex whose owner ended is abandoned.
                            if e.kind == crate::shared::MUTEX && e.owner_pid != 0 && e.owner_pid != me_pid && !crate::shared::alive(e.owner_pid) {
                                crate::shared::abandon(e);
                            }
                            shared_ready(e, me_pid, me)
                        }
                        _ => ready(unsafe { &*o.kind.get() }, me),
                    });
                }
                let take = |o: &Arc<Waitable>, t: &mut Option<&mut [crate::shared::Entry]>| match (shared(o), t.as_deref_mut()) {
                    (Some(i), Some(t)) => shared_consume(&mut t[i], me_pid, me),
                    _ => {
                        consume(unsafe { &mut *o.kind.get() }, me);
                        false
                    }
                };
                if all {
                    if states.iter().all(|&r| r) {
                        let mut abandoned = false;
                        for o in objs {
                            abandoned |= take(o, &mut t);
                        }
                        return Some(if abandoned { WAIT_ABANDONED_0 } else { WAIT_OBJECT_0 });
                    }
                } else if let Some(i) = states.iter().position(|&r| r) {
                    let abandoned = take(&objs[i], &mut t);
                    return Some(if abandoned { WAIT_ABANDONED_0 } else { WAIT_OBJECT_0 } + i as u32);
                }
                if alertable && unsafe { &*APCS.0.get() }.iter().any(|a| a.tid == me) {
                    return Some(WAIT_IO_COMPLETION);
                }
                let elapsed = now_ms().wrapping_sub(start);
                if timeout != INFINITE && elapsed >= timeout {
                    return Some(WAIT_TIMEOUT);
                }
                // To wait: the shared objects' semaphores, reset while
                // their state cannot change.
                for o in objs {
                    if let (Some(i), Kind::Shared(s)) = (shared(o), unsafe { &*o.kind.get() }) {
                        let mut n = 0;
                        unsafe { os2::DosResetEventSem(s.sem(), &mut n) };
                        sems.push(s.sem());
                        if let Some(t) = t.as_deref() {
                            foreign_owner |= t[i].kind == crate::shared::MUTEX && t[i].owner_pid != 0 && t[i].owner_pid != me_pid;
                        }
                    }
                }
                None
            };
            let r = if has_shared { crate::shared::locked(|t| check(Some(t))).flatten() } else { check(None) };
            if let Some(r) = r {
                drop(_g);
                if r == WAIT_IO_COMPLETION {
                    run_apcs();
                }
                return r;
            }
            ev = thread_event();
            let mut n = 0;
            unsafe { os2::DosResetEventSem(ev, &mut n) };
            for o in objs {
                unsafe { (*o.waiters.get()).push(ev) };
            }
        }
        let left = if timeout == INFINITE { INFINITE } else { timeout - now_ms().wrapping_sub(start).min(timeout) };
        let ms = if has_process { left.min(20) } else if foreign_owner { left.min(250) } else { left };
        if sems.is_empty() {
            unsafe { os2::DosWaitEventSem(ev, ms) };
        } else {
            wait_any(ev, &sems, ms);
        }
        let _g = SYNC.lock();
        for o in objs {
            let w = unsafe { &mut *o.waiters.get() };
            if let Some(i) = w.iter().position(|&x| x == ev) {
                w.swap_remove(i);
            }
        }
    }
}

// ---- Asynchronous procedure calls ----

/// One queued for thread `tid`: QueueUserAPC's function with its
/// parameter, or a ReadFileEx's completion routine with the error, the
/// count and the OVERLAPPED.
struct Apc {
    tid: u32,
    func: usize,
    args: [usize; 3],
    completion: bool,
    /// ... of a socket's call, which has a fourth argument (flags).
    socket: bool,
}

/// Those queued, oldest first (under SYNC).
struct Apcs(UnsafeCell<Vec<Apc>>);
unsafe impl Sync for Apcs {}
static APCS: Apcs = Apcs(UnsafeCell::new(Vec::new()));

fn queue_apc(a: Apc) {
    let ev = EVENTS.with(|v| v.get(a.tid as usize).copied().unwrap_or(0));
    let _g = SYNC.lock();
    unsafe { &mut *APCS.0.get() }.push(a);
    if ev != 0 {
        unsafe { os2::DosPostEventSem(ev) };
    }
}

/// A completion routine's call, for the calling thread's next alertable
/// wait.
pub fn queue_completion(func: usize, error: u32, n: u32, ov: usize) {
    queue_completion_for(tid(), func, error, n, ov);
}

/// The same for thread `tid`.
pub fn queue_completion_for(tid: u32, func: usize, error: u32, n: u32, ov: usize) {
    queue_apc(Apc { tid, func, args: [error as usize, n as usize, ov], completion: true, socket: false });
}

/// The same for a socket's call.
pub fn queue_socket_completion(tid: u32, func: usize, error: u32, n: u32, ov: usize) {
    queue_apc(Apc { tid, func, args: [error as usize, n as usize, ov], completion: true, socket: true });
}

/// Run the calling thread's.
fn run_apcs() {
    let me = tid();
    loop {
        let a = {
            let _g = SYNC.lock();
            let q = unsafe { &mut *APCS.0.get() };
            let Some(i) = q.iter().position(|a| a.tid == me) else { return };
            q.remove(i)
        };
        unsafe {
            if a.socket {
                let f: extern "stdcall" fn(u32, u32, usize, u32) = core::mem::transmute(a.func);
                f(a.args[0] as u32, a.args[1] as u32, a.args[2], 0);
            } else if a.completion {
                let f: extern "stdcall" fn(u32, u32, usize) = core::mem::transmute(a.func);
                f(a.args[0] as u32, a.args[1] as u32, a.args[2]);
            } else {
                let f: extern "stdcall" fn(usize) = core::mem::transmute(a.func);
                f(a.args[0]);
            }
        }
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn QueueUserAPC(func: usize, thread: u32, data: usize) -> u32 {
    let t = objects(&[thread]).and_then(|o| {
        o[0].read(|k| match k {
            Kind::Thread { tid, done: false, .. } => Some(*tid),
            _ => None,
        })
    });
    let Some(t) = t else { return fail(err::INVALID_HANDLE, 0) };
    queue_apc(Apc { tid: t, func, args: [data, 0, 0], completion: false, socket: false });
    1
}

unsafe extern "C" {
    #[link_name = "DOSCALLS.339"]
    fn DosCloseMuxWaitSem(hmux: u32) -> u32;
}

/// Wait until any of the thread's semaphore `ev` and the shared objects'
/// `sems` is posted, or `ms` pass.
fn wait_any(ev: u32, sems: &[u32], ms: u32) {
    let mut recs: Vec<os2::SemRecord> = alloc::vec![os2::SemRecord { hsem: ev, user: 0 }];
    for &s in sems {
        if !recs.iter().any(|r| r.hsem == s) {
            recs.push(os2::SemRecord { hsem: s, user: 0 });
        }
    }
    let mut mux = 0u32;
    // DCMW_WAIT_ANY
    if unsafe { os2::DosCreateMuxWaitSem(core::ptr::null(), &mut mux, recs.len() as u32, recs.as_ptr(), 2) } != 0 {
        unsafe { os2::DosSleep(ms.min(10)) };
        return;
    }
    let mut user = 0u32;
    unsafe { os2::DosWaitMuxWaitSem(mux, ms, &mut user) };
    unsafe { DosCloseMuxWaitSem(mux) };
}

/// W32WAIT=1 in the environment: waits and sleeps on the log with the
/// return addresses on the stack (a program that stops responding).
fn trace_wait(what: &str, a: u32) {
    use core::sync::atomic::{AtomicU32, Ordering::Relaxed};
    static ON: AtomicU32 = AtomicU32::new(2);
    static LAST: AtomicU32 = AtomicU32::new(0);
    static REPEAT: AtomicU32 = AtomicU32::new(0);
    unsafe extern "system" {
        #[link_name = "DOSCALLS.227"]
        fn DosScanEnv(name: *const u8, value: *mut *const u8) -> u32;
    }
    if ON.load(Relaxed) == 2 {
        let mut v: *const u8 = core::ptr::null();
        let on = unsafe { DosScanEnv(b"W32WAIT\0".as_ptr(), &mut v) } == 0 && !v.is_null() && unsafe { *v } != b'0';
        ON.store(on as u32, Relaxed);
    }
    if ON.load(Relaxed) == 0 {
        return;
    }
    unsafe extern "stdcall" {
        #[link_name = "W32NTDLL.RtlCaptureStackBackTrace"]
        fn RtlCaptureStackBackTrace(skip: u32, n: u32, out: *mut usize, hash: *mut u32) -> u32;
    }
    let mut rets = [0usize; 10];
    let n = unsafe { RtlCaptureStackBackTrace(0, rets.len() as u32, rets.as_mut_ptr(), core::ptr::null_mut()) } as usize;
    let sig = rets[..n].iter().fold(a ^ what.len() as u32, |h, &r| h.rotate_left(5) ^ r as u32);
    if LAST.swap(sig, Relaxed) == sig {
        let r = REPEAT.fetch_add(1, Relaxed) + 1;
        if r % 500 != 0 {
            return;
        }
    } else {
        REPEAT.store(0, Relaxed);
    }
    let mut line = alloc::format!("w32wait: {what} {a:#x} x{}:", REPEAT.load(Relaxed));
    for r in &rets[..n] {
        line.push_str(&alloc::format!(" {r:08x}"));
    }
    crate::trace(line.as_bytes());
}

/// [`wait`] for one object, alertable.
pub fn wait_alertable(o: &Arc<Waitable>, timeout: u32) -> u32 {
    wait_for(core::slice::from_ref(o), false, timeout, true)
}

/// What a handle (or pseudo handle) to wait on is.
pub fn object(h: u32) -> Option<Arc<Waitable>> {
    objects(&[h])?.pop()
}

/// SignalObjectAndWait(signal, wait, ms, alertable).
#[unsafe(no_mangle)]
pub extern "stdcall" fn SignalObjectAndWait(signal: u32, h: u32, ms: u32, alertable: i32) -> u32 {
    let saved = crate::misc::GetLastError();
    if SetEvent(signal) == FALSE && ReleaseMutex(signal) == FALSE && ReleaseSemaphore(signal, 1, core::ptr::null_mut()) == FALSE {
        return WAIT_FAILED;
    }
    crate::set_error(saved);
    WaitForSingleObjectEx(h, ms, alertable)
}

fn objects(hs: &[u32]) -> Option<Vec<Arc<Waitable>>> {
    hs.iter()
        .map(|&h| match h {
            crate::handles::CURRENT_PROCESS => Some(crate::process::current_process_object()),
            CURRENT_THREAD => current_thread_object(),
            // (A file is always signalled here, as one without an operation
            // under way: overlapped.rs has events of its own.)
            _ => handles::waitable(h).or_else(|| {
                let hf = handles::file(h)?;
                let input = crate::console::is_console(hf) && crate::console::is_input(hf);
                Some(Waitable::new(if input { Kind::Input { ready: false } } else { Kind::Event { manual: true, signaled: true } }))
            }),
        })
        .collect()
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WaitForSingleObject(h: u32, timeout: u32) -> u32 {
    trace_wait("WaitForSingleObject", h);
    let Some(o) = objects(&[h]) else { return fail(err::INVALID_HANDLE, WAIT_FAILED) };
    wait(&o, false, timeout)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WaitForSingleObjectEx(h: u32, timeout: u32, alertable: i32) -> u32 {
    trace_wait("WaitForSingleObjectEx", h);
    let Some(o) = objects(&[h]) else { return fail(err::INVALID_HANDLE, WAIT_FAILED) };
    wait_for(&o, false, timeout, alertable != 0)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WaitForMultipleObjects(n: u32, hs: *const usize, all: i32, timeout: u32) -> u32 {
    unsafe { WaitForMultipleObjectsEx(n, hs, all, timeout, FALSE) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WaitForMultipleObjectsEx(n: u32, hs: *const usize, all: i32, timeout: u32, alertable: i32) -> u32 {
    if n == 0 || n > 64 || hs.is_null() {
        return fail(err::INVALID_PARAMETER, WAIT_FAILED);
    }
    let hs: Vec<u32> = unsafe { core::slice::from_raw_parts(hs, n as usize) }.iter().map(|&h| h as u32).collect();
    trace_wait("WaitForMultipleObjects", hs[0]);
    let Some(o) = objects(&hs) else { return fail(err::INVALID_HANDLE, WAIT_FAILED) };
    wait_for(&o, all != 0, timeout, alertable != 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Sleep(ms: u32) {
    trace_wait("Sleep", ms);
    unsafe { os2::DosSleep(ms) };
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SleepEx(ms: u32, alertable: i32) -> u32 {
    if alertable != 0 {
        let r = wait_for(&[], false, ms, true);
        return if r == WAIT_IO_COMPLETION { r } else { 0 };
    }
    unsafe { os2::DosSleep(ms) };
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SwitchToThread() -> i32 {
    unsafe { os2::DosSleep(0) };
    TRUE
}

// ---- Events, mutexes, semaphores ----

/// A named object (shared between processes, shared.rs) or a new
/// unnamed one.
fn named(name: *const u8, kind: u32, init: impl FnOnce(&mut crate::shared::Entry), make: impl FnOnce() -> Arc<Waitable>) -> u32 {
    if name.is_null() || unsafe { *name } == 0 {
        crate::set_error(0);
        return handles::add(Obj::Wait(make()));
    }
    crate::shared::create(unsafe { crate::cstr(name) }, kind, init)
}

fn open_named(name: *const u8, kind: u32) -> u32 {
    if name.is_null() {
        return fail(err::INVALID_PARAMETER, 0);
    }
    crate::shared::open_existing(unsafe { crate::cstr(name) }, kind)
}

/// The shared object behind a handle, if it is one of `kind`.
fn with_shared<R>(h: u32, kind: u32, f: impl FnOnce(&crate::shared::Shared) -> R) -> Option<Option<R>> {
    let o = handles::waitable(h)?;
    let _g = SYNC.lock();
    match unsafe { &*o.kind.get() } {
        Kind::Shared(s) => Some(crate::shared::locked(|t| t[s.slot].kind == kind).unwrap_or(false).then(|| f(s))),
        _ => None,
    }
}

fn wide_name(name: *const u16) -> Vec<u8> {
    if name.is_null() {
        return Vec::new();
    }
    crate::z(&crate::text::from_wide(unsafe { crate::wstr(name) }))
}

fn name_ptr(v: &[u8]) -> *const u8 {
    if v.is_empty() { core::ptr::null() } else { v.as_ptr() }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateEventA(sa: usize, manual: i32, initial: i32, name: *const u8) -> usize {
    let h = crate::handle(named(
        name,
        crate::shared::EVENT,
        |e| {
            e.manual = (manual != 0) as u32;
            e.state = (initial != 0) as i32;
        },
        || Waitable::new(Kind::Event { manual: manual != 0, signaled: initial != 0 }),
    ));
    handles::with_sa(h, sa)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateEventW(sa: usize, manual: i32, initial: i32, name: *const u16) -> usize {
    let n = wide_name(name);
    CreateEventA(sa, manual, initial, name_ptr(&n))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OpenEventA(_access: u32, inherit: i32, name: *const u8) -> usize {
    handles::inheritable(open_event(name), inherit)
}

fn open_event(name: *const u8) -> usize {
    crate::handle(open_named(name, crate::shared::EVENT))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OpenEventW(access: u32, inherit: i32, name: *const u16) -> usize {
    let n = wide_name(name);
    OpenEventA(access, inherit, name_ptr(&n))
}

fn event_op(h: u32, f: fn(&mut bool, bool)) -> i32 {
    // A named event: its state is shared.
    match with_shared(h, crate::shared::EVENT, |s| {
        crate::shared::update(s, |e| {
            let mut sig = e.state != 0;
            f(&mut sig, e.manual != 0);
            e.state = sig as i32;
        })
    }) {
        Some(Some(())) => return TRUE,
        Some(None) => return fail(err::INVALID_HANDLE, FALSE),
        None => {}
    }
    let Some(o) = handles::waitable(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    let ok = o.update(|k| match k {
        Kind::Event { signaled, manual } => {
            f(signaled, *manual);
            true
        }
        _ => false,
    });
    if ok { TRUE } else { fail(err::INVALID_HANDLE, FALSE) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetEvent(h: u32) -> i32 {
    event_op(h, |s, _| *s = true)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ResetEvent(h: u32) -> i32 {
    event_op(h, |s, _| *s = false)
}

/// PulseEvent: wakes the waiters there are (approximately: signalled for
/// a moment).
#[unsafe(no_mangle)]
pub extern "stdcall" fn PulseEvent(h: u32) -> i32 {
    let r = event_op(h, |s, _| *s = true);
    unsafe { os2::DosSleep(0) };
    event_op(h, |s, _| *s = false);
    r
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateMutexA(sa: usize, owned: i32, name: *const u8) -> usize {
    let me = tid();
    let pid = crate::shared::pid();
    let h = named(
        name,
        crate::shared::MUTEX,
        |e| {
            if owned != 0 {
                e.owner_pid = pid;
                e.owner_tid = me;
                e.count = 1;
            }
        },
        || Waitable::new(Kind::Mutex { owner: if owned != 0 { me } else { 0 }, count: (owned != 0) as u32 }),
    );
    handles::with_sa(crate::handle(h), sa)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateMutexW(sa: usize, owned: i32, name: *const u16) -> usize {
    let n = wide_name(name);
    CreateMutexA(sa, owned, name_ptr(&n))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OpenMutexA(_access: u32, inherit: i32, name: *const u8) -> usize {
    handles::inheritable(open_mutex(name), inherit)
}

fn open_mutex(name: *const u8) -> usize {
    crate::handle(open_named(name, crate::shared::MUTEX))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OpenMutexW(access: u32, inherit: i32, name: *const u16) -> usize {
    let n = wide_name(name);
    OpenMutexA(access, inherit, name_ptr(&n))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ReleaseMutex(h: u32) -> i32 {
    let me = tid();
    let pid = crate::shared::pid();
    match with_shared(h, crate::shared::MUTEX, |s| {
        crate::shared::update(s, |e| {
            if e.owner_pid != pid || e.owner_tid != me || e.count == 0 {
                return false;
            }
            e.count -= 1;
            if e.count == 0 {
                e.owner_pid = 0;
                e.owner_tid = 0;
            }
            true
        })
    }) {
        Some(Some(true)) => return TRUE,
        Some(Some(false)) => return fail(err::NOT_OWNER, FALSE),
        Some(None) => return fail(err::INVALID_HANDLE, FALSE),
        None => {}
    }
    let Some(o) = handles::waitable(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    let ok = o.update(|k| match k {
        Kind::Mutex { owner, count } if *owner == me && *count > 0 => {
            *count -= 1;
            if *count == 0 {
                *owner = 0;
            }
            true
        }
        _ => false,
    });
    if ok { TRUE } else { fail(err::NOT_OWNER, FALSE) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateSemaphoreA(sa: usize, initial: i32, max: i32, name: *const u8) -> usize {
    if max <= 0 || initial < 0 || initial > max {
        return fail(err::INVALID_PARAMETER, 0);
    }
    let h = crate::handle(named(
        name,
        crate::shared::SEMAPHORE,
        |e| {
            e.state = initial;
            e.max = max;
        },
        || Waitable::new(Kind::Semaphore { count: initial, max }),
    ));
    handles::with_sa(h, sa)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateSemaphoreW(sa: usize, initial: i32, max: i32, name: *const u16) -> usize {
    let n = wide_name(name);
    CreateSemaphoreA(sa, initial, max, name_ptr(&n))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OpenSemaphoreA(_access: u32, inherit: i32, name: *const u8) -> usize {
    handles::inheritable(open_semaphore(name), inherit)
}

fn open_semaphore(name: *const u8) -> usize {
    crate::handle(open_named(name, crate::shared::SEMAPHORE))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn OpenSemaphoreW(access: u32, inherit: i32, name: *const u16) -> usize {
    let n = wide_name(name);
    OpenSemaphoreA(access, inherit, name_ptr(&n))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ReleaseSemaphore(h: u32, n: i32, prev: *mut i32) -> i32 {
    let shared = with_shared(h, crate::shared::SEMAPHORE, |s| {
        crate::shared::update(s, |e| {
            (n > 0 && e.state + n <= e.max).then(|| {
                let p = e.state;
                e.state += n;
                p
            })
        })
    });
    let r = match shared {
        Some(Some(r)) => r,
        Some(None) => return fail(err::INVALID_HANDLE, FALSE),
        None => {
            let Some(o) = handles::waitable(h) else { return fail(err::INVALID_HANDLE, FALSE) };
            o.update(|k| match k {
        Kind::Semaphore { count, max } if n > 0 && *count + n <= *max => {
            let p = *count;
            *count += n;
            Some(p)
        }
        _ => None,
    })
        }
    };
    match r {
        Some(p) => {
            if !prev.is_null() {
                unsafe { *prev = p };
            }
            TRUE
        }
        None => fail(err::TOO_MANY_POSTS, FALSE),
    }
}

/// Rs2W32QueryEvent(event, [manual, signaled]), for NtQueryEvent and
/// NtQueryTimer: false for another object.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Rs2W32QueryEvent(h: u32, out: *mut [u32; 2]) -> i32 {
    let v = match with_shared(h, crate::shared::EVENT, |s| crate::shared::update(s, |e| Some([e.manual, (e.state != 0) as u32]))) {
        Some(v) => v.flatten(),
        None => handles::waitable(h).and_then(|o| {
            o.read(|k| match k {
                Kind::Event { manual, signaled } => Some([*manual as u32, *signaled as u32]),
                _ => None,
            })
        }),
    };
    let Some(v) = v else { return fail(err::INVALID_HANDLE, FALSE) };
    unsafe { *out = v };
    TRUE
}

/// Rs2W32QuerySemaphore(h, out), for NTDLL's NtQuerySemaphore: its count
/// and the most that can be.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn Rs2W32QuerySemaphore(h: u32, out: *mut [i32; 2]) -> i32 {
    let shared = with_shared(h, crate::shared::SEMAPHORE, |s| crate::shared::update(s, |e| Some([e.state, e.max])));
    let v = match shared {
        Some(v) => v.flatten(),
        None => handles::waitable(h).and_then(|o| {
            o.update(|k| match k {
                Kind::Semaphore { count, max } => Some([*count, *max]),
                _ => None,
            })
        }),
    };
    let Some(v) = v else { return fail(err::INVALID_HANDLE, FALSE) };
    unsafe { *out = v };
    TRUE
}

// ---- Critical sections ----

/// CRITICAL_SECTION: DebugInfo, LockCount (-1 free), RecursionCount,
/// OwningThread, LockSemaphore (here a Waitable semaphore, made when
/// first needed), SpinCount.
#[repr(C)]
pub struct CriticalSection {
    debug: usize,
    lock_count: AtomicI32,
    recursion: u32,
    owner: AtomicUsize,
    sem: AtomicUsize,
    spin: usize,
}

fn cs_sem(cs: &CriticalSection) -> Arc<Waitable> {
    let p = cs.sem.load(Ordering::Acquire);
    if p != 0 {
        unsafe { Arc::increment_strong_count(p as *const Waitable) };
        return unsafe { Arc::from_raw(p as *const Waitable) };
    }
    let w = Waitable::new(Kind::Semaphore { count: 0, max: i32::MAX });
    let raw = Arc::into_raw(w.clone()) as usize;
    match cs.sem.compare_exchange(0, raw, Ordering::AcqRel, Ordering::Acquire) {
        Ok(_) => w,
        Err(other) => {
            unsafe { drop(Arc::from_raw(raw as *const Waitable)) };
            unsafe { Arc::increment_strong_count(other as *const Waitable) };
            unsafe { Arc::from_raw(other as *const Waitable) }
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn InitializeCriticalSection(cs: *mut CriticalSection) {
    unsafe {
        cs.write(CriticalSection { debug: 0, lock_count: AtomicI32::new(-1), recursion: 0, owner: AtomicUsize::new(0), sem: AtomicUsize::new(0), spin: 0 });
    }
}

/// The spin count there was.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SetCriticalSectionSpinCount(cs: *mut CriticalSection, spin: u32) -> u32 {
    unsafe { core::mem::replace(&mut (*cs).spin, spin as usize) as u32 }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn InitializeCriticalSectionAndSpinCount(cs: *mut CriticalSection, spin: u32) -> i32 {
    unsafe {
        InitializeCriticalSection(cs);
        (*cs).spin = spin as usize;
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DeleteCriticalSection(cs: *mut CriticalSection) {
    let c = unsafe { &*cs };
    let p = c.sem.swap(0, Ordering::AcqRel);
    if p != 0 {
        unsafe { drop(Arc::from_raw(p as *const Waitable)) };
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn EnterCriticalSection(cs: *mut CriticalSection) {
    let c = unsafe { &mut *cs };
    let me = tid();
    if c.lock_count.fetch_add(1, Ordering::AcqRel) != -1 {
        if c.owner.load(Ordering::Acquire) == me as usize {
            c.recursion += 1;
            return;
        }
        let s = cs_sem(c);
        wait(core::slice::from_ref(&s), false, INFINITE);
    }
    c.owner.store(me as usize, Ordering::Release);
    c.recursion = 1;
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn TryEnterCriticalSection(cs: *mut CriticalSection) -> i32 {
    let c = unsafe { &mut *cs };
    let me = tid();
    if c.lock_count.compare_exchange(-1, 0, Ordering::AcqRel, Ordering::Acquire).is_ok() {
        c.owner.store(me as usize, Ordering::Release);
        c.recursion = 1;
        return TRUE;
    }
    if c.owner.load(Ordering::Acquire) == me as usize {
        c.lock_count.fetch_add(1, Ordering::AcqRel);
        c.recursion += 1;
        return TRUE;
    }
    FALSE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn LeaveCriticalSection(cs: *mut CriticalSection) {
    let c = unsafe { &mut *cs };
    if c.recursion > 1 {
        c.recursion -= 1;
        c.lock_count.fetch_sub(1, Ordering::AcqRel);
        return;
    }
    c.recursion = 0;
    c.owner.store(0, Ordering::Release);
    if c.lock_count.fetch_sub(1, Ordering::AcqRel) > 0 {
        // Someone waits: let one in.
        let s = cs_sem(c);
        s.update(|k| {
            if let Kind::Semaphore { count, .. } = k {
                *count += 1;
            }
        });
    }
}

// ---- Interlocked ----

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn InterlockedIncrement(p: *const AtomicI32) -> i32 {
    unsafe { (*p).fetch_add(1, Ordering::SeqCst) + 1 }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn InterlockedDecrement(p: *const AtomicI32) -> i32 {
    unsafe { (*p).fetch_sub(1, Ordering::SeqCst) - 1 }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn InterlockedExchange(p: *const AtomicI32, v: i32) -> i32 {
    unsafe { (*p).swap(v, Ordering::SeqCst) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn InterlockedExchangeAdd(p: *const AtomicI32, v: i32) -> i32 {
    unsafe { (*p).fetch_add(v, Ordering::SeqCst) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn InterlockedCompareExchange(p: *const AtomicI32, v: i32, cmp: i32) -> i32 {
    match unsafe { (*p).compare_exchange(cmp, v, Ordering::SeqCst, Ordering::SeqCst) } {
        Ok(x) | Err(x) => x,
    }
}

// ---- TLS slots (TlsAlloc) ----

const PTR: usize = size_of::<usize>();
const TLS_SLOTS: u32 = 64;
pub const TLS_OUT_OF_INDEXES: u32 = 0xffff_ffff;
static TLS_USED: AtomicU32 = AtomicU32::new(0);
static TLS_USED_HI: AtomicU32 = AtomicU32::new(0);

fn tls_word(i: u32) -> &'static AtomicU32 {
    if i < 32 { &TLS_USED } else { &TLS_USED_HI }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn TlsAlloc() -> u32 {
    for i in 0..TLS_SLOTS {
        let bit = 1 << (i % 32);
        if tls_word(i).fetch_or(bit, Ordering::AcqRel) & bit == 0 {
            // A new slot starts as NULL in every thread.
            for_each_thread_teb(|teb| unsafe { ((teb + TEB_TLS_SLOTS + i as usize * PTR) as *mut usize).write_volatile(0) });
            return i;
        }
    }
    fail(err::NOT_ENOUGH_MEMORY, TLS_OUT_OF_INDEXES)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn TlsFree(i: u32) -> i32 {
    if i >= TLS_SLOTS {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let bit = 1 << (i % 32);
    if tls_word(i).fetch_and(!bit, Ordering::AcqRel) & bit == 0 {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn TlsGetValue(i: u32) -> usize {
    if i >= TLS_SLOTS {
        return fail(err::INVALID_PARAMETER, 0);
    }
    crate::set_error(0);
    crate::teb_ptr(TEB_TLS_SLOTS + i as usize * PTR)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn TlsSetValue(i: u32, v: usize) -> i32 {
    if i >= TLS_SLOTS {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    crate::teb_set_ptr(TEB_TLS_SLOTS + i as usize * PTR, v);
    TRUE
}

/// Call `f` with the TEB address of each thread of the process.
fn for_each_thread_teb(f: impl Fn(usize)) {
    THREADS.with(|ts| {
        for t in ts.iter() {
            if let Some(tid) = t.read(|k| if let Kind::Thread { tid, done: false, .. } = k { Some(*tid) } else { None }) {
                f(crate::teb_of(tid));
            }
        }
    });
    f(crate::teb_of(1));
}

// ---- Threads ----

/// The threads CreateThread made (their objects, for ExitThread and the
/// thread's handle).
static THREADS: Global<Vec<Arc<Waitable>>> = Global::new(Vec::new());

struct Start {
    func: usize,
    param: usize,
    obj: Arc<Waitable>,
}

#[cfg(target_arch = "x86")]
core::arch::global_asm!(
    // The thread's first code (DosCreateThread): realign the stack for
    // Rust, then thread_main(param).
    ".globl rs2_w32_thread_entry",
    "rs2_w32_thread_entry:",
    "mov eax, [esp+4]",
    "and esp, -16",
    "sub esp, 12",
    "push eax",
    "call rs2_w32_thread_main",
    "ud2",
);

// (The kernel calls with the parameter in RDI.)
#[cfg(target_arch = "x86_64")]
core::arch::global_asm!(
    ".globl rs2_w32_thread_entry",
    ".def rs2_w32_thread_entry; .scl 2; .type 32; .endef",
    ".seh_proc rs2_w32_thread_entry",
    "rs2_w32_thread_entry:",
    "sub rsp, 40",
    ".seh_stackalloc 40",
    ".seh_endprologue",
    "mov rcx, rdi",
    "call rs2_w32_thread_main",
    "ud2",
    ".seh_endproc",
);

unsafe extern "C" {
    fn rs2_w32_thread_entry(param: u32);
    /// (Its parameter as wide as a pointer.)
    #[link_name = "DOSCALLS.311"]
    fn DosCreateThreadPtr(ptid: *mut u32, pfn: os2::ThreadFn, param: usize, flags: u32, cb_stack: u32) -> u32;
}

#[unsafe(no_mangle)]
extern "C" fn rs2_w32_thread_main(param: usize) -> ! {
    let s = unsafe { Box::from_raw(param as *mut Start) };
    unsafe { crate::Rs2W32ThreadAttach() };
    // Calls queued before it ran (QueueUserAPC on a suspended thread) come
    // before its function.
    run_apcs();
    let code = crate::call(s.func, s.param, 0, 0, 0);
    drop(s);
    ExitThread(code);
}

/// A thread of this process by its id (OpenThread).
pub fn thread_object(id: u32) -> Option<Arc<Waitable>> {
    if id == tid() {
        return current_thread_object();
    }
    THREADS.with(|ts| ts.iter().find(|t| t.read(|k| matches!(k, Kind::Thread { tid, done: false, .. } if *tid == id))).cloned())
}

pub fn current_thread_object() -> Option<Arc<Waitable>> {
    let me = tid();
    THREADS.with(|ts| {
        if let Some(t) = ts.iter().find(|t| t.read(|k| matches!(k, Kind::Thread { tid, done: false, .. } if *tid == me))) {
            return Some(t.clone());
        }
        // A thread CreateThread did not make (thread 1, OS/2 code's): its
        // object from now on.
        let o = Waitable::new(Kind::Thread { tid: me, done: false, code: STILL_ACTIVE });
        ts.push(o.clone());
        Some(o)
    })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateThread(_sa: usize, stack: usize, func: usize, param: usize, flags: u32, ptid: *mut u32) -> usize {
    let obj = Waitable::new(Kind::Thread { tid: 0, done: false, code: STILL_ACTIVE });
    let start = Box::into_raw(Box::new(Start { func, param, obj: obj.clone() }));
    // The stack: a megabyte unless the program asks for more
    // (STACK_SIZE_PARAM_IS_A_RESERVATION or not), committed (OS/2's
    // STACK_COMMITTED): the TEB's limit is then its bottom.
    let size = stack.max(0x10_0000).next_multiple_of(0x1000);
    // CREATE_SUSPENDED (4) is OS/2's CREATE_SUSPENDED (1).
    let os2flags = if flags & 4 != 0 { 1 } else { 0 } | 2;
    let mut t = 0u32;
    let entry: os2::ThreadFn = unsafe { core::mem::transmute(rs2_w32_thread_entry as *const ()) };
    // The new thread may look itself up before the list has it.
    let rc = THREADS.with(|ts| {
        let rc = unsafe { DosCreateThreadPtr(&mut t, entry, start as usize, os2flags, size as u32) };
        if rc == 0 {
            obj.update(|k| {
                if let Kind::Thread { tid, .. } = k {
                    *tid = t;
                }
            });
            // Ended threads nobody holds a handle to go.
            ts.retain(|x| Arc::strong_count(x) > 1 || x.read(|k| !matches!(k, Kind::Thread { done: true, .. })));
            ts.push(obj.clone());
        }
        rc
    });
    if rc != 0 {
        unsafe { drop(Box::from_raw(start)) };
        return fail(crate::win_error(rc), 0);
    }
    if !ptid.is_null() {
        unsafe { *ptid = t };
    }
    crate::handle(handles::add(Obj::Wait(obj)))
}

/// CreateRemoteThread: only in the calling process.
#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateRemoteThread(process: u32, sa: usize, stack: usize, func: usize, param: usize, flags: u32, ptid: *mut u32) -> usize {
    if crate::process::GetProcessId(process) != crate::process::GetCurrentProcessId() {
        return fail(err::NOT_SUPPORTED, 0);
    }
    CreateThread(sa, stack, func, param, flags, ptid)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ExitThread(code: u32) -> ! {
    fls_detach();
    unsafe { crate::Rs2W32ThreadDetach() };
    {
        // Thread IDs are used again.
        let me = tid();
        let _g = SYNC.lock();
        unsafe { &mut *APCS.0.get() }.retain(|a| a.tid != me);
    }
    // Its windows go (W32USER, if the process uses it).
    let mut hm = 0u32;
    let mut f = 0usize;
    if unsafe { os2::DosQueryModuleHandle(b"W32USER\0".as_ptr(), &mut hm) } == 0
        && unsafe { os2::DosQueryProcAddr(hm, 0, b"Rs2W32UserThreadEnd\0".as_ptr(), &mut f) } == 0
        && f != 0
    {
        let f: extern "stdcall" fn(u32) = unsafe { core::mem::transmute(f) };
        f(GetCurrentThreadId());
    }
    if let Some(o) = current_thread_object() {
        o.update(|k| {
            if let Kind::Thread { done, code: c, .. } = k {
                *done = true;
                *c = code;
            }
        });
    }
    unsafe { os2::DosExit(0, code) };
    loop {}
}

fn thread_tid(h: u32) -> Option<(u32, Arc<Waitable>)> {
    let o = if h == CURRENT_THREAD { current_thread_object()? } else { handles::waitable(h)? };
    let t = o.read(|k| if let Kind::Thread { tid, .. } = k { Some(*tid) } else { None })?;
    Some((t, o))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetExitCodeThread(h: u32, code: *mut u32) -> i32 {
    let Some((_, o)) = thread_tid(h) else {
        if h == CURRENT_THREAD {
            unsafe { *code = STILL_ACTIVE };
            return TRUE;
        }
        return fail(err::INVALID_HANDLE, FALSE);
    };
    let c = o.read(|k| if let Kind::Thread { code, .. } = k { *code } else { STILL_ACTIVE });
    unsafe { *code = c };
    TRUE
}

unsafe extern "C" {
    #[link_name = "DOSCALLS.111"]
    fn DosKillThread(tid: u32) -> u32;
    #[link_name = "RS2API.441"]
    fn Rs2W32SuspendThread(tid: u32, resume: u32, prev: *mut u32) -> u32;
    #[link_name = "RS2API.440"]
    fn Rs2W32ThreadContext(tid: u32, ctx: *mut u8, set: u32) -> u32;
}

/// Suspend (or resume) a thread: the suspend count there was.
fn suspend_count(t: u32, resume: u32) -> u32 {
    let mut prev = 0;
    if unsafe { Rs2W32SuspendThread(t, resume, &mut prev) } == 0 { prev } else { fail(err::INVALID_HANDLE, 0xffff_ffff) }
}

/// Get/SetThreadContext for a thread of this process, not the caller.
pub fn thread_context(h: u32, ctx: *mut u8, set: bool) -> i32 {
    let Some((t, _)) = thread_tid(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    match unsafe { Rs2W32ThreadContext(t, ctx, set as u32) } {
        0 => TRUE,
        rc => fail(crate::win_error(rc), FALSE),
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ResumeThread(h: u32) -> u32 {
    if let Some(prev) = crate::debug::suspend(h, false) {
        return prev;
    }
    // The first thread of a process CreateProcess started (its handle is
    // the process's): CREATE_SUSPENDED does not hold it, it runs already.
    if handles::waitable(h).is_some_and(|o| o.read(|k| matches!(k, Kind::Process { .. }))) {
        return 1;
    }
    let Some((t, _)) = thread_tid(h) else { return fail(err::INVALID_HANDLE, 0xffff_ffff) };
    suspend_count(t, 1)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SuspendThread(h: u32) -> u32 {
    if let Some(prev) = crate::debug::suspend(h, true) {
        return prev;
    }
    let Some((t, _)) = thread_tid(h) else { return fail(err::INVALID_HANDLE, 0xffff_ffff) };
    if t == tid() {
        return suspend_count(t, 0);
    }
    // Not in one of this DLL's locks, which the caller may need before it
    // resumes the thread (.NET's garbage collector stops threads anywhere;
    // Windows has those locks in its kernel).
    let held = (crate::teb_of(t) + crate::TEB_BUSY) as *const u32;
    let mut tries = 0;
    loop {
        let prev = suspend_count(t, 0);
        if prev != 0 || tries > 2000 || unsafe { held.read_volatile() } == 0 {
            return prev;
        }
        suspend_count(t, 1);
        unsafe { os2::DosSleep((tries > 20) as u32) };
        tries += 1;
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn TerminateThread(h: u32, code: u32) -> i32 {
    let Some((t, o)) = thread_tid(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    if t == tid() {
        ExitThread(code);
    }
    unsafe { DosKillThread(t) };
    o.update(|k| {
        if let Kind::Thread { done, code: c, .. } = k {
            *done = true;
            *c = code;
        }
    });
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCurrentThreadId() -> u32 {
    tid()
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetCurrentThread() -> usize {
    crate::handle(CURRENT_THREAD)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn GetThreadPriority(_h: u32) -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn SetThreadPriority(_h: u32, _p: i32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DisableThreadLibraryCalls(_h: usize) -> i32 {
    TRUE
}

/// SetThreadDescription(h, name): accepted (S_OK).
#[unsafe(no_mangle)]
pub extern "stdcall" fn SetThreadDescription(_h: u32, _name: *const u16) -> u32 {
    0
}

// Fiber-local storage: a thread's FLS is its TLS (a fiber's own it is
// not), with the slots' callbacks run for the values a thread ends with.

static FLS_CALLBACKS: Global<Vec<(u32, usize)>> = Global::new(Vec::new());

/// The callbacks of the ending thread's values.
fn fls_detach() {
    for (i, f) in FLS_CALLBACKS.with(|v| v.clone()) {
        let v = TlsGetValue(i);
        if v != 0 {
            TlsSetValue(i, 0);
            crate::call(f, v, 0, 0, 0);
        }
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FlsAlloc(callback: usize) -> u32 {
    let i = TlsAlloc();
    if i != 0xffff_ffff && callback != 0 {
        FLS_CALLBACKS.with(|v| v.push((i, callback)));
    }
    i
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FlsFree(i: u32) -> i32 {
    FLS_CALLBACKS.with(|v| v.retain(|x| x.0 != i));
    TlsFree(i)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FlsGetValue(i: u32) -> usize {
    TlsGetValue(i)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn FlsSetValue(i: u32, v: usize) -> i32 {
    TlsSetValue(i, v)
}

// ---- Slim reader/writer locks (Windows Vista's) ----
//
// The lock's one word: bit 0 an owner that writes, the rest the number of
// readers times two. A thread that has to wait gives way, then sleeps: it
// is for short stretches.

const SRW_WRITER: u32 = 1;

fn srw<'a>(p: *mut u32) -> &'a core::sync::atomic::AtomicU32 {
    unsafe { core::sync::atomic::AtomicU32::from_ptr(p) }
}

fn srw_wait(mut take: impl FnMut() -> bool) {
    let mut n = 0u32;
    while !take() {
        n += 1;
        unsafe { os2::DosSleep((n > 50) as u32) };
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn InitializeSRWLock(p: *mut u32) {
    srw(p).store(0, core::sync::atomic::Ordering::Release);
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn TryAcquireSRWLockExclusive(p: *mut u32) -> i32 {
    use core::sync::atomic::Ordering::{Acquire, Relaxed};
    srw(p).compare_exchange(0, SRW_WRITER, Acquire, Relaxed).is_ok() as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn TryAcquireSRWLockShared(p: *mut u32) -> i32 {
    use core::sync::atomic::Ordering::{Acquire, Relaxed};
    srw(p).try_update(Acquire, Relaxed, |v| (v & SRW_WRITER == 0).then(|| v + 2)).is_ok() as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AcquireSRWLockExclusive(p: *mut u32) {
    srw_wait(|| TryAcquireSRWLockExclusive(p) != 0);
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn AcquireSRWLockShared(p: *mut u32) {
    srw_wait(|| TryAcquireSRWLockShared(p) != 0);
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ReleaseSRWLockExclusive(p: *mut u32) {
    srw(p).fetch_and(!SRW_WRITER, core::sync::atomic::Ordering::Release);
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ReleaseSRWLockShared(p: *mut u32) {
    srw(p).fetch_sub(2, core::sync::atomic::Ordering::Release);
}
