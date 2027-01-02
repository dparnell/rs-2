//! The system clock: IReferenceClock.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering::*};

use crate::com::*;
use crate::sample::am;
use crate::sys::*;

struct Advice {
    cookie: usize,
    at: i64,
    /// 0: once, an event; else the time between posts of a semaphore.
    every: i64,
    handle: u32,
}

#[derive(Default)]
struct List {
    next: usize,
    v: Vec<Advice>,
    runs: bool,
}

struct Shared {
    list: Lock<List>,
    wake: Event,
    end: AtomicBool,
}

struct Clock(Arc<Shared>);

impl Drop for Clock {
    fn drop(&mut self) {
        self.0.end.store(true, Release);
        self.0.wake.post();
    }
}

pub fn new() -> Ref {
    make("clock", CLOCK, Clock(Arc::new(Shared { list: Lock::default(), wake: Event::new(), end: AtomicBool::new(false) }))).take()
}

fn serve(s: Arc<Shared>) {
    while !s.end.load(Acquire) {
        let t = now();
        let next = s.list.with(|l| {
            l.v.retain_mut(|a| {
                if a.at > t {
                    return true;
                }
                if a.every == 0 {
                    unsafe { SetEvent(a.handle) };
                    return false;
                }
                unsafe { ReleaseSemaphore(a.handle, 1, core::ptr::null_mut()) };
                a.at += (1 + (t - a.at) / a.every) * a.every;
                true
            });
            l.v.iter().map(|a| a.at).min()
        });
        let ms = next.map_or(u32::MAX, |n| ((n - t + 9999) / 10_000).clamp(1, 60_000) as u32);
        s.wake.wait(ms);
    }
}

unsafe extern "C" fn get_time(_p: usize, o: *mut i64) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    put(o, now());
    S_OK
}

fn advise(p: usize, at: i64, every: i64, handle: usize, o: *mut usize) -> u32 {
    if o.is_null() {
        return E_POINTER;
    }
    let s = &this::<Clock>(p).0;
    let (cookie, start) = s.list.with(|l| {
        l.next += 1;
        l.v.push(Advice { cookie: l.next, at, every, handle: handle as u32 });
        (l.next, !core::mem::replace(&mut l.runs, true))
    });
    if start {
        let s = s.clone();
        if !spawn(move || serve(s)) {
            return E_OUTOFMEMORY;
        }
    }
    s.wake.post();
    put(o, cookie);
    S_OK
}

unsafe extern "C" fn advise_time(p: usize, base: i64, stream: i64, event: usize, o: *mut usize) -> u32 {
    advise(p, base.saturating_add(stream), 0, event, o)
}

unsafe extern "C" fn advise_periodic(p: usize, start: i64, every: i64, semaphore: usize, o: *mut usize) -> u32 {
    if every <= 0 || start <= 0 {
        return E_INVALIDARG;
    }
    advise(p, start, every, semaphore, o)
}

unsafe extern "C" fn unadvise(p: usize, cookie: usize) -> u32 {
    this::<Clock>(p).0.list.with(|l| {
        let n = l.v.len();
        l.v.retain(|a| a.cookie != cookie);
        if l.v.len() < n { S_OK } else { S_FALSE }
    })
}

com_thunks! {
    __cap_ck_time => get_time, 8;
    __cap_ck_advise => advise_time, 28;
    __cap_ck_periodic => advise_periodic, 28;
    __cap_ck_unadvise => unadvise, 8;
}

static CLOCK: &[Def] = &[Def { iids: &[am(0x97)], vtbl: &[__cap_query, __cap_addref, __cap_release, __cap_ck_time, __cap_ck_advise, __cap_ck_periodic, __cap_ck_unadvise] }];
