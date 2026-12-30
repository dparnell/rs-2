//! Overlapped socket calls: a receive, send, accept (AcceptEx) or connect
//! (ConnectEx) with an OVERLAPPED that cannot be done at once is pending
//! (WSA_IO_PENDING) and ends later, with the OVERLAPPED's event, a packet
//! to the socket's completion port or a completion routine, as Java's
//! asynchronous channels, Python's asyncio and servers of all kinds use
//! them.
//!
//! None of these calls waits: each is tried when it is made and, by the
//! thread of afd.rs, when the socket is ready for it. A socket's calls in
//! one direction end in the order they were made.

use alloc::vec::Vec;

use os2::net::{Rs2SockAcceptInto, Rs2SockConnectEx, Rs2SockRecvFrom, Rs2SockSend, Rs2SockSendTo, SockAddrIn};
use tcpipcore::sync::Lock;

use crate::afd::{Item, POLL_IN, POLL_OUT};
use crate::*;

const STATUS_PENDING: u32 = 0x103;
const WSA_IO_PENDING: i32 = 997;
const WSA_IO_INCOMPLETE: i32 = 996;
const WSA_OPERATION_ABORTED: i32 = 995;

/// The kernel's flag for a call that does not wait.
const DONTWAIT: u32 = 0x80;
const EWOULDBLOCK: u32 = 35;
const EINPROGRESS: u32 = 36;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.Rs2W32SocketDone"]
    fn Rs2W32SocketDone(s: u32, ov: usize, n: u32, error: u32, routine: usize, tid: u32);
    #[link_name = "W32KERN.Rs2W32SocketClosed"]
    fn Rs2W32SocketClosed(s: u32);
    #[link_name = "W32KERN.Rs2W32SetSocketCancel"]
    fn Rs2W32SetSocketCancel(f: usize);
    #[link_name = "W32KERN.GetCurrentThreadId"]
    fn GetCurrentThreadId() -> u32;
}

pub enum What {
    /// Where the sender's address and its length, and the flags go.
    Recv { bufs: Vec<(usize, usize)>, flags: u32, from: usize, fromlen: usize },
    /// `to`: a sockaddr_in, for a datagram.
    Send { bufs: Vec<(usize, usize)>, flags: u32, to: Option<[u8; 16]> },
    /// AcceptEx: `into` becomes the connection (`taken`), whose first
    /// data (`n` bytes at most) go to `buf`, the addresses after them.
    Accept { into: u32, buf: usize, n: usize, local: usize, taken: bool },
    /// ConnectEx: what to send first.
    Connect { bufs: Vec<(usize, usize)>, up: bool },
}

struct Op {
    s: u32,
    what: What,
    ov: usize,
    routine: usize,
    tid: u32,
    done: usize,
}

static OPS: Lock<Vec<Op>> = Lock::new(Vec::new());

/// A Winsock error as an NTSTATUS and as KERNEL32's error.
const CODES: [(i32, u32, u32); 10] = [
    (0, 0, 0),
    (WSA_OPERATION_ABORTED, 0xc000_0120, 995),
    (10040, 0x8000_0005, 234),  // WSAEMSGSIZE
    (10051, 0xc000_023c, 1231), // WSAENETUNREACH
    (10053, 0xc000_0241, 1236), // WSAECONNABORTED
    (10054, 0xc000_020d, 64),   // WSAECONNRESET: ERROR_NETNAME_DELETED
    (10060, 0xc000_00b5, 121),  // WSAETIMEDOUT: ERROR_SEM_TIMEOUT
    (10061, 0xc000_0236, 1225), // WSAECONNREFUSED
    (10065, 0xc000_023d, 1232), // WSAEHOSTUNREACH
    (10050, 0xc000_00c4, 59),   // WSAENETDOWN, and all others
];

fn codes(e: i32) -> (i32, u32, u32) {
    *CODES.iter().find(|c| c.0 == e).unwrap_or(&CODES[CODES.len() - 1])
}

fn wsa(rc: u32) -> i32 {
    if rc == 0 { 0 } else { 10000 + rc as i32 }
}

