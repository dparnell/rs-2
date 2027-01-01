//! rustls' cryptography, from rs2's crates. The suites: AES-GCM with
//! ECDHE, for TLS 1.3 and 1.2.

use alloc::boxed::Box;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicUsize, Ordering};

use authenticode::{Hash, Hasher};
use rs2crypto::aead::Gcm;
use rustls::crypto::cipher::{
    AeadKey, InboundOpaqueMessage, InboundPlainMessage, Iv, KeyBlockShape, MessageDecrypter, MessageEncrypter, NONCE_LEN, Nonce, OutboundOpaqueMessage, OutboundPlainMessage, PrefixedPayload,
    Tls12AeadAlgorithm, Tls13AeadAlgorithm, UnsupportedOperationError, make_tls12_aad, make_tls13_aad,
};
use rustls::crypto::tls12::PrfUsingHmac;
use rustls::crypto::tls13::HkdfUsingHmac;
use rustls::crypto::{ActiveKeyExchange, CryptoProvider, GetRandomFailed, KeyExchangeAlgorithm, KeyProvider, SecureRandom, SharedSecret, SupportedKxGroup, WebPkiSupportedAlgorithms, hash, hmac};
use rustls::pki_types::PrivateKeyDer;
use rustls::{CipherSuite, CipherSuiteCommon, ConnectionTrafficSecrets, ContentType, Error, NamedGroup, PeerMisbehaved, ProtocolVersion, SignatureScheme, SupportedCipherSuite, Tls12CipherSuite, Tls13CipherSuite};

// ---- Random numbers ----

/// Fills its argument with random bytes, or says that it cannot.
pub type Random = fn(&mut [u8]) -> bool;

/// (rustls' key exchange has no argument to bring it along.)
static RANDOM: AtomicUsize = AtomicUsize::new(0);

fn random(d: &mut [u8]) -> Result<(), GetRandomFailed> {
    let f = RANDOM.load(Ordering::Acquire);
    // Safety: only `provider` stores there, a `Random`.
    if f != 0 && unsafe { core::mem::transmute::<usize, Random>(f) }(d) { Ok(()) } else { Err(GetRandomFailed) }
}

#[derive(Debug)]
struct Source;

impl SecureRandom for Source {
    fn fill(&self, d: &mut [u8]) -> Result<(), GetRandomFailed> {
        random(d)
    }
}

/// A server that asks for a certificate gets none.
#[derive(Debug)]
struct NoKeys;

impl KeyProvider for NoKeys {
    fn load_private_key(&self, _: PrivateKeyDer<'static>) -> Result<Arc<dyn rustls::sign::SigningKey>, Error> {
        Err(Error::General("no client keys".into()))
    }
}

pub fn provider(random: Random) -> CryptoProvider {
    RANDOM.store(random as usize, Ordering::Release);
    CryptoProvider {
        cipher_suites: alloc::vec![
            SupportedCipherSuite::Tls13(&AES_256_13),
            SupportedCipherSuite::Tls13(&AES_128_13),
            SupportedCipherSuite::Tls12(&ECDSA_AES_256_12),
            SupportedCipherSuite::Tls12(&ECDSA_AES_128_12),
            SupportedCipherSuite::Tls12(&RSA_AES_256_12),
            SupportedCipherSuite::Tls12(&RSA_AES_128_12),
        ],
        kx_groups: alloc::vec![&Group(NamedGroup::X25519), &Group(NamedGroup::secp256r1), &Group(NamedGroup::secp384r1)],
        // (`Verifier` checks signatures, with authenticode.)
        signature_verification_algorithms: WebPkiSupportedAlgorithms { all: &[], mapping: &[] },
        secure_random: &Source,
        key_provider: &NoKeys,
    }
}

// ---- Hashes ----

struct Sha(Hash);

const SHA256: &Sha = &Sha(Hash::Sha256);
const SHA384: &Sha = &Sha(Hash::Sha384);

struct Running(Hash, Hasher);

fn copy(h: &Hasher) -> Hasher {
    match h {
        Hasher::Sha256(h) => Hasher::Sha256(h.clone()),
        Hasher::Sha512(h) => Hasher::Sha512(h.clone()),
        _ => unreachable!("no such suite"),
    }
}

fn length(h: Hash) -> usize {
    if h == Hash::Sha256 { 32 } else { 48 }
}

