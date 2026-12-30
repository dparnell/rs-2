//! Work handed to threads of the DLL's own: the thread pool
//! (QueueUserWorkItem), registered waits, timer queues; and I/O
//! completion ports.
//!
//! The pool's threads are made when no idle one is left and end after
//! half a minute without work. A registered wait has a thread of its own
//! while it lasts, a timer queue one for all its timers (a callback runs
//! on it with WT_EXECUTEINTIMERTHREAD, else in the pool).
//!
//! A completion port is a queue and a semaphore counting it. A file
//! associated with one has its transfers done at once, as all files
//! (file.rs), and their completions queued.

use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicUsize, Ordering};

use crate::handles::{self, Obj, INVALID_HANDLE_VALUE};
use crate::sync::{self, Kind, Waitable, INFINITE, WAIT_IO_COMPLETION, WAIT_OBJECT_0, WAIT_TIMEOUT};
use crate::{err, fail, Global, FALSE, TRUE};

fn event(manual: bool) -> Arc<Waitable> {
    Waitable::new(Kind::Event { manual, signaled: false })
}

fn post(e: &Waitable) {
    e.update(|k| {
        if let Kind::Event { signaled, .. } = k {
            *signaled = true;
        }
    });
}

fn release(s: &Waitable) {
    s.update(|k| {
        if let Kind::Semaphore { count, .. } = k {
            *count += 1;
        }
    });
}

/// Run `f(arg)` on a new thread, its handle closed.
fn thread(f: extern "stdcall" fn(usize) -> u32, arg: usize) -> bool {
    let h = sync::CreateThread(0, 0, f as *const () as usize, arg, 0, core::ptr::null_mut());
    if h == 0 {
        return false;
    }
    handles::CloseHandle(h as u32);
    true
}

// ---- The pool ----

/// A call the pool is to make, and what to do after it.
struct Work {
    func: usize,
    args: [usize; 2],
    done: Option<Arc<TimerBusy>>,
}

struct Pool {
    queue: VecDeque<Work>,
    idle: u32,
    items: Option<Arc<Waitable>>,
}

static POOL: Global<Pool> = Global::new(Pool { queue: VecDeque::new(), idle: 0, items: None });

const IDLE_MS: u32 = 30_000;

fn submit(w: Work) -> bool {
    let (items, more) = POOL.with(|p| {
        p.queue.push_back(w);
        let more = p.idle < p.queue.len() as u32;
        (p.items.get_or_insert_with(|| Waitable::new(Kind::Semaphore { count: 0, max: i32::MAX })).clone(), more)
    });
    release(&items);
    !more || thread(pool_thread, 0) || POOL.with(|p| p.idle > 0)
}

