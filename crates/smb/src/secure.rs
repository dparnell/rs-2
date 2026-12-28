//! What protects SMB2 and SMB3 messages (MS-SMB2 3.1.4): the key
//! derivation, signatures (HMAC-SHA256 up to 2.1, AES-CMAC from 3.0) and
//! encryption in the transform header (AES-128/256 in GCM or CCM mode).
//! Client and server use the same code; only the keys are swapped.

use alloc::boxed::Box;
use alloc::vec::Vec;

use rs2crypto::aead::{Ccm, Cmac, Gcm};
use rs2crypto::ct_eq;
use rs2crypto::ed25519::sha512;

use crate::crypto::hmac_sha256;
use crate::wire::{u32_at, u64_at, Buf};

pub const AES128_CCM: u16 = 1;
pub const AES128_GCM: u16 = 2;
pub const AES256_CCM: u16 = 3;
pub const AES256_GCM: u16 = 4;

/// The ciphers rs2 speaks, best first.
pub const CIPHERS: [u16; 4] = [AES128_GCM, AES128_CCM, AES256_GCM, AES256_CCM];

const FLAGS_SIGNED: u32 = 8;
/// Size of the transform header in front of an encrypted message.
pub const TRANSFORM: usize = 52;

/// SP 800-108 in counter mode with HMAC-SHA256: `bits` (128 or 256) bits.
fn kdf(key: &[u8], label: &[u8], context: &[u8], bits: u32) -> Vec<u8> {
    let d = hmac_sha256(key, &[&1u32.to_be_bytes(), label, &[0], context, &bits.to_be_bytes()]);
    d[..bits as usize / 8].to_vec()
}

/// The running SHA-512 of the negotiation and logon (3.1.1).
#[derive(Clone, Copy)]
pub struct Preauth(pub [u8; 64]);

impl Preauth {
    pub fn new() -> Preauth {
        Preauth([0; 64])
    }
    pub fn add(&mut self, message: &[u8]) {
        self.0 = sha512(&[&self.0, message]);
    }
}

impl Default for Preauth {
    fn default() -> Preauth {
        Preauth::new()
    }
}

pub enum Signer {
    Hmac([u8; 16]),
    Cmac(Box<Cmac>),
}

impl Signer {
    fn mac(&self, m: &[u8], data: &[u8]) -> [u8; 16] {
        let parts: [&[u8]; 4] = [&m[..48], &[0; 16], &m[64..], data];
        match self {
            Signer::Hmac(k) => hmac_sha256(k, &parts)[..16].try_into().unwrap(),
            Signer::Cmac(c) => c.mac(&parts),
        }
    }

    /// Sign a message (header and body) in place.
    pub fn sign(&self, m: &mut [u8]) {
        self.sign2(m, &[]);
    }

    /// The same for one that ends with `data`.
    pub fn sign2(&self, m: &mut [u8], data: &[u8]) {
        let flags = u32_at(m, 16) | FLAGS_SIGNED;
        m[16..20].copy_from_slice(&flags.to_le_bytes());
        let s = self.mac(m, data);
        m[48..64].copy_from_slice(&s);
    }

    /// A message that says it is signed, and is.
    pub fn verify(&self, m: &[u8]) -> bool {
        m.len() >= 64 && u32_at(m, 16) & FLAGS_SIGNED != 0 && ct_eq(&self.mac(m, &[]), &m[48..64])
    }
}

enum Cipher {
    Gcm(Gcm),
    Ccm(Ccm),
}

impl Cipher {
    fn new(id: u16, key: &[u8]) -> Cipher {
        match id {
            AES128_GCM | AES256_GCM => Cipher::Gcm(Gcm::new(key)),
            _ => Cipher::Ccm(Ccm::new(key)),
        }
    }
}

/// A session's encryption: one key each way.
pub struct Sealer {
    out: Cipher,
    inp: Cipher,
    session: u64,
    /// Messages sealed: the nonce, never used twice with one key.
    count: u64,
}

impl Sealer {
    /// `m` in a transform header, encrypted.
    pub fn seal(&mut self, m: &[u8]) -> Vec<u8> {
        self.seal2(m, &[], Vec::new())
    }

