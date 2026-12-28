//! AES-128 and AES-256 for bulk data, encryption direction only, which is
//! all that counter modes and CMAC use: GCM (NIST SP 800-38D), CCM
//! (SP 800-38C) and CMAC (SP 800-38B, RFC 4493), for SMB 3 encryption and
//! signing. With the processor's instructions where there are any
//! ([`crate::hard`]), else table driven for speed (one 1 KB round table,
//! 4 KB per GCM key), so not constant-time: a program that can measure the
//! processor's cache while another's file data is encrypted could learn
//! about the key.

use crate::{ct_eq, SBOX};

const fn xtime(x: u8) -> u8 {
    (x << 1) ^ (if x & 0x80 != 0 { 0x1b } else { 0 })
}

/// SubBytes and MixColumns of a byte in row 0, as a big-endian column; the
/// other rows' are rotations of it.
static TE: [u32; 256] = {
    let mut t = [0u32; 256];
    let mut i = 0;
    while i < 256 {
        let s = SBOX[i];
        let s2 = xtime(s);
        t[i] = u32::from_be_bytes([s2, s, s, s2 ^ s]);
        i += 1;
    }
    t
};

/// An expanded AES key (16 or 32 bytes), encryption only.
pub struct Aes {
    rk: [[u32; 4]; 15],
    rounds: usize,
    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    hard: Option<crate::hard::Keys>,
}

/// `$do` with the processor's keys `$k`, if it has the instructions, and
/// return that.
macro_rules! hard {
    ($self:ident, $k:ident => $do:expr) => {
        #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
        if let Some($k) = &$self.hard {
            return $do;
        }
    };
}

impl Aes {
    /// `key` is 16 or 32 bytes long.
    pub fn new(key: &[u8]) -> Aes {
        assert!(key.len() == 16 || key.len() == 32);
        let nk = key.len() / 4;
        let rounds = nk + 6;
        let mut rk = [[0u32; 4]; 15];
        let sub = |w: u32| u32::from_be_bytes(w.to_be_bytes().map(|b| SBOX[b as usize]));
        let mut rcon = 1u8;
        for i in 0..4 * (rounds + 1) {
            rk[i / 4][i % 4] = if i < nk {
                u32::from_be_bytes([key[i * 4], key[i * 4 + 1], key[i * 4 + 2], key[i * 4 + 3]])
            } else {
                let mut t = rk[(i - 1) / 4][(i - 1) % 4];
                if i % nk == 0 {
                    t = sub(t.rotate_left(8)) ^ (rcon as u32) << 24;
                    rcon = xtime(rcon);
                } else if nk > 6 && i % nk == 4 {
                    t = sub(t);
                }
                rk[(i - nk) / 4][(i - nk) % 4] ^ t
            };
        }
        Aes {
            #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
            hard: crate::hard::Keys::new(&rk, rounds),
            rk,
            rounds,
        }
    }

    /// For tests: never with the processor's own instructions.
    pub fn software(key: &[u8]) -> Aes {
        Aes {
            #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
            hard: None,
            ..Aes::new(key)
        }
    }

    pub fn encrypt(&self, b: &[u8; 16]) -> [u8; 16] {
        hard!(self, k => k.encrypt(b));
        let mut s = [0u32; 4];
        for (i, w) in s.iter_mut().enumerate() {
            *w = u32::from_be_bytes([b[i * 4], b[i * 4 + 1], b[i * 4 + 2], b[i * 4 + 3]]) ^ self.rk[0][i];
        }
        for k in &self.rk[1..self.rounds] {
            let t = s;
            for i in 0..4 {
                s[i] = TE[(t[i] >> 24) as usize]
                    ^ TE[(t[(i + 1) & 3] >> 16) as usize & 0xff].rotate_right(8)
                    ^ TE[(t[(i + 2) & 3] >> 8) as usize & 0xff].rotate_right(16)
                    ^ TE[t[(i + 3) & 3] as usize & 0xff].rotate_right(24)
                    ^ k[i];
            }
        }
        let mut out = [0u8; 16];
        for i in 0..4 {
            let w = u32::from_be_bytes([
                SBOX[(s[i] >> 24) as usize],
                SBOX[(s[(i + 1) & 3] >> 16) as usize & 0xff],
                SBOX[(s[(i + 2) & 3] >> 8) as usize & 0xff],
                SBOX[s[(i + 3) & 3] as usize & 0xff],
            ]) ^ self.rk[self.rounds][i];
            out[i * 4..i * 4 + 4].copy_from_slice(&w.to_be_bytes());
        }
        out
    }