impl hash::Hash for Sha {
    fn start(&self) -> Box<dyn hash::Context> {
        Box::new(Running(self.0, self.0.start()))
    }
    fn hash(&self, d: &[u8]) -> hash::Output {
        hash::Output::new(&self.0.digest(d))
    }
    fn output_len(&self) -> usize {
        length(self.0)
    }
    fn algorithm(&self) -> hash::HashAlgorithm {
        if self.0 == Hash::Sha256 { hash::HashAlgorithm::SHA256 } else { hash::HashAlgorithm::SHA384 }
    }
}

impl hash::Context for Running {
    fn fork_finish(&self) -> hash::Output {
        hash::Output::new(&copy(&self.1).finish())
    }
    fn fork(&self) -> Box<dyn hash::Context> {
        Box::new(Running(self.0, copy(&self.1)))
    }
    fn finish(self: Box<Self>) -> hash::Output {
        hash::Output::new(&self.1.finish())
    }
    fn update(&mut self, d: &[u8]) {
        self.1.update(d);
    }
}

impl hmac::Hmac for Sha {
    fn with_key(&self, key: &[u8]) -> Box<dyn hmac::Key> {
        let mut k = [0u8; 128];
        let block = if self.0 == Hash::Sha256 { 64 } else { 128 };
        if key.len() > block {
            k[..length(self.0)].copy_from_slice(&self.0.digest(key));
        } else {
            k[..key.len()].copy_from_slice(key);
        }
        let start = |x: u8| {
            let mut h = self.0.start();
            h.update(&k.map(|b| b ^ x)[..block]);
            h
        };
        Box::new(MacKey { inner: start(0x36), outer: start(0x5c), length: length(self.0) })
    }
    fn hash_output_len(&self) -> usize {
        length(self.0)
    }
}

/// The hashes after the key's block.
struct MacKey {
    inner: Hasher,
    outer: Hasher,
    length: usize,
}

impl hmac::Key for MacKey {
    fn sign_concat(&self, first: &[u8], middle: &[&[u8]], last: &[u8]) -> hmac::Tag {
        let mut h = copy(&self.inner);
        h.update(first);
        middle.iter().for_each(|d| h.update(d));
        h.update(last);
        let mut o = copy(&self.outer);
        o.update(&h.finish());
        hmac::Tag::new(&o.finish())
    }
    fn tag_len(&self) -> usize {
        self.length
    }
}

// ---- Ciphers ----

const TAG: usize = 16;

/// AES-GCM with keys of so many bytes.
struct Aes(usize);

struct Key13 {
    key: Gcm,
    iv: Iv,
}

impl Tls13AeadAlgorithm for Aes {
    fn encrypter(&self, key: AeadKey, iv: Iv) -> Box<dyn MessageEncrypter> {
        Box::new(Key13 { key: Gcm::new(key.as_ref()), iv })
    }
    fn decrypter(&self, key: AeadKey, iv: Iv) -> Box<dyn MessageDecrypter> {
        Box::new(Key13 { key: Gcm::new(key.as_ref()), iv })
    }
    fn key_len(&self) -> usize {
        self.0
    }
    fn extract_keys(&self, _: AeadKey, _: Iv) -> Result<ConnectionTrafficSecrets, UnsupportedOperationError> {
        Err(UnsupportedOperationError)
    }
}

impl MessageEncrypter for Key13 {
    fn encrypt(&mut self, m: OutboundPlainMessage<'_>, seq: u64) -> Result<OutboundOpaqueMessage, Error> {
        let total = self.encrypted_payload_len(m.payload.len());
        let mut p = PrefixedPayload::with_capacity(total);
        p.extend_from_chunks(&m.payload);
        p.extend_from_slice(&[m.typ.into()]);
        let tag = self.key.seal(&Nonce::new(&self.iv, seq).0, &make_tls13_aad(total), p.as_mut());
        p.extend_from_slice(&tag);
        Ok(OutboundOpaqueMessage::new(ContentType::ApplicationData, ProtocolVersion::TLSv1_2, p))
    }
    fn encrypted_payload_len(&self, n: usize) -> usize {
        n + 1 + TAG
    }
}

/// Decrypts what is before the tag at the end of `d`.
fn open(key: &Gcm, nonce: &[u8; NONCE_LEN], aad: &[u8], d: &mut [u8]) -> Result<usize, Error> {
    let n = d.len().checked_sub(TAG).ok_or(Error::DecryptError)?;
    let (data, tag) = d.split_at_mut(n);
    let tag: &[u8; TAG] = (&*tag).try_into().map_err(|_| Error::DecryptError)?;
    if key.open(nonce, aad, data, tag) { Ok(n) } else { Err(Error::DecryptError) }
}

