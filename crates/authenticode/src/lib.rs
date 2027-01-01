//! Certificates and signatures for CRYPT32 and WINTRUST (W32ADV,
//! docs/WIN32.md): X.509, PKCS #7 signed data, and Authenticode's
//! signatures of programs, cabinets and installer packages. RSA with
//! MD5, SHA-1 and SHA-2 only.

#![no_std]

extern crate alloc;

pub mod der;
pub mod file;

#[cfg(test)]
mod tests;
pub mod crl;
pub mod sign;
pub mod ocsp;
pub mod web;

use alloc::vec::Vec;
use cryptoapi::rsa::Key;
use der::{Der, read};

/// Microsoft's public root certificates, which its programs' signatures
/// end at (the first two are in many programs of Microsoft's); the third (SHA-1 F40042E2...BFA2, as on Microsoft's PKI
/// repository page) also those of other publishers whom Microsoft has
/// identified (Azure's signing service).
pub const ROOTS: [&[u8]; 3] = [
    include_bytes!("../roots/microsoft-root-authority.cer"),
    include_bytes!("../roots/microsoft-root-certificate-authority.cer"),
    include_bytes!("../roots/microsoft-identity-verification-root-2020.cer"),
];

/// Who is believed about the time of a signature besides those, and only
/// about that: VeriSign's time stamping service up to 2008 (its own root,
/// Thawte's, is in no signature).
const TIME_ROOTS: [&[u8]; 1] = [include_bytes!("../roots/verisign-time-stamping-services-ca.cer")];

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Hash {
    Md5,
    Sha1,
    Sha256,
    Sha384,
    Sha512,
}

impl Hash {
    /// Of a digest's or a signature's algorithm.
    pub fn of(oid: &[u8]) -> Option<Hash> {
        Some(match oid {
            [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 2, 5] | [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 4] => Hash::Md5,
            [0x2b, 0x0e, 3, 2, 0x1a] | [0x2b, 0x0e, 3, 2, 0x1d] | [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 5] => Hash::Sha1,
            [0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, 1] | [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 11] => Hash::Sha256,
            [0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, 2] | [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 12] => Hash::Sha384,
            [0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, 3] | [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 13] => Hash::Sha512,
            // ecdsa-with-SHA256, -SHA384 and -SHA512
            [0x2a, 0x86, 0x48, 0xce, 0x3d, 4, 3, 2] => Hash::Sha256,
            [0x2a, 0x86, 0x48, 0xce, 0x3d, 4, 3, 3] => Hash::Sha384,
            [0x2a, 0x86, 0x48, 0xce, 0x3d, 4, 3, 4] => Hash::Sha512,
            _ => return None,
        })
    }
    /// PKCS #1's DigestInfo up to the hash.
    pub fn prefix(self) -> &'static [u8] {
        match self {
            Hash::Md5 => cryptoapi::OID_MD5,
            Hash::Sha1 => cryptoapi::OID_SHA1,
            Hash::Sha256 => cryptoapi::OID_SHA256,
            Hash::Sha384 => cryptoapi::OID_SHA384,
            Hash::Sha512 => cryptoapi::OID_SHA512,
        }
    }
    pub fn start(self) -> Hasher {
        match self {
            Hash::Md5 => Hasher::Md5(rs2crypto::Md5::new()),
            Hash::Sha1 => Hasher::Sha1(rs2crypto::Sha1::new()),
            Hash::Sha256 => Hasher::Sha256(cryptoapi::sha2::Sha256::new()),
            Hash::Sha384 => Hasher::Sha512(cryptoapi::sha2::Sha512::new_384()),
            Hash::Sha512 => Hasher::Sha512(cryptoapi::sha2::Sha512::new()),
        }
    }
    pub fn digest(self, d: &[u8]) -> Vec<u8> {
        let mut h = self.start();
        h.update(d);
        h.finish()
    }
}

pub enum Hasher {
    Md5(rs2crypto::Md5),
    Sha1(rs2crypto::Sha1),
    Sha256(cryptoapi::sha2::Sha256),
    Sha512(cryptoapi::sha2::Sha512),
}

