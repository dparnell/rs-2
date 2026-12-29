//! RPCRT4's UUID calls (RPCRT4 is W32OLE; its remote calls are
//! in rpcrt.rs, the COM proxies' functions W32STUB's stubs): UuidCreate and UuidCreateSequential (CoCreateGuid's
//! random UUIDs), UuidCreateNil, UuidToString and UuidFromString (the
//! form without braces, as RPC writes it: lower case), RpcStringFree,
//! UuidCompare, UuidEqual, UuidIsNil and UuidHash. (MAPI names a new
//! profile with UuidCreate.)

use alloc::vec::Vec;

use crate::com::{parse_guid, CoCreateGuid, CoTaskMemAlloc, CoTaskMemFree, Guid};

const RPC_S_OK: u32 = 0;
const RPC_S_OUT_OF_MEMORY: u32 = 14;
const RPC_S_INVALID_ARG: u32 = 87;
const RPC_S_INVALID_STRING_UUID: u32 = 1705;

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn UuidCreate(u: *mut Guid) -> u32 {
    if u.is_null() {
        return RPC_S_INVALID_ARG;
    }
    unsafe { CoCreateGuid(u) };
    RPC_S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn UuidCreateSequential(u: *mut Guid) -> u32 {
    unsafe { UuidCreate(u) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn UuidCreateNil(u: *mut Guid) -> u32 {
    if u.is_null() {
        return RPC_S_INVALID_ARG;
    }
    unsafe { *u = Guid::NULL };
    RPC_S_OK
}

fn text(u: *const Guid) -> Vec<u8> {
    let g = if u.is_null() { Guid::NULL } else { unsafe { *u } };
    alloc::format!(
        "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        g.d1, g.d2, g.d3, g.d4[0], g.d4[1], g.d4[2], g.d4[3], g.d4[4], g.d4[5], g.d4[6], g.d4[7]
    )
    .into_bytes()
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn UuidToStringA(u: *const Guid, out: *mut *mut u8) -> u32 {
    if out.is_null() {
        return RPC_S_INVALID_ARG;
    }
    let t = text(u);
    let p = CoTaskMemAlloc((t.len() as u32 + 1) as usize);
    if p.is_null() {
        return RPC_S_OUT_OF_MEMORY;
    }
    unsafe {
        core::ptr::copy_nonoverlapping(t.as_ptr(), p, t.len());
        *p.add(t.len()) = 0;
        *out = p;
    }
    RPC_S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn UuidToStringW(u: *const Guid, out: *mut *mut u16) -> u32 {
    if out.is_null() {
        return RPC_S_INVALID_ARG;
    }
    let t = text(u);
    let p = CoTaskMemAlloc((2 * (t.len() as u32 + 1)) as usize) as *mut u16;
    if p.is_null() {
        return RPC_S_OUT_OF_MEMORY;
    }
    unsafe {
        for (i, &c) in t.iter().enumerate() {
            *p.add(i) = c as u16;
        }
        *p.add(t.len()) = 0;
        *out = p;
    }
    RPC_S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RpcStringFreeA(s: *mut *mut u8) -> u32 {
    if !s.is_null() {
        unsafe {
            CoTaskMemFree(*s);
            *s = core::ptr::null_mut();
        }
    }
    RPC_S_OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn RpcStringFreeW(s: *mut *mut u16) -> u32 {
    unsafe { RpcStringFreeA(s as *mut *mut u8) }
}

/// "xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx" (NULL or "" the nil UUID).
fn from_text(s: &[u16], u: *mut Guid) -> u32 {
    if u.is_null() {
        return RPC_S_INVALID_ARG;
    }
    if s.is_empty() {
        unsafe { *u = Guid::NULL };
        return RPC_S_OK;
    }
    if s.len() != 36 {
        return RPC_S_INVALID_STRING_UUID;
    }
    let mut b = Vec::with_capacity(38);
    b.push(b'{' as u16);
    b.extend_from_slice(s);
    b.push(b'}' as u16);
    match parse_guid(&b) {
        Some(g) => {
            unsafe { *u = g };
            RPC_S_OK
        }
        None => RPC_S_INVALID_STRING_UUID,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn UuidFromStringA(s: *const u8, u: *mut Guid) -> u32 {
    let mut w = Vec::new();
    if !s.is_null() {
        let mut i = 0;
        while unsafe { *s.add(i) } != 0 && i < 64 {
            w.push(unsafe { *s.add(i) } as u16);
            i += 1;
        }
    }
    from_text(&w, u)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn UuidFromStringW(s: *const u16, u: *mut Guid) -> u32 {
    let w: &[u16] = if s.is_null() { &[] } else { unsafe { crate::wstr(s) } };
    from_text(w, u)
}

fn get(u: *const Guid) -> Guid {
    if u.is_null() { Guid::NULL } else { unsafe { *u } }
}

fn status(st: *mut u32) {
    if !st.is_null() {
        unsafe { *st = RPC_S_OK };
    }
}

/// -1, 0 or 1, field by field (NULL is the nil UUID).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn UuidCompare(a: *const Guid, b: *const Guid, st: *mut u32) -> i32 {
    status(st);
    let (a, b) = (get(a), get(b));
    let k = |g: &Guid| (g.d1, g.d2, g.d3, g.d4);
    match k(&a).cmp(&k(&b)) {
        core::cmp::Ordering::Less => -1,
        core::cmp::Ordering::Equal => 0,
        core::cmp::Ordering::Greater => 1,
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn UuidEqual(a: *const Guid, b: *const Guid, st: *mut u32) -> i32 {
    status(st);
    (get(a) == get(b)) as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn UuidIsNil(u: *const Guid, st: *mut u32) -> i32 {
    status(st);
    (get(u) == Guid::NULL) as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn UuidHash(u: *const Guid, st: *mut u32) -> u16 {
    status(st);
    let b = get(u).to_bytes();
    let (mut c0, mut c1) = (0u16, 0u16);
    for &x in &b {
        c0 = c0.wrapping_add(x as u16);
        c1 = c1.wrapping_add(c0);
    }
    let x = (c1.wrapping_neg() as u16) % 255;
    let y = (c1.wrapping_sub(c0) as u16) % 255;
    (y << 8) | x
}
