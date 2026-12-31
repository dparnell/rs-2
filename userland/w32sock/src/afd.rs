//! The socket polls of Windows' ancillary function driver (`\Device\Afd`),
//! which programs use through NTDLL to wait for thousands of sockets on a
//! completion port: wepoll (Java's selectors), libuv, Rust's mio. W32NTDLL
//! hands IOCTL_AFD_POLL here.
//!
//! A poll that finds nothing ready is kept, and a thread of the DLL's waits
//! for all kept ones at once (Rs2Poll); a byte through a pair of
//! sockets wakes it when there is one more. A poll ends once: its result goes to
//! the caller's structure, its status block says so, and a packet to the
//! port of the device's handle.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicI32, Ordering};

use tcpipcore::sock;
use tcpipcore::sync::Lock;

use crate::{rd32, wr32, CreateThread, Sleep};

const STATUS_SUCCESS: u32 = 0;
const STATUS_PENDING: u32 = 0x103;
const STATUS_CANCELLED: u32 = 0xc000_0120;
const STATUS_NOT_FOUND: u32 = 0xc000_0225;
const STATUS_INVALID_PARAMETER: u32 = 0xc000_000d;

const RECEIVE: u32 = 1;
const SEND: u32 = 4;
const DISCONNECT: u32 = 8;
const LOCAL_CLOSE: u32 = 0x20;
const ACCEPT: u32 = 0x80;

// Rs2Poll's events (kernel/src/net/socket.rs).
pub const POLL_IN: u8 = 1;
pub const POLL_OUT: u8 = 2;
pub const POLL_CLOSED: u8 = 4;
pub const POLL_INVALID: u8 = 8;