impl Hasher {
    pub fn update(&mut self, d: &[u8]) {
        match self {
            Hasher::Md5(h) => h.update(d),
            Hasher::Sha1(h) => h.update(d),
            Hasher::Sha256(h) => h.update(d),
            Hasher::Sha512(h) => h.update(d),
        }
    }
    pub fn finish(self) -> Vec<u8> {
        match self {
            Hasher::Md5(h) => h.finish().to_vec(),
            Hasher::Sha1(h) => h.finish().to_vec(),
            Hasher::Sha256(h) => h.finish(),
            Hasher::Sha512(h) => h.finish(),
        }
    }
}

/// A certificate. Names, the key and extensions are DER.
#[derive(Clone, Debug, PartialEq)]
pub struct Cert {
    pub raw: Vec<u8>,
    /// The part that is signed.
    pub tbs: Vec<u8>,
    /// 0 for X.509 v1, 2 for v3.
    pub version: u32,
    /// Highest byte first.
    pub serial: Vec<u8>,
    pub issuer: Vec<u8>,
    pub subject: Vec<u8>,
    /// FILETIMEs.
    pub not_before: u64,
    pub not_after: u64,
    /// The signature's algorithm (an AlgorithmIdentifier).
    pub algorithm: Vec<u8>,
    pub signature: Vec<u8>,
    /// SubjectPublicKeyInfo.
    pub key_info: Vec<u8>,
    pub extensions: Vec<Extension>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Extension {
    pub oid: Vec<u8>,
    pub critical: bool,
    pub value: Vec<u8>,
}

impl Cert {
    pub fn parse(d: &[u8]) -> Option<Cert> {
        let all = read(d)?.expect(der::SEQUENCE)?;
        let mut it = all.items();
        let tbs = it.next()?.expect(der::SEQUENCE)?;
        let algorithm = it.next()?.expect(der::SEQUENCE)?;
        let signature = it.next()?.expect(der::BIT_STRING)?;
        let mut t = tbs.items();
        let mut x = t.next()?;
        let mut version = 0;
        if x.tag == 0xa0 {
            version = *read(x.body)?.body.last()? as u32;
            x = t.next()?;
        }
        let serial = x.expect(der::INTEGER)?.body.to_vec();
        t.next()?;
        let issuer = t.next()?.raw.to_vec();
        let mut valid = t.next()?.items();
        let (not_before, not_after) = (der::time(&valid.next()?)?, der::time(&valid.next()?)?);
        let subject = t.next()?.raw.to_vec();
        let key_info = t.next()?.raw.to_vec();
        let mut extensions = Vec::new();
        if let Some(e) = t.find(|e| e.tag == 0xa3) {
            for e in read(e.body)?.items() {
                let mut i = e.items();
                let oid = i.next()?.body.to_vec();
                let mut v = i.next()?;
                let critical = v.tag == 1;
                if critical {
                    v = i.next()?;
                }
                extensions.push(Extension { oid, critical, value: v.body.to_vec() });
            }
        }
        Some(Cert {
            raw: all.raw.to_vec(),
            tbs: tbs.raw.to_vec(),
            version,
            serial,
            issuer,
            subject,
            not_before,
            not_after,
            algorithm: algorithm.raw.to_vec(),
            signature: signature.body.get(1..)?.to_vec(),
            key_info,
            extensions,
        })
    }

    pub fn key(&self) -> Option<Key> {
        key_of(&self.key_info)
    }

    /// Signed by `issuer`'s key?
    pub fn signed_by(&self, issuer: &Cert) -> bool {
        signature_by(issuer, &self.algorithm, &self.tbs, &self.signature)
    }

    /// The size of the numbers of an elliptic curve's key: 32 (P-256), 48.
    pub fn curve(&self) -> Option<usize> {
        ec_key(self).map(|k| k.0.bytes)
    }

    /// `data` signed by this certificate's key (ECDSA, or PKCS #1's first
    /// way)?
    pub fn signed_data(&self, hash: Hash, data: &[u8], signature: &[u8]) -> bool {
        let digest = hash.digest(data);
        if self.curve().is_some() { check_ec(self, &digest, signature).unwrap_or(false) } else { check(self, hash, &digest, signature) }
    }

