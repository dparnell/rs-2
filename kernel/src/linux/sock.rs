//! Sockets: Unix domain ones, and rs2's TCP/IP stack for the others.

use alloc::collections::VecDeque;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use linux_support::errno::*;
use linux_support::fs::mode;
use tcpip::{Endpoint, Ipv4};

use super::file::{Kind, OpenFile, O_NONBLOCK, O_RDWR};
use super::poll::{ERR, HUP, IN, OUT, PRI, RDHUP};
use super::vfs::{Held, View};
use super::{Container, Notify, Proc, Res};
use crate::net::{socket as net, Waiter};
use crate::sync::SpinLock;

/// The owner of the containers' sockets in the stack's tables: they are
/// closed when their last descriptor is, not when a process ends.
const OWNER: u32 = 0xffff_fffe;

pub const STREAM: i32 = 1;
pub const DGRAM: i32 = 2;
pub const RAW: i32 = 3;
pub const SEQPACKET: i32 = 5;

pub const MSG_PEEK: u32 = 2;
pub const MSG_DONTWAIT: u32 = 0x40;
pub const MSG_NOSIGNAL: u32 = 0x4000;

/// What a Unix socket is bound to.
#[derive(Clone, PartialEq, Eq, PartialOrd, Ord, Debug)]
pub enum Name {
    Abstract(Vec<u8>),
    Path(u64, u64),
}

pub enum Fam {
    Unix(Arc<Unix>),
    Inet(Inet),
}

pub struct Sock {
    pub fam: Fam,
    pub kind: i32,
    pub protocol: i32,
    /// SO_RCVTIMEO and SO_SNDTIMEO in ns, 0: none.
    pub rcv: AtomicU64,
    pub snd: AtomicU64,
}

pub struct Inet {
    s: u32,
    /// Counts the calls on it (edge-triggered epoll).
    used: AtomicU64,
}

#[derive(Default)]
pub struct Got {
    pub len: usize,
    /// The sender's address (a sockaddr).
    pub from: Vec<u8>,
    pub files: Vec<Arc<OpenFile>>,
    pub cred: Option<(i32, u32, u32)>,
    /// The message was longer.
    pub cut: bool,
}

struct Msg {
    data: Vec<u8>,
    at: usize,
    files: Vec<Arc<OpenFile>>,
    cred: (i32, u32, u32),
    from: Vec<u8>,
}

#[derive(Default)]
struct UnixState {
    name: Option<Name>,
    /// As in a sockaddr, without the family.
    shown: Vec<u8>,
    listening: usize,
    queue: VecDeque<Arc<Unix>>,
    peer: Weak<Unix>,
    connected: bool,
    inbox: VecDeque<Msg>,
    bytes: usize,
    /// The other side will send no more.
    eof: bool,
    shut_rd: bool,
    shut_wr: bool,
    closed: bool,
    cred: (i32, u32, u32),
    peer_cred: (i32, u32, u32),
    pass_cred: bool,
}

pub struct Unix {
    st: SpinLock<UnixState>,
    note: Notify,
    c: Weak<Container>,
}

const ROOM: usize = 212_992;

fn bsd<T>(r: net::Result<T>) -> Res<T> {
    r.map_err(from_bsd)
}

fn cred_of(p: &Proc) -> (i32, u32, u32) {
    let c = p.cred.lock();
    (p.pid, c.euid, c.egid)
}

impl Unix {
    fn new(p: &Proc) -> Arc<Unix> {
        let st = UnixState { cred: cred_of(p), ..Default::default() };
        Arc::new(Unix { st: SpinLock::new(st), note: Notify::new(), c: Arc::downgrade(&p.c) })
    }

    fn join(a: &Arc<Unix>, b: &Arc<Unix>) {
        for (x, y) in [(a, b), (b, a)] {
            let cred = y.st.lock().cred;
            let mut s = x.st.lock();
            s.peer = Arc::downgrade(y);
            s.connected = true;
            s.peer_cred = cred;
        }
    }

    fn close(&self) {
        let (peer, name, queue, inbox) = {
            let mut s = self.st.lock();
            s.closed = true;
            (s.peer.upgrade(), s.name.take(), core::mem::take(&mut s.queue), core::mem::take(&mut s.inbox))
        };
        drop(inbox);
        for q in queue {
            q.close();
        }
        if let (Some(n), Some(c)) = (name, self.c.upgrade()) {
            let mut g = c.unix.lock();
            if g.get(&n).is_some_and(|w| core::ptr::eq(w.as_ptr(), self)) {
                g.remove(&n);
            }
        }
        if let Some(p) = peer {
            p.st.lock().eof = true;
            p.note.fire();
        }
    }
}