    /// CBC-MAC: `x` with every block of `data` added and encrypted.
    fn chain(&self, x: [u8; 16], data: &[[u8; 16]]) -> [u8; 16] {
        hard!(self, k => k.chain(x, data));
        data.iter().fold(x, |x, d| self.encrypt(&(u128::from_ne_bytes(x) ^ u128::from_ne_bytes(*d)).to_ne_bytes()))
    }

    /// XOR `data` with the key stream from counter block `ctr`, of which
    /// the last four bytes count (big-endian).
    fn ctr(&self, mut ctr: [u8; 16], data: &mut [u8]) {
        hard!(self, k => k.ctr(ctr, data));
        for chunk in data.chunks_mut(16) {
            let ks = self.encrypt(&ctr);
            if let Ok(c) = <&mut [u8; 16]>::try_from(&mut *chunk) {
                *c = (u128::from_ne_bytes(*c) ^ u128::from_ne_bytes(ks)).to_ne_bytes();
            } else {
                for (d, k) in chunk.iter_mut().zip(ks) {
                    *d ^= k;
                }
            }
            for b in ctr[12..].iter_mut().rev() {
                *b = b.wrapping_add(1);
                if *b != 0 {
                    break;
                }
            }
        }
    }
}

/// `d` padded with zeros to 16 bytes (at most the first 16 of it).
fn block(d: &[u8]) -> [u8; 16] {
    let mut b = [0u8; 16];
    let n = d.len().min(16);
    b[..n].copy_from_slice(&d[..n]);
    b
}

/// What the 8 bits shifted out of a GHASH value add back at the top.
static REDUCE: [u16; 256] = {
    let mut t = [0u16; 256];
    let mut i = 0;
    while i < 256 {
        let mut v = i as u128;
        let mut k = 0;
        while k < 8 {
            v = if v & 1 != 0 { (v >> 1) ^ (0xe1 << 120) } else { v >> 1 };
            k += 1;
        }
        t[i] = (v >> 112) as u16;
        i += 1;
    }
    t
};

/// AES-GCM with a 12-byte nonce and a 16-byte tag.
pub struct Gcm {
    aes: Aes,
    hash: Hash,
}

enum Hash {
    /// Multiples of the hash key by every byte (bit 7 = x^0).
    Table(alloc::boxed::Box<[u128; 256]>),
    #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
    Powers(crate::hard::Powers),
}

impl Gcm {
    pub fn new(key: &[u8]) -> Gcm {
        let aes = Aes::new(key);
        #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
        if let Some(p) = crate::hard::Powers::new(u128::from_be_bytes(aes.encrypt(&[0; 16]))) {
            return Gcm { aes, hash: Hash::Powers(p) };
        }
        Gcm::with_table(aes)
    }

    /// For tests: never with the processor's own instructions.
    pub fn software(key: &[u8]) -> Gcm {
        Gcm::with_table(Aes::software(key))
    }

    fn with_table(aes: Aes) -> Gcm {
        let mut table = alloc::boxed::Box::new([0u128; 256]);
        let mut h = u128::from_be_bytes(aes.encrypt(&[0; 16]));
        let mut i = 0x80;
        while i > 0 {
            table[i] = h;
            h = if h & 1 != 0 { (h >> 1) ^ (0xe1 << 120) } else { h >> 1 };
            i >>= 1;
        }
        let mut i = 2;
        while i < 256 {
            for j in 1..i {
                table[i + j] = table[i] ^ table[j];
            }
            i *= 2;
        }
        Gcm { aes, hash: Hash::Table(table) }
    }

    fn ghash(&self, mut y: u128, data: &[u8]) -> u128 {
        let table = match &self.hash {
            Hash::Table(t) => t,
            #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
            Hash::Powers(p) => return p.hash(y, data),
        };
        for c in data.chunks(16) {
            let x = y ^ u128::from_be_bytes(block(c));
            let mut z = 0u128;
            for i in 0..16 {
                z = (z >> 8) ^ (REDUCE[z as usize & 0xff] as u128) << 112 ^ table[(x >> (8 * i)) as usize & 0xff];
            }
            y = z;
        }
        y
    }

    fn tag(&self, nonce: &[u8; 12], aad: &[u8], data: &[u8]) -> [u8; 16] {
        let mut y = self.ghash(self.ghash(0, aad), data);
        y = self.ghash(y, &((aad.len() as u128 * 8) << 64 | data.len() as u128 * 8).to_be_bytes());
        (y ^ u128::from_be_bytes(self.aes.encrypt(&Self::counter(nonce, 1)))).to_be_bytes()
    }

