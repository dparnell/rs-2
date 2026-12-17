//! Deflate data made: one block with the fixed codes, matches found
//! through a hash of three bytes (the last few places with it are
//! tried). Not the smallest files, but quick and simple.

use alloc::vec;
use alloc::vec::Vec;

use super::{DIST_BASE, DIST_EXTRA, LEN_BASE, LEN_EXTRA};

const HASH: usize = 1 << 13;
const NONE: u32 = u32::MAX;
const TRIES: usize = 24;

struct Out {
    v: Vec<u8>,
    acc: u64,
    n: u32,
}

impl Out {
    fn bits(&mut self, v: u32, n: u32) {
        self.acc |= (v as u64) << self.n;
        self.n += n;
        while self.n >= 8 {
            self.v.push(self.acc as u8);
            self.acc >>= 8;
            self.n -= 8;
        }
    }
    /// A code, most significant bit first.
    fn code(&mut self, c: u32, n: u32) {
        self.bits(c.reverse_bits() >> (32 - n), n);
    }
    /// A literal or length code (RFC 1951, 3.2.6).
    fn symbol(&mut self, s: u32) {
        match s {
            0..=143 => self.code(0x30 + s, 8),
            144..=255 => self.code(0x190 + s - 144, 9),
            256..=279 => self.code(s - 256, 7),
            _ => self.code(0xc0 + s - 280, 8),
        }
    }
}

/// `d` as raw deflate data.
pub fn deflate(d: &[u8]) -> Vec<u8> {
    let mut o = Out { v: Vec::with_capacity(d.len() / 2 + 16), acc: 0, n: 0 };
    o.bits(1 | 1 << 1, 3);
    let mut head = vec![NONE; HASH];
    let mut prev = vec![NONE; super::WINDOW];
    let hash = |i: usize| ((d[i] as usize) << 10 ^ (d[i + 1] as usize) << 5 ^ d[i + 2] as usize).wrapping_mul(0x9e5) >> 4 & (HASH - 1);
    let mut i = 0;
    while i < d.len() {
        let (mut best, mut dist) = (0, 0);
        if i + 3 <= d.len() {
            let max = (d.len() - i).min(258);
            let mut p = head[hash(i)];
            for _ in 0..TRIES {
                if p == NONE || i - p as usize > super::WINDOW - 1 {
                    break;
                }
                let at = p as usize;
                let n = (0..max).take_while(|&k| d[at + k] == d[i + k]).count();
                if n > best {
                    (best, dist) = (n, i - at);
                    if n == max {
                        break;
                    }
                }
                let q = prev[at % super::WINDOW];
                // An entry written over by a later place: the chain's end.
                if q != NONE && q >= p {
                    break;
                }
                p = q;
            }
        }
        let n = if best >= 3 {
            let l = LEN_BASE.iter().rposition(|&b| b as usize <= best).unwrap_or(0);
            o.symbol(257 + l as u32);
            o.bits((best - LEN_BASE[l] as usize) as u32, LEN_EXTRA[l] as u32);
            let c = DIST_BASE.iter().rposition(|&b| b as usize <= dist).unwrap_or(0);
            o.code(c as u32, 5);
            o.bits((dist - DIST_BASE[c] as usize) as u32, DIST_EXTRA[c] as u32);
            best
        } else {
            o.symbol(d[i] as u32);
            1
        };
        for k in i..(i + n).min(d.len().saturating_sub(2)) {
            let h = hash(k);
            prev[k % super::WINDOW] = head[h];
            head[h] = k as u32;
        }
        i += n;
    }
    o.symbol(256);
    if o.n > 0 {
        o.bits(0, 8 - o.n);
    }
    o.v
}

/// zlib's checksum.
pub fn adler32(d: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for c in d.chunks(5552) {
        for &v in c {
            a += v as u32;
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    b << 16 | a
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn back_again() {
        let mut x = 1u32;
        let mut r = || {
            x = x.wrapping_mul(1103515245).wrapping_add(12345);
            (x >> 16) as u8
        };
        let noise: Vec<u8> = (0..70000).map(|_| r()).collect();
        let mut text: Vec<u8> = Vec::new();
        for i in 0..20000 {
            text.extend_from_slice(format!("line {} of {}\n", i, i % 7).as_bytes());
        }
        for d in [&b""[..], b"a", b"abcabcabcabcabcabcabc", &[0; 100_000], &noise, &text] {
            let c = deflate(d);
            let mut v = Vec::new();
            crate::inflate::<()>(&c, &mut |p| {
                v.extend_from_slice(p);
                Ok(())
            })
            .unwrap();
            assert!(v == d, "{} bytes", d.len());
        }
        assert!(deflate(&text).len() < text.len() / 3);
        assert_eq!(adler32(b"Wikipedia"), 0x11e6_0398);
    }
}