    /// The same with PSS.
    pub fn signed_pss(&self, hash: Hash, data: &[u8], signature: &[u8]) -> bool {
        self.key().is_some_and(|k| k.verify_pss(&hash.digest(data), signature, &|d| hash.digest(d)))
    }

    pub fn self_signed(&self) -> bool {
        self.issuer == self.subject
    }

    pub fn extension(&self, oid: &[u8]) -> Option<&Extension> {
        self.extensions.iter().find(|e| e.oid == oid)
    }

    /// May it sign certificates? (A v1 certificate says nothing.)
    pub fn authority(&self) -> bool {
        match self.extension(&[0x55, 0x1d, 0x13]) {
            Some(e) => read(&e.value).and_then(|s| s.items().next()).is_some_and(|b| b.tag == 1 && b.body != [0]),
            // Microsoft's authorities of the 1990s say it by an older
            // extension, or not at all.
            None => self.version < 2 || self.extension(&[0x55, 0x1d, 0x0a]).is_some() || self.self_signed(),
        }
    }

    /// May its key be used for `usage` (an extended key usage)?
    pub fn allows(&self, usage: &[u8]) -> bool {
        match self.extension(&[0x55, 0x1d, 0x25]) {
            Some(e) => read(&e.value).is_some_and(|s| s.items().any(|o| o.body == usage || o.body == [0x55, 0x1d, 0x25, 0])),
            None => true,
        }
    }
}

/// 1.3.6.1.5.5.7.3.3 and .8
pub const CODE_SIGNING: &[u8] = &[0x2b, 6, 1, 5, 5, 7, 3, 3];
pub const TIME_STAMPING: &[u8] = &[0x2b, 6, 1, 5, 5, 7, 3, 8];

/// The RSA key of a SubjectPublicKeyInfo.
pub fn key_of(info: &[u8]) -> Option<Key> {
    let mut it = read(info)?.items();
    // 1.2.840.113549.1.1.1
    if read(it.next()?.body)?.body != [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 1] {
        return None;
    }
    key_blob(it.next()?.expect(der::BIT_STRING)?.body.get(1..)?).and_then(|b| Key::from_blob(&b)).map(|k| k.0)
}

/// An RSAPublicKey as CryptoAPI's PUBLICKEYBLOB (CALG_RSA_KEYX).
pub fn key_blob(rsa: &[u8]) -> Option<Vec<u8>> {
    let mut it = read(rsa)?.expect(der::SEQUENCE)?.items();
    let n = it.next()?.expect(der::INTEGER)?.body;
    let n = &n[n.iter().take_while(|b| **b == 0).count()..];
    let e = it.next()?.expect(der::INTEGER)?.body;
    if n.is_empty() || e.len() > 5 {
        return None;
    }
    let e = e.iter().fold(0u32, |a, &b| a << 8 | b as u32);
    let mut v = alloc::vec![6, 2, 0, 0, 0, 0xa4, 0, 0];
    v.extend(0x3141_5352u32.to_le_bytes());
    v.extend((n.len() as u32 * 8).to_le_bytes());
    v.extend(e.to_le_bytes());
    v.extend(n.iter().rev());
    Some(v)
}

/// Signed by `issuer`'s key, with an AlgorithmIdentifier's way?
fn signature_by(issuer: &Cert, algorithm: &[u8], data: &[u8], signature: &[u8]) -> bool {
    let Some(oid) = read(algorithm).and_then(|a| read(a.body)) else { return false };
    let Some(hash) = Hash::of(oid.body) else { return false };
    if oid.body.starts_with(&[0x2a, 0x86, 0x48, 0xce, 0x3d]) {
        return check_ec(issuer, &hash.digest(data), signature).unwrap_or(false);
    }
    check(issuer, hash, &hash.digest(data), signature)
}

/// A certificate's key on P-256 or P-384.
fn ec_key(cert: &Cert) -> Option<(&'static cryptoapi::ecdsa::Curve, &[u8])> {
    let mut it = read(&cert.key_info)?.items();
    let mut a = it.next()?.items();
    // 1.2.840.10045.2.1, then the curve
    if a.next()?.body != [0x2a, 0x86, 0x48, 0xce, 0x3d, 2, 1] {
        return None;
    }
    let curve = match a.next()?.expect(der::OID)?.body {
        [0x2a, 0x86, 0x48, 0xce, 0x3d, 3, 1, 7] => &cryptoapi::ecdsa::P256,
        [0x2b, 0x81, 4, 0, 0x22] => &cryptoapi::ecdsa::P384,
        _ => return None,
    };
    Some((curve, it.next()?.expect(der::BIT_STRING)?.body.get(1..)?))
}

/// An ECDSA signature (its two numbers' DER) of a hash by a certificate's
/// key.
fn check_ec(cert: &Cert, digest: &[u8], signature: &[u8]) -> Option<bool> {
    let (curve, point) = ec_key(cert)?;
    let mut rs = read(signature)?.expect(der::SEQUENCE)?.items();
    let (r, s) = (rs.next()?.expect(der::INTEGER)?, rs.next()?.expect(der::INTEGER)?);
    // (Negative numbers are none.)
    if r.body.first()? & 0x80 != 0 || s.body.first()? & 0x80 != 0 {
        return None;
    }
    Some(curve.verify(point, digest, r.body, s.body))
}

/// A signature (highest byte first) of a hash by a certificate's key.
fn check(cert: &Cert, hash: Hash, digest: &[u8], signature: &[u8]) -> bool {
    let Some(k) = cert.key() else { return false };
    let s: Vec<u8> = signature.iter().rev().copied().collect();
    // (VeriSign's time stamps of the time sign the bare MD5 hash, without
    // naming it.)
    k.verify(hash.prefix(), digest, &s) || hash == Hash::Md5 && k.verify(&[], digest, &s)
}

/// One signer of signed data.
#[derive(Clone, Debug)]
pub struct Signer {
    pub version: u32,
    /// The certificate's issuer (DER) and serial number.
    pub issuer: Vec<u8>,
    pub serial: Vec<u8>,
    /// AlgorithmIdentifiers.
    pub digest_algorithm: Vec<u8>,
    pub signature_algorithm: Vec<u8>,
    pub signature: Vec<u8>,
    /// The signed and the other attributes: (OID, the values' DER).
    pub attributes: Vec<(Vec<u8>, Vec<Vec<u8>>)>,
    pub unsigned: Vec<(Vec<u8>, Vec<Vec<u8>>)>,
    /// The signed attributes as they are hashed (a SET), if any.
    signed_bytes: Vec<u8>,
}

const CONTENT_TYPE: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 9, 3];
const MESSAGE_DIGEST: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 9, 4];
const SIGNING_TIME: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 9, 5];
const COUNTER_SIGNATURE: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 9, 6];

