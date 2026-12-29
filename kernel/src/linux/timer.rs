//! Things that happen later: alarms, POSIX timers, timer files.

use alloc::boxed::Box;
use alloc::collections::BTreeMap;
use alloc::sync::{Arc, Weak};
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use super::{mono_ns, ticks_in};
use crate::sync::SpinLock;
use crate::task::WaitQueue;

/// A timer, which stops when it is dropped.
pub struct Timer {
    /// (when next, on [`mono_ns`]'s clock, 0: not set; every so many ns)
    set: SpinLock<(u64, u64)>,
    /// Bumped with each setting: an entry of an older one does nothing.
    turn: AtomicU64,
    fire: Box<dyn Fn(u64) + Send + Sync>,
    me: Weak<Timer>,
}

/// By tick and a serial number.
static DUE: SpinLock<BTreeMap<(u64, u64), (Weak<Timer>, u64)>> = SpinLock::new(BTreeMap::new());
static WAIT: WaitQueue = WaitQueue::new();
static CHANGED: AtomicBool = AtomicBool::new(false);
static SERIAL: AtomicU64 = AtomicU64::new(0);

impl Timer {
    /// `fire` gets how often it ran out since the last time.
    pub fn new(fire: impl Fn(u64) + Send + Sync + 'static) -> Arc<Timer> {
        static STARTED: AtomicBool = AtomicBool::new(false);
        if !STARTED.swap(true, Ordering::AcqRel) {
            crate::task::kthread::spawn("linuxtimer", run);
        }
        Arc::new_cyclic(|me| Timer { set: SpinLock::new((0, 0)), turn: AtomicU64::new(0), fire: Box::new(fire), me: me.clone() })
    }

    /// Set it to `at` (0: off), then every `every` ns. Returns what was
    /// left, and the old interval.
    pub fn set(&self, at: u64, every: u64) -> (u64, u64) {
        let old = self.left();
        let turn = self.turn.fetch_add(1, Ordering::AcqRel) + 1;
        *self.set.lock() = (at, every);
        if at != 0 {
            self.enter(at, turn);
        }
        old
    }

    fn enter(&self, at: u64, turn: u64) {
        let tick = ticks_in(at.saturating_sub(mono_ns()));
        DUE.lock().insert((tick, SERIAL.fetch_add(1, Ordering::Relaxed)), (self.me.clone(), turn));
        CHANGED.store(true, Ordering::Release);
        WAIT.wake_all();
    }

    pub fn left(&self) -> (u64, u64) {
        let (at, every) = *self.set.lock();
        (if at == 0 { 0 } else { at.saturating_sub(mono_ns()).max(1) }, every)
    }

    fn expire(&self, turn: u64) {
        if self.turn.load(Ordering::Acquire) != turn {
            return;
        }
        let now = mono_ns();
        let (n, next) = {
            let mut s = self.set.lock();
            if s.0 == 0 {
                return;
            }
            if s.1 == 0 {
                s.0 = 0;
                (1, 0)
            } else {
                let n = 1 + now.saturating_sub(s.0) / s.1;
                s.0 += n * s.1;
                (n, s.0)
            }
        };
        if next != 0 {
            self.enter(next, turn);
        }
        (self.fire)(n);
    }
}

fn run() {
    loop {
        let first = DUE.lock().keys().next().map(|k| k.0);
        let now = crate::irq::ticks();
        if first.is_none_or(|f| f > now) {
            WAIT.wait_until(first, || CHANGED.swap(false, Ordering::AcqRel));
            continue;
        }
        let e = DUE.lock().pop_first();
        if let Some((_, (t, turn))) = e {
            if let Some(t) = t.upgrade() {
                t.expire(turn);
            }
        }
    }
}
