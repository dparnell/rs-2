//! WINTRUST: WinVerifyTrust on files, what it found out (the state that
//! WTHelper... read), and the lists of withdrawn certificates it asks for
//! when a program wants that.

use super::*;
use authenticode::crl;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.WriteFile"]
    fn WriteFile(h: u32, buf: *const u8, n: u32, got: *mut u32, ov: usize) -> i32;
    #[link_name = "W32KERN.CreateDirectoryW"]
    fn CreateDirectoryW(path: *const u16, security: usize) -> i32;
    #[link_name = "W32KERN.GetWindowsDirectoryW"]
    fn GetWindowsDirectoryW(buf: *mut u16, n: u32) -> u32;
}

/// WINTRUST_ACTION_GENERIC_VERIFY_V2, and the same for a chain, a driver
/// and a published program (SOFTPUB's).
const GENERIC_VERIFY: [u32; 4] = [0x00aa_c56b, 0x11d0_cd44, 0xc000_c28c, 0xee95_c24f];
const PUBLISHED: [u32; 4] = [0x64b9_d180, 0x11cf_8da2, 0xaa00_3687, 0xee56_a700];

// WINTRUST_DATA { size, 2 pointers, what to show, revocation (1: check the
// chain), kind (1: a file), it, the state's action, the state, URL, flags,
// context }
const REVOCATION: usize = at(16, 28);
const KIND: usize = at(20, 32);
const ACTION: usize = KIND + 2 * PTR;
const STATE: usize = ACTION + PTR;
const FLAGS: usize = STATE + 2 * PTR;
const VERIFY: u32 = 1;
const CLOSE: u32 = 2;

/// CRYPT_PROVIDER_CERT
#[repr(C)]
struct ProvCert {
    size: u32,
    cert: usize,
    commercial: u32,
    trusted_root: u32,
    self_signed: u32,
    test: u32,
    revoked_reason: u32,
    confidence: u32,
    error: u32,
    list: usize,
    list_signer: u32,
    list_context: usize,
    list_error: u32,
    cyclic: u32,
    element: usize,
}

/// CRYPT_PROVIDER_SGNR
#[repr(C)]
struct ProvSigner {
    size: u32,
    as_of: [u32; 2],
    count: u32,
    certs: usize,
    kind: u32,
    signer: usize,
    error: u32,
    counter_count: u32,
    counter: usize,
    chain: usize,
}

/// CRYPT_PROVIDER_DATA up to its signers, and what is behind it. (No
/// message or store handles.)
#[repr(C)]
struct State {
    size: u32,
    data: usize,
    opened: u32,
    window: usize,
    action: usize,
    provider: usize,
    error: u32,
    settings: [u32; 2],
    functions: usize,
    step_errors: [usize; 2],
    stores: [usize; 2],
    encoding: u32,
    message: usize,
    signer_count: u32,
    signers: usize,
    signer: ProvSigner,
    certs: Vec<ProvCert>,
    info: Vec<u64>,
}

const _: () = assert!(size_of::<ProvCert>() == at(60, 88) && size_of::<ProvSigner>() == at(44, 64) && core::mem::offset_of!(State, signers) == at(68, 128));

/// WinVerifyTrust: is a file's Authenticode signature good, and its
/// signer's certificate from a root that is trusted? Nothing is shown.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WinVerifyTrust(_hwnd: u32, action: *const [u32; 4], data: *mut u32) -> i32 {
    let t = unsafe { verify_trust(action, data) };
    crate::set_error(t);
    t as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WinVerifyTrustEx(hwnd: u32, action: *const [u32; 4], data: *mut u32) -> i32 {
    unsafe { WinVerifyTrust(hwnd, action, data) }
}

