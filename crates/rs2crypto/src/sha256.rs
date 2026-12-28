//! SHA-256 (FIPS 180-4) and its HMAC (RFC 2104), with the processor's
//! instructions where there are any ([`crate::hard`]).

pub(crate) const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3,
    0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
    0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208,
    0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// SHA-256 of what comes in pieces, none of which is copied but for ends
/// that do not fill a block.
#[derive(Clone)]
pub struct Sha256 {
    h: [u32; 8],
    buf: [u8; 64],
    len: u64,
    /// Without the processor's instructions.
    #[cfg_attr(not(all(target_arch = "x86_64", target_feature = "sse2")), expect(dead_code))]
    soft: bool,
}

impl Default for Sha256 {
    fn default() -> Sha256 {
        Sha256::new()
    }
}

impl Sha256 {
    pub fn new() -> Sha256 {
        Sha256 { h: [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19], buf: [0; 64], len: 0, soft: false }
    }

    /// For tests: never with the processor's own instructions.
    pub fn software() -> Sha256 {
        Sha256 { soft: true, ..Sha256::new() }
    }

    pub fn add(&mut self, mut d: &[u8]) {
        let n = (self.len % 64) as usize;
        self.len += d.len() as u64;
        if n != 0 {
            let k = d.len().min(64 - n);
            self.buf[n..n + k].copy_from_slice(&d[..k]);
            d = &d[k..];
            if n + k < 64 {
                return;
            }
            self.run(&[self.buf]);
        }
        let (blocks, rest) = d.as_chunks::<64>();
        self.run(blocks);
        self.buf[..rest.len()].copy_from_slice(rest);
    }

    fn run(&mut self, blocks: &[[u8; 64]]) {
        #[cfg(all(target_arch = "x86_64", target_feature = "sse2"))]
        if !self.soft && crate::hard::sha256(&mut self.h, blocks) {
            return;
        }
        blocks.iter().for_each(|b| block(&mut self.h, b));
    }

    pub fn end(mut self) -> [u8; 32] {
        let bits = self.len * 8;
        // A one bit, zeros up to eight bytes before a block's end, the length.
        let mut pad = [0u8; 64];
        pad[0] = 0x80;
        self.add(&pad[..1 + (119 - (self.len % 64) as usize) % 64]);
        self.add(&bits.to_be_bytes());
        let mut out = [0u8; 32];
        for (o, h) in out.chunks_mut(4).zip(self.h) {
            o.copy_from_slice(&h.to_be_bytes());
        }
        out
    }
}

fn block(h: &mut [u32; 8], block: &[u8; 64]) {
    // The last 16 words of the message schedule.
    let mut w = [0u32; 16];
    for (w, b) in w.iter_mut().zip(block.as_chunks::<4>().0) {
        *w = u32::from_be_bytes(*b);
    }
    let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut i] = *h;
    // (The names move along instead of the values.)
    macro_rules! round {
        ($a:ident $b:ident $c:ident $d:ident $e:ident $f:ident $g:ident $h:ident, $n:expr, $k:expr) => {
            let s1 = $e.rotate_right(6) ^ $e.rotate_right(11) ^ $e.rotate_right(25);
            let t1 = $h.wrapping_add(s1).wrapping_add($g ^ ($e & ($f ^ $g))).wrapping_add(K[$k + $n]).wrapping_add(w[$n]);
            let s0 = $a.rotate_right(2) ^ $a.rotate_right(13) ^ $a.rotate_right(22);
            $d = $d.wrapping_add(t1);
            $h = t1.wrapping_add(s0).wrapping_add(($a & $b) | ($c & ($a | $b)));
        };
    }
    for k in [0, 16, 32, 48] {
        if k != 0 {
            for n in 0..16 {
                let (x, y) = (w[(n + 1) % 16], w[(n + 14) % 16]);
                let s0 = x.rotate_right(7) ^ x.rotate_right(18) ^ (x >> 3);
                let s1 = y.rotate_right(17) ^ y.rotate_right(19) ^ (y >> 10);
                w[n] = w[n].wrapping_add(s0).wrapping_add(w[(n + 9) % 16]).wrapping_add(s1);
            }
        }
        for n in [0, 8] {
            round!(a b c d e f g i, n, k);
            round!(i a b c d e f g, n + 1, k);
            round!(g i a b c d e f, n + 2, k);
            round!(f g i a b c d e, n + 3, k);
            round!(e f g i a b c d, n + 4, k);
            round!(d e f g i a b c, n + 5, k);
            round!(c d e f g i a b, n + 6, k);
            round!(b c d e f g i a, n + 7, k);
        }
    }
    for (h, v) in h.iter_mut().zip([a, b, c, d, e, f, g, i]) {
        *h = h.wrapping_add(v);
    }
}

pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut s = Sha256::new();
    s.add(data);
    s.end()
}

/// HMAC-SHA256 over the concatenation of `parts`.
pub fn hmac_sha256(key: &[u8], parts: &[&[u8]]) -> [u8; 32] {
    let mut k = [0u8; 64];
    if key.len() > 64 {
        k[..32].copy_from_slice(&sha256(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner = Sha256::new();
    inner.add(&k.map(|b| b ^ 0x36));
    parts.iter().for_each(|p| inner.add(p));
    let mut outer = Sha256::new();
    outer.add(&k.map(|b| b ^ 0x5c));
    outer.add(&inner.end());
    outer.end()
}

/// [`crate::aead::same_as_software`] for SHA-256.
pub fn same_as_software() -> bool {
    let d: alloc::vec::Vec<u8> = (0..70_001).map(|i| (i * 7 + i / 251) as u8).collect();
    (0..300).chain([4096, d.len()]).all(|n| {
        let mut s = Sha256::software();
        s.add(&d[..n]);
        s.end() == sha256(&d[..n])
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    fn hex(b: &[u8]) -> alloc::string::String {
        b.iter().map(|x| alloc::format!("{x:02x}")).collect()
    }

    #[test]
    fn hardware() {
        assert!(same_as_software());
    }

    #[test]
    fn sha256_vectors() {
        assert_eq!(hex(&sha256(b"abc")), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let long = alloc::vec![b'a'; 1000];
        assert_eq!(hex(&sha256(&long)), "41edece42d63e8d9bf515a9ba6932e1c20cbc9f5a5d134645adb5db1b9737ea3");
    }

    /// Every length around the ends of blocks, whole and in pieces (what is
    /// expected comes from Python's hashlib).
    #[test]
    fn sha256_lengths() {
        let mut all = Sha256::new();
        for n in 0..300usize {
            let d: Vec<u8> = (0..n).map(|i| (i * 7) as u8).collect();
            let h = sha256(&d);
            for at in [1, 48, 63, 64, 65, 112, 130] {
                let mut s = Sha256::new();
                d.chunks(at).for_each(|p| s.add(p));
                assert_eq!(s.end(), h, "{n} by {at}");
            }
            all.add(&h);
        }
        assert_eq!(hex(&all.end()), "f65f14b090e805017546322e618401d41f0710c213e013a5131eb38bbe8f367f");
    }
}
