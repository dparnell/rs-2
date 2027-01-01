//! CRYPT32 and WINTRUST (crates/authenticode): certificates, their
//! stores and chains, signed messages (PKCS #7), Authenticode's
//! WinVerifyTrust, and CryptProtectData.
//!
//! A system store ("ROOT", "CA", "MY"...) is what Windows has in the
//! registry, Software\Microsoft\SystemCertificates\<store>\Certificates\
//! <thumbprint>, value Blob, of the machine and the user; "ROOT" has
//! Microsoft's roots too. Whether certificates were withdrawn is looked
//! at where a program asks for it (wintrust.rs: lists, and OCSP).
//!
//! What CERT_CONTEXTs, CERT_CHAIN_CONTEXTs and CMSG_SIGNER_INFOs point to
//! is written by `Out`, which makes a structure for a given address, so
//! that a caller can be told its size first.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use authenticode::der::{self, Der, read};
use authenticode::file::Source;
use authenticode::{Cert, Extension, Hash, Signed, Signer, Trust};

use crate::{FALSE, PTR, TRUE, at, cstr, err, fail, from_wide, wstr};

const X509_ASN: u32 = 1;
const PKCS7_ASN: u32 = 0x1_0000;

const CRYPT_E_NOT_FOUND: u32 = 0x8009_2004;
const CRYPT_E_NO_MATCH: u32 = 0x8009_2009;
const CRYPT_E_ASN1_BADTAG: u32 = 0x8009_310b;
const CRYPT_E_NO_SIGNER: u32 = 0x8009_200e;
const CRYPT_E_HASH_VALUE: u32 = 0x8009_1007;
const CRYPT_E_INVALID_MSG_TYPE: u32 = 0x8009_1004;
const E_INVALIDARG: u32 = 0x8007_0057;
const ERROR_FILE_NOT_FOUND: u32 = 2;

unsafe extern "stdcall" {
    #[link_name = "W32KERN.CreateFileW"]
    fn CreateFileW(name: *const u16, access: u32, share: u32, sa: usize, disp: u32, attr: u32, tpl: u32) -> u32;
    #[link_name = "W32KERN.ReadFile"]
    fn ReadFile(h: u32, buf: *mut u8, n: u32, got: *mut u32, ov: usize) -> i32;
    #[link_name = "W32KERN.SetFilePointer"]
    fn SetFilePointer(h: u32, lo: i32, hi: *mut i32, how: u32) -> u32;
    #[link_name = "W32KERN.GetFileSize"]
    fn GetFileSize(h: u32, hi: *mut u32) -> u32;
    #[link_name = "W32KERN.CloseHandle"]
    fn CloseHandle(h: u32) -> i32;
    #[link_name = "W32KERN.GetLastError"]
    fn GetLastError() -> u32;
    #[link_name = "W32KERN.GetSystemTimeAsFileTime"]
    fn GetSystemTimeAsFileTime(t: *mut u64);
}

use crate::reg::registry::{r_RegCloseKey, r_RegCreateKeyExW, r_RegDeleteKeyW, r_RegEnumKeyExW, r_RegOpenKeyExW, r_RegQueryValueExW, r_RegSetValueExW};

// ---- Files ----

struct File {
    h: u32,
    own: bool,
    size: u64,
}

impl File {
    unsafe fn open(path: *const u16, h: u32) -> Option<File> {
        unsafe {
            let own = h == 0 || h == u32::MAX;
            // GENERIC_READ, shared for reading and deleting, OPEN_EXISTING
            let h = if own { CreateFileW(path, 0x8000_0000, 5, 0, 3, 0x80, 0) } else { h };
            if h == u32::MAX {
                return None;
            }
            let mut hi = 0;
            let lo = GetFileSize(h, &mut hi);
            Some(File { h, own, size: (hi as u64) << 32 | lo as u64 })
        }
    }
}

impl Drop for File {
    fn drop(&mut self) {
        if self.own {
            unsafe { CloseHandle(self.h) };
        }
    }
}

impl Source for File {
    fn size(&self) -> u64 {
        self.size
    }
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> bool {
        let (mut hi, mut got) = ((off >> 32) as i32, 0);
        unsafe {
            SetFilePointer(self.h, off as u32 as i32, &mut hi, 0);
            ReadFile(self.h, buf.as_mut_ptr(), buf.len() as u32, &mut got, 0) != 0 && got as usize == buf.len()
        }
    }
}

fn now() -> u64 {
    let mut t = 0;
    unsafe { GetSystemTimeAsFileTime(&mut t) };
    t
}

// ---- Structures ----

/// The sizes of the structures `Out` writes, 32-bit and 64-bit.
const BLOB: usize = at(8, 16);
const ALGORITHM: usize = at(12, 24);
const KEY_INFO: usize = at(24, 48);
const EXTENSION: usize = at(16, 32);
const CERT_INFO: usize = at(112, 208);
const ATTRIBUTE: usize = at(12, 24);
const SIGNER_INFO: usize = at(68, 136);
/// A CERT_INFO's serial number and issuer.
const CERT_SERIAL: usize = at(4, 8);
const CERT_ISSUER: usize = at(24, 48);

/// A structure with what it points to, made for address `base`.
struct Out {
    base: usize,
    v: Vec<u8>,
}