    fn counter(nonce: &[u8; 12], n: u32) -> [u8; 16] {
        let mut c = block(nonce);
        c[12..].copy_from_slice(&n.to_be_bytes());
        c
    }

    /// Encrypt `data` in place; the tag.
    pub fn seal(&self, nonce: &[u8; 12], aad: &[u8], data: &mut [u8]) -> [u8; 16] {
        self.aes.ctr(Self::counter(nonce, 2), data);
        self.tag(nonce, aad, data)
    }

    /// Check the tag and decrypt `data` in place (untouched if it is wrong).
    pub fn open(&self, nonce: &[u8; 12], aad: &[u8], data: &mut [u8], tag: &[u8; 16]) -> bool {
        if !ct_eq(&self.tag(nonce, aad, data), tag) {
            return false;
        }
        self.aes.ctr(Self::counter(nonce, 2), data);
        true
    }
}

/// AES-CCM with an 11-byte nonce and a 16-byte tag (SMB 3's parameters:
/// M = 16, L = 4).
pub struct Ccm {
    aes: Aes,
}

impl Ccm {
    pub fn new(key: &[u8]) -> Ccm {
        Ccm { aes: Aes::new(key) }
    }

    /// For tests: never with the processor's own instructions.
    pub fn software(key: &[u8]) -> Ccm {
        Ccm { aes: Aes::software(key) }
    }

    /// `x`, then `data` filled up with zeros.
    fn mac(&self, x: [u8; 16], data: &[u8]) -> [u8; 16] {
        let (blocks, rest) = data.as_chunks::<16>();
        let x = self.aes.chain(x, blocks);
        if rest.is_empty() { x } else { self.aes.chain(x, &[block(rest)]) }
    }

    /// The MAC over the plain text; `aad` is shorter than 0xFF00 bytes.
    fn tag(&self, nonce: &[u8; 11], aad: &[u8], data: &[u8]) -> [u8; 16] {
        assert!(aad.len() < 0xff00);
        let mut b0 = [0u8; 16];
        b0[0] = (if aad.is_empty() { 0 } else { 0x40 }) | (16 - 2) / 2 << 3 | 3;
        b0[1..12].copy_from_slice(nonce);
        b0[12..].copy_from_slice(&(data.len() as u32).to_be_bytes());
        let mut x = self.aes.encrypt(&b0);
        if !aad.is_empty() {
            let mut first = [0u8; 16];
            first[..2].copy_from_slice(&(aad.len() as u16).to_be_bytes());
            let n = aad.len().min(14);
            first[2..2 + n].copy_from_slice(&aad[..n]);
            x = self.mac(self.mac(x, &first), &aad[n..]);
        }
        x = self.mac(x, data);
        let mut t = x;
        self.aes.ctr(Self::counter(nonce, 0), &mut t);
        t
    }

    fn counter(nonce: &[u8; 11], n: u32) -> [u8; 16] {
        let mut c = [0u8; 16];
        c[0] = 3;
        c[1..12].copy_from_slice(nonce);
        c[12..].copy_from_slice(&n.to_be_bytes());
        c
    }

    pub fn seal(&self, nonce: &[u8; 11], aad: &[u8], data: &mut [u8]) -> [u8; 16] {
        let t = self.tag(nonce, aad, data);
        self.aes.ctr(Self::counter(nonce, 1), data);
        t
    }

    /// Decrypt `data` in place and check the tag; a wrong one leaves zeros.
    pub fn open(&self, nonce: &[u8; 11], aad: &[u8], data: &mut [u8], tag: &[u8; 16]) -> bool {
        self.aes.ctr(Self::counter(nonce, 1), data);
        let ok = ct_eq(&self.tag(nonce, aad, data), tag);
        if !ok {
            data.fill(0);
        }
        ok
    }
}

/// AES-CMAC.
pub struct Cmac {
    aes: Aes,
    k1: u128,
    k2: u128,
}

impl Cmac {
    pub fn new(key: &[u8]) -> Cmac {
        Cmac::with(Aes::new(key))
    }

    /// For tests: never with the processor's own instructions.
    pub fn software(key: &[u8]) -> Cmac {
        Cmac::with(Aes::software(key))
    }

