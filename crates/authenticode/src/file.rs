//! Where programs, cabinets and installer packages keep their signature,
//! and what of them is hashed for it.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::der::read;
use crate::{Cert, Hash, Signed, Trust, Verified, trusted};

/// A file's bytes.
pub trait Source {
    fn size(&self) -> u64;
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> bool;
}

impl Source for &[u8] {
    fn size(&self) -> u64 {
        self.len() as u64
    }
    fn read_at(&mut self, off: u64, buf: &mut [u8]) -> bool {
        match self.get(off as usize..off as usize + buf.len()) {
            Some(b) => {
                buf.copy_from_slice(b);
                true
            }
            None => false,
        }
    }
}

/// A file's signature (PKCS #7 DER) and the ranges that are hashed.
pub struct Found {
    pub pkcs7: Vec<u8>,
    ranges: Vec<(u64, u64)>,
    /// An installer package's streams, hashed whole.
    package: bool,
    /// The package's MsiDigitalSignatureEx: the hash of its directory.
    directory: Option<Vec<u8>>,
}

fn get(s: &mut dyn Source, off: u64, n: usize) -> Option<Vec<u8>> {
    if off.checked_add(n as u64)? > s.size() || n > 1 << 24 {
        return None;
    }
    let mut v = vec![0; n];
    s.read_at(off, &mut v).then_some(v)
}

fn u32_at(b: &[u8], o: usize) -> Option<u64> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?) as u64)
}

pub fn find(s: &mut dyn Source) -> Option<Found> {
    let head = get(s, 0, 64)?;
    match &head[..4] {
        [b'M', b'Z', ..] => program(s, &head),
        b"MSCF" => cabinet(s, &head),
        [0xd0, 0xcf, 0x11, 0xe0] => package(s),
        _ => None,
    }
}

fn program(s: &mut dyn Source, head: &[u8]) -> Option<Found> {
    let pe = u32_at(head, 60)?;
    let h = get(s, pe, 24 + 112 + 40)?;
    if &h[..4] != b"PE\0\0" {
        return None;
    }
    // The optional header's checksum, and the entry for certificates.
    let sum = pe + 24 + 64;
    let dir = match h[24..26] {
        [0x0b, 1] => 24 + 96 + 32,
        [0x0b, 2] => 24 + 112 + 32,
        _ => return None,
    };
    let (at, len) = (u32_at(&h, dir)?, u32_at(&h, dir + 4)?);
    if at == 0 || len < 8 || at + len > s.size() {
        return None;
    }
    let c = get(s, at, len as usize)?;
    // WIN_CERTIFICATE { length, revision, type 2 (PKCS #7) }
    let n = u32_at(&c, 0)? as usize;
    if c[6..8] != [2, 0] {
        return None;
    }
    let dir = pe + dir as u64;
    let ranges = vec![(0, sum), (sum + 4, dir), (dir + 8, at), (at + len, s.size())];
    Some(Found { pkcs7: c.get(8..n)?.to_vec(), ranges, package: false, directory: None })
}

fn cabinet(s: &mut dyn Source, h: &[u8]) -> Option<Found> {
    // A reserved area of 20 bytes in the header, which says where the
    // signature is, after the cabinet.
    if h[30] & 4 == 0 || h[36..38] != [20, 0] {
        return None;
    }
    let (at, len) = (u32_at(h, 44)?, u32_at(h, 48)?);
    if at < 60 || len == 0 {
        return None;
    }
    Some(Found { pkcs7: get(s, at, len as usize)?, ranges: vec![(0, 4), (8, 34), (56, at)], package: false, directory: None })
}

const SIGNATURE: &str = "\u{5}DigitalSignature";
const SIGNATURE_EX: &str = "\u{5}MsiDigitalSignatureEx";

fn whole(s: &mut dyn Source) -> Option<cfb::Storage> {
    let n = s.size();
    if n > 1 << 28 {
        return None;
    }
    let mut v = vec![0; n as usize];
    if !s.read_at(0, &mut v) {
        return None;
    }
    cfb::read(&v)
}

