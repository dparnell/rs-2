//! Sockets for processes: the kernel-internal socket API that the gate
//! (`api::sockets`, RS2API ordinals 200+) and later OS/2's socket DLLs
//! sit on.
//!
//! Every process has its own table of socket handles (small numbers from
//! [`FIRST_HANDLE`]), each naming a socket of the stack plus per-handle
//! options (non-blocking mode, timeouts). As on OS/2, socket numbers are
//! unique in the system and any process may use any socket: a call looks
//! in the caller's table first, then in the others. The tables say which
//! process a socket belongs to (it is closed when that process ends);
//! [`take`] moves a socket to the caller (addsockettolist), [`release`]
//! detaches it from the caller so it outlives it (removesocketfromlist:
//! INETD hands accepted connections to the servers it starts this way).
//! Calls return BSD error numbers
//! (`tcpip::Error::errno`; OS/2's SOCBASEERR offset is the DLL's
//! business). Blocking calls retry the stack operation whenever one of
//! the sockets they wait for changes (a [`super::Waiter`] subscribed to
//! them); they end early with EINTR when the thread is killed or
//! signalled, and with EWOULDBLOCK when a SO_RCVTIMEO/SO_SNDTIMEO timeout
//! expires. A process's sockets are closed when it ends.

use alloc::collections::BTreeMap;
use alloc::vec::Vec;

use tcpip::stack::{Error, Kind, Ready, TcpFlag};
use tcpip::{Endpoint, Ipv4, Stack};

use crate::sync::SpinLock;

pub const FIRST_HANDLE: u32 = 3;

// Address family, socket types, protocols.
pub const AF_INET: u32 = 2;
pub const SOCK_STREAM: u32 = 1;
pub const SOCK_DGRAM: u32 = 2;
pub const SOCK_RAW: u32 = 3;
pub const IPPROTO_IP: u32 = 0;
pub const IPPROTO_ICMP: u32 = 1;
pub const IPPROTO_TCP: u32 = 6;
pub const IPPROTO_UDP: u32 = 17;

// Message flags.
pub const MSG_OOB: u32 = 1;
pub const MSG_PEEK: u32 = 2;
pub const MSG_DONTWAIT: u32 = 0x80;

// errno values the socket layer itself produces.
pub const EBADF: u32 = 9;
pub const EINTR: u32 = 4;
pub const EINVAL: u32 = 22;
pub const EWOULDBLOCK: u32 = 35;
pub const EINPROGRESS: u32 = 36;
pub const ENOTSOCK: u32 = 38;
pub const ENOPROTOOPT: u32 = 42;
pub const EPROTONOSUPPORT: u32 = 43;
pub const ESOCKTNOSUPPORT: u32 = 44;
pub const EOPNOTSUPP: u32 = 45;
pub const EAFNOSUPPORT: u32 = 47;
pub const ENETDOWN: u32 = 50;
pub const EMFILE: u32 = 24;

/// Sockets per process.
const MAX_SOCKETS: usize = 2048;
/// Time a name lookup may take.
const RESOLVE_TIMEOUT_MS: u64 = 12_000;
/// How long resolve() waits for a DHCP lease, and until when it does.
const LEASE_TIMEOUT_MS: u64 = 10_000;
const LEASE_UPTIME_MS: u64 = 60_000;

#[derive(Clone, Copy)]
struct Handle {
    id: usize,
    kind: Kind,
    nonblock: bool,
    rcv_timeout: Option<u64>,
    snd_timeout: Option<u64>,
    linger: Option<u32>,
    /// Bumped by so_cancel(): blocked calls on the handle end with EINTR.
    cancel: u32,
    /// Unique to this socket (the stack reuses ids at once): a call
    /// resolved its handle before a soclose on another CPU must not reach
    /// the socket that got the id next (see `stack_h`).
    serial: u64,
}

static SERIAL: core::sync::atomic::AtomicU64 = core::sync::atomic::AtomicU64::new(1);

#[derive(Default)]
struct Table {
    map: BTreeMap<u32, Handle>,
}

static TABLES: SpinLock<BTreeMap<u32, Table>> = SpinLock::new(BTreeMap::new());

pub type Result<T> = core::result::Result<T, u32>;

/// Pseudo-process owning released sockets (removesocketfromlist).
const UNOWNED: u32 = 0;

/// The process whose table holds socket `s`: the caller's, else any.
fn owner(g: &BTreeMap<u32, Table>, pid: u32, s: u32) -> Option<u32> {
    if g.get(&pid).is_some_and(|t| t.map.contains_key(&s)) {
        return Some(pid);
    }
    g.iter().find(|(_, t)| t.map.contains_key(&s)).map(|(&p, _)| p)
}

fn get(pid: u32, s: u32) -> Result<Handle> {
    let g = TABLES.lock();
    let o = owner(&g, pid, s).ok_or(ENOTSOCK)?;
    g.get(&o).and_then(|t| t.map.get(&s).copied()).ok_or(ENOTSOCK)
}

fn update(pid: u32, s: u32, f: impl FnOnce(&mut Handle)) -> Result<()> {
    let mut g = TABLES.lock();
    let o = owner(&g, pid, s).ok_or(ENOTSOCK)?;
    let h = g.get_mut(&o).and_then(|t| t.map.get_mut(&s)).ok_or(ENOTSOCK)?;
    f(h);
    // The socket's settings are the socket's: the same in every process
    // that has it in its list.
    let h = *h;
    for t in g.values_mut() {
        if let Some(x) = t.map.get_mut(&s) {
            *x = h;
        }
    }
    Ok(())
}

