//! The network database. tcpipcore answers with BSD's structures (int
//! fields); Windows' hostent has shorts for h_addrtype and h_length, its
//! servent a short s_port, its protoent a short p_proto, so the answers
//! are packed again: into a buffer of the calling thread's (valid until
//! its next call, as Windows'), or the program's (WSAAsyncGetXByY).

use alloc::boxed::Box;
use alloc::vec::Vec;

use tcpipcore::errno;
use tcpipcore::netdb::{self, Hostent, Protoent, Servent};
use tcpipcore::sync::Lock;

use crate::*;

const WSAHOST_NOT_FOUND: i32 = 11001;
const WSATRY_AGAIN: i32 = 11002;
const WSANO_RECOVERY: i32 = 11003;
const WSANO_DATA: i32 = 11004;
const WSATYPE_NOT_FOUND: i32 = 10109;
const WSAEAFNOSUPPORT: i32 = 10047;
const WSAESOCKTNOSUPPORT: i32 = 10044;
const WSAEALREADY: i32 = 10037;

/// The resolver's failure (h_errno) as Winsock's error.
fn host_error() -> i32 {
    match errno::h() {
        1 => WSAHOST_NOT_FOUND,
        2 => WSATRY_AGAIN,
        3 => WSANO_RECOVERY,
        _ => WSANO_DATA,
    }
}

// ---- Packing ----

/// Pieces of a structure to pack: its fixed part, then pointer lists,
/// then bytes (addresses, strings), each a place to point to.
struct Pack {
    fixed: usize,
    /// (where in `fixed` the pointer goes, the items).
    lists: Vec<(usize, Vec<Vec<u8>>)>,
    /// (where in `fixed` the pointer goes, the bytes).
    blobs: Vec<(usize, Vec<u8>)>,
    /// The fixed part's other bytes.
    head: Vec<u8>,
}

impl Pack {
    fn size(&self) -> usize {
        let mut n = self.fixed;
        for (_, items) in &self.lists {
            n += W * (items.len() + 1);
            n += items.iter().map(|i| i.len()).sum::<usize>();
        }
        n + self.blobs.iter().map(|b| b.1.len()).sum::<usize>()
    }

    /// Write at `buf` (`size()` bytes there).
    unsafe fn write(&self, buf: *mut u8) {
        let base = buf as usize;
        unsafe { core::ptr::copy_nonoverlapping(self.head.as_ptr(), buf, self.fixed) };
        let mut at = self.fixed;
        for (slot, items) in &self.lists {
            let arr = at;
            wrw(base, *slot, base + arr);
            at += W * (items.len() + 1);
            for (k, it) in items.iter().enumerate() {
                wrw(base, arr + W * k, base + at);
                unsafe { core::ptr::copy_nonoverlapping(it.as_ptr(), buf.add(at), it.len()) };
                at += it.len();
            }
            wrw(base, arr + W * items.len(), 0);
        }
        for (slot, b) in &self.blobs {
            wrw(base, *slot, base + at);
            unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), buf.add(at), b.len()) };
            at += b.len();
        }
    }
}

fn z(s: &[u8]) -> Vec<u8> {
    let mut v = s.to_vec();
    v.push(0);
    v
}

unsafe fn list(p: *mut *mut u8) -> Vec<Vec<u8>> {
    let mut v = Vec::new();
    if p.is_null() {
        return v;
    }
    let mut i = 0;
    loop {
        let s = unsafe { *p.add(i) };
        if s.is_null() || i > 64 {
            return v;
        }
        v.push(z(unsafe { cstr(s) }));
        i += 1;
    }
}

/// hostent: h_name, h_aliases, h_addrtype (short), h_length (short),
/// h_addr_list.
unsafe fn pack_host(h: &Hostent) -> Pack {
    let len = h.h_length.clamp(0, 16) as usize;
    let mut addrs = Vec::new();
    if !h.h_addr_list.is_null() {
        let mut i = 0;
        loop {
            let a = unsafe { *h.h_addr_list.add(i) };
            if a.is_null() || i > 32 {
                break;
            }
            addrs.push(unsafe { core::slice::from_raw_parts(a, len) }.to_vec());
            i += 1;
        }
    }
    let mut head = alloc::vec![0u8; 4 * W];
    head[2 * W..2 * W + 2].copy_from_slice(&(h.h_addrtype as u16).to_le_bytes());
    head[2 * W + 2..2 * W + 4].copy_from_slice(&(len as u16).to_le_bytes());
    Pack { fixed: 4 * W, lists: alloc::vec![(W, unsafe { list(h.h_aliases) }), (3 * W, addrs)], blobs: alloc::vec![(0, z(unsafe { cstr(h.h_name) }))], head }
}