unsafe fn verify_trust(action: *const [u32; 4], data: *mut u32) -> u32 {
    unsafe {
        let a = action.read_unaligned();
        if a[0] != GENERIC_VERIFY[0] && a[0] != PUBLISHED[0] {
            return 0x800b_0002; // TRUST_E_ACTION_UNKNOWN
        }
        if data.is_null() || (*data as usize) < at(40, 72) {
            return E_INVALIDARG;
        }
        let action = *data.byte_add(ACTION);
        if action == CLOSE {
            let h = addr(data, STATE);
            if h != 0 {
                (data.byte_add(STATE) as *mut usize).write_unaligned(0);
                close(h);
            }
            return 0;
        }
        if *data.byte_add(KIND) != 1 {
            return 0x800b_0003; // TRUST_E_SUBJECT_FORM_UNKNOWN
        }
        // WINTRUST_FILE_INFO { size, path, handle, subject }
        let f = addr(data, KIND + PTR) as *const u32;
        let Some(mut file) = File::open(addr(f, PTR) as *const u16, addr(f, 2 * PTR) as u32) else { return 0x8009_2003 /* CRYPT_E_FILE_ERROR */ };
        let found = authenticode::file::verify(&mut file, &roots(), now());
        let error = match &found {
            Ok((_, v)) => {
                let flags = if *data as usize >= FLAGS + 4 { *data.byte_add(FLAGS) } else { 0 };
                withdrawn(v, *data.byte_add(REVOCATION), flags)
            }
            Err(e) => match e {
                Trust::Ok => 0,
                Trust::NoSignature => 0x800b_0100,
                Trust::BadDigest => 0x8009_6010,
                Trust::BadSignature => 0x8009_6004,
                Trust::UntrustedRoot => 0x800b_0109,
                Trust::PartialChain => 0x800b_010a,
                Trust::Expired => 0x800b_0101,
                Trust::WrongUsage => 0x800b_0110,
            },
        };
        if action == VERIFY {
            let s = state(found.ok(), error);
            (data.byte_add(STATE) as *mut usize).write_unaligned(s);
        }
        error
    }
}

/// The answer about withdrawn certificates, if it is wanted: by
/// WTD_REVOKE_WHOLECHAIN or the flags WTD_REVOCATION_CHECK_NONE (0x10),
/// _END_CERT (0x20), _CHAIN (0x40), _CHAIN_EXCLUDE_ROOT (0x80). Who asks
/// and cannot be told gets an error (Windows' settings let such pass for
/// some programs).
fn withdrawn(v: &authenticode::Verified, whole: u32, flags: u32) -> u32 {
    if flags & 0x10 != 0 || whole != 1 && flags & 0xe0 == 0 {
        return 0;
    }
    // WTD_CACHE_ONLY_URL_RETRIEVAL
    let mut lists = Lists { online: flags & 0x1000 == 0, stapled: None };
    match crl::check(&v.chain, flags & 0xe0 == 0x20, v.time, now(), &mut lists) {
        crl::Status::Good => 0,
        crl::Status::Withdrawn => 0x800b_010c, // CERT_E_REVOKED
        crl::Status::NoList => 0x8009_2012,    // CRYPT_E_NO_REVOCATION_CHECK
        crl::Status::Unknown => 0x800b_010e,   // CERT_E_REVOCATION_FAILURE
    }
}

// ---- The state ----

fn state(found: Option<(Signed, authenticode::Verified)>, error: u32) -> usize {
    let signer = ProvSigner { size: size_of::<ProvSigner>() as u32, as_of: [0; 2], count: 0, certs: 0, kind: 0, signer: 0, error: 0, counter_count: 0, counter: 0, chain: 0 };
    let mut b = Box::new(State {
        size: at(140, 232) as u32,
        data: 0,
        opened: 0,
        window: 0,
        action: 0,
        provider: 0,
        error,
        settings: [0; 2],
        functions: 0,
        step_errors: [0; 2],
        stores: [0; 2],
        encoding: X509_ASN | PKCS7_ASN,
        message: 0,
        signer_count: 0,
        signers: 0,
        signer,
        certs: Vec::new(),
        info: Vec::new(),
    });
    if let Some((signed, v)) = found {
        let when = v.time.unwrap_or_else(now);
        let chain = new_chain(v.chain, Trust::Ok, when);
        for e in unsafe { &(*(chain as *const Chain)).elements } {
            let own = unsafe { cert_of(e.cert) }.is_some_and(|c| c.self_signed()) as u32;
            // Confidence: the signature, time, nesting and hash are good.
            b.certs.push(ProvCert {
                size: size_of::<ProvCert>() as u32,
                cert: e.cert,
                commercial: 0,
                trusted_root: 0,
                self_signed: own,
                test: 0,
                revoked_reason: 0,
                confidence: 0x1111_0000,
                error: 0,
                list: 0,
                list_signer: 0,
                list_context: 0,
                list_error: 0,
                cyclic: 0,
                element: e as *const Element as usize,
            });
        }
        if let Some(c) = b.certs.last_mut() {
            c.trusted_root = 1;
        }
        let make = |base: usize| {
            let mut o = Out::new(base, SIGNER_INFO);
            o.signer(0, &signed.signers[v.signer]);
            o.v
        };
        b.info = vec![0; make(0).len().div_ceil(8)];
        let p = b.info.as_mut_ptr() as *mut u8;
        let bytes = make(p as usize);
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), p, bytes.len()) };
        b.signer.as_of = [when as u32, (when >> 32) as u32];
        b.signer.count = b.certs.len() as u32;
        b.signer.certs = b.certs.as_ptr() as usize;
        b.signer.signer = p as usize;
        b.signer.chain = chain;
        b.signer.error = error;
        b.signer_count = 1;
        b.signers = &b.signer as *const ProvSigner as usize;
    }
    Box::into_raw(b) as usize
}

