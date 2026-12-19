//! The pthread locks, for C and C++ in std programs (std itself has its
//! own, on futexes): mutexes with their types, condition variables, once,
//! reader-writer locks and barriers, in glibc's structures (zero is every
//! one's initial state; the fields are ours, but for a mutex's type).

use core::ffi::{c_int, c_void};
use core::sync::atomic::{AtomicI32, AtomicU32, Ordering::*};

use libc::{pthread_cond_t, pthread_mutex_t, pthread_rwlock_t, timespec};

use crate::futex;

fn tid() -> u32 {
    crate::thread::gettid_u32()
}

/// Until `abs` (of clock `clk`): milliseconds, rounded up; None: passed.
unsafe fn ms_until(clk: c_int, abs: *const timespec) -> Option<u32> {
    let mut now: timespec = unsafe { core::mem::zeroed() };
    unsafe {
        crate::time::clock_gettime(clk, &mut now);
        let ns = ((*abs).tv_sec as i64 - now.tv_sec as i64).saturating_mul(1_000_000_000).saturating_add((*abs).tv_nsec as i64 - now.tv_nsec as i64);
        (ns > 0).then(|| ((ns + 999_999) / 1_000_000).min(0x7fff_ffff) as u32)
    }
}

// ---- Mutexes ----

const RECURSIVE: i32 = 1;
const ERRORCHECK: i32 = 2;

#[repr(C)]
struct Mutex {
    /// 0 free, 1 locked, 2 somebody waits.
    lock: AtomicU32,
    /// Of a recursive one, besides the first time.
    count: AtomicU32,
    /// Thread id (recursive and error-checking ones).
    owner: AtomicU32,
    #[cfg(target_pointer_width = "64")]
    _users: u32,
    /// Where glibc's static initializers put it.
    kind: AtomicI32,
}

unsafe fn mutex<'a>(m: *mut pthread_mutex_t) -> &'a Mutex {
    unsafe { &*(m as *const Mutex) }
}

