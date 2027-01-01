//! CryptoAPI: the software providers (RSA_FULL, RSA_SCHANNEL, RSA_AES).
//! What they compute is crates/cryptoapi's and crates/rs2crypto's; random
//! bytes are RANDOM$'s (virtio-rng or RDRAND).
//!
//! A key container is a key of the registry,
//! HKCU\Software\Microsoft\Cryptography\UserKeys\NAME (HKLM and
//! MachineKeys with CRYPT_MACHINE_KEYSET), its key pairs the values
//! "Exchange" and "Signature": PRIVATEKEYBLOBs, not encrypted (rs2 has
//! one user). Handles are the objects' addresses.

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;

use cryptoapi::cipher::{self, Cipher, Mode, Rc4};
use cryptoapi::rsa::{self, Key as Rsa};
use cryptoapi::sha2::{Sha256, Sha512};

use crate::{err, fail, from_wide, to_wide, FALSE, TRUE};

const NTE_BAD_UID: u32 = 0x8009_0001;
const NTE_BAD_HASH: u32 = 0x8009_0002;
const NTE_BAD_KEY: u32 = 0x8009_0003;
const NTE_BAD_LEN: u32 = 0x8009_0004;
const NTE_BAD_DATA: u32 = 0x8009_0005;
const NTE_BAD_SIGNATURE: u32 = 0x8009_0006;
const NTE_BAD_ALGID: u32 = 0x8009_0008;
const NTE_BAD_TYPE: u32 = 0x8009_000a;
const NTE_BAD_KEY_STATE: u32 = 0x8009_000b;
const NTE_BAD_HASH_STATE: u32 = 0x8009_000c;
const NTE_NO_KEY: u32 = 0x8009_000d;
const NTE_EXISTS: u32 = 0x8009_000f;
const NTE_BAD_KEYSET: u32 = 0x8009_0016;
const NTE_PROV_TYPE_NOT_DEF: u32 = 0x8009_0017;

const CALG_MD5: u32 = 0x8003;
const CALG_SHA1: u32 = 0x8004;
const CALG_SSL3_SHAMD5: u32 = 0x8008;
const CALG_HMAC: u32 = 0x8009;
const CALG_SHA_256: u32 = 0x800c;
const CALG_SHA_384: u32 = 0x800d;
const CALG_SHA_512: u32 = 0x800e;
const CALG_RSA_SIGN: u32 = 0x2400;
const CALG_RSA_KEYX: u32 = 0xa400;
const CALG_DES: u32 = 0x6601;
const CALG_RC2: u32 = 0x6602;
const CALG_3DES: u32 = 0x6603;
const CALG_3DES_112: u32 = 0x6609;
const CALG_AES_128: u32 = 0x660e;
const CALG_AES_192: u32 = 0x660f;
const CALG_AES_256: u32 = 0x6610;
const CALG_AES: u32 = 0x6611;
const CALG_RC4: u32 = 0x6801;

// ---- Providers ----

#[derive(PartialEq, Clone, Copy)]
enum Store {
    /// CRYPT_VERIFYCONTEXT: the keys go with the handle.
    None,
    User,
    Machine,
}

struct Prov {
    refs: core::sync::atomic::AtomicU32,
    ty: u32,
    name: Vec<u8>,
    container: Vec<u8>,
    store: Store,
    /// AT_KEYEXCHANGE's and AT_SIGNATURE's pairs.
    keys: [Option<Rsa>; 2],
    /// CryptGetProvParam(PP_ENUMALGS) is at this one.
    next_alg: usize,
}

const PROVIDERS: [(u32, &[u8]); 7] = [
    (1, b"Microsoft Strong Cryptographic Provider"),
    (1, b"Microsoft Enhanced Cryptographic Provider v1.0"),
    (1, b"Microsoft Base Cryptographic Provider v1.0"),
    (12, b"Microsoft RSA SChannel Cryptographic Provider"),
    (24, b"Microsoft Enhanced RSA and AES Cryptographic Provider (Prototype)"),
    (24, b"Microsoft Enhanced RSA and AES Cryptographic Provider"),
    (2, b"Microsoft RSA Signature Cryptographic Provider"),
];

const VERIFYCONTEXT: u32 = 0xf000_0000;
const NEWKEYSET: u32 = 8;
const DELETEKEYSET: u32 = 0x10;
const MACHINE_KEYSET: u32 = 0x20;

const HKCU: u32 = 0x8000_0001;
const HKLM: u32 = 0x8000_0002;
const VALUES: [&[u8]; 2] = [b"Exchange", b"Signature"];

fn z(s: &[u8]) -> Vec<u16> {
    let mut w = to_wide(s);
    w.push(0);
    w
}

/// A container's registry key: the root, the subkey.
fn container_key(machine: bool, name: &[u8]) -> (u32, Vec<u16>) {
    let mut p = b"Software\\Microsoft\\Cryptography\\".to_vec();
    p.extend_from_slice(if machine { b"MachineKeys\\" } else { b"UserKeys\\" });
    p.extend(name.iter().map(|&c| if c == b'\\' { b'/' } else { c }));
    (if machine { HKLM } else { HKCU }, z(&p))
}

fn open_container(machine: bool, name: &[u8], create: bool) -> Option<u32> {
    let (root, path) = container_key(machine, name);
    let (mut k, mut disp) = (0usize, 0u32);
    let rc = unsafe {
        if create {
            crate::reg::RegCreateKeyExW(root, path.as_ptr() as usize, 0, 0, 0, 0xf_003f, 0, &mut k as *mut usize as usize, &mut disp as *mut u32 as usize)
        } else {
            crate::reg::RegOpenKeyExW(root, path.as_ptr() as usize, 0, 0xf_003f, &mut k as *mut usize as usize)
        }
    };
    (rc == 0).then_some(k as u32)
}