/// sockaddr_un's bytes for a name.
fn unix_addr(shown: &[u8]) -> Vec<u8> {
    let mut v = alloc::vec![1, 0];
    v.extend_from_slice(shown);
    if !shown.is_empty() && shown[0] != 0 {
        v.push(0);
    }
    v
}

fn inet_addr(e: Endpoint) -> Vec<u8> {
    let mut v = alloc::vec![2, 0];
    v.extend_from_slice(&e.port.to_be_bytes());
    v.extend_from_slice(&e.addr.0);
    v.extend_from_slice(&[0; 8]);
    v
}

fn parse_inet(a: &[u8]) -> Res<Endpoint> {
    if a.len() < 2 {
        return Err(EINVAL);
    }
    if a[..2] != [2, 0] {
        return Err(EAFNOSUPPORT);
    }
    if a.len() < 8 {
        return Err(EINVAL);
    }
    Ok(Endpoint::new(Ipv4([a[4], a[5], a[6], a[7]]), u16::from_be_bytes([a[2], a[3]])))
}

/// The name in a sockaddr_un.
fn parse_unix(a: &[u8]) -> Res<&[u8]> {
    if a.len() < 2 || a[..2] != [1, 0] {
        return Err(EINVAL);
    }
    let n = &a[2..];
    Ok(if n.first() == Some(&0) { n } else { &n[..n.iter().position(|&b| b == 0).unwrap_or(n.len())] })
}

fn new_file(s: Sock, flags: u32) -> Arc<OpenFile> {
    OpenFile::new(Kind::Sock(s), O_RDWR | flags & O_NONBLOCK)
}

fn sock(fam: Fam, kind: i32, protocol: i32) -> Sock {
    Sock { fam, kind, protocol, rcv: AtomicU64::new(0), snd: AtomicU64::new(0) }
}

/// socket().
pub fn create(p: &Proc, domain: i32, kind: i32, protocol: i32) -> Res<Arc<OpenFile>> {
    let (flags, kind) = (kind as u32 & O_NONBLOCK, kind & 15);
    match domain {
        1 => {
            if !matches!(kind, STREAM | DGRAM | SEQPACKET) {
                return Err(ESOCKTNOSUPPORT);
            }
            Ok(new_file(sock(Fam::Unix(Unix::new(p)), kind, 0), flags))
        }
        2 => {
            if kind == RAW && p.cred.lock().euid != 0 {
                return Err(EPERM);
            }
            let s = bsd(net::create(OWNER, net::AF_INET, kind as u32, protocol as u32))?;
            // It never waits: that is done here.
            bsd(net::ioctl(OWNER, s, net::FIONBIO, 1))?;
            Ok(new_file(sock(Fam::Inet(Inet { s, used: AtomicU64::new(0) }), kind, protocol), flags))
        }
        _ => Err(EAFNOSUPPORT),
    }
}

/// socketpair().
pub fn pair(p: &Proc, domain: i32, kind: i32) -> Res<(Arc<OpenFile>, Arc<OpenFile>)> {
    if domain != 1 {
        return Err(EOPNOTSUPP);
    }
    let (flags, kind) = (kind as u32 & O_NONBLOCK, kind & 15);
    let (a, b) = (Unix::new(p), Unix::new(p));
    Unix::join(&a, &b);
    Ok((new_file(sock(Fam::Unix(a), kind, 0), flags), new_file(sock(Fam::Unix(b), kind, 0), flags)))
}

impl Sock {
    pub fn domain(&self) -> i32 {
        if matches!(self.fam, Fam::Unix(_)) { 1 } else { 2 }
    }

    pub fn note(&self) -> Option<&Notify> {
        match &self.fam {
            Fam::Unix(u) => Some(&u.note),
            Fam::Inet(_) => None,
        }
    }

    pub fn watch_net(&self, w: &Arc<Waiter>, on: bool) {
        if let Fam::Inet(i) = &self.fam {
            net::watch(OWNER, i.s, w, on);
        }
    }

