//! RSA keys in CryptoAPI's blobs, PKCS #1 signatures and encryption.

use alloc::vec;
use alloc::vec::Vec;

use crate::big::{self, Big};

#[derive(Clone)]
pub struct Key {
    pub bits: u32,
    pub e: u32,
    n: Big,
    private: Option<Private>,
}

#[derive(Clone)]
struct Private {
    p: Big,
    q: Big,
    dp: Big,
    dq: Big,
    qinv: Big,
    d: Big,
}

pub const PUBLICKEYBLOB: u8 = 6;
pub const PRIVATEKEYBLOB: u8 = 7;

impl Key {
    /// A PUBLICKEYBLOB's or PRIVATEKEYBLOB's key and algorithm: a header
    /// (type, version, algorithm), "RSA1" or "RSA2", the modulus' bits,
    /// the public exponent, the numbers (lowest byte first).
    pub fn from_blob(b: &[u8]) -> Option<(Key, u32)> {
        let u32_at = |o: usize| Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?));
        let private = match (*b.first()?, u32_at(8)?) {
            (PUBLICKEYBLOB, 0x3141_5352) => false,
            (PRIVATEKEYBLOB, 0x3241_5352) => true,
            _ => return None,
        };
        let (alg, bits, e) = (u32_at(4)?, u32_at(12)?, u32_at(16)?);
        if !(64..=16384).contains(&bits) {
            return None;
        }
        let (len, half) = (bits.div_ceil(8) as usize, bits.div_ceil(16) as usize);
        let mut at = 20;
        let mut take = |n: usize| {
            let v = b.get(at..at + n).map(big::from_le);
            at += n;
            v
        };
        let n = take(len)?;
        if n.first()? & 1 == 0 {
            return None;
        }
        let private = if private {
            Some(Private { p: take(half)?, q: take(half)?, dp: take(half)?, dq: take(half)?, qinv: take(half)?, d: take(len)? })
        } else {
            None
        };
        Some((Key { bits, e, n, private }, alg))
    }

    pub fn to_blob(&self, alg: u32, private: bool) -> Option<Vec<u8>> {
        let (len, half) = (self.size(), self.bits.div_ceil(16) as usize);
        let mut v = vec![if private { PRIVATEKEYBLOB } else { PUBLICKEYBLOB }, 2, 0, 0];
        v.extend(alg.to_le_bytes());
        v.extend(if private { b"RSA2" } else { b"RSA1" });
        v.extend(self.bits.to_le_bytes());
        v.extend(self.e.to_le_bytes());
        v.extend(big::to_le(&self.n, len));
        if private {
            let k = self.private.as_ref()?;
            for x in [&k.p, &k.q, &k.dp, &k.dq, &k.qinv] {
                v.extend(big::to_le(x, half));
            }
            v.extend(big::to_le(&k.d, len));
        }
        Some(v)
    }

    /// The modulus' bytes.
    pub fn size(&self) -> usize {
        self.bits.div_ceil(8) as usize
    }

    pub fn is_private(&self) -> bool {
        self.private.is_some()
    }

    /// A new key, `random` filling it with random bytes.
    pub fn generate(bits: u32, random: &mut dyn FnMut(&mut [u8])) -> Key {
        const E: u32 = 65537;
        let half = bits as usize / 2;
        loop {
            let p = prime(half, E, random);
            let q = prime(bits as usize - half, E, random);
            let (p, q) = if big::cmp(&p, &q).is_lt() { (q, p) } else { (p, q) };
            let n = big::mul(&p, &q);
            if big::bits(&n) != bits as usize || p == q {
                continue;
            }
            let (p1, q1) = (big::sub(&p, &[1]), big::sub(&q, &[1]));
            let phi = big::mul(&p1, &q1);
            let (Some(d), Some(qinv)) = (big::inverse(&[E], &phi), big::inverse(&q, &p)) else { continue };
            let private = Private { dp: big::rem(&d, &p1), dq: big::rem(&d, &q1), p, q, qinv, d };
            return Key { bits, e: E, n, private: Some(private) };
        }
    }

    /// m^e mod n, lowest byte first.
    fn public(&self, m: &[u8]) -> Option<Vec<u8>> {
        let m = big::from_le(m);
        big::cmp(&m, &self.n).is_lt().then(|| big::to_le(&big::power(&m, &[self.e], &self.n), self.size()))
    }

    /// c^d mod n, by the primes (the Chinese remainder theorem).
    fn secret(&self, c: &[u8]) -> Option<Vec<u8>> {
        let k = self.private.as_ref()?;
        let c = big::from_le(c);
        if !big::cmp(&c, &self.n).is_lt() {
            return None;
        }
        let (a, b) = (big::power(&c, &k.dp, &k.p), big::power(&c, &k.dq, &k.q));
        let bp = big::rem(&b, &k.p);
        let diff = if big::cmp(&a, &bp).is_lt() { big::sub(&big::add(&a, &k.p), &bp) } else { big::sub(&a, &bp) };
        let h = big::rem(&big::mul(&diff, &k.qinv), &k.p);
        Some(big::to_le(&big::add(&b, &big::mul(&h, &k.q)), self.size()))
    }

    /// A signature (lowest byte first) of a hash, `oid` its DigestInfo's
    /// start (empty: the bare hash).
    pub fn sign(&self, oid: &[u8], hash: &[u8]) -> Option<Vec<u8>> {
        self.secret(&self.signed(oid, hash)?)
    }

    pub fn verify(&self, oid: &[u8], hash: &[u8], sig: &[u8]) -> bool {
        sig.len() == self.size() && self.signed(oid, hash).is_some_and(|m| self.public(sig).is_some_and(|s| s == m))
    }

    /// A PSS signature (RFC 8017, 9.1.2; highest byte first) of a hash by
    /// the function `hash`, which also makes the mask, with a salt as long
    /// as the hash: what TLS wants.
    pub fn verify_pss(&self, digest: &[u8], sig: &[u8], hash: &dyn Fn(&[u8]) -> Vec<u8>) -> bool {
        let n = digest.len();
        let bits = big::bits(&self.n) - 1;
        if sig.len() != self.size() {
            return false;
        }
        let s: Vec<u8> = sig.iter().rev().copied().collect();
        let Some(mut m) = self.public(&s) else { return false };
        m.reverse();
        // (A byte less if the key has 8 n + 1 bits.)
        let length = bits.div_ceil(8);
        let (over, em) = m.split_at(m.len() - length);
        if over.iter().any(|&b| b != 0) || length < 2 * n + 2 || em[length - 1] != 0xbc {
            return false;
        }
        let (masked, rest) = em.split_at(length - n - 1);
        let h = &rest[..n];
        let top = 0xffu8 >> (8 * length - bits);
        if masked[0] & !top != 0 {
            return false;
        }
        let mut db = masked.to_vec();
        for (i, c) in db.chunks_mut(n).enumerate() {
            let m = hash(&[h, &(i as u32).to_be_bytes()].concat());
            c.iter_mut().zip(m).for_each(|(x, y)| *x ^= y);
        }
        db[0] &= top;
        let (pad, salt) = db.split_at(db.len() - n);
        pad[..pad.len() - 1].iter().all(|&b| b == 0) && pad[pad.len() - 1] == 1 && hash(&[&[0; 8], digest, salt].concat()) == h
    }

    /// 00 01 FF... 00 DigestInfo, the other way round.
    fn signed(&self, oid: &[u8], hash: &[u8]) -> Option<Vec<u8>> {
        let t = oid.len() + hash.len();
        let k = self.size();
        if k < t + 11 {
            return None;
        }
        let mut v = vec![0u8, 1];
        v.resize(k - t - 1, 0xff);
        v.push(0);
        v.extend(oid);
        v.extend(hash);
        v.reverse();
        Some(v)
    }

    /// PKCS #1 encryption; the result lowest byte first.
    pub fn encrypt(&self, m: &[u8], random: &mut dyn FnMut(&mut [u8])) -> Option<Vec<u8>> {
        let k = self.size();
        if k < m.len() + 11 {
            return None;
        }
        let mut pad = vec![0u8; k - m.len() - 3];
        random(&mut pad);
        for x in pad.iter_mut().filter(|x| **x == 0) {
            *x = 0x5a;
        }
        let mut v = vec![0u8, 2];
        v.extend(pad);
        v.push(0);
        v.extend(m);
        v.reverse();
        self.public(&v)
    }

    pub fn decrypt(&self, c: &[u8]) -> Option<Vec<u8>> {
        let mut v = self.secret(c)?;
        v.reverse();
        if v[..2] != [0, 2] {
            return None;
        }
        let end = v[2..].iter().position(|&x| x == 0)? + 2;
        (end >= 10).then(|| v[end + 1..].to_vec())
    }

    /// OAEP with SHA-1 and no label.
    pub fn encrypt_oaep(&self, m: &[u8], random: &mut dyn FnMut(&mut [u8])) -> Option<Vec<u8>> {
        let k = self.size();
        if k < m.len() + 42 {
            return None;
        }
        let mut seed = vec![0u8; 20];
        random(&mut seed);
        let mut db = rs2crypto::sha1(&[]).to_vec();
        db.resize(k - m.len() - 22, 0);
        db.push(1);
        db.extend(m);
        mask(&mut db, &seed);
        mask(&mut seed, &db);
        let mut v = vec![0u8];
        v.extend(seed);
        v.extend(db);
        v.reverse();
        self.public(&v)
    }

    pub fn decrypt_oaep(&self, c: &[u8]) -> Option<Vec<u8>> {
        let mut v = self.secret(c)?;
        v.reverse();
        if v.len() < 42 || v[0] != 0 {
            return None;
        }
        let (seed, db) = v[1..].split_at_mut(20);
        mask(seed, db);
        mask(db, seed);
        if db[..20] != rs2crypto::sha1(&[]) {
            return None;
        }
        let one = db[20..].iter().position(|&x| x != 0)? + 20;
        (db[one] == 1).then(|| db[one + 1..].to_vec())
    }
}