unsafe fn close(h: usize) {
    unsafe {
        let s = Box::from_raw(h as *mut State);
        CertFreeCertificateChain(s.signer.chain);
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn WTHelperProvDataFromStateData(state: usize) -> usize {
    state
}

/// The state's signer (there is one, and no countersigners are given).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WTHelperGetProvSignerFromChain(data: usize, signer: u32, counter: i32, _which: u32) -> usize {
    if data == 0 || counter != 0 {
        return 0;
    }
    let s = unsafe { &*(data as *const State) };
    if signer < s.signer_count { s.signers } else { 0 }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WTHelperGetProvCertFromChain(signer: usize, which: u32) -> usize {
    if signer == 0 {
        return 0;
    }
    let s = unsafe { &*(signer as *const ProvSigner) };
    if which < s.count { s.certs + which as usize * size_of::<ProvCert>() } else { 0 }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn WTHelperCertIsSelfSigned(_encoding: u32, info: *const u32) -> i32 {
    !info.is_null() as i32 & unsafe { blob(info.byte_add(CERT_ISSUER)) == blob(info.byte_add(CERT_ISSUER + BLOB + at(16, 16))) } as i32
}

// ---- Lists of withdrawn certificates ----

/// Kept in the Windows directory's CRLCACHE, a file for each address.
/// (They are signed: whoever changes one only makes it no good.)
pub(super) struct Lists {
    pub online: bool,
    /// An answer that came with the first certificate.
    pub stapled: Option<Vec<u8>>,
}

fn kept_name(address: &str, make: bool) -> Vec<u16> {
    let mut v = vec![0u16; 260];
    let n = unsafe { GetWindowsDirectoryW(v.as_mut_ptr(), 260) } as usize;
    v.truncate(n.min(259));
    v.extend("\\CRLCACHE".encode_utf16());
    if make {
        v.push(0);
        unsafe { CreateDirectoryW(v.as_ptr(), 0) };
        v.pop();
    }
    let h = Hash::Sha256.digest(address.as_bytes());
    v.extend(alloc::format!("\\{:02X}{:02X}{:02X}{:02X}.CRL\0", h[0], h[1], h[2], h[3]).encode_utf16());
    v
}

const MOST: u64 = 32 << 20;

impl crl::Source for Lists {
    fn stapled(&mut self) -> Option<Vec<u8>> {
        self.stapled.take()
    }
    fn kept(&mut self, address: &str) -> Option<Vec<u8>> {
        let mut f = unsafe { File::open(kept_name(address, false).as_ptr(), 0) }?;
        if f.size > MOST {
            return None;
        }
        let mut v = vec![0; f.size as usize];
        f.read_at(0, &mut v).then_some(v)
    }
    fn fetch(&mut self, address: &str) -> Option<Vec<u8>> {
        if self.online { http::get(address) } else { None }
    }
    fn keep(&mut self, address: &str, list: &[u8]) {
        unsafe {
            // GENERIC_WRITE, CREATE_ALWAYS
            let h = CreateFileW(kept_name(address, true).as_ptr(), 0x4000_0000, 0, 0, 2, 0x80, 0);
            if h != u32::MAX {
                let mut n = 0;
                WriteFile(h, list.as_ptr(), list.len() as u32, &mut n, 0);
                CloseHandle(h);
            }
        }
    }
}

mod http {
    //! Enough of HTTP for a file: GET, one answer, a few redirections.
    use super::*;

    type Fn2 = unsafe extern "stdcall" fn(u32, *mut u8) -> i32;
    type Socket = unsafe extern "stdcall" fn(i32, i32, i32) -> usize;
    type Connect = unsafe extern "stdcall" fn(u32, *const u8, i32) -> i32;
    type Move = unsafe extern "stdcall" fn(u32, *mut u8, i32, i32) -> i32;
    type Option5 = unsafe extern "stdcall" fn(u32, i32, i32, *const u8, i32) -> i32;
    type Close = unsafe extern "stdcall" fn(u32) -> i32;
    type Host = unsafe extern "stdcall" fn(*const u8) -> *mut u8;
    type Cleanup = unsafe extern "stdcall" fn() -> i32;

    /// W32SOCK is loaded when it is wanted: few programs check
    /// signatures, all load this DLL.
    struct Net {
        cleanup: Cleanup,
        socket: Socket,
        connect: Connect,
        send: Move,
        recv: Move,
        option: Option5,
        close: Close,
        host: Host,
    }

    impl Net {
        fn new() -> Option<Net> {
            let (mut m, mut bad) = (0u32, [0u8; 16]);
            if unsafe { os2::DosLoadModule(bad.as_mut_ptr(), 16, b"W32SOCK\0".as_ptr(), &mut m) } != 0 {
                return None;
            }
            let f = |name: &[u8]| {
                let mut p = 0usize;
                (unsafe { os2::DosQueryProcAddr(m, 0, name.as_ptr(), &mut p) } == 0).then_some(p)
            };
            unsafe {
                use core::mem::transmute;
                let start: Fn2 = transmute(f(b"WSAStartup\0")?);
                let n = Net {
                    cleanup: transmute::<usize, Cleanup>(f(b"WSACleanup\0")?),
                    socket: transmute::<usize, Socket>(f(b"socket\0")?),
                    connect: transmute::<usize, Connect>(f(b"connect\0")?),
                    send: transmute::<usize, Move>(f(b"send\0")?),
                    recv: transmute::<usize, Move>(f(b"recv\0")?),
                    option: transmute::<usize, Option5>(f(b"setsockopt\0")?),
                    close: transmute::<usize, Close>(f(b"closesocket\0")?),
                    host: transmute::<usize, Host>(f(b"gethostbyname\0")?),
                };
                let mut data = [0u64; 64];
                (start(0x202, data.as_mut_ptr() as *mut u8) == 0).then_some(n)
            }
        }

        fn exchange(&self, host: &str, port: u16, request: &str) -> Option<Vec<u8>> {
            let name = [host.as_bytes(), b"\0"].concat();
            unsafe {
                // hostent { name, aliases, type and length, addresses }
                let h = (self.host)(name.as_ptr());
                if h.is_null() {
                    return None;
                }
                let first = *(*(h.add(at(12, 24)) as *const *const *const [u8; 4]));
                if first.is_null() {
                    return None;
                }
                let mut a = [0u8; 16];
                a[0] = 2;
                a[2..4].copy_from_slice(&port.to_be_bytes());
                a[4..8].copy_from_slice(&*first);
                let s = (self.socket)(2, 1, 6) as u32;
                if s == u32::MAX {
                    return None;
                }
                // SO_SNDTIMEO and SO_RCVTIMEO, 15 s
                for o in [0x1005, 0x1006] {
                    (self.option)(s, 0xffff, o, &15_000u32 as *const u32 as *const u8, 4);
                }
                let mut all = Vec::new();
                let mut whole = false;
                let mut r = request.as_bytes().to_vec();
                if (self.connect)(s, a.as_ptr(), 16) == 0 && (self.send)(s, r.as_mut_ptr(), r.len() as i32, 0) == r.len() as i32 {
                    let mut b = vec![0u8; 16384];
                    loop {
                        let n = (self.recv)(s, b.as_mut_ptr(), b.len() as i32, 0);
                        if n <= 0 {
                            whole = n == 0;
                            break;
                        }
                        all.extend_from_slice(&b[..n as usize]);
                        if all.len() as u64 > MOST {
                            break;
                        }
                    }
                }
                (self.close)(s);
                whole.then_some(all)
            }
        }
    }

    impl Drop for Net {
        fn drop(&mut self) {
            unsafe { (self.cleanup)() };
        }
    }

    pub fn get(address: &str) -> Option<Vec<u8>> {
        let net = Net::new()?;
        let mut address = String::from(address);
        for _ in 0..4 {
            if !address.get(..7)?.eq_ignore_ascii_case("http://") {
                return None;
            }
            let rest = &address[7..];
            let (site, path) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
            let (host, port) = site.split_once(':').map_or(Some((site, 80)), |(h, p)| Some((h, p.parse().ok()?)))?;
            let path = if path.is_empty() { "/" } else { path };
            let r = net.exchange(host, port, &alloc::format!("GET {path} HTTP/1.0\r\nHost: {site}\r\nUser-Agent: Microsoft-CryptoAPI/10.0\r\nAccept: */*\r\nConnection: close\r\n\r\n"))?;
            let end = r.windows(4).position(|w| w == b"\r\n\r\n")?;
            let head = String::from_utf8_lossy(&r[..end]).into_owned();
            let field = |name: &str| head.split("\r\n").skip(1).filter_map(|l| l.split_once(':')).find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|x| String::from(x.1.trim()));
            match head.split(' ').nth(1)?.trim() {
                "200" => {
                    let body = &r[end + 4..];
                    let n = field("Content-Length").and_then(|n| n.parse::<usize>().ok());
                    return n.is_none_or(|n| n == body.len()).then(|| body.to_vec());
                }
                "301" | "302" | "303" | "307" | "308" => {
                    let to = field("Location")?;
                    address = if to.starts_with('/') { alloc::format!("http://{site}{to}") } else { to };
                }
                _ => return None,
            }
        }
        None
    }
}