fn insert(pid: u32, id: usize, kind: Kind) -> Result<u32> {
    let mut g = TABLES.lock();
    if g.get(&pid).is_some_and(|t| t.map.len() >= MAX_SOCKETS) {
        return Err(EMFILE);
    }
    // The lowest number no process uses; for a Windows program not one its
    // KERNEL32 handles have (multiples of 4), as a SOCKET is a handle
    // there and goes to the same calls.
    let win = crate::task::sched::current().process().is_some_and(|p| crate::api::win32::is_windows(&p));
    let mut n = FIRST_HANDLE;
    while win && n % 4 == 0 || g.values().any(|t| t.map.contains_key(&n)) {
        n += 1;
    }
    let t = g.entry(pid).or_default();
    t.map.insert(
        n,
        Handle {
            id,
            kind,
            nonblock: false,
            rcv_timeout: None,
            snd_timeout: None,
            linger: None,
            cancel: 0,
            serial: SERIAL.fetch_add(1, core::sync::atomic::Ordering::Relaxed),
        },
    );
    Ok(n)
}

fn stack<R>(f: impl FnOnce(&mut Stack, u64) -> R) -> Result<R> {
    super::with_stack(f).ok_or(ENETDOWN)
}

/// Whether the socket of `serial` is still open in some process.
fn live(serial: u64) -> bool {
    TABLES.lock().values().any(|t| t.map.values().any(|x| x.serial == serial))
}

/// Whether the sockets of all of `serials` are still open.
fn all_live(serials: &[u64]) -> bool {
    let g = TABLES.lock();
    serials.iter().all(|&n| g.values().any(|t| t.map.values().any(|x| x.serial == n)))
}

/// `f` on the stack for socket handle `h`, if it is still open: checked
/// with the stack locked, under which soclose takes it out of the tables
/// and closes its stack socket (ENOTSOCK otherwise).
fn stack_h<R>(h: &Handle, f: impl FnOnce(&mut Stack, u64) -> R) -> Result<R> {
    let serial = h.serial;
    stack(|st, now| live(serial).then(|| f(st, now)))?.ok_or(ENOTSOCK)
}

/// Longest sleep between two looks at a blocked call's condition (a
/// safety net: events wake it long before).
const RECHECK_MS: u64 = 1000;

/// Run `op` until it does not say WouldBlock (or at once when
/// `nonblock`), waiting for changes of the stack sockets `ids` in
/// between. `on` names the handle (process, socket, its cancel count at
/// the start): so_cancel() or soclose() of it from another thread ends
/// the wait with EINTR.
fn blocking<T>(
    nonblock: bool,
    timeout_ms: Option<u64>,
    on: Option<(u32, u32, u32, u64)>,
    ids: &[usize],
    mut op: impl FnMut(&mut Stack, u64) -> core::result::Result<T, Error>,
) -> Result<T> {
    let deadline = timeout_ms.filter(|&t| t > 0).map(|t| crate::irq::ticks() + t * crate::irq::HZ / 1000);
    let w = super::Waiter::new();
    if !nonblock {
        super::subscribe(ids, &w);
    }
    let r = loop {
        w.arm();
        if let Some((pid, s, at_start, serial)) = on {
            if get(pid, s).map_or(true, |h| h.cancel != at_start || h.serial != serial) {
                break Err(EINTR);
            }
        }
        let serial = on.map(|o| o.3);
        match stack(|st, now| if serial.is_none_or(live) { op(st, now) } else { Err(Error::BadSocket) }) {
            Err(e) => break Err(e),
            Ok(Ok(v)) => break Ok(v),
            Ok(Err(Error::WouldBlock)) if !nonblock => {
                let recheck = crate::irq::ticks() + RECHECK_MS * crate::irq::HZ / 1000;
                let until = deadline.map_or(recheck, |d| d.min(recheck));
                if !w.wait(Some(until)) {
                    if deadline.is_some_and(|d| crate::irq::ticks() >= d) {
                        break Err(EWOULDBLOCK);
                    }
                    let t = crate::task::sched::current();
                    if t.exit_requested() || t.interrupted() {
                        break Err(EINTR);
                    }
                }
            }
            Ok(Err(e)) => break Err(e.errno()),
        }
    };
    if !nonblock {
        super::unsubscribe(ids, &w);
    }
    r
}

/// so_cancel(): calls blocked on the socket (in any thread of the
/// process) end with EINTR.
pub fn cancel(pid: u32, s: u32) -> Result<()> {
    let h = get(pid, s)?;
    update(pid, s, |h| h.cancel = h.cancel.wrapping_add(1))?;
    super::wake_socket(h.id);
    Ok(())
}

