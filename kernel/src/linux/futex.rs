//! futex: threads that wait for a word in memory to change.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use linux_support::disk::AWAY;
use linux_support::errno::*;

use super::{wait_for, Proc, Res};
use crate::net::Waiter;
use crate::sync::SpinLock;

type Key = (u64, u64);

struct Sleeper {
    w: Arc<Waiter>,
    bits: u32,
    woken: AtomicBool,
}

static TABLE: SpinLock<BTreeMap<Key, Vec<Arc<Sleeper>>>> = SpinLock::new(BTreeMap::new());

/// Have the word in memory: with the table locked it cannot be read from a
/// disk.
fn here(p: &Proc, at: u64, write: bool) -> Res<()> {
    p.with_mm(|mm| mm.word(at, write).map(|_| ()))
}

/// It has gone again since (another thread has unmapped it): as if the word
/// had changed, which programs try again for.
fn again(e: Errno) -> Errno {
    if e == AWAY { EAGAIN } else { e }
}

/// Sleep while the word is `val`. EAGAIN: it was not.
pub fn wait(p: &Proc, at: u64, val: u32, bits: u32, deadline: Option<u64>) -> Res<()> {
    if bits == 0 {
        return Err(EINVAL);
    }
    let s = Arc::new(Sleeper { w: Waiter::new(), bits, woken: AtomicBool::new(false) });
    here(p, at, false)?;
    {
        let mut g = TABLE.lock();
        let mut mm = p.mm.lock();
        let key = mm.futex_key(at)?;
        if mm.word(at, false).map_err(again)?.load(Ordering::SeqCst) != val {
            return Err(EAGAIN);
        }
        drop(mm);
        g.entry(key).or_default().push(s.clone());
    }
    let r = wait_for(&s.w, deadline, || if s.woken.load(Ordering::Acquire) { Ok(()) } else { Err(EAGAIN) });
    // Taken out of the table by who wakes it, wherever it has been moved.
    let mut g = TABLE.lock();
    if s.woken.load(Ordering::Acquire) {
        return Ok(());
    }
    g.retain(|_, v| {
        v.retain(|x| !Arc::ptr_eq(x, &s));
        !v.is_empty()
    });
    r.map_err(|e| if e == EAGAIN { ETIMEDOUT } else { e })
}

fn wake_in(g: &mut BTreeMap<Key, Vec<Arc<Sleeper>>>, key: Key, n: u32, bits: u32, out: &mut Vec<Arc<Sleeper>>) -> u32 {
    let Some(v) = g.get_mut(&key) else { return 0 };
    let mut k = 0;
    v.retain(|s| {
        if k < n && s.bits & bits != 0 {
            k += 1;
            s.woken.store(true, Ordering::Release);
            out.push(s.clone());
            false
        } else {
            true
        }
    });
    if v.is_empty() {
        g.remove(&key);
    }
    k
}

pub fn wake(key: Key, n: u32, bits: u32) -> u32 {
    let mut out = Vec::new();
    let k = wake_in(&mut TABLE.lock(), key, n, bits, &mut out);
    out.iter().for_each(|s| s.w.fire());
    k
}

/// Wake `n` at `a`, move up to `m` of the others to `b`; only if the word
/// at `a` is `cmp`.
pub fn requeue(p: &Proc, a: u64, b: u64, n: u32, m: u32, cmp: Option<u32>) -> Res<(u32, u32)> {
    if cmp.is_some() {
        here(p, a, false)?;
    }
    let mut out = Vec::new();
    let r = {
        let mut g = TABLE.lock();
        let (ka, kb) = {
            let mut mm = p.mm.lock();
            let k = (mm.futex_key(a)?, mm.futex_key(b)?);
            if let Some(c) = cmp {
                if mm.word(a, false).map_err(again)?.load(Ordering::SeqCst) != c {
                    return Err(EAGAIN);
                }
            }
            k
        };
        let k = wake_in(&mut g, ka, n, u32::MAX, &mut out);
        let mut moved = Vec::new();
        if ka != kb {
            if let Some(v) = g.get_mut(&ka) {
                let c = v.len().min(m as usize);
                moved = v.drain(..c).collect();
                if v.is_empty() {
                    g.remove(&ka);
                }
            }
        }
        let c = moved.len() as u32;
        if c > 0 {
            g.entry(kb).or_default().extend(moved);
        }
        (k, c)
    };
    out.iter().for_each(|s| s.w.fire());
    Ok(r)
}

/// FUTEX_WAKE_OP.
pub fn wake_op(p: &Proc, a: u64, b: u64, n: u32, m: u32, op: u32) -> Res<u32> {
    here(p, b, true)?;
    let mut out = Vec::new();
    let k = {
        let mut g = TABLE.lock();
        let (ka, kb, old) = {
            let mut mm = p.mm.lock();
            let (ka, kb) = (mm.futex_key(a)?, mm.futex_key(b)?);
            let w = mm.word(b, true).map_err(again)?;
            let sx = |v: u32| ((v << 20) as i32 >> 20) as u32;
            let mut arg = sx(op >> 12 & 0xfff);
            if op >> 31 != 0 {
                arg = 1 << (arg & 31);
            }
            let old = match op >> 28 & 7 {
                0 => w.swap(arg, Ordering::SeqCst),
                1 => w.fetch_add(arg, Ordering::SeqCst),
                2 => w.fetch_or(arg, Ordering::SeqCst),
                3 => w.fetch_and(!arg, Ordering::SeqCst),
                4 => w.fetch_xor(arg, Ordering::SeqCst),
                _ => return Err(ENOSYS),
            };
            let c = sx(op & 0xfff) as i32;
            let o = old as i32;
            let yes = match op >> 24 & 15 {
                0 => o == c,
                1 => o != c,
                2 => o < c,
                3 => o <= c,
                4 => o > c,
                5 => o >= c,
                _ => return Err(ENOSYS),
            };
            (ka, kb, yes)
        };
        let k = wake_in(&mut g, ka, n, u32::MAX, &mut out);
        k + if old { wake_in(&mut g, kb, m, u32::MAX, &mut out) } else { 0 }
    };
    out.iter().for_each(|s| s.w.fire());
    Ok(k)
}
