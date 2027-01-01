//! What the driver needs of the kernel, over the DDK: time, threads,
//! physical pages, the command line, and an event many threads can wait
//! on with a condition (the kernel's `msi::Event`).

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use rs2_ddk::sync::SpinLock;

pub fn uptime_ms() -> u64 {
    rs2_ddk::time::uptime_ms()
}

/// Timer ticks: milliseconds (the kernel's HZ is 1000).
pub fn ticks() -> u64 {
    uptime_ms()
}

pub fn sleep_ms(ms: u64) {
    rs2_ddk::time::sleep_ms(ms)
}

pub fn rdtsc() -> u64 {
    rs2_ddk::kernel::rdtsc()
}

pub fn tsc_per_ms() -> u64 {
    rs2_ddk::kernel::tsc_per_ms()
}

pub fn cmdline_has(word: &str) -> bool {
    rs2_ddk::kernel::cmdline_has(word)
}

pub fn spawn(name: &str, f: fn()) {
    rs2_ddk::thread::spawn(name, f);
}

/// Physical pages, one at a time, zeroed, below 512 GB (the GTT's 39
/// address bits).
pub mod phys {
    const LIMIT: u64 = 1 << 39;

    pub fn alloc() -> Option<u64> {
        match unsafe { rs2_ddk::sys::ddk_dma_alloc(4096, LIMIT) } {
            0 => None,
            p => Some(p),
        }
    }

    pub fn free(p: u64) {
        unsafe { rs2_ddk::sys::ddk_dma_free(p, 4096) }
    }

    pub fn phys_to_virt(p: u64) -> *mut u8 {
        unsafe { rs2_ddk::sys::ddk_phys_to_virt(p) }
    }

    pub fn free_count() -> u64 {
        rs2_ddk::kernel::free_pages()
    }
}

/// Register reads before a waiter sleeps: a fast request finishes within
/// a few.
const SPIN_POLLS: u32 = 16;
/// A sleeping waiter checks its condition at least this often (ms), in
/// case a signal is lost.
const RECHECK_MS: u64 = 10;

/// Interrupts signal it; any number of threads wait for a condition on
/// it. Each waiter sleeps on a DDK event of its own, which `signal`
/// sets, so none misses a signal that came between its check and its
/// sleep.
pub struct Event {
    armed: AtomicBool,
    /// The DDK events of the threads waiting now.
    waiters: SpinLock<Vec<usize>>,
    /// DDK events no one waits on, for the next waiters.
    pool: SpinLock<Vec<usize>>,
}

impl Event {
    pub const fn new() -> Event {
        Event { armed: AtomicBool::new(false), waiters: SpinLock::new(Vec::new()), pool: SpinLock::new(Vec::new()) }
    }

    /// An interrupt signals it from now on: waits may sleep.
    pub fn arm(&self) {
        self.armed.store(true, Ordering::Release);
    }

    /// From the interrupt handler: wake every waiter.
    pub fn signal(&self) {
        for &w in self.waiters.lock().iter() {
            unsafe { &*(w as *const rs2_ddk::Event) }.signal();
        }
    }

    /// Give the DDK events back before the module goes; no one waits.
    #[allow(dead_code)]
    pub fn close(&self) {
        self.armed.store(false, Ordering::Release);
        let pool = core::mem::take(&mut *self.pool.lock());
        for e in pool {
            drop(unsafe { Box::from_raw(e as *mut rs2_ddk::Event) });
        }
    }

    fn take(&self) -> Option<usize> {
        if let Some(e) = self.pool.lock().pop() {
            return Some(e);
        }
        rs2_ddk::Event::new().map(|e| Box::into_raw(Box::new(e)) as usize)
    }

    /// Wait up to `ms` for `cond`. Once the timer runs and the event is
    /// armed the thread sleeps between checks; otherwise (during boot,
    /// interrupts off) `cond` is polled with `pace` (an uncached register
    /// read) between polls, which also stands in for time while the
    /// timer does not move.
    pub fn wait(&self, ms: u64, mut pace: impl FnMut(), mut cond: impl FnMut() -> bool) -> bool {
        for _ in 0..SPIN_POLLS {
            if cond() {
                return true;
            }
            pace();
        }
        let t0 = uptime_ms();
        let mut polls = 0u64;
        let mut ev: Option<usize> = None;
        let r = loop {
            if cond() {
                break true;
            }
            let now = uptime_ms();
            polls += 1;
            let expired = if now != t0 { now - t0 >= ms } else { polls > ms.saturating_mul(1000) };
            if expired {
                break cond();
            }
            // Sleep only once the timer is seen to move.
            if now != t0 && self.armed.load(Ordering::Acquire) {
                if ev.is_none() {
                    ev = self.take();
                    if let Some(e) = ev {
                        self.waiters.lock().push(e);
                        // A signal before this went unseen: check again.
                        continue;
                    }
                }
                if let Some(e) = ev {
                    let left = ms.saturating_sub(now - t0).clamp(1, RECHECK_MS);
                    unsafe { &*(e as *const rs2_ddk::Event) }.wait(left);
                    continue;
                }
            }
            pace();
            if polls > 100 {
                rs2_ddk::time::yield_now();
            }
            core::hint::spin_loop();
        };
        if let Some(e) = ev {
            self.waiters.lock().retain(|&w| w != e);
            // Reset it: a signal may have set it after the last wait.
            let _ = unsafe { &*(e as *const rs2_ddk::Event) }.wait(0);
            self.pool.lock().push(e);
        }
        r
    }
}
