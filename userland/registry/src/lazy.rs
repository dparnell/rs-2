//! Runs of writes as one transaction.
//!
//! A transaction's commit waits for the disk (3 ms, more on a real one).
//! A program that writes many values in a row (Visual Studio's devenv
//! /setup writes a hundred thousand, its setup engines as many) gets
//! them committed together: after RUN writes close to each other the
//! next one's transaction is left open, and a thread of the registry's
//! commits it AGE ms after it began. The program itself sees what it has
//! written; other processes do too, since whoever is about to use the
//! database looks whether one is open (`holder`, in shared memory),
//! posts the semaphore the thread waits on, and waits until it is
//! committed. The process's end commits it as well (exit list), so only
//! a machine that stops loses the last moment's writes, whole.
//!
//! Called with store.rs's mutex held, but for the thread.

use core::sync::atomic::{AtomicBool, AtomicU32, Ordering::SeqCst};

unsafe extern "C" {
    #[link_name = "DOSCALLS.325"]
    fn DosOpenEventSem(name: *const u8, h: *mut u32) -> u32;
}

/// Writes, no two further apart than GAP ms, before any is left open.
const RUN: u32 = 12;
const GAP: u32 = 60;
/// How long one is left open (ms).
const AGE: u32 = 200;

/// In shared memory: the process whose transaction is left open, or 0.
static HOLDER: AtomicU32 = AtomicU32::new(0);
/// "\SEM32\RS2\REGISTRY": commit it, please.
static WANTED: AtomicU32 = AtomicU32::new(0);
/// The thread's, private: one is open.
static BEGUN: AtomicU32 = AtomicU32::new(0);
static OPEN: AtomicBool = AtomicBool::new(false);
static FAILED: AtomicBool = AtomicBool::new(false);
static LAST: AtomicU32 = AtomicU32::new(0);
static COUNT: AtomicU32 = AtomicU32::new(0);

fn now() -> u32 {
    let mut t = 0u32;
    // QSV_MS_COUNT.
    unsafe { os2::DosQuerySysInfo(14, 14, &mut t, 4) };
    t
}

fn pid() -> u32 {
    let (mut tib, mut pib) = (core::ptr::null_mut(), core::ptr::null_mut::<os2::Pib>());
    unsafe {
        os2::DosGetInfoBlocks(&mut tib, &mut pib);
        *(pib as *const u32)
    }
}

fn holder() -> Option<&'static AtomicU32> {
    let mut p = HOLDER.load(SeqCst);
    if p == 0 {
        let mut b = core::ptr::null_mut();
        let name = c"\\SHAREMEM\\RS2\\REGISTRY".as_ptr() as *const u8;
        unsafe {
            // PAG_READ | PAG_WRITE (| PAG_COMMIT); zeroes when new.
            if os2::DosGetNamedSharedMem(&mut b, name, 3) != 0 && os2::DosAllocSharedMem(&mut b, name, 4096, 0x13) != 0 && os2::DosGetNamedSharedMem(&mut b, name, 3) != 0 {
                return None;
            }
        }
        p = b as u32;
        HOLDER.store(p, SeqCst);
    }
    Some(unsafe { &*(p as *const AtomicU32) })
}

fn wanted() -> u32 {
    if WANTED.load(SeqCst) == 0 {
        let name = c"\\SEM32\\RS2\\REGISTRY".as_ptr() as *const u8;
        let mut h = 0;
        unsafe {
            if DosOpenEventSem(name, &mut h) != 0 && os2::DosCreateEventSem(name, &mut h, 1, 0) != 0 {
                h = 0;
                DosOpenEventSem(name, &mut h);
            }
        }
        WANTED.store(h, SeqCst);
    }
    WANTED.load(SeqCst)
}

/// Before the database is used: another process's open transaction is
/// committed first.
pub fn settle() {
    let Some(h) = holder() else { return };
    let who = h.load(SeqCst);
    if who == 0 || OPEN.load(SeqCst) || who == pid() {
        return;
    }
    let until = now().wrapping_add(1000);
    while h.load(SeqCst) == who {
        unsafe {
            os2::DosPostEventSem(wanted());
            os2::DosSleep(1);
        }
        if now().wrapping_sub(until) as i32 > 0 {
            // Its process is gone.
            let _ = h.compare_exchange(who, 0, SeqCst, SeqCst);
        }
    }
}

/// A write as part of one left open.
pub fn wrote() {
    if open() {
        LAST.store(now(), SeqCst);
    }
}

/// Whether this write's transaction may be left open.
pub fn leave() -> bool {
    let t = now();
    let near = t.wrapping_sub(LAST.swap(t, SeqCst)) <= GAP;
    let n = if near { COUNT.load(SeqCst).saturating_add(1) } else { 0 };
    COUNT.store(n, SeqCst);
    if n < RUN || FAILED.load(SeqCst) {
        return false;
    }
    if BEGUN.load(SeqCst) == 0 && !start() {
        FAILED.store(true, SeqCst);
        return false;
    }
    let Some(h) = holder() else { return false };
    if h.compare_exchange(0, pid(), SeqCst, SeqCst).is_err() {
        return false;
    }
    OPEN.store(true, SeqCst);
    unsafe { os2::DosPostEventSem(BEGUN.load(SeqCst)) };
    true
}

/// Whether the transaction going on is one left open.
pub fn open() -> bool {
    OPEN.load(SeqCst)
}

/// It has been committed.
pub fn closed() {
    if OPEN.swap(false, SeqCst)
        && let Some(h) = holder()
    {
        let _ = h.compare_exchange(pid(), 0, SeqCst, SeqCst);
    }
}

fn start() -> bool {
    let (mut h, mut tid) = (0, 0);
    unsafe {
        if wanted() == 0 || os2::DosCreateEventSem(core::ptr::null(), &mut h, 0, 0) != 0 {
            return false;
        }
        BEGUN.store(h, SeqCst);
        // EXLST_ADD, before the DLLs' own.
        os2::DosExitList(1, core::mem::transmute::<*const (), os2::ExitListFn>(ended_entry as *const ()));
        os2::DosCreateThread(&mut tid, core::mem::transmute::<*const (), os2::ThreadFn>(thread_entry as *const ()), 0, 0, 128 << 10) == 0
    }
}

extern "C" fn thread() {
    let (begun, wanted) = (BEGUN.load(SeqCst), wanted());
    let mut n = 0;
    loop {
        unsafe {
            os2::DosWaitEventSem(begun, u32::MAX);
            os2::DosResetEventSem(begun, &mut n);
            if os2::DosWaitEventSem(wanted, AGE) == 0 {
                os2::DosResetEventSem(wanted, &mut n);
            }
        }
        crate::store::flush(u32::MAX);
    }
}

extern "C" fn ended() {
    // (A thread that was ended within SQLite keeps the mutex: what it
    // left is rolled back.)
    if OPEN.load(SeqCst) {
        crate::store::flush(100);
    }
    unsafe { os2::DosExitList(3, core::mem::transmute::<*const (), os2::ExitListFn>(ended_entry as *const ())) };
}

#[unsafe(naked)]
extern "C" fn thread_entry() {
    core::arch::naked_asm!("push ebp", "mov ebp, esp", "and esp, -16", "call {}", "mov esp, ebp", "pop ebp", "ret", sym thread);
}

#[unsafe(naked)]
extern "C" fn ended_entry() {
    core::arch::naked_asm!("push ebp", "mov ebp, esp", "and esp, -16", "call {}", "mov esp, ebp", "pop ebp", "ret", sym ended);
}
