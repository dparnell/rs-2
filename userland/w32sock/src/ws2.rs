//! Winsock 2's WSA* calls: sockets made with WSASocket, scatter/gather
//! sends and receives (WSABUF {len, buf}; with an OVERLAPPED they are
//! ovl.rs's), events (Windows' manual-reset events), the
//! WSAHton*/Ntoh* calls, addresses as strings, and the WSAIoctl codes
//! programs probe.

use crate::api;
use crate::*;

const WSA_INVALID_EVENT: usize = 0;
const SIO_GET_EXTENSION_FUNCTION_POINTER: u32 = 0xc800_0006;

#[unsafe(no_mangle)]
pub extern "stdcall" fn WSASocketA(af: i32, ty: i32, proto: i32, info: usize, _g: u32, _flags: u32) -> usize {
    if let Some(s) = crate::dup::socket(info) {
        return s;
    }
    api::socket(af, ty, proto)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WSASocketW(af: i32, ty: i32, proto: i32, info: usize, _g: u32, _flags: u32) -> usize {
    if let Some(s) = crate::dup::socket(info) {
        return s;
    }
    api::socket(af, ty, proto)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WSAConnect(s: u32, addr: *const u8, len: i32, _caller: usize, _callee: usize, _sqos: usize, _gqos: usize) -> i32 {
    unsafe { api::connect(s, addr, len) }
}

/// WSAAccept(s, addr, len, condition, data): the condition function is
/// not asked (every connection is accepted).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WSAAccept(s: u32, addr: *mut u8, len: *mut i32, _cond: usize, _data: usize) -> usize {
    unsafe { api::accept(s, addr, len) }
}

/// WSASend(s, bufs, count, sent, flags, overlapped, completion).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WSASend(s: u32, bufs: usize, count: u32, sent: *mut u32, flags: u32, ov: usize, cr: usize) -> i32 {
    unsafe { WSASendTo(s, bufs, count, sent, flags, core::ptr::null(), 0, ov, cr) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WSASendTo(s: u32, bufs: usize, count: u32, sent: *mut u32, flags: u32, to: *const u8, tolen: i32, ov: usize, cr: usize) -> i32 {
    if ov != 0 {
        let to = (!to.is_null() && tolen >= 16).then(|| unsafe { (to as *const [u8; 16]).read_unaligned() });
        // (A connected socket's datagram: likewise in one piece.)
        return ovl::submit(s, ovl::What::Send { bufs: ovl::buffers(bufs, count), flags, to }, ov, cr, sent);
    }
    let list = ovl::buffers(bufs, count);
    if ovl::small(&list) {
        let all = ovl::gather(&list);
        let r = unsafe { api::sendto(s, all.as_ptr(), all.len() as i32, flags as i32, to, tolen) };
        if r >= 0 && !sent.is_null() {
            unsafe { *sent = r as u32 };
        }
        return r.min(0);
    }
    let mut total = 0u32;
    for (buf, len) in list {
        let len = len as u32;
        if len == 0 && count > 1 {
            continue;
        }
        let r = unsafe { api::sendto(s, buf as *const u8, len as i32, flags as i32, to, tolen) };
        if r < 0 {
            if total > 0 {
                break;
            }
            return SOCKET_ERROR;
        }
        total += r as u32;
        if (r as u32) < len {
            break;
        }
    }
    if !sent.is_null() {
        unsafe { *sent = total };
    }
    0
}

/// WSARecv(s, bufs, count, received, flags (in/out), overlapped,
/// completion): one receive into the first buffer with room, as a
/// stream gives what it has.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WSARecv(s: u32, bufs: usize, count: u32, got: *mut u32, flags: *mut u32, ov: usize, cr: usize) -> i32 {
    unsafe { WSARecvFrom(s, bufs, count, got, flags, core::ptr::null_mut(), core::ptr::null_mut(), ov, cr) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WSARecvFrom(s: u32, bufs: usize, count: u32, got: *mut u32, flags: *mut u32, from: *mut u8, fromlen: *mut i32, ov: usize, cr: usize) -> i32 {
    if ov != 0 {
        let fl = if flags.is_null() { 0 } else { unsafe { flags.replace(0) } };
        return ovl::submit(s, ovl::What::Recv { bufs: ovl::buffers(bufs, count), flags: fl, from: from as usize, fromlen: fromlen as usize }, ov, cr, got);
    }
    let fl = if flags.is_null() { 0 } else { (unsafe { *flags }) as i32 };
    let mut total = 0u32;
    for i in 0..count as usize {
        let (len, buf) = (rd32(bufs, 2 * W * i), rdw(bufs, 2 * W * i + W));
        if len == 0 {
            continue;
        }
        let r = unsafe { api::recvfrom(s, buf as *mut u8, len as i32, fl, if total == 0 { from } else { core::ptr::null_mut() }, if total == 0 { fromlen } else { core::ptr::null_mut() }) };
        if r < 0 {
            if total > 0 {
                break;
            }
            return SOCKET_ERROR;
        }
        total += r as u32;
        // Only what is there: no second receive to wait on.
        break;
    }
    if !got.is_null() {
        unsafe { *got = total };
    }
    if !flags.is_null() {
        unsafe { *flags = 0 };
    }
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WSARecvDisconnect(s: u32, _data: usize) -> i32 {
    api::shutdown(s, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WSASendDisconnect(s: u32, _data: usize) -> i32 {
    api::shutdown(s, 1)
}

// ---- Events ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn WSACreateEvent() -> usize {
    let h = unsafe { CreateEventW(0, 1, 0, 0) };
    if h == 0 {
        set_error(WSAENOBUFS);
        return WSA_INVALID_EVENT;
    }
    handle(h)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WSACloseEvent(h: u32) -> i32 {
    (unsafe { CloseHandle(h) } != 0) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WSASetEvent(h: u32) -> i32 {
    (unsafe { SetEvent(h) } != 0) as i32
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WSAResetEvent(h: u32) -> i32 {
    (unsafe { ResetEvent(h) } != 0) as i32
}

/// WSAWaitForMultipleEvents: WaitForMultipleObjectsEx (the WSA_WAIT_*
/// values are WAIT_*'s).
#[unsafe(no_mangle)]
pub extern "stdcall" fn WSAWaitForMultipleEvents(n: u32, events: *const usize, all: i32, ms: u32, alertable: i32) -> u32 {
    unsafe { WaitForMultipleObjectsEx(n, events, all, ms, alertable) }
}

// ---- Byte order, the Winsock 2 way ----

#[unsafe(no_mangle)]
pub extern "stdcall" fn WSAHtonl(_s: u32, v: u32, out: *mut u32) -> i32 {
    if out.is_null() {
        return fail(WSAEFAULT);
    }
    unsafe { *out = v.swap_bytes() };
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WSANtohl(_s: u32, v: u32, out: *mut u32) -> i32 {
    WSAHtonl(_s, v, out)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WSAHtons(_s: u32, v: u32, out: *mut u16) -> i32 {
    if out.is_null() {
        return fail(WSAEFAULT);
    }
    unsafe { *out = (v as u16).swap_bytes() };
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WSANtohs(_s: u32, v: u32, out: *mut u16) -> i32 {
    WSAHtons(_s, v, out)
}

// ---- WSAIoctl ----

/// WSAIoctl(s, code, in, inlen, out, outlen, returned, overlapped,
/// completion): FIONBIO, FIONREAD and SIOCATMARK as ioctlsocket; the
/// extension functions (AcceptEx...) are ovl.rs's.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WSAIoctl(s: u32, code: u32, inb: *mut u8, inlen: u32, outb: *mut u8, outlen: u32, returned: *mut u32, ov: usize, _cr: usize) -> i32 {
    if code == SIO_GET_EXTENSION_FUNCTION_POINTER {
        if inb.is_null() || inlen < 16 || outb.is_null() || (outlen as usize) < W {
            return fail(WSAEFAULT);
        }
        let Some(f) = ovl::extension(inb as usize) else { return fail(WSAEINVAL) };
        unsafe {
            (outb as *mut usize).write_unaligned(f);
            if !returned.is_null() {
                *returned = W as u32;
            }
        }
        ovl::at_once(s, ov, W as u32);
        return 0;
    }
    // SIO_BASE_SOCKET, SIO_BSP_HANDLE_SELECT, _POLL: no provider is in
    // between.
    if matches!(code, 0x4800_0022 | 0x4800_001c | 0x4800_001d) {
        if outb.is_null() || (outlen as usize) < crate::W {
            return fail(WSAEFAULT);
        }
        unsafe {
            (outb as *mut usize).write_unaligned(s as usize);
            if !returned.is_null() {
                *returned = crate::W as u32;
            }
        }
        return 0;
    }
    let mut v: u32 = if !inb.is_null() && inlen >= 4 { rd32(inb as usize, 0) } else { 0 };
    let r = unsafe { api::ioctlsocket(s, code, &mut v) };
    if r < 0 {
        return r;
    }
    if !outb.is_null() && outlen >= 4 {
        wr32(outb as usize, 0, v);
        if !returned.is_null() {
            unsafe { *returned = 4 };
        }
    } else if !returned.is_null() {
        unsafe { *returned = 0 };
    }
    ovl::at_once(s, ov, 0);
    0
}

// ---- Addresses as strings ----

/// "a.b.c.d[:port]" of a sockaddr_in.
fn addr_text(sa: usize) -> Option<alloc::vec::Vec<u8>> {
    if sa == 0 || rd16(sa, 0) != 2 {
        return None;
    }
    let mut a = [0u8; 4];
    unsafe { core::ptr::copy_nonoverlapping((sa + 4) as *const u8, a.as_mut_ptr(), 4) };
    let mut s = tcpipcore::inet::ntoa_vec(a);
    let port = u16::from_be(rd16(sa, 2));
    if port != 0 {
        s.extend_from_slice(alloc::format!(":{port}").as_bytes());
    }
    Some(s)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WSAAddressToStringA(sa: usize, _len: u32, _info: usize, out: *mut u8, outlen: *mut u32) -> i32 {
    let Some(s) = addr_text(sa) else { return fail(WSAEINVAL) };
    if outlen.is_null() {
        return fail(WSAEFAULT);
    }
    let need = s.len() as u32 + 1;
    if out.is_null() || unsafe { *outlen } < need {
        unsafe { *outlen = need };
        return fail(WSAEFAULT);
    }
    unsafe {
        core::ptr::copy_nonoverlapping(s.as_ptr(), out, s.len());
        *out.add(s.len()) = 0;
        *outlen = need;
    }
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WSAAddressToStringW(sa: usize, _len: u32, _info: usize, out: *mut u16, outlen: *mut u32) -> i32 {
    let Some(s) = addr_text(sa) else { return fail(WSAEINVAL) };
    if outlen.is_null() {
        return fail(WSAEFAULT);
    }
    let need = s.len() as u32 + 1;
    if out.is_null() || unsafe { *outlen } < need {
        unsafe { *outlen = need };
        return fail(WSAEFAULT);
    }
    unsafe {
        for (i, c) in s.iter().enumerate() {
            out.add(i).write_unaligned(*c as u16);
        }
        out.add(s.len()).write_unaligned(0);
        *outlen = need;
    }
    0
}

/// "a.b.c.d[:port]" to a sockaddr_in.
fn string_addr(s: &[u8], sa: usize, len: *mut i32) -> i32 {
    if sa == 0 || len.is_null() || unsafe { *len } < 16 {
        if !len.is_null() {
            unsafe { *len = 16 };
        }
        return fail(WSAEFAULT);
    }
    let (host, port) = match s.iter().position(|&c| c == b':') {
        Some(i) => (&s[..i], core::str::from_utf8(&s[i + 1..]).ok().and_then(|p| p.parse::<u16>().ok())),
        None => (s, Some(0)),
    };
    let (Some(a), Some(port)) = (tcpipcore::inet::aton(host), port) else { return fail(WSAEINVAL) };
    unsafe { core::ptr::write_bytes(sa as *mut u8, 0, 16) };
    wr16(sa, 0, 2);
    wr16(sa, 2, port.to_be());
    unsafe { core::ptr::copy_nonoverlapping(a.as_ptr(), (sa + 4) as *mut u8, 4) };
    unsafe { *len = 16 };
    0
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WSAStringToAddressA(s: *const u8, family: i32, _info: usize, sa: usize, len: *mut i32) -> i32 {
    if family != 2 {
        return fail(10047); // WSAEAFNOSUPPORT
    }
    string_addr(unsafe { cstr(s) }, sa, len)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WSAStringToAddressW(s: *const u16, family: i32, _info: usize, sa: usize, len: *mut i32) -> i32 {
    if family != 2 {
        return fail(10047);
    }
    let w = wstr(s);
    let b: alloc::vec::Vec<u8> = w.iter().map(|&c| if c < 0x80 { c as u8 } else { b'?' }).collect();
    string_addr(&b, sa, len)
}

/// WSARecvEx (WSOCK32's): recv, its flags out (no partial messages).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WSARecvEx(s: u32, buf: *mut u8, len: i32, flags: *mut i32) -> i32 {
    let fl = if flags.is_null() { 0 } else { unsafe { *flags } };
    let r = unsafe { api::recv(s, buf, len, fl) };
    if !flags.is_null() {
        unsafe { *flags = 0 };
    }
    r
}

// ---- inet_pton and inet_ntop ----

/// The address's bytes; None: not one of `family`'s.
fn parse_addr(family: i32, s: &[u8]) -> Option<Option<alloc::vec::Vec<u8>>> {
    let t = core::str::from_utf8(s).unwrap_or("");
    match family {
        2 => Some(t.parse::<core::net::Ipv4Addr>().ok().map(|a| a.octets().to_vec())),
        23 => Some(t.parse::<core::net::Ipv6Addr>().ok().map(|a| a.octets().to_vec())),
        _ => None,
    }
}

fn pton(family: i32, s: &[u8], out: *mut u8) -> i32 {
    match parse_addr(family, s) {
        None => fail(10047), // WSAEAFNOSUPPORT
        Some(None) => 0,
        Some(Some(b)) => {
            unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), out, b.len()) };
            1
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn inet_pton(family: i32, s: *const u8, out: *mut u8) -> i32 {
    pton(family, unsafe { cstr(s) }, out)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn InetPtonW(family: i32, s: *const u16, out: *mut u8) -> i32 {
    let b: alloc::vec::Vec<u8> = wstr(s).iter().map(|&c| if c < 128 { c as u8 } else { b'?' }).collect();
    pton(family, &b, out)
}

fn ntop(family: i32, a: *const u8, size: usize) -> Option<alloc::string::String> {
    let t = unsafe {
        match family {
            2 => alloc::format!("{}", core::net::Ipv4Addr::from((a as *const [u8; 4]).read())),
            23 => alloc::format!("{}", core::net::Ipv6Addr::from((a as *const [u8; 16]).read())),
            _ => {
                fail(10047);
                return None;
            }
        }
    };
    if t.len() >= size {
        fail(WSAEINVAL);
        return None;
    }
    Some(t)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn inet_ntop(family: i32, a: *const u8, out: *mut u8, size: usize) -> *mut u8 {
    let Some(t) = ntop(family, a, size) else { return core::ptr::null_mut() };
    unsafe {
        core::ptr::copy_nonoverlapping(t.as_ptr(), out, t.len());
        *out.add(t.len()) = 0;
    }
    out
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn InetNtopW(family: i32, a: *const u8, out: *mut u16, size: usize) -> *mut u16 {
    let Some(t) = ntop(family, a, size) else { return core::ptr::null_mut() };
    for (i, c) in t.bytes().chain([0]).enumerate() {
        unsafe { *out.add(i) = c as u16 };
    }
    out
}