    /// `m`, then `more`, as one message, in `room` (whose contents do not
    /// matter).
    pub fn seal2(&mut self, m: &[u8], more: &[u8], mut room: Vec<u8>) -> Vec<u8> {
        self.count += 1;
        room.clear();
        room.reserve_exact(TRANSFORM + m.len() + more.len());
        let mut b = Buf(room);
        b.bytes(b"\xfdSMB").zeros(16).u64(self.count).u64(0).u32((m.len() + more.len()) as u32).u16(0).u16(1).u64(self.session).bytes(m).bytes(more);
        let (head, data) = b.0.split_at_mut(TRANSFORM);
        let tag = match &self.out {
            Cipher::Gcm(c) => c.seal(head[20..32].try_into().unwrap(), &head[20..], data),
            Cipher::Ccm(c) => c.seal(head[20..31].try_into().unwrap(), &head[20..], data),
        };
        head[4..20].copy_from_slice(&tag);
        b.0
    }

    /// Decrypt a message that starts with a transform header.
    pub fn open(&self, mut m: Vec<u8>) -> Option<Vec<u8>> {
        if m.len() < TRANSFORM + 64 || u64_at(&m, 44) != self.session || u32_at(&m, 36) as usize != m.len() - TRANSFORM {
            return None;
        }
        let (head, data) = m.split_at_mut(TRANSFORM);
        let tag: [u8; 16] = head[4..20].try_into().unwrap();
        let ok = match &self.inp {
            Cipher::Gcm(c) => c.open(head[20..32].try_into().unwrap(), &head[20..], data, &tag),
            Cipher::Ccm(c) => c.open(head[20..31].try_into().unwrap(), &head[20..], data, &tag),
        };
        if !ok {
            return None;
        }
        m.drain(..TRANSFORM);
        Some(m)
    }
}

/// The session id in a transform header.
pub fn sealed_session(m: &[u8]) -> Option<u64> {
    (m.len() >= TRANSFORM && &m[..4] == b"\xfdSMB").then(|| u64_at(m, 44))
}

/// The signing key of a session.
pub fn signer(dialect: u16, session_key: &[u8; 16], pre: &Preauth) -> Signer {
    if dialect < 0x0300 {
        return Signer::Hmac(*session_key);
    }
    let k = if dialect >= 0x0311 {
        kdf(session_key, b"SMBSigningKey\0", &pre.0, 128)
    } else {
        kdf(session_key, b"SMB2AESCMAC\0", b"SmbSign\0", 128)
    };
    Signer::Cmac(Box::new(Cmac::new(&k)))
}

/// The encryption of a session (3.0 and later), as the `server` or the
/// client sees it.
pub fn sealer(dialect: u16, cipher: u16, session_key: &[u8; 16], pre: &Preauth, session: u64, server: bool) -> Sealer {
    let bits = if matches!(cipher, AES256_CCM | AES256_GCM) { 256 } else { 128 };
    let (c2s, s2c) = if dialect >= 0x0311 {
        (kdf(session_key, b"SMBC2SCipherKey\0", &pre.0, bits), kdf(session_key, b"SMBS2CCipherKey\0", &pre.0, bits))
    } else {
        (kdf(session_key, b"SMB2AESCCM\0", b"ServerIn \0", 128), kdf(session_key, b"SMB2AESCCM\0", b"ServerOut\0", 128))
    };
    let (o, i) = if server { (s2c, c2s) } else { (c2s, s2c) };
    Sealer { out: Cipher::new(cipher, &o), inp: Cipher::new(cipher, &i), session, count: 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn both_sides() {
        for (dialect, cipher) in [(0x0300, AES128_CCM), (0x0311, AES128_GCM), (0x0311, AES256_CCM), (0x0311, AES256_GCM)] {
            let pre = Preauth([5; 64]);
            let mut c = sealer(dialect, cipher, &[1; 16], &pre, 77, false);
            let mut s = sealer(dialect, cipher, &[1; 16], &pre, 77, true);
            for n in [64, 65, 200, 4096] {
                let m: Vec<u8> = (0..n).map(|i| i as u8).collect();
                let e = c.seal(&m);
                assert_eq!(sealed_session(&e), Some(77));
                assert_eq!(s.open(e.clone()).unwrap(), m);
                assert_eq!(c.open(s.seal(&m)).unwrap(), m);
                let mut bad = e.clone();
                *bad.last_mut().unwrap() ^= 1;
                assert!(s.open(bad).is_none());
            }
            let sg = signer(dialect, &[1; 16], &pre);
            let mut m = alloc::vec![3u8; 100];
            sg.sign(&mut m);
            assert!(sg.verify(&m));
            m[80] ^= 1;
            assert!(!sg.verify(&m));
        }
    }
}