impl MessageDecrypter for Key13 {
    fn decrypt<'a>(&mut self, mut m: InboundOpaqueMessage<'a>, seq: u64) -> Result<InboundPlainMessage<'a>, Error> {
        let aad = make_tls13_aad(m.payload.len());
        let n = open(&self.key, &Nonce::new(&self.iv, seq).0, &aad, &mut m.payload)?;
        m.payload.truncate(n);
        m.into_tls13_unpadded_message()
    }
}

struct Key12 {
    key: Gcm,
    /// The fixed part, then (encrypting) where the explicit part starts.
    iv: [u8; NONCE_LEN],
}

/// The part of the nonce that is sent.
const EXPLICIT: usize = 8;

impl Tls12AeadAlgorithm for Aes {
    fn encrypter(&self, key: AeadKey, iv: &[u8], extra: &[u8]) -> Box<dyn MessageEncrypter> {
        let mut all = [0; NONCE_LEN];
        all[..4].copy_from_slice(iv);
        all[4..].copy_from_slice(extra);
        Box::new(Key12 { key: Gcm::new(key.as_ref()), iv: all })
    }
    fn decrypter(&self, key: AeadKey, iv: &[u8]) -> Box<dyn MessageDecrypter> {
        let mut all = [0; NONCE_LEN];
        all[..4].copy_from_slice(iv);
        Box::new(Key12 { key: Gcm::new(key.as_ref()), iv: all })
    }
    fn key_block_shape(&self) -> KeyBlockShape {
        KeyBlockShape { enc_key_len: self.0, fixed_iv_len: 4, explicit_nonce_len: EXPLICIT }
    }
    fn extract_keys(&self, _: AeadKey, _: &[u8], _: &[u8]) -> Result<ConnectionTrafficSecrets, UnsupportedOperationError> {
        Err(UnsupportedOperationError)
    }
}

impl MessageEncrypter for Key12 {
    fn encrypt(&mut self, m: OutboundPlainMessage<'_>, seq: u64) -> Result<OutboundOpaqueMessage, Error> {
        let mut p = PrefixedPayload::with_capacity(self.encrypted_payload_len(m.payload.len()));
        // (The start with the record's number: no nonce comes twice.)
        let nonce = Nonce::new(&Iv::new(self.iv), seq).0;
        p.extend_from_slice(&nonce[4..]);
        p.extend_from_chunks(&m.payload);
        let tag = self.key.seal(&nonce, &make_tls12_aad(seq, m.typ, m.version, m.payload.len()), &mut p.as_mut()[EXPLICIT..]);
        p.extend_from_slice(&tag);
        Ok(OutboundOpaqueMessage::new(m.typ, m.version, p))
    }
    fn encrypted_payload_len(&self, n: usize) -> usize {
        EXPLICIT + n + TAG
    }
}

impl MessageDecrypter for Key12 {
    fn decrypt<'a>(&mut self, mut m: InboundOpaqueMessage<'a>, seq: u64) -> Result<InboundPlainMessage<'a>, Error> {
        let n = m.payload.len().checked_sub(EXPLICIT + TAG).ok_or(Error::DecryptError)?;
        let mut nonce = self.iv;
        nonce[4..].copy_from_slice(&m.payload[..EXPLICIT]);
        let aad = make_tls12_aad(seq, m.typ, m.version, n);
        open(&self.key, &nonce, &aad, &mut m.payload[EXPLICIT..])?;
        if n > 1 << 14 {
            return Err(Error::PeerSentOversizedRecord);
        }
        m.payload.copy_within(EXPLICIT..EXPLICIT + n, 0);
        m.payload.truncate(n);
        Ok(m.into_plain_message())
    }
}

/// How many records one key may encrypt (RFC 8446, 5.5).
const LIMIT: u64 = 1 << 24;

static AES_256_13: Tls13CipherSuite = Tls13CipherSuite {
    common: CipherSuiteCommon { suite: CipherSuite::TLS13_AES_256_GCM_SHA384, hash_provider: SHA384, confidentiality_limit: LIMIT },
    hkdf_provider: &HkdfUsingHmac(SHA384),
    aead_alg: &Aes(32),
    quic: None,
};
static AES_128_13: Tls13CipherSuite = Tls13CipherSuite {
    common: CipherSuiteCommon { suite: CipherSuite::TLS13_AES_128_GCM_SHA256, hash_provider: SHA256, confidentiality_limit: LIMIT },
    hkdf_provider: &HkdfUsingHmac(SHA256),
    aead_alg: &Aes(16),
    quic: None,
};