extern "stdcall" fn pool_thread(_: usize) -> u32 {
    let items = POOL.with(|p| {
        p.idle += 1;
        p.items.clone()
    });
    let Some(items) = items else { return 0 };
    loop {
        // Alertable, as the pool's I/O threads are (WT_EXECUTEINIOTHREAD).
        match sync::wait_alertable(&items, IDLE_MS) {
            WAIT_OBJECT_0 => {}
            WAIT_IO_COMPLETION => continue,
            _ => {
                POOL.with(|p| p.idle -= 1);
                return 0;
            }
        }
        let Some(w) = POOL.with(|p| {
            let w = p.queue.pop_front();
            p.idle -= w.is_some() as u32;
            w
        }) else {
            continue;
        };
        crate::call(w.func, w.args[0], w.args[1], 0, 0);
        if let Some(d) = w.done {
            d.end();
        }
        POOL.with(|p| p.idle += 1);
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn QueueUserWorkItem(func: usize, ctx: usize, _flags: u32) -> i32 {
    if submit(Work { func, args: [ctx, 0], done: None }) { TRUE } else { fail(err::NOT_ENOUGH_MEMORY, FALSE) }
}

// ---- Registered waits ----

struct RegisteredWait {
    object: Arc<Waitable>,
    func: usize,
    ctx: usize,
    ms: u32,
    once: bool,
    cancel: Arc<Waitable>,
    /// Signalled when the wait's thread has made its last callback.
    ended: Arc<Waitable>,
    tid: AtomicU32,
}

static WAITS: Global<Vec<(u32, Arc<RegisteredWait>)>> = Global::new(Vec::new());
static NEXT: AtomicU32 = AtomicU32::new(0x5741_0000);

extern "stdcall" fn wait_thread(p: usize) -> u32 {
    let w = unsafe { Arc::from_raw(p as *const RegisteredWait) };
    w.tid.store(sync::GetCurrentThreadId(), Ordering::Release);
    let objs = [w.cancel.clone(), w.object.clone()];
    loop {
        match sync::wait(&objs, false, w.ms) {
            1 => {
                crate::call(w.func, w.ctx, 0, 0, 0);
            }
            WAIT_TIMEOUT => {
                crate::call(w.func, w.ctx, 1, 0, 0);
            }
            _ => break,
        }
        if w.once {
            break;
        }
    }
    post(&w.ended);
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RegisterWaitForSingleObject(out: *mut usize, object: u32, func: usize, ctx: usize, ms: u32, flags: u32) -> i32 {
    let Some(o) = sync::object(object) else { return fail(err::INVALID_HANDLE, FALSE) };
    // WT_EXECUTEONLYONCE 8
    let w = Arc::new(RegisteredWait { object: o, func, ctx, ms, once: flags & 8 != 0, cancel: event(true), ended: event(true), tid: AtomicU32::new(0) });
    let h = NEXT.fetch_add(1, Ordering::Relaxed);
    unsafe { *out = h as usize };
    WAITS.with(|v| v.push((h, w.clone())));
    let p = Arc::into_raw(w) as usize;
    if !thread(wait_thread, p) {
        drop(unsafe { Arc::from_raw(p as *const RegisteredWait) });
        WAITS.with(|v| v.retain(|x| x.0 != h));
        return fail(err::NOT_ENOUGH_MEMORY, FALSE);
    }
    TRUE
}

/// UnregisterWaitEx(h, event): `event` is signalled when no callback runs
/// any more; INVALID_HANDLE_VALUE waits for that here.
#[unsafe(no_mangle)]
pub extern "stdcall" fn UnregisterWaitEx(h: u32, done: u32) -> i32 {
    let w = WAITS.with(|v| v.iter().position(|x| x.0 == h).map(|i| v.remove(i).1));
    let Some(w) = w else { return fail(err::INVALID_HANDLE, FALSE) };
    post(&w.cancel);
    // From its own callback there is nothing to wait for.
    let own = w.tid.load(Ordering::Acquire) == sync::GetCurrentThreadId();
    if done == INVALID_HANDLE_VALUE {
        if !own {
            sync::wait(&[w.ended.clone()], false, INFINITE);
        }
        return TRUE;
    }
    if done != 0 {
        if !own {
            sync::wait(&[w.ended.clone()], false, INFINITE);
        }
        sync::SetEvent(done);
        return TRUE;
    }
    if !own && sync::wait(&[w.ended.clone()], false, 0) == WAIT_TIMEOUT {
        // ERROR_IO_PENDING: a callback may still run.
        return fail(997, FALSE);
    }
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn UnregisterWait(h: u32) -> i32 {
    UnregisterWaitEx(h, 0)
}

// ---- Timer queues ----

/// How many of a timer's callbacks run, for DeleteTimerQueueTimer's wait.
struct TimerBusy {
    running: AtomicU32,
    idle: Arc<Waitable>,
}

impl TimerBusy {
    fn begin(&self) {
        self.running.fetch_add(1, Ordering::AcqRel);
    }
    fn end(&self) {
        if self.running.fetch_sub(1, Ordering::AcqRel) == 1 {
            post(&self.idle);
        }
    }
    fn wait(&self) {
        while self.running.load(Ordering::Acquire) != 0 {
            sync::wait(&[self.idle.clone()], false, 100);
        }
    }
}

struct Timer {
    id: u32,
    due: u32,
    period: u32,
    armed: bool,
    func: usize,
    ctx: usize,
    flags: u32,
    busy: Arc<TimerBusy>,
}

struct Queue {
    id: u32,
    timers: Vec<Timer>,
    changed: Arc<Waitable>,
    ended: bool,
}

static QUEUES: Global<Vec<Queue>> = Global::new(Vec::new());
/// The process's default queue (handle 0).
const DEFAULT: u32 = 0;

fn ms() -> u32 {
    crate::time::GetTickCount()
}

fn new_queue(id: u32) -> bool {
    let made = QUEUES.with(|qs| {
        if qs.iter().any(|q| q.id == id) {
            return false;
        }
        qs.push(Queue { id, timers: Vec::new(), changed: event(false), ended: false });
        true
    });
    !made || thread(timer_thread, id as usize)
}

extern "stdcall" fn timer_thread(id: usize) -> u32 {
    let id = id as u32;
    loop {
        let now = ms();
        // The timers due, and how long until the next.
        let step = QUEUES.with(|qs| {
            let i = qs.iter().position(|q| q.id == id)?;
            if qs[i].ended {
                qs.remove(i);
                return None;
            }
            let q = &mut qs[i];
            let mut due = Vec::new();
            let mut next = INFINITE;
            for t in q.timers.iter_mut().filter(|t| t.armed) {
                let left = t.due.wrapping_sub(now) as i32;
                if left <= 0 {
                    t.busy.begin();
                    due.push((t.func, t.ctx, t.flags, t.busy.clone()));
                    if t.period == 0 || t.flags & 8 != 0 {
                        t.armed = false;
                        continue;
                    }
                    t.due = now.wrapping_add(t.period);
                }
                next = next.min(t.due.wrapping_sub(now));
            }
            Some((due, next, q.changed.clone()))
        });
        let Some((due, next, changed)) = step else { return 0 };
        let ran = !due.is_empty();
        for (func, ctx, flags, busy) in due {
            // WT_EXECUTEINTIMERTHREAD 0x20
            if flags & 0x20 != 0 {
                crate::call(func, ctx, 1, 0, 0);
                busy.end();
            } else {
                submit(Work { func, args: [ctx, 1], done: Some(busy) });
            }
        }
        if !ran {
            sync::wait(&[changed], false, next);
        }
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateTimerQueue() -> usize {
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    if new_queue(id) { crate::handle(id) } else { fail(err::NOT_ENOUGH_MEMORY, 0) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CreateTimerQueueTimer(out: *mut usize, queue: u32, func: usize, ctx: usize, due: u32, period: u32, flags: u32) -> i32 {
    if queue == DEFAULT && !new_queue(DEFAULT) {
        return fail(err::NOT_ENOUGH_MEMORY, FALSE);
    }
    let id = NEXT.fetch_add(1, Ordering::Relaxed);
    // The handle is there before the first callback can look at it.
    unsafe { *out = id as usize };
    let changed = QUEUES.with(|qs| {
        let q = qs.iter_mut().find(|q| q.id == queue && !q.ended)?;
        let busy = Arc::new(TimerBusy { running: AtomicU32::new(0), idle: event(false) });
        q.timers.push(Timer { id, due: ms().wrapping_add(due), period, armed: due != INFINITE, func, ctx, flags, busy });
        Some(q.changed.clone())
    });
    match changed {
        Some(c) => {
            post(&c);
            TRUE
        }
        None => fail(err::INVALID_HANDLE, FALSE),
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ChangeTimerQueueTimer(queue: u32, timer: u32, due: u32, period: u32) -> i32 {
    let changed = QUEUES.with(|qs| {
        let q = qs.iter_mut().find(|q| q.id == queue)?;
        let t = q.timers.iter_mut().find(|t| t.id == timer)?;
        t.due = ms().wrapping_add(due);
        t.period = period;
        t.armed = due != INFINITE;
        Some(q.changed.clone())
    });
    match changed {
        Some(c) => {
            post(&c);
            TRUE
        }
        None => fail(err::INVALID_HANDLE, FALSE),
    }
}

/// Callbacks that may still run: wait for them (INVALID_HANDLE_VALUE),
/// signal an event after them, or say ERROR_IO_PENDING.
fn finish(busy: &[Arc<TimerBusy>], done: u32) -> i32 {
    if done != 0 {
        busy.iter().for_each(|b| b.wait());
        if done != INVALID_HANDLE_VALUE {
            sync::SetEvent(done);
        }
        return TRUE;
    }
    if busy.iter().any(|b| b.running.load(Ordering::Acquire) != 0) { fail(997, FALSE) } else { TRUE }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeleteTimerQueueTimer(queue: u32, timer: u32, done: u32) -> i32 {
    let t = QUEUES.with(|qs| {
        let q = qs.iter_mut().find(|q| q.id == queue)?;
        let i = q.timers.iter().position(|t| t.id == timer)?;
        Some(q.timers.remove(i).busy)
    });
    match t {
        Some(b) => finish(&[b], done),
        None => fail(err::INVALID_HANDLE, FALSE),
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeleteTimerQueueEx(queue: u32, done: u32) -> i32 {
    let r = QUEUES.with(|qs| {
        let q = qs.iter_mut().find(|q| q.id == queue && !q.ended)?;
        q.ended = true;
        Some((q.timers.drain(..).map(|t| t.busy).collect::<Vec<_>>(), q.changed.clone()))
    });
    let Some((busy, changed)) = r else { return fail(err::INVALID_HANDLE, FALSE) };
    post(&changed);
    finish(&busy, done)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn DeleteTimerQueue(queue: u32) -> i32 {
    DeleteTimerQueueEx(queue, 0)
}

// ---- I/O completion ports ----

#[derive(Clone, Copy)]
struct Packet {
    n: u32,
    key: usize,
    ov: usize,
    error: u32,
}

pub struct Port {
    queue: Global<VecDeque<Packet>>,
    count: Arc<Waitable>,
}

/// Files associated with a port, by OS/2 handle: (port, key).
static FILES: Global<Vec<(u32, Arc<Port>, usize)>> = Global::new(Vec::new());

fn port(h: u32) -> Option<Arc<Port>> {
    match handles::get(h) {
        Some(Obj::Port(p)) => Some(p),
        _ => None,
    }
}

impl Port {
    fn push(&self, p: Packet) {
        self.queue.with(|q| q.push_back(p));
        release(&self.count);
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CreateIoCompletionPort(file: u32, existing: u32, key: usize, _threads: u32) -> usize {
    let (p, h) = if existing != 0 {
        match port(existing) {
            Some(p) => (p, existing),
            None => return fail(err::INVALID_HANDLE, 0),
        }
    } else {
        let p = Arc::new(Port { queue: Global::new(VecDeque::new()), count: Waitable::new(Kind::Semaphore { count: 0, max: i32::MAX }) });
        (p.clone(), handles::add(Obj::Port(p)))
    };
    if file != INVALID_HANDLE_VALUE {
        let Some(hf) = handles::file(file).or_else(|| crate::dirwatch::port_key(file)).or_else(|| socket_key(file)) else {
            if existing == 0 {
                handles::CloseHandle(h);
            }
            return fail(err::INVALID_HANDLE, 0);
        };
        FILES.with(|v| {
            v.retain(|x| x.0 != hf);
            v.push((hf, p, key));
        });
    }
    crate::handle(h)
}

/// What stands for a socket in the table of files (its number is no
/// handle's, the kernel sees to that: they are no multiples of 4).
fn socket_key(s: u32) -> Option<u32> {
    handles::is_socket(s).then_some(s | 0x2000_0000)
}

/// W32SOCK: a call with an OVERLAPPED has ended; `routine` is its
/// completion routine, for the thread that made it.
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2W32SocketDone(s: u32, ov: usize, n: u32, error: u32, routine: usize, tid: u32) {
    if routine != 0 {
        sync::queue_socket_completion(tid, routine, error, n, ov);
    } else {
        transferred(s | 0x2000_0000, ov, 0, n, error);
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2W32SocketClosed(s: u32) {
    file_closed(s | 0x2000_0000);
}

/// W32SOCK's function for CancelIo and CancelIoEx: (socket, OVERLAPPED or
/// 0, thread or 0), whether there was one.
static SOCKET_CANCEL: AtomicUsize = AtomicUsize::new(0);

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2W32SetSocketCancel(f: usize) {
    SOCKET_CANCEL.store(f, Ordering::Release);
}

/// None: not a socket.
pub fn cancel_socket(s: u32, ov: usize, tid: u32) -> Option<bool> {
    if !handles::is_socket(s) {
        return None;
    }
    let f = SOCKET_CANCEL.load(Ordering::Acquire);
    if f == 0 {
        return Some(false);
    }
    let f: extern "stdcall" fn(u32, usize, u32) -> i32 = unsafe { core::mem::transmute(f) };
    Some(f(s, ov, tid) != 0)
}

/// A file was closed: its association ends.
pub fn file_closed(hf: u32) {
    FILES.with(|v| v.retain(|x| x.0 != hf));
}

/// A transfer with an OVERLAPPED on an OS/2 file ended. An hEvent with
/// its low bit set asks for no packet.
pub fn transferred(hf: u32, ov: usize, event: usize, n: u32, error: u32) {
    if event & 1 != 0 {
        return;
    }
    if let Some((p, key)) = FILES.with(|v| v.iter().find(|x| x.0 == hf).map(|x| (x.1.clone(), x.2))) {
        p.push(Packet { n, key, ov, error });
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetQueuedCompletionStatus(h: u32, n: *mut u32, key: *mut usize, ov: *mut usize, ms: u32) -> i32 {
    let Some(p) = port(h) else {
        unsafe { *ov = 0 };
        return fail(err::INVALID_HANDLE, FALSE);
    };
    if sync::wait(&[p.count.clone()], false, ms) == WAIT_TIMEOUT {
        unsafe { *ov = 0 };
        return fail(WAIT_TIMEOUT, FALSE);
    }
    let Some(k) = p.queue.with(|q| q.pop_front()) else {
        unsafe { *ov = 0 };
        return fail(WAIT_TIMEOUT, FALSE);
    };
    unsafe {
        *n = k.n;
        *key = k.key;
        *ov = k.ov;
    }
    // (A transfer that failed: FALSE, with its OVERLAPPED.)
    if k.error != 0 { fail(k.error, FALSE) } else { TRUE }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn PostQueuedCompletionStatus(h: u32, n: u32, key: usize, ov: usize) -> i32 {
    let Some(p) = port(h) else { return fail(err::INVALID_HANDLE, FALSE) };
    p.push(Packet { n, key, ov, error: 0 });
    TRUE
}

/// The port BindIoCompletionCallback's files share.
static BOUND: AtomicU32 = AtomicU32::new(0);

extern "stdcall" fn bound_thread(h: usize) -> u32 {
    let h = h as u32;
    loop {
        let (mut n, mut func, mut ov) = (0u32, 0usize, 0usize);
        let ok = unsafe { GetQueuedCompletionStatus(h, &mut n, &mut func, &mut ov, INFINITE) };
        if ov != 0 {
            let e = if ok != 0 { 0 } else { crate::misc::GetLastError() };
            crate::call(func, e as usize, n as usize, ov, 0);
        }
    }
}

/// BindIoCompletionCallback(file, func, flags): its completions call
/// `func(error, bytes, overlapped)` on a thread of ours.
#[unsafe(no_mangle)]
pub extern "stdcall" fn BindIoCompletionCallback(file: u32, func: usize, _flags: u32) -> i32 {
    if handles::file(file).is_none() {
        return fail(err::INVALID_HANDLE, FALSE);
    }
    let mut h = BOUND.load(Ordering::Acquire);
    if h == 0 {
        h = CreateIoCompletionPort(INVALID_HANDLE_VALUE, 0, 0, 0) as u32;
        match BOUND.compare_exchange(0, h, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => {
                thread(bound_thread, h as usize);
            }
            Err(other) => {
                handles::CloseHandle(h);
                h = other;
            }
        }
    }
    if CreateIoCompletionPort(file, h, func, 0) != 0 { TRUE } else { FALSE }
}