/// Microsoft's name for an RFC 3161 time stamp of the signature, and the
/// type of what is signed in one (TSTInfo).
const TIME_TOKEN: &[u8] = &[0x2b, 6, 1, 4, 1, 0x82, 0x37, 3, 3, 1];
const TST_INFO: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 9, 16, 1, 4];

fn attributes(d: &Der) -> Option<Vec<(Vec<u8>, Vec<Vec<u8>>)>> {
    d.items()
        .map(|a| {
            let mut i = a.items();
            Some((i.next()?.body.to_vec(), i.next()?.items().map(|v| v.raw.to_vec()).collect()))
        })
        .collect()
}

impl Signer {
    pub fn parse(d: &Der) -> Option<Signer> {
        let mut it = d.items().peekable();
        let version = *it.next()?.body.last()? as u32;
        let mut id = it.next()?.expect(der::SEQUENCE)?.items();
        let (issuer, serial) = (id.next()?.raw.to_vec(), id.next()?.body.to_vec());
        let digest_algorithm = it.next()?.raw.to_vec();
        let (mut attrs, mut signed_bytes) = (Vec::new(), Vec::new());
        if let Some(a) = it.next_if(|a| a.tag == 0xa0) {
            attrs = attributes(&a)?;
            signed_bytes = der::wrap(der::SET, a.body);
        }
        let signature_algorithm = it.next()?.raw.to_vec();
        let signature = it.next()?.expect(der::OCTET_STRING)?.body.to_vec();
        let unsigned = match it.next() {
            Some(a) if a.tag == 0xa1 => attributes(&a)?,
            _ => Vec::new(),
        };
        Some(Signer { version, issuer, serial, digest_algorithm, signature_algorithm, signature, attributes: attrs, unsigned, signed_bytes })
    }