fn load_pair(k: u32, value: &[u8]) -> Option<Rsa> {
    let n = z(value);
    let mut v = vec![0u8; 16384];
    let (mut ty, mut size) = (0u32, v.len() as u32);
    let rc = unsafe { crate::reg::RegQueryValueExW(k, n.as_ptr() as usize, 0, &mut ty as *mut u32 as usize, v.as_mut_ptr() as usize, &mut size as *mut u32 as usize) };
    if rc != 0 {
        return None;
    }
    Rsa::from_blob(&v[..size as usize]).map(|x| x.0)
}

impl Prov {
    /// Keep a key pair (in the container, if there is one).
    fn set_pair(&mut self, i: usize, key: Rsa) {
        if self.store != Store::None
            && let Some(k) = open_container(self.store == Store::Machine, &self.container, true)
        {
            if let Some(b) = key.to_blob([CALG_RSA_KEYX, CALG_RSA_SIGN][i], true) {
                let n = z(VALUES[i]);
                // REG_BINARY 3
                unsafe { crate::reg::RegSetValueExW(k, n.as_ptr() as usize, 0, 3, b.as_ptr() as usize, b.len() as u32) };
            }
            unsafe { crate::reg::RegCloseKey(k) };
        }
        self.keys[i] = Some(key);
    }

    fn base(&self) -> bool {
        self.name.windows(4).any(|w| w == b"Base")
    }
}

unsafe fn prov<'a>(h: usize) -> Option<&'a mut Prov> {
    if h < 0x10000 { None } else { Some(unsafe { &mut *(h as *mut Prov) }) }
}