/// socket(): a new socket for process `pid`.
pub fn create(pid: u32, domain: u32, typ: u32, proto: u32) -> Result<u32> {
    if domain != AF_INET {
        return Err(EAFNOSUPPORT);
    }
    let kind = match (typ, proto) {
        (SOCK_STREAM, IPPROTO_IP | IPPROTO_TCP) => Kind::Tcp,
        (SOCK_DGRAM, IPPROTO_IP | IPPROTO_UDP) => Kind::Udp,
        (SOCK_STREAM | SOCK_DGRAM, _) => return Err(EPROTONOSUPPORT),
        (SOCK_RAW, IPPROTO_ICMP) => Kind::Raw(IPPROTO_ICMP as u8),
        (SOCK_RAW, p) if p != 0 && p < 256 && p != IPPROTO_TCP && p != IPPROTO_UDP => Kind::Raw(p as u8),
        (SOCK_RAW, _) => return Err(EPROTONOSUPPORT),
        _ => return Err(ESOCKTNOSUPPORT),
    };
    let id = stack(|st, _| st.socket(kind))?.map_err(Error::errno)?;
    match insert(pid, id, kind) {
        Ok(h) => Ok(h),
        Err(e) => {
            let _ = stack(|st, now| st.close(id, now));
            Err(e)
        }
    }
}

pub fn bind(pid: u32, s: u32, ep: Endpoint) -> Result<()> {
    let h = get(pid, s)?;
    stack_h(&h, |st, _| st.bind(h.id, ep))?.map_err(Error::errno)
}

pub fn listen(pid: u32, s: u32, backlog: u32) -> Result<()> {
    let h = get(pid, s)?;
    stack_h(&h, |st, _| st.listen(h.id, backlog as usize))?.map_err(Error::errno)
}

/// accept(): the new socket and the peer's address.
pub fn accept(pid: u32, s: u32) -> Result<(u32, Endpoint)> {
    let h = get(pid, s)?;
    if h.kind != Kind::Tcp {
        return Err(EOPNOTSUPP);
    }
    let (id, peer) = blocking(h.nonblock, h.rcv_timeout, Some((pid, s, h.cancel, h.serial)), &[h.id], |st, _| st.accept(h.id))?;
    match insert(pid, id, Kind::Tcp) {
        Ok(n) => Ok((n, peer)),
        Err(e) => {
            let _ = stack(|st, now| st.close(id, now));
            Err(e)
        }
    }
}

/// Without waiting (EWOULDBLOCK): the next connection of the listening
/// socket `s` becomes what the socket `into` is, whose own end is closed
/// (Winsock's AcceptEx). `s` 0: a new socket does.
pub fn accept_into(pid: u32, s: u32, into: u32) -> Result<Endpoint> {
    let old = get(pid, into)?;
    if old.kind != Kind::Tcp {
        return Err(EINVAL);
    }
    let (id, peer) = if s == 0 {
        (stack(|st, _| st.socket(Kind::Tcp))?.map_err(Error::errno)?, Endpoint::default())
    } else {
        let h = get(pid, s)?;
        if h.kind != Kind::Tcp {
            return Err(EOPNOTSUPP);
        }
        stack_h(&h, |st, _| st.accept(h.id))?.map_err(Error::errno)?
    };
    let serial = SERIAL.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    let mut was = None;
    let r = update(pid, into, |h| {
        was = Some(h.id);
        h.id = id;
        h.serial = serial;
    });
    // (Closed meanwhile: the connection goes.)
    let _ = stack(|st, now| st.close(was.unwrap_or(id), now));
    r.map(|()| peer)
}

/// connect() without waiting, whatever the socket's mode: `ep` starts it
/// (EINPROGRESS), None asks how it went.
pub fn connect_ex(pid: u32, s: u32, ep: Option<Endpoint>) -> Result<()> {
    let h = get(pid, s)?;
    if h.kind != Kind::Tcp {
        return Err(EOPNOTSUPP);
    }
    if let Some(ep) = ep {
        stack_h(&h, |st, now| st.connect(h.id, ep, now))?.map_err(Error::errno)?;
    }
    match stack_h(&h, |st, _| st.connect_status(h.id))? {
        Ok(true) => Ok(()),
        Ok(false) => Err(EINPROGRESS),
        Err(e) => Err(e.errno()),
    }
}

/// connect(): blocking sockets wait for the connection (or its failure);
/// non-blocking ones get EINPROGRESS and select() for writing.
pub fn connect(pid: u32, s: u32, ep: Endpoint) -> Result<()> {
    let h = get(pid, s)?;
    stack_h(&h, |st, now| st.connect(h.id, ep, now))?.map_err(Error::errno)?;
    if h.kind != Kind::Tcp {
        return Ok(());
    }
    if h.nonblock {
        return match stack_h(&h, |st, _| st.connect_status(h.id))? {
            Ok(true) => Ok(()),
            Ok(false) => Err(EINPROGRESS),
            Err(e) => Err(e.errno()),
        };
    }
    blocking(false, None, Some((pid, s, h.cancel, h.serial)), &[h.id], |st, _| match st.connect_status(h.id) {
        Ok(true) => Ok(()),
        Ok(false) => Err(Error::WouldBlock),
        Err(e) => Err(e),
    })
}

fn nonblock(h: &Handle, flags: u32) -> bool {
    h.nonblock || flags & MSG_DONTWAIT != 0
}

