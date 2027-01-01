//! SChannel: TLS 1.2 and 1.3 for clients behind SECUR32's functions. The
//! protocol is crates/tlsclient's (rustls with rs2's cryptography), whose
//! certificates a server may have is CRYPT32's (crypt32.rs).
//!
//! Like Windows, this checks a server's certificate by itself unless the
//! program says that it does so (SCH_CRED_MANUAL_CRED_VALIDATION): up to a
//! trusted root, for the name, and, where asked for, whether it was
//! withdrawn. That the server has the certificate's key is checked always.
//!
//! Not there: the server's half, certificates of the client, sessions that
//! go on later, and TLS before 1.2.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;

use authenticode::Trust;
use tlsclient::{AlertDescription, CipherSuite, Client, Error, HEAD, MOST, NamedGroup, ProtocolVersion, Refusal, Settings, record};

use crate::crypt32::{self, CryptMemAlloc, CryptMemFree, Refused, Withdrawal};
use crate::{PTR, at, cstr, wstr};

const OK: u32 = 0;
const SEC_I_CONTINUE_NEEDED: u32 = 0x0009_0312;
const SEC_I_CONTEXT_EXPIRED: u32 = 0x0009_0317;
const SEC_I_RENEGOTIATE: u32 = 0x0009_0321;
const SEC_E_INSUFFICIENT_MEMORY: u32 = 0x8009_0300;
const SEC_E_INVALID_HANDLE: u32 = 0x8009_0301;
const SEC_E_UNSUPPORTED_FUNCTION: u32 = 0x8009_0302;
const SEC_E_INTERNAL_ERROR: u32 = 0x8009_0304;
const SEC_E_SECPKG_NOT_FOUND: u32 = 0x8009_0305;
const SEC_E_INVALID_TOKEN: u32 = 0x8009_0308;
const SEC_E_NO_CREDENTIALS: u32 = 0x8009_030e;
const SEC_E_MESSAGE_ALTERED: u32 = 0x8009_030f;
const SEC_E_INCOMPLETE_MESSAGE: u32 = 0x8009_0318;
const SEC_E_BUFFER_TOO_SMALL: u32 = 0x8009_0321;
const SEC_E_WRONG_PRINCIPAL: u32 = 0x8009_0322;
const SEC_E_UNTRUSTED_ROOT: u32 = 0x8009_0325;
const SEC_E_ILLEGAL_MESSAGE: u32 = 0x8009_0326;
const SEC_E_CERT_UNKNOWN: u32 = 0x8009_0327;
const SEC_E_CERT_EXPIRED: u32 = 0x8009_0328;
const SEC_E_ENCRYPT_FAILURE: u32 = 0x8009_0329;
const SEC_E_ALGORITHM_MISMATCH: u32 = 0x8009_0331;
const SEC_E_CERT_WRONG_USAGE: u32 = 0x8009_0349;
const CRYPT_E_REVOKED: u32 = 0x8009_2010;
const CRYPT_E_NO_REVOCATION_CHECK: u32 = 0x8009_2012;
const CRYPT_E_REVOCATION_OFFLINE: u32 = 0x8009_2013;
const E_INVALIDARG: u32 = 0x8007_0057;

// ---- The package ----

const UNIFIED: &str = "Microsoft Unified Security Protocol Provider";
const SCHANNEL: &str = "Schannel";
const TOKEN_SIZE: u32 = 0x6000;

/// SecPkgInfo { capabilities, version, RPC's number, size of a token,
/// name, comment }, and the texts of `names`, in one piece of memory.
fn packages(names: &[&str], wide: bool) -> usize {
    const NAME: usize = at(12, 16);
    const SIZE: usize = NAME + 2 * PTR;
    let unit = if wide { 2 } else { 1 };
    let all: Vec<&str> = names.iter().flat_map(|n| [*n, "Schannel Security Package"]).collect();
    let length: usize = all.iter().map(|t| (t.len() + 1) * unit).sum();
    unsafe {
        let p = CryptMemAlloc((SIZE * names.len() + length) as u32);
        if p == 0 {
            return 0;
        }
        let mut text = p + SIZE * names.len();
        for (i, t) in all.iter().enumerate() {
            let info = p + SIZE * (i / 2);
            (info as *mut [u32; 3]).write([0x0001_07b3, 14 << 16 | 1, TOKEN_SIZE]);
            ((info + NAME + PTR * (i % 2)) as *mut usize).write(text);
            for c in t.bytes().chain([0]) {
                if wide { (text as *mut u16).write_unaligned(c as u16) } else { (text as *mut u8).write(c) };
                text += unit;
            }
        }
        p
    }
}

