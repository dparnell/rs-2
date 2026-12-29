//! WSAAsyncSelect (a window message for each network event) and
//! WSAEventSelect (an event set, the events recorded for
//! WSAEnumNetworkEvents). A thread of the DLL's watches the sockets
//! that have either, with select:
//!
//! - FD_ACCEPT when a listening socket is readable, FD_READ when a
//!   connected one has data, FD_CLOSE when it is readable with none (the
//!   peer closed); each is sent once, then again only after the call that
//!   re-enables it (accept, recv), as Windows does;
//! - FD_CONNECT when a non-blocking connect finishes (with its error),
//!   then FD_WRITE; FD_WRITE again after a send that would have blocked.
//!
//! Both put the socket in non-blocking mode, as Windows does.

use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, Ordering};

use tcpipcore::sock;
use tcpipcore::sync::Lock;

use crate::api::ABI;
use crate::*;

pub const FD_READ: u32 = 0x01;
pub const FD_WRITE: u32 = 0x02;
pub const FD_OOB: u32 = 0x04;
pub const FD_ACCEPT: u32 = 0x08;
pub const FD_CONNECT: u32 = 0x10;
pub const FD_CLOSE: u32 = 0x20;
const FD_ALL: u32 = 0x3f;

const SOL_SOCKET: i32 = 0xffff;
const SO_ERROR: i32 = 0x1007;

#[derive(Clone)]
struct Watch {
    s: u32,
    /// WSAAsyncSelect's window and message (hwnd 0: none).
    hwnd: u32,
    msg: u32,
    /// WSAEventSelect's event (0: none).
    event: u32,
    /// The events asked for.
    mask: u32,
    /// Events that may be sent now (re-enabled after being sent).
    armed: u32,
    /// Events that happened (for WSAEnumNetworkEvents), and their errors
    /// by FD_*_BIT.
    happened: u32,
    errors: [i32; 10],
    connecting: bool,
    listening: bool,
    closed: bool,
}

static WATCHES: Lock<Vec<Watch>> = Lock::new(Vec::new());
/// Sockets that are listening or connecting, though nothing watches
/// them yet (WSAAsyncSelect may come after listen or connect).
static STATE: Lock<Vec<(u32, bool, bool)>> = Lock::new(Vec::new());
static THREAD: AtomicBool = AtomicBool::new(false);

unsafe extern "C" {
    #[cfg_attr(target_arch = "x86_64", link_name = "Rs2SockWatcher")]
    fn __w32t_Rs2SockWatcher();
}

fn ensure_thread() {
    if THREAD.swap(true, Ordering::AcqRel) {
        return;
    }
    let mut tid = 0;
    let start = (__w32t_Rs2SockWatcher as unsafe extern "C" fn()) as usize;
    unsafe { CreateThread(0, 64 * 1024, start, 0, 0, &mut tid) };
}

fn set_nonblocking(s: u32) {
    let mut on: u32 = 1;
    unsafe { sock::ioctl(ABI, s as i32, sock::FIONBIO, &mut on as *mut u32 as *mut u8) };
}

fn state_of(s: u32) -> (bool, bool) {
    STATE.lock().iter().find(|e| e.0 == s).map_or((false, false), |e| (e.1, e.2))
}

fn set_state(s: u32, listening: Option<bool>, connecting: Option<bool>) {
    let mut g = STATE.lock();
    let i = match g.iter().position(|e| e.0 == s) {
        Some(i) => i,
        None => {
            g.push((s, false, false));
            g.len() - 1
        }
    };
    if let Some(l) = listening {
        g[i].1 = l;
    }
    if let Some(c) = connecting {
        g[i].2 = c;
    }
}

/// Watch a socket (`mask` 0: stop).
fn watch(s: u32, hwnd: u32, msg: u32, event: u32, mask: u32) {
    let (listening, connecting) = state_of(s);
    {
        let mut g = WATCHES.lock();
        g.retain(|w| w.s != s);
        if mask != 0 {
            g.push(Watch { s, hwnd, msg, event, mask, armed: FD_ALL, happened: 0, errors: [0; 10], connecting, listening, closed: false });
        }
    }
    if mask != 0 {
        set_nonblocking(s);
        ensure_thread();
    }
}