/// send()/sendto(): a blocking stream send returns once everything is
/// queued; a datagram goes out whole or not at all.
pub fn send(pid: u32, s: u32, data: &[u8], flags: u32, to: Option<Endpoint>) -> Result<usize> {
    let h = get(pid, s)?;
    if flags & MSG_OOB != 0 && h.kind != Kind::Tcp {
        return Err(EOPNOTSUPP);
    }
    let nb = nonblock(&h, flags);
    let ids = [h.id];
    if h.kind != Kind::Tcp {
        return blocking(nb, h.snd_timeout, Some((pid, s, h.cancel, h.serial)), &ids, |st, now| match to {
            Some(ep) => st.send_to(h.id, data, ep, now),
            None => st.send(h.id, data, now),
        });
    }
    if flags & MSG_OOB != 0 {
        // Urgent data goes in one piece.
        return blocking(nb, h.snd_timeout, Some((pid, s, h.cancel, h.serial)), &ids, |st, now| st.send_urgent(h.id, data, now));
    }
    let mut done = 0;
    loop {
        let r = blocking(nb || done > 0, h.snd_timeout, Some((pid, s, h.cancel, h.serial)), &ids, |st, now| st.send(h.id, &data[done..], now));
        match r {
            Ok(n) => done += n,
            Err(EWOULDBLOCK) if done > 0 && !nb => {
                // Partly queued: wait for room for the rest.
                let r = blocking(false, h.snd_timeout, Some((pid, s, h.cancel, h.serial)), &ids, |st, _| match st.ready(h.id) {
                    Ok(Ready { write: true, .. }) => Ok(()),
                    Ok(_) => Err(Error::WouldBlock),
                    Err(e) => Err(e),
                });
                if r.is_err() {
                    return Ok(done);
                }
            }
            Err(e) if done == 0 => return Err(e),
            Err(_) => return Ok(done),
        }
        if done >= data.len() || nb {
            return Ok(done);
        }
    }
}

/// recv()/recvfrom(): up to `len` bytes and the sender.
pub fn recv(pid: u32, s: u32, len: usize, flags: u32) -> Result<(Vec<u8>, Endpoint)> {
    let h = get(pid, s)?;
    let peek = flags & MSG_PEEK != 0;
    if flags & MSG_OOB != 0 {
        if h.kind != Kind::Tcp {
            return Err(EOPNOTSUPP);
        }
        // The urgent byte: never waits for it (BSD).
        let b = stack_h(&h, |st, _| st.recv_urgent(h.id, peek))?.map_err(Error::errno)?;
        let peer = stack_h(&h, |st, _| st.peer_endpoint(h.id))?.unwrap_or_default();
        return Ok((if len == 0 { alloc::vec![] } else { alloc::vec![b] }, peer));
    }
    // (A program may ask for megabytes and get what there is: not a buffer
    // of that size, which could fail.)
    let len = len.min(256 << 10);
    let mut buf = Vec::with_capacity(len);
    // (Written before it is read: the stack says how much there is.)
    unsafe { buf.set_len(len) };
    let (n, from) =
        blocking(nonblock(&h, flags), h.rcv_timeout, Some((pid, s, h.cancel, h.serial)), &[h.id], |st, now| st.recv_from(h.id, &mut buf, peek, now))?;
    buf.truncate(n);
    Ok((buf, from))
}

/// [`recv`] of a TCP connection's data into `buf`.
pub fn recv_into(pid: u32, s: u32, buf: &mut [u8]) -> Result<usize> {
    let h = get(pid, s)?;
    blocking(nonblock(&h, 0), h.rcv_timeout, Some((pid, s, h.cancel, h.serial)), &[h.id], |st, now| st.recv_from(h.id, buf, false, now)).map(|(n, _)| n)
}

pub fn shutdown(pid: u32, s: u32, how: u32) -> Result<()> {
    let h = get(pid, s)?;
    stack_h(&h, |st, now| st.shutdown(h.id, how, now))?.map_err(Error::errno)
}

/// soclose(): the handle goes at once; a TCP connection finishes in the
/// background (or is reset with SO_LINGER and a zero timeout).
pub fn close(pid: u32, s: u32) -> Result<()> {
    // Out of the tables and closed in one stack critical section (see
    // stack_h).
    stack(|st, now| {
        let h = {
            let mut g = TABLES.lock();
            let o = owner(&g, pid, s).ok_or(ENOTSOCK)?;
            let h = g.get_mut(&o).and_then(|t| t.map.remove(&s)).ok_or(ENOTSOCK)?;
            // Closed for every process that had it in its list.
            for t in g.values_mut() {
                t.map.remove(&s);
            }
            h
        };
        if h.linger == Some(0) { st.abort(h.id, now) } else { st.close(h.id, now) }.map_err(Error::errno)
    })?
}

