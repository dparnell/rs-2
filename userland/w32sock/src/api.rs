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
pub extern "stdcall" fn socket(af: i32, ty: i32, proto: i32) -> u32 {
    let s = ret(sock::socket(af, ty, proto));
    if s < 0 { INVALID_SOCKET } else { s as u32 }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn bind(s: u32, addr: *const u8, len: i32) -> i32 {
    ret(unsafe { sock::bind(s32(s), addr, len) })
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn connect(s: u32, addr: *const u8, len: i32) -> i32 {
    let r = ret(unsafe { sock::connect(s32(s), addr, len) });
    if r < 0 && WSAGetLastError() == WSAEWOULDBLOCK {
        // A non-blocking connect: FD_CONNECT when it is done.
        crate::events::connecting(s);
    }
    r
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
pub unsafe extern "stdcall" fn accept(s: u32, addr: *mut u8, len: *mut i32) -> u32 {
    let r = ret(unsafe { sock::accept(ABI, s32(s), addr, len) });
    crate::events::rearm(s, crate::events::FD_ACCEPT);
    if r < 0 {
        return INVALID_SOCKET;
    }
    // A socket accepted from one with WSAAsyncSelect has the same.
    crate::events::inherit(s, r as u32);
    r as u32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn closesocket(s: u32) -> i32 {
    crate::events::forget(s);
    ret(sock::soclose(s32(s)))
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn shutdown(s: u32, how: i32) -> i32 {
    ret(sock::shutdown(s32(s), how))
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn send(s: u32, buf: *const u8, len: i32, flags: i32) -> i32 {
    let r = ret(unsafe { sock::send(ABI, s32(s), buf, len, flags & 3) });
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
    let r = ret(unsafe { sock::recvfrom(ABI, s32(s), buf, len, flags & 3, null_mut(), null_mut()) });
    crate::events::rearm(s, crate::events::FD_READ | crate::events::FD_OOB);
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn recvfrom(s: u32, buf: *mut u8, len: i32, flags: i32, from: *mut u8, fromlen: *mut i32) -> i32 {
    let r = ret(unsafe { sock::recvfrom(ABI, s32(s), buf, len, flags & 3, from, fromlen) });
    crate::events::rearm(s, crate::events::FD_READ | crate::events::FD_OOB);
    r
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn getpeername(s: u32, addr: *mut u8, len: *mut i32) -> i32 {
    ret(unsafe { sock::getname(ABI, s32(s), true, addr, len) })
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn getsockname(s: u32, addr: *mut u8, len: *mut i32) -> i32 {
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
                let (on, secs) = (rd16(val as u32, 0) as i32, rd16(val as u32, 2) as i32);
                let l = [on, secs];
                return ret(unsafe { sock::setsockopt(s32(s), level, SO_LINGER, l.as_ptr() as *const u8, 8) });
            }
            SO_DONTLINGER => {
                let off = if val.is_null() || len < 1 { 0 } else { (unsafe { *val } != 0) as i32 };
                let l = [1 - off, 0];
                return ret(unsafe { sock::setsockopt(s32(s), level, SO_LINGER, l.as_ptr() as *const u8, 8) });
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
                    wr16(val as u32, 0, (l[0] != 0) as u16);
                    wr16(val as u32, 2, l[1] as u16);
                    unsafe { *len = 4 };
                } else {
                    wr32(val as u32, 0, (l[0] == 0) as u32);
                    unsafe { *len = 4 };
                }
                return 0;
            }
            SO_CONNECT_TIME => {
                wr32(val as u32, 0, u32::MAX);
                unsafe { *len = 4 };
                return 0;
            }
            SO_MAX_MSG_SIZE => {
                wr32(val as u32, 0, 65507);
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
    let n = rd32(p as u32, 0).min(4096);
    (0..n).map(|i| rd32(p as u32, 4 + 4 * i) as i32).collect()
}

fn write_set(p: *mut u8, l: &[i32]) {
    if p.is_null() {
        return;
    }
    wr32(p as u32, 0, l.len() as u32);
    for (i, s) in l.iter().enumerate() {
        wr32(p as u32, 4 + 4 * i as u32, *s as u32);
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