/// servent: s_name, s_aliases, s_port (short, network order), s_proto;
/// Win64 has the last two the other way round.
unsafe fn pack_serv(s: &Servent) -> Pack {
    const PORT: usize = at(8, 24);
    let mut head = alloc::vec![0u8; 4 * W];
    head[PORT..PORT + 2].copy_from_slice(&(s.s_port as u16).to_le_bytes());
    Pack { fixed: 4 * W, lists: alloc::vec![(W, unsafe { list(s.s_aliases) })], blobs: alloc::vec![(0, z(unsafe { cstr(s.s_name) })), (at(12, 16), z(unsafe { cstr(s.s_proto) }))], head }
}

/// protoent: p_name, p_aliases, p_proto (short).
unsafe fn pack_proto(p: &Protoent) -> Pack {
    let mut head = alloc::vec![0u8; 3 * W];
    head[2 * W..2 * W + 2].copy_from_slice(&(p.p_proto as u16).to_le_bytes());
    Pack { fixed: 3 * W, lists: alloc::vec![(W, unsafe { list(p.p_aliases) })], blobs: alloc::vec![(0, z(unsafe { cstr(p.p_name) }))], head }
}

/// The calling thread's result buffers (host, serv, proto).
static BUFS: Lock<Vec<(u32, [Vec<u8>; 3])>> = Lock::new(Vec::new());

fn into_thread_buffer(kind: usize, p: &Pack) -> *mut u8 {
    let tid = tcpipcore::tls::tid();
    let mut g = BUFS.lock();
    let i = match g.iter().position(|e| e.0 == tid) {
        Some(i) => i,
        None => {
            g.push((tid, [Vec::new(), Vec::new(), Vec::new()]));
            g.len() - 1
        }
    };
    let b = &mut g[i].1[kind];
    *b = alloc::vec![0u8; p.size()];
    let ptr = b.as_mut_ptr();
    unsafe { p.write(ptr) };
    ptr
}