    pub fn edge(&self) -> u64 {
        match &self.fam {
            Fam::Unix(u) => u.note.count(),
            Fam::Inet(i) => i.used.load(Ordering::Relaxed),
        }
    }

    pub fn close(&self) {
        match &self.fam {
            Fam::Unix(u) => u.close(),
            Fam::Inet(i) => {
                net::unwatch_all(OWNER, i.s);
                let _ = net::close(OWNER, i.s);
            }
        }
    }

    pub fn bind(&self, v: &View, at: &super::vfs::Node, addr: &[u8], umask: u32) -> Res<()> {
        match &self.fam {
            Fam::Inet(i) => {
                let mut e = parse_inet(addr)?;
                if e.port != 0 && e.port < 1024 && v.cred.euid != 0 {
                    return Err(EACCES);
                }
                if let Some(m) = v.c.ports.iter().find(|m| m.inside == e.port && m.udp == (self.kind == DGRAM)) {
                    e = Endpoint::new(Ipv4::UNSPECIFIED, m.outside);
                }
                bsd(net::bind(OWNER, i.s, e))
            }
            Fam::Unix(u) => {
                let n = parse_unix(addr)?;
                if u.st.lock().name.is_some() {
                    return Err(EINVAL);
                }
                let (name, shown) = if n.is_empty() {
                    let mut b = [0u8; 3];
                    crate::chardev::random_fill(&mut b);
                    let s = alloc::format!("\0{:05x}", u32::from_le_bytes([b[0], b[1], b[2], 0]) & 0xf_ffff).into_bytes();
                    (Name::Abstract(s.clone()), s)
                } else if n[0] == 0 {
                    (Name::Abstract(n.to_vec()), n.to_vec())
                } else {
                    let (d, name) = v.place(at, n).map_err(|e| if e == EEXIST { EADDRINUSE } else { e })?;
                    let i = d.fs.fs.lock().create(d.ino, &name, mode::SOCK | 0o777 & !umask, 0, v.cred.who())?;
                    (Name::Path(d.fs.id, i), n.to_vec())
                };
                let mut g = v.c.unix.lock();
                if g.get(&name).is_some_and(|w| w.strong_count() > 0) {
                    return Err(EADDRINUSE);
                }
                g.insert(name.clone(), Arc::downgrade(u));
                drop(g);
                let mut s = u.st.lock();
                s.name = Some(name);
                s.shown = shown;
                Ok(())
            }
        }
    }

    pub fn listen(&self, p: &Proc, backlog: i32) -> Res<()> {
        match &self.fam {
            Fam::Inet(i) => bsd(net::listen(OWNER, i.s, backlog.clamp(1, 1024) as u32)),
            Fam::Unix(u) => {
                let cred = cred_of(p);
                let mut s = u.st.lock();
                if self.kind == DGRAM {
                    return Err(EOPNOTSUPP);
                }
                if s.name.is_none() || s.connected {
                    return Err(EINVAL);
                }
                s.listening = backlog.clamp(1, 4096) as usize;
                s.cred = cred;
                Ok(())
            }
        }
    }

    /// A new connection, or EAGAIN.
    pub fn accept(&self, flags: u32) -> Res<(Arc<OpenFile>, Vec<u8>)> {
        match &self.fam {
            Fam::Inet(i) => {
                i.used.fetch_add(1, Ordering::Relaxed);
                let (s, peer) = bsd(net::accept(OWNER, i.s))?;
                bsd(net::ioctl(OWNER, s, net::FIONBIO, 1))?;
                Ok((new_file(sock(Fam::Inet(Inet { s, used: AtomicU64::new(0) }), STREAM, self.protocol), flags), inet_addr(peer)))
            }
            Fam::Unix(u) => {
                let n = {
                    let mut s = u.st.lock();
                    if s.listening == 0 {
                        return Err(EINVAL);
                    }
                    s.queue.pop_front().ok_or(EAGAIN)?
                };
                u.note.fire();
                let peer = n.st.lock().peer.upgrade();
                if let Some(p) = &peer {
                    p.note.fire();
                }
                let from = peer.map_or(Vec::new(), |p| p.st.lock().shown.clone());
                Ok((new_file(sock(Fam::Unix(n), self.kind, 0), flags), unix_addr(&from)))
            }
        }
    }