unsafe extern "C" {
    #[link_name = "RS2API.720"]
    fn Rs2Poll(items: *mut Item, n: u32, ms: i32, ready: *mut u32) -> u32;
}
unsafe extern "stdcall" {
    #[link_name = "W32KERN.Rs2W32Completed"]
    fn Rs2W32Completed(device: u32, ov: usize, status: u32, n: u32);
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Item {
    pub h: u32,
    kind: u8,
    pub want: u8,
    pub got: u8,
    zero: u8,
}

impl Item {
    pub fn new(s: u32, want: u8) -> Item {
        Item { h: s, kind: 1, want, got: 0, zero: 0 }
    }
}

#[derive(Clone)]
struct Poll {
    device: u32,
    s: u32,
    events: u32,
    out: usize,
    iosb: usize,
    /// The packet's OVERLAPPED.
    cx: usize,
    /// GetTickCount-like time to give up at (None: never).
    until: Option<u32>,
}

static POLLS: Lock<Vec<Poll>> = Lock::new(Vec::new());
static THREAD: AtomicBool = AtomicBool::new(false);
/// A connected pair: what is sent to the second wakes the thread.
static WAKE: AtomicI32 = AtomicI32::new(-1);
static WAKE_TO: AtomicI32 = AtomicI32::new(-1);

pub fn now() -> u32 {
    let mut ms = 0u32;
    // QSV_MS_COUNT
    unsafe { os2::DosQuerySysInfo(14, 14, &mut ms, 4) };
    ms
}

fn wanted(events: u32) -> u8 {
    (if events & (RECEIVE | ACCEPT | DISCONNECT) != 0 { POLL_IN } else { 0 }) | (if events & SEND != 0 { POLL_OUT } else { 0 })
}

/// What was found, in the driver's terms.
fn events_of(p: &Poll, got: u8) -> u32 {
    let mut e = 0;
    if got & POLL_INVALID != 0 {
        return LOCAL_CLOSE;
    }
    if got & (POLL_IN | POLL_CLOSED) != 0 {
        let r = p.events & (RECEIVE | ACCEPT);
        e |= if r != 0 && got & POLL_IN != 0 { r } else { DISCONNECT };
    }
    if got & POLL_OUT != 0 {
        e |= SEND;
    }
    if got & POLL_CLOSED != 0 {
        e |= SEND | DISCONNECT;
    }
    e & p.events
}

pub fn poll(items: &mut [Item], ms: i32) -> bool {
    let mut n = 0;
    unsafe { Rs2Poll(items.as_mut_ptr(), items.len() as u32, ms, &mut n) == 0 }
}

/// The poll's end: `events` 0 is none in its time.
fn done(p: &Poll, events: u32, status: u32) {
    let n = if events != 0 { 1 } else { 0 };
    // AFD_POLL_INFO: the timeout, the number of handles, exclusive; each
    // handle's events and status after the handle.
    wr32(p.out, 8, n);
    wr32(p.out, 16 + crate::W, events);
    wr32(p.out, 20 + crate::W, 0);
    let len = 16 + n * (8 + crate::W as u32);
    // IO_STATUS_BLOCK: the length first, the status last.
    unsafe {
        *((p.iosb + crate::W) as *mut usize) = len as usize;
        (*(p.iosb as *const core::sync::atomic::AtomicU32)).store(status, Ordering::Release);
        Rs2W32Completed(p.device, p.cx, status, len);
    }
}

fn wake() {
    let s = WAKE_TO.load(Ordering::Acquire);
    if s >= 0 {
        unsafe { sock::send(crate::api::ABI, s, b"x".as_ptr(), 1, 0) };
    }
}

/// There is more to wait for.
pub fn changed() {
    ensure_thread();
    wake();
}

unsafe extern "C" {
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2AfdThread")]
    fn __w32t_Rs2AfdThread();
}

fn ensure_thread() {
    if THREAD.swap(true, Ordering::AcqRel) {
        return;
    }
    // (AF_UNIX streams.)
    let mut v = [0i32; 2];
    if unsafe { sock::socketpair(1, 1, 0, v.as_mut_ptr()) } == 0 {
        WAKE_TO.store(v[1], Ordering::Release);
        WAKE.store(v[0], Ordering::Release);
    }
    let mut tid = 0;
    let start = (__w32t_Rs2AfdThread as unsafe extern "C" fn()) as usize;
    unsafe { CreateThread(0, 64 * 1024, start, 0, 0, &mut tid) };
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2AfdThread(_p: usize) -> u32 {
    let w = WAKE.load(Ordering::Acquire);
    loop {
        let polls = POLLS.lock().clone();
        let mut items: Vec<Item> = polls.iter().map(|p| Item::new(p.s, wanted(p.events))).collect();
        items.extend(crate::ovl::waiting());
        let t = now();
        let left = polls.iter().filter_map(|p| p.until).map(|u| (u.wrapping_sub(t) as i32).max(0)).min();
        // (Without a socket to be woken by: a look now and then.)
        let ms = if w < 0 { 10 } else { left.unwrap_or(-1) };
        if w >= 0 {
            items.push(Item::new(w as u32, POLL_IN));
        }
        if !poll(&mut items, ms) {
            unsafe { Sleep(10) };
            continue;
        }
        if w >= 0 && items.last().is_some_and(|i| i.got != 0) {
            let mut b = [0u8; 64];
            unsafe { sock::recvfrom(crate::api::ABI, w, b.as_mut_ptr(), 64, 0, core::ptr::null_mut(), core::ptr::null_mut()) };
        }
        crate::ovl::ready(&items[polls.len()..items.len() - (w >= 0) as usize]);
        let t = now();
        for (p, i) in polls.iter().zip(&items) {
            let e = events_of(p, i.got);
            if e != 0 || p.until.is_some_and(|u| u.wrapping_sub(t) as i32 <= 0) {
                // Unless it was cancelled meanwhile.
                let mine = {
                    let mut g = POLLS.lock();
                    g.iter().position(|q| q.iosb == p.iosb && q.device == p.device && q.s == p.s).map(|k| g.remove(k))
                };
                if let Some(p) = mine {
                    done(&p, e, STATUS_SUCCESS);
                }
            }
        }
    }
}

/// IOCTL_AFD_POLL for one socket: STATUS_PENDING (also when it has ended
/// already: the packet tells).
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2W32AfdPoll(device: u32, cx: usize, iosb: usize, info: usize, len: u32, out: usize) -> u32 {
    if info == 0 || out == 0 || len < 24 + crate::W as u32 || rd32(info, 8) != 1 {
        return STATUS_INVALID_PARAMETER;
    }
    // In 100 ns, negative: from now on. The largest number: for ever.
    let time = unsafe { (info as *const i64).read_unaligned() };
    let until = (time > i64::MIN && time <= 0).then(|| now().wrapping_add((-time / 10_000).min(0x3fff_ffff) as u32));
    let p = Poll { device, s: rd32(info, 16), events: rd32(info, 16 + crate::W), out, iosb, cx, until };
    wr32(iosb, 0, STATUS_PENDING);
    let mut item = [Item::new(p.s, wanted(p.events))];
    poll(&mut item, 0);
    let e = events_of(&p, item[0].got);
    if e != 0 || time == 0 {
        done(&p, e, STATUS_SUCCESS);
        return STATUS_PENDING;
    }
    POLLS.lock().push(p);
    changed();
    STATUS_PENDING
}

/// NtCancelIoFileEx: the poll with this status block, or all of the
/// device's.
#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2W32AfdCancel(device: u32, iosb: usize) -> u32 {
    let mut found = STATUS_NOT_FOUND;
    loop {
        let p = {
            let mut g = POLLS.lock();
            g.iter().position(|p| p.device == device && (iosb == 0 || p.iosb == iosb)).map(|i| g.remove(i))
        };
        let Some(p) = p else { return found };
        done(&p, 0, STATUS_CANCELLED);
        found = STATUS_SUCCESS;
    }
}