/// select() in OS/2's form: `socks` holds the read, then write, then
/// exception sockets; entries that are not ready become `u32::MAX`.
/// `timeout_ms` < 0 waits forever. Returns the number ready.
pub fn select(pid: u32, socks: &mut [u32], nread: usize, nwrite: usize, timeout_ms: i32) -> Result<u32> {
    let mut ids = Vec::with_capacity(socks.len());
    let mut serials = Vec::with_capacity(socks.len());
    for &s in socks.iter() {
        let h = get(pid, s)?;
        ids.push(h.id);
        serials.push(h.serial);
    }
    // Each look at the sockets is made with the stack locked, and only
    // while every one of them is still open (as `stack_h`): a soclose on
    // another CPU takes a socket out under the same lock, and the stack
    // gives its id to the next socket at once, which select must not
    // poll in its place.
    let closed = core::cell::Cell::new(false);
    let check = |st: &mut Stack| -> core::result::Result<Vec<bool>, Error> {
        if !all_live(&serials) {
            closed.set(true);
            return Err(Error::BadSocket);
        }
        let mut v = Vec::with_capacity(ids.len());
        for (i, &id) in ids.iter().enumerate() {
            let r = st.ready(id)?;
            v.push(if i < nread {
                r.read
            } else if i < nread + nwrite {
                r.write
            } else {
                r.except
            });
        }
        Ok(v)
    };
    let timeout = if timeout_ms < 0 { None } else { Some(timeout_ms as u64) };
    let mut uniq = ids.clone();
    uniq.sort_unstable();
    uniq.dedup();
    let res = blocking(timeout == Some(0), timeout, None, &uniq, |st, _| {
        let v = check(st)?;
        if v.iter().any(|&b| b) || ids.is_empty() && timeout.is_none() {
            Ok(v)
        } else {
            Err(Error::WouldBlock)
        }
    });
    let ready = match res {
        Ok(v) => v,
        // Timed out (or a zero timeout): nothing is ready.
        Err(EWOULDBLOCK) => alloc::vec![false; ids.len()],
        // One was closed meanwhile: as for any call on a closed socket.
        Err(_) if closed.get() => return Err(ENOTSOCK),
        Err(e) => return Err(e),
    };
    let mut n = 0;
    for (s, r) in socks.iter_mut().zip(ready) {
        if r {
            n += 1;
        } else {
            *s = u32::MAX;
        }
    }
    Ok(n)
}

/// What Rs2Poll waits for.
pub enum PollItem {
    /// A socket of the process.
    Socket(u32),
    Pipe(alloc::sync::Arc<crate::pipe::PipeEnd>),
    /// A named pipe: looked at every few milliseconds.
    NPipe(alloc::sync::Arc<crate::npipe::End>),
    /// Files and devices: always ready.
    Always,
    /// Not an open handle.
    Bad,
}

pub const POLL_READ: u8 = 1;
pub const POLL_WRITE: u8 = 2;
/// The other end of a pipe is closed (reported unasked).
pub const POLL_CLOSED: u8 = 4;
/// Not an open handle (reported unasked).
pub const POLL_INVALID: u8 = 8;

/// poll() on sockets and pipes together: the events of each item (asked
/// for in `want`) that hold, once there are any or `timeout_ms` (< 0:
/// forever) have passed.
pub fn poll(pid: u32, items: &[(PollItem, u8)], timeout_ms: i32) -> Result<Vec<u8>> {
    let mut socks = Vec::new(); // (item, stack id, serial)
    for (i, (it, _)) in items.iter().enumerate() {
        if let PollItem::Socket(s) = it {
            if let Ok(h) = get(pid, *s) {
                socks.push((i, h.id, h.serial));
            }
        }
    }
    let mut ids: Vec<usize> = socks.iter().map(|s| s.1).collect();
    ids.sort_unstable();
    ids.dedup();
    let look = || -> Result<Vec<u8>> {
        let mut out = alloc::vec![0u8; items.len()];
        for (o, (it, want)) in out.iter_mut().zip(items) {
            *o = match it {
                PollItem::Socket(_) => POLL_INVALID, // unless found below
                PollItem::Bad => POLL_INVALID,
                PollItem::Always => want & (POLL_READ | POLL_WRITE),
                PollItem::Pipe(p) => {
                    let (ready, closed) = p.ready();
                    let it = if p.is_write() { POLL_WRITE } else { POLL_READ };
                    (if ready { want & it } else { 0 }) | if closed { POLL_CLOSED } else { 0 }
                }
                PollItem::NPipe(e) => {
                    let (_, n, _, state) = e.peek(0);
                    // NP_STATE_CONNECTED is 3.
                    let closed = state != 3;
                    (if n != 0 || closed { want & POLL_READ } else { 0 }) | want & POLL_WRITE | if closed { POLL_CLOSED } else { 0 }
                }
            };
        }
        if !socks.is_empty() {
            // As select: looked at with the stack locked, while open.
            stack(|st, _| {
                for &(i, id, serial) in &socks {
                    if !live(serial) {
                        continue;
                    }
                    if let Ok(r) = st.ready(id) {
                        let ok = if r.read { POLL_READ } else { 0 } | if r.write { POLL_WRITE } else { 0 };
                        out[i] = ok & items[i].1;
                    }
                }
            })?;
        }
        Ok(out)
    };
    let step = if items.iter().any(|i| matches!(i.0, PollItem::NPipe(_))) { 5 } else { RECHECK_MS };
    let ticks = |ms: u64| crate::irq::ticks() + ms * crate::irq::HZ / 1000;
    let deadline = (timeout_ms >= 0).then(|| ticks(timeout_ms as u64));
    let w = super::Waiter::new();
    super::subscribe(&ids, &w);
    let pipes = || items.iter().filter_map(|i| if let PollItem::Pipe(p) = &i.0 { Some(p) } else { None });
    pipes().for_each(|p| p.watch(&w));
    let r = loop {
        w.arm();
        let v = match look() {
            Ok(v) => v,
            Err(e) => break Err(e),
        };
        if v.iter().any(|&e| e != 0) || deadline.is_some_and(|d| crate::irq::ticks() >= d) {
            break Ok(v);
        }
        let again = ticks(step);
        if !w.wait(Some(deadline.map_or(again, |d| d.min(again)))) {
            let t = crate::task::sched::current();
            if t.exit_requested() || t.interrupted() {
                break Err(EINTR);
            }
        }
    };
    pipes().for_each(|p| p.unwatch(&w));
    super::unsubscribe(&ids, &w);
    r
}

