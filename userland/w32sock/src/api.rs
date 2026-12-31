//! The socket calls. A SOCKET is the kernel's socket number. sockaddr is
//! 4.3BSD's (a 16-bit family), as Windows'; fd_set is {u_int fd_count;
//! SOCKET fd_array[]}; ioctlsocket's FIONBIO and FIONREAD share their low
//! 16 bits with BSD's, which is all tcpipcore looks at.

use alloc::vec::Vec;
use core::ptr::null_mut;

use tcpipcore::sock::{self, Abi};

use crate::*;

pub const ABI: Abi = Abi::V40;

const SOL_SOCKET: i32 = 0xffff;
const SO_LINGER: i32 = 0x80;
const SO_SNDTIMEO: i32 = 0x1005;
const SO_RCVTIMEO: i32 = 0x1006;
const SO_DONTLINGER: i32 = !0x80;
const SO_EXCLUSIVEADDRUSE: i32 = !0x4;
const SO_UPDATE_ACCEPT_CONTEXT: i32 = 0x700b;
const SO_UPDATE_CONNECT_CONTEXT: i32 = 0x7010;
const SO_CONNECT_TIME: i32 = 0x700c;
const SO_MAX_MSG_SIZE: i32 = 0x2003;

fn s32(s: u32) -> i32 {
    s as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn socket(af: i32, ty: i32, proto: i32) -> usize {
    if af == crate::unix::AF_UNIX {
        let s = crate::unix::socket(ty, proto);
        return if s < 0 { handle(INVALID_SOCKET) } else { s as usize };
    }
    let s = ret(sock::socket(af, ty, proto));
    if s < 0 { handle(INVALID_SOCKET) } else { s as usize }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn bind(s: u32, addr: *const u8, len: i32) -> i32 {
    if crate::unix::is(s) {
        return unsafe { crate::unix::bind(s, addr, len) };
    }
    ret(unsafe { sock::bind(s32(s), addr, len) })
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn connect(s: u32, addr: *const u8, len: i32) -> i32 {
    let unix;
    let (addr, len) = if crate::unix::is(s) {
        match unsafe { crate::unix::target(s, addr, len) } {
            Ok(a) => {
                unix = a;
                (unix.as_ptr(), 16)
            }
            Err(e) => return fail(e),
        }
    } else {
        (addr, len)
    };
    let r = ret(unsafe { sock::connect(s32(s), addr, len) });
    if r < 0 && WSAGetLastError() == WSAEINPROGRESS {
        // A non-blocking connect: FD_CONNECT when it is done. (Windows'
        // error for it is not the one of BSD's sockets.)
        set_error(WSAEWOULDBLOCK);
        crate::events::connecting(s);
    } else if r == 0 {
        // Done at once (this machine): a watcher is told all the same.
        crate::events::connected(s);
        // On Windows a non-blocking stream never says so (Chromium's
        // network process ends if it does): the program waits for
        // FD_CONNECT or select, and has it at once.
        if !crate::unix::is(s) && stream(s) && sock::nonblocking(s32(s)) {
            return fail(WSAEWOULDBLOCK);
        }
    }
    r
}

/// Whether a socket is a stream (SO_TYPE 1).
fn stream(s: u32) -> bool {
    let (mut t, mut n) = (0i32, 4);
    (unsafe { sock::getsockopt(s32(s), SOL_SOCKET, 0x1008, &mut t as *mut i32 as *mut u8, &mut n) }) == 0 && t == 1
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn listen(s: u32, backlog: i32) -> i32 {
    let r = ret(sock::listen(s32(s), backlog));
    if r == 0 {
        crate::events::listening(s);
    }
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn accept(s: u32, addr: *mut u8, len: *mut i32) -> usize {
    let local = crate::unix::is(s);
    let r = if local {
        ret(unsafe { sock::accept(ABI, s32(s), null_mut(), null_mut()) })
    } else {
        ret(unsafe { sock::accept(ABI, s32(s), addr, len) })
    };
    crate::events::rearm(s, crate::events::FD_ACCEPT);
    if r < 0 {
        return handle(INVALID_SOCKET);
    }
    if local {
        unsafe { crate::unix::accepted(s, r as u32, addr, len) };
    }
    // A socket accepted from one with WSAAsyncSelect has the same.
    crate::events::inherit(s, r as u32);
    r as usize
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn closesocket(s: u32) -> i32 {
    if crate::dup::close(s) {
        return 0;
    }
    crate::ovl::closing(s);
    crate::events::forget(s);
    crate::unix::forget(s);
    ret(sock::soclose(s32(s)))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn shutdown(s: u32, how: i32) -> i32 {
    ret(sock::shutdown(s32(s), how))
}

/// A call that waits up to the socket's SO_RCVTIMEO or SO_SNDTIMEO
/// (`opt`): the kernel says EWOULDBLOCK when the time is over, as BSD
/// does, Windows WSAETIMEDOUT. (A non-blocking socket's says it at once.)
fn timed(s: u32, opt: i32, f: impl FnOnce() -> i32) -> i32 {
    let start = crate::afd::now();
    let r = f();
    if r < 0 && WSAGetLastError() == WSAEWOULDBLOCK {
        let waited = crate::afd::now().wrapping_sub(start);
        let mut t = [0u32; 2];
        let mut n = 8;
        let asked = unsafe { sock::getsockopt(s32(s), SOL_SOCKET, opt, t.as_mut_ptr() as *mut u8, &mut n) } >= 0;
        let ms = t[0].saturating_mul(1000).saturating_add(t[1] / 1000);
        // (Clock ticks may take some of it away.)
        let over = asked && ms > 0 && waited > 0 && waited.saturating_add(40) >= ms;
        return fail(if over { WSAETIMEDOUT } else { WSAEWOULDBLOCK });
    }
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn send(s: u32, buf: *const u8, len: i32, flags: i32) -> i32 {
    let r = timed(s, SO_SNDTIMEO, || ret(unsafe { sock::send(ABI, s32(s), buf, len, flags & 3) }));
    if r < 0 && WSAGetLastError() == WSAEWOULDBLOCK {
        crate::events::rearm(s, crate::events::FD_WRITE);
    }
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn sendto(s: u32, buf: *const u8, len: i32, flags: i32, to: *const u8, tolen: i32) -> i32 {
    let r = if to.is_null() {
        unsafe { sock::send(ABI, s32(s), buf, len, flags & 3) }
    } else {
        unsafe { sock::sendto(ABI, s32(s), buf, len, flags & 3, to, tolen) }
    };
    let r = ret(r);
    if r < 0 && WSAGetLastError() == WSAEWOULDBLOCK {
        crate::events::rearm(s, crate::events::FD_WRITE);
    }
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn recv(s: u32, buf: *mut u8, len: i32, flags: i32) -> i32 {
    let r = timed(s, SO_RCVTIMEO, || ret(unsafe { sock::recvfrom(ABI, s32(s), buf, len, flags & 3, null_mut(), null_mut()) }));
    crate::events::rearm(s, crate::events::FD_READ | crate::events::FD_OOB);
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn recvfrom(s: u32, buf: *mut u8, len: i32, flags: i32, from: *mut u8, fromlen: *mut i32) -> i32 {
    let r = timed(s, SO_RCVTIMEO, || ret(unsafe { sock::recvfrom(ABI, s32(s), buf, len, flags & 3, from, fromlen) }));
    crate::events::rearm(s, crate::events::FD_READ | crate::events::FD_OOB);
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn getpeername(s: u32, addr: *mut u8, len: *mut i32) -> i32 {
    if crate::unix::is(s) {
        return unsafe { crate::unix::name(s, true, addr, len) };
    }
    ret(unsafe { sock::getname(ABI, s32(s), true, addr, len) })
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn getsockname(s: u32, addr: *mut u8, len: *mut i32) -> i32 {
    if crate::unix::is(s) {
        return unsafe { crate::unix::name(s, false, addr, len) };
    }
    ret(unsafe { sock::getname(ABI, s32(s), false, addr, len) })
}

/// setsockopt: Windows' linger is two shorts (BSD's two ints);
/// SO_DONTLINGER is SO_LINGER off; options of Windows' own that change
/// nothing here succeed.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn setsockopt(s: u32, level: i32, opt: i32, val: *const u8, len: i32) -> i32 {
    if level == SOL_SOCKET {
        match opt {
            SO_LINGER => {
                if val.is_null() || len < 4 {
                    return fail(WSAEFAULT);
                }
                let (on, secs) = (rd16(val as usize, 0) as i32, rd16(val as usize, 2) as i32);
                let l = [on, secs];
                return ret(unsafe { sock::setsockopt(s32(s), level, SO_LINGER, l.as_ptr() as *const u8, 8) });
            }
            SO_DONTLINGER => {
                let off = if val.is_null() || len < 1 { 0 } else { (unsafe { *val } != 0) as i32 };
                let l = [1 - off, 0];
                return ret(unsafe { sock::setsockopt(s32(s), level, SO_LINGER, l.as_ptr() as *const u8, 8) });
            }
            // Milliseconds in a DWORD here, a struct timeval below.
            SO_SNDTIMEO | SO_RCVTIMEO => {
                if val.is_null() || len < 4 {
                    return fail(WSAEFAULT);
                }
                let ms = rd32(val as usize, 0);
                let t = [ms / 1000, ms % 1000 * 1000];
                return ret(unsafe { sock::setsockopt(s32(s), level, opt, t.as_ptr() as *const u8, 8) });
            }
            SO_EXCLUSIVEADDRUSE | SO_UPDATE_ACCEPT_CONTEXT | SO_UPDATE_CONNECT_CONTEXT => return 0,
            _ => {}
        }
    }
    // A BOOL option may come as one byte: as an int.
    if len > 0 && len < 4 && !val.is_null() {
        let v = [unsafe { *val } as i32];
        return ret(unsafe { sock::setsockopt(s32(s), level, opt, v.as_ptr() as *const u8, 4) });
    }
    ret(unsafe { sock::setsockopt(s32(s), level, opt, val, len) })
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn getsockopt(s: u32, level: i32, opt: i32, val: *mut u8, len: *mut i32) -> i32 {
    if val.is_null() || len.is_null() {
        return fail(WSAEFAULT);
    }
    if level == SOL_SOCKET {
        match opt {
            SO_LINGER | SO_DONTLINGER => {
                let mut l = [0i32; 2];
                let mut n = 8;
                let r = ret(unsafe { sock::getsockopt(s32(s), level, SO_LINGER, l.as_mut_ptr() as *mut u8, &mut n) });
                if r < 0 {
                    return r;
                }
                if opt == SO_LINGER {
                    if unsafe { *len } < 4 {
                        return fail(WSAEFAULT);
                    }
                    wr16(val as usize, 0, (l[0] != 0) as u16);
                    wr16(val as usize, 2, l[1] as u16);
                    unsafe { *len = 4 };
                } else {
                    wr32(val as usize, 0, (l[0] == 0) as u32);
                    unsafe { *len = 4 };
                }
                return 0;
            }
            SO_SNDTIMEO | SO_RCVTIMEO => {
                if unsafe { *len } < 4 {
                    return fail(WSAEFAULT);
                }
                let mut t = [0u32; 2];
                let mut n = 8;
                let r = ret(unsafe { sock::getsockopt(s32(s), level, opt, t.as_mut_ptr() as *mut u8, &mut n) });
                if r < 0 {
                    return r;
                }
                wr32(val as usize, 0, t[0].saturating_mul(1000).saturating_add(t[1] / 1000));
                unsafe { *len = 4 };
                return 0;
            }
            SO_CONNECT_TIME => {
                wr32(val as usize, 0, u32::MAX);
                unsafe { *len = 4 };
                return 0;
            }
            SO_MAX_MSG_SIZE => {
                wr32(val as usize, 0, 65507);
                unsafe { *len = 4 };
                return 0;
            }
            _ => {}
        }
    }
    ret(unsafe { sock::getsockopt(s32(s), level, opt, val, len) })
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ioctlsocket(s: u32, cmd: u32, arg: *mut u32) -> i32 {
    if arg.is_null() {
        return fail(WSAEFAULT);
    }
    ret(unsafe { sock::ioctl(ABI, s32(s), cmd, arg as *mut u8) })
}

// ---- select ----

fn read_set(p: *const u8) -> Vec<i32> {
    if p.is_null() {
        return Vec::new();
    }
    let n = rd32(p as usize, 0).min(4096) as usize;
    (0..n).map(|i| rd32(p as usize, W + W * i) as i32).collect()
}

fn write_set(p: *mut u8, l: &[i32]) {
    if p.is_null() {
        return;
    }
    wr32(p as usize, 0, l.len() as u32);
    for (i, s) in l.iter().enumerate() {
        wrw(p as usize, W + W * i, *s as usize);
    }
}

/// select(nfds (ignored), readfds, writefds, exceptfds, timeout): the
/// sets become the sockets ready.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn select(_nfds: i32, rd: *mut u8, wr: *mut u8, ex: *mut u8, tv: *const i32) -> i32 {
    let lists = [read_set(rd), read_set(wr), read_set(ex)];
    if lists.iter().all(|l| l.is_empty()) {
        // Windows' select is not a sleep: no sockets at all is an error.
        return fail(WSAEINVAL);
    }
    let ms = if tv.is_null() {
        -1
    } else {
        let (sec, usec) = unsafe { (*tv, *tv.add(1)) };
        (sec.max(0) as i64 * 1000 + (usec.max(0) as i64 + 999) / 1000).min(i32::MAX as i64) as i32
    };
    let mut all: Vec<i32> = lists.iter().flatten().copied().collect();
    let (nr, nw, ne) = (lists[0].len() as i32, lists[1].len() as i32, lists[2].len() as i32);
    let n = ret(unsafe { sock::os2_select(all.as_mut_ptr(), nr, nw, ne, ms) });
    if n < 0 {
        return n;
    }
    let mut at = 0;
    let mut total = 0;
    for (p, l) in [rd, wr, ex].into_iter().zip(lists.iter()) {
        let k = l.len();
        let ready: Vec<i32> = all[at..at + k].iter().copied().filter(|&s| s != -1).collect();
        total += ready.len() as i32;
        write_set(p, &ready);
        at += k;
    }
    total
}

/// WSAPoll(WSAPOLLFD list, count, ms): SOCKET, the events wanted and, set
/// here, those found; a negative socket is passed over.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WSAPoll(list: *mut u8, n: u32, ms: i32) -> i32 {
    use crate::afd::{self, Item};
    const RDNORM: u16 = 0x100;
    const RDBAND: u16 = 0x200;
    const WRNORM: u16 = 0x10;
    if list.is_null() || n == 0 {
        return fail(WSAEINVAL);
    }
    let size = 2 * crate::W;
    let at = |i: usize| unsafe { list.add(i * size) };
    let events = |i: usize| unsafe { at(i).add(crate::W).cast::<u16>() };
    let mut which = Vec::new();
    let mut items = Vec::new();
    for i in 0..n as usize {
        let s = unsafe { at(i).cast::<isize>().read_unaligned() };
        unsafe { events(i).add(1).write_unaligned(0) };
        if s < 0 {
            continue;
        }
        let e = unsafe { events(i).read_unaligned() };
        let want = if e & (RDNORM | RDBAND) != 0 { afd::POLL_IN } else { 0 } | if e & WRNORM != 0 { afd::POLL_OUT } else { 0 };
        which.push(i);
        items.push(Item::new(s as u32, want));
    }
    if !afd::poll(&mut items, ms) {
        return fail(WSAEINVAL);
    }
    let mut ready = 0;
    for (&i, it) in which.iter().zip(&items) {
        let e = unsafe { events(i).read_unaligned() };
        let mut r = 0;
        if it.got & afd::POLL_IN != 0 {
            r |= e & RDNORM;
        }
        if it.got & afd::POLL_OUT != 0 {
            r |= e & WRNORM;
        }
        // POLLHUP, POLLNVAL.
        r |= if it.got & afd::POLL_CLOSED != 0 { 2 } else { 0 } | if it.got & afd::POLL_INVALID != 0 { 4 } else { 0 };
        unsafe { events(i).add(1).write_unaligned(r) };
        ready += (r != 0) as i32;
    }
    ready
}

/// WSALookupServiceBegin: there are no name services to look through.
#[unsafe(no_mangle)]
pub extern "stdcall" fn WSALookupServiceBeginW(_query: usize, _flags: u32, _h: usize) -> i32 {
    // WSASERVICE_NOT_FOUND.
    fail(10108)
}

/// __WSAFDIsSet(s, set): the FD_ISSET macro's function.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn __WSAFDIsSet(s: u32, set: *const u8) -> i32 {
    read_set(set).contains(&(s as i32)) as i32
}

// ---- Byte order ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn htonl(v: u32) -> u32 {
    v.swap_bytes()
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ntohl(v: u32) -> u32 {
    v.swap_bytes()
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn htons(v: u32) -> u32 {
    (v as u16).swap_bytes() as u32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn ntohs(v: u32) -> u32 {
    (v as u16).swap_bytes() as u32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn inet_addr(s: *const u8) -> u32 {
    if s.is_null() {
        return u32::MAX;
    }
    unsafe { tcpipcore::inet::inet_addr(s) }
}

/// inet_ntoa(struct in_addr): the address in the thread's buffer.
#[unsafe(no_mangle)]
pub extern "stdcall" fn inet_ntoa(a: u32) -> *const u8 {
    tcpipcore::inet::inet_ntoa(a)
}

/// MSWSOCK's TransmitFile(socket, file, bytes, per send, overlapped,
/// buffers, flags): the head buffer, the file (from the overlapped's
/// offset, else the file's position; `bytes` 0: to its end), the tail,
/// sent here before it returns (an overlapped call is done at once).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn TransmitFile(s: u32, file: u32, bytes: u32, _per_send: u32, ov: usize, bufs: usize, _flags: u32) -> i32 {
    let send_all = |p: *const u8, n: u32| -> bool {
        let mut off = 0u32;
        while off < n {
            let r = unsafe { send(s, p.add(off as usize), (n - off) as i32, 0) };
            if r <= 0 {
                return false;
            }
            off += r as u32;
        }
        true
    };
    let (head, head_n, tail, tail_n) = if bufs == 0 {
        (0, 0, 0, 0)
    } else {
        (rdw(bufs, 0), rd32(bufs, W), rdw(bufs, 2 * W), rd32(bufs, 3 * W))
    };
    if head != 0 && !send_all(head as *const u8, head_n) {
        return 0;
    }
    let mut total = head_n;
    if file != 0 {
        let mut pos = if ov == 0 { None } else { Some(rd32(ov, 2 * W) as u64 | (rd32(ov, 2 * W + 4) as u64) << 32) };
        let mut left = if bytes == 0 { u32::MAX } else { bytes };
        let mut buf = alloc::vec![0u8; 65536];
        while left > 0 {
            let want = left.min(buf.len() as u32);
            let mut got = 0u32;
            // A positioned read: an OVERLAPPED of our own with the offset.
            let mut o = [0usize; at(5, 4)];
            let oa = o.as_mut_ptr() as usize;
            let op = match pos {
                Some(p) => {
                    wr32(oa, 2 * W, p as u32);
                    wr32(oa, 2 * W + 4, (p >> 32) as u32);
                    oa
                }
                None => 0,
            };
            if unsafe { crate::ReadFile(file, buf.as_mut_ptr(), want, &mut got, op) } == 0 || got == 0 {
                break;
            }
            if !send_all(buf.as_ptr(), got) {
                return 0;
            }
            total = total.wrapping_add(got);
            left = if bytes == 0 { left } else { left - got };
            pos = pos.map(|p| p + got as u64);
        }
    }
    if tail != 0 && !send_all(tail as *const u8, tail_n) {
        return 0;
    }
    total = total.wrapping_add(tail_n);
    crate::ovl::at_once(s, ov, total);
    1
}