/// WSABUFs.
pub fn buffers(p: usize, n: u32) -> Vec<(usize, usize)> {
    (0..n as usize).map(|i| (rdw(p, 2 * W * i + W), rd32(p, 2 * W * i) as usize)).collect()
}

/// Several buffers' bytes in one piece: they go out as one segment, or
/// one datagram.
pub fn gather(bufs: &[(usize, usize)]) -> Vec<u8> {
    let mut all = Vec::with_capacity(total(bufs));
    for b in bufs.iter().filter(|b| b.1 != 0) {
        all.extend_from_slice(unsafe { core::slice::from_raw_parts(b.0 as *const u8, b.1) });
    }
    all
}

/// Few enough bytes to be copied for that.
pub fn small(bufs: &[(usize, usize)]) -> bool {
    bufs.len() > 1 && total(bufs) <= 0x1_0000
}

fn total(b: &[(usize, usize)]) -> usize {
    b.iter().map(|b| b.1).sum()
}

/// One receive that does not wait: the error (EWOULDBLOCK) or the bytes.
fn receive(s: u32, bufs: &[(usize, usize)], flags: u32, from: usize, fromlen: usize) -> Result<usize, u32> {
    let want = total(bufs);
    if want == 0 {
        // It ends when there is something to receive, and takes nothing.
        let mut i = [Item::new(s, POLL_IN)];
        crate::afd::poll(&mut i, 0);
        return if i[0].got != 0 { Ok(0) } else { Err(EWOULDBLOCK) };
    }
    let (mut a, mut got) = (SockAddrIn::default(), 0);
    let used: Vec<_> = bufs.iter().filter(|b| b.1 != 0).collect();
    let mut all = Vec::new();
    let p = if used.len() == 1 {
        used[0].0
    } else {
        // (In one piece: a datagram comes whole.)
        all.resize(want.min(0x1_0000), 0u8);
        all.as_mut_ptr() as usize
    };
    let n = if all.is_empty() { want } else { all.len() };
    match unsafe { Rs2SockRecvFrom(s, p as *mut u8, n as u32, flags & 3 | DONTWAIT, &mut a, &mut got) } {
        0 => {}
        e => return Err(e),
    }
    let mut rest = &all[..if all.is_empty() { 0 } else { got as usize }];
    for b in used {
        let k = rest.len().min(b.1);
        unsafe { core::ptr::copy_nonoverlapping(rest.as_ptr(), b.0 as *mut u8, k) };
        rest = &rest[k..];
    }
    if from != 0 {
        unsafe { tcpipcore::sock::put_addr(crate::api::ABI, &a, from as *mut u8, fromlen as *mut i32) };
    }
    Ok(got as usize)
}

/// Send what is left after `done` bytes. All of it, or EWOULDBLOCK.
fn transmit(s: u32, bufs: &[(usize, usize)], flags: u32, to: &Option<[u8; 16]>, done: &mut usize) -> Result<(), u32> {
    if let Some(to) = to {
        let all = gather(bufs);
        let mut n = 0;
        return match unsafe { Rs2SockSendTo(s, all.as_ptr(), all.len() as u32, flags & 1 | DONTWAIT, to.as_ptr() as *const SockAddrIn, &mut n) } {
            0 => {
                *done = n as usize;
                Ok(())
            }
            e => Err(e),
        };
    }
    let all = if small(bufs) { gather(bufs) } else { Vec::new() };
    let one = [(all.as_ptr() as usize, all.len())];
    let bufs = if all.is_empty() { bufs } else { &one };
    let mut before = 0;
    for b in bufs {
        while *done < before + b.1 {
            let (at, mut n) = (*done - before, 0);
            match unsafe { Rs2SockSend(s, (b.0 + at) as *const u8, (b.1 - at) as u32, flags & 1 | DONTWAIT, &mut n) } {
                0 if n != 0 => *done += n as usize,
                0 => return Err(EWOULDBLOCK),
                e => return Err(e),
            }
        }
        before += b.1;
    }
    Ok(())
}

