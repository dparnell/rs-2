//! What the module runs on here: locks, threads, events, time, unloading.
//!
//! In the kernel a spin lock keeps interrupts off so that a handler cannot
//! wait for a lock its own CPU holds. Here a handler is a thread like the
//! others, so a lock needs only one thing: whoever spins must let the holder
//! run. rs2 runs threads strictly by priority, so the threads of this
//! process have the same one, and [`relax`] gives up the CPU now and then.
//! Only the sound device's thread is above them ([`set_critical`]): it sleeps
//! while it waits for a lock.

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, AtomicU64, Ordering};

use os2::*;
use rs2_ddk::process::Info;
use rs2_ddk::{IrqHandler, ThreadEntry};

use crate::sys;

/// Threads of a process (task::process::info::MAX_THREADS), and one.
const THREADS: usize = 1024;

/// Spin locks held by each thread, one more while it runs an interrupt
/// handler: it may not sleep then.
static DEPTH: [AtomicU32; THREADS] = [const { AtomicU32::new(0) }; THREADS];
/// Threads the module started.
static MODULES: [AtomicBool; THREADS] = [const { AtomicBool::new(false) }; THREADS];
/// How many of those there are.
static RUNNING: AtomicU32 = AtomicU32::new(0);
/// The module is being unloaded: its threads are asked to end.
static STOPPING: AtomicBool = AtomicBool::new(false);
/// Posted with it.
static STOP: AtomicU32 = AtomicU32::new(0);
/// Interrupts are not passed on any more, and handlers under way.
static DEAF: AtomicBool = AtomicBool::new(false);
static HANDLING: AtomicU32 = AtomicU32::new(0);
static TSC_PER_MS: AtomicU64 = AtomicU64::new(0);

const STACK: u32 = 256 * 1024;

/// A value set once, before the threads that read it start.
pub struct Set<T>(AtomicBool, UnsafeCell<Option<T>>);
unsafe impl<T> Sync for Set<T> {}

impl<T> Set<T> {
    pub const fn new() -> Self {
        Set(AtomicBool::new(false), UnsafeCell::new(None))
    }
    pub fn set(&self, v: T) {
        unsafe { *self.1.get() = Some(v) };
        self.0.store(true, Ordering::Release);
    }
    pub fn get(&self) -> Option<&T> {
        self.0.load(Ordering::Acquire).then(|| unsafe { (*self.1.get()).as_ref() }).flatten()
    }
}

/// A lock for this program's own lists.
pub struct Lock<T>(AtomicBool, UnsafeCell<T>);
unsafe impl<T: Send> Sync for Lock<T> {}

impl<T> Lock<T> {
    pub const fn new(v: T) -> Self {
        Lock(AtomicBool::new(false), UnsafeCell::new(v))
    }
    pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        while self.0.compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed).is_err() {
            relax();
        }
        let r = f(unsafe { &mut *self.1.get() });
        self.0.store(false, Ordering::Release);
        r
    }
}

/// The calling thread's number: FS is its TIB, whose fourth word points to
/// the TIB2, which starts with it.
fn tid() -> usize {
    let t: u32;
    unsafe {
        core::arch::asm!("mov {t:e}, fs:[12]", "mov {t:e}, [{t:r}]", t = out(reg) t, options(nostack, readonly, preserves_flags));
    }
    t as usize % THREADS
}

pub fn init(info: &Info) {
    TSC_PER_MS.store(info.tsc_per_ms, Ordering::Relaxed);
    crate::ddk::set_cmdline(&info.cmdline[..(info.cmdline_len as usize).min(info.cmdline.len())], info.cmdline_len as usize);
    let mut h = 0;
    unsafe { DosCreateEventSem(core::ptr::null(), &mut h, 0, 0) };
    STOP.store(h, Ordering::Relaxed);
}

pub fn log(s: &str) {
    for piece in s.as_bytes().chunks(4096) {
        unsafe { sys::log(piece.as_ptr(), piece.len(), 0) };
    }
}

// ---- Locks ----

/// Give the CPU to a thread of the same priority now and then.
pub fn relax() {
    static TURNS: AtomicUsize = AtomicUsize::new(0);
    core::hint::spin_loop();
    if TURNS.fetch_add(1, Ordering::Relaxed) % 64 == 63 {
        unsafe { DosSleep((CRITICAL.load(Ordering::Relaxed) == tid()) as u32) };
    }
}

pub fn enter() {
    DEPTH[tid()].fetch_add(1, Ordering::Relaxed);
}

pub fn exit() {
    DEPTH[tid()].fetch_sub(1, Ordering::Relaxed);
}

pub fn may_sleep() -> bool {
    DEPTH[tid()].load(Ordering::Relaxed) == 0
}

// ---- Threads ----

/// The one priority of every thread here, above ordinary programs.
pub fn set_priority() {
    unsafe { DosSetPriority(PRTYS_THREAD, PRTYC_FOREGROUNDSERVER, 0, 0) };
}