/// WSAAsyncSelect(s, hwnd, msg, events).
#[unsafe(no_mangle)]
pub extern "stdcall" fn WSAAsyncSelect(s: u32, hwnd: u32, msg: u32, events: u32) -> i32 {
    if hwnd == 0 && events != 0 {
        return fail(WSAEINVAL);
    }
    watch(s, hwnd, msg, 0, events & FD_ALL);
    0
}

/// WSAEventSelect(s, event, events).
#[unsafe(no_mangle)]
pub extern "stdcall" fn WSAEventSelect(s: u32, event: u32, events: u32) -> i32 {
    if event == 0 && events != 0 {
        return fail(WSAEINVAL);
    }
    watch(s, 0, 0, event, events & FD_ALL);
    0
}

/// WSAEnumNetworkEvents(s, event, WSANETWORKEVENTS {lNetworkEvents,
/// iErrorCode[10]}): what happened since the last call; the event reset.
#[unsafe(no_mangle)]
pub extern "stdcall" fn WSAEnumNetworkEvents(s: u32, event: u32, out: usize) -> i32 {
    if out == 0 {
        return fail(WSAEFAULT);
    }
    let (happened, errors) = {
        let mut g = WATCHES.lock();
        match g.iter_mut().find(|w| w.s == s) {
            Some(w) => (core::mem::take(&mut w.happened), core::mem::replace(&mut w.errors, [0; 10])),
            None => (0, [0; 10]),
        }
    };
    if event != 0 {
        unsafe { ResetEvent(event) };
    }
    wr32(out, 0, happened);
    for (i, e) in errors.iter().enumerate() {
        wr32(out, 4 + 4 * i, *e as u32);
    }
    0
}

// ---- What the socket calls tell this module ----

pub fn connecting(s: u32) {
    set_state(s, None, Some(true));
    let mut g = WATCHES.lock();
    if let Some(w) = g.iter_mut().find(|w| w.s == s) {
        w.connecting = true;
        w.armed |= FD_CONNECT | FD_WRITE;
    }
}

/// Connected without waiting: what watches the socket gets its
/// FD_CONNECT from the next look.
pub fn connected(s: u32) {
    let mut g = WATCHES.lock();
    if let Some(w) = g.iter_mut().find(|w| w.s == s) {
        w.connecting = true;
        w.armed |= FD_CONNECT | FD_WRITE;
    }
}

pub fn listening(s: u32) {
    set_state(s, Some(true), None);
    let mut g = WATCHES.lock();
    if let Some(w) = g.iter_mut().find(|w| w.s == s) {
        w.listening = true;
    }
}

/// A call that re-enables events (recv: FD_READ; accept: FD_ACCEPT; a
/// send that would block: FD_WRITE).
pub fn rearm(s: u32, ev: u32) {
    let mut g = WATCHES.lock();
    if let Some(w) = g.iter_mut().find(|w| w.s == s) {
        w.armed |= ev;
    }
}

/// A socket accepted from a watched one is watched the same way.
pub fn inherit(from: u32, s: u32) {
    let w = WATCHES.lock().iter().find(|w| w.s == from).cloned();
    if let Some(w) = w {
        watch(s, w.hwnd, w.msg, w.event, w.mask);
    }
}

pub fn forget(s: u32) {
    WATCHES.lock().retain(|w| w.s != s);
    STATE.lock().retain(|e| e.0 != s);
}

// ---- The watcher thread ----

/// Send event `ev` (error `err`) for `w`: the message, or the event.
fn signal(w: &mut Watch, ev: u32, err: i32) {
    if w.mask & ev == 0 {
        return;
    }
    w.armed &= !ev;
    if w.hwnd != 0 {
        unsafe { PostMessageW(w.hwnd, w.msg, w.s as usize, handle(ev | (err as u32) << 16)) };
    }
    if w.event != 0 {
        w.happened |= ev;
        w.errors[ev.trailing_zeros() as usize] = err;
        unsafe { SetEvent(w.event) };
    }
}

