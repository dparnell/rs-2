//! WaitOnAddress and its wakeups (Windows 8): a thread sleeps until
//! another says that the value at an address may have changed. SBCL's
//! locks are made of these.
//!
//! Who waits is in a list, by address, each thread with an event of its
//! own. The value is compared with the list locked, and a waker takes the
//! same lock after it has stored the new value: so a waiter either sees
//! that or is in the list, and no wakeup is lost.

use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;

use crate::sync::*;
use crate::{err, fail, Global, FALSE, TRUE};

const ERROR_TIMEOUT: u32 = 1460;

static WAITERS: Global<VecDeque<(usize, Arc<Waitable>)>> = Global::new(VecDeque::new());

fn signal(e: &Waitable) {
    e.update(|k| {
        if let Kind::Event { signaled, .. } = k {
            *signaled = true;
        }
    });
}

/// WaitOnAddress(address, compare, size, ms): TRUE at once if the value
/// is not (or no longer) `compare`'s.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WaitOnAddress(addr: *const u8, compare: *const u8, size: usize, ms: u32) -> i32 {
    if addr.is_null() || compare.is_null() || !matches!(size, 1 | 2 | 4 | 8) || addr as usize % size != 0 {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let same = || unsafe {
        match size {
            1 => addr.read_volatile() == compare.read(),
            2 => (addr as *const u16).read_volatile() == (compare as *const u16).read_unaligned(),
            4 => (addr as *const u32).read_volatile() == (compare as *const u32).read_unaligned(),
            _ => (addr as *const u64).read_volatile() == (compare as *const u64).read_unaligned(),
        }
    };
    let ev = Waitable::new(Kind::Event { manual: false, signaled: false });
    let listed = WAITERS.with(|w| {
        let s = same();
        if s {
            w.push_back((addr as usize, ev.clone()));
        }
        s
    });
    if !listed || wait(core::slice::from_ref(&ev), false, ms) == WAIT_OBJECT_0 {
        return TRUE;
    }
    // (Woken between the time running out and now: no longer listed.)
    let late = WAITERS.with(|w| match w.iter().position(|(_, e)| Arc::ptr_eq(e, &ev)) {
        Some(i) => {
            w.remove(i);
            false
        }
        None => true,
    });
    if late { TRUE } else { fail(ERROR_TIMEOUT, FALSE) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WakeByAddressSingle(addr: *const u8) {
    let e = WAITERS.with(|w| w.iter().position(|x| x.0 == addr as usize).and_then(|i| w.remove(i)));
    if let Some((_, e)) = e {
        signal(&e);
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WakeByAddressAll(addr: *const u8) {
    let mut all = Vec::new();
    WAITERS.with(|w| {
        w.retain(|x| {
            if x.0 == addr as usize {
                all.push(x.1.clone());
            }
            x.0 != addr as usize
        })
    });
    for e in all {
        signal(&e);
    }
}
