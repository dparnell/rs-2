//! Containers that start by themselves: again after they have ended
//! (`--restart`), and when the system starts.
//!
//! A thread does it, so no CONTAINER.EXE has to run. What a container's
//! policy asks for is as in Docker: one that somebody stopped stays
//! stopped (`always`: until the next start of the system), and between two
//! attempts there is a pause, which doubles from 0.1 to 60 seconds unless
//! the program ran for ten.

use alloc::format;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use linux_support::errno::*;

use super::{ctl, mono_ns, saved, sched, ticks_in, wait_on, Container, Notify, Res, CONTAINERS};
use crate::sync::{Mutex, SpinLock};

const SECOND: u64 = 1_000_000_000;
const FIRST_PAUSE: u64 = SECOND / 10;
const LONGEST: u64 = 60 * SECOND;

#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub enum Policy {
    #[default]
    No,
    /// If it failed; this many times at most (0: always).
    Failure(u32),
    Always,
    UnlessStopped,
}

impl Policy {
    pub fn new(kind: u32, most: u32) -> Res<Policy> {
        Ok(match kind {
            0 => Policy::No,
            1 => Policy::Failure(most),
            2 => Policy::Always,
            3 => Policy::UnlessStopped,
            _ => return Err(EINVAL),
        })
    }

    /// The other way round: kind and number.
    pub fn numbers(self) -> (u32, u32) {
        match self {
            Policy::No => (0, 0),
            Policy::Failure(most) => (1, most),
            Policy::Always => (2, 0),
            Policy::UnlessStopped => (3, 0),
        }
    }

    /// Whether a container that has run before starts with the system.
    pub fn at_start(self, by_hand: bool) -> bool {
        self == Policy::Always || self == Policy::UnlessStopped && !by_hand
    }
}

/// Where a container is with it.
#[derive(Default)]
pub struct Again {
    /// Somebody stopped it.
    pub by_hand: bool,
    tries: u32,
    pause: u64,
    /// When it was started last.
    began: u64,
    /// When it is to be started.
    at: Option<u64>,
}

/// Whoever starts, stops or removes a container has this.
pub static STARTING: Mutex<()> = Mutex::new(());
/// The system goes down: nothing starts any more.
static DOWN: AtomicBool = AtomicBool::new(false);
/// Containers to start with the system.
static WAITING: SpinLock<Vec<u32>> = SpinLock::new(Vec::new());
static NOTE: Notify = Notify::new();

fn tell() {
    static THREAD: AtomicBool = AtomicBool::new(false);
    if !THREAD.swap(true, Ordering::AcqRel) {
        sched::start(crate::task::kthread::spawn("linuxrun", run));
    }
    NOTE.fire();
}

/// Between two attempts.
pub fn pending(c: &Container) -> bool {
    c.again.lock().at.is_some()
}

/// It is started now (`by_hand`: because somebody wants it to).
pub fn began(c: &Container, by_hand: bool) {
    let mut a = c.again.lock();
    if by_hand {
        *a = Again::default();
    }
    (a.at, a.began) = (None, mono_ns());
}

/// Somebody stops it. (STARTING is held.)
pub fn stopped(c: &Container) {
    WAITING.lock().retain(|&id| id != c.id);
    let mut a = c.again.lock();
    (a.by_hand, a.at) = (true, None);
}

/// It has another policy from now on: for the next time it ends, or the
/// system starts. (STARTING is held.)
pub fn change(c: &Container, p: Policy) {
    *c.policy.lock() = p;
    if p == Policy::No {
        WAITING.lock().retain(|&id| id != c.id);
        c.again.lock().at = None;
    }
}

/// It has ended, or could not be started. (Before others can see that.)
pub fn ended(c: &Container, status: i32) {
    {
        let policy = *c.policy.lock();
        let mut a = c.again.lock();
        let wanted = match policy {
            Policy::No => false,
            Policy::Failure(most) => status != 0 && (most == 0 || a.tries < most),
            Policy::Always | Policy::UnlessStopped => true,
        };
        if !wanted || a.by_hand || DOWN.load(Ordering::Acquire) {
            return;
        }
        let now = mono_ns();
        if a.pause == 0 || now - a.began > 10 * SECOND {
            a.pause = FIRST_PAUSE;
        }
        a.tries += 1;
        a.at = Some(now + a.pause);
        a.pause = (a.pause * 2).min(LONGEST);
    }
    tell();
}

/// From now on nothing starts.
pub fn down() {
    DOWN.store(true, Ordering::Release);
    drop(STARTING.lock());
}

/// These are to start with the system.
pub fn at_start(l: Vec<u32>) {
    if !l.is_empty() {
        WAITING.lock().extend(l);
        tell();
    }
}

/// The system has started: look for containers where CONTAINER.EXE has
/// them if nothing else is said, or CONFIG.SYS says (SET CONTAINER_ROOT=).
pub fn boot(env: &[String]) {
    let root = env.iter().rev().find_map(|e| e.strip_prefix("CONTAINER_ROOT=")).filter(|r| !r.is_empty());
    let drive = (b'A' + crate::drivers::BOOT_DRIVE.load(Ordering::Relaxed).max(2)) as char;
    let root = root.map_or_else(|| format!("{drive}:\\RS2\\LINUX"), |r| r.trim_end_matches(['\\', '/']).replace('/', "\\"));
    let dir = format!("{root}\\CONTAIN");
    crate::task::kthread::spawn("linuxboot", move || {
        if let Err(e) = saved::restore(&dir) {
            crate::println!("linux: {dir}: error {e}");
        }
    });
}

/// The network's address is known, or is not coming.
fn network() {
    for _ in 0..300 {
        // (Link, DHCP, a lease.)
        let missing = (0..8).filter_map(crate::net::iface_info).any(|f| f.flags & 0b11001 == 0b01001);
        if !missing {
            return;
        }
        sched::sleep_ms(100);
    }
}

fn run() {
    loop {
        let seen = NOTE.count();
        if !WAITING.lock().is_empty() {
            network();
        }
        loop {
            // (Stopped until now: it is not among them any more.)
            let _g = STARTING.lock();
            let Some(&id) = WAITING.lock().first() else { break };
            WAITING.lock().remove(0);
            match ctl::container(id) {
                Ok(c) if !c.running() => c.again.lock().at = Some(mono_ns()),
                Ok(_) | Err(ESRCH) => {}
                Err(e) => crate::println!("linux: container {id} cannot be started (error {e})"),
            }
        }
        let l: Vec<Arc<Container>> = CONTAINERS.lock().values().cloned().collect();
        let mut next: Option<u64> = None;
        for c in l {
            let Some(at) = c.again.lock().at else { continue };
            if at > mono_ns() {
                next = Some(next.map_or(at, |n| n.min(at)));
                continue;
            }
            if let Err(e) = ctl::start_again(&c) {
                crate::println!("linux: container {} cannot be started (error {e})", c.name);
            }
            // (If that did not work there is another time to look at.)
            next = Some(0);
        }
        let deadline = next.map(|n| ticks_in(n.saturating_sub(mono_ns())));
        let _ = wait_on(&NOTE, deadline, || if NOTE.count() != seen { Ok(()) } else { Err(EAGAIN) });
    }
}