impl Op {
    /// The socket and what it must be ready for.
    fn waits(&self) -> (u32, u8) {
        match &self.what {
            What::Recv { .. } | What::Accept { taken: false, .. } => (self.s, POLL_IN),
            What::Accept { into, .. } => (*into, POLL_IN),
            What::Send { .. } | What::Connect { .. } => (self.s, POLL_OUT),
        }
    }

    /// Try it: its error (0: none) when it has ended.
    fn attempt(&mut self) -> Option<i32> {
        let s = self.s;
        let r = match &mut self.what {
            What::Recv { bufs, flags, from, fromlen } => receive(s, bufs, *flags, *from, *fromlen).map(|n| self.done = n),
            What::Send { bufs, flags, to } => transmit(s, bufs, *flags, to, &mut self.done),
            What::Accept { into, buf, n, local, taken } => {
                if !*taken {
                    let mut peer = SockAddrIn::default();
                    match unsafe { Rs2SockAcceptInto(s, *into, &mut peer) } {
                        0 => *taken = true,
                        e => return if e == EWOULDBLOCK { None } else { Some(wsa(e)) },
                    }
                    let (at, mut len) = (*buf + *n, 16);
                    unsafe {
                        tcpipcore::sock::put_addr(crate::api::ABI, &peer, (at + *local) as *mut u8, &mut len);
                        crate::api::getsockname(*into, at as *mut u8, &mut len);
                    }
                    crate::events::inherit(s, *into);
                }
                if *n == 0 { Ok(()) } else { receive(*into, &[(*buf, *n)], 0, 0, 0).map(|k| self.done = k) }
            }
            What::Connect { bufs, up } => {
                if !*up {
                    match unsafe { Rs2SockConnectEx(s, core::ptr::null(), 0) } {
                        0 => *up = true,
                        e => return if e == EINPROGRESS { None } else { Some(wsa(e)) },
                    }
                }
                transmit(s, bufs, 0, &None, &mut self.done)
            }
        };
        match r {
            Ok(()) => Some(0),
            Err(EWOULDBLOCK) => None,
            Err(e) => Some(wsa(e)),
        }
    }

    /// Tell of its end.
    fn finish(&self, e: i32) {
        let (_, status, error) = codes(e);
        unsafe {
            // (Once the status is there the OVERLAPPED may go.)
            let ev = rd32(self.ov, 2 * W + 8);
            wrw(self.ov, W, self.done);
            core::sync::atomic::fence(core::sync::atomic::Ordering::Release);
            (self.ov as *mut usize).write_volatile(status as usize);
            if ev & !1 != 0 {
                SetEvent(ev & !1);
            }
            // (An event with its low bit set: no packet.)
            if ev & 1 == 0 || self.routine != 0 {
                Rs2W32SocketDone(self.s, self.ov, self.done as u32, error, self.routine, self.tid);
            }
        }
    }
}

/// A new call: 0 and the bytes when it is done at once, else
/// SOCKET_ERROR with WSA_IO_PENDING or its error.
pub fn submit(s: u32, what: What, ov: usize, routine: usize, count: *mut u32) -> i32 {
    let mut op = Op { s, what, ov, routine, tid: unsafe { GetCurrentThreadId() }, done: 0 };
    let ev = rd32(ov, 2 * W + 8) & !1;
    if ev != 0 {
        unsafe { ResetEvent(ev) };
    }
    let mut g = OPS.lock();
    let first = !g.iter().any(|o| o.waits() == op.waits());
    if let Some(e) = if first { op.attempt() } else { None } {
        drop(g);
        if e != 0 {
            // (Only the caller is told.)
            wrw(ov, W, 0);
            wrw(ov, 0, codes(e).1 as usize);
            return fail(e);
        }
        if !count.is_null() {
            unsafe { *count = op.done as u32 };
        }
        op.finish(0);
        return 0;
    }
    wrw(ov, W, 0);
    wrw(ov, 0, STATUS_PENDING as usize);
    if g.capacity() == 0 {
        unsafe { Rs2W32SetSocketCancel(cancel as *const () as usize) };
    }
    g.push(op);
    drop(g);
    crate::afd::changed();
    fail(WSA_IO_PENDING)
}