// ioctl commands.
pub const FIONBIO: u32 = 0x8004_667e;
/// FIONBIO's reading form, rs2's own: 1 for a non-blocking socket.
pub const FIOGNBIO: u32 = 0x4004_667e;
pub const FIONREAD: u32 = 0x4004_667f;
pub const SIOCATMARK: u32 = 0x4004_7307;

/// ioctl(): FIONBIO (`arg` 0 or 1), FIONREAD (returns the count),
/// SIOCATMARK (1 at the urgent mark).
pub fn ioctl(pid: u32, s: u32, cmd: u32, arg: u32) -> Result<u32> {
    let h = get(pid, s)?;
    match cmd {
        FIONBIO => update(pid, s, |x| x.nonblock = arg != 0).map(|_| 0),
        FIOGNBIO => Ok(h.nonblock as u32),
        FIONREAD => Ok(stack_h(&h, |st, _| st.available(h.id))?.map_err(Error::errno)? as u32),
        SIOCATMARK => Ok(stack_h(&h, |st, _| st.at_mark(h.id))?.map_err(Error::errno)? as u32),
        _ => Err(EINVAL),
    }
}

// Socket options (level SOL_SOCKET).
pub const SOL_SOCKET: u32 = 0xffff;
pub const SO_ACCEPTCONN: u32 = 0x0002;
pub const SO_REUSEADDR: u32 = 0x0004;
pub const SO_KEEPALIVE: u32 = 0x0008;
pub const SO_DONTROUTE: u32 = 0x0010;
pub const SO_BROADCAST: u32 = 0x0020;
pub const SO_LINGER: u32 = 0x0080;
pub const SO_OOBINLINE: u32 = 0x0100;
pub const SO_SNDBUF: u32 = 0x1001;
pub const SO_RCVBUF: u32 = 0x1002;
pub const SO_SNDLOWAT: u32 = 0x1003;
pub const SO_RCVLOWAT: u32 = 0x1004;
pub const SO_SNDTIMEO: u32 = 0x1005;
pub const SO_RCVTIMEO: u32 = 0x1006;
pub const SO_ERROR: u32 = 0x1007;
pub const SO_TYPE: u32 = 0x1008;
// Level IPPROTO_IP (the toolkit's netinet/in.h).
pub const IP_MULTICAST_IF: u32 = 2;
pub const IP_MULTICAST_TTL: u32 = 3;
pub const IP_MULTICAST_LOOP: u32 = 4;
pub const IP_ADD_MEMBERSHIP: u32 = 5;
pub const IP_DROP_MEMBERSHIP: u32 = 6;
pub const TCP_NODELAY: u32 = 1;
pub const TCP_MAXSEG: u32 = 2;

/// setsockopt(): `val` is the option's bytes (int, struct linger, or
/// struct timeval).
pub fn set_option(pid: u32, s: u32, level: u32, opt: u32, val: &[u8]) -> Result<()> {
    let h = get(pid, s)?;
    let int = |o: usize| val.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).ok_or(EINVAL);
    match (level, opt) {
        (SOL_SOCKET, SO_REUSEADDR) => {
            let on = int(0)? != 0;
            stack_h(&h, |st, _| st.set_reuse_addr(h.id, on))?.map_err(Error::errno)
        }
        (SOL_SOCKET, SO_BROADCAST) => {
            let on = int(0)? != 0;
            stack_h(&h, |st, _| st.set_broadcast(h.id, on))?.map_err(Error::errno)
        }
        (SOL_SOCKET, SO_SNDBUF) | (SOL_SOCKET, SO_RCVBUF) => {
            let n = int(0)? as usize;
            let (snd, rcv) = if opt == SO_SNDBUF { (Some(n), None) } else { (None, Some(n)) };
            stack_h(&h, |st, _| st.set_buffers(h.id, snd, rcv))?.map_err(Error::errno)
        }
        (SOL_SOCKET, SO_KEEPALIVE) | (SOL_SOCKET, SO_OOBINLINE) | (IPPROTO_TCP, TCP_NODELAY) => {
            let on = int(0)? != 0;
            if h.kind != Kind::Tcp {
                // Meaningless for datagrams; accepted as BSD does.
                return if level == IPPROTO_TCP { Err(ENOPROTOOPT) } else { Ok(()) };
            }
            let f = match opt {
                SO_KEEPALIVE => TcpFlag::KeepAlive,
                SO_OOBINLINE => TcpFlag::OobInline,
                _ => TcpFlag::NoDelay,
            };
            stack_h(&h, |st, _| st.set_tcp_flag(h.id, f, on))?.map_err(Error::errno)
        }
        (SOL_SOCKET, SO_LINGER) => {
            let (on, secs) = (int(0)?, int(4)?);
            update(pid, s, |x| x.linger = (on != 0).then_some(secs))
        }
        (SOL_SOCKET, SO_SNDTIMEO) | (SOL_SOCKET, SO_RCVTIMEO) => {
            let ms = int(0)? as u64 * 1000 + int(4)? as u64 / 1000;
            let t = (ms > 0).then_some(ms);
            update(pid, s, |x| if opt == SO_SNDTIMEO { x.snd_timeout = t } else { x.rcv_timeout = t })
        }
        (SOL_SOCKET, SO_DONTROUTE | SO_SNDLOWAT | SO_RCVLOWAT) => Ok(()),
        (IPPROTO_TCP, TCP_MAXSEG) if h.kind == Kind::Tcp => Ok(()),
        (IPPROTO_IP, IP_ADD_MEMBERSHIP | IP_DROP_MEMBERSHIP) if h.kind != Kind::Tcp => {
            // struct ip_mreq: the group, the interface's address.
            let a = |o: usize| val.get(o..o + 4).map(|b| Ipv4([b[0], b[1], b[2], b[3]])).ok_or(EINVAL);
            let (group, on) = (a(0)?, a(4)?);
            stack_h(&h, |st, now| st.set_group(h.id, group, on, opt == IP_ADD_MEMBERSHIP, now))?.map_err(Error::errno)
        }
        (IPPROTO_IP, IP_MULTICAST_LOOP) if h.kind != Kind::Tcp => {
            let on = *val.first().ok_or(EINVAL)? != 0;
            stack_h(&h, |st, _| st.set_multicast_loop(h.id, on))?.map_err(Error::errno)
        }
        (IPPROTO_IP, IP_MULTICAST_IF | IP_MULTICAST_TTL) if h.kind != Kind::Tcp => Ok(()),
        _ => Err(ENOPROTOOPT),
    }
}