    fn named(v: &View, at: &super::vfs::Node, n: &[u8]) -> Res<Arc<Unix>> {
        let name = if n.first() == Some(&0) {
            Name::Abstract(n.to_vec())
        } else {
            let node = v.find(at, n, true)?;
            v.cred.may(&node.stat(&v.c)?, 2)?;
            let h: &Held = node.mem().map_err(|_| ECONNREFUSED)?;
            Name::Path(h.fs.id, h.ino)
        };
        v.c.unix.lock().get(&name).and_then(|w| w.upgrade()).ok_or(ECONNREFUSED)
    }

    /// Start connecting: EINPROGRESS for TCP, EAGAIN when a Unix listener
    /// has no room.
    pub fn connect(&self, v: &View, p: &Proc, at: &super::vfs::Node, addr: &[u8]) -> Res<()> {
        match &self.fam {
            Fam::Inet(i) => {
                if addr.len() >= 2 && addr[..2] == [0, 0] {
                    return Ok(());
                }
                let mut e = parse_inet(addr)?;
                if e.addr.is_unspecified() {
                    e.addr = Ipv4([127, 0, 0, 1]);
                }
                // The container's own port, by its own number.
                if e.addr.0[0] == 127 {
                    if let Some(m) = v.c.ports.iter().find(|m| m.inside == e.port && m.udp == (self.kind == DGRAM)) {
                        e.port = m.outside;
                    }
                }
                i.used.fetch_add(1, Ordering::Relaxed);
                bsd(net::connect(OWNER, i.s, e))
            }
            Fam::Unix(u) => {
                if addr.len() >= 2 && addr[..2] == [0, 0] {
                    u.st.lock().peer = Weak::new();
                    return Ok(());
                }
                if self.kind != DGRAM && u.st.lock().connected {
                    return Err(EISCONN);
                }
                let to = Self::named(v, at, parse_unix(addr)?)?;
                if self.kind == DGRAM {
                    let mut s = u.st.lock();
                    s.peer = Arc::downgrade(&to);
                    s.connected = true;
                    return Ok(());
                }
                {
                    let s = to.st.lock();
                    if s.listening == 0 || s.closed {
                        return Err(ECONNREFUSED);
                    }
                    if s.queue.len() > s.listening {
                        return Err(EAGAIN);
                    }
                }
                let far = Unix::new(p);
                {
                    let (cred, shown) = {
                        let s = to.st.lock();
                        (s.cred, s.shown.clone())
                    };
                    let mut s = far.st.lock();
                    s.cred = cred;
                    s.shown = shown;
                }
                u.st.lock().cred = cred_of(p);
                Unix::join(u, &far);
                to.st.lock().queue.push_back(far);
                to.note.fire();
                Ok(())
            }
        }
    }

    /// How a connection that was in progress came out.
    pub fn connected(&self) -> Res<()> {
        let Fam::Inet(i) = &self.fam else { return Ok(()) };
        let r = net::ready(OWNER, i.s).ok_or(EBADF)?;
        if !r.write {
            return Err(EAGAIN);
        }
        match self.error() {
            0 => Ok(()),
            e => Err(e),
        }
    }

    /// SO_ERROR.
    pub fn error(&self) -> Errno {
        let Fam::Inet(i) = &self.fam else { return 0 };
        match net::get_option(OWNER, i.s, net::SOL_SOCKET, net::SO_ERROR) {
            Ok(v) if v.len() >= 4 => match u32::from_le_bytes([v[0], v[1], v[2], v[3]]) {
                0 => 0,
                e => from_bsd(e),
            },
            _ => 0,
        }
    }

