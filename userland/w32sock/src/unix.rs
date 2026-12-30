//! AF_UNIX stream sockets (Windows 10's; Java's UnixDomainSocketAddress).
//!
//! Such a socket is a TCP socket of this machine. The file `bind` makes
//! holds its port, which is what `connect` with that path reads, so they
//! work between programs too, and select, polls and events see an
//! ordinary socket. As on Windows the file stays until it is deleted.

use alloc::vec::Vec;

use tcpipcore::sock;
use tcpipcore::sync::Lock;

use crate::api::ABI;
use crate::*;

pub const AF_UNIX: i32 = 1;
const AF_INET: u16 = 2;
const SOCK_STREAM: i32 = 1;
const PATH: usize = 108;
const MAGIC: &[u8] = b"!<rs2 AF_UNIX>";

const WSAEADDRINUSE: i32 = 10048;
const WSAECONNREFUSED: i32 = 10061;
const WSAEACCES: i32 = 10013;
const WSAESOCKTNOSUPPORT: i32 = 10044;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.CreateFileA"]
    fn CreateFileA(name: *const u8, access: u32, share: u32, sa: usize, how: u32, attrs: u32, template: u32) -> u32;
    #[link_name = "W32KERN.WriteFile"]
    fn WriteFile(h: u32, buf: *const u8, n: u32, done: *mut u32, ov: usize) -> i32;
    #[link_name = "W32KERN.DeleteFileA"]
    fn DeleteFileA(name: *const u8) -> i32;
    #[link_name = "W32KERN.GetLastError"]
    fn GetLastError() -> u32;
}

/// The process's AF_UNIX sockets: number, own path, the other end's.
struct Unix {
    s: u32,
    own: Vec<u8>,
    peer: Vec<u8>,
}

static SOCKETS: Lock<Vec<Unix>> = Lock::new(Vec::new());

pub fn is(s: u32) -> bool {
    SOCKETS.lock().iter().any(|u| u.s == s)
}

fn add(s: u32, own: Vec<u8>) {
    let mut v = SOCKETS.lock();
    v.retain(|u| u.s != s);
    v.push(Unix { s, own, peer: Vec::new() });
}

pub fn forget(s: u32) {
    SOCKETS.lock().retain(|u| u.s != s);
}

pub fn socket(ty: i32, proto: i32) -> i32 {
    if ty != SOCK_STREAM || proto != 0 {
        return fail(WSAESOCKTNOSUPPORT);
    }
    let s = ret(sock::socket(AF_INET as i32, SOCK_STREAM, 0));
    if s >= 0 {
        add(s as u32, Vec::new());
    }
    s
}

/// The path in a sockaddr_un, with a NUL after it; None: not one.
unsafe fn path(addr: *const u8, len: i32) -> Option<Vec<u8>> {
    if addr.is_null() || len < 2 || rd16(addr as usize, 0) as i32 != AF_UNIX {
        return None;
    }
    let n = (len as usize - 2).min(PATH);
    let mut v: Vec<u8> = (0..n).map(|i| unsafe { *addr.add(2 + i) }).take_while(|&c| c != 0).collect();
    v.push(0);
    Some(v)
}

fn loopback(port: u16) -> [u8; 16] {
    let mut a = [0u8; 16];
    a[..2].copy_from_slice(&AF_INET.to_le_bytes());
    a[2..4].copy_from_slice(&port.to_be_bytes());
    a[4..8].copy_from_slice(&[127, 0, 0, 1]);
    a
}

pub unsafe fn bind(s: u32, addr: *const u8, len: i32) -> i32 {
    let Some(p) = (unsafe { path(addr, len) }) else { return fail(WSAEINVAL) };
    let r = ret(unsafe { sock::bind(s as i32, loopback(0).as_ptr(), 16) });
    if r < 0 || p.len() == 1 {
        return r;
    }
    let (mut a, mut n) = ([0u8; 16], 16);
    if ret(unsafe { sock::getname(ABI, s as i32, false, a.as_mut_ptr(), &mut n) }) < 0 {
        return SOCKET_ERROR;
    }
    // GENERIC_WRITE, CREATE_NEW: a path in use is an error.
    let h = unsafe { CreateFileA(p.as_ptr(), 0x4000_0000, 3, 0, 1, 0x80, 0) };
    if h == u32::MAX {
        let e = unsafe { GetLastError() };
        return fail(if e == 80 || e == 183 { WSAEADDRINUSE } else { WSAEACCES });
    }
    let text = [MAGIC, &a[2..4]].concat();
    let mut done = 0;
    let ok = unsafe { WriteFile(h, text.as_ptr(), text.len() as u32, &mut done, 0) } != 0;
    unsafe { CloseHandle(h) };
    if !ok || done as usize != text.len() {
        unsafe { DeleteFileA(p.as_ptr()) };
        return fail(WSAEACCES);
    }
    if let Some(u) = SOCKETS.lock().iter_mut().find(|u| u.s == s) {
        u.own = p;
    }
    0
}

/// The TCP address behind a sockaddr_un, for `connect`.
pub unsafe fn target(s: u32, addr: *const u8, len: i32) -> Result<[u8; 16], i32> {
    let p = unsafe { path(addr, len) }.ok_or(WSAEINVAL)?;
    // GENERIC_READ, OPEN_EXISTING.
    let h = unsafe { CreateFileA(p.as_ptr(), 0x8000_0000, 7, 0, 3, 0, 0) };
    if h == u32::MAX {
        return Err(WSAECONNREFUSED);
    }
    let (mut b, mut got) = ([0u8; 32], 0);
    let ok = unsafe { ReadFile(h, b.as_mut_ptr(), 32, &mut got, 0) } != 0;
    unsafe { CloseHandle(h) };
    let n = MAGIC.len();
    if !ok || got as usize != n + 2 || &b[..n] != MAGIC {
        return Err(WSAECONNREFUSED);
    }
    if let Some(u) = SOCKETS.lock().iter_mut().find(|u| u.s == s) {
        u.peer = p;
    }
    Ok(loopback(u16::from_be_bytes([b[n], b[n + 1]])))
}