impl Out {
    fn new(base: usize, size: usize) -> Out {
        Out { base, v: vec![0; size] }
    }
    fn more(&mut self, n: usize) -> usize {
        let at = self.v.len().next_multiple_of(8);
        self.v.resize(at + n, 0);
        at
    }
    fn put(&mut self, at: usize, v: u32) {
        self.v[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn put64(&mut self, at: usize, v: u64) {
        self.v[at..at + 8].copy_from_slice(&v.to_le_bytes());
    }
    /// A pointer.
    fn addr(&mut self, at: usize, v: usize) {
        self.v[at..at + PTR].copy_from_slice(&v.to_le_bytes());
    }
    /// The address of some bytes, put after the structure.
    fn bytes(&mut self, b: &[u8]) -> usize {
        let at = self.more(b.len());
        self.v[at..].copy_from_slice(b);
        self.base + at
    }
    /// A { count, pointer } of bytes.
    fn blob(&mut self, at: usize, b: &[u8]) {
        self.put(at, b.len() as u32);
        if !b.is_empty() {
            let p = self.bytes(b);
            self.addr(at + PTR, p);
        }
    }
    /// An OID's text.
    fn oid(&mut self, at: usize, oid: &[u8]) {
        let mut t = der::oid_text(oid).into_bytes();
        t.push(0);
        let p = self.bytes(&t);
        self.addr(at, p);
    }
    /// A CRYPT_ALGORITHM_IDENTIFIER { OID, parameters }.
    fn algorithm(&mut self, at: usize, raw: &[u8]) {
        let mut it = read(raw).map_or(der::Items(&[]), |a| a.items());
        self.oid(at, it.next().map_or(&[][..], |o| o.body));
        self.blob(at + PTR, it.next().map_or(&[][..], |p| p.raw));
    }
    /// A CRYPT_BIT_BLOB { size, data, unused bits }.
    fn bits(&mut self, at: usize, d: &Der) {
        self.blob(at, d.body.get(1..).unwrap_or(&[]));
        self.put(at + BLOB, d.body.first().copied().unwrap_or(0) as u32);
    }
    /// A CERT_PUBLIC_KEY_INFO.
    fn key_info(&mut self, at: usize, raw: &[u8]) {
        let mut it = read(raw).map_or(der::Items(&[]), |a| a.items());
        if let Some(a) = it.next() {
            self.algorithm(at, a.raw);
        }
        if let Some(b) = it.next() {
            self.bits(at + ALGORITHM, &b);
        }
    }
    /// CERT_EXTENSIONs { OID, critical, value }.
    fn extensions(&mut self, at: usize, e: &[Extension]) {
        self.put(at, e.len() as u32);
        if e.is_empty() {
            return;
        }
        let list = self.more(EXTENSION * e.len());
        self.addr(at + PTR, self.base + list);
        for (i, e) in e.iter().enumerate() {
            let x = list + EXTENSION * i;
            self.oid(x, &e.oid);
            self.put(x + PTR, e.critical as u32);
            self.blob(x + 2 * PTR, &e.value);
        }
    }
    /// A CERT_INFO.
    fn cert_info(&mut self, p: usize, c: &Cert) {
        self.put(p, c.version);
        self.blob(p + CERT_SERIAL, &backwards(&c.serial));
        self.algorithm(p + at(12, 24), &c.algorithm);
        self.blob(p + CERT_ISSUER, &c.issuer);
        self.put64(p + at(32, 64), c.not_before);
        self.put64(p + at(40, 72), c.not_after);
        self.blob(p + at(48, 80), &c.subject);
        self.key_info(p + at(56, 96), &c.key_info);
        self.extensions(p + at(104, 192), &c.extensions);
    }
    /// CRYPT_ATTRIBUTES { count, CRYPT_ATTRIBUTE { OID, count, values } }.
    fn attributes(&mut self, at: usize, a: &[(Vec<u8>, Vec<Vec<u8>>)]) {
        self.put(at, a.len() as u32);
        if a.is_empty() {
            return;
        }
        let list = self.more(ATTRIBUTE * a.len());
        self.addr(at + PTR, self.base + list);
        for (i, (oid, values)) in a.iter().enumerate() {
            let x = list + ATTRIBUTE * i;
            self.oid(x, oid);
            self.put(x + PTR, values.len() as u32);
            let vs = self.more(BLOB * values.len());
            self.addr(x + 2 * PTR, self.base + vs);
            for (k, v) in values.iter().enumerate() {
                self.blob(vs + BLOB * k, v);
            }
        }
    }
    /// A CMSG_SIGNER_INFO.
    fn signer(&mut self, p: usize, s: &Signer) {
        self.put(p, s.version);
        self.blob(p + at(4, 8), &s.issuer);
        self.blob(p + at(12, 24), &backwards(&s.serial));
        self.algorithm(p + at(20, 40), &s.digest_algorithm);
        self.algorithm(p + at(32, 64), &s.signature_algorithm);
        self.blob(p + at(44, 88), &s.signature);
        self.attributes(p + at(52, 104), &s.attributes);
        self.attributes(p + at(60, 120), &s.unsigned);
    }
}

/// CryptoAPI's numbers have their lowest byte first.
fn backwards(b: &[u8]) -> Vec<u8> {
    b.iter().rev().copied().collect()
}

/// A structure to a caller's buffer: its size for none, or
/// ERROR_MORE_DATA and the size for too little room.
unsafe fn give(make: &dyn Fn(usize) -> Vec<u8>, buf: *mut u8, cb: *mut u32) -> i32 {
    if cb.is_null() {
        return fail(err::INVALID_PARAMETER, FALSE);
    }
    unsafe {
        let v = make(buf as usize);
        let room = cb.replace(v.len() as u32);
        if buf.is_null() {
            return TRUE;
        }
        if (room as usize) < v.len() {
            return fail(err::MORE_DATA, FALSE);
        }
        core::ptr::copy_nonoverlapping(v.as_ptr(), buf, v.len());
    }
    TRUE
}

// ---- Certificate contexts ----

/// A CERT_CONTEXT and what is behind it.
#[repr(C)]
struct Context {
    encoding: u32,
    encoded: usize,
    cb: u32,
    info: usize,
    store: usize,
    refs: u32,
    cert: Cert,
    data: Vec<u8>,
    /// The store goes when this goes.
    owner: bool,
}

fn context(cert: Cert, store: usize) -> usize {
    let mut b = Box::new(Context { encoding: X509_ASN, encoded: 0, cb: cert.raw.len() as u32, info: 0, store, refs: 1, cert, data: Vec::new(), owner: false });
    b.encoded = b.cert.raw.as_ptr() as usize;
    let make = |base: usize, c: &Cert| {
        let mut o = Out::new(base, CERT_INFO);
        o.cert_info(0, c);
        o.v
    };
    let n = make(0, &b.cert).len();
    b.data = vec![0; n + 8];
    let at = (b.data.as_ptr() as usize).next_multiple_of(8);
    let v = make(at, &b.cert);
    let skip = at - b.data.as_ptr() as usize;
    b.data[skip..skip + n].copy_from_slice(&v);
    b.info = at;
    Box::into_raw(b) as usize
}

unsafe fn cert_of<'a>(p: usize) -> Option<&'a Cert> {
    (p != 0).then(|| unsafe { &(*(p as *const Context)).cert })
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CertCreateCertificateContext(_encoding: u32, d: *const u8, n: u32) -> usize {
    match Cert::parse(unsafe { slice(d, n) }) {
        Some(c) => context(c, 0),
        None => fail(CRYPT_E_ASN1_BADTAG, 0),
    }
}

unsafe fn slice<'a>(d: *const u8, n: u32) -> &'a [u8] {
    if d.is_null() { &[] } else { unsafe { core::slice::from_raw_parts(d, n as usize) } }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CertDuplicateCertificateContext(p: usize) -> usize {
    if p != 0 {
        unsafe { (*(p as *mut Context)).refs += 1 };
    }
    p
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CertFreeCertificateContext(p: usize) -> i32 {
    if p != 0 {
        unsafe {
            let c = p as *mut Context;
            (*c).refs -= 1;
            if (*c).refs == 0 {
                if (*c).owner {
                    CertCloseStore((*c).store, 0);
                }
                drop(Box::from_raw(c));
            }
        }
    }
    TRUE
}

/// The certificate's properties that follow from it: its SHA-1 (3),
/// MD5 (4) and SHA-256 (107) hashes, its key's (25: in the signed sense; 15: the issuer's).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CertGetCertificateContextProperty(p: usize, id: u32, data: *mut u8, cb: *mut u32) -> i32 {
    let Some(c) = (unsafe { cert_of(p) }) else { return fail(E_INVALIDARG, FALSE) };
    let v = match id {
        3 => Hash::Sha1.digest(&c.raw),
        4 => Hash::Md5.digest(&c.raw),
        107 => Hash::Sha256.digest(&c.raw),
        20 => c.extension(&[0x55, 0x1d, 0x0e]).and_then(|e| read(&e.value)).map_or_else(|| Hash::Sha1.digest(&c.key_info), |d| d.body.to_vec()),
        25 => Hash::Md5.digest(read(&c.key_info).and_then(|k| k.items().nth(1)).map_or(&[], |b| &b.body[1..])),
        _ => return fail(CRYPT_E_NOT_FOUND, FALSE),
    };
    unsafe { give(&|_| v.clone(), data, cb) }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CertSetCertificateContextProperty(_p: usize, _id: u32, _flags: u32, _data: usize) -> i32 {
    TRUE
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CertEnumCertificateContextProperties(_p: usize, last: u32) -> u32 {
    if last == 0 { 3 } else { 0 }
}

// ---- Names ----

/// What a name's parts are called in text.
fn attribute_name(oid: &[u8]) -> Option<&'static str> {
    Some(match oid {
        [0x55, 4, 3] => "CN",
        [0x55, 4, 4] => "SN",
        [0x55, 4, 6] => "C",
        [0x55, 4, 7] => "L",
        [0x55, 4, 8] => "S",
        [0x55, 4, 10] => "O",
        [0x55, 4, 11] => "OU",
        [0x55, 4, 12] => "T",
        [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 9, 1] => "E",
        [0x09, 0x92, 0x26, 0x89, 0x93, 0xf2, 0x2c, 0x64, 1, 0x19] => "DC",
        _ => return None,
    })
}

fn string(d: &Der) -> Vec<u16> {
    match d.tag {
        // UTF8String, BMPString
        0x0c => String::from_utf8_lossy(d.body).encode_utf16().collect(),
        0x1e => d.body.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect(),
        _ => d.body.iter().map(|&b| b as u16).collect(),
    }
}

/// A name's parts: (OID, value).
fn parts(name: &[u8]) -> Vec<(&[u8], Vec<u16>)> {
    let Some(n) = read(name) else { return Vec::new() };
    n.items()
        .flat_map(|set| set.items())
        .filter_map(|a| {
            let mut i = a.items();
            Some((i.next()?.body, string(&i.next()?)))
        })
        .collect()
}

/// CertNameToStr: 1 the values, 2 OID=value, 3 the X.500 form; with
/// CRLF between (0x0800_0000), semicolons (0x4000_0000), the other way
/// round (0x0200_0000).
fn name_text(name: &[u8], kind: u32) -> Vec<u16> {
    let mut list = parts(name);
    if kind & 0x0200_0000 != 0 {
        list.reverse();
    }
    let sep = if kind & 0x0800_0000 != 0 {
        "\r\n"
    } else if kind & 0x4000_0000 != 0 {
        "; "
    } else {
        ", "
    };
    let mut v: Vec<u16> = Vec::new();
    for (i, (oid, value)) in list.iter().enumerate() {
        if i > 0 {
            v.extend(sep.encode_utf16());
        }
        match kind & 0xff {
            1 => {}
            3 if attribute_name(oid).is_some() => v.extend(attribute_name(oid).unwrap().encode_utf16().chain([0x3d])),
            k => {
                if k == 3 {
                    v.extend("OID.".encode_utf16());
                }
                v.extend(der::oid_text(oid).encode_utf16().chain([0x3d]));
            }
        }
        let quote = kind & 0x1000_0000 == 0 && value.iter().any(|c| *c < 128 && b",+=\"\n<>#;".contains(&(*c as u8)));
        if quote {
            v.push(0x22);
        }
        for &c in value {
            if quote && c == 0x22 {
                v.push(c);
            }
            v.push(c);
        }
        if quote {
            v.push(0x22);
        }
    }
    v
}

/// Text as CertGetNameString gives it: the characters with the NUL, what
/// fits if there is a buffer.
unsafe fn text<T: Copy + Default>(s: &[T], out: *mut T, n: u32) -> u32 {
    if out.is_null() || n == 0 {
        return s.len() as u32 + 1;
    }
    let k = s.len().min(n as usize - 1);
    unsafe {
        core::ptr::copy_nonoverlapping(s.as_ptr(), out, k);
        *out.add(k) = T::default();
    }
    k as u32 + 1
}

/// The DNS names a certificate is for.
fn dns_names(c: &Cert) -> Vec<String> {
    let names = c.extension(&[0x55, 0x1d, 17]).and_then(|e| read(&e.value)).map(|s| s.items());
    names.into_iter().flatten().filter(|n| n.tag == 0x82).map(|n| n.body.iter().map(|&b| b as char).collect()).collect()
}

/// CertGetNameString: an e-mail address (1), the whole name (2), one
/// attribute (3), a name to show (4, 5), a DNS name (6; with the flag 2
/// all there are, each with a NUL).
unsafe fn name_string(p: usize, ty: u32, flags: u32, para: usize) -> Vec<u16> {
    let Some(c) = (unsafe { cert_of(p) }) else { return Vec::new() };
    let name = if flags & 1 != 0 { &c.issuer } else { &c.subject };
    let list = parts(name);
    let find = |oid: &str| list.iter().find(|(o, _)| der::oid_text(o) == oid).map(|x| x.1.clone());
    const SHOWN: [&str; 4] = ["2.5.4.3", "2.5.4.11", "2.5.4.10", "1.2.840.113549.1.9.1"];
    match ty {
        1 => find(SHOWN[3]).unwrap_or_default(),
        2 => name_text(name, if para == 0 { 3 } else { unsafe { *(para as *const u32) } }),
        3 => {
            let oid = unsafe { cstr(para as *const u8) };
            find(core::str::from_utf8(oid).unwrap_or("")).unwrap_or_default()
        }
        // (Without such names the common name is meant.)
        6 if flags & 1 == 0 && flags & 2 != 0 && !dns_names(c).is_empty() => dns_names(c).iter().flat_map(|n| n.encode_utf16().chain([0])).collect(),
        6 => dns_names(c).first().filter(|_| flags & 1 == 0).map(|n| n.encode_utf16().collect()).or_else(|| find(SHOWN[0])).unwrap_or_default(),
        _ => SHOWN.iter().find_map(|o| find(o)).unwrap_or_default(),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CertGetNameStringW(p: usize, ty: u32, flags: u32, para: usize, out: *mut u16, n: u32) -> u32 {
    unsafe { text(&name_string(p, ty, flags, para), out, n) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CertGetNameStringA(p: usize, ty: u32, flags: u32, para: usize, out: *mut u8, n: u32) -> u32 {
    unsafe { text(&from_wide(&name_string(p, ty, flags, para)), out, n) }
}

/// A { size, data }.
unsafe fn blob<'a>(p: *const u32) -> &'a [u8] {
    if p.is_null() { &[] } else { unsafe { slice(addr(p, PTR) as *const u8, p.read()) } }
}

/// The pointer at an offset of a structure.
unsafe fn addr(p: *const u32, at: usize) -> usize {
    unsafe { (p.byte_add(at) as *const usize).read_unaligned() }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CertNameToStrW(_encoding: u32, name: *const u32, kind: u32, out: *mut u16, n: u32) -> u32 {
    unsafe { text(&name_text(blob(name), kind), out, n) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CertNameToStrA(_encoding: u32, name: *const u32, kind: u32, out: *mut u8, n: u32) -> u32 {
    unsafe { text(&from_wide(&name_text(blob(name), kind)), out, n) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CertCompareCertificateName(_encoding: u32, a: *const u32, b: *const u32) -> i32 {
    (unsafe { blob(a) == blob(b) }) as i32
}

/// CERT_INFOs: the same issuer and serial number?
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CertCompareCertificate(_encoding: u32, a: *const u32, b: *const u32) -> i32 {
    (unsafe { blob(a.byte_add(CERT_SERIAL)) == blob(b.byte_add(CERT_SERIAL)) && blob(a.byte_add(CERT_ISSUER)) == blob(b.byte_add(CERT_ISSUER)) }) as i32
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CertCompareIntegerBlob(a: *const u32, b: *const u32) -> i32 {
    fn trim(x: &[u8]) -> &[u8] {
        &x[..x.iter().rposition(|b| *b != 0).map_or(0, |i| i + 1)]
    }
    (unsafe { trim(blob(a)) == trim(blob(b)) }) as i32
}

/// -1 before, 1 after a certificate's (CERT_INFO's) dates, else 0.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CertVerifyTimeValidity(t: *const u64, info: *const u8) -> i32 {
    unsafe {
        let t = if t.is_null() { now() } else { t.read_unaligned() };
        let time = |o: usize| (info.add(o) as *const u64).read_unaligned();
        if t < time(at(32, 64)) {
            -1
        } else if t > time(at(40, 72)) {
            1
        } else {
            0
        }
    }
}

/// CertGetEnhancedKeyUsage(cert, flags, usage, pcb): a CERT_ENHKEY_USAGE
/// (a count and the OIDs' texts) of the certificate's extension;
/// CRYPT_E_NOT_FOUND without one (good for anything).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CertGetEnhancedKeyUsage(p: usize, _flags: u32, buf: *mut u8, cb: *mut u32) -> i32 {
    let Some(c) = (unsafe { cert_of(p) }) else { return fail(E_INVALIDARG, FALSE) };
    let Some(e) = c.extension(&[0x55, 0x1d, 0x25]) else { return fail(CRYPT_E_NOT_FOUND, FALSE) };
    let oids: Vec<String> = read(&e.value).map_or(Vec::new(), |s| s.items().map(|o| der::oid_text(o.body)).collect());
    let make = |at: usize| {
        let mut v = vec![0u8; PTR * (2 + oids.len())];
        v[..4].copy_from_slice(&(oids.len() as u32).to_le_bytes());
        v[PTR..2 * PTR].copy_from_slice(&(at + 2 * PTR).to_le_bytes());
        for (i, o) in oids.iter().enumerate() {
            let here = at + v.len();
            v[PTR * (2 + i)..PTR * (3 + i)].copy_from_slice(&here.to_le_bytes());
            v.extend_from_slice(o.as_bytes());
            v.push(0);
        }
        v
    };
    unsafe { give(&make, buf, cb) }
}

/// CertFindExtension(OID, count, CERT_EXTENSIONs).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CertFindExtension(oid: *const u8, n: u32, list: *const [usize; EXTENSION / PTR]) -> usize {
    let want = unsafe { cstr(oid) };
    (0..n as usize).map(|i| unsafe { list.add(i) }).find(|p| unsafe { cstr((**p)[0] as *const u8) } == want).map_or(0, |p| p as usize)
}

// ---- Stores ----

struct Store {
    refs: u32,
    /// The registry's key it is kept in: the root and the path.
    kept: Option<(u32, String)>,
    certs: Vec<Cert>,
}

const HKCU: u32 = 0x8000_0001;
const HKLM: u32 = 0x8000_0002;
const KEY_READ: u32 = 0x2_0019;
const KEY_ALL_ACCESS: u32 = 0xf_003f;
const REG_BINARY: u32 = 3;

fn wz(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

fn store_path(name: &str) -> String {
    alloc::format!("Software\\Microsoft\\SystemCertificates\\{name}\\Certificates")
}

fn load(root: u32, path: &str, to: &mut Vec<Cert>) {
    let mut k = 0u32;
    unsafe {
        if r_RegOpenKeyExW(root, wz(path).as_ptr() as usize, 0, KEY_READ, &raw mut k as usize) != 0 {
            return;
        }
        for i in 0.. {
            let (mut name, mut n) = ([0u16; 64], 64u32);
            if r_RegEnumKeyExW(k, i, name.as_mut_ptr() as usize, &raw mut n as usize, 0, 0, 0, 0) != 0 {
                break;
            }
            let mut sub = 0u32;
            if r_RegOpenKeyExW(k, name.as_ptr() as usize, 0, KEY_READ, &raw mut sub as usize) != 0 {
                continue;
            }
            let value = wz("Blob");
            let mut cb = 0u32;
            r_RegQueryValueExW(sub, value.as_ptr() as usize, 0, 0, 0, &raw mut cb as usize);
            let mut b = vec![0u8; cb as usize];
            r_RegQueryValueExW(sub, value.as_ptr() as usize, 0, 0, b.as_mut_ptr() as usize, &raw mut cb as usize);
            r_RegCloseKey(sub);
            // { property, 1, length, data }...; property 32 is the
            // certificate.
            let mut d = &b[..];
            while d.len() >= 12 {
                let at = |o: usize| u32::from_le_bytes(d[o..o + 4].try_into().unwrap());
                let (id, n) = (at(0), at(8) as usize);
                let Some(data) = d.get(12..12 + n) else { break };
                if id == 32
                    && let Some(c) = Cert::parse(data)
                    && !to.contains(&c)
                {
                    to.push(c);
                }
                d = &d[12 + n..];
            }
        }
        r_RegCloseKey(k);
    }
}

fn keep(root: u32, path: &str, c: &Cert) -> bool {
    let sha = Hash::Sha1.digest(&c.raw);
    let name: String = sha.iter().map(|b| alloc::format!("{b:02X}")).collect();
    let mut b = Vec::new();
    for (id, d) in [(3u32, &sha), (32, &c.raw)] {
        b.extend(id.to_le_bytes());
        b.extend(1u32.to_le_bytes());
        b.extend((d.len() as u32).to_le_bytes());
        b.extend(d);
    }
    let mut k = 0u32;
    unsafe {
        if r_RegCreateKeyExW(root, wz(&alloc::format!("{path}\\{name}")).as_ptr() as usize, 0, 0, 0, KEY_ALL_ACCESS, 0, &raw mut k as usize, 0) != 0 {
            return false;
        }
        let r = r_RegSetValueExW(k, wz("Blob").as_ptr() as usize, 0, REG_BINARY, b.as_ptr() as usize, b.len() as u32);
        r_RegCloseKey(k);
        r == 0
    }
}

fn system_store(name: &str, machine: bool) -> Vec<Cert> {
    let mut v = Vec::new();
    if name.eq_ignore_ascii_case("ROOT") {
        v.extend(authenticode::ROOTS.iter().filter_map(|r| Cert::parse(r)));
    }
    load(HKLM, &store_path(name), &mut v);
    if !machine {
        load(HKCU, &store_path(name), &mut v);
    }
    v
}

fn roots() -> Vec<Cert> {
    system_store("ROOT", false)
}

/// The roots of the web (Mozilla's list, the webpki-roots crate) and the
/// installed ones, for servers' certificates only: a store opened by a
/// program does not have them, and no signature of code is trusted by
/// them. (Not the one that may vouch for some names only.)
fn web_roots() -> Vec<Cert> {
    let list = webpki_roots::TLS_SERVER_ROOTS.iter().filter(|r| r.name_constraints.is_none());
    let mut v: Vec<Cert> = list.filter_map(|r| authenticode::web::root(&r.subject, &r.subject_public_key_info)).collect();
    load(HKLM, &store_path("ROOT"), &mut v);
    load(HKCU, &store_path("ROOT"), &mut v);
    v
}

/// A server's certificate and those above it, for who wants to speak with
/// it: by the rules of the web (`authenticode::web`), up to its roots, the
/// system's, or only `only`. What is wrong is said as Windows does: a root
/// that nobody trusts, or an issuer that is not there.
fn server_chain(c: &Cert, more: &[Cert], only: Option<&[Cert]>, t: u64) -> (Vec<Cert>, Trust) {
    let all;
    let trusted = match only {
        Some(r) => r,
        None => {
            all = [web_roots(), roots()].concat();
            &all
        }
    };
    match authenticode::web::chain(c, more, trusted, t) {
        (_, Trust::PartialChain) => match authenticode::chain(c, more, trusted, t, None) {
            (v, Trust::UntrustedRoot) => (v, Trust::UntrustedRoot),
            (v, _) => (v, Trust::PartialChain),
        },
        r => r,
    }
}

/// What is known of certificates being withdrawn, for a chain; `online`:
/// servers may be asked. `stapled` is what came with the first.
fn revocation(chain: &[Cert], leaf: bool, online: bool, stapled: Option<Vec<u8>>) -> authenticode::crl::Status {
    authenticode::crl::check(chain, leaf, None, now(), &mut wintrust::Lists { online, stapled })
}

pub(crate) use authenticode::crl::Status as Withdrawal;

/// SChannel's question: are these a server's certificates (its own first)
/// to be trusted? Then whether they were withdrawn, if that is asked
/// (`Some(only the first)`).
pub(crate) fn check_server(all: &[Vec<u8>], name: Option<&str>, revoked: Option<bool>, stapled: &[u8]) -> Result<Withdrawal, Refused> {
    let certs: Vec<Cert> = all.iter().filter_map(|c| Cert::parse(c)).collect();
    if certs.is_empty() || certs.len() != all.len() {
        return Err(Refused::Chain(Trust::BadSignature));
    }
    let more = [&certs[1..], &system_store("CA", false)].concat();
    let (chain, trust) = server_chain(&certs[0], &more, None, now());
    if trust != Trust::Ok {
        return Err(Refused::Chain(trust));
    }
    if name.is_some_and(|n| !authenticode::web::is_for(&certs[0], n)) {
        return Err(Refused::Name);
    }
    Ok(revoked.map_or(Withdrawal::Good, |leaf| revocation(&chain, leaf, true, (!stapled.is_empty()).then(|| stapled.to_vec()))))
}

pub(crate) enum Refused {
    Chain(Trust),
    Name,
}

/// A certificate context in a store of its own with those that came along.
pub(crate) fn server_context(all: &[Vec<u8>]) -> Option<usize> {
    let certs: Vec<Cert> = all.iter().filter_map(|c| Cert::parse(c)).collect();
    let c = certs.first()?.clone();
    let h = new_store(certs, None);
    let p = context(c, h);
    unsafe { (*(p as *mut Context)).owner = true };
    Some(p)
}

fn new_store(certs: Vec<Cert>, kept: Option<(u32, String)>) -> usize {
    Box::into_raw(Box::new(Store { refs: 1, kept, certs })) as usize
}

unsafe fn store<'a>(h: usize) -> Option<&'a mut Store> {
    (h != 0).then(|| unsafe { &mut *(h as *mut Store) })
}

/// CertOpenStore: memory (2), a message (1), a PKCS #7 or a serialized
/// file's certificates (5, 6, 8), the system's (9, 10).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CertOpenStore(provider: usize, _encoding: u32, _prov: usize, flags: u32, para: usize) -> usize {
    let machine = flags >> 16 & 0xff == 2;
    let system = |name: String| {
        let root = if machine { HKLM } else { HKCU };
        new_store(system_store(&name, machine), Some((root, store_path(&name))))
    };
    let provider = match provider {
        0..=0xffff => provider,
        p => match unsafe { cstr(p as *const u8) } {
            b"Memory" => 2,
            b"System" => 10,
            _ => 0,
        },
    };
    match provider {
        2 | 11 => new_store(Vec::new(), None),
        1 => match unsafe { message(para) }.and_then(|m| m.signed.as_ref()) {
            Some(s) => new_store(s.certs.clone(), None),
            None => fail(E_INVALIDARG, 0),
        },
        5 => match Signed::parse(unsafe { blob(para as *const u32) }) {
            Some(s) => new_store(s.certs, None),
            None => fail(CRYPT_E_ASN1_BADTAG, 0),
        },
        9 => system(unsafe { cstr(para as *const u8) }.iter().map(|&b| b as char).collect()),
        10 | 13 => system(String::from_utf16_lossy(unsafe { wstr(para as *const u16) })),
        _ => fail(ERROR_FILE_NOT_FOUND, 0),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CertOpenSystemStoreW(_prov: usize, name: *const u16) -> usize {
    unsafe { CertOpenStore(10, 0, 0, 1 << 16, name as usize) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CertOpenSystemStoreA(_prov: usize, name: *const u8) -> usize {
    unsafe { CertOpenStore(9, 0, 0, 1 << 16, name as usize) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CertDuplicateStore(h: usize) -> usize {
    if let Some(s) = unsafe { store(h) } {
        s.refs += 1;
    }
    h
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CertCloseStore(h: usize, _flags: u32) -> i32 {
    if let Some(s) = unsafe { store(h) } {
        s.refs -= 1;
        if s.refs == 0 {
            unsafe { drop(Box::from_raw(h as *mut Store)) };
        }
    }
    TRUE
}

/// The certificate after `prev` (which is freed) that is wanted.
unsafe fn after(h: usize, prev: usize, want: &dyn Fn(&Cert) -> bool) -> usize {
    let Some(s) = (unsafe { store(h) }) else { return fail(E_INVALIDARG, 0) };
    let from = match unsafe { cert_of(prev) } {
        Some(c) => s.certs.iter().position(|x| x == c).map_or(s.certs.len(), |i| i + 1),
        None => 0,
    };
    unsafe { CertFreeCertificateContext(prev) };
    match s.certs[from..].iter().find(|c| want(c)) {
        Some(c) => context(c.clone(), h),
        None => fail(CRYPT_E_NOT_FOUND, 0),
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CertEnumCertificatesInStore(h: usize, prev: usize) -> usize {
    unsafe { after(h, prev, &|_| true) }
}

/// CertFindCertificateInStore, by what Windows' callers use: any, hash,
/// name, part of a name, subject and issuer of CERT_INFOs.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CertFindCertificateInStore(h: usize, _encoding: u32, _flags: u32, ty: u32, para: usize, prev: usize) -> usize {
    let lower = |v: Vec<u16>| String::from_utf16_lossy(&v).to_lowercase();
    unsafe {
        let name = |issuer: bool, t: String| after(h, prev, &|c: &Cert| lower(name_text(if issuer { &c.issuer } else { &c.subject }, 1)).contains(&t));
        match ty {
            0 => after(h, prev, &|_| true),
            // CERT_FIND_SHA1_HASH, MD5_HASH
            0x1_0000 => after(h, prev, &|c| Hash::Sha1.digest(&c.raw) == blob(para as *const u32)),
            0x4_0000 => after(h, prev, &|c| Hash::Md5.digest(&c.raw) == blob(para as *const u32)),
            // ..._SUBJECT_NAME, ISSUER_NAME
            0x2_0007 => after(h, prev, &|c| c.subject == blob(para as *const u32)),
            0x2_0004 => after(h, prev, &|c| c.issuer == blob(para as *const u32)),
            0x7_0007 => name(false, String::from_utf8_lossy(cstr(para as *const u8)).to_lowercase()),
            0x7_0004 => name(true, String::from_utf8_lossy(cstr(para as *const u8)).to_lowercase()),
            0x8_0007 => name(false, lower(wstr(para as *const u16).to_vec())),
            0x8_0004 => name(true, lower(wstr(para as *const u16).to_vec())),
            // CERT_FIND_SUBJECT_CERT (a CERT_INFO), EXISTING, ISSUER_OF
            0xb_0000 => after(h, prev, &|c| c.issuer == blob((para as *const u32).byte_add(CERT_ISSUER)) && backwards(&c.serial) == blob((para as *const u32).byte_add(CERT_SERIAL))),
            0xd_0000 => after(h, prev, &|c| cert_of(para).is_some_and(|x| x == c)),
            0xc_0000 => after(h, prev, &|c| cert_of(para).is_some_and(|x| x.issuer == c.subject)),
            _ => fail(CRYPT_E_NOT_FOUND, 0),
        }
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CertGetSubjectCertificateFromStore(h: usize, encoding: u32, info: usize) -> usize {
    unsafe { CertFindCertificateInStore(h, encoding, 0, 0xb_0000, info, 0) }
}

/// The issuer's certificate in a store; CRYPT_E_SELF_SIGNED for a root.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CertGetIssuerCertificateFromStore(h: usize, subject: usize, prev: usize, flags: *mut u32) -> usize {
    let Some(c) = (unsafe { cert_of(subject) }) else { return fail(E_INVALIDARG, 0) };
    if c.self_signed() {
        return fail(0x8009_2007, 0);
    }
    unsafe {
        if !flags.is_null() {
            // What is asked about and is not so stays: no revocation.
            *flags &= 4;
        }
        after(h, prev, &|x| x.subject == c.issuer && c.signed_by(x))
    }
}

/// Dispositions: new only (1), use the old (2), replace (3), always (4)...
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CertAddCertificateContextToStore(h: usize, p: usize, how: u32, out: *mut usize) -> i32 {
    let (Some(s), Some(c)) = (unsafe { store(h) }, unsafe { cert_of(p) }) else { return fail(E_INVALIDARG, FALSE) };
    if s.certs.contains(c) {
        if how == 1 {
            // CRYPT_E_EXISTS
            return fail(0x8009_2005, FALSE);
        }
    } else {
        if let Some((root, path)) = &s.kept
            && !keep(*root, path, c)
        {
            return fail(5, FALSE);
        }
        s.certs.push(c.clone());
    }
    if !out.is_null() {
        unsafe { *out = context(c.clone(), h) };
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CertAddEncodedCertificateToStore(h: usize, _encoding: u32, d: *const u8, n: u32, how: u32, out: *mut usize) -> i32 {
    let Some(c) = Cert::parse(unsafe { slice(d, n) }) else { return fail(CRYPT_E_ASN1_BADTAG, FALSE) };
    let p = context(c, 0);
    unsafe {
        let r = CertAddCertificateContextToStore(h, p, how, out);
        CertFreeCertificateContext(p);
        r
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CertDeleteCertificateFromStore(p: usize) -> i32 {
    unsafe {
        let c = p as *const Context;
        if c.is_null() {
            return TRUE;
        }
        if let Some(s) = store((*c).store) {
            s.certs.retain(|x| *x != (*c).cert);
            if let Some((root, path)) = &s.kept {
                let name: String = Hash::Sha1.digest(&(*c).cert.raw).iter().map(|b| alloc::format!("{b:02X}")).collect();
                r_RegDeleteKeyW(*root, wz(&alloc::format!("{path}\\{name}")).as_ptr() as usize);
            }
        }
        CertFreeCertificateContext(p)
    }
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CertControlStore(_h: usize, _flags: u32, _ctrl: u32, _para: usize) -> i32 {
    TRUE
}

// ---- Chains ----

/// CERT_TRUST_* errors.
fn trust_bits(t: Trust) -> u32 {
    match t {
        Trust::Ok => 0,
        Trust::Expired => 1,
        Trust::WrongUsage => 0x10,
        Trust::UntrustedRoot => 0x20,
        Trust::PartialChain => 0x1_0000,
        _ => 8,
    }
}

/// A CERT_CHAIN_CONTEXT, its one CERT_SIMPLE_CHAIN and the elements.
#[repr(C)]
struct Chain {
    context: ChainContext,
    simple: SimpleChain,
    chains: [usize; 1],
    refs: u32,
    pointers: Vec<usize>,
    elements: Vec<Element>,
}

/// CERT_CHAIN_CONTEXT and CERT_SIMPLE_CHAIN, as far as they are filled,
/// CERT_CHAIN_ELEMENT.
#[repr(C)]
struct ChainContext {
    size: u32,
    errors: u32,
    info: u32,
    count: u32,
    chains: usize,
    lower_count: u32,
    lower: usize,
    has_freshness: u32,
    freshness: u32,
    flags: u32,
    id: [u32; 4],
}

#[repr(C)]
struct SimpleChain {
    size: u32,
    errors: u32,
    info: u32,
    count: u32,
    elements: usize,
    list: usize,
    has_freshness: u32,
    freshness: u32,
}

#[repr(C)]
struct Element {
    size: u32,
    cert: usize,
    errors: u32,
    info: u32,
    revocation: usize,
    issuance: usize,
    application: usize,
    extended: usize,
}

const _: () = assert!(size_of::<ChainContext>() == at(56, 72) && size_of::<SimpleChain>() == at(32, 40) && size_of::<Element>() == at(32, 56));

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CertGetCertificateChain(engine: usize, cert: usize, time: *const u64, more: usize, para: *const u32, flags: u32, _reserved: usize, out: *mut usize) -> i32 {
    unsafe {
        let Some(c) = cert_of(cert) else { return fail(E_INVALIDARG, FALSE) };
        let mut list: Vec<Cert> = store(more).map_or(Vec::new(), |s| s.certs.clone());
        if let Some(s) = store((*(cert as *const Context)).store) {
            list.extend(s.certs.iter().cloned());
        }
        list.extend(system_store("CA", false));
        let engine = engine_of(engine);
        list.extend(engine.iter().flat_map(|e| e.more.iter().cloned()));
        let t = if time.is_null() { now() } else { time.read_unaligned() };
        // CERT_CHAIN_PARA { size, { all or any, { count, OIDs } } }
        let (mut usages, mut any) = (Vec::new(), false);
        if !para.is_null() && *para as usize >= 4 * PTR {
            any = *para.byte_add(PTR) == 1;
            let p = addr(para, 3 * PTR) as *const usize;
            for i in 0..*para.byte_add(2 * PTR) as usize {
                usages.push(cstr(*p.add(i) as *const u8));
            }
        }
        let only = engine.and_then(|e| e.roots.as_deref());
        // Whoever brings roots and names no use has servers in mind (curl
        // with a file of authorities).
        let server = usages.contains(&&b"1.3.6.1.5.5.7.3.1"[..]) || usages.is_empty() && only.is_some() && c.allows(authenticode::web::SERVER_AUTH);
        let (v, mut trust) = if server {
            server_chain(c, &list, only, t)
        } else {
            let all;
            let trusted = match only {
                Some(r) => r,
                None => {
                    all = roots();
                    &all
                }
            };
            authenticode::chain(c, &list, trusted, t, None)
        };
        if trust == Trust::Ok && !usages.is_empty() {
            let has = |u: &&[u8]| match c.extension(&[0x55, 0x1d, 0x25]) {
                Some(e) => read(&e.value).is_some_and(|s| s.items().any(|o| der::oid_text(o.body).as_bytes() == *u)),
                None => true,
            };
            if !(if any { usages.iter().any(has) } else { usages.iter().all(has) }) {
                trust = Trust::WrongUsage;
            }
        }
        // CERT_CHAIN_REVOCATION_CHECK_END_CERT, _CHAIN, _CHAIN_EXCLUDE_ROOT,
        // _CACHE_ONLY: TRUST_IS_REVOKED, REVOCATION_STATUS_UNKNOWN,
        // IS_OFFLINE_REVOCATION
        let withdrawn = if flags & 0x7000_0000 != 0 && trust == Trust::Ok {
            match revocation(&v, flags & 0x6000_0000 == 0, flags & 0x8000_0000 == 0, None) {
                Withdrawal::Good => 0,
                Withdrawal::Withdrawn => 4,
                Withdrawal::NoList => 0x40,
                Withdrawal::Unknown => 0x100_0040,
            }
        } else {
            0
        };
        *out = new_chain(v, trust, t);
        let b = &mut *(*out as *mut Chain);
        b.context.errors |= withdrawn;
        b.simple.errors |= withdrawn;
        if let Some(e) = b.elements.first_mut() {
            e.errors |= withdrawn;
        }
        TRUE
    }
}

/// The CERT_CHAIN_CONTEXT of certificates, for CertFreeCertificateChain.
fn new_chain(v: Vec<Cert>, trust: Trust, t: u64) -> usize {
    let bits = trust_bits(trust);
    let n = v.len();
    let mut elements = Vec::new();
    for (i, c) in v.into_iter().enumerate() {
        let own = match trust {
            Trust::Expired => (t < c.not_before || t > c.not_after) as u32,
            Trust::WrongUsage => if i == 0 { bits } else { 0 },
            _ => if i == n - 1 { bits } else { 0 },
        };
        // CERT_TRUST_HAS_NAME_MATCH_ISSUER | HAS_PREFERRED_ISSUER,
        // IS_SELF_SIGNED
        let info = if c.self_signed() { 8 } else { 4 } | 0x100;
        elements.push(Element { size: size_of::<Element>() as u32, cert: context(c, 0), errors: own, info, revocation: 0, issuance: 0, application: 0, extended: 0 });
    }
    let pointers: Vec<usize> = elements.iter().map(|e| e as *const Element as usize).collect();
    let simple = SimpleChain { size: size_of::<SimpleChain>() as u32, errors: bits, info: 0x100, count: n as u32, elements: pointers.as_ptr() as usize, list: 0, has_freshness: 0, freshness: 0 };
    let context = ChainContext { size: size_of::<ChainContext>() as u32, errors: bits, info: 0x100, count: 1, chains: 0, lower_count: 0, lower: 0, has_freshness: 0, freshness: 0, flags: 0, id: [0; 4] };
    let mut b = Box::new(Chain { context, simple, chains: [0], refs: 1, pointers, elements });
    b.chains = [&b.simple as *const SimpleChain as usize];
    b.context.chains = b.chains.as_ptr() as usize;
    Box::into_raw(b) as usize
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CertDuplicateCertificateChain(p: usize) -> usize {
    if p != 0 {
        unsafe { (*(p as *mut Chain)).refs += 1 };
    }
    p
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CertFreeCertificateChain(p: usize) {
    if p == 0 {
        return;
    }
    unsafe {
        let c = p as *mut Chain;
        (*c).refs -= 1;
        if (*c).refs == 0 {
            for e in Box::from_raw(c).elements.iter() {
                CertFreeCertificateContext(e.cert);
            }
        }
    }
}

/// A chain engine of a program's own: with other roots than the system's,
/// and more certificates to look among.
struct Engine {
    roots: Option<Vec<Cert>>,
    more: Vec<Cert>,
}

/// (NULL, 1 and 2 are the system's.)
unsafe fn engine_of<'a>(h: usize) -> Option<&'a Engine> {
    (h > 0xffff).then(|| unsafe { &*(h as *const Engine) })
}

/// CERT_CHAIN_ENGINE_CONFIG { size, the restricted root, trust and other
/// stores, count, more stores, flags, 3 numbers, the exclusive root and
/// trusted people stores }
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CertCreateCertificateChainEngine(config: *const u32, out: *mut usize) -> i32 {
    if config.is_null() || out.is_null() {
        return fail(E_INVALIDARG, FALSE);
    }
    unsafe {
        let certs = |at: usize| store(addr(config, at)).map(|s| s.certs.clone());
        let size = *config as usize;
        let mut more = certs(3 * PTR).unwrap_or_default();
        let list = addr(config, 5 * PTR) as *const usize;
        for i in 0..*config.byte_add(4 * PTR) as usize {
            more.extend(store(*list.add(i)).into_iter().flat_map(|s| s.certs.iter().cloned()));
        }
        let exclusive = if size >= at(44, 72) { certs(at(40, 64)) } else { None };
        // (Restricted roots must be the system's too.)
        let all = || [web_roots(), roots()].concat();
        let same = |a: &Cert, b: &Cert| a.subject == b.subject && a.key_info == b.key_info;
        let roots = exclusive.or_else(|| certs(PTR).map(|r| r.into_iter().filter(|c| all().iter().any(|a| same(a, c))).collect()));
        *out = Box::into_raw(Box::new(Engine { roots, more })) as usize;
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CertFreeCertificateChainEngine(h: usize) {
    if h > 0xffff {
        unsafe { drop(Box::from_raw(h as *mut Engine)) };
    }
}

/// CertVerifyCertificateChainPolicy: is the chain good for a policy
/// (base 1, Authenticode 2 and 3, SSL 4, basic constraints 5, NT 6,
/// Microsoft's root 7)? The answer is in the status; FALSE is for a
/// policy that is not known.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CertVerifyCertificateChainPolicy(policy: usize, chain: usize, para: *const u32, status: *mut u32) -> i32 {
    if !(1..=7).contains(&policy) || chain == 0 || status.is_null() {
        return fail(ERROR_FILE_NOT_FOUND, FALSE);
    }
    unsafe {
        let c = &*(chain as *const Chain);
        let flags = if para.is_null() { 0 } else { *para.add(1) };
        let bits = c.context.errors;
        // CERT_CHAIN_POLICY_IGNORE_NOT_TIME_VALID, ALLOW_UNKNOWN_CA,
        // IGNORE_WRONG_USAGE
        let mut e = if bits & 0x1_0000 != 0 {
            0x800b_010a // CERT_E_CHAINING
        } else if bits & 8 != 0 {
            0x8009_6004 // TRUST_E_CERT_SIGNATURE
        } else if bits & 0x20 != 0 && flags & 0x10 == 0 {
            0x800b_0109 // CERT_E_UNTRUSTEDROOT
        } else if bits & 1 != 0 && flags & 7 == 0 {
            0x800b_0101 // CERT_E_EXPIRED
        } else if bits & 0x10 != 0 && flags & 0x20 == 0 {
            0x800b_0110 // CERT_E_WRONG_USAGE
        } else if bits & 4 != 0 {
            if policy == 4 { 0x8009_2010 } else { 0x800b_010c } // CRYPT_E_REVOKED, CERT_E_REVOKED
        } else if bits & 0x40 != 0 && flags & 0x500 != 0x500 {
            // IGNORE_END_REV_UNKNOWN, _CA_: CRYPT_E_REVOCATION_OFFLINE,
            // NO_REVOCATION_CHECK
            if bits & 0x100_0000 != 0 { 0x8009_2013 } else { 0x8009_2012 }
        } else {
            0
        };
        if policy == 7 {
            let top = c.elements.last().and_then(|e| cert_of(e.cert));
            let ours = top.is_some_and(|t| authenticode::ROOTS.iter().any(|r| *r == &t.raw[..]));
            if !ours {
                e = 0x800b_0109;
            }
        }
        if policy == 4 && e == 0 && flags & 0x40 == 0 && !para.is_null() {
            // HTTPSPolicyCallbackData { size, client's (1) or server's (2)
            // certificate, checks not wanted, the server's name }
            let extra = addr(para, 8) as *const u32;
            if !extra.is_null() && *extra.add(1) == 2 && *extra.add(2) & 0x1000 == 0 {
                let name = addr(extra, crate::at(12, 16)) as *const u16;
                let leaf = c.elements.first().and_then(|e| cert_of(e.cert));
                if !name.is_null() && !leaf.is_some_and(|l| authenticode::web::is_for(l, &String::from_utf16_lossy(wstr(name)))) {
                    e = 0x800b_010f; // CERT_E_CN_NO_MATCH
                }
            }
        }
        // CERT_CHAIN_POLICY_STATUS { size, error, chain, element, extra }
        *status.add(1) = e;
        let at = c.elements.iter().position(|e| e.errors != 0).map_or(-1i32 as u32, |i| i as u32);
        *status.add(2) = if e == 0 { u32::MAX } else { 0 };
        *status.add(3) = if e == 0 { u32::MAX } else { at };
    }
    TRUE
}

// ---- Messages ----

struct Message {
    refs: u32,
    data: Vec<u8>,
    signed: Option<Signed>,
}

unsafe fn message<'a>(h: usize) -> Option<&'a mut Message> {
    (h != 0).then(|| unsafe { &mut *(h as *mut Message) })
}

fn new_message(data: Vec<u8>) -> usize {
    let signed = Signed::parse(&data);
    Box::into_raw(Box::new(Message { refs: 1, data, signed })) as usize
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CryptMsgOpenToDecode(_encoding: u32, _flags: u32, _ty: u32, _prov: usize, _recipient: usize, _stream: usize) -> usize {
    new_message(Vec::new())
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptMsgUpdate(h: usize, d: *const u8, n: u32, last: i32) -> i32 {
    let Some(m) = (unsafe { message(h) }) else { return fail(E_INVALIDARG, FALSE) };
    m.data.extend_from_slice(unsafe { slice(d, n) });
    if last != 0 {
        m.signed = Signed::parse(&m.data);
        if m.signed.is_none() {
            return fail(CRYPT_E_ASN1_BADTAG, FALSE);
        }
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptMsgDuplicate(h: usize) -> usize {
    if let Some(m) = unsafe { message(h) } {
        m.refs += 1;
    }
    h
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptMsgClose(h: usize) -> i32 {
    if let Some(m) = unsafe { message(h) } {
        m.refs -= 1;
        if m.refs == 0 {
            unsafe { drop(Box::from_raw(h as *mut Message)) };
        }
    }
    TRUE
}

/// CryptMsgGetParam for signed data.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptMsgGetParam(h: usize, ty: u32, index: u32, data: *mut u8, cb: *mut u32) -> i32 {
    let Some(m) = (unsafe { message(h) }) else { return fail(E_INVALIDARG, FALSE) };
    let Some(s) = &m.signed else { return fail(CRYPT_E_INVALID_MSG_TYPE, FALSE) };
    let i = index as usize;
    let dword = |v: u32| v.to_le_bytes().to_vec();
    let signer = s.signers.get(i);
    let needs_signer = matches!(ty, 6..=10 | 28);
    if needs_signer && signer.is_none() {
        return fail(0x8009_1008 /* CRYPT_E_INVALID_INDEX */, FALSE);
    }
    let make: Box<dyn Fn(usize) -> Vec<u8>> = match ty {
        // CMSG_TYPE_PARAM: CMSG_SIGNED
        1 => Box::new(move |_| dword(2)),
        2 => Box::new(|_| read(&s.content).map_or(Vec::new(), |c| if c.tag == der::OCTET_STRING { c.body.to_vec() } else { c.raw.to_vec() })),
        4 => Box::new(|_| der::oid_text(&s.content_type).into_bytes().into_iter().chain([0]).collect()),
        5 => Box::new(move |_| dword(s.signers.len() as u32)),
        6 => Box::new(move |base| {
            let mut o = Out::new(base, SIGNER_INFO);
            o.signer(0, signer.unwrap());
            o.v
        }),
        // The signer's certificate by its issuer and number
        7 => Box::new(move |base| {
            let mut o = Out::new(base, CERT_INFO);
            let s = signer.unwrap();
            o.blob(CERT_SERIAL, &backwards(&s.serial));
            o.blob(CERT_ISSUER, &s.issuer);
            o.v
        }),
        8 => Box::new(move |base| {
            let mut o = Out::new(base, ALGORITHM);
            o.algorithm(0, &signer.unwrap().digest_algorithm);
            o.v
        }),
        9 | 10 => {
            let s = signer.unwrap();
            let a = if ty == 9 { &s.attributes } else { &s.unsigned };
            if a.is_empty() {
                return fail(0x8009_100f /* CRYPT_E_ATTRIBUTES_MISSING */, FALSE);
            }
            Box::new(move |base| {
                let mut o = Out::new(base, BLOB);
                o.attributes(0, a);
                o.v
            })
        }
        11 => Box::new(move |_| dword(s.certs.len() as u32)),
        12 => match s.certs.get(i) {
            Some(c) => Box::new(move |_| c.raw.clone()),
            None => return fail(0x8009_1008, FALSE),
        },
        13 => Box::new(move |_| dword(0)),
        27 => Box::new(move |_| signer.map_or(Vec::new(), |s| s.signature.clone())),
        29 => Box::new(|_| m.data.clone()),
        _ => return fail(CRYPT_E_INVALID_MSG_TYPE, FALSE),
    };
    unsafe { give(&*make, data, cb) }
}

/// The certificate of a message's signer, whose signature is checked
/// unless only the signer is asked for (CMSG_SIGNER_ONLY_FLAG 2).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptMsgGetAndVerifySigner(h: usize, n: u32, stores: *const usize, flags: u32, cert: *mut usize, index: *mut u32) -> i32 {
    unsafe {
        if !cert.is_null() {
            *cert = 0;
        }
        let Some(s) = message(h).and_then(|m| m.signed.as_ref()) else { return fail(E_INVALIDARG, FALSE) };
        let mut certs = if flags & 1 != 0 { Vec::new() } else { s.certs.clone() };
        for i in 0..n as usize {
            if let Some(x) = store(*stores.add(i)) {
                certs.extend(x.certs.iter().cloned());
            }
        }
        let all = 0..s.signers.len();
        // CMSG_USE_SIGNER_INDEX_FLAG
        let which = if flags & 4 != 0 { *index as usize..*index as usize + 1 } else { all };
        for i in which {
            let Some(x) = s.signers.get(i) else { break };
            let Some(c) = x.cert(&certs) else { continue };
            if flags & 2 == 0 && !x.signed(c, read(&s.content).map_or(&[], |c| c.body), Some(&s.content_type)) {
                return fail(CRYPT_E_HASH_VALUE, FALSE);
            }
            if !index.is_null() {
                *index = i as u32;
            }
            if !cert.is_null() {
                *cert = context(c.clone(), 0);
            }
            return TRUE;
        }
    }
    fail(CRYPT_E_NO_SIGNER, FALSE)
}

/// CryptQueryObject: what a file or a blob is. A certificate, signed
/// data, or a file with a signature in it.
#[unsafe(no_mangle)]
#[allow(clippy::too_many_arguments)]
pub unsafe extern "stdcall" fn CryptQueryObject(ty: u32, object: usize, expected: u32, _format: u32, _flags: u32, encoding: *mut u32, content: *mut u32, format: *mut u32, hstore: *mut usize, hmsg: *mut usize, ctx: *mut usize) -> i32 {
    const CERT: u32 = 1;
    const SIGNED: u32 = 8;
    const EMBEDDED: u32 = 10;
    let wants = |k: u32| expected & 1 << k != 0;
    unsafe {
        let mut file;
        let mut mem: &[u8];
        let source: &mut dyn Source = if ty == 1 {
            match File::open(object as *const u16, 0) {
                Some(f) => {
                    file = f;
                    &mut file
                }
                // CreateFile's error as an HRESULT
                None => return fail(GetLastError() & 0xffff, FALSE),
            }
        } else {
            mem = blob(object as *const u32);
            &mut mem
        };
        let set = |p: *mut u32, v: u32| {
            if !p.is_null() {
                *p = v;
            }
        };
        [hstore, hmsg, ctx].into_iter().filter(|p| !p.is_null()).for_each(|p| *p = 0);
        let signed = |kind: u32, p7: Vec<u8>| {
            let certs = Signed::parse(&p7)?.certs;
            set(encoding, X509_ASN | PKCS7_ASN);
            set(content, kind);
            set(format, 1);
            if !hstore.is_null() {
                *hstore = new_store(certs, None);
            }
            if !hmsg.is_null() {
                *hmsg = new_message(p7);
            }
            Some(TRUE)
        };
        if wants(EMBEDDED)
            && let Some(f) = authenticode::file::find(source)
            && let Some(r) = signed(EMBEDDED, f.pkcs7)
        {
            return r;
        }
        let n = source.size();
        if n < 1 << 24 {
            let mut d = vec![0; n as usize];
            if source.read_at(0, &mut d) {
                // Base 64 in a "-----BEGIN" frame
                if d.starts_with(b"-----BEGIN") {
                    d = base64(&d).unwrap_or(d);
                }
                if wants(CERT)
                    && let Some(c) = Cert::parse(&d)
                {
                    set(encoding, X509_ASN);
                    set(content, CERT);
                    set(format, 1);
                    if !hstore.is_null() {
                        *hstore = new_store(vec![c.clone()], None);
                    }
                    if !ctx.is_null() {
                        *ctx = context(c, 0);
                    }
                    return TRUE;
                }
                if wants(SIGNED)
                    && let Some(r) = signed(SIGNED, d)
                {
                    return r;
                }
            }
        }
    }
    fail(CRYPT_E_NO_MATCH, FALSE)
}

// ---- Keys, hashes, encodings ----

fn hash_of(alg: u32) -> Option<Hash> {
    Some(match alg {
        0x8003 => Hash::Md5,
        // CALG_SHA1; 0 is the default
        0 | 0x8004 => Hash::Sha1,
        0x800c => Hash::Sha256,
        0x800d => Hash::Sha384,
        0x800e => Hash::Sha512,
        _ => return None,
    })
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptHashCertificate(_prov: usize, alg: u32, _flags: u32, d: *const u8, n: u32, hash: *mut u8, cb: *mut u32) -> i32 {
    let Some(h) = hash_of(alg) else { return fail(0x8009_0008, FALSE) };
    unsafe { give(&|_| h.digest(slice(d, n)), hash, cb) }
}

/// The hash of a CERT_PUBLIC_KEY_INFO, as it is in a certificate.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptHashPublicKeyInfo(_prov: usize, alg: u32, _flags: u32, _encoding: u32, info: *const u32, hash: *mut u8, cb: *mut u32) -> i32 {
    let Some(h) = hash_of(alg) else { return fail(0x8009_0008, FALSE) };
    unsafe {
        let d = encode_key_info(info);
        give(&|_| h.digest(&d), hash, cb)
    }
}

fn encode_oid(text: &[u8]) -> Vec<u8> {
    let mut v = Vec::new();
    let mut n = text.split(|c| *c == b'.').map(|p| p.iter().fold(0u64, |a, c| a * 10 + c.wrapping_sub(b'0') as u64));
    let first = n.next().unwrap_or(0) * 40 + n.next().unwrap_or(0);
    for x in core::iter::once(first).chain(n) {
        let mut b = vec![(x & 0x7f) as u8];
        let mut x = x >> 7;
        while x > 0 {
            b.push((x & 0x7f) as u8 | 0x80);
            x >>= 7;
        }
        b.reverse();
        v.extend(b);
    }
    v
}

unsafe fn encode_key_info(p: *const u32) -> Vec<u8> {
    unsafe {
        let mut alg = der::wrap(der::OID, &encode_oid(cstr(addr(p, 0) as *const u8)));
        alg.extend(blob(p.byte_add(PTR)));
        let mut v = der::wrap(der::SEQUENCE, &alg);
        let mut bits = vec![*p.byte_add(ALGORITHM + BLOB) as u8];
        bits.extend(blob(p.byte_add(ALGORITHM)));
        v.extend(der::wrap(der::BIT_STRING, &bits));
        der::wrap(der::SEQUENCE, &v)
    }
}

/// A certificate's key for ADVAPI32's calls.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptImportPublicKeyInfo(prov: usize, _encoding: u32, info: *const u32, out: *mut usize) -> i32 {
    unsafe {
        let Some(b) = authenticode::key_blob(blob(info.byte_add(ALGORITHM))) else { return fail(CRYPT_E_ASN1_BADTAG, FALSE) };
        crate::crypto::CryptImportKey(prov, b.as_ptr(), b.len() as u32, 0, 0, out)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptImportPublicKeyInfoEx(prov: usize, encoding: u32, info: *const u32, _alg: u32, _flags: u32, _aux: usize, out: *mut usize) -> i32 {
    unsafe { CryptImportPublicKeyInfo(prov, encoding, info, out) }
}

/// Is a certificate (an encoded one) signed by a CERT_PUBLIC_KEY_INFO?
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptVerifyCertificateSignature(_prov: usize, _encoding: u32, d: *const u8, n: u32, info: *const u32) -> i32 {
    let Some(c) = Cert::parse(unsafe { slice(d, n) }) else { return fail(CRYPT_E_ASN1_BADTAG, FALSE) };
    let mut by = c.clone();
    by.key_info = unsafe { encode_key_info(info) };
    if c.signed_by(&by) { TRUE } else { fail(0x8009_0006 /* NTE_BAD_SIGNATURE */, FALSE) }
}

/// CertRDNValueToStr's kinds of value: CERT_RDN_* of a tag.
fn rdn_kind(tag: u8) -> u32 {
    match tag {
        0x12 => 3,
        0x13 => 4,
        0x14 => 5,
        0x16 => 7,
        0x1e => 12,
        0x0c => 13,
        _ => 2,
    }
}

/// CryptDecodeObject: the structure types callers use, by number or OID.
fn decode<'a>(ty: &[u8], d: &'a [u8]) -> Option<Box<dyn Fn(usize) -> Vec<u8> + 'a>> {
    let top = read(d)?;
    Some(match ty {
        // X509_CERT_TO_BE_SIGNED
        b"2" => {
            let c = Cert::parse(d)?;
            Box::new(move |b| {
                let mut o = Out::new(b, CERT_INFO);
                o.cert_info(0, &c);
                o.v
            })
        }
        // X509_NAME, UNICODE_NAME: CERT_NAME_INFO { count, CERT_RDN {
        // count, CERT_RDN_ATTR { OID, kind, value } } }
        b"7" | b"20" => {
            let wide = ty == b"20";
            Box::new(move |b| {
                let sets: Vec<Vec<Der>> = top.items().map(|s| s.items().collect()).collect();
                let mut o = Out::new(b, BLOB);
                o.put(0, sets.len() as u32);
                let list = o.more(BLOB * sets.len());
                o.addr(PTR, b + list);
                for (i, s) in sets.iter().enumerate() {
                    o.put(list + BLOB * i, s.len() as u32);
                    let at = o.more(EXTENSION * s.len());
                    o.addr(list + BLOB * i + PTR, b + at);
                    for (k, a) in s.iter().enumerate() {
                        let x = at + EXTENSION * k;
                        let mut it = a.items();
                        let (Some(oid), Some(v)) = (it.next(), it.next()) else { continue };
                        o.oid(x, oid.body);
                        o.put(x + PTR, rdn_kind(v.tag));
                        if wide {
                            let t: Vec<u8> = string(&v).into_iter().chain([0]).flat_map(u16::to_le_bytes).collect();
                            o.blob(x + 2 * PTR, &t);
                            o.put(x + 2 * PTR, t.len() as u32 - 2);
                        } else {
                            o.blob(x + 2 * PTR, v.body);
                        }
                    }
                }
                o.v
            })
        }
        // X509_PUBLIC_KEY_INFO
        b"8" => Box::new(move |b| {
            let mut o = Out::new(b, KEY_INFO);
            o.key_info(0, d);
            o.v
        }),
        // RSA_CSP_PUBLICKEYBLOB
        b"19" => {
            let k = authenticode::key_blob(d)?;
            Box::new(move |_| k.clone())
        }
        // X509_BASIC_CONSTRAINTS2 { is an authority, has a path length,
        // which }
        b"15" | b"2.5.29.19" => {
            let mut v = vec![0u8; 12];
            for i in top.items() {
                match i.tag {
                    1 => v[0] = (i.body != [0]) as u8,
                    _ => {
                        v[4] = 1;
                        v[8] = *i.body.last()?;
                    }
                }
            }
            Box::new(move |_| v.clone())
        }
        // X509_OCTET_STRING, X509_BITS/KEY_USAGE
        b"25" => Box::new(move |b| {
            let mut o = Out::new(b, BLOB);
            o.blob(0, top.body);
            o.v
        }),
        b"14" | b"26" | b"2.5.29.15" => Box::new(move |b| {
            let mut o = Out::new(b, at(12, 24));
            o.bits(0, &top);
            o.v
        }),
        // X509_ENHANCED_KEY_USAGE { count, OIDs }
        b"36" | b"2.5.29.37" => Box::new(move |b| {
            let oids: Vec<&[u8]> = top.items().map(|o| o.body).collect();
            let mut o = Out::new(b, BLOB);
            o.put(0, oids.len() as u32);
            let at = o.more(PTR * oids.len());
            o.addr(PTR, b + at);
            for (i, x) in oids.iter().enumerate() {
                o.oid(at + PTR * i, x);
            }
            o.v
        }),
        // X509_ALTERNATE_NAME { count, CERT_ALT_NAME_ENTRY { which, text
        // or blob } }
        b"12" | b"2.5.29.17" | b"2.5.29.18" => Box::new(move |b| {
            let size = at(12, 24);
            let names: Vec<Der> = top.items().collect();
            let mut o = Out::new(b, BLOB);
            o.put(0, names.len() as u32);
            let list = o.more(size * names.len());
            o.addr(PTR, b + list);
            for (i, n) in names.iter().enumerate() {
                let x = list + size * i;
                o.put(x, (n.tag & 31) as u32 + 1);
                match n.tag {
                    // rfc822Name, dNSName, uniformResourceIdentifier
                    0x81 | 0x82 | 0x86 => {
                        let text: Vec<u8> = n.body.iter().map(|&b| b as u16).chain([0]).flat_map(u16::to_le_bytes).collect();
                        let p = o.bytes(&text);
                        o.addr(x + PTR, p);
                    }
                    0x88 => o.oid(x + PTR, n.body),
                    _ => o.blob(x + PTR, n.body),
                }
            }
            o.v
        }),
        // PKCS_UTC_TIME, X509_CHOICE_OF_TIME, szOID_RSA_signingTime
        b"17" | b"30" | b"1.2.840.113549.1.9.5" => {
            let t = der::time(&top)?;
            Box::new(move |_| t.to_le_bytes().to_vec())
        }
        // PKCS7_SIGNER_INFO, szOID_RSA_counterSign
        b"500" | b"501" | b"1.2.840.113549.1.9.6" => {
            let s = Signer::parse(&top)?;
            Box::new(move |b| {
                let mut o = Out::new(b, SIGNER_INFO);
                o.signer(0, &s);
                o.v
            })
        }
        // SPC_SP_OPUS_INFO { program's name, more info, publisher }, the
        // last two SPC_LINK { choice 1 URL, its text }
        b"1.3.6.1.4.1.311.2.1.12" => Box::new(move |b| {
            let mut o = Out::new(b, 3 * PTR);
            for i in top.items() {
                let Some(x) = read(i.body) else { continue };
                let text = |x: &Der| {
                    let mut t: Vec<u16> = if x.tag == 0x80 && i.tag == 0xa0 { x.body.chunks_exact(2).map(|c| u16::from_be_bytes([c[0], c[1]])).collect() } else { x.body.iter().map(|&b| b as u16).collect() };
                    t.push(0);
                    t.into_iter().flat_map(u16::to_le_bytes).collect::<Vec<u8>>()
                };
                let p = o.bytes(&text(&x));
                match i.tag {
                    0xa0 => o.addr(0, p),
                    0xa1 | 0xa2 => {
                        let link = o.more(2 * PTR);
                        o.put(link, 1);
                        o.addr(link + PTR, p);
                        o.addr(if i.tag == 0xa1 { PTR } else { 2 * PTR }, b + link);
                    }
                    _ => {}
                }
            }
            o.v
        }),
        _ => return None,
    })
}

unsafe fn type_name(ty: usize) -> Vec<u8> {
    if ty < 0x1_0000 { alloc::format!("{ty}").into_bytes() } else { unsafe { cstr(ty as *const u8).to_vec() } }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptDecodeObject(_encoding: u32, ty: usize, d: *const u8, n: u32, _flags: u32, out: *mut u8, cb: *mut u32) -> i32 {
    let t = unsafe { type_name(ty) };
    match decode(&t, unsafe { slice(d, n) }) {
        Some(f) => unsafe { give(&*f, out, cb) },
        None => {
            crate::trace(&[b"w32adv: CryptDecodeObject cannot decode type ", &t[..]].concat());
            fail(CRYPT_E_ASN1_BADTAG, FALSE)
        }
    }
}

/// With CRYPT_DECODE_ALLOC_FLAG (0x8000) in LocalAlloc's memory, or that
/// of CRYPT_DECODE_PARA { size, alloc, free }.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptDecodeObjectEx(encoding: u32, ty: usize, d: *const u8, n: u32, flags: u32, para: *const u32, out: *mut u8, cb: *mut u32) -> i32 {
    unsafe {
        if flags & 0x8000 == 0 {
            return CryptDecodeObject(encoding, ty, d, n, flags, out, cb);
        }
        let mut size = 0;
        if CryptDecodeObject(encoding, ty, d, n, flags, core::ptr::null_mut(), &mut size) == 0 {
            return FALSE;
        }
        let p = if !para.is_null() && *para as usize >= 3 * PTR && addr(para, PTR) != 0 {
            let f: extern "stdcall" fn(usize) -> usize = core::mem::transmute(addr(para, PTR));
            f(size as usize)
        } else {
            crate::LocalAlloc(0, size as usize)
        };
        if p == 0 {
            return fail(err::NOT_ENOUGH_MEMORY, FALSE);
        }
        (out as *mut usize).write(p);
        if !cb.is_null() {
            *cb = size;
        }
        CryptDecodeObject(encoding, ty, d, n, flags, p as *mut u8, &mut size)
    }
}

const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Base 64, of a framed text only what is in the frame.
fn base64(t: &[u8]) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    let (mut acc, mut bits) = (0u32, 0);
    for line in t.split(|c| *c == b'\n') {
        if line.starts_with(b"-----") {
            if line.starts_with(b"-----END") {
                break;
            }
            continue;
        }
        for c in line {
            if matches!(c, b'\r' | b' ' | b'\t' | b'=' | 0) {
                continue;
            }
            acc = acc << 6 | ALPHABET.iter().position(|a| a == c)? as u32;
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push((acc >> bits) as u8);
            }
        }
    }
    Some(out)
}

fn to_text(d: &[u8], flags: u32) -> Option<Vec<u8>> {
    let end: &[u8] = if flags & 0x4000_0000 != 0 {
        b""
    } else if flags & 0x8000_0000 != 0 {
        b"\n"
    } else {
        b"\r\n"
    };
    let mut v = Vec::new();
    match flags & 0xff {
        // With a certificate's frame, bare, a request's, a CRL's
        k @ (0 | 1 | 3 | 9) => {
            let name: &[u8] = match k {
                0 => b"CERTIFICATE",
                3 => b"NEW CERTIFICATE REQUEST",
                _ => b"X509 CRL",
            };
            if k != 1 {
                v.extend([b"-----BEGIN ", name, b"-----", end].concat());
            }
            for line in d.chunks(48) {
                for c in line.chunks(3) {
                    let x = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
                    for i in 0..4 {
                        v.push(if i <= c.len() { ALPHABET[(x >> (18 - 6 * i)) as usize & 63] } else { b'=' });
                    }
                }
                v.extend(end);
            }
            if k != 1 {
                v.extend([b"-----END ", name, b"-----", end].concat());
            }
        }
        2 => v.extend(d),
        // CRYPT_STRING_HEX, HEXRAW
        k @ (4 | 12) => {
            for (i, b) in d.iter().enumerate() {
                if k == 4 && i > 0 {
                    v.push(if i % 16 == 0 { b'\n' } else { b' ' });
                }
                v.extend(alloc::format!("{b:02x}").bytes());
            }
            v.extend(end);
        }
        _ => return None,
    }
    Some(v)
}

unsafe fn binary_to_string<T: Copy + Default>(d: *const u8, n: u32, flags: u32, out: *mut T, cch: *mut u32, wide: impl Fn(u8) -> T) -> i32 {
    let Some(v) = to_text(unsafe { slice(d, n) }, flags) else { return fail(err::INVALID_PARAMETER, FALSE) };
    let t: Vec<T> = v.into_iter().map(wide).collect();
    unsafe {
        let room = cch.replace(t.len() as u32);
        if out.is_null() || room as usize <= t.len() {
            *cch += 1;
            return if out.is_null() { TRUE } else { fail(err::MORE_DATA, FALSE) };
        }
        core::ptr::copy_nonoverlapping(t.as_ptr(), out, t.len());
        *out.add(t.len()) = T::default();
    }
    TRUE
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptBinaryToStringA(d: *const u8, n: u32, flags: u32, out: *mut u8, cch: *mut u32) -> i32 {
    unsafe { binary_to_string(d, n, flags, out, cch, |b| b) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptBinaryToStringW(d: *const u8, n: u32, flags: u32, out: *mut u16, cch: *mut u32) -> i32 {
    unsafe { binary_to_string(d, n, flags, out, cch, |b| b as u16) }
}

unsafe fn string_to_binary(t: &[u8], flags: u32, out: *mut u8, cb: *mut u32, skip: *mut u32, used: *mut u32) -> i32 {
    let hex = || {
        let d: Option<Vec<u8>> = t.iter().filter(|c| !c.is_ascii_whitespace()).map(|c| (*c as char).to_digit(16).map(|x| x as u8)).collect();
        d.filter(|d| d.len() % 2 == 0).map(|d| d.chunks(2).map(|p| p[0] << 4 | p[1]).collect::<Vec<u8>>())
    };
    let framed = t.windows(10).any(|w| w == b"-----BEGIN");
    let (kind, v) = match flags & 0xff {
        0 => (0, if framed { base64(t) } else { None }),
        1 => (1, base64(t)),
        2 => (2, Some(t.to_vec())),
        4 | 12 => (flags & 0xff, hex()),
        // CRYPT_STRING_BASE64_ANY, ANY
        6 | 7 => (!framed as u32, base64(t)),
        8 => (4, hex()),
        _ => (0, None),
    };
    // ERROR_INVALID_DATA
    let Some(v) = v else { return fail(13, FALSE) };
    unsafe {
        if !skip.is_null() {
            *skip = 0;
        }
        if !used.is_null() {
            *used = kind;
        }
        give(&|_| v.clone(), out, cb)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptStringToBinaryA(s: *const u8, n: u32, flags: u32, out: *mut u8, cb: *mut u32, skip: *mut u32, used: *mut u32) -> i32 {
    unsafe {
        let t = if n == 0 { cstr(s) } else { slice(s, n) };
        string_to_binary(t, flags, out, cb, skip, used)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptStringToBinaryW(s: *const u16, n: u32, flags: u32, out: *mut u8, cb: *mut u32, skip: *mut u32, used: *mut u32) -> i32 {
    unsafe {
        let t = if n == 0 { wstr(s) } else { core::slice::from_raw_parts(s, n as usize) };
        let t: Vec<u8> = t.iter().map(|&c| if c < 256 { c as u8 } else { b'?' }).collect();
        string_to_binary(&t, flags, out, cb, skip, used)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptMemAlloc(n: u32) -> usize {
    unsafe { crate::LocalAlloc(0, n as usize) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptMemFree(p: usize) {
    unsafe { LocalFree(p) };
}

unsafe extern "stdcall" {
    #[link_name = "W32KERN.LocalFree"]
    fn LocalFree(p: usize) -> usize;
}

// ---- CryptProtectData ----

const PROTECTED: &[u8; 8] = b"rs2prot1";

/// The user's key, made when first wanted. It is in the registry, where
/// anyone with the disk can read it: what it keeps is unreadable only
/// to who has the data alone.
fn master() -> Vec<u8> {
    let (path, value) = (wz("Software\\Microsoft\\Protect"), wz("Rs2Key"));
    let (mut k, mut n, mut b) = (0u32, 32u32, vec![0u8; 32]);
    unsafe {
        if r_RegCreateKeyExW(HKCU, path.as_ptr() as usize, 0, 0, 0, KEY_ALL_ACCESS, 0, &raw mut k as usize, 0) != 0 {
            return b;
        }
        if r_RegQueryValueExW(k, value.as_ptr() as usize, 0, 0, b.as_mut_ptr() as usize, &raw mut n as usize) != 0 || n != 32 {
            b.resize(32, 0);
            crate::crypto::random(&mut b);
            r_RegSetValueExW(k, value.as_ptr() as usize, 0, REG_BINARY, b.as_ptr() as usize, 32);
        }
        r_RegCloseKey(k);
    }
    b
}

/// { magic, salt (16), check (32), AES-256 in CBC mode of { length of the
/// description, it, data } }.
fn seal_keys(salt: &[u8], entropy: &[u8]) -> (Vec<u8>, Vec<u8>) {
    let m = master();
    let h = |t: &[u8]| Hash::Sha256.digest(&[t, &m, salt, entropy].concat());
    (h(b"encrypt"), h(b"check"))
}

fn check_of(key: &[u8], data: &[u8]) -> Vec<u8> {
    // HMAC-SHA-256
    let pad = |x: u8| -> Vec<u8> { (0..64).map(|i| key.get(i).copied().unwrap_or(0) ^ x).collect() };
    let inner = Hash::Sha256.digest(&[&pad(0x36)[..], data].concat());
    Hash::Sha256.digest(&[&pad(0x5c)[..], &inner].concat())
}

unsafe fn local(b: &[u8], out: *mut u32) -> i32 {
    unsafe {
        let p = crate::LocalAlloc(0, b.len().max(1));
        if p == 0 {
            return fail(err::NOT_ENOUGH_MEMORY, FALSE);
        }
        core::ptr::copy_nonoverlapping(b.as_ptr(), p as *mut u8, b.len());
        *out = b.len() as u32;
        (out.byte_add(PTR) as *mut usize).write_unaligned(p);
    }
    TRUE
}

/// CryptProtectMemory(data, bytes, flags): blocks of 16 made unreadable in
/// a dump of the process's memory. rs2 keeps them so by a key made of
/// their place in the block alone: other processes (flags 1 and 2) can
/// read them back.
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptProtectMemory(p: *mut u8, n: u32, _flags: u32) -> i32 {
    if p.is_null() || n % 16 != 0 {
        return crate::fail(87, 0);
    }
    for i in 0..n as usize {
        unsafe { *p.add(i) ^= (i as u8).wrapping_mul(0x9d) ^ 0xa7 };
    }
    1
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptUnprotectMemory(p: *mut u8, n: u32, flags: u32) -> i32 {
    unsafe { CryptProtectMemory(p, n, flags) }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptProtectData(data: *const u32, description: *const u16, entropy: *const u32, _r: usize, _prompt: usize, _flags: u32, out: *mut u32) -> i32 {
    unsafe {
        let d = wstr(description);
        let mut p = (d.len() as u32).to_le_bytes().to_vec();
        p.extend(d.iter().flat_map(|c| c.to_le_bytes()));
        p.extend(blob(data));
        let pad = 16 - p.len() % 16;
        p.resize(p.len() + pad, pad as u8);
        let mut salt = [0u8; 16];
        crate::crypto::random(&mut salt);
        let (key, check) = seal_keys(&salt, blob(entropy));
        let mut iv = salt;
        cryptoapi::cipher::run(&cryptoapi::cipher::Cipher::aes(&key), cryptoapi::cipher::Mode::Cbc, &mut iv, &mut p, false);
        local(&[PROTECTED, &salt[..], &check_of(&check, &p), &p].concat(), out)
    }
}

#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CryptUnprotectData(data: *const u32, description: *mut usize, entropy: *const u32, _r: usize, _prompt: usize, _flags: u32, out: *mut u32) -> i32 {
    const ERROR_INVALID_DATA: u32 = 13;
    unsafe {
        let b = blob(data);
        if b.len() < 56 + 16 || &b[..8] != PROTECTED || b.len() % 16 != 56 % 16 {
            return fail(ERROR_INVALID_DATA, FALSE);
        }
        let mut iv: [u8; 16] = b[8..24].try_into().unwrap();
        let (key, check) = seal_keys(&iv, blob(entropy));
        let mut p = b[56..].to_vec();
        if check_of(&check, &p) != b[24..56] {
            return fail(ERROR_INVALID_DATA, FALSE);
        }
        cryptoapi::cipher::run(&cryptoapi::cipher::Cipher::aes(&key), cryptoapi::cipher::Mode::Cbc, &mut iv, &mut p, true);
        p.truncate(p.len() - (p[p.len() - 1] as usize).min(p.len()));
        let n = u32::from_le_bytes(p[..4].try_into().unwrap()) as usize * 2;
        if !description.is_null() {
            let mut d = p[4..4 + n].to_vec();
            d.extend([0, 0]);
            let mut pair = [0usize; 2];
            local(&d, pair.as_mut_ptr() as *mut u32);
            *description = pair[1];
        }
        local(&p[4 + n..], out)
    }
}

// ---- WINTRUST ----

mod wintrust;

/// CertAddStoreToCollection: the store's certificates now, not those it
/// gets later; each once (the user's and the machine's store have many in
/// common, and an enumeration knows its place by the certificate).
#[unsafe(no_mangle)]
pub unsafe extern "stdcall" fn CertAddStoreToCollection(all: usize, h: usize, _flags: u32, _priority: u32) -> i32 {
    let v = match unsafe { store(h) } {
        Some(s) => s.certs.clone(),
        None => return TRUE,
    };
    let Some(a) = (unsafe { store(all) }) else { return fail(E_INVALIDARG, FALSE) };
    for c in v {
        if !a.certs.contains(&c) {
            a.certs.push(c);
        }
    }
    TRUE
}

/// No lists of withdrawn certificates.
#[unsafe(no_mangle)]
pub extern "stdcall" fn CertEnumCRLsInStore(_h: usize, _prev: usize) -> usize {
    fail(CRYPT_E_NOT_FOUND, 0)
}

#[unsafe(no_mangle)]
pub extern "stdcall" fn CertFreeCRLContext(_crl: usize) -> i32 {
    TRUE
}