    /// `to`: a destination as the program gave it, and where paths start.
    pub fn send(&self, data: &[u8], flags: u32, to: Option<(&View, &super::vfs::Node, &[u8])>, files: Option<(Vec<Arc<OpenFile>>, (i32, u32, u32))>) -> Res<usize> {
        match &self.fam {
            Fam::Inet(i) => {
                i.used.fetch_add(1, Ordering::Relaxed);
                let to = match to {
                    Some((_, _, a)) if self.kind != STREAM => Some(parse_inet(a)?),
                    _ => None,
                };
                bsd(net::send(OWNER, i.s, data, flags & 1 | net::MSG_DONTWAIT, to))
            }
            Fam::Unix(u) => {
                let (peer, shown, cred) = {
                    let s = u.st.lock();
                    if s.shut_wr {
                        return Err(EPIPE);
                    }
                    if self.kind != DGRAM && !s.connected {
                        return Err(ENOTCONN);
                    }
                    (s.peer.clone(), s.shown.clone(), s.cred)
                };
                let peer = match to {
                    Some((v, at, a)) if self.kind == DGRAM => Self::named(v, at, parse_unix(a)?)?,
                    _ => peer.upgrade().ok_or(if self.kind == DGRAM { ENOTCONN } else { EPIPE })?,
                };
                let (files, cred) = files.unwrap_or((Vec::new(), cred));
                let n = {
                    let mut s = peer.st.lock();
                    if s.closed || s.shut_rd {
                        return Err(if self.kind == DGRAM { ECONNREFUSED } else { EPIPE });
                    }
                    let room = ROOM.saturating_sub(s.bytes);
                    let n = if self.kind == STREAM { data.len().min(room) } else { data.len() };
                    if n > room || n == 0 && !data.is_empty() {
                        return Err(if n > ROOM { EMSGSIZE } else { EAGAIN });
                    }
                    if n == 0 && self.kind == STREAM {
                        return Ok(0);
                    }
                    s.bytes += n;
                    match s.inbox.back_mut() {
                        Some(m) if self.kind == STREAM && files.is_empty() && m.files.is_empty() && m.cred == cred && m.data.len() < 65536 => m.data.extend_from_slice(&data[..n]),
                        _ => s.inbox.push_back(Msg { data: data[..n].to_vec(), at: 0, files, cred, from: shown }),
                    }
                    n
                };
                peer.note.fire();
                Ok(n)
            }
        }
    }

    pub fn recv(&self, out: &mut [u8], flags: u32) -> Res<Got> {
        let peek = flags & MSG_PEEK != 0;
        match &self.fam {
            Fam::Inet(i) => {
                i.used.fetch_add(1, Ordering::Relaxed);
                let (d, from) = bsd(net::recv(OWNER, i.s, out.len(), flags & 3 | net::MSG_DONTWAIT))?;
                out[..d.len()].copy_from_slice(&d);
                Ok(Got { len: d.len(), from: if self.kind == STREAM { Vec::new() } else { inet_addr(from) }, ..Default::default() })
            }
            Fam::Unix(u) => {
                let mut got = Got::default();
                let peer = {
                    let mut s = u.st.lock();
                    if s.inbox.is_empty() {
                        if self.kind != DGRAM && !s.connected {
                            return Err(if s.listening > 0 { EINVAL } else { ENOTCONN });
                        }
                        return if s.eof && self.kind != DGRAM || s.shut_rd { Ok(got) } else { Err(EAGAIN) };
                    }
                    let mut taken = 0;
                    let mut i = 0;
                    while let Some(m) = s.inbox.get_mut(i) {
                        // Files come with the first byte sent with them.
                        if i > 0 && !m.files.is_empty() {
                            break;
                        }
                        let k = (m.data.len() - m.at).min(out.len() - got.len);
                        out[got.len..got.len + k].copy_from_slice(&m.data[m.at..m.at + k]);
                        got.len += k;
                        got.cred = Some(m.cred);
                        if got.files.is_empty() {
                            got.files = if peek { m.files.clone() } else { core::mem::take(&mut m.files) };
                        }
                        if self.kind != STREAM {
                            got.cut = k < m.data.len();
                            got.from = unix_addr(&m.from);
                            taken = m.data.len();
                            if !peek {
                                s.inbox.pop_front();
                            }
                            break;
                        }
                        taken += k;
                        if peek {
                            i += 1;
                        } else {
                            m.at += k;
                            if m.at < m.data.len() {
                                break;
                            }
                            s.inbox.pop_front();
                            if !got.files.is_empty() {
                                break;
                            }
                        }
                        if got.len == out.len() {
                            break;
                        }
                    }
                    if !peek {
                        s.bytes -= taken.min(s.bytes);
                    }
                    if !s.pass_cred {
                        got.cred = None;
                    }
                    s.peer.upgrade()
                };
                // Room for the other side to go on.
                if !peek {
                    if let Some(p) = peer {
                        p.note.fire();
                    }
                }
                Ok(got)
            }
        }
    }