/// A call that was done at once some other way.
pub fn at_once(s: u32, ov: usize, bytes: u32) {
    if ov != 0 {
        Op { s, what: What::Connect { bufs: Vec::new(), up: true }, ov, routine: 0, tid: 0, done: bytes as usize }.finish(0);
    }
}

/// What afd.rs's thread is to wait for, for the calls whose turn it is.
pub fn waiting() -> Vec<Item> {
    let mut v: Vec<Item> = Vec::new();
    for o in OPS.lock().iter() {
        let (s, want) = o.waits();
        if !v.iter().any(|i| i.h == s && i.want == want) {
            v.push(Item::new(s, want));
        }
    }
    v
}

/// These are ready (or closed).
pub fn ready(items: &[Item]) {
    for i in items.iter().filter(|i| i.got != 0) {
        loop {
            let ended = {
                let mut g = OPS.lock();
                let Some(k) = g.iter().position(|o| o.waits() == (i.h, i.want)) else { break };
                g[k].attempt().map(|e| (g.remove(k), e))
            };
            let Some((op, e)) = ended else { break };
            op.finish(e);
        }
    }
}

fn end(e: i32, f: impl Fn(&Op) -> bool) -> bool {
    let mut any = false;
    loop {
        let op = {
            let mut g = OPS.lock();
            g.iter().position(&f).map(|k| g.remove(k))
        };
        let Some(op) = op else { return any };
        op.finish(e);
        any = true;
    }
}

/// CancelIoEx (`ov` 0: all) and CancelIo (`tid`: that thread's).
extern "stdcall" fn cancel(s: u32, ov: usize, tid: u32) -> i32 {
    end(WSA_OPERATION_ABORTED, |o| o.s == s && (ov == 0 || o.ov == ov) && (tid == 0 || o.tid == tid)) as i32
}

/// The socket is about to be closed.
pub fn closing(s: u32) {
    end(WSA_OPERATION_ABORTED, |o| o.s == s || matches!(o.what, What::Accept { into, .. } if into == s));
    unsafe { Rs2W32SocketClosed(s) };
}

/// WSAGetOverlappedResult(s, overlapped, bytes, wait, flags).
#[unsafe(no_mangle)]
pub extern "stdcall" fn WSAGetOverlappedResult(_s: u32, ov: usize, bytes: *mut u32, wait: i32, flags: *mut u32) -> i32 {
    if ov == 0 {
        set_error(WSAEFAULT);
        return 0;
    }
    let status = || unsafe { (ov as *const u32).read_volatile() };
    if status() == STATUS_PENDING && wait == 0 {
        set_error(WSA_IO_INCOMPLETE);
        return 0;
    }
    let ev = [handle(rd32(ov, 2 * W + 8) & !1)];
    while status() == STATUS_PENDING {
        // (Without an event, or one another thread resets.)
        if ev[0] == 0 || unsafe { WaitForMultipleObjectsEx(1, ev.as_ptr(), 0, 1000, 0) } == 0 && status() == STATUS_PENDING {
            unsafe { Sleep(1) };
        }
    }
    if !bytes.is_null() {
        unsafe { *bytes = rd32(ov, W) };
    }
    if !flags.is_null() {
        unsafe { *flags = 0 };
    }
    let st = status();
    if st == 0 {
        return 1;
    }
    set_error(CODES.iter().find(|c| c.1 == st).map_or(10050, |c| c.0));
    0
}

// ---- MSWSOCK's ----

/// AcceptEx(listener, socket, buffer, data, local, remote, received,
/// overlapped).
#[unsafe(no_mangle)]
pub extern "stdcall" fn AcceptEx(listen: u32, s: u32, buf: usize, n: u32, local: u32, remote: u32, got: *mut u32, ov: usize) -> i32 {
    // The room for each address: 16 bytes more than it has.
    if ov == 0 || buf == 0 || local < 32 || remote < 32 {
        fail(WSAEINVAL);
        return 0;
    }
    (submit(listen, What::Accept { into: s, buf, n: n as usize, local: local as usize, taken: false }, ov, 0, got) == 0) as i32
}