    fn with(aes: Aes) -> Cmac {
        let dbl = |v: u128| v << 1 ^ if v >> 127 != 0 { 0x87 } else { 0 };
        let k1 = dbl(u128::from_be_bytes(aes.encrypt(&[0; 16])));
        Cmac { aes, k1, k2: dbl(k1) }
    }

    /// The MAC of the concatenation of `parts`.
    pub fn mac(&self, parts: &[&[u8]]) -> [u8; 16] {
        let (mut x, mut buf, mut n) = (0u128, [0u8; 16], 0);
        for p in parts {
            let mut p = *p;
            while !p.is_empty() {
                // The last block is treated apart: run a full one only when
                // more follows.
                if n == 16 {
                    x = u128::from_be_bytes(self.aes.encrypt(&(x ^ u128::from_be_bytes(buf)).to_be_bytes()));
                    n = 0;
                }
                if n == 0 && p.len() > 16 {
                    let (blocks, rest) = p.split_at((p.len() - 1) & !15);
                    x = u128::from_be_bytes(self.aes.chain(x.to_be_bytes(), blocks.as_chunks().0));
                    p = rest;
                }
                let k = p.len().min(16 - n);
                buf[n..n + k].copy_from_slice(&p[..k]);
                n += k;
                p = &p[k..];
            }
        }
        let last = if n == 16 {
            u128::from_be_bytes(buf) ^ self.k1
        } else {
            buf[n] = 0x80;
            buf[n + 1..].fill(0);
            u128::from_be_bytes(buf) ^ self.k2
        };
        self.aes.encrypt(&(x ^ last).to_be_bytes())
    }
}