    pub fn shutdown(&self, how: i32) -> Res<()> {
        if !(0..3).contains(&how) {
            return Err(EINVAL);
        }
        match &self.fam {
            Fam::Inet(i) => bsd(net::shutdown(OWNER, i.s, how as u32)),
            Fam::Unix(u) => {
                let peer = {
                    let mut s = u.st.lock();
                    if !s.connected {
                        return Err(ENOTCONN);
                    }
                    s.shut_rd |= how != 1;
                    s.shut_wr |= how != 0;
                    s.peer.upgrade()
                };
                u.note.fire();
                if let Some(p) = peer {
                    if how != 0 {
                        p.st.lock().eof = true;
                    }
                    p.note.fire();
                }
                Ok(())
            }
        }
    }

    pub fn poll(&self) -> u32 {
        match &self.fam {
            Fam::Inet(i) => {
                let Some(r) = net::ready(OWNER, i.s) else { return ERR | HUP };
                (if r.read { IN } else { 0 }) | if r.write { OUT } else { 0 } | if r.except { PRI } else { 0 }
            }
            Fam::Unix(u) => {
                let (mut e, peer) = {
                    let s = u.st.lock();
                    let mut e = 0;
                    if !s.inbox.is_empty() || !s.queue.is_empty() || s.shut_rd {
                        e |= IN;
                    }
                    if s.eof && self.kind != DGRAM {
                        e |= IN | RDHUP | if s.shut_wr || s.peer.strong_count() == 0 { HUP } else { 0 };
                    }
                    if s.listening > 0 {
                        return e;
                    }
                    (e, s.peer.upgrade())
                };
                match peer {
                    Some(p) => {
                        let s = p.st.lock();
                        if s.closed || ROOM.saturating_sub(s.bytes) >= 4096 {
                            e |= OUT;
                        }
                        if s.closed && self.kind != DGRAM {
                            e |= HUP;
                        }
                    }
                    None => e |= OUT,
                }
                e
            }
        }
    }

    /// The bytes that can be read at once (FIONREAD).
    pub fn available(&self) -> usize {
        match &self.fam {
            Fam::Inet(i) => net::ioctl(OWNER, i.s, net::FIONREAD, 0).unwrap_or(0) as usize,
            Fam::Unix(u) => {
                let s = u.st.lock();
                if self.kind == STREAM { s.bytes } else { s.inbox.front().map_or(0, |m| m.data.len()) }
            }
        }
    }

    pub fn name(&self, c: &Container, peer: bool) -> Res<Vec<u8>> {
        match &self.fam {
            Fam::Inet(i) => {
                let mut e = bsd(net::name(OWNER, i.s, peer))?;
                if !peer {
                    if let Some(m) = c.ports.iter().find(|m| m.outside == e.port && m.udp == (self.kind == DGRAM)) {
                        e.port = m.inside;
                    }
                }
                Ok(inet_addr(e))
            }
            Fam::Unix(u) => {
                let p = if peer {
                    let s = u.st.lock();
                    if !s.connected {
                        return Err(ENOTCONN);
                    }
                    s.peer.upgrade()
                } else {
                    Some(u.clone())
                };
                Ok(unix_addr(&p.map_or(Vec::new(), |p| p.st.lock().shown.clone())))
            }
        }
    }