fn pending_bytes(s: u32) -> i32 {
    let mut n: u32 = 0;
    let r = unsafe { sock::ioctl(ABI, s as i32, sock::FIONREAD, &mut n as *mut u32 as *mut u8) };
    if r < 0 { -1 } else { n as i32 }
}

fn so_error(s: u32) -> i32 {
    let mut e = 0i32;
    let mut n = 4;
    unsafe { sock::getsockopt(s as i32, SOL_SOCKET, SO_ERROR, &mut e as *mut i32 as *mut u8, &mut n) };
    if e != 0 && e < 10000 { e + 10000 } else { e }
}

/// One look at every watched socket.
fn poll_once() -> bool {
    let snapshot: Vec<Watch> = WATCHES.lock().clone();
    if snapshot.is_empty() {
        return false;
    }
    let mut rd = Vec::new();
    let mut wrl = Vec::new();
    for w in &snapshot {
        if w.closed {
            continue;
        }
        let want_read = if w.listening { w.armed & FD_ACCEPT != 0 } else { w.armed & (FD_READ | FD_CLOSE) != 0 } && !w.connecting;
        if want_read {
            rd.push(w.s as i32);
        }
        if w.connecting || w.armed & FD_WRITE != 0 && !w.listening {
            wrl.push(w.s as i32);
        }
    }
    if rd.is_empty() && wrl.is_empty() {
        return false;
    }
    let mut all: Vec<i32> = rd.iter().chain(wrl.iter()).copied().collect();
    let n = unsafe { sock::os2_select(all.as_mut_ptr(), rd.len() as i32, wrl.len() as i32, 0, 50) };
    if n <= 0 {
        return true;
    }
    let readable: Vec<u32> = all[..rd.len()].iter().filter(|&&s| s != -1).map(|&s| s as u32).collect();
    let writable: Vec<u32> = all[rd.len()..].iter().filter(|&&s| s != -1).map(|&s| s as u32).collect();
    // The facts first (outside the lock: ioctl and getsockopt are
    // kernel calls), then the signals.
    let facts: Vec<(u32, i32, i32)> = snapshot
        .iter()
        .map(|w| {
            let bytes = if readable.contains(&w.s) && !w.listening { pending_bytes(w.s) } else { 0 };
            let err = if writable.contains(&w.s) && w.connecting { so_error(w.s) } else { 0 };
            (w.s, bytes, err)
        })
        .collect();
    let mut g = WATCHES.lock();
    for w in g.iter_mut() {
        let Some(&(_, bytes, err)) = facts.iter().find(|f| f.0 == w.s) else { continue };
        if writable.contains(&w.s) {
            if w.connecting {
                w.connecting = false;
                signal(w, FD_CONNECT, err);
                if err != 0 {
                    continue;
                }
            }
            if w.armed & FD_WRITE != 0 {
                signal(w, FD_WRITE, 0);
            }
        }
        if readable.contains(&w.s) {
            if w.listening {
                if w.armed & FD_ACCEPT != 0 {
                    signal(w, FD_ACCEPT, 0);
                }
            } else if bytes > 0 {
                if w.armed & FD_READ != 0 {
                    signal(w, FD_READ, 0);
                }
            } else if !w.closed {
                // Readable with nothing to read: the peer closed.
                w.closed = true;
                signal(w, FD_CLOSE, 0);
            }
        }
    }
    true
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn Rs2SockWatcher(_p: u32) -> u32 {
    loop {
        // Windows gone: their watches go too.
        WATCHES.lock().retain(|w| w.hwnd == 0 || unsafe { IsWindow(w.hwnd) } != 0);
        if !poll_once() {
            unsafe { Sleep(100) };
        } else {
            unsafe { Sleep(10) };
        }
    }
}