/// Whether what [`Aes::new`] and the others choose gives what the software
/// does, for lengths around the ends of blocks and a long one. The software
/// has its own tests, with published examples. (HELLO64 runs it: the build
/// machine may not have the instructions.)
pub fn same_as_software() -> bool {
    use alloc::vec::Vec;
    let bytes = |n: usize, m: usize| -> Vec<u8> { (0..n).map(|i| (i * m + i / 251) as u8).collect() };
    let nonce: [u8; 12] = [0xf0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11];
    let n11: &[u8; 11] = nonce.first_chunk().unwrap();
    (0..300).chain([4096, 70_001]).all(|n| {
        let (plain, aad, key) = (bytes(n, 7), bytes(n % 53, 11), bytes(if n % 2 == 0 { 16 } else { 32 }, 29 + n));
        let gcm = |a: &Gcm, b: &Gcm| {
            let (mut x, mut y) = (plain.clone(), plain.clone());
            let (t, u) = (a.seal(&nonce, &aad, &mut x), b.seal(&nonce, &aad, &mut y));
            (&x, t) == (&y, u) && b.open(&nonce, &aad, &mut x, &t) && a.open(&nonce, &aad, &mut y, &t) && x == plain && y == plain
        };
        let ccm = |a: &Ccm, b: &Ccm| {
            let (mut x, mut y) = (plain.clone(), plain.clone());
            let (t, u) = (a.seal(n11, &aad, &mut x), b.seal(n11, &aad, &mut y));
            (&x, t) == (&y, u) && b.open(n11, &aad, &mut x, &t) && a.open(n11, &aad, &mut y, &t) && x == plain && y == plain
        };
        // (The counter goes over the end of its four bytes.)
        let (mut x, mut y, over) = (plain.clone(), plain.clone(), [0xff; 16]);
        Aes::new(&key).ctr(over, &mut x);
        Aes::software(&key).ctr(over, &mut y);
        let parts = [&plain[..n / 3], &[], &plain[n / 3..]];
        x == y
            && gcm(&Gcm::new(&key), &Gcm::software(&key))
            && ccm(&Ccm::new(&key), &Ccm::software(&key))
            && Cmac::new(&key).mac(&parts) == Cmac::software(&key).mac(&parts)
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    fn h(s: &str) -> Vec<u8> {
        let s: Vec<u8> = s.bytes().filter(|b| !b.is_ascii_whitespace()).collect();
        s.chunks(2).map(|c| u8::from_str_radix(core::str::from_utf8(c).unwrap(), 16).unwrap()).collect()
    }

    /// FIPS 197 appendix C.
    #[test]
    fn aes_blocks() {
        let p: [u8; 16] = h("00112233445566778899aabbccddeeff").try_into().unwrap();
        assert_eq!(Aes::new(&h("000102030405060708090a0b0c0d0e0f")).encrypt(&p).to_vec(), h("69c4e0d86a7b0430d8cdb78070b4c55a"));
        let k = h("000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f");
        assert_eq!(Aes::new(&k).encrypt(&p).to_vec(), h("8ea2b7ca516745bfeafc49904b496089"));
    }

    /// The GCM specification's test cases 2, 4 and 16.
    #[test]
    fn gcm() {
        let g = Gcm::new(&[0; 16]);
        let mut d = [0u8; 16];
        assert_eq!(g.seal(&[0; 12], &[], &mut d).to_vec(), h("ab6e47d42cec13bdf53a67b21257bddf"));
        assert_eq!(d.to_vec(), h("0388dace60b6a392f328c2b971b2fe78"));
        let plain = h("d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a721c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39");
        let aad = h("feedfacedeadbeeffeedfacedeadbeefabaddad2");
        let n: [u8; 12] = h("cafebabefacedbaddecaf888").try_into().unwrap();
        let key = h("feffe9928665731c6d6a8f9467308308");
        for (key, text, tag) in [
            (key.clone(), "42831ec2217774244b7221b784d0d49ce3aa212f2c02a4e035c17e2329aca12e21d514b25466931c7d8f6a5aac84aa051ba30b396a0aac973d58e091", "5bc94fbc3221a5db94fae95ae7121a47"),
            ([key.clone(), key].concat(), "522dc1f099567d07f47f37a32a84427d643a8cdcbfe5c0c97598a2bd2555d1aa8cb08e48590dbb3da7b08b1056828838c5f61e6393ba7a0abcc9f662", "76fc6ece0f4e1768cddf8853bb2d551b"),
        ] {
            let g = Gcm::new(&key);
            let mut d = plain.clone();
            let t = g.seal(&n, &aad, &mut d);
            assert_eq!((d.clone(), t.to_vec()), (h(text), h(tag)));
            assert!(g.open(&n, &aad, &mut d, &t));
            assert_eq!(d, plain);
            d = h(text);
            d[3] ^= 1;
            assert!(!g.open(&n, &aad, &mut d, &t));
        }
    }

    #[test]
    fn hardware() {
        assert!(same_as_software());
    }

    /// `cargo test --release -p rs2crypto speed -- --ignored --nocapture`,
    /// with `--target x86_64-apple-darwin` on a Mac.
    #[test]
    #[ignore = "prints figures"]
    fn speed() {
        #[cfg(target_arch = "x86_64")]
        std::println!("AES, GHASH, SHA-256 instructions: {:?}", crate::hard::available());
        let mut d = alloc::vec![7u8; 256 << 10];
        let mut time = |what: &str, f: &mut dyn FnMut(&mut [u8])| {
            let t = std::time::Instant::now();
            (0..40).for_each(|_| f(&mut d));
            std::println!("{what}: {:.0} MB/s", 10.0 / t.elapsed().as_secs_f64());
        };
        let k = [9; 16];
        for (n, g, c, m) in [("", Gcm::new(&k), Ccm::new(&k), Cmac::new(&k)), (" in software", Gcm::software(&k), Ccm::software(&k), Cmac::software(&k))] {
            time(&alloc::format!("GCM{n}"), &mut |d| _ = g.seal(&[1; 12], &[], d));
            time(&alloc::format!("CCM{n}"), &mut |d| _ = c.seal(&[1; 11], &[], d));
            time(&alloc::format!("CMAC{n}"), &mut |d| _ = m.mac(&[d]));
        }
        time("SHA-256", &mut |d| _ = crate::sha256::sha256(d));
        time("SHA-256 in software", &mut |d| {
            let mut s = crate::sha256::Sha256::software();
            s.add(d);
            s.end();
        });
    }

    /// RFC 4493.
    #[test]
    fn cmac() {
        let c = Cmac::new(&h("2b7e151628aed2a6abf7158809cf4f3c"));
        let m = h("6bc1bee22e409f96e93d7e117393172aae2d8a571e03ac9c9eb76fac45af8e5130c81c46a35ce411e5fbc1191a0a52eff69f2445df4f9b17ad2b417be66c3710");
        for (n, t) in [(0, "bb1d6929e95937287fa37d129b756746"), (16, "070a16b46b4d4144f79bdd9dd04a287c"), (40, "dfa66747de9ae63030ca32611497c827"), (64, "51f0bebf7e3b9d92fc49741779363cfe")] {
            assert_eq!(c.mac(&[&m[..n]]).to_vec(), h(t));
            assert_eq!(c.mac(&[&m[..n / 3], &m[n / 3..n]]).to_vec(), h(t));
        }
    }
}