fn package(s: &mut dyn Source) -> Option<Found> {
    let st = whole(s)?;
    let pkcs7 = st.streams.get(SIGNATURE)?.clone();
    Some(Found { pkcs7, ranges: vec![], package: true, directory: st.streams.get(SIGNATURE_EX).cloned() })
}

fn bytes(n: &str) -> Vec<u8> {
    n.encode_utf16().flat_map(u16::to_le_bytes).collect()
}

/// What is in a storage, but the signature, in the order of the names'
/// bytes.
fn names(st: &cfb::Storage, top: bool) -> Vec<(Vec<u8>, String)> {
    let mut names: Vec<(Vec<u8>, String)> = st.streams.keys().chain(st.storages.keys()).filter(|n| !top || *n != SIGNATURE && *n != SIGNATURE_EX).map(|n| (bytes(n), n.clone())).collect();
    names.sort();
    names
}

/// The streams, then the class.
fn hash_storage(st: &cfb::Storage, top: bool, h: &mut crate::Hasher) {
    for (_, n) in names(st, top) {
        if let Some(d) = st.streams.get(&n) {
            h.update(d);
        } else if let Some(sub) = st.storages.get(&n) {
            hash_storage(sub, false, h);
        }
    }
    h.update(&st.clsid);
}

/// The directory's entries: names, classes or sizes, state bits, times
/// (what MsiDigitalSignatureEx is the hash of). `own`: the storage's name
/// and details; the root has only its class and state bits.
fn hash_directory(st: &cfb::Storage, own: Option<(&[u8], &[u8; 20])>, h: &mut crate::Hasher) {
    h.update(own.map_or(&[][..], |o| o.0));
    h.update(&st.clsid);
    h.update(own.map_or(&st.state[..], |o| &o.1[..]));
    for (name, n) in names(st, own.is_none()) {
        let Some(d) = st.details.get(&n) else { continue };
        if let Some(s) = st.streams.get(&n) {
            h.update(&name);
            h.update(&(s.len() as u32).to_le_bytes());
            h.update(d);
        } else if let Some(sub) = st.storages.get(&n) {
            hash_directory(sub, Some((&name, d)), h);
        }
    }
}

impl Found {
    /// The hash of what is signed (None: it cannot be read, or the
    /// directory is not what was signed).
    pub fn digest(&self, s: &mut dyn Source, hash: Hash) -> Option<Vec<u8>> {
        let mut h = hash.start();
        if self.package {
            let st = whole(s)?;
            if let Some(d) = &self.directory {
                let mut x = hash.start();
                hash_directory(&st, None, &mut x);
                if x.finish() != *d {
                    return None;
                }
                h.update(d);
            }
            hash_storage(&st, true, &mut h);
            return Some(h.finish());
        }
        let mut buf = vec![0u8; 0x1_0000];
        for &(a, b) in &self.ranges {
            let mut at = a;
            while at < b {
                let n = (b - at).min(buf.len() as u64) as usize;
                if !s.read_at(at, &mut buf[..n]) {
                    return None;
                }
                h.update(&buf[..n]);
                at += n as u64;
            }
        }
        Some(h.finish())
    }
}

/// Is the file signed, still as it was then, by someone trusted?
pub fn verify(s: &mut dyn Source, roots: &[Cert], now: u64) -> Result<(Signed, Verified), Trust> {
    let f = find(s).ok_or(Trust::NoSignature)?;
    let p = Signed::parse(&f.pkcs7).ok_or(Trust::NoSignature)?;
    // SpcIndirectDataContent { type, DigestInfo { algorithm, digest } },
    // 1.3.6.1.4.1.311.2.1.4
    if p.content_type != [0x2b, 6, 1, 4, 1, 0x82, 0x37, 2, 1, 4] {
        return Err(Trust::NoSignature);
    }
    let info = read(&p.content).and_then(|c| c.items().nth(1)).ok_or(Trust::NoSignature)?;
    let mut i = info.items();
    let hash = i.next().and_then(|a| read(a.body)).and_then(|o| Hash::of(o.body)).ok_or(Trust::NoSignature)?;
    let want = i.next().ok_or(Trust::NoSignature)?.body.to_vec();
    if f.digest(s, hash) != Some(want) {
        return Err(Trust::BadDigest);
    }
    let v = trusted(&p, roots, now)?;
    Ok((p, v))
}
