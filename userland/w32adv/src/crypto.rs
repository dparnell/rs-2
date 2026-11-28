//! CryptoAPI's basics: a provider handle, random bytes (RANDOM$: virtio-rng
//! or RDRAND), and MD5 and SHA-1 hashes. Keys, encryption and signatures
//! are W32STUB's (they fail).

use alloc::boxed::Box;

use crate::{err, fail, FALSE, TRUE};

/// The handle of every provider.
const PROVIDER: u32 = 0x7ead_0010;

const NTE_BAD_ALGID: u32 = 0x8009_0008;
const NTE_BAD_HASH: u32 = 0x8009_0002;
const NTE_BAD_TYPE: u32 = 0x8009_000a;

const CALG_MD5: u32 = 0x8003;
const CALG_SHA1: u32 = 0x8004;

const HP_ALGID: u32 = 1;
const HP_HASHVAL: u32 = 2;
const HP_HASHSIZE: u32 = 4;

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptAcquireContextA(prov: *mut u32, _container: u32, _provider: u32, _ty: u32, _flags: u32) -> i32 {
    if prov.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    unsafe { *prov = PROVIDER };
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptAcquireContextW(prov: *mut u32, container: u32, provider: u32, ty: u32, flags: u32) -> i32 {
    unsafe { CryptAcquireContextA(prov, container, provider, ty, flags) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CryptReleaseContext(_prov: u32, _flags: u32) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CryptContextAddRef(_prov: u32, _res: u32, _flags: u32) -> i32 {
    TRUE
}

/// Fill `buf` with random bytes: RANDOM$, else the time stamp counter
/// stirred through SHA-1.
fn random(buf: &mut [u8]) {
    let mut hf = 0;
    let mut action = 0;
    // OPEN_ACTION_OPEN_IF_EXISTS, OPEN_ACCESS_READONLY | OPEN_SHARE_DENYNONE
    let mut done = 0;
    if unsafe { os2::DosOpen(b"RANDOM$\0".as_ptr(), &mut hf, &mut action, 0, 0, 1, 0x40, core::ptr::null_mut()) } == 0 {
        let mut got = 0;
        if unsafe { os2::DosRead(hf, buf.as_mut_ptr(), buf.len() as u32, &mut got) } == 0 {
            done = got as usize;
        }
        unsafe { os2::DosClose(hf) };
    }
    let mut state = [0u8; 20];
    while done < buf.len() {
        let (lo, hi): (u32, u32);
        unsafe { core::arch::asm!("rdtsc", out("eax") lo, out("edx") hi, options(nomem, nostack)) };
        let mut s = rs2crypto::Sha1::new();
        s.update(&state);
        s.update(&lo.to_le_bytes());
        s.update(&hi.to_le_bytes());
        state = s.finish();
        let k = (buf.len() - done).min(20);
        buf[done..done + k].copy_from_slice(&state[..k]);
        done += k;
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptGenRandom(_prov: u32, len: u32, buf: *mut u8) -> i32 {
    if buf.is_null() && len != 0 {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    random(unsafe { core::slice::from_raw_parts_mut(buf, len as usize) });
    TRUE
}

/// RtlGenRandom, as the C runtimes' rand_s call it.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SystemFunction036(buf: *mut u8, len: u32) -> u8 {
    unsafe { CryptGenRandom(PROVIDER, len, buf) as u8 }
}

enum Hash {
    Md5(rs2crypto::Md5),
    Sha1(rs2crypto::Sha1),
}

/// A hash object: its handle is its address.
struct HashObj {
    alg: u32,
    hash: Hash,
    value: Option<alloc::vec::Vec<u8>>,
}

unsafe fn hash<'a>(h: u32) -> Option<&'a mut HashObj> {
    if h == 0 { None } else { Some(unsafe { &mut *(h as *mut HashObj) }) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptCreateHash(_prov: u32, alg: u32, key: u32, _flags: u32, out: *mut u32) -> i32 {
    if out.is_null() || key != 0 {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let hash = match alg {
        CALG_MD5 => Hash::Md5(rs2crypto::Md5::new()),
        CALG_SHA1 => Hash::Sha1(rs2crypto::Sha1::new()),
        _ => return fail(NTE_BAD_ALGID, FALSE),
    };
    unsafe { *out = Box::into_raw(Box::new(HashObj { alg, hash, value: None })) as u32 };
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptHashData(h: u32, data: *const u8, len: u32, _flags: u32) -> i32 {
    let Some(o) = (unsafe { hash(h) }) else { return fail(NTE_BAD_HASH, FALSE) };
    if o.value.is_some() {
        // NTE_BAD_HASH_STATE
        return fail(0x8009_000b, FALSE);
    }
    let d = if data.is_null() { &[][..] } else { unsafe { core::slice::from_raw_parts(data, len as usize) } };
    match &mut o.hash {
        Hash::Md5(s) => s.update(d),
        Hash::Sha1(s) => s.update(d),
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptGetHashParam(h: u32, param: u32, data: *mut u8, len: *mut u32, _flags: u32) -> i32 {
    let Some(o) = (unsafe { hash(h) }) else { return fail(NTE_BAD_HASH, FALSE) };
    let size = if o.alg == CALG_MD5 { 16u32 } else { 20 };
    let bytes = match param {
        HP_ALGID => o.alg.to_le_bytes().to_vec(),
        HP_HASHSIZE => size.to_le_bytes().to_vec(),
        HP_HASHVAL => {
            if o.value.is_none() {
                let done = match core::mem::replace(&mut o.hash, Hash::Md5(rs2crypto::Md5::new())) {
                    Hash::Md5(s) => s.finish().to_vec(),
                    Hash::Sha1(s) => s.finish().to_vec(),
                };
                o.value = Some(done);
            }
            o.value.clone().unwrap()
        }
        _ => return fail(NTE_BAD_TYPE, FALSE),
    };
    if len.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let room = unsafe { *len };
    unsafe { *len = bytes.len() as u32 };
    if data.is_null() {
        return TRUE;
    }
    if room < bytes.len() as u32 {
        return fail(err::MORE_DATA, FALSE);
    }
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), data, bytes.len()) };
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptDestroyHash(h: u32) -> i32 {
    if h == 0 {
        return fail(NTE_BAD_HASH, FALSE);
    }
    drop(unsafe { Box::from_raw(h as *mut HashObj) });
    TRUE
}