unsafe fn host_result(h: *mut Hostent) -> *mut u8 {
    if h.is_null() {
        set_error(host_error());
        return core::ptr::null_mut();
    }
    into_thread_buffer(0, &unsafe { pack_host(&*h) })
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn gethostbyname(name: *const u8) -> *mut u8 {
    unsafe { host_result(netdb::gethostbyname(name)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn gethostbyaddr(addr: *const u8, len: i32, ty: i32) -> *mut u8 {
    // Winsock takes an IPv4 address's first 4 bytes of a longer length:
    // Delphi's Sockets unit passes sizeof(TSockAddr), 16 (NetChat showed
    // no name for 127.0.0.1).
    let len = if ty == 2 && len > 4 { 4 } else { len };
    unsafe { host_result(netdb::gethostbyaddr(addr, len, ty)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn gethostname(buf: *mut u8, len: i32) -> i32 {
    if buf.is_null() {
        return fail(WSAEFAULT);
    }
    let n = netdb::hostname();
    if n.len() + 1 > len.max(0) as usize {
        return fail(WSAEFAULT);
    }
    unsafe {
        core::ptr::copy_nonoverlapping(n.as_ptr(), buf, n.len());
        *buf.add(n.len()) = 0;
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn GetHostNameW(buf: *mut u16, len: i32) -> i32 {
    if buf.is_null() {
        return fail(WSAEFAULT);
    }
    let n = netdb::hostname();
    if n.len() + 1 > len.max(0) as usize {
        return fail(WSAEFAULT);
    }
    // (A host's name is ASCII.)
    for (i, &c) in n.iter().chain(&[0]).enumerate() {
        unsafe { *buf.add(i) = c as u16 };
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn getservbyname(name: *const u8, proto: *const u8) -> *mut u8 {
    let s = unsafe { netdb::getservbyname(name, proto) };
    if s.is_null() {
        set_error(WSANO_DATA);
        return core::ptr::null_mut();
    }
    into_thread_buffer(1, &unsafe { pack_serv(&*s) })
}

/// getservbyport(port (network order), proto).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn getservbyport(port: i32, proto: *const u8) -> *mut u8 {
    let s = unsafe { netdb::getservbyport(port & 0xffff, proto) };
    if s.is_null() {
        set_error(WSANO_DATA);
        return core::ptr::null_mut();
    }
    into_thread_buffer(1, &unsafe { pack_serv(&*s) })
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn getprotobyname(name: *const u8) -> *mut u8 {
    let p = unsafe { netdb::getprotobyname(name) };
    if p.is_null() {
        set_error(WSANO_DATA);
        return core::ptr::null_mut();
    }
    into_thread_buffer(2, &unsafe { pack_proto(&*p) })
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn getprotobynumber(n: i32) -> *mut u8 {
    let p = netdb::getprotobynumber(n);
    if p.is_null() {
        set_error(WSANO_DATA);
        return core::ptr::null_mut();
    }
    into_thread_buffer(2, &unsafe { pack_proto(&*p) })
}

// ---- WSAAsyncGetXByY: answered at once, the message posted ----

static NEXT_HANDLE: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(1);

/// Pack an answer into the program's buffer and post the reply:
/// WSAMAKEASYNCREPLY(buflen needed, error).
fn reply(hwnd: u32, msg: u32, p: Option<Pack>, err: i32, buf: *mut u8, buflen: i32) -> usize {
    let h = NEXT_HANDLE.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    let (len, e) = match &p {
        Some(p) if p.size() <= buflen.max(0) as usize && !buf.is_null() => {
            unsafe { p.write(buf) };
            (p.size(), 0)
        }
        Some(p) => (p.size(), WSAENOBUFS),
        None => (0, err),
    };
    unsafe { PostMessageW(hwnd, msg, h as usize, handle((len as u32 & 0xffff) | (e as u32) << 16)) };
    h as usize
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WSAAsyncGetHostByName(hwnd: u32, msg: u32, name: *const u8, buf: *mut u8, buflen: i32) -> usize {
    let h = unsafe { netdb::gethostbyname(name) };
    let p = (!h.is_null()).then(|| unsafe { pack_host(&*h) });
    reply(hwnd, msg, p, host_error(), buf, buflen)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WSAAsyncGetHostByAddr(hwnd: u32, msg: u32, addr: *const u8, len: i32, ty: i32, buf: *mut u8, buflen: i32) -> usize {
    let h = unsafe { netdb::gethostbyaddr(addr, len, ty) };
    let p = (!h.is_null()).then(|| unsafe { pack_host(&*h) });
    reply(hwnd, msg, p, host_error(), buf, buflen)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WSAAsyncGetServByName(hwnd: u32, msg: u32, name: *const u8, proto: *const u8, buf: *mut u8, buflen: i32) -> usize {
    let s = unsafe { netdb::getservbyname(name, proto) };
    let p = (!s.is_null()).then(|| unsafe { pack_serv(&*s) });
    reply(hwnd, msg, p, WSANO_DATA, buf, buflen)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WSAAsyncGetServByPort(hwnd: u32, msg: u32, port: i32, proto: *const u8, buf: *mut u8, buflen: i32) -> usize {
    let s = unsafe { netdb::getservbyport(port & 0xffff, proto) };
    let p = (!s.is_null()).then(|| unsafe { pack_serv(&*s) });
    reply(hwnd, msg, p, WSANO_DATA, buf, buflen)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WSAAsyncGetProtoByName(hwnd: u32, msg: u32, name: *const u8, buf: *mut u8, buflen: i32) -> usize {
    let pr = unsafe { netdb::getprotobyname(name) };
    let p = (!pr.is_null()).then(|| unsafe { pack_proto(&*pr) });
    reply(hwnd, msg, p, WSANO_DATA, buf, buflen)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WSAAsyncGetProtoByNumber(hwnd: u32, msg: u32, n: i32, buf: *mut u8, buflen: i32) -> usize {
    let pr = netdb::getprotobynumber(n);
    let p = (!pr.is_null()).then(|| unsafe { pack_proto(&*pr) });
    reply(hwnd, msg, p, WSANO_DATA, buf, buflen)
}

/// Every request is answered at once: there is nothing left to cancel.
#[unsafe(no_mangle)]
pub extern "stdcall" fn WSACancelAsyncRequest(_h: u32) -> i32 {
    fail(WSAEALREADY)
}

// ---- getaddrinfo (IPv4) ----

const AF_INET: i32 = 2;
const SOCK_STREAM: i32 = 1;
const SOCK_DGRAM: i32 = 2;
const AI_PASSIVE: i32 = 1;
const AI_CANONNAME: i32 = 2;
const AI_NUMERICHOST: i32 = 4;
const NI_NUMERICHOST: i32 = 2;
const NI_NAMEREQD: i32 = 4;
const NI_NUMERICSERV: i32 = 8;
const NI_DGRAM: i32 = 0x10;

/// Lists getaddrinfo made, by their first node (freeaddrinfo frees).
static LISTS: Lock<Vec<(usize, Box<[u8]>)>> = Lock::new(Vec::new());

fn port_of(service: &[u8], dgram: bool) -> Option<u16> {
    if service.is_empty() {
        return Some(0);
    }
    if service.iter().all(|c| c.is_ascii_digit()) {
        return core::str::from_utf8(service).ok()?.parse::<u16>().ok();
    }
    let n = z(service);
    let proto = z(if dgram { b"udp" } else { b"tcp" });
    let s = unsafe { netdb::getservbyname(n.as_ptr(), proto.as_ptr()) };
    if s.is_null() {
        return None;
    }
    Some(u16::from_be(unsafe { (*s).s_port } as u16))
}

/// getaddrinfo(node, service, hints, res): addrinfo is {ai_flags,
/// ai_family, ai_socktype, ai_protocol, ai_addrlen, ai_canonname,
/// ai_addr, ai_next}; a node and a sockaddr_in each, made in one block.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn getaddrinfo(node: *const u8, service: *const u8, hints: *const u32, res: *mut usize) -> i32 {
    if res.is_null() || (node.is_null() && service.is_null()) {
        set_error(WSAHOST_NOT_FOUND);
        return WSAHOST_NOT_FOUND;
    }
    let (flags, family, socktype, protocol) = if hints.is_null() {
        (0, 0, 0, 0)
    } else {
        unsafe { (*hints as i32, *hints.add(1) as i32, *hints.add(2) as i32, *hints.add(3) as i32) }
    };
    if family != 0 && family != AF_INET {
        set_error(WSAEAFNOSUPPORT);
        return WSAEAFNOSUPPORT;
    }
    if socktype != 0 && socktype != SOCK_STREAM && socktype != SOCK_DGRAM {
        set_error(WSAESOCKTNOSUPPORT);
        return WSAESOCKTNOSUPPORT;
    }
    // The addresses and the canonical name.
    let (addrs, canon): (Vec<[u8; 4]>, Vec<u8>) = if node.is_null() {
        (alloc::vec![if flags & AI_PASSIVE != 0 { [0; 4] } else { [127, 0, 0, 1] }], Vec::new())
    } else {
        let n = unsafe { cstr(node) };
        match tcpipcore::inet::aton(n) {
            Some(a) => (alloc::vec![a], n.to_vec()),
            None if flags & AI_NUMERICHOST != 0 => {
                set_error(WSAHOST_NOT_FOUND);
                return WSAHOST_NOT_FOUND;
            }
            None => {
                let h = unsafe { netdb::gethostbyname(node) };
                if h.is_null() {
                    let e = host_error();
                    set_error(e);
                    return e;
                }
                let h = unsafe { &*h };
                let mut v = Vec::new();
                let mut i = 0;
                while !h.h_addr_list.is_null() && i < 16 {
                    let a = unsafe { *h.h_addr_list.add(i) };
                    if a.is_null() {
                        break;
                    }
                    let mut b = [0u8; 4];
                    unsafe { core::ptr::copy_nonoverlapping(a, b.as_mut_ptr(), 4) };
                    v.push(b);
                    i += 1;
                }
                (v, unsafe { cstr(h.h_name) }.to_vec())
            }
        }
    };
    let types: Vec<i32> = if socktype != 0 { alloc::vec![socktype] } else { alloc::vec![SOCK_STREAM, SOCK_DGRAM] };
    let serv = unsafe { cstr(service) };
    let mut nodes = Vec::new();
    for a in &addrs {
        for &t in &types {
            let Some(port) = port_of(serv, t == SOCK_DGRAM) else {
                set_error(WSATYPE_NOT_FOUND);
                return WSATYPE_NOT_FOUND;
            };
            let proto = if protocol != 0 { protocol } else if t == SOCK_DGRAM { 17 } else { 6 };
            nodes.push((*a, t, proto, port));
        }
    }
    if nodes.is_empty() {
        set_error(WSAHOST_NOT_FOUND);
        return WSAHOST_NOT_FOUND;
    }
    // Each node: the addrinfo, then 16 bytes of sockaddr_in; the name last.
    const INFO: usize = at(32, 48);
    const NODE: usize = INFO + 16;
    let want_canon = flags & AI_CANONNAME != 0 && !canon.is_empty();
    let size = nodes.len() * NODE + if want_canon { canon.len() + 1 } else { 0 };
    let mut block = alloc::vec![0u8; size].into_boxed_slice();
    let base = block.as_mut_ptr() as usize;
    let name_at = base + nodes.len() * NODE;
    if want_canon {
        block[nodes.len() * NODE..nodes.len() * NODE + canon.len()].copy_from_slice(&canon);
    }
    for (i, (a, t, proto, port)) in nodes.iter().enumerate() {
        let p = base + i * NODE;
        wr32(p, 0, flags as u32);
        wr32(p, 4, AF_INET as u32);
        wr32(p, 8, *t as u32);
        wr32(p, 12, *proto as u32);
        wrw(p, 16, 16);
        wrw(p, 16 + W, if want_canon && i == 0 { name_at } else { 0 });
        wrw(p, 16 + 2 * W, p + INFO);
        wrw(p, 16 + 3 * W, if i + 1 < nodes.len() { p + NODE } else { 0 });
        wr16(p, INFO, AF_INET as u16);
        wr16(p, INFO + 2, port.to_be());
        unsafe { core::ptr::copy_nonoverlapping(a.as_ptr(), (p + INFO + 4) as *mut u8, 4) };
    }
    unsafe { *res = base };
    LISTS.lock().push((base, block));
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn freeaddrinfo(p: usize) {
    let mut g = LISTS.lock();
    if let Some(i) = g.iter().position(|e| e.0 == p) {
        g.remove(i);
    }
}

/// getnameinfo(sa, salen, host, hostlen, serv, servlen, flags).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn getnameinfo(sa: *const u8, salen: i32, host: *mut u8, hostlen: u32, serv: *mut u8, servlen: u32, flags: i32) -> i32 {
    if sa.is_null() || salen < 8 || rd16(sa as usize, 0) as i32 != AF_INET {
        set_error(WSAEAFNOSUPPORT);
        return WSAEAFNOSUPPORT;
    }
    let port = u16::from_be(rd16(sa as usize, 2));
    let mut a = [0u8; 4];
    unsafe { core::ptr::copy_nonoverlapping(sa.add(4), a.as_mut_ptr(), 4) };
    let put = |dst: *mut u8, cap: u32, s: &[u8]| -> bool {
        if dst.is_null() || cap == 0 {
            return true;
        }
        if s.len() + 1 > cap as usize {
            return false;
        }
        unsafe {
            core::ptr::copy_nonoverlapping(s.as_ptr(), dst, s.len());
            *dst.add(s.len()) = 0;
        }
        true
    };
    if !host.is_null() && hostlen > 0 {
        let numeric = tcpipcore::inet::ntoa_vec(a);
        let name = if flags & NI_NUMERICHOST != 0 {
            numeric
        } else {
            let h = unsafe { netdb::gethostbyaddr(a.as_ptr(), 4, AF_INET) };
            if h.is_null() {
                if flags & NI_NAMEREQD != 0 {
                    set_error(WSAHOST_NOT_FOUND);
                    return WSAHOST_NOT_FOUND;
                }
                numeric
            } else {
                unsafe { cstr((*h).h_name) }.to_vec()
            }
        };
        if !put(host, hostlen, &name) {
            set_error(WSAEFAULT);
            return WSAEFAULT;
        }
    }
    if !serv.is_null() && servlen > 0 {
        let num = alloc::format!("{port}").into_bytes();
        let name = if flags & NI_NUMERICSERV != 0 {
            num
        } else {
            let proto = z(if flags & NI_DGRAM != 0 { b"udp" } else { b"tcp" });
            let s = unsafe { netdb::getservbyport(port.to_be() as i32, proto.as_ptr()) };
            if s.is_null() { num } else { unsafe { cstr((*s).s_name) }.to_vec() }
        };
        if !put(serv, servlen, &name) {
            set_error(WSAEFAULT);
            return WSAEFAULT;
        }
    }
    0
}