    fn attribute(&self, oid: &[u8]) -> Option<&Vec<u8>> {
        self.attributes.iter().find(|a| a.0 == oid)?.1.first()
    }

    pub fn hash(&self) -> Option<Hash> {
        Hash::of(read(read(&self.digest_algorithm)?.body)?.body)
    }

    pub fn cert<'a>(&self, certs: &'a [Cert]) -> Option<&'a Cert> {
        certs.iter().find(|c| c.serial == self.serial && c.issuer == self.issuer)
    }

    /// Did `cert`'s key sign this content? (With the content's type, for
    /// signed data, its attribute must say the same.)
    pub fn signed(&self, cert: &Cert, content: &[u8], ty: Option<&[u8]>) -> bool {
        let Some(hash) = self.hash() else { return false };
        let digest = hash.digest(content);
        if self.signed_bytes.is_empty() {
            return check(cert, hash, &digest, &self.signature);
        }
        let says = |oid, want: &[u8]| self.attribute(oid).and_then(|v| read(v)).is_some_and(|d| d.body == want);
        says(MESSAGE_DIGEST, &digest) && ty.is_none_or(|t| says(CONTENT_TYPE, t)) && check(cert, hash, &hash.digest(&self.signed_bytes), &self.signature)
    }

    /// The countersignature (a time stamp), if it is one of this
    /// signature: its signer, and the time.
    pub fn time_stamp(&self, certs: &[Cert]) -> Option<(Signer, u64)> {
        let raw = self.unsigned.iter().find(|a| a.0 == COUNTER_SIGNATURE)?.1.first()?;
        let s = Signer::parse(&read(raw)?)?;
        if !s.signed(s.cert(certs)?, &self.signature, None) {
            return None;
        }
        let t = der::time(&read(s.attribute(SIGNING_TIME)?)?)?;
        Some((s, t))
    }
}

/// An RFC 3161 token as a time stamp of `signature`: its signer's
/// certificate and the time, if the token's signature is good and it is
/// one of that signature. (Whether its signer is to be believed is not
/// looked at here.)
fn time_token(token: &Signed, signature: &[u8]) -> Option<(Cert, u64)> {
    let by = token.signers.first()?;
    if token.content_type != TST_INFO || by.attributes.is_empty() || !token.signed(by) {
        return None;
    }
    // TSTInfo { version, policy, { algorithm, hash }, serial number, time, ... }
    let mut it = read(read(&token.content)?.expect(der::OCTET_STRING)?.body)?.expect(der::SEQUENCE)?.items();
    let mut imprint = it.nth(2)?.expect(der::SEQUENCE)?.items();
    let hash = Hash::of(read(imprint.next()?.body)?.body)?;
    if matches!(hash, Hash::Md5) || imprint.next()?.expect(der::OCTET_STRING)?.body != hash.digest(signature) {
        return None;
    }
    let t = it.nth(1)?;
    let cert = by.cert(&token.certs)?;
    // The certificate must say that it is for this.
    cert.extension(&[0x55, 0x1d, 0x25])?;
    Some((cert.clone(), (t.tag == 0x18).then(|| der::time(&t))??))
}

/// PKCS #7 signed data.
#[derive(Clone, Debug)]
pub struct Signed {
    /// The content's type (an OID) and its DER.
    pub content_type: Vec<u8>,
    pub content: Vec<u8>,
    pub certs: Vec<Cert>,
    pub signers: Vec<Signer>,
}

impl Signed {
    pub fn parse(d: &[u8]) -> Option<Signed> {
        let mut it = read(d)?.expect(der::SEQUENCE)?.items();
        // 1.2.840.113549.1.7.2
        if it.next()?.body != [0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 7, 2] {
            return None;
        }
        let s = read(it.next()?.body)?.expect(der::SEQUENCE)?;
        let mut it = s.items().skip(2);
        let mut c = it.next()?.items();
        let content_type = c.next()?.body.to_vec();
        let content = c.next().map_or(Vec::new(), |c| c.body.to_vec());
        let (mut certs, mut signers) = (Vec::new(), Vec::new());
        for x in it {
            match x.tag {
                0xa0 => certs = x.items().filter_map(|c| Cert::parse(c.raw)).collect(),
                der::SET => signers = x.items().map(|s| Signer::parse(&s)).collect::<Option<_>>()?,
                _ => {}
            }
        }
        Some(Signed { content_type, content, certs, signers })
    }

