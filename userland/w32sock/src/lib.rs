//! W32SOCK.DLL: Winsock of rs2's Win32 layer (docs/WIN32.md): WSOCK32
//! (Winsock 1.1) and WS2_32 (Winsock 2.2) are this DLL, over rs2's TCP/IP
//! sockets (the `tcpipcore` crate behind TCPIP32 and SO32DLL; the
//! sockets themselves are the kernel's, docs/NETWORK.md).
//!
//! Winsock is BSD sockets with Windows' names, so most calls go straight
//! through:
//!
//! - api.rs: the socket calls, their sockaddr (4.3BSD's layout, as
//!   Windows'), fd_set (a count and an array of sockets) and options;
//! - db.rs: the network database (hostent, servent and protoent in
//!   Windows' layout, with shorts where BSD has ints), getaddrinfo, and
//!   WSAAsyncGetXByY;
//! - events.rs: WSAAsyncSelect (window messages) and WSAEventSelect
//!   (events), seen to by a thread of the DLL's;
//! - iphlp.rs: IPHLPAPI's interface, route and DNS tables;
//! - ovl.rs: receives, sends, accepts and connects with an OVERLAPPED;
//! - unix.rs: AF_UNIX stream sockets, and the list of protocols;
//! - ws2.rs: Winsock 2's WSA* calls (scatter/gather, events, WSAIoctl).
//!
//! Errors: Winsock's codes are 10000 plus the BSD errno, as tcpipcore
//! keeps them; WSAGetLastError and GetLastError both give them. What
//! W32SOCK lacks is W32STUB's polite stubs (the kernel binds such an
//! import to them).

#![no_std]
#![no_main]
#![allow(non_snake_case)]
#![allow(clippy::missing_safety_doc)]

extern crate alloc;
extern crate os2;

mod afd;
mod api;
mod db;
mod dup;
mod events;
mod iphlp;
mod ovl;
#[cfg(target_arch = "x86")]
mod thunks;
mod unix;
mod ws2;

#[cfg(target_arch = "x86_64")]
include!(concat!(env!("OUT_DIR"), "/w64.rs"));

/// The size of a pointer, handle, WPARAM or LPARAM (docs/WIN64.md).
pub const W: usize = size_of::<usize>();

/// A handle to return, or for a structure: sign-extended in Win64.
pub const fn handle(h: u32) -> usize {
    h as i32 as isize as usize
}

/// An offset in a structure: in the 32-bit and in the 64-bit one.
pub const fn at(o32: usize, o64: usize) -> usize {
    if W == 8 { o64 } else { o32 }
}

use core::sync::atomic::{AtomicU32, Ordering};

use tcpipcore::errno;

pub const WSAEINVAL: i32 = 10022;
pub const WSAETIMEDOUT: i32 = 10060;
pub const WSAEFAULT: i32 = 10014;
pub const WSAENOTSOCK: i32 = 10038;
pub const WSAEOPNOTSUPP: i32 = 10045;
pub const WSAVERNOTSUPPORTED: i32 = 10092;
pub const WSANOTINITIALISED: i32 = 10093;
pub const WSAENOBUFS: i32 = 10055;
pub const WSAEWOULDBLOCK: i32 = 10035;
pub const WSAEINPROGRESS: i32 = 10036;

pub const SOCKET_ERROR: i32 = -1;
pub const INVALID_SOCKET: u32 = u32::MAX;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.SetLastError"]
    pub fn SetLastError(e: u32);
    #[link_name = "W32KERN.CreateThread"]
    pub fn CreateThread(sa: usize, stack: usize, start: usize, param: usize, flags: u32, tid: *mut u32) -> u32;
    #[link_name = "W32KERN.Sleep"]
    pub fn Sleep(ms: u32);
    #[link_name = "W32KERN.CreateEventW"]
    pub fn CreateEventW(sa: usize, manual: i32, initial: i32, name: usize) -> u32;
    #[link_name = "W32KERN.SetEvent"]
    pub fn SetEvent(h: u32) -> i32;
    #[link_name = "W32KERN.ResetEvent"]
    pub fn ResetEvent(h: u32) -> i32;
    #[link_name = "W32KERN.CloseHandle"]
    pub fn CloseHandle(h: u32) -> i32;
    #[link_name = "W32KERN.WaitForMultipleObjectsEx"]
    pub fn WaitForMultipleObjectsEx(n: u32, h: *const usize, all: i32, ms: u32, alertable: i32) -> u32;
    #[link_name = "W32KERN.ReadFile"]
    pub fn ReadFile(h: u32, buf: *mut u8, n: u32, read: *mut u32, ov: usize) -> i32;
    #[link_name = "W32USER.PostMessageW"]
    pub fn PostMessageW(h: u32, m: u32, w: usize, l: usize) -> i32;
    #[link_name = "W32USER.IsWindow"]
    pub fn IsWindow(h: u32) -> i32;
}

/// Set the Winsock error (WSAGetLastError and GetLastError both).
pub fn set_error(e: i32) {
    errno::set_raw(e);
    unsafe { SetLastError(e as u32) };
}

/// A call's result: a failure's error is copied to GetLastError too.
pub fn ret(r: i32) -> i32 {
    if r < 0 {
        let e = errno::get();
        unsafe { SetLastError(e as u32) };
    }
    r
}