fn acquire(out: *mut usize, container: Option<Vec<u8>>, name: Option<Vec<u8>>, ty: u32, flags: u32) -> i32 {
    if out.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let name = name.filter(|n| !n.is_empty());
    let Some(p) = PROVIDERS.iter().rev().find(|p| p.0 == ty && name.as_ref().is_none_or(|n| n.eq_ignore_ascii_case(p.1))).or_else(|| PROVIDERS.iter().find(|p| p.0 == ty)) else {
        return fail(NTE_PROV_TYPE_NOT_DEF, FALSE);
    };
    let default = name.is_none();
    let pname = if default { PROVIDERS.iter().find(|q| q.0 == ty).unwrap().1 } else { p.1 };
    let container = container.filter(|c| !c.is_empty());
    let machine = flags & MACHINE_KEYSET != 0;
    let (store, keys, id) = if flags & VERIFYCONTEXT == VERIFYCONTEXT {
        (Store::None, [None, None], container.unwrap_or_default())
    } else {
        let own = container.is_none();
        let id = container.unwrap_or_else(crate::security::user_name);
        if flags & DELETEKEYSET != 0 {
            let (root, path) = container_key(machine, &id);
            let rc = unsafe { crate::reg::RegDeleteKeyW(root, path.as_ptr() as usize) };
            return if rc == 0 { TRUE } else { fail(NTE_BAD_KEYSET, FALSE) };
        }
        let there = open_container(machine, &id, false);
        // (The user's own container is made when it is first asked for.)
        let k = match (there, flags & NEWKEYSET != 0) {
            (Some(k), true) => {
                unsafe { crate::reg::RegCloseKey(k) };
                return fail(NTE_EXISTS, FALSE);
            }
            (Some(k), false) => k,
            (None, new) if new || own => match open_container(machine, &id, true) {
                Some(k) => k,
                None => return fail(NTE_BAD_KEYSET, FALSE),
            },
            _ => return fail(NTE_BAD_KEYSET, FALSE),
        };
        let keys = [load_pair(k, VALUES[0]), load_pair(k, VALUES[1])];
        unsafe { crate::reg::RegCloseKey(k) };
        (if machine { Store::Machine } else { Store::User }, keys, id)
    };
    let p = Prov { refs: core::sync::atomic::AtomicU32::new(1), ty, name: pname.to_vec(), container: id, store, keys, next_alg: 0 };
    unsafe { *out = Box::into_raw(Box::new(p)) as usize };
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptAcquireContextA(out: *mut usize, container: *const u8, provider: *const u8, ty: u32, flags: u32) -> i32 {
    let s = |p: *const u8| (!p.is_null()).then(|| unsafe { crate::cstr(p) }.to_vec());
    acquire(out, s(container), s(provider), ty, flags)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptAcquireContextW(out: *mut usize, container: *const u16, provider: *const u16, ty: u32, flags: u32) -> i32 {
    let s = |p: *const u16| (!p.is_null()).then(|| from_wide(unsafe { crate::wstr(p) }));
    acquire(out, s(container), s(provider), ty, flags)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptReleaseContext(h: usize, _flags: u32) -> i32 {
    let Some(p) = (unsafe { prov(h) }) else { return fail(NTE_BAD_UID, FALSE) };
    if p.refs.fetch_sub(1, core::sync::atomic::Ordering::AcqRel) == 1 {
        drop(unsafe { Box::from_raw(h as *mut Prov) });
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptContextAddRef(h: usize, _res: usize, _flags: u32) -> i32 {
    let Some(p) = (unsafe { prov(h) }) else { return fail(NTE_BAD_UID, FALSE) };
    p.refs.fetch_add(1, core::sync::atomic::Ordering::AcqRel);
    TRUE
}

/// Hand out `bytes` as CryptoAPI's calls do: the size alone for no
/// buffer, ERROR_MORE_DATA for a small one.
unsafe fn give(bytes: &[u8], data: *mut u8, len: *mut u32) -> i32 {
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

/// The algorithms of PP_ENUMALGS: id, default, least and most bits, name.
const ALGS: [(u32, u32, u32, u32, &[u8]); 14] = [
    (CALG_RC2, 128, 40, 128, b"RC2"),
    (CALG_RC4, 128, 40, 128, b"RC4"),
    (CALG_DES, 56, 56, 56, b"DES"),
    (CALG_3DES_112, 112, 112, 112, b"3DES TWO KEY"),
    (CALG_3DES, 168, 168, 168, b"3DES"),
    (CALG_AES_128, 128, 128, 128, b"AES 128"),
    (CALG_AES_192, 192, 192, 192, b"AES 192"),
    (CALG_AES_256, 256, 256, 256, b"AES 256"),
    (CALG_SHA1, 160, 160, 160, b"SHA-1"),
    (CALG_SHA_256, 256, 256, 256, b"SHA-256"),
    (CALG_SHA_512, 512, 512, 512, b"SHA-512"),
    (CALG_MD5, 128, 128, 128, b"MD5"),
    (CALG_RSA_SIGN, 1024, 384, 16384, b"RSA_SIGN"),
    (CALG_RSA_KEYX, 1024, 384, 16384, b"RSA_KEYX"),
];

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptGetProvParam(h: usize, param: u32, data: *mut u8, len: *mut u32, flags: u32) -> i32 {
    let Some(p) = (unsafe { prov(h) }) else { return fail(NTE_BAD_UID, FALSE) };
    let text = |s: &[u8]| {
        let mut v = s.to_vec();
        v.push(0);
        v
    };
    let num = |n: u32| n.to_le_bytes().to_vec();
    let bytes = match param {
        // PP_ENUMALGS, PP_ENUMALGS_EX
        1 | 22 => {
            if flags & 1 != 0 {
                p.next_alg = 0;
            }
            let algs: Vec<_> = ALGS.iter().filter(|a| p.ty == 24 || !(0x660e..=0x6610).contains(&a.0) && a.0 < CALG_SHA_256).collect();
            let Some(a) = algs.get(p.next_alg) else { return fail(259, FALSE) };
            let mut v = num(a.0);
            v.extend(num(a.1));
            if param == 22 {
                v.extend(num(a.2));
                v.extend(num(a.3));
                v.extend(num(0));
            }
            let mut put = |w: usize| {
                v.extend(num(a.4.len() as u32 + 1));
                let at = v.len();
                v.extend(a.4);
                v.resize(at + w, 0);
            };
            put(if param == 22 { 40 } else { 20 });
            if param == 22 {
                put(40);
            }
            if !data.is_null() {
                p.next_alg += 1;
            }
            v
        }
        // PP_IMPTYPE: CRYPT_IMPL_SOFTWARE
        3 => num(2),
        4 => text(&p.name),
        5 => num(0x200),
        // PP_CONTAINER, PP_UNIQUE_CONTAINER
        6 | 36 => text(&p.container),
        16 => num(p.ty),
        // PP_SIG_KEYSIZE_INC, PP_KEYX_KEYSIZE_INC
        34 | 35 => num(8),
        // PP_KEYSPEC: both
        39 => num(3),
        _ => return fail(NTE_BAD_TYPE, FALSE),
    };
    unsafe { give(&bytes, data, len) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CryptSetProvParam(_h: usize, _param: u32, _data: usize, _flags: u32) -> i32 {
    TRUE
}

/// Provider `i` by the type and name.
fn enum_provider(i: u32, ty: *mut u32, wide: bool, name: *mut u8, cb: *mut u32) -> i32 {
    let Some(p) = PROVIDERS.get(i as usize) else { return fail(259, FALSE) };
    if !ty.is_null() {
        unsafe { *ty = p.0 };
    }
    unsafe { give(&provider_name(p.1, wide), name, cb) }
}

fn provider_name(n: &[u8], wide: bool) -> Vec<u8> {
    if wide {
        return z(n).iter().flat_map(|c| c.to_le_bytes()).collect();
    }
    let mut v = n.to_vec();
    v.push(0);
    v
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptEnumProvidersA(i: u32, _res: usize, _flags: u32, ty: *mut u32, name: *mut u8, cb: *mut u32) -> i32 {
    enum_provider(i, ty, false, name, cb)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptEnumProvidersW(i: u32, _res: usize, _flags: u32, ty: *mut u32, name: *mut u8, cb: *mut u32) -> i32 {
    enum_provider(i, ty, true, name, cb)
}

fn default_provider(ty: u32, wide: bool, name: *mut u8, cb: *mut u32) -> i32 {
    match PROVIDERS.iter().find(|p| p.0 == ty) {
        Some(p) => unsafe { give(&provider_name(p.1, wide), name, cb) },
        None => fail(NTE_PROV_TYPE_NOT_DEF, FALSE),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptGetDefaultProviderA(ty: u32, _res: usize, _flags: u32, name: *mut u8, cb: *mut u32) -> i32 {
    default_provider(ty, false, name, cb)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptGetDefaultProviderW(ty: u32, _res: usize, _flags: u32, name: *mut u8, cb: *mut u32) -> i32 {
    default_provider(ty, true, name, cb)
}

// ---- Random bytes ----

/// Random bytes of the system's (RANDOM$): how many there were.
fn system_random(buf: &mut [u8]) -> usize {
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
    done
}

/// Random bytes for keys, or false: nothing else will do.
pub fn random_keys(buf: &mut [u8]) -> bool {
    system_random(buf) == buf.len()
}

/// Fill `buf` with random bytes: the system's, else the time stamp counter
/// stirred through SHA-1.
pub fn random(buf: &mut [u8]) {
    let mut done = system_random(buf);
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
pub unsafe extern "stdcall" fn CryptGenRandom(_prov: usize, len: u32, buf: *mut u8) -> i32 {
    if buf.is_null() && len != 0 {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    random(unsafe { core::slice::from_raw_parts_mut(buf, len as usize) });
    TRUE
}

/// RtlGenRandom, as the C runtimes' rand_s call it.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SystemFunction036(buf: *mut u8, len: u32) -> u8 {
    unsafe { CryptGenRandom(0, len, buf) as u8 }
}

/// The memory RtlEncryptMemory hides from a casual look (a dump, a page
/// written out): exclusive or with bytes random for each process, or
/// fixed ones where another process is to read it (`flags` 1 and 2).
/// .NET's SecureString keeps its text so.
unsafe fn hide_memory(p: *mut u8, n: u32, flags: u32) -> u32 {
    static KEY: crate::Global<Option<[u8; 64]>> = crate::Global::new(None);
    if p.is_null() || n % 8 != 0 || flags > 2 {
        return 0xc000_000d; // STATUS_INVALID_PARAMETER
    }
    let key = if flags == 0 {
        KEY.with(|k| {
            *k.get_or_insert_with(|| {
                let mut b = [0u8; 64];
                unsafe { CryptGenRandom(0, 64, b.as_mut_ptr()) };
                b
            })
        })
    } else {
        core::array::from_fn(|i| (i as u8).wrapping_mul(0x9d) ^ 0x5a)
    };
    for i in 0..n as usize {
        unsafe { *p.add(i) ^= key[i % 64] };
    }
    0
}

/// RtlEncryptMemory.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SystemFunction040(p: *mut u8, n: u32, flags: u32) -> u32 {
    unsafe { hide_memory(p, n, flags) }
}

/// RtlDecryptMemory.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn SystemFunction041(p: *mut u8, n: u32, flags: u32) -> u32 {
    unsafe { hide_memory(p, n, flags) }
}

// ---- Hashes ----

#[derive(Clone)]
enum Hash {
    Md5(rs2crypto::Md5),
    Sha1(rs2crypto::Sha1),
    Sha256(Sha256),
    Sha512(Sha512),
    /// SSL's MD5 and SHA-1 together: only ever given its value.
    Given,
}

impl Hash {
    fn new(alg: u32) -> Option<Hash> {
        Some(match alg {
            CALG_MD5 => Hash::Md5(rs2crypto::Md5::new()),
            CALG_SHA1 => Hash::Sha1(rs2crypto::Sha1::new()),
            CALG_SHA_256 => Hash::Sha256(Sha256::new()),
            CALG_SHA_384 => Hash::Sha512(Sha512::new_384()),
            CALG_SHA_512 => Hash::Sha512(Sha512::new()),
            CALG_SSL3_SHAMD5 => Hash::Given,
            _ => return None,
        })
    }

    fn update(&mut self, d: &[u8]) {
        match self {
            Hash::Md5(s) => s.update(d),
            Hash::Sha1(s) => s.update(d),
            Hash::Sha256(s) => s.update(d),
            Hash::Sha512(s) => s.update(d),
            Hash::Given => {}
        }
    }

    fn finish(self) -> Vec<u8> {
        match self {
            Hash::Md5(s) => s.finish().to_vec(),
            Hash::Sha1(s) => s.finish().to_vec(),
            Hash::Sha256(s) => s.finish(),
            Hash::Sha512(s) => s.finish(),
            Hash::Given => Vec::new(),
        }
    }
}

fn digest(alg: u32, parts: &[&[u8]]) -> Vec<u8> {
    let Some(mut h) = Hash::new(alg) else { return Vec::new() };
    parts.iter().for_each(|p| h.update(p));
    h.finish()
}

fn hash_size(alg: u32) -> u32 {
    match alg {
        CALG_MD5 => 16,
        CALG_SHA1 => 20,
        CALG_SHA_256 => 32,
        CALG_SSL3_SHAMD5 => 36,
        CALG_SHA_384 => 48,
        CALG_SHA_512 => 64,
        _ => 0,
    }
}

/// The block size HMAC pads its key to.
fn hash_block(alg: u32) -> usize {
    if matches!(alg, CALG_SHA_384 | CALG_SHA_512) { 128 } else { 64 }
}

#[derive(Clone)]
struct HashObj {
    prov: usize,
    alg: u32,
    hash: Hash,
    value: Option<Vec<u8>>,
    /// CALG_HMAC: the key, and the hash it uses (HP_HMAC_INFO).
    hmac: Option<(Vec<u8>, u32)>,
}

impl HashObj {
    /// The hash's algorithm (an HMAC's inner one).
    fn inner(&self) -> u32 {
        self.hmac.as_ref().map_or(self.alg, |h| h.1)
    }

    fn pad(&self, with: u8) -> Vec<u8> {
        let Some((key, alg)) = &self.hmac else { return Vec::new() };
        let n = hash_block(*alg);
        let mut k = if key.len() > n { digest(*alg, &[key]) } else { key.clone() };
        k.resize(n, 0);
        k.iter_mut().for_each(|x| *x ^= with);
        k
    }

    fn value(&mut self) -> Vec<u8> {
        if self.value.is_none() {
            let mut v = core::mem::replace(&mut self.hash, Hash::Given).finish();
            if self.hmac.is_some() {
                v = digest(self.inner(), &[&self.pad(0x5c), &v]);
            }
            self.value = Some(v);
        }
        self.value.clone().unwrap()
    }
}

unsafe fn hash<'a>(h: usize) -> Option<&'a mut HashObj> {
    if h < 0x10000 { None } else { Some(unsafe { &mut *(h as *mut HashObj) }) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptCreateHash(prov: usize, alg: u32, hkey: usize, _flags: u32, out: *mut usize) -> i32 {
    if out.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let o = if alg == CALG_HMAC {
        let Some(Key::Sym(k)) = (unsafe { key(hkey) }) else { return fail(NTE_BAD_KEY, FALSE) };
        HashObj { prov, alg, hash: Hash::Given, value: None, hmac: Some((k.bytes.clone(), 0)) }
    } else {
        let Some(hash) = Hash::new(alg) else { return fail(NTE_BAD_ALGID, FALSE) };
        HashObj { prov, alg, hash, value: None, hmac: None }
    };
    unsafe { *out = Box::into_raw(Box::new(o)) as usize };
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptDuplicateHash(h: usize, _res: usize, _flags: u32, out: *mut usize) -> i32 {
    let Some(o) = (unsafe { hash(h) }) else { return fail(NTE_BAD_HASH, FALSE) };
    unsafe { *out = Box::into_raw(Box::new(o.clone())) as usize };
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptHashData(h: usize, data: *const u8, len: u32, _flags: u32) -> i32 {
    let Some(o) = (unsafe { hash(h) }) else { return fail(NTE_BAD_HASH, FALSE) };
    if o.value.is_some() || matches!(o.hash, Hash::Given) {
        return fail(NTE_BAD_HASH_STATE, FALSE);
    }
    if !data.is_null() {
        o.hash.update(unsafe { core::slice::from_raw_parts(data, len as usize) });
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptHashSessionKey(h: usize, hkey: usize, _flags: u32) -> i32 {
    let (Some(o), Some(Key::Sym(k))) = (unsafe { (hash(h), key(hkey)) }) else { return fail(NTE_BAD_KEY, FALSE) };
    o.hash.update(&k.bytes);
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptGetHashParam(h: usize, param: u32, data: *mut u8, len: *mut u32, _flags: u32) -> i32 {
    let Some(o) = (unsafe { hash(h) }) else { return fail(NTE_BAD_HASH, FALSE) };
    let bytes = match param {
        // HP_ALGID, HP_HASHSIZE, HP_HASHVAL
        1 => o.alg.to_le_bytes().to_vec(),
        4 => hash_size(o.inner()).to_le_bytes().to_vec(),
        2 if data.is_null() => vec![0; hash_size(o.inner()) as usize],
        2 => o.value(),
        _ => return fail(NTE_BAD_TYPE, FALSE),
    };
    unsafe { give(&bytes, data, len) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptSetHashParam(h: usize, param: u32, data: *const u8, _flags: u32) -> i32 {
    let Some(o) = (unsafe { hash(h) }) else { return fail(NTE_BAD_HASH, FALSE) };
    match param {
        // HP_HASHVAL
        2 => o.value = Some(unsafe { core::slice::from_raw_parts(data, hash_size(o.inner()) as usize) }.to_vec()),
        // HP_HMAC_INFO: the hash (and pads, always the standard's here)
        5 => {
            let alg = unsafe { (data as *const u32).read_unaligned() };
            let (Some(new), Some(m)) = (Hash::new(alg), o.hmac.as_mut()) else { return fail(NTE_BAD_ALGID, FALSE) };
            m.1 = alg;
            o.hash = new;
            let inner = o.pad(0x36);
            o.hash.update(&inner);
        }
        _ => return fail(NTE_BAD_TYPE, FALSE),
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptDestroyHash(h: usize) -> i32 {
    if h < 0x10000 {
        return fail(NTE_BAD_HASH, FALSE);
    }
    drop(unsafe { Box::from_raw(h as *mut HashObj) });
    TRUE
}

// ---- Keys ----

#[derive(Clone)]
enum Key {
    Rsa(u32, Rsa),
    Sym(Sym),
}

/// A session key.
#[derive(Clone)]
struct Sym {
    alg: u32,
    bytes: Vec<u8>,
    salt: Vec<u8>,
    iv: Vec<u8>,
    /// KP_MODE: 1 CBC, 2 ECB, 4 CFB; KP_MODE_BITS.
    mode: u32,
    mode_bits: u32,
    /// RC2's effective key bits.
    effective: u32,
    /// An encryption under way: the chaining value, or RC4's state.
    chain: Option<Vec<u8>>,
    stream: Option<Rc4>,
}

unsafe fn key<'a>(h: usize) -> Option<&'a mut Key> {
    if h < 0x10000 { None } else { Some(unsafe { &mut *(h as *mut Key) }) }
}

unsafe fn put_key(out: *mut usize, k: Key) -> i32 {
    unsafe { *out = Box::into_raw(Box::new(k)) as usize };
    TRUE
}

impl Sym {
    fn new(alg: u32, bytes: Vec<u8>) -> Option<Sym> {
        let n = bytes.len();
        let alg = match (alg, n) {
            (CALG_AES, 16) => CALG_AES_128,
            (CALG_AES, 24) => CALG_AES_192,
            (CALG_AES, 32) => CALG_AES_256,
            _ => alg,
        };
        let ok = match alg {
            CALG_DES => n == 8,
            CALG_3DES_112 => n == 16,
            CALG_3DES => n == 24,
            CALG_AES_128 => n == 16,
            CALG_AES_192 => n == 24,
            CALG_AES_256 => n == 32,
            // (An HMAC's key may come as an RC2 key of any length.)
            CALG_RC2 | CALG_RC4 | CALG_HMAC => n != 0,
            _ => false,
        };
        let block = if (CALG_AES_128..=CALG_AES_256).contains(&alg) { 16 } else { 8 };
        let effective = (n as u32 * 8).min(1024);
        ok.then(|| Sym { alg, bytes, salt: Vec::new(), iv: vec![0; block], mode: 1, mode_bits: 8, effective, chain: None, stream: None })
    }

    fn cipher(&self) -> Cipher {
        match self.alg {
            CALG_DES | CALG_3DES | CALG_3DES_112 => Cipher::des(&self.bytes),
            CALG_RC2 => {
                let mut k = self.bytes.clone();
                k.extend(&self.salt);
                k.truncate(128);
                Cipher::rc2(&k, self.effective as usize)
            }
            _ => Cipher::aes(&self.bytes),
        }
    }

    fn block(&self) -> usize {
        if self.alg == CALG_RC4 { 0 } else { self.iv.len() }
    }

    /// Encrypt or decrypt the next of a message.
    fn run(&mut self, d: &mut Vec<u8>, last: bool, decrypt: bool) -> Result<(), u32> {
        if self.alg == CALG_RC4 {
            if self.stream.is_none() {
                let mut k = self.bytes.clone();
                k.extend(&self.salt);
                self.stream = Some(Rc4::new(&k));
            }
            self.stream.as_mut().unwrap().apply(d);
            if last {
                self.stream = None;
            }
            return Ok(());
        }
        let n = self.block();
        let mode = match self.mode {
            1 => Mode::Cbc,
            2 => Mode::Ecb,
            4 => Mode::Cfb((self.mode_bits as usize / 8).clamp(1, n)),
            _ => return Err(NTE_BAD_KEY_STATE),
        };
        if last && !decrypt {
            let pad = n - d.len() % n;
            d.resize(d.len() + pad, pad as u8);
        }
        if d.len() % n != 0 {
            return Err(if decrypt { NTE_BAD_DATA } else { NTE_BAD_LEN });
        }
        let mut chain = self.chain.take().unwrap_or_else(|| self.iv.clone());
        cipher::run(&self.cipher(), mode, &mut chain, d, decrypt);
        if !last {
            self.chain = Some(chain);
        } else if decrypt {
            let pad = *d.last().ok_or(NTE_BAD_DATA)? as usize;
            if pad == 0 || pad > n || d[d.len() - pad..].iter().any(|&x| x as usize != pad) {
                return Err(NTE_BAD_DATA);
            }
            d.truncate(d.len() - pad);
        }
        Ok(())
    }
}

/// A session key's length in bytes: what the flags' upper half asks for
/// (RC2 and RC4), else the algorithm's.
fn key_length(p: &Prov, alg: u32, flags: u32) -> Option<usize> {
    Some(match alg {
        CALG_DES => 8,
        CALG_3DES_112 | CALG_AES_128 | CALG_AES => 16,
        CALG_3DES | CALG_AES_192 => 24,
        CALG_AES_256 => 32,
        CALG_RC2 | CALG_RC4 => match flags >> 16 {
            0 if p.base() => 5,
            0 => 16,
            bits => bits as usize / 8,
        },
        _ => return None,
    })
}

const CRYPT_CREATE_SALT: u32 = 4;
const CRYPT_NO_SALT: u32 = 0x10;

/// A 40-bit key's eleven bytes of salt: zeros unless asked otherwise.
fn salt(k: &mut Sym, flags: u32) {
    if matches!(k.alg, CALG_RC2 | CALG_RC4) && k.bytes.len() == 5 && flags & CRYPT_NO_SALT == 0 {
        k.salt = vec![0; 11];
        if flags & CRYPT_CREATE_SALT != 0 {
            random(&mut k.salt);
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptGenKey(h: usize, alg: u32, flags: u32, out: *mut usize) -> i32 {
    let Some(p) = (unsafe { prov(h) }) else { return fail(NTE_BAD_UID, FALSE) };
    let pair = match alg {
        1 | CALG_RSA_KEYX => Some(0),
        2 | CALG_RSA_SIGN => Some(1),
        _ => None,
    };
    if let Some(i) = pair {
        let bits = match flags >> 16 {
            0 => 1024,
            b if (384..=16384).contains(&b) && b % 8 == 0 => b,
            _ => return fail(NTE_BAD_LEN, FALSE),
        };
        let k = Rsa::generate(bits, &mut |b| random(b));
        p.set_pair(i, k.clone());
        return unsafe { put_key(out, Key::Rsa([CALG_RSA_KEYX, CALG_RSA_SIGN][i], k)) };
    }
    let Some(n) = key_length(p, alg, flags) else { return fail(NTE_BAD_ALGID, FALSE) };
    let mut b = vec![0u8; n];
    random(&mut b);
    let Some(mut k) = Sym::new(alg, b) else { return fail(NTE_BAD_ALGID, FALSE) };
    salt(&mut k, flags);
    unsafe { put_key(out, Key::Sym(k)) }
}

/// CryptDeriveKey: a key of a hash's first bytes, or for triple DES and
/// AES of a longer one made of the (not SHA-2) hash.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptDeriveKey(h: usize, alg: u32, hhash: usize, flags: u32, out: *mut usize) -> i32 {
    let Some(p) = (unsafe { prov(h) }) else { return fail(NTE_BAD_UID, FALSE) };
    let Some(o) = (unsafe { hash(hhash) }) else { return fail(NTE_BAD_HASH, FALSE) };
    let Some(n) = key_length(p, alg, flags) else { return fail(NTE_BAD_ALGID, FALSE) };
    let mut v = o.value();
    let sha2 = matches!(o.inner(), CALG_SHA_256 | CALG_SHA_384 | CALG_SHA_512);
    if v.len() < n || !sha2 && !matches!(alg, CALG_RC2 | CALG_RC4 | CALG_DES) {
        let half = |with: u8| {
            let mut b = vec![with; 64];
            b.iter_mut().zip(&v).for_each(|(x, y)| *x ^= y);
            digest(o.inner(), &[&b])
        };
        let mut long = half(0x36);
        long.extend(half(0x5c));
        v = long;
    }
    if v.len() < n {
        return fail(NTE_BAD_LEN, FALSE);
    }
    v.truncate(n);
    let Some(mut k) = Sym::new(alg, v) else { return fail(NTE_BAD_ALGID, FALSE) };
    salt(&mut k, flags);
    unsafe { put_key(out, Key::Sym(k)) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptDuplicateKey(h: usize, _res: usize, _flags: u32, out: *mut usize) -> i32 {
    let Some(k) = (unsafe { key(h) }) else { return fail(NTE_BAD_KEY, FALSE) };
    unsafe { put_key(out, k.clone()) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptDestroyKey(h: usize) -> i32 {
    if h < 0x10000 {
        return fail(NTE_BAD_KEY, FALSE);
    }
    drop(unsafe { Box::from_raw(h as *mut Key) });
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptGetUserKey(h: usize, spec: u32, out: *mut usize) -> i32 {
    let Some(p) = (unsafe { prov(h) }) else { return fail(NTE_BAD_UID, FALSE) };
    let i = if matches!(spec, 2 | CALG_RSA_SIGN) { 1 } else { 0 };
    match &p.keys[i] {
        Some(k) => unsafe { put_key(out, Key::Rsa([CALG_RSA_KEYX, CALG_RSA_SIGN][i], k.clone())) },
        None => fail(NTE_NO_KEY, FALSE),
    }
}

const SIMPLEBLOB: u8 = 1;
const PLAINTEXTKEYBLOB: u8 = 8;

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptImportKey(h: usize, data: *const u8, len: u32, hwith: usize, flags: u32, out: *mut usize) -> i32 {
    let Some(p) = (unsafe { prov(h) }) else { return fail(NTE_BAD_UID, FALSE) };
    if data.is_null() || len < 12 {
        return fail(NTE_BAD_DATA, FALSE);
    }
    let b = unsafe { core::slice::from_raw_parts(data, len as usize) };
    let word = |o: usize| u32::from_le_bytes(b[o..o + 4].try_into().unwrap());
    match b[0] {
        rsa::PUBLICKEYBLOB | rsa::PRIVATEKEYBLOB => {
            let Some((k, alg)) = Rsa::from_blob(b) else { return fail(NTE_BAD_DATA, FALSE) };
            if k.is_private() {
                p.set_pair((alg == CALG_RSA_SIGN) as usize, k.clone());
            }
            unsafe { put_key(out, Key::Rsa(alg, k)) }
        }
        PLAINTEXTKEYBLOB => {
            let n = word(8) as usize;
            let Some(k) = b.get(12..12 + n).and_then(|v| Sym::new(word(4), v.to_vec())) else { return fail(NTE_BAD_DATA, FALSE) };
            unsafe { put_key(out, Key::Sym(k)) }
        }
        SIMPLEBLOB => {
            let with = match unsafe { key(hwith) } {
                Some(Key::Rsa(_, k)) => Some(k.clone()),
                _ => p.keys[0].clone(),
            };
            // CRYPT_OAEP 0x40
            let clear = with.and_then(|k| if flags & 0x40 != 0 { k.decrypt_oaep(&b[12..]) } else { k.decrypt(&b[12..]) });
            let Some(mut k) = clear.and_then(|v| Sym::new(word(4), v)) else { return fail(NTE_BAD_DATA, FALSE) };
            salt(&mut k, flags);
            unsafe { put_key(out, Key::Sym(k)) }
        }
        _ => fail(NTE_BAD_TYPE, FALSE),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptExportKey(h: usize, hwith: usize, ty: u32, flags: u32, data: *mut u8, len: *mut u32) -> i32 {
    let Some(k) = (unsafe { key(h) }) else { return fail(NTE_BAD_KEY, FALSE) };
    let blob = match (k, ty as u8) {
        (Key::Rsa(alg, k), t @ (rsa::PUBLICKEYBLOB | rsa::PRIVATEKEYBLOB)) => match k.to_blob(*alg, t == rsa::PRIVATEKEYBLOB) {
            Some(b) => b,
            None => return fail(NTE_BAD_KEY, FALSE),
        },
        (Key::Sym(k), PLAINTEXTKEYBLOB) => {
            let mut v = vec![PLAINTEXTKEYBLOB, 2, 0, 0];
            v.extend(k.alg.to_le_bytes());
            v.extend((k.bytes.len() as u32).to_le_bytes());
            v.extend(&k.bytes);
            v
        }
        (Key::Sym(k), SIMPLEBLOB) => {
            let Some(Key::Rsa(_, with)) = (unsafe { key(hwith) }) else { return fail(NTE_BAD_KEY, FALSE) };
            let c = if flags & 0x40 != 0 { with.encrypt_oaep(&k.bytes, &mut |b| random(b)) } else { with.encrypt(&k.bytes, &mut |b| random(b)) };
            let Some(c) = c else { return fail(NTE_BAD_LEN, FALSE) };
            let mut v = vec![SIMPLEBLOB, 2, 0, 0];
            v.extend(k.alg.to_le_bytes());
            v.extend(CALG_RSA_KEYX.to_le_bytes());
            v.extend(c);
            v
        }
        _ => return fail(NTE_BAD_TYPE, FALSE),
    };
    unsafe { give(&blob, data, len) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptGetKeyParam(h: usize, param: u32, data: *mut u8, len: *mut u32, _flags: u32) -> i32 {
    let Some(k) = (unsafe { key(h) }) else { return fail(NTE_BAD_KEY, FALSE) };
    let num = |n: u32| n.to_le_bytes().to_vec();
    let v = match (&*k, param) {
        // KP_ALGID
        (Key::Rsa(alg, _), 7) => num(*alg),
        (Key::Sym(s), 7) => num(s.alg),
        // KP_BLOCKLEN, KP_KEYLEN
        (Key::Rsa(_, r), 8 | 9) => num(r.bits),
        (Key::Sym(s), 8) => num(s.block() as u32 * 8),
        (Key::Sym(s), 9) => num(s.bytes.len() as u32 * 8),
        (Key::Sym(s), 1) => s.iv.clone(),
        (Key::Sym(s), 2) => s.salt.clone(),
        (Key::Sym(_), 3) => num(1),
        (Key::Sym(s), 4) => num(s.mode),
        (Key::Sym(s), 5) => num(s.mode_bits),
        (Key::Sym(s), 19) => num(s.effective),
        // KP_PERMISSIONS: all
        (_, 6) => num(0x3f),
        _ => return fail(NTE_BAD_TYPE, FALSE),
    };
    unsafe { give(&v, data, len) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptSetKeyParam(h: usize, param: u32, data: *const u8, _flags: u32) -> i32 {
    let Some(k) = (unsafe { key(h) }) else { return fail(NTE_BAD_KEY, FALSE) };
    let Key::Sym(s) = k else { return if param == 6 { TRUE } else { fail(NTE_BAD_TYPE, FALSE) } };
    if data.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let n = unsafe { (data as *const u32).read_unaligned() };
    match param {
        1 => {
            s.iv = unsafe { core::slice::from_raw_parts(data, s.iv.len()) }.to_vec();
            s.chain = None;
        }
        // KP_SALT: the rest of a 128-bit key; KP_SALT_EX: a counted blob.
        2 => s.salt = unsafe { core::slice::from_raw_parts(data, 16usize.saturating_sub(s.bytes.len())) }.to_vec(),
        10 => s.salt = unsafe { core::slice::from_raw_parts(*(data as *const u32).add(1) as *const u8, n as usize) }.to_vec(),
        3 if n != 1 => return fail(NTE_BAD_TYPE, FALSE),
        3 | 6 => {}
        4 => s.mode = n,
        5 => s.mode_bits = n,
        19 => s.effective = n,
        _ => return fail(NTE_BAD_TYPE, FALSE),
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptEncrypt(h: usize, hhash: usize, last: i32, flags: u32, data: *mut u8, len: *mut u32, room: u32) -> i32 {
    let Some(k) = (unsafe { key(h) }) else { return fail(NTE_BAD_KEY, FALSE) };
    if len.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let n = unsafe { *len } as usize;
    let size = match &*k {
        Key::Rsa(_, r) => r.size(),
        Key::Sym(s) if last != 0 && s.block() != 0 => n + s.block() - n % s.block(),
        Key::Sym(_) => n,
    };
    unsafe { *len = size as u32 };
    if data.is_null() {
        return TRUE;
    }
    if (room as usize) < size {
        return fail(err::MORE_DATA, FALSE);
    }
    let mut d = unsafe { core::slice::from_raw_parts(data, n) }.to_vec();
    if let Some(o) = unsafe { hash(hhash) } {
        o.hash.update(&d);
    }
    match k {
        Key::Rsa(_, r) => {
            let c = if flags & 0x40 != 0 { r.encrypt_oaep(&d, &mut |b| random(b)) } else { r.encrypt(&d, &mut |b| random(b)) };
            let Some(c) = c else { return fail(NTE_BAD_LEN, FALSE) };
            d = c;
        }
        Key::Sym(s) => {
            if let Err(e) = s.run(&mut d, last != 0, false) {
                return fail(e, FALSE);
            }
        }
    }
    unsafe {
        core::ptr::copy_nonoverlapping(d.as_ptr(), data, d.len());
        *len = d.len() as u32;
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptDecrypt(h: usize, hhash: usize, last: i32, flags: u32, data: *mut u8, len: *mut u32) -> i32 {
    let Some(k) = (unsafe { key(h) }) else { return fail(NTE_BAD_KEY, FALSE) };
    if len.is_null() || data.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    let mut d = unsafe { core::slice::from_raw_parts(data, *len as usize) }.to_vec();
    match k {
        Key::Rsa(_, r) => {
            let m = if flags & 0x40 != 0 { r.decrypt_oaep(&d) } else { r.decrypt(&d) };
            let Some(m) = m else { return fail(NTE_BAD_DATA, FALSE) };
            d = m;
        }
        Key::Sym(s) => {
            if let Err(e) = s.run(&mut d, last != 0, true) {
                return fail(e, FALSE);
            }
        }
    }
    if let Some(o) = unsafe { hash(hhash) } {
        o.hash.update(&d);
    }
    unsafe {
        core::ptr::copy_nonoverlapping(d.as_ptr(), data, d.len());
        *len = d.len() as u32;
    }
    TRUE
}

// ---- Signatures ----

/// The DigestInfo of a signature (none with CRYPT_NOHASHOID, or for
/// SSL's double hash).
fn oid(alg: u32, flags: u32) -> &'static [u8] {
    if flags & 1 != 0 {
        return &[];
    }
    match alg {
        CALG_MD5 => cryptoapi::OID_MD5,
        CALG_SHA1 => cryptoapi::OID_SHA1,
        CALG_SHA_256 => cryptoapi::OID_SHA256,
        CALG_SHA_384 => cryptoapi::OID_SHA384,
        CALG_SHA_512 => cryptoapi::OID_SHA512,
        _ => &[],
    }
}

unsafe fn sign(hhash: usize, hprov: usize, spec: u32, flags: u32, sig: *mut u8, len: *mut u32) -> i32 {
    let Some(o) = (unsafe { hash(hhash) }) else { return fail(NTE_BAD_HASH, FALSE) };
    let Some(p) = (unsafe { prov(hprov) }) else { return fail(NTE_BAD_UID, FALSE) };
    let Some(k) = &p.keys[(spec == 2) as usize] else { return fail(NTE_NO_KEY, FALSE) };
    if sig.is_null() {
        unsafe { *len = k.size() as u32 };
        return TRUE;
    }
    match k.sign(oid(o.inner(), flags), &o.value()) {
        Some(s) => unsafe { give(&s, sig, len) },
        None => fail(NTE_BAD_LEN, FALSE),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptSignHashA(h: usize, spec: u32, _desc: usize, flags: u32, sig: *mut u8, len: *mut u32) -> i32 {
    let Some(o) = (unsafe { hash(h) }) else { return fail(NTE_BAD_HASH, FALSE) };
    unsafe { sign(h, o.prov, spec, flags, sig, len) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptSignHashW(h: usize, spec: u32, desc: usize, flags: u32, sig: *mut u8, len: *mut u32) -> i32 {
    unsafe { CryptSignHashA(h, spec, desc, flags, sig, len) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptVerifySignatureA(h: usize, sig: *const u8, len: u32, hkey: usize, _desc: usize, flags: u32) -> i32 {
    let Some(o) = (unsafe { hash(h) }) else { return fail(NTE_BAD_HASH, FALSE) };
    let Some(Key::Rsa(_, k)) = (unsafe { key(hkey) }) else { return fail(NTE_BAD_KEY, FALSE) };
    let sig = unsafe { core::slice::from_raw_parts(sig, len as usize) };
    if k.verify(oid(o.inner(), flags), &o.value(), sig) { TRUE } else { fail(NTE_BAD_SIGNATURE, FALSE) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptVerifySignatureW(h: usize, sig: *const u8, len: u32, hkey: usize, desc: usize, flags: u32) -> i32 {
    unsafe { CryptVerifySignatureA(h, sig, len, hkey, desc, flags) }
}

// ---- BCRYPT ----

/// BCryptGenRandom(algorithm, buffer, length, flags), the only one of
/// BCRYPT's calls here.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn BCryptGenRandom(_alg: usize, buf: *mut u8, len: u32, _flags: u32) -> u32 {
    if unsafe { CryptGenRandom(0, len, buf) } == FALSE { 0xc000_000d } else { 0 }
}

/// BCRYPTPRIMITIVES' ProcessPrng, where Rust's programs get random bytes.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ProcessPrng(buf: *mut u8, len: usize) -> i32 {
    unsafe { CryptGenRandom(0, len as u32, buf) }
}