/// GetAcceptExSockaddrs(buffer, data, local, remote, plocal, plocallen,
/// premote, premotelen).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetAcceptExSockaddrs(buf: usize, n: u32, local: u32, _remote: u32, l: *mut usize, ln: *mut i32, r: *mut usize, rn: *mut i32) {
    let at = buf + n as usize;
    unsafe {
        for (p, v) in [(l, at), (r, at + local as usize)] {
            if !p.is_null() {
                *p = v;
            }
        }
        for p in [ln, rn] {
            if !p.is_null() {
                *p = 16;
            }
        }
    }
}

/// ConnectEx(socket, address, its length, data, their length, sent,
/// overlapped).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ConnectEx(s: u32, addr: *const u8, len: i32, buf: usize, n: u32, sent: *mut u32, ov: usize) -> i32 {
    if ov == 0 {
        fail(WSAEINVAL);
        return 0;
    }
    if addr.is_null() || len < 16 {
        fail(WSAEFAULT);
        return 0;
    }
    let mut a = [0u8; 16];
    unsafe { core::ptr::copy_nonoverlapping(addr, a.as_mut_ptr(), 16) };
    let rc = unsafe { Rs2SockConnectEx(s, a.as_ptr() as *const SockAddrIn, 16) };
    if rc != 0 && rc != EINPROGRESS {
        fail(wsa(rc));
        return 0;
    }
    let bufs = if buf != 0 && n != 0 { alloc::vec![(buf, n as usize)] } else { Vec::new() };
    (submit(s, What::Connect { bufs, up: false }, ov, 0, sent) == 0) as i32
}

/// DisconnectEx(socket, overlapped, flags, 0): with TF_REUSE_SOCKET (2)
/// the socket is as new afterwards, for AcceptEx or ConnectEx.
#[unsafe(no_mangle)]
pub extern "stdcall" fn DisconnectEx(s: u32, ov: usize, flags: u32, _reserved: u32) -> i32 {
    if crate::api::shutdown(s, 2) != 0 {
        return 0;
    }
    if flags & 2 != 0 {
        let mut a = SockAddrIn::default();
        let rc = unsafe { Rs2SockAcceptInto(0, s, &mut a) };
        if rc != 0 {
            fail(wsa(rc));
            return 0;
        }
    }
    at_once(s, ov, 0);
    1
}

unsafe extern "C" {
    #[cfg_attr(target_arch = "x86_64", link_name = "AcceptEx")]
    fn __w32t_AcceptEx();
    #[cfg_attr(target_arch = "x86_64", link_name = "GetAcceptExSockaddrs")]
    fn __w32t_GetAcceptExSockaddrs();
    #[cfg_attr(target_arch = "x86_64", link_name = "ConnectEx")]
    fn __w32t_ConnectEx();
    #[cfg_attr(target_arch = "x86_64", link_name = "DisconnectEx")]
    fn __w32t_DisconnectEx();
    #[cfg_attr(target_arch = "x86_64", link_name = "TransmitFile")]
    fn __w32t_TransmitFile();
}

/// SIO_GET_EXTENSION_FUNCTION_POINTER: the function of a GUID.
pub fn extension(guid: usize) -> Option<usize> {
    let g: [u32; 4] = core::array::from_fn(|i| rd32(guid, i * 4));
    let f = match g {
        [0xb536_7df1, 0x11cf_cbac, 0x8000_ca95, 0x92a1_485f] => __w32t_AcceptEx as unsafe extern "C" fn(),
        [0xb536_7df2, 0x11cf_cbac, 0x8000_ca95, 0x92a1_485f] => __w32t_GetAcceptExSockaddrs,
        [0xb536_7df0, 0x11cf_cbac, 0x8000_ca95, 0x92a1_485f] => __w32t_TransmitFile,
        [0x25a2_07b9, 0x4660_ddf3, 0xe576_e98e, 0x3e06_748c] => __w32t_ConnectEx,
        [0x7fda_2e11, 0x436f_8630, 0x36f5_31a0, 0x57c1_eea6] => __w32t_DisconnectEx,
        _ => return None,
    };
    Some(f as usize)
}