/// getsockopt(): the option's bytes.
pub fn get_option(pid: u32, s: u32, level: u32, opt: u32) -> Result<Vec<u8>> {
    let h = get(pid, s)?;
    let int = |v: u32| v.to_le_bytes().to_vec();
    let tv = |t: Option<u64>| {
        let ms = t.unwrap_or(0);
        let mut v = ((ms / 1000) as u32).to_le_bytes().to_vec();
        v.extend_from_slice(&(((ms % 1000) * 1000) as u32).to_le_bytes());
        v
    };
    Ok(match (level, opt) {
        (SOL_SOCKET, SO_TYPE) => int(match h.kind {
            Kind::Tcp => SOCK_STREAM,
            Kind::Udp => SOCK_DGRAM,
            Kind::Raw(_) => SOCK_RAW,
        }),
        (SOL_SOCKET, SO_ERROR) => int(stack_h(&h, |st, _| st.take_error(h.id))?.map_err(Error::errno)?.map_or(0, Error::errno)),
        (SOL_SOCKET, SO_ACCEPTCONN) => int(stack_h(&h, |st, _| st.is_listening(h.id))?.map_err(Error::errno)? as u32),
        (SOL_SOCKET, SO_REUSEADDR) | (SOL_SOCKET, SO_BROADCAST) => {
            let (r, b) = stack_h(&h, |st, _| st.options(h.id))?.map_err(Error::errno)?;
            int(if opt == SO_REUSEADDR { r } else { b } as u32)
        }
        (SOL_SOCKET, SO_SNDBUF) | (SOL_SOCKET, SO_RCVBUF) => {
            let (snd, rcv) = stack_h(&h, |st, _| st.buffers(h.id))?.map_err(Error::errno)?;
            int(if opt == SO_SNDBUF { snd } else { rcv } as u32)
        }
        (SOL_SOCKET, SO_KEEPALIVE) | (SOL_SOCKET, SO_OOBINLINE) | (IPPROTO_TCP, TCP_NODELAY) => {
            if h.kind != Kind::Tcp {
                if level == IPPROTO_TCP {
                    return Err(ENOPROTOOPT);
                }
                int(0)
            } else {
                let f = match opt {
                    SO_KEEPALIVE => TcpFlag::KeepAlive,
                    SO_OOBINLINE => TcpFlag::OobInline,
                    _ => TcpFlag::NoDelay,
                };
                int(stack_h(&h, |st, _| st.tcp_flag(h.id, f))?.map_err(Error::errno)? as u32)
            }
        }
        (IPPROTO_TCP, TCP_MAXSEG) if h.kind == Kind::Tcp => int(1460),
        (SOL_SOCKET, SO_LINGER) => {
            let mut v = int(h.linger.is_some() as u32);
            v.extend_from_slice(&h.linger.unwrap_or(0).to_le_bytes());
            v
        }
        (SOL_SOCKET, SO_SNDTIMEO) => tv(h.snd_timeout),
        (SOL_SOCKET, SO_RCVTIMEO) => tv(h.rcv_timeout),
        (SOL_SOCKET, SO_SNDLOWAT) | (SOL_SOCKET, SO_RCVLOWAT) => int(1),
        _ => return Err(ENOPROTOOPT),
    })
}

/// getsockname() / getpeername().
pub fn name(pid: u32, s: u32, peer: bool) -> Result<Endpoint> {
    let h = get(pid, s)?;
    stack_h(&h, |st, _| if peer { st.peer_endpoint(h.id) } else { st.local_endpoint(h.id) })?.map_err(Error::errno)
}