fn enumerate(count: *mut u32, list: *mut usize, wide: bool) -> u32 {
    let p = packages(&[UNIFIED, SCHANNEL], wide);
    if p == 0 {
        return SEC_E_INSUFFICIENT_MEMORY;
    }
    unsafe {
        *count = 2;
        *list = p;
    }
    OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn EnumerateSecurityPackagesA(count: *mut u32, list: *mut usize) -> u32 {
    enumerate(count, list, false)
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn EnumerateSecurityPackagesW(count: *mut u32, list: *mut usize) -> u32 {
    enumerate(count, list, true)
}

fn package(name: &str) -> Option<&'static str> {
    [UNIFIED, SCHANNEL].into_iter().find(|n| n.eq_ignore_ascii_case(name))
}

unsafe fn text(p: usize, wide: bool) -> String {
    if p == 0 {
        String::new()
    } else if wide {
        String::from_utf16_lossy(unsafe { wstr(p as *const u16) })
    } else {
        unsafe { cstr(p as *const u8) }.iter().map(|&b| b as char).collect()
    }
}

unsafe fn package_info(name: usize, out: *mut usize, wide: bool) -> u32 {
    let Some(n) = package(&unsafe { text(name, wide) }) else { return SEC_E_SECPKG_NOT_FOUND };
    unsafe { *out = packages(&[n], wide) };
    OK
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn QuerySecurityPackageInfoA(name: usize, out: *mut usize) -> u32 {
    unsafe { package_info(name, out, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn QuerySecurityPackageInfoW(name: usize, out: *mut usize) -> u32 {
    unsafe { package_info(name, out, true) }
}

/// What the functions here have given.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn FreeContextBuffer(p: usize) -> u32 {
    if p != 0 {
        unsafe { CryptMemFree(p) };
    }
    OK
}

// ---- Credentials ----

/// CredHandle and CtxtHandle: an address and what it is.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Handle {
    at: usize,
    kind: usize,
}

const CREDENTIALS: usize = 0x6465_7243;
const CONTEXT: usize = 0x7478_6e43;

/// What a program wants from its connections.
#[derive(Clone, Copy)]
struct Credentials {
    flags: u32,
    tls12: bool,
    tls13: bool,
}

// SCH_CRED_...
const NO_SERVERNAME_CHECK: u32 = 4;
const MANUAL_CRED_VALIDATION: u32 = 8;
const REVOCATION_CHECK_END_CERT: u32 = 0x100;
const REVOCATION_CHECK: u32 = 0x700;
const IGNORE_NO_REVOCATION_CHECK: u32 = 0x800;
const IGNORE_REVOCATION_OFFLINE: u32 = 0x1000;

// SP_PROT_TLS1_2_CLIENT, _TLS1_3_
const TLS12: u32 = 0x800;
const TLS13: u32 = 0x2000;

impl Credentials {
    /// SCHANNEL_CRED (version 4) and SCH_CREDENTIALS (5).
    unsafe fn read(d: usize) -> Result<Credentials, u32> {
        if d == 0 {
            return Ok(Credentials { flags: 0, tls12: true, tls13: true });
        }
        let int = |o: usize| unsafe { ((d + o) as *const u32).read_unaligned() };
        let pointer = |o: usize| unsafe { ((d + o) as *const usize).read_unaligned() };
        let (count, flags, protocols) = match int(0) {
            4 => {
                let wanted = int(at(32, 56));
                (int(4), int(at(48, 72)), if wanted == 0 { TLS12 | TLS13 } else { wanted })
            }
            5 => {
                // TLS_PARAMETERS { count and list of protocols they are
                // for, those not wanted, ... }: one for all.
                let (n, list) = (int(at(36, 56)), pointer(at(40, 64)));
                let off = if n != 0 && list != 0 { unsafe { ((list + at(8, 16)) as *const u32).read_unaligned() } } else { 0 };
                (int(8), int(at(32, 52)), !off)
            }
            _ => return Err(SEC_E_UNSUPPORTED_FUNCTION),
        };
        if count != 0 {
            crate::trace(b"w32adv: SChannel has no client certificates");
            return Err(SEC_E_NO_CREDENTIALS);
        }
        let c = Credentials { flags, tls12: protocols & TLS12 != 0, tls13: protocols & TLS13 != 0 };
        // (Older versions only: there is none that is safe.)
        if c.tls12 || c.tls13 { Ok(c) } else { Err(SEC_E_ALGORITHM_MISMATCH) }
    }
}

const NEVER: i64 = 0x7fff_ffff_ffff_ffff;

unsafe fn expires(p: *mut i64) {
    if !p.is_null() {
        unsafe { p.write_unaligned(NEVER) };
    }
}

unsafe fn acquire(name: usize, uses: u32, data: usize, out: *mut Handle, expiry: *mut i64, wide: bool) -> u32 {
    unsafe {
        if package(&text(name, wide)).is_none() {
            return SEC_E_SECPKG_NOT_FOUND;
        }
        // SECPKG_CRED_OUTBOUND
        if uses & 2 == 0 {
            return SEC_E_NO_CREDENTIALS;
        }
        if out.is_null() {
            return SEC_E_INVALID_HANDLE;
        }
        match Credentials::read(data) {
            Ok(c) => {
                out.write_unaligned(Handle { at: Box::into_raw(Box::new(c)) as usize, kind: CREDENTIALS });
                expires(expiry);
                OK
            }
            Err(e) => e,
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn AcquireCredentialsHandleA(_who: usize, package: usize, uses: u32, _logon: usize, data: usize, _key: usize, _arg: usize, out: *mut Handle, expiry: *mut i64) -> u32 {
    unsafe { acquire(package, uses, data, out, expiry, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn AcquireCredentialsHandleW(_who: usize, package: usize, uses: u32, _logon: usize, data: usize, _key: usize, _arg: usize, out: *mut Handle, expiry: *mut i64) -> u32 {
    unsafe { acquire(package, uses, data, out, expiry, true) }
}

unsafe fn take(h: *mut Handle, kind: usize) -> Option<usize> {
    unsafe {
        let v = (!h.is_null()).then(|| h.read_unaligned()).filter(|v| v.kind == kind && v.at != 0)?;
        h.write_unaligned(Handle { at: 0, kind: 0 });
        Some(v.at)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn FreeCredentialsHandle(h: *mut Handle) -> u32 {
    match unsafe { take(h, CREDENTIALS) } {
        Some(p) => unsafe { drop(Box::from_raw(p as *mut Credentials)) },
        None => return SEC_E_INVALID_HANDLE,
    }
    OK
}

// ---- Contexts ----

unsafe extern "stdcall" {
    #[link_name = "W32KERN.InitializeCriticalSection"]
    fn InitializeCriticalSection(c: *mut [usize; 8]);
    #[link_name = "W32KERN.EnterCriticalSection"]
    fn EnterCriticalSection(c: *mut [usize; 8]);
    #[link_name = "W32KERN.LeaveCriticalSection"]
    fn LeaveCriticalSection(c: *mut [usize; 8]);
    #[link_name = "W32KERN.DeleteCriticalSection"]
    fn DeleteCriticalSection(c: *mut [usize; 8]);
}

struct Context {
    /// (A program may send on one thread while another receives.)
    lock: [usize; 8],
    client: Client,
    /// The handshake is over, and the program knows.
    open: bool,
    /// ApplyControlToken: what is made next ends the connection.
    shut: bool,
}

/// A context while it is used.
struct Held(*mut Context);

impl Held {
    unsafe fn new(h: *const Handle) -> Option<Held> {
        unsafe {
            let v = (!h.is_null()).then(|| h.read_unaligned()).filter(|v| v.kind == CONTEXT && v.at != 0)?;
            let c = v.at as *mut Context;
            EnterCriticalSection(&raw mut (*c).lock);
            Some(Held(c))
        }
    }
    fn get(&mut self) -> &mut Context {
        unsafe { &mut *self.0 }
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        unsafe { LeaveCriticalSection(&raw mut (*self.0).lock) };
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DeleteSecurityContext(h: *mut Handle) -> u32 {
    let Some(p) = (unsafe { take(h, CONTEXT) }) else { return SEC_E_INVALID_HANDLE };
    unsafe {
        let mut c = Box::from_raw(p as *mut Context);
        DeleteCriticalSection(&mut c.lock);
    }
    OK
}

/// SecBuffer { size, type, data }
#[repr(C)]
#[derive(Clone, Copy)]
struct Buffer {
    cb: u32,
    kind: u32,
    p: usize,
}

const EMPTY: u32 = 0;
const DATA: u32 = 1;
const TOKEN: u32 = 2;
const MISSING: u32 = 4;
const EXTRA: u32 = 5;
const TRAILER: u32 = 6;
const HEADER: u32 = 7;
const APPLICATION_PROTOCOLS: u32 = 18;

/// The buffers of a SecBufferDesc { version, count, buffers }.
unsafe fn buffers<'a>(d: usize) -> &'a mut [Buffer] {
    if d == 0 {
        return &mut [];
    }
    unsafe {
        let (n, p) = (*((d + 4) as *const u32) as usize, *((d + 8) as *const usize));
        if p == 0 { &mut [] } else { core::slice::from_raw_parts_mut(p as *mut Buffer, n) }
    }
}

/// (The type's upper bits are attributes.)
fn find(b: &mut [Buffer], kind: u32) -> Option<&mut Buffer> {
    b.iter_mut().find(|b| b.kind & 0x0fff_ffff == kind)
}

impl Buffer {
    unsafe fn bytes<'a>(&self) -> &'a mut [u8] {
        if self.p == 0 { &mut [] } else { unsafe { core::slice::from_raw_parts_mut(self.p as *mut u8, self.cb as usize) } }
    }
    fn set(&mut self, kind: u32, p: usize, cb: usize) {
        *self = Buffer { cb: cb as u32, kind, p };
    }
}

fn status(e: Error) -> u32 {
    match e {
        Error::Refused(n) => n,
        Error::Certificate => SEC_E_CERT_UNKNOWN,
        Error::Alert(AlertDescription::UnrecognisedName) => SEC_E_WRONG_PRINCIPAL,
        Error::Alert(AlertDescription::ProtocolVersion) => SEC_E_UNSUPPORTED_FUNCTION,
        Error::Alert(_) | Error::Protocol => SEC_E_ILLEGAL_MESSAGE,
        Error::Decrypt => SEC_E_MESSAGE_ALTERED,
        Error::Incompatible => SEC_E_ALGORITHM_MISMATCH,
        Error::Random | Error::State => SEC_E_INTERNAL_ERROR,
    }
}

/// How long the record at the start of `d` is; too short to say so, or
/// for all of it: what is missing at least; or no TLS at all.
fn whole(d: &[u8]) -> Result<usize, (u32, usize)> {
    // change_cipher_spec to application_data, version 3.x
    if d.first().is_some_and(|t| !(20..=23).contains(t)) || d.get(1).is_some_and(|v| *v != 3) {
        return Err((SEC_E_INVALID_TOKEN, 0));
    }
    match record(d) {
        None => Err((SEC_E_INCOMPLETE_MESSAGE, HEAD - d.len())),
        Some(n) if n > HEAD + MOST + 2048 => Err((SEC_E_INVALID_TOKEN, 0)),
        Some(n) if n > d.len() => Err((SEC_E_INCOMPLETE_MESSAGE, n - d.len())),
        Some(n) => Ok(n),
    }
}

/// Is a server to be trusted that shows these certificates?
fn trust(all: &[Vec<u8>], stapled: &[u8], name: Option<&str>, flags: u32) -> Result<(), Refusal> {
    let revoked = (flags & REVOCATION_CHECK != 0).then_some(flags & REVOCATION_CHECK == REVOCATION_CHECK_END_CERT);
    match crypt32::check_server(all, name, revoked, stapled) {
        Ok(Withdrawal::Good) => Ok(()),
        Ok(Withdrawal::Withdrawn) => Err(Refusal::Revoked(CRYPT_E_REVOKED)),
        Ok(Withdrawal::NoList) if flags & IGNORE_NO_REVOCATION_CHECK != 0 => Ok(()),
        Ok(Withdrawal::NoList) => Err(Refusal::Other(CRYPT_E_NO_REVOCATION_CHECK)),
        Ok(Withdrawal::Unknown) if flags & IGNORE_REVOCATION_OFFLINE != 0 => Ok(()),
        Ok(Withdrawal::Unknown) => Err(Refusal::Other(CRYPT_E_REVOCATION_OFFLINE)),
        Err(Refused::Name) => Err(Refusal::WrongName(SEC_E_WRONG_PRINCIPAL)),
        Err(Refused::Chain(Trust::Expired)) => Err(Refusal::Expired(SEC_E_CERT_EXPIRED)),
        Err(Refused::Chain(Trust::WrongUsage)) => Err(Refusal::Other(SEC_E_CERT_WRONG_USAGE)),
        Err(Refused::Chain(Trust::UntrustedRoot | Trust::PartialChain)) => Err(Refusal::Unknown(SEC_E_UNTRUSTED_ROOT)),
        Err(Refused::Chain(_)) => Err(Refusal::Other(SEC_E_CERT_UNKNOWN)),
    }
}

/// The names in SEC_APPLICATION_PROTOCOLS { size, { kind (2: ALPN), size
/// of the list, the list } ... }.
fn protocols(d: &[u8]) -> Vec<Vec<u8>> {
    let mut v = Vec::new();
    let mut rest = d.get(4..).unwrap_or(&[]);
    while let (Some(kind), Some(n)) = (rest.get(..4), rest.get(4..6)) {
        let n = u16::from_le_bytes([n[0], n[1]]) as usize;
        let mut list = rest.get(6..6 + n).unwrap_or(&[]);
        if kind == [2, 0, 0, 0] {
            while let Some(name) = list.first().and_then(|&n| list.get(1..1 + n as usize)).filter(|n| !n.is_empty()) {
                v.push(name.to_vec());
                list = &list[1 + name.len()..];
            }
        }
        rest = rest.get(6 + n..).unwrap_or(&[]);
    }
    v
}

// ISC_REQ_... and ISC_RET_...
const ALLOCATE_MEMORY: u32 = 0x100;
const REQ_MANUAL_CRED_VALIDATION: u32 = 0x8_0000;
/// Replay and sequence detection, confidentiality, the credentials given,
/// memory, errors as messages, a stream, integrity: what there is anyway.
const GIVEN: u32 = 0x1_c19c;

/// `output` to the program's buffer.
unsafe fn give(output: &mut Vec<u8>, desc: usize, request: u32) -> u32 {
    let list = unsafe { buffers(desc) };
    let token = if list.iter().any(|b| b.kind & 0x0fff_ffff == TOKEN) { TOKEN } else { EMPTY };
    let Some(b) = find(list, token) else { return if output.is_empty() { OK } else { SEC_E_INVALID_TOKEN } };
    unsafe {
        if request & ALLOCATE_MEMORY != 0 {
            *b = Buffer { cb: 0, kind: TOKEN, p: 0 };
            if output.is_empty() {
                return OK;
            }
            b.p = CryptMemAlloc(output.len() as u32);
            if b.p == 0 {
                return SEC_E_INSUFFICIENT_MEMORY;
            }
        } else if (b.cb as usize) < output.len() {
            return SEC_E_BUFFER_TOO_SMALL;
        }
        b.cb = output.len() as u32;
        b.bytes().copy_from_slice(output);
        output.clear();
    }
    OK
}

#[allow(clippy::too_many_arguments)]
unsafe fn initialize(cred: *const Handle, ctx: *const Handle, target: usize, request: u32, input: usize, new: *mut Handle, output: usize, attributes: *mut u32, expiry: *mut i64, wide: bool) -> u32 {
    unsafe {
        let old = if ctx.is_null() { Handle { at: 0, kind: 0 } } else { ctx.read_unaligned() };
        let handle = if old.kind == CONTEXT {
            old
        } else {
            let cred = match (!cred.is_null()).then(|| cred.read_unaligned()).filter(|c| c.kind == CREDENTIALS && c.at != 0) {
                Some(c) if !new.is_null() => *(c.at as *const Credentials),
                _ => return SEC_E_INVALID_HANDLE,
            };
            let host = Some(text(target, wide)).filter(|t| !t.is_empty());
            let name = host.clone().filter(|_| cred.flags & NO_SERVERNAME_CHECK == 0);
            let manual = cred.flags & MANUAL_CRED_VALIDATION != 0 || request & REQ_MANUAL_CRED_VALIDATION != 0;
            let settings = Settings {
                host,
                protocols: find(buffers(input), APPLICATION_PROTOCOLS).map_or(Vec::new(), |b| protocols(b.bytes())),
                tls12: cred.tls12,
                tls13: cred.tls13,
                random: crate::crypto::random_keys,
                trust: Box::new(move |all, stapled| if manual { Ok(()) } else { trust(all, stapled, name.as_deref(), cred.flags) }),
            };
            let client = match Client::new(settings) {
                Ok(c) => c,
                Err(e) => return status(e),
            };
            let p = Box::into_raw(Box::new(Context { lock: [0; 8], client, open: false, shut: false }));
            InitializeCriticalSection(&raw mut (*p).lock);
            Handle { at: p as usize, kind: CONTEXT }
        };
        let fresh = old.kind != CONTEXT;
        let Some(mut held) = Held::new(&handle) else { return SEC_E_INVALID_HANDLE };
        let c = held.get();
        if !new.is_null() {
            new.write_unaligned(handle);
        }
        if !attributes.is_null() {
            *attributes = request & GIVEN;
        }
        expires(expiry);
        if c.shut {
            c.shut = false;
            if let Err(e) = c.client.close() {
                // (Nothing was open yet: nothing is to be said.)
                crate::trace(b"w32adv: SChannel: nothing to close");
                let _ = e;
            }
            return give(&mut c.client.output, output, request);
        }
        let mut result = if c.open { OK } else { SEC_I_CONTINUE_NEEDED };
        if !fresh {
            let list = buffers(input);
            let d: &[u8] = find(list, TOKEN).map_or(&[], |b| b.bytes());
            let (mut used, mut missing) = (0, 0);
            while c.client.handshaking() {
                match whole(&d[used..]) {
                    Ok(n) => {
                        let r = c.client.feed(&d[used..used + n]);
                        used += n;
                        if let Err(e) = r {
                            result = status(e);
                            break;
                        }
                    }
                    // (The rest goes back; it comes again with more.)
                    Err((e, n)) if used == 0 || e != SEC_E_INCOMPLETE_MESSAGE => {
                        (result, missing) = (e, n);
                        break;
                    }
                    Err(_) => break,
                }
            }
            if result == SEC_I_CONTINUE_NEEDED && !c.client.handshaking() {
                c.open = true;
                result = OK;
            }
            if let Some(b) = find(list, EMPTY) {
                if missing > 0 {
                    b.set(MISSING, 0, missing);
                } else if used < d.len() && result & 0x8000_0000 == 0 {
                    b.set(EXTRA, d.as_ptr() as usize + used, d.len() - used);
                }
            }
            if result == SEC_E_INCOMPLETE_MESSAGE {
                return result;
            }
        }
        // (An error's alert is for the server, too.)
        match give(&mut c.client.output, output, request) {
            OK => result,
            e if result & 0x8000_0000 == 0 => e,
            _ => result,
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn InitializeSecurityContextA(cred: *const Handle, ctx: *const Handle, target: usize, request: u32, _r1: u32, _rep: u32, input: usize, _r2: u32, new: *mut Handle, output: usize, attributes: *mut u32, expiry: *mut i64) -> u32 {
    unsafe { initialize(cred, ctx, target, request, input, new, output, attributes, expiry, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn InitializeSecurityContextW(cred: *const Handle, ctx: *const Handle, target: usize, request: u32, _r1: u32, _rep: u32, input: usize, _r2: u32, new: *mut Handle, output: usize, attributes: *mut u32, expiry: *mut i64) -> u32 {
    unsafe { initialize(cred, ctx, target, request, input, new, output, attributes, expiry, true) }
}

/// SCHANNEL_SHUTDOWN (1): the next InitializeSecurityContext makes the
/// message that ends the connection. Alerts (2) and what to do about
/// sessions (3) are taken and not used.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn ApplyControlToken(ctx: *const Handle, input: usize) -> u32 {
    unsafe {
        let Some(mut held) = Held::new(ctx) else { return SEC_E_INVALID_HANDLE };
        let Some(b) = find(buffers(input), TOKEN).filter(|b| b.cb >= 4) else { return SEC_E_INVALID_TOKEN };
        match (b.p as *const u32).read_unaligned() {
            1 => held.get().shut = true,
            2 | 3 => {}
            _ => return SEC_E_UNSUPPORTED_FUNCTION,
        }
    }
    OK
}

// ---- Data ----

/// What comes before and after a record's data. After: in TLS 1.3 with
/// room for a message that changes the keys.
fn around(c: &Client) -> (usize, usize) {
    if c.version() == Some(ProtocolVersion::TLSv1_3) { (HEAD, 17 + 27) } else { (HEAD + 8, 16) }
}

/// Buffers: a header, the data (encrypted where it is), a trailer. What is
/// to be sent are the three one after the other.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn EncryptMessage(ctx: *const Handle, _qop: u32, message: usize, _seq: u32) -> u32 {
    unsafe {
        let Some(mut held) = Held::new(ctx) else { return SEC_E_INVALID_HANDLE };
        let c = held.get();
        if !c.open {
            return SEC_E_INTERNAL_ERROR;
        }
        let list = buffers(message);
        let place = |k: u32| list.iter().position(|b| b.kind & 0x0fff_ffff == k);
        let (Some(h), Some(d), Some(t)) = (place(HEADER), place(DATA), place(TRAILER)) else { return SEC_E_INVALID_TOKEN };
        let (before, after) = around(&c.client);
        let n = list[d].cb as usize;
        if n > MOST {
            return SEC_E_ENCRYPT_FAILURE;
        }
        // (The room for keys is missed only when they change.)
        if (list[h].cb as usize) < before || (list[t].cb as usize) < after.min(17) {
            return SEC_E_BUFFER_TOO_SMALL;
        }
        if c.client.send(list[d].bytes()).is_err() {
            c.client.output.clear();
            return SEC_E_ENCRYPT_FAILURE;
        }
        let out = core::mem::take(&mut c.client.output);
        let (a, b) = (before.min(out.len()), (before + n).min(out.len()));
        if out.len() - b > list[t].cb as usize {
            return SEC_E_BUFFER_TOO_SMALL;
        }
        for (i, part) in [(h, &out[..a]), (d, &out[a..b]), (t, &out[b..])] {
            list[i].cb = part.len() as u32;
            list[i].bytes().copy_from_slice(part);
        }
    }
    OK
}

/// Buffers: what came, and three empty ones, which become the first
/// record's data (where it was), its trailer and what follows it.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn DecryptMessage(ctx: *const Handle, message: usize, _seq: u32, qop: *mut u32) -> u32 {
    unsafe {
        let Some(mut held) = Held::new(ctx) else { return SEC_E_INVALID_HANDLE };
        let c = held.get();
        if !c.open {
            return SEC_E_INTERNAL_ERROR;
        }
        if !qop.is_null() {
            *qop = 0;
        }
        let list = buffers(message);
        let Some(first) = list.iter().position(|b| b.kind & 0x0fff_ffff == DATA) else { return SEC_E_INVALID_TOKEN };
        let (start, d) = (list[first].p, list[first].bytes());
        let mut empty = (0..list.len()).filter(|&i| list[i].kind & 0x0fff_ffff == EMPTY).collect::<Vec<_>>().into_iter();
        let n = match whole(d) {
            Ok(n) => n,
            Err((e, missing)) => {
                if let Some(i) = empty.next().filter(|_| missing > 0) {
                    list[i].set(MISSING, 0, missing);
                }
                return e;
            }
        };
        if let Err(e) = c.client.feed(&d[..n]) {
            return status(e);
        }
        let data = core::mem::take(&mut c.client.data);
        let before = around(&c.client).0.min(n);
        if data.len() > n - before {
            // (Cannot be: a record's data is shorter than the record.)
            return SEC_E_INTERNAL_ERROR;
        }
        d[before..before + data.len()].copy_from_slice(&data);
        list[first].set(HEADER, start, before);
        if let Some(i) = empty.next() {
            list[i].set(DATA, start + before, data.len());
        }
        if let Some(i) = empty.next() {
            list[i].set(TRAILER, start + before + data.len(), n - before - data.len());
        }
        if let Some(i) = empty.next().filter(|_| n < d.len()) {
            list[i].set(EXTRA, start + n, d.len() - n);
        }
        if c.client.closed {
            SEC_I_CONTEXT_EXPIRED
        } else if !c.client.output.is_empty() {
            // Something is to be said to the server: the next
            // InitializeSecurityContext has it.
            SEC_I_RENEGOTIATE
        } else {
            OK
        }
    }
}

// ---- Questions ----

/// A suite's cipher's bits, its name and CALG_, and its hash's bits.
fn cipher(c: &Client) -> (u32, u32, u32) {
    match c.suite() {
        Some(CipherSuite::TLS13_AES_256_GCM_SHA384 | CipherSuite::TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384 | CipherSuite::TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384) => (256, 0x6610, 384),
        _ => (128, 0x660e, 256),
    }
}

fn exchange(c: &Client) -> (u32, &'static str) {
    match c.group() {
        Some(NamedGroup::X25519) => (255, "ECDH_X25519"),
        Some(NamedGroup::secp384r1) => (384, "ECDH_P384"),
        _ => (256, "ECDH_P256"),
    }
}

fn protocol(c: &Client) -> u32 {
    if c.version() == Some(ProtocolVersion::TLSv1_3) { TLS13 } else { TLS12 }
}

unsafe fn query(ctx: *const Handle, what: u32, out: usize, wide: bool) -> u32 {
    let Some(mut held) = (unsafe { Held::new(ctx) }) else { return SEC_E_INVALID_HANDLE };
    if out == 0 {
        return E_INVALIDARG;
    }
    let c = held.get();
    let client = &c.client;
    let ints = |v: &[u32]| {
        unsafe { core::ptr::copy_nonoverlapping(v.as_ptr() as *const u8, out as *mut u8, 4 * v.len()) };
        OK
    };
    let pointer = |v: usize| {
        unsafe { (out as *mut usize).write_unaligned(v) };
        if v == 0 { SEC_E_INSUFFICIENT_MEMORY } else { OK }
    };
    let (before, after) = around(client);
    match what {
        // SECPKG_ATTR_SIZES, _STREAM_SIZES
        0 => ints(&[TOKEN_SIZE, 0, 1, (before + after) as u32]),
        4 if !c.open => SEC_E_INVALID_HANDLE,
        4 => ints(&[before as u32, after as u32, MOST as u32, 4, 1]),
        // _PACKAGE_INFO
        10 => pointer(packages(&[UNIFIED], wide)),
        // _ENDPOINT_BINDINGS: SEC_CHANNEL_BINDINGS with the certificate's
        // hash (RFC 5929)
        26 => {
            let Some(own) = client.certificates().into_iter().next() else { return SEC_E_INVALID_HANDLE };
            let hash = authenticode::Cert::parse(&own).and_then(|c| authenticode::der::read(authenticode::der::read(&c.algorithm)?.body).and_then(|o| authenticode::Hash::of(o.body)));
            let hash = hash.filter(|h| !matches!(h, authenticode::Hash::Md5 | authenticode::Hash::Sha1)).unwrap_or(authenticode::Hash::Sha256);
            let data = [&b"tls-server-end-point:"[..], &hash.digest(&own)].concat();
            unsafe {
                let p = CryptMemAlloc(32 + data.len() as u32);
                if p == 0 {
                    return SEC_E_INSUFFICIENT_MEMORY;
                }
                (p as *mut [u32; 8]).write_unaligned([0, 0, 0, 0, 0, 0, data.len() as u32, 32]);
                core::ptr::copy_nonoverlapping(data.as_ptr(), (p + 32) as *mut u8, data.len());
                (out as *mut u32).write_unaligned(32 + data.len() as u32);
                ((out + PTR) as *mut usize).write_unaligned(p);
            }
            OK
        }
        // _APPLICATION_PROTOCOL { status, kind, size, name of 255 }
        35 => {
            let mut b = [0u8; 264];
            if let Some(p) = client.protocol().filter(|p| p.len() < 256) {
                (b[0], b[4], b[8]) = (1, 2, p.len() as u8);
                b[9..9 + p.len()].copy_from_slice(p);
            }
            unsafe { (out as *mut [u8; 264]).write_unaligned(b) };
            OK
        }
        // _REMOTE_CERT_CONTEXT, _LOCAL_
        0x53 => match crypt32::server_context(&client.certificates()) {
            Some(p) => pointer(p),
            None => SEC_E_INVALID_HANDLE,
        },
        0x54 => SEC_E_NO_CREDENTIALS,
        // _CONNECTION_INFO { protocol, cipher, its bits, hash, its bits,
        // CALG_ECDH_EPHEM, its bits }
        0x5a => ints(&[protocol(client), cipher(client).1, cipher(client).0, 0, 0, 0xae06, exchange(client).0]),
        // _CIPHER_INFO { version, protocol, suite, suite, name, cipher,
        // bits, block, hash, bits, exchange, bits from and to, certificate,
        // kind of key }, the texts of 64 characters
        0x64 => {
            let Some(suite) = client.suite() else { return SEC_E_INVALID_HANDLE };
            let number = u16::from(suite) as u32;
            let version = if protocol(client) == TLS13 { 0x304 } else { 0x303 };
            let (bits, _, hash) = cipher(client);
            let key = if alloc::format!("{suite:?}").contains("RSA_WITH") { "RSA" } else { "ECDSA" };
            let name = alloc::format!("{suite:?}").replace("TLS13_", "TLS_");
            let mut b: Vec<u8> = Vec::new();
            let int = |b: &mut Vec<u8>, v: &[u32]| b.extend(v.iter().flat_map(|v| v.to_le_bytes()));
            let word = |b: &mut Vec<u8>, t: &str| {
                let end = b.len() + 128;
                b.extend(t.encode_utf16().take(63).flat_map(u16::to_le_bytes));
                b.resize(end, 0);
            };
            int(&mut b, &[1, version, number, number]);
            word(&mut b, &name);
            word(&mut b, "AES");
            int(&mut b, &[bits, 16]);
            word(&mut b, if hash == 384 { "SHA384" } else { "SHA256" });
            int(&mut b, &[hash]);
            word(&mut b, if version == 0x304 { "" } else { exchange(client).1.split('_').next().unwrap_or("") });
            int(&mut b, &[exchange(client).0, exchange(client).0]);
            word(&mut b, if version == 0x304 { "" } else { key });
            int(&mut b, &[0]);
            unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), out as *mut u8, b.len()) };
            OK
        }
        _ => {
            crate::trace(alloc::format!("w32adv: SChannel: no attribute {what:#x}").as_bytes());
            SEC_E_UNSUPPORTED_FUNCTION
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn QueryContextAttributesA(ctx: *const Handle, what: u32, out: usize) -> u32 {
    unsafe { query(ctx, what, out, false) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn QueryContextAttributesW(ctx: *const Handle, what: u32, out: usize) -> u32 {
    unsafe { query(ctx, what, out, true) }
}