    pub fn set_option(&self, level: i32, opt: i32, val: &[u8]) -> Res<()> {
        let int = |o: usize| val.get(o..o + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]])).ok_or(EINVAL);
        if level == 1 {
            match opt {
                20 | 21 | 66 | 67 => {
                    let l = |o: usize| val.get(o..o + 8).map(|b| u64::from_le_bytes(b.try_into().unwrap())).ok_or(EINVAL);
                    let ns = l(0)?.saturating_mul(1_000_000_000).saturating_add(l(8)?.saturating_mul(1000));
                    if opt == 20 || opt == 66 { &self.rcv } else { &self.snd }.store(ns, Ordering::Relaxed);
                    return Ok(());
                }
                16 => {
                    let on = int(0)? != 0;
                    if let Fam::Unix(u) = &self.fam {
                        u.st.lock().pass_cred = on;
                    }
                    return Ok(());
                }
                _ => {}
            }
        }
        let Fam::Inet(i) = &self.fam else { return if level == 1 { Ok(()) } else { Err(EOPNOTSUPP) } };
        let set = |l: u32, o: u32| match net::set_option(OWNER, i.s, l, o, val) {
            Ok(()) => Ok(()),
            Err(e) => Err(from_bsd(e)),
        };
        match (level, opt) {
            (1, 2) => set(net::SOL_SOCKET, net::SO_REUSEADDR),
            (1, 6) => set(net::SOL_SOCKET, net::SO_BROADCAST),
            (1, 7) => set(net::SOL_SOCKET, net::SO_SNDBUF).or(Ok(())),
            (1, 8) => set(net::SOL_SOCKET, net::SO_RCVBUF).or(Ok(())),
            (1, 9) => set(net::SOL_SOCKET, net::SO_KEEPALIVE).or(Ok(())),
            (1, 10) => set(net::SOL_SOCKET, net::SO_OOBINLINE),
            (1, 13) => set(net::SOL_SOCKET, net::SO_LINGER),
            (1, _) => Ok(()),
            (6, 1) => set(net::IPPROTO_TCP, net::TCP_NODELAY),
            // (Tuning the stack does not have.)
            (6, 2..=18) => Ok(()),
            (0, 32) => set(net::IPPROTO_IP, net::IP_MULTICAST_IF),
            (0, 33) => set(net::IPPROTO_IP, net::IP_MULTICAST_TTL),
            (0, 34) => set(net::IPPROTO_IP, net::IP_MULTICAST_LOOP),
            (0, 35) => set(net::IPPROTO_IP, net::IP_ADD_MEMBERSHIP),
            (0, 36) => set(net::IPPROTO_IP, net::IP_DROP_MEMBERSHIP),
            (0, 1 | 2 | 8 | 10 | 11 | 12) => Ok(()),
            _ => Err(ENOPROTOOPT),
        }
    }

    pub fn get_option(&self, level: i32, opt: i32) -> Res<Vec<u8>> {
        let int = |v: i32| v.to_le_bytes().to_vec();
        if level == 1 {
            let t = |ns: u64| {
                let mut v = (ns / 1_000_000_000).to_le_bytes().to_vec();
                v.extend_from_slice(&(ns % 1_000_000_000 / 1000).to_le_bytes());
                v
            };
            match (opt, &self.fam) {
                (3, _) => return Ok(int(self.kind)),
                (4, _) => return Ok(int(self.error())),
                (38, _) => return Ok(int(if self.domain() == 2 && self.protocol == 0 { if self.kind == STREAM { 6 } else { 17 } } else { self.protocol })),
                (39, _) => return Ok(int(self.domain())),
                (20 | 66, _) => return Ok(t(self.rcv.load(Ordering::Relaxed))),
                (21 | 67, _) => return Ok(t(self.snd.load(Ordering::Relaxed))),
                (7 | 8, _) => return Ok(int(ROOM as i32)),
                (17, Fam::Unix(u)) => {
                    let c = u.st.lock().peer_cred;
                    let mut v = int(c.0);
                    v.extend_from_slice(&c.1.to_le_bytes());
                    v.extend_from_slice(&c.2.to_le_bytes());
                    return Ok(v);
                }
                (30, Fam::Unix(u)) => return Ok(int((u.st.lock().listening > 0) as i32)),
                _ => {}
            }
        }
        let Fam::Inet(i) = &self.fam else { return if level == 1 { Ok(int(0)) } else { Err(EOPNOTSUPP) } };
        let get = |l: u32, o: u32| bsd(net::get_option(OWNER, i.s, l, o));
        match (level, opt) {
            (1, 2) => get(net::SOL_SOCKET, net::SO_REUSEADDR),
            (1, 6) => get(net::SOL_SOCKET, net::SO_BROADCAST),
            (1, 9) => get(net::SOL_SOCKET, net::SO_KEEPALIVE),
            (1, 13) => get(net::SOL_SOCKET, net::SO_LINGER),
            (1, 30) => get(net::SOL_SOCKET, net::SO_ACCEPTCONN),
            (1, _) => Ok(int(0)),
            (6, 1) => get(net::IPPROTO_TCP, net::TCP_NODELAY),
            (6, 2) => Ok(int(1460)),
            (6, 4) => Ok(int(7200)),
            (6, 5) => Ok(int(75)),
            (6, 6) => Ok(int(9)),
            (6, 18) => Ok(int(0)),
            (0, 1 | 2) => Ok(int(0)),
            _ => Err(ENOPROTOOPT),
        }
    }
}