/// Resolve a host name to IPv4 addresses; the error is an h_errno value
/// (1 HOST_NOT_FOUND, 2 TRY_AGAIN, 4 NO_DATA).
pub fn resolve(name: &str) -> core::result::Result<Vec<Ipv4>, u32> {
    let r = resolve_now(name);
    if r != Err(2) || crate::irq::uptime_ms() > LEASE_UPTIME_MS {
        return r;
    }
    // A program that runs as the system starts can be ahead of DHCP.
    let mut waited = false;
    let _ = blocking(false, Some(LEASE_TIMEOUT_MS), None, &[super::ANY], |st, _| {
        let pending = |f: &tcpip::stack::Iface| f.up && f.link && f.dhcp.as_ref().is_some_and(|c| c.lease.is_none());
        if st.dns_servers().is_empty() && st.ifaces.iter().any(pending) {
            waited = true;
            return Err(Error::WouldBlock);
        }
        Ok(())
    });
    if waited { resolve_now(name) } else { r }
}

fn resolve_now(name: &str) -> core::result::Result<Vec<Ipv4>, u32> {
    let q = stack(|st, now| st.resolve_start(name, now)).map_err(|_| 2u32)?.map_err(|e| e.h_errno())?;
    let r = blocking(false, Some(RESOLVE_TIMEOUT_MS), None, &[super::ANY], |st, _| match st.resolve_result(q) {
        Some(r) => Ok(r),
        None => Err(Error::WouldBlock),
    });
    match r {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(e)) => Err(e.h_errno()),
        Err(_) => {
            let _ = stack(|st, _| st.resolve_cancel(q));
            Err(2)
        }
    }
}

/// addsockettolist(): socket `s` (of any process, or released) is in
/// `pid`'s list too. A process that had it keeps it: kLIBC's fork adds
/// the parent's sockets to the child's list, and both go on using them
/// (pipes are socket pairs); released sockets leave the released list.
pub fn take(pid: u32, s: u32) -> Result<()> {
    let mut g = TABLES.lock();
    let o = owner(&g, pid, s).ok_or(ENOTSOCK)?;
    if o == pid {
        return Ok(());
    }
    let h = if o == UNOWNED {
        g.get_mut(&o).and_then(|t| t.map.remove(&s))
    } else {
        g.get(&o).and_then(|t| t.map.get(&s).copied())
    };
    let h = h.ok_or(ENOTSOCK)?;
    g.entry(pid).or_default().map.insert(s, h);
    Ok(())
}

/// removesocketfromlist(): socket `s` no longer belongs to `pid` and is
/// not closed when it ends. ENOTSOCK if `pid` did not have it.
pub fn release(pid: u32, s: u32) -> Result<()> {
    let mut g = TABLES.lock();
    let h = g.get_mut(&pid).and_then(|t| t.map.remove(&s)).ok_or(ENOTSOCK)?;
    if !g.values().any(|t| t.map.contains_key(&s)) {
        g.entry(UNOWNED).or_default().map.insert(s, h);
    }
    Ok(())
}

/// The process ended: close its sockets.
pub fn process_ended(pid: u32) {
    let ids: Vec<usize> = {
        let mut g = TABLES.lock();
        let Some(t) = g.remove(&pid) else { return };
        // Sockets another process has in its list stay open.
        t.map.iter().filter(|(s, _)| !g.values().any(|o| o.map.contains_key(s))).map(|(_, h)| h.id).collect()
    };
    let _ = stack(|st, now| {
        for id in ids {
            let _ = st.close(id, now);
        }
    });
}

/// All sockets of the stack (netstat), with the owning process and
/// handle where a process has one open.
pub fn list() -> Vec<(tcpip::stack::SocketInfo, u32, u32)> {
    let owners: Vec<(usize, u32, u32)> = TABLES
        .lock()
        .iter()
        .flat_map(|(&pid, t)| t.map.iter().map(move |(&s, h)| (h.id, pid, s)))
        .collect();
    stack(|st, _| st.sockets_with_ids())
        .unwrap_or_default()
        .into_iter()
        .map(|(id, info)| {
            let o = owners.iter().find(|o| o.0 == id);
            (info, o.map_or(0, |o| o.1), o.map_or(0, |o| o.2))
        })
        .collect()
}

/// What can be done with the socket without waiting (None: it is closed).
pub fn ready(pid: u32, s: u32) -> Option<Ready> {
    let h = get(pid, s).ok()?;
    stack_h(&h, |st, _| st.ready(h.id)).ok()?.ok()
}

/// Register `w` for changes of the socket, or (not `on`) end that.
pub fn watch(pid: u32, s: u32, w: &alloc::sync::Arc<super::Waiter>, on: bool) {
    if let Ok(h) = get(pid, s) {
        if on { super::subscribe(&[h.id], w) } else { super::unsubscribe(&[h.id], w) }
    }
}

/// End all [`watch`]es of a socket that is about to be closed.
pub fn unwatch_all(pid: u32, s: u32) {
    if let Ok(h) = get(pid, s) {
        super::forget(h.id);
    }
}

/// Sockets a process has open.
pub fn count(pid: u32) -> usize {
    TABLES.lock().get(&pid).map_or(0, |t| t.map.len())
}