impl Mutex {
    /// The calling thread has it already: what lock returns.
    fn again(&self, kind: i32, try_lock: bool) -> Option<c_int> {
        if self.owner.load(Relaxed) != tid() {
            return None;
        }
        Some(if kind == RECURSIVE {
            self.count.fetch_add(1, Relaxed);
            0
        } else if try_lock {
            libc::EBUSY
        } else {
            libc::EDEADLK
        })
    }
    fn own(&self, kind: i32) -> c_int {
        if kind != 0 {
            self.owner.store(tid(), Relaxed);
        }
        0
    }
    /// RECURSIVE, ERRORCHECK or 0 (glibc's "adaptive" is a normal one).
    fn kind(&self) -> i32 {
        match self.kind.load(Relaxed) & 3 {
            k @ (RECURSIVE | ERRORCHECK) => k,
            _ => 0,
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutex_init(m: *mut pthread_mutex_t, attr: *const c_int) -> c_int {
    unsafe {
        core::ptr::write_bytes(m, 0, 1);
        if !attr.is_null() {
            mutex(m).kind.store(*attr, Relaxed);
        }
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutex_destroy(_m: *mut pthread_mutex_t) -> c_int {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutex_lock(m: *mut pthread_mutex_t) -> c_int {
    let m = unsafe { mutex(m) };
    let kind = m.kind();
    if m.lock.compare_exchange(0, 1, Acquire, Relaxed).is_err() {
        if kind != 0
            && let Some(r) = m.again(kind, false)
        {
            return r;
        }
        while m.lock.swap(2, Acquire) != 0 {
            futex::wait(&m.lock, 2, None);
        }
    }
    m.own(kind)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutex_trylock(m: *mut pthread_mutex_t) -> c_int {
    let m = unsafe { mutex(m) };
    let kind = m.kind();
    if m.lock.compare_exchange(0, 1, Acquire, Relaxed).is_err() {
        return if kind != 0 { m.again(kind, true).unwrap_or(libc::EBUSY) } else { libc::EBUSY };
    }
    m.own(kind)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutex_timedlock(m: *mut pthread_mutex_t, abs: *const timespec) -> c_int {
    let m = unsafe { mutex(m) };
    let kind = m.kind();
    if m.lock.compare_exchange(0, 1, Acquire, Relaxed).is_err() {
        if kind != 0
            && let Some(r) = m.again(kind, false)
        {
            return r;
        }
        while m.lock.swap(2, Acquire) != 0 {
            let Some(ms) = (unsafe { ms_until(libc::CLOCK_REALTIME, abs) }) else { return libc::ETIMEDOUT };
            futex::wait(&m.lock, 2, Some(ms));
        }
    }
    m.own(kind)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutex_unlock(m: *mut pthread_mutex_t) -> c_int {
    let m = unsafe { mutex(m) };
    let kind = m.kind();
    if kind != 0 {
        if m.owner.load(Relaxed) != tid() {
            return libc::EPERM;
        }
        if kind == RECURSIVE && m.count.load(Relaxed) != 0 {
            m.count.fetch_sub(1, Relaxed);
            return 0;
        }
        m.owner.store(0, Relaxed);
    }
    if m.lock.swap(0, Release) == 2 {
        futex::wake(&m.lock, 1);
    }
    0
}

/// A `pthread_mutexattr_t` is its type.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutexattr_init(a: *mut c_int) -> c_int {
    unsafe { *a = 0 };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutexattr_destroy(_a: *mut c_int) -> c_int {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutexattr_settype(a: *mut c_int, kind: c_int) -> c_int {
    if !(0..=3).contains(&kind) {
        return libc::EINVAL;
    }
    unsafe { *a = kind };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_mutexattr_gettype(a: *const c_int, kind: *mut c_int) -> c_int {
    unsafe { *kind = *a };
    0
}

// ---- Condition variables ----

#[repr(C)]
struct Cond {
    /// Changes with every signal; waiters wait for that. (They do not touch
    /// the structure after they are woken: it may be gone.)
    seq: AtomicU32,
    /// The clock of timed waits.
    clock: AtomicI32,
}

unsafe fn cond<'a>(c: *mut pthread_cond_t) -> &'a Cond {
    unsafe { &*(c as *const Cond) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_cond_init(c: *mut pthread_cond_t, attr: *const c_int) -> c_int {
    unsafe {
        core::ptr::write_bytes(c, 0, 1);
        if !attr.is_null() {
            cond(c).clock.store(*attr, Relaxed);
        }
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_cond_destroy(_c: *mut pthread_cond_t) -> c_int {
    0
}

fn notify(c: &Cond, n: u32) -> c_int {
    c.seq.fetch_add(1, SeqCst);
    futex::wake(&c.seq, n);
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_cond_signal(c: *mut pthread_cond_t) -> c_int {
    notify(unsafe { cond(c) }, 1)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_cond_broadcast(c: *mut pthread_cond_t) -> c_int {
    notify(unsafe { cond(c) }, u32::MAX)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_cond_wait(c: *mut pthread_cond_t, m: *mut pthread_mutex_t) -> c_int {
    unsafe {
        let c = cond(c);
        let seq = c.seq.load(SeqCst);
        let r = pthread_mutex_unlock(m);
        if r != 0 {
            return r;
        }
        futex::wait(&c.seq, seq, None);
        pthread_mutex_lock(m)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_cond_clockwait(c: *mut pthread_cond_t, m: *mut pthread_mutex_t, clk: c_int, abs: *const timespec) -> c_int {
    unsafe {
        let c = cond(c);
        let seq = c.seq.load(SeqCst);
        let r = pthread_mutex_unlock(m);
        if r != 0 {
            return r;
        }
        let woken = loop {
            let Some(ms) = ms_until(clk, abs) else { break false };
            if futex::wait(&c.seq, seq, Some(ms)) {
                break true;
            }
        };
        match pthread_mutex_lock(m) {
            0 if !woken => libc::ETIMEDOUT,
            r => r,
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_cond_timedwait(c: *mut pthread_cond_t, m: *mut pthread_mutex_t, abs: *const timespec) -> c_int {
    unsafe { pthread_cond_clockwait(c, m, cond(c).clock.load(Relaxed), abs) }
}

/// A `pthread_condattr_t` is its clock.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_condattr_init(a: *mut c_int) -> c_int {
    unsafe { *a = libc::CLOCK_REALTIME };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_condattr_destroy(_a: *mut c_int) -> c_int {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_condattr_setclock(a: *mut c_int, clk: c_int) -> c_int {
    if clk != libc::CLOCK_REALTIME && clk != libc::CLOCK_MONOTONIC {
        return libc::EINVAL;
    }
    unsafe { *a = clk };
    0
}

// ---- Once ----

/// 0 not yet, 1 running, 2 done.
#[unsafe(no_mangle)]
pub unsafe extern "C-unwind" fn pthread_once(o: *mut c_int, f: extern "C-unwind" fn()) -> c_int {
    let o = unsafe { &*(o as *const AtomicU32) };
    /// When `f` throws, the next caller tries again.
    struct Running<'a>(&'a AtomicU32, u32);
    impl Drop for Running<'_> {
        fn drop(&mut self) {
            self.0.store(self.1, Release);
            futex::wake(self.0, u32::MAX);
        }
    }
    loop {
        match o.compare_exchange(0, 1, Acquire, Acquire) {
            Ok(_) => {
                let mut r = Running(o, 0);
                f();
                r.1 = 2;
                return 0;
            }
            Err(2) => return 0,
            Err(s) => {
                futex::wait(o, s, None);
            }
        }
    }
}

// ---- Reader-writer locks (readers first, as glibc's default) ----

const WRITER: u32 = 1 << 31;
const WAITERS: u32 = 1 << 30;

unsafe fn rw<'a>(l: *mut pthread_rwlock_t) -> &'a AtomicU32 {
    unsafe { &*(l as *const AtomicU32) }
}

/// Take it, or the state that is in the way.
fn rw_try(l: &AtomicU32, write: bool) -> Result<(), u32> {
    l.try_update(Acquire, Relaxed, |s| match write {
        true => (s & !WAITERS == 0).then_some(s | WRITER),
        false => (s & WRITER == 0).then_some(s + 1),
    })
    .map(|_| ())
}

fn rw_lock(l: &AtomicU32, write: bool) -> c_int {
    while let Err(s) = rw_try(l, write) {
        if s & WAITERS != 0 || l.compare_exchange(s, s | WAITERS, Relaxed, Relaxed).is_ok() {
            futex::wait(l, s | WAITERS, None);
        }
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_rwlock_init(l: *mut pthread_rwlock_t, _a: *const c_void) -> c_int {
    unsafe { core::ptr::write_bytes(l, 0, 1) };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_rwlock_destroy(_l: *mut pthread_rwlock_t) -> c_int {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_rwlock_rdlock(l: *mut pthread_rwlock_t) -> c_int {
    rw_lock(unsafe { rw(l) }, false)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_rwlock_wrlock(l: *mut pthread_rwlock_t) -> c_int {
    rw_lock(unsafe { rw(l) }, true)
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_rwlock_tryrdlock(l: *mut pthread_rwlock_t) -> c_int {
    if rw_try(unsafe { rw(l) }, false).is_ok() { 0 } else { libc::EBUSY }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_rwlock_trywrlock(l: *mut pthread_rwlock_t) -> c_int {
    if rw_try(unsafe { rw(l) }, true).is_ok() { 0 } else { libc::EBUSY }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_rwlock_unlock(l: *mut pthread_rwlock_t) -> c_int {
    let l = unsafe { rw(l) };
    let left = |s: u32| if s & WRITER != 0 { s & !WRITER } else { s - 1 };
    // The last one out clears the flag and wakes everybody.
    let r = l.try_update(Release, Relaxed, |s| Some(if left(s) == WAITERS { 0 } else { left(s) }));
    if r.is_ok_and(|s| left(s) == WAITERS) {
        futex::wake(l, u32::MAX);
    }
    0
}

// ---- Barriers ----

#[repr(C)]
struct Barrier {
    round: AtomicU32,
    arrived: AtomicU32,
    size: AtomicU32,
    /// Threads in pthread_barrier_wait.
    inside: AtomicU32,
}

unsafe fn barrier<'a>(b: *mut c_void) -> &'a Barrier {
    unsafe { &*(b as *const Barrier) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_barrier_init(b: *mut c_void, _a: *const c_void, n: u32) -> c_int {
    if n == 0 {
        return libc::EINVAL;
    }
    unsafe { (b as *mut Barrier).write(Barrier { round: 0.into(), arrived: 0.into(), size: n.into(), inside: 0.into() }) };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_barrier_wait(b: *mut c_void) -> c_int {
    let b = unsafe { barrier(b) };
    b.inside.fetch_add(1, Relaxed);
    let round = b.round.load(Acquire);
    let last = b.arrived.fetch_add(1, AcqRel) + 1 == b.size.load(Relaxed);
    if last {
        b.arrived.store(0, Relaxed);
        b.round.fetch_add(1, SeqCst);
        futex::wake(&b.round, u32::MAX);
    } else {
        while b.round.load(Acquire) == round {
            futex::wait(&b.round, round, None);
        }
    }
    b.inside.fetch_sub(1, Release);
    if last { -1 } else { 0 }
}

/// The threads of the last round may still be on their way out.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn pthread_barrier_destroy(b: *mut c_void) -> c_int {
    while unsafe { barrier(b) }.inside.load(Acquire) != 0 {
        unsafe { crate::thread::sched_yield() };
    }
    0
}

// ---- libc++'s atomic wait (userland64/cxx, atomic.cpp) ----

/// Wait while the `size` bytes at `addr` are `expected`, at most `ms`
/// milliseconds (negative: for ever).
#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rs2_wait(addr: *const c_void, expected: u64, size: c_int, ms: core::ffi::c_long) -> c_int {
    let ms = u32::try_from(ms).ok();
    let woken = unsafe {
        match size {
            8 => {
                let a = &*(addr as *const core::sync::atomic::AtomicU64);
                futex::wait_while(addr as usize, || a.load(SeqCst) == expected, ms)
            }
            _ => futex::wait(&*(addr as *const AtomicU32), expected as u32, ms),
        }
    };
    if woken { 0 } else { -1 }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn __rs2_wake(addr: *const c_void, n: c_int) -> c_int {
    futex::wake_addr(addr as usize, n as u32) as c_int
}

// ---- Semaphores: what misc.rs (std's and crates' needs) does not have ----

unsafe fn sem<'a>(s: *mut libc::sem_t) -> &'a AtomicU32 {
    unsafe { &*(s as *const AtomicU32) }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sem_destroy(_s: *mut libc::sem_t) -> c_int {
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sem_getvalue(s: *mut libc::sem_t, v: *mut c_int) -> c_int {
    unsafe { *v = sem(s).load(Relaxed) as c_int };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sem_trywait(s: *mut libc::sem_t) -> c_int {
    match unsafe { sem(s) }.try_update(Acquire, Relaxed, |n| n.checked_sub(1)) {
        Ok(_) => 0,
        Err(_) => crate::errno::fail(libc::EAGAIN),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "C" fn sem_timedwait(s: *mut libc::sem_t, abs: *const timespec) -> c_int {
    let n = unsafe { sem(s) };
    while n.try_update(Acquire, Relaxed, |n| n.checked_sub(1)).is_err() {
        let Some(ms) = (unsafe { ms_until(libc::CLOCK_REALTIME, abs) }) else { return crate::errno::fail(libc::ETIMEDOUT) };
        futex::wait(n, 0, Some(ms));
    }
    0
}