/// MGF1 with SHA-1.
fn mask(d: &mut [u8], seed: &[u8]) {
    for (i, c) in d.chunks_mut(20).enumerate() {
        let mut s = seed.to_vec();
        s.extend((i as u32).to_be_bytes());
        c.iter_mut().zip(rs2crypto::sha1(&s)).for_each(|(x, y)| *x ^= y);
    }
}

fn small_primes() -> impl Iterator<Item = u32> {
    (3..2000u32).step_by(2).filter(|n| (3..*n).step_by(2).take_while(|d| d * d <= *n).all(|d| n % d != 0))
}

/// A prime p of so many bits, the top two set, p - 1 prime to e.
fn prime(bits: usize, e: u32, random: &mut dyn FnMut(&mut [u8])) -> Big {
    let small: Vec<u32> = small_primes().collect();
    loop {
        let mut b = vec![0u8; bits.div_ceil(8)];
        random(&mut b);
        let mut p = big::from_le(&b);
        p.resize(bits.div_ceil(32), 0);
        for i in [bits - 1, bits - 2, 0] {
            p[i / 32] |= 1 << (i % 32);
        }
        for i in bits..p.len() * 32 {
            p[i / 32] &= !(1 << (i % 32));
        }
        // Sieve the odd numbers from here on.
        let rems: Vec<u32> = small.iter().map(|&s| big::rem(&p, &[s]).first().copied().unwrap_or(0)).collect();
        for step in (0..4000u32).step_by(2) {
            if small.iter().zip(&rems).any(|(&s, &r)| (r + step) % s == 0) {
                continue;
            }
            let c = big::add(&p, &[step]);
            if big::bits(&c) == bits && big::rem(&c, &[e]) != [1] && probably_prime(&c, random) {
                return c;
            }
        }
    }
}

/// Miller and Rabin's test, sixteen rounds.
fn probably_prime(n: &[u32], random: &mut dyn FnMut(&mut [u8])) -> bool {
    let n1 = big::sub(n, &[1]);
    let s = (0..).find(|&i| big::bit(&n1, i)).unwrap();
    let (d, _) = big::divrem(&n1, &big::trim({
        let mut v = vec![0u32; s / 32 + 1];
        v[s / 32] = 1 << (s % 32);
        v
    }));
    (0..16).all(|_| {
        let mut b = vec![0u8; n.len() * 4 - 1];
        random(&mut b);
        let a = big::add(&big::rem(&big::from_le(&b), &n1), &[1]);
        let mut x = big::power(&a, &d, n);
        if x == [1] || x == n1 {
            return true;
        }
        (1..s).any(|_| {
            x = big::rem(&big::mul(&x, &x), n);
            x == n1
        })
    })
}