const ECDSA: &[SignatureScheme] = &[SignatureScheme::ECDSA_NISTP384_SHA384, SignatureScheme::ECDSA_NISTP256_SHA256];
const RSA: &[SignatureScheme] = &[
    SignatureScheme::RSA_PSS_SHA512,
    SignatureScheme::RSA_PSS_SHA384,
    SignatureScheme::RSA_PSS_SHA256,
    SignatureScheme::RSA_PKCS1_SHA512,
    SignatureScheme::RSA_PKCS1_SHA384,
    SignatureScheme::RSA_PKCS1_SHA256,
];

/// What `Verifier` can check, best first.
pub fn schemes() -> Vec<SignatureScheme> {
    [ECDSA, RSA].concat()
}

const fn suite12(suite: CipherSuite, sign: &'static [SignatureScheme], aes: &'static Aes) -> Tls12CipherSuite {
    let (hash, prf): (&'static Sha, &'static PrfUsingHmac) = if aes.0 == 32 { (SHA384, &PrfUsingHmac(SHA384)) } else { (SHA256, &PrfUsingHmac(SHA256)) };
    Tls12CipherSuite { common: CipherSuiteCommon { suite, hash_provider: hash, confidentiality_limit: LIMIT }, prf_provider: prf, kx: KeyExchangeAlgorithm::ECDHE, sign, aead_alg: aes }
}

static ECDSA_AES_256_12: Tls12CipherSuite = suite12(CipherSuite::TLS_ECDHE_ECDSA_WITH_AES_256_GCM_SHA384, ECDSA, &Aes(32));
static ECDSA_AES_128_12: Tls12CipherSuite = suite12(CipherSuite::TLS_ECDHE_ECDSA_WITH_AES_128_GCM_SHA256, ECDSA, &Aes(16));
static RSA_AES_256_12: Tls12CipherSuite = suite12(CipherSuite::TLS_ECDHE_RSA_WITH_AES_256_GCM_SHA384, RSA, &Aes(32));
static RSA_AES_128_12: Tls12CipherSuite = suite12(CipherSuite::TLS_ECDHE_RSA_WITH_AES_128_GCM_SHA256, RSA, &Aes(16));

// ---- Key exchange ----

#[derive(Debug)]
struct Group(NamedGroup);

struct Exchange {
    group: NamedGroup,
    secret: Vec<u8>,
    public: Vec<u8>,
}

fn public(group: NamedGroup, k: &[u8]) -> Option<Vec<u8>> {
    match group {
        NamedGroup::X25519 => {
            let mut nine = [0u8; 32];
            nine[0] = 9;
            Some(rs2crypto::ed25519::x25519(k.try_into().ok()?, &nine)?.to_vec())
        }
        NamedGroup::secp256r1 => cryptoapi::ecdh::P256.public(k),
        _ => cryptoapi::ecdh::P384.public(k),
    }
}

impl SupportedKxGroup for Group {
    fn start(&self) -> Result<Box<dyn ActiveKeyExchange>, Error> {
        // (Of 2^32 numbers one is not below the order: take another.)
        for _ in 0..4 {
            let mut secret = alloc::vec![0; if self.0 == NamedGroup::secp384r1 { 48 } else { 32 }];
            random(&mut secret)?;
            if let Some(public) = public(self.0, &secret) {
                return Ok(Box::new(Exchange { group: self.0, secret, public }));
            }
        }
        Err(GetRandomFailed.into())
    }
    fn name(&self) -> NamedGroup {
        self.0
    }
}

impl ActiveKeyExchange for Exchange {
    fn complete(self: Box<Self>, peer: &[u8]) -> Result<SharedSecret, Error> {
        let z = match self.group {
            NamedGroup::X25519 => self.secret[..].try_into().ok().zip(peer.try_into().ok()).and_then(|(k, p)| rs2crypto::ed25519::x25519(k, p)).map(|z| z.to_vec()),
            NamedGroup::secp256r1 => cryptoapi::ecdh::P256.shared(&self.secret, peer),
            _ => cryptoapi::ecdh::P384.shared(&self.secret, peer),
        };
        Ok(SharedSecret::from(z.ok_or(PeerMisbehaved::InvalidKeyShare)?))
    }
    fn pub_key(&self) -> &[u8] {
        &self.public
    }
    fn group(&self) -> NamedGroup {
        self.group
    }
}

impl Drop for Exchange {
    fn drop(&mut self) {
        for b in &mut self.secret {
            unsafe { core::ptr::write_volatile(b, 0) };
        }
    }
}