    /// Did this signer sign the content?
    pub fn signed(&self, s: &Signer) -> bool {
        // What is hashed is the content without its own tag and length.
        let body = read(&self.content).map_or(&[][..], |c| c.body);
        s.cert(&self.certs).is_some_and(|c| s.signed(c, body, Some(&self.content_type)))
    }
}

/// Why a certificate or a signature is not trusted.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Trust {
    Ok,
    /// Not signed, or with a kind of signature not known here.
    NoSignature,
    /// The file is not what was signed.
    BadDigest,
    /// The signature is not its certificate's.
    BadSignature,
    /// No way to a root that is trusted.
    UntrustedRoot,
    PartialChain,
    Expired,
    WrongUsage,
}

/// A certificate and those above it, up to a root if there is one, and
/// whether all is well with them at `time`, for a use.
pub fn chain(cert: &Cert, more: &[Cert], roots: &[Cert], time: u64, usage: Option<&[u8]>) -> (Vec<Cert>, Trust) {
    let mut v = alloc::vec![cert.clone()];
    let mut trust = Trust::Ok;
    loop {
        let top = v.last().unwrap();
        if roots.contains(top) {
            break;
        }
        if top.self_signed() {
            trust = Trust::UntrustedRoot;
            break;
        }
        let up = roots.iter().chain(more).find(|c| c.subject == top.issuer && c.authority() && top.signed_by(c));
        match up {
            Some(c) if v.len() < 10 => v.push(c.clone()),
            _ => {
                trust = Trust::PartialChain;
                break;
            }
        }
    }
    if trust == Trust::Ok {
        let n = v.len();
        // (A root's own dates do not count: it is trusted as it is.)
        if v.iter().take((n - 1).max(1)).any(|c| time < c.not_before || time > c.not_after) && !(n == 1 && roots.contains(&v[0])) {
            trust = Trust::Expired;
        } else if usage.is_some_and(|u| !v[0].allows(u)) {
            trust = Trust::WrongUsage;
        }
    }
    (v, trust)
}

/// A signature's signer, his certificate's chain and the time of it.
#[derive(Clone, Debug)]
pub struct Verified {
    pub signer: usize,
    pub chain: Vec<Cert>,
    pub time: Option<u64>,
}

/// Is this signed data's signature one of code by someone trusted? With
/// a time stamp, its certificate had to be good then, else `now`.
pub fn trusted(s: &Signed, roots: &[Cert], now: u64) -> Result<Verified, Trust> {
    let signer = s.signers.first().ok_or(Trust::NoSignature)?;
    if !s.signed(signer) {
        return Err(Trust::BadSignature);
    }
    let cert = signer.cert(&s.certs).ok_or(Trust::BadSignature)?;
    let mut time = None;
    let clocks: Vec<Cert> = roots.iter().cloned().chain(TIME_ROOTS.iter().filter_map(|r| Cert::parse(r))).collect();
    if let Some((by, t)) = signer.time_stamp(&s.certs)
        && let Some(c) = by.cert(&s.certs)
        && chain(c, &s.certs, &clocks, t, Some(TIME_STAMPING)).1 == Trust::Ok
    {
        time = Some(t);
    }
    if time.is_none()
        && let Some(raw) = signer.unsigned.iter().find(|a| a.0 == TIME_TOKEN).and_then(|a| a.1.first())
        && let Some(token) = Signed::parse(raw)
        && let Some((c, t)) = time_token(&token, &signer.signature)
        && chain(&c, &token.certs, &clocks, t, Some(TIME_STAMPING)).1 == Trust::Ok
    {
        time = Some(t);
    }
    match chain(cert, &s.certs, roots, time.unwrap_or(now), Some(CODE_SIGNING)) {
        (chain, Trust::Ok) => Ok(Verified { signer: 0, chain, time }),
        (_, t) => Err(t),
    }
}