pub fn fail(e: i32) -> i32 {
    set_error(e);
    SOCKET_ERROR
}

/// WSAStartup calls not yet matched by WSACleanup.
static STARTED: AtomicU32 = AtomicU32::new(0);

#[unsafe(no_mangle)]
#[unsafe(link_section = ".text.start")]
pub extern "C" fn _start(_hmod: u32, _flag: u32) -> u32 {
    1
}

/// WSAStartup(wVersionRequested, WSADATA): Winsock 1.1 to 2.2. WSADATA
/// (32-bit): wVersion, wHighVersion, szDescription[257],
/// szSystemStatus[129], iMaxSockets, iMaxUdpDg, lpVendorInfo; the last
/// three come before the strings in Win64.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WSAStartup(ver: u32, data: *mut u8) -> i32 {
    let (major, minor) = ((ver & 0xff) as u16, ((ver >> 8) & 0xff) as u16);
    if major < 1 || (major == 1 && minor < 1) {
        return WSAVERNOTSUPPORTED;
    }
    // The version both sides can use: what was asked for, at most 2.2.
    let (vm, vn) = if major > 2 || (major == 2 && minor > 2) { (2, 2) } else { (major, minor) };
    if data.is_null() {
        return WSAEFAULT;
    }
    unsafe {
        // The fields up to iMaxUdpDg (394 bytes), not lpVendorInfo (at
        // 396 in C's layout), which programs are to ignore: Indy's WSADATA
        // is a packed record of 398 bytes on the stack, and writing 400
        // zeroed half of the frame pointer saved above it (IntraWeb's
        // stand-alone servers faulted at their start).
        core::ptr::write_bytes(data, 0, at(394, 402));
        (data as *mut u16).write_unaligned(vm | vn << 8);
        (data.add(2) as *mut u16).write_unaligned(2 | 2 << 8);
        let desc = b"rs2 Winsock 2.2";
        core::ptr::copy_nonoverlapping(desc.as_ptr(), data.add(at(4, 16)), desc.len());
        let status = b"Running";
        core::ptr::copy_nonoverlapping(status.as_ptr(), data.add(at(261, 273)), status.len());
        // 1.1 has socket and datagram limits; 2.x says 0 (none).
        let (socks, udp) = if vm == 1 { (32767u16, 65467u16) } else { (0, 0) };
        (data.add(at(390, 4)) as *mut u16).write_unaligned(socks);
        (data.add(at(392, 6)) as *mut u16).write_unaligned(udp);
    }
    tcpipcore::sock::sock_init();
    STARTED.fetch_add(1, Ordering::AcqRel);
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WSACleanup() -> i32 {
    let n = STARTED.load(Ordering::Acquire);
    if n == 0 {
        return fail(WSANOTINITIALISED);
    }
    STARTED.store(n - 1, Ordering::Release);
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WSAGetLastError() -> i32 {
    errno::get()
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WSASetLastError(e: i32) {
    set_error(e);
}

/// Blocking hooks are Winsock 1.1's; there are none here.
#[unsafe(no_mangle)]
pub extern "stdcall" fn WSAIsBlocking() -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WSACancelBlockingCall() -> i32 {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WSASetBlockingHook(_f: usize) -> usize {
    0
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WSAUnhookBlockingHook() -> i32 {
    0
}

/// WEP: the 16-bit DLL exit, kept for WSOCK32's ordinal 500.
#[unsafe(no_mangle)]
pub extern "stdcall" fn WEP(_x: i32) -> i32 {
    1
}

// ---- Small helpers ----

/// A pointer-sized field of a program's structure.
pub fn rdw(p: usize, o: usize) -> usize {
    unsafe { ((p + o) as *const usize).read_unaligned() }
}

pub fn wrw(p: usize, o: usize, v: usize) {
    unsafe { ((p + o) as *mut usize).write_unaligned(v) }
}

pub fn rd32(p: usize, o: usize) -> u32 {
    unsafe { ((p + o) as *const u32).read_unaligned() }
}

pub fn wr32(p: usize, o: usize, v: u32) {
    unsafe { ((p + o) as *mut u32).write_unaligned(v) }
}

pub fn rd16(p: usize, o: usize) -> u16 {
    unsafe { ((p + o) as *const u16).read_unaligned() }
}

pub fn wr16(p: usize, o: usize, v: u16) {
    unsafe { ((p + o) as *mut u16).write_unaligned(v) }
}

/// A NUL-terminated string's bytes.
pub unsafe fn cstr<'a>(p: *const u8) -> &'a [u8] {
    if p.is_null() {
        return &[];
    }
    let mut n = 0;
    while unsafe { *p.add(n) } != 0 {
        n += 1;
    }
    unsafe { core::slice::from_raw_parts(p, n) }
}

pub fn wstr(p: *const u16) -> alloc::vec::Vec<u16> {
    let mut v = alloc::vec::Vec::new();
    if p.is_null() {
        return v;
    }
    let mut i = 0;
    loop {
        let c = unsafe { p.add(i).read_unaligned() };
        if c == 0 || i > 4096 {
            return v;
        }
        v.push(c);
        i += 1;
    }
}
