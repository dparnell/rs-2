//! Waiting for several files at once: poll, select and epoll.

use alloc::collections::BTreeMap;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;

use linux_support::errno::*;

use super::file::OpenFile;
use super::{wait_for, Notify, Res};
use crate::net::Waiter;
use crate::sync::SpinLock;

pub const IN: u32 = 1;
pub const PRI: u32 = 2;
pub const OUT: u32 = 4;
pub const ERR: u32 = 8;
pub const HUP: u32 = 0x10;
pub const NVAL: u32 = 0x20;
pub const RDHUP: u32 = 0x2000;
const RDNORM: u32 = 0x40;
const WRNORM: u32 = 0x100;

const ONESHOT: u32 = 1 << 30;
const EDGE: u32 = 1 << 31;

/// The events of `f` among those asked for (errors always are).
pub fn events(f: &OpenFile, want: u32) -> u32 {
    let e = f.poll();
    let e = e | if e & IN != 0 { RDNORM } else { 0 } | if e & OUT != 0 { WRNORM } else { 0 };
    e & (want | ERR | HUP)
}

/// poll(): the files (None: a bad descriptor, −1: not looked at), what is
/// asked of each, and what holds. How many have something; 0 when the time
/// is over.
pub fn poll(files: &[(Option<Arc<OpenFile>>, u32)], got: &mut [u32], deadline: Option<u64>) -> Res<usize> {
    let mut look = || {
        let mut n = 0;
        for ((f, want), g) in files.iter().zip(got.iter_mut()) {
            *g = f.as_ref().map_or(*g & NVAL, |f| events(f, *want));
            n += (*g != 0) as usize;
        }
        if n > 0 { Ok(n) } else { Err(EAGAIN) }
    };
    match look() {
        Err(EAGAIN) if deadline.is_none_or(|d| crate::irq::ticks() < d) => {}
        Err(EAGAIN) => return Ok(0),
        r => return r,
    }
    let w = Waiter::new();
    files.iter().filter_map(|f| f.0.as_ref()).for_each(|f| f.watch(&w));
    let r = wait_for(&w, deadline, look);
    files.iter().filter_map(|f| f.0.as_ref()).for_each(|f| f.unwatch(&w));
    match r {
        Err(EAGAIN) => Ok(0),
        r => r,
    }
}

#[derive(Clone)]
struct Item {
    file: Weak<OpenFile>,
    events: u32,
    data: u64,
    /// What was reported last, for edge-triggered ones.
    last: (u64, u32),
}

pub struct Epoll {
    items: SpinLock<BTreeMap<i32, Item>>,
    /// Items came or changed.
    note: Notify,
}

impl Epoll {
    pub fn new() -> Arc<Epoll> {
        Arc::new(Epoll { items: SpinLock::new(BTreeMap::new()), note: Notify::new() })
    }

    /// epoll_ctl: 1 add, 2 delete, 3 change.
    pub fn control(&self, op: i32, fd: i32, f: &Arc<OpenFile>, events: u32, data: u64) -> Res<()> {
        {
            let mut g = self.items.lock();
            // (A closed file's number may be another's by now.)
            let known = g.get(&fd).is_some_and(|i| i.file.upgrade().is_some_and(|x| Arc::ptr_eq(&x, f)));
            let item = Item { file: Arc::downgrade(f), events, data, last: (u64::MAX, 0) };
            match op {
                1 if known => return Err(EEXIST),
                2 | 3 if !known => return Err(ENOENT),
                1 | 3 => drop(g.insert(fd, item)),
                2 => drop(g.remove(&fd)),
                _ => return Err(EINVAL),
            }
        }
        self.note.fire();
        Ok(())
    }

    fn files(&self) -> Vec<Weak<OpenFile>> {
        let mut g = self.items.lock();
        g.retain(|_, i| i.file.strong_count() > 0);
        g.values().map(|i| i.file.clone()).collect()
    }

    pub fn watch(&self, w: &Arc<Waiter>) {
        self.note.watch(w);
        self.files().iter().filter_map(|f| f.upgrade()).for_each(|f| f.watch(w));
    }

    pub fn unwatch(&self, w: &Arc<Waiter>) {
        self.note.unwatch(w);
        self.files().iter().filter_map(|f| f.upgrade()).for_each(|f| f.unwatch(w));
    }

    /// The events there are, at most `max`; `take`: they count as reported.
    fn collect(&self, max: usize, take: bool) -> Vec<(u32, u64)> {
        let items: Vec<(i32, Item)> = self.items.lock().iter().map(|(&n, i)| (n, i.clone())).collect();
        let mut out = Vec::new();
        for (n, i) in items {
            if out.len() >= max {
                break;
            }
            let Some(f) = i.file.upgrade() else { continue };
            // (Disabled after EPOLLONESHOT.)
            if i.events & !(ONESHOT | EDGE) == 0 {
                continue;
            }
            let edge = f.edge();
            let e = events(&f, i.events);
            if e == 0 || i.events & EDGE != 0 && i.last == (edge, e) {
                continue;
            }
            out.push((e, i.data));
            if take && i.events & (EDGE | ONESHOT) != 0 {
                if let Some(x) = self.items.lock().get_mut(&n) {
                    x.last = (edge, e);
                    if i.events & ONESHOT != 0 {
                        x.events &= ONESHOT | EDGE;
                    }
                }
            }
        }
        out
    }

    pub fn any(&self) -> bool {
        !self.collect(1, false).is_empty()
    }

    pub fn wait(&self, max: usize, deadline: Option<u64>) -> Res<Vec<(u32, u64)>> {
        let e = self.collect(max, true);
        if !e.is_empty() || deadline.is_some_and(|d| crate::irq::ticks() >= d) {
            return Ok(e);
        }
        let w = Waiter::new();
        loop {
            // (Not kept from being closed meanwhile.)
            let count = self.note.count();
            let files = self.files();
            self.note.watch(&w);
            files.iter().filter_map(|f| f.upgrade()).for_each(|f| f.watch(&w));
            let r = wait_for(&w, deadline, || {
                let e = self.collect(max, true);
                // Other files: watch those.
                if e.is_empty() && self.note.count() == count { Err(EAGAIN) } else { Ok(e) }
            });
            self.note.unwatch(&w);
            files.iter().filter_map(|f| f.upgrade()).for_each(|f| f.unwatch(&w));
            match r {
                Ok(e) if e.is_empty() => {}
                Err(EAGAIN) => return Ok(Vec::new()),
                r => return r,
            }
        }
    }
}
