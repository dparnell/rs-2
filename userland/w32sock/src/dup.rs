//! WSADuplicateSocket within the process (how Rust's try_clone and Java
//! copy a socket): the copy is the same number, and the socket is closed
//! when each of them has been. A copy for another process is refused.

use alloc::vec::Vec;

use tcpipcore::sync::Lock;

use crate::*;

/// The sockets with copies, and how many.
static COPIES: Lock<Vec<(u32, u32)>> = Lock::new(Vec::new());
/// In WSAPROTOCOL_INFO's dwProviderReserved, with the socket behind it in
/// dwCatalogEntryId.
const MARK: u32 = 0x3264_7573;
/// WSAPROTOCOL_INFOW's size.
const INFO: usize = 628;
const CATALOG_ENTRY: usize = 36;
const PROVIDER_RESERVED: usize = 112;

unsafe extern "C" {
    #[link_name = "W32KERN.GetCurrentProcessId"]
    fn GetCurrentProcessId() -> u32;
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WSADuplicateSocketW(s: u32, pid: u32, info: *mut u8) -> i32 {
    if info.is_null() {
        return fail(WSAEFAULT);
    }
    if pid != unsafe { GetCurrentProcessId() } {
        return fail(WSAEINVAL);
    }
    // Not a socket: its error.
    let (mut ty, mut n) = (0i32, 4i32);
    let r = unsafe { crate::api::getsockopt(s, 0xffff, 0x1008, &mut ty as *mut i32 as *mut u8, &mut n) };
    if r < 0 {
        return r;
    }
    unsafe { core::ptr::write_bytes(info, 0, INFO) };
    wr32(info as usize, CATALOG_ENTRY, s);
    wr32(info as usize, PROVIDER_RESERVED, MARK);
    0
}

/// WSASocket with a protocol info: the copy it is for, if it is one of
/// WSADuplicateSocket's.
pub fn socket(info: usize) -> Option<usize> {
    if info == 0 || unsafe { ((info + PROVIDER_RESERVED) as *const u32).read_unaligned() } != MARK {
        return None;
    }
    let s = unsafe { ((info + CATALOG_ENTRY) as *const u32).read_unaligned() };
    let mut v = COPIES.lock();
    match v.iter_mut().find(|c| c.0 == s) {
        Some(c) => c.1 += 1,
        None => v.push((s, 1)),
    }
    Some(s as usize)
}

/// closesocket of a socket with copies left: true, one less.
pub fn close(s: u32) -> bool {
    let mut v = COPIES.lock();
    let Some(i) = v.iter().position(|c| c.0 == s) else { return false };
    v[i].1 -= 1;
    if v[i].1 == 0 {
        v.swap_remove(i);
    }
    true
}