/// Write a sockaddr_un: the family alone for an end without a name.
unsafe fn put(p: &[u8], addr: *mut u8, len: *mut i32) -> i32 {
    if addr.is_null() || len.is_null() {
        return 0;
    }
    let n = if p.len() > 1 { 2 + p.len() } else { 2 };
    if (unsafe { *len } as usize) < n {
        return fail(WSAEFAULT);
    }
    // (All of it: Java takes the path up to its NUL, whatever the length.)
    unsafe { core::ptr::write_bytes(addr, 0, (*len as usize).min(2 + PATH)) };
    wr16(addr as usize, 0, AF_UNIX as u16);
    if n > 2 {
        unsafe { core::ptr::copy_nonoverlapping(p.as_ptr(), addr.add(2), p.len()) };
    }
    unsafe { *len = n as i32 };
    0
}

/// `new` was accepted from the listening socket `s`.
pub unsafe fn accepted(s: u32, new: u32, addr: *mut u8, len: *mut i32) {
    let own = SOCKETS.lock().iter().find(|u| u.s == s).map(|u| u.own.clone()).unwrap_or_default();
    add(new, own);
    unsafe { put(&[], addr, len) };
}

pub unsafe fn name(s: u32, peer: bool, addr: *mut u8, len: *mut i32) -> i32 {
    // (Not connected: the socket's own error.)
    let (mut a, mut n) = ([0u8; 16], 16);
    if peer && ret(unsafe { sock::getname(ABI, s as i32, true, a.as_mut_ptr(), &mut n) }) < 0 {
        return SOCKET_ERROR;
    }
    let p = SOCKETS.lock().iter().find(|u| u.s == s).map(|u| if peer { u.peer.clone() } else { u.own.clone() }).unwrap_or_default();
    unsafe { put(&p, addr, len) }
}

// ---- The protocols there are ----

/// (family, socket type, protocol, address size, message size, name)
const PROTOCOLS: [(u32, u32, u32, u32, u32, &str); 3] = [
    (2, 1, 6, 16, 0, "MSAFD Tcpip [TCP/IP]"),
    (2, 2, 17, 16, 65467, "MSAFD Tcpip [UDP/IP]"),
    (1, 1, 0, 110, 0, "AF_UNIX"),
];

/// WSAEnumProtocols: WSAPROTOCOL_INFO for each of `wanted` (a list of
/// protocol numbers up to a 0; null: all).
unsafe fn protocols(wanted: *const i32, buf: *mut u8, len: *mut u32, wide: bool) -> i32 {
    if len.is_null() {
        return fail(WSAEFAULT);
    }
    let asked = |p: u32| {
        wanted.is_null() || (0..64).map(|i| unsafe { *wanted.add(i) }).take_while(|&x| x != 0).any(|x| x as u32 == p)
    };
    let l: Vec<_> = PROTOCOLS.iter().enumerate().filter(|(_, p)| asked(p.2)).collect();
    let size = if wide { 628 } else { 372 };
    let need = l.len() * size;
    if buf.is_null() || (unsafe { *len } as usize) < need {
        unsafe { *len = need as u32 };
        return fail(WSAENOBUFS);
    }
    for (k, (i, p)) in l.iter().enumerate() {
        let at = buf as usize + k * size;
        unsafe { core::ptr::write_bytes(at as *mut u8, 0, size) };
        // XP1_GUARANTEED_DELIVERY | GUARANTEED_ORDER | GRACEFUL_CLOSE |
        // IFS_HANDLES, or CONNECTIONLESS | MESSAGE_ORIENTED | IFS_HANDLES.
        wr32(at, 0, if p.1 == 1 { 0x2_0026 } else { 0x2_0009 });
        // PFL_MATCHES_PROTOCOL_ZERO
        wr32(at, 16, 8);
        // The providers' ids (Java looks for AF_UNIX's).
        let id: [u32; 4] = if p.0 == 1 { [0xa009_43d9, 0x4633_9c2e, 0x5700_599b, 0x9409_16a3] } else { [0xe70f_1aa0, 0x11cf_ab8b, 0x8000_a38c, 0x92a1_485f + *i as u32] };
        for (k, v) in id.into_iter().enumerate() {
            wr32(at, 20 + k * 4, v);
        }
        wr32(at, 36, 1001 + *i as u32);
        wr32(at, 40, 1);
        for (o, v) in [(72, 2), (76, p.0), (80, p.3), (84, if p.0 == 1 { 2 } else { 16 }), (88, p.1), (92, p.2), (108, p.4)] {
            wr32(at, o, v);
        }
        for (j, c) in p.5.bytes().enumerate() {
            if wide {
                wr16(at + 116, j * 2, c as u16);
            } else {
                unsafe { *((at + 116 + j) as *mut u8) = c };
            }
        }
    }
    l.len() as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WSAEnumProtocolsW(wanted: *const i32, buf: *mut u8, len: *mut u32) -> i32 {
    unsafe { protocols(wanted, buf, len, true) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WSAEnumProtocolsA(wanted: *const i32, buf: *mut u8, len: *mut u32) -> i32 {
    unsafe { protocols(wanted, buf, len, false) }
}