/// The one thread with a higher priority.
static CRITICAL: AtomicUsize = AtomicUsize::new(0);

/// Give the calling thread, one only, the highest priority there is: a
/// program's time-critical threads are not to keep it from its work.
pub fn set_critical() {
    CRITICAL.store(tid(), Ordering::Relaxed);
    unsafe { DosSetPriority(PRTYS_THREAD, PRTYC_TIMECRITICAL, 31, 0) };
}

struct Start(unsafe extern "C" fn(usize), usize);

/// (A new thread has the regular priority, whoever started it.)
unsafe extern "C" fn started(p: usize) {
    set_priority();
    let s = unsafe { Box::from_raw(p as *mut Start) };
    let (f, arg) = (s.0, s.1);
    drop(s);
    unsafe { f(arg) };
}

/// Start a thread. All are started here.
pub fn start_thread(f: unsafe extern "C" fn(usize), arg: usize) -> bool {
    let s = Box::into_raw(Box::new(Start(f, arg)));
    let mut t = 0;
    let ok = unsafe { DosCreateThread(&mut t, Some(started), s as usize, 0, STACK) } == 0;
    if !ok {
        drop(unsafe { Box::from_raw(s) });
    }
    ok
}

struct Job(ThreadEntry, usize);

unsafe extern "C" fn module_thread(p: usize) {
    let j = unsafe { Box::from_raw(p as *mut Job) };
    let me = tid();
    MODULES[me].store(true, Ordering::Relaxed);
    unsafe { (j.0)(j.1) };
    MODULES[me].store(false, Ordering::Relaxed);
    RUNNING.fetch_sub(1, Ordering::SeqCst);
}

/// Start a thread of the module's.
pub fn spawn(entry: ThreadEntry, ctx: usize) -> bool {
    let j = Box::into_raw(Box::new(Job(entry, ctx)));
    RUNNING.fetch_add(1, Ordering::SeqCst);
    let ok = start_thread(module_thread, j as usize);
    if !ok {
        RUNNING.fetch_sub(1, Ordering::SeqCst);
        drop(unsafe { Box::from_raw(j) });
    }
    ok
}

/// Whether the calling thread is asked to end.
pub fn stopping() -> bool {
    STOPPING.load(Ordering::SeqCst) && MODULES[tid()].load(Ordering::Relaxed)
}

// ---- Requests ----

/// The request each thread is at.
static SERVING: [AtomicU64; THREADS] = [const { AtomicU64::new(0) }; THREADS];
/// Requests nobody waits for any more, and how many.
static CANCELS: Lock<Vec<u64>> = Lock::new(Vec::new());
static CANCEL: AtomicU32 = AtomicU32::new(0);
/// (One that was done already stays in the list until others push it out.)
const CANCELS_MAX: usize = 64;

/// The calling thread is at request `id`, or (0) done with it.
pub fn serving(id: u64) {
    SERVING[tid()].store(id, Ordering::Relaxed);
}

/// Nobody waits for request `id` any more. (The thread may not even have
/// begun with it.)
pub fn cancel(id: u64) {
    CANCELS.with(|v| {
        if v.len() == CANCELS_MAX {
            v.remove(0);
        }
        v.push(id);
        CANCEL.store(v.len() as u32, Ordering::SeqCst);
    });
}

/// Whether nobody waits for what the calling thread does.
pub fn cancelled() -> bool {
    let id = SERVING[tid()].load(Ordering::Relaxed);
    id != 0 && CANCEL.load(Ordering::SeqCst) != 0 && CANCELS.with(|v| v.contains(&id))
}

// ---- Time ----

pub fn query() -> [u64; 3] {
    let mut q = [0u64; 3];
    unsafe { sys::query(&mut q) };
    q
}

pub fn tsc_per_ms() -> u64 {
    TSC_PER_MS.load(Ordering::Relaxed)
}

fn millis(ms: u64) -> u32 {
    ms.min(SEM_INDEFINITE_WAIT as u64 - 1) as u32
}

pub fn sleep(ms: u64) {
    if ms == 0 {
        unsafe { DosSleep(0) };
    } else if MODULES[tid()].load(Ordering::Relaxed) {
        // Unloading ends the sleep.
        unsafe { DosWaitEventSem(STOP.load(Ordering::Relaxed), millis(ms)) };
    } else {
        unsafe { DosSleep(millis(ms)) };
    }
}

pub fn delay(ms: u64) {
    let per = tsc_per_ms();
    let rdtsc = || unsafe { core::arch::x86_64::_rdtsc() };
    if per == 0 {
        let end = query()[0] + ms;
        while query()[0] < end {
            relax();
        }
        return;
    }
    let start = rdtsc();
    while rdtsc().wrapping_sub(start) < ms.saturating_mul(per) {
        core::hint::spin_loop();
    }
}

// ---- Events ----

const DCE_AUTORESET: u32 = 0x1000;

/// Those there are: unloading wakes who waits for them.
static EVENTS: Lock<Vec<u32>> = Lock::new(Vec::new());

/// An event is its semaphore's handle. 0: none could be made.
pub fn event_new() -> u32 {
    let mut h = 0;
    if unsafe { DosCreateEventSem(core::ptr::null(), &mut h, DCE_AUTORESET, 0) } != 0 {
        return 0;
    }
    EVENTS.with(|v| v.push(h));
    h
}

pub fn event_free(h: u32) {
    EVENTS.with(|v| v.retain(|&x| x != h));
    unsafe { DosCloseEventSem(h) };
}

pub fn event_signal(h: u32) {
    unsafe { DosPostEventSem(h) };
}

pub fn event_wait(h: u32, ms: u64) -> bool {
    if stopping() {
        return unsafe { DosWaitEventSem(h, 0) } == 0;
    }
    let ms = if ms == rs2_ddk::WAIT_FOREVER { SEM_INDEFINITE_WAIT } else { millis(ms) };
    // (Unloading posts them all: that is not the event.)
    unsafe { DosWaitEventSem(h, ms) == 0 && !stopping() }
}

// ---- Interrupts ----

struct Handler {
    id: u32,
    f: IrqHandler,
    ctx: usize,
}

/// Threads that run an interrupt handler: 1, and 2 once it kicked the
/// network.
static KICKED: [AtomicU32; THREADS] = [const { AtomicU32::new(0) }; THREADS];

/// The module kicks the network. True: from its interrupt handler, which
/// sees to it when it is done.
pub fn kicked() -> bool {
    // (Only the thread itself changes its entry.)
    let k = &KICKED[tid()];
    let handler = k.load(Ordering::Relaxed) != 0;
    if handler {
        k.store(2, Ordering::Relaxed);
    }
    handler
}

/// Call into the module, unless it is being unloaded (None).
pub fn guarded<R>(f: impl FnOnce() -> R) -> Option<R> {
    HANDLING.fetch_add(1, Ordering::SeqCst);
    let r = if DEAF.load(Ordering::SeqCst) { None } else { Some(f()) };
    HANDLING.fetch_sub(1, Ordering::SeqCst);
    r
}

unsafe extern "C" fn interrupt_thread(p: usize) {
    let h = unsafe { Box::from_raw(p as *mut Handler) };
    let mut kick = false;
    loop {
        match unsafe { sys::irq_wait(h.id, kick as u32) } {
            0 => {}
            rs2_ddk::process::IRQ_SEND => {
                kick = false;
                guarded(crate::net::send_all);
                continue;
            }
            crate::ERROR_INTERRUPT => continue,
            _ => return,
        }
        kick = handler(|| unsafe { (h.f)(h.ctx) });
    }
}

/// Run a handler of the module's: it may not sleep. True: it kicked the
/// network, which has frames for the kernel now.
pub fn handler(f: impl FnOnce()) -> bool {
    let me = &KICKED[tid()];
    guarded(|| {
        me.store(1, Ordering::Relaxed);
        enter();
        f();
        exit();
        me.swap(0, Ordering::Relaxed) == 2 && crate::net::after_interrupt()
    })
    .unwrap_or(false)
}

/// Pass interrupt `id` on to the module's handler.
pub fn handle(id: u32, f: IrqHandler, ctx: usize) -> bool {
    start_thread(interrupt_thread, Box::into_raw(Box::new(Handler { id, f, ctx })) as usize)
}

// ---- Unloading ----

/// In the order `kmod::unload` has: the threads are told to end, the module
/// stops its device, interrupts end, it frees what it registered. The
/// kernel has let go of its objects already, and ends this process after.
pub fn unload(exit: Option<unsafe extern "C" fn()>, cleanup: Option<unsafe extern "C" fn()>) -> bool {
    STOPPING.store(true, Ordering::SeqCst);
    unsafe { DosPostEventSem(STOP.load(Ordering::Relaxed)) };
    crate::sound::finish();
    if let Some(f) = exit {
        unsafe { f() };
    }
    let until = |ms: u64, done: &dyn Fn() -> bool| {
        let end = query()[0] + ms;
        while !done() {
            if query()[0] > end {
                return false;
            }
            // Again and again: one may have been about to wait.
            for h in EVENTS.with(|v| v.clone()) {
                event_signal(h);
            }
            unsafe { DosSleep(2) };
        }
        true
    };
    if !until(5000, &|| RUNNING.load(Ordering::SeqCst) == 0) {
        log(&alloc::format!("drvhost: {} of the module's threads do not end\n", RUNNING.load(Ordering::SeqCst)));
        return false;
    }
    DEAF.store(true, Ordering::SeqCst);
    if !until(5000, &|| HANDLING.load(Ordering::SeqCst) == 0) {
        log("drvhost: an interrupt handler does not return\n");
        return false;
    }
    if let Some(f) = cleanup {
        unsafe { f() };
    }
    true
}
