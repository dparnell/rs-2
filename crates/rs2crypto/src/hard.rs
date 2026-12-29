//! AES, GHASH and SHA-256 with the processor's instructions for them
//! (AES-NI, PCLMULQDQ, the SHA extensions). Besides being faster, they take
//! the same time whatever the data is, which the tables of the software do
//! not.
//!
//! Only 64-bit programs have them: the kernel is compiled without SSE (a
//! program's registers would be lost), and 32-bit OS/2 code keeps the stack
//! aligned to four bytes, not to the 16 that spilled registers need. The
//! instructions are SSE's forms, not AVX's, which not every processor has
//! (and `noavx` turns off).
//!
//! A key made here is proof that the processor has the instructions.

use core::arch::x86_64::*;
use core::mem::transmute;
use core::sync::atomic::{AtomicU8, Ordering};

const KNOWN: u8 = 1;
const AES: u8 = 2;
const CLMUL: u8 = 4;
const SHA: u8 = 8;

/// What the processor has.
fn have(what: u8) -> bool {
    static HAVE: AtomicU8 = AtomicU8::new(0);
    let mut h = HAVE.load(Ordering::Relaxed);
    if h == 0 {
        let (max, one) = (__cpuid(0).eax, __cpuid(1).ecx);
        let seven = if max >= 7 { __cpuid_count(7, 0).ebx } else { 0 };
        let bit = |r: u32, n: u32| r >> n & 1 != 0;
        // (SSSE3 and SSE4.1 for the shuffles that go with them.)
        let sse = bit(one, 9) && bit(one, 19);
        h = KNOWN | if bit(one, 25) { AES } else { 0 } | if bit(one, 1) && sse { CLMUL } else { 0 } | if bit(seven, 29) && sse { SHA } else { 0 };
        HAVE.store(h, Ordering::Relaxed);
    }
    h & what != 0
}

/// Which of them the processor has: AES, GHASH, SHA-256.
pub fn available() -> [bool; 3] {
    [have(AES), have(CLMUL), have(SHA)]
}

fn get(b: &[u8; 16]) -> __m128i {
    unsafe { transmute(*b) }
}
fn bytes(v: __m128i) -> [u8; 16] {
    unsafe { transmute(v) }
}

// ---- AES ----

/// An expanded key.
#[derive(Clone)]
pub struct Keys {
    k: [__m128i; 15],
    rounds: usize,
}

impl Keys {
    /// From the words of the software's; none if the processor cannot.
    pub fn new(rk: &[[u32; 4]; 15], rounds: usize) -> Option<Keys> {
        have(AES).then(|| {
            let k = rk.map(|r| {
                let mut b = [0u8; 16];
                b.chunks_mut(4).zip(r).for_each(|(b, w)| b.copy_from_slice(&w.to_be_bytes()));
                get(&b)
            });
            Keys { k, rounds }
        })
    }

    pub fn encrypt(&self, b: &[u8; 16]) -> [u8; 16] {
        // Safety: `new` has seen the instructions (here and below).
        bytes(unsafe { self.one(get(b)) })
    }

    #[inline]
    #[target_feature(enable = "aes")]
    fn one(&self, b: __m128i) -> __m128i {
        let mut x = _mm_xor_si128(b, self.k[0]);
        for k in &self.k[1..self.rounds] {
            x = _mm_aesenc_si128(x, *k);
        }
        _mm_aesenclast_si128(x, self.k[self.rounds])
    }

    /// CBC-MAC: `x` with every block of `data` added and encrypted.
    pub fn chain(&self, x: [u8; 16], data: &[[u8; 16]]) -> [u8; 16] {
        #[target_feature(enable = "aes")]
        fn run(k: &Keys, mut x: __m128i, data: &[[u8; 16]]) -> __m128i {
            for d in data {
                x = k.one(_mm_xor_si128(x, get(d)));
            }
            x
        }
        bytes(unsafe { run(self, get(&x), data) })
    }

    /// XOR `data` with the key stream from `ctr`, whose last four bytes
    /// count.
    pub fn ctr(&self, ctr: [u8; 16], data: &mut [u8]) {
        unsafe { self.stream(ctr, data) }
    }

    #[target_feature(enable = "aes")]
    fn stream(&self, ctr: [u8; 16], data: &mut [u8]) {
        let mut n = u32::from_be_bytes([ctr[12], ctr[13], ctr[14], ctr[15]]);
        let mut next = || {
            let mut c = ctr;
            c[12..].copy_from_slice(&n.to_be_bytes());
            n = n.wrapping_add(1);
            get(&c)
        };
        let (blocks, rest) = data.as_chunks_mut::<16>();
        let (eights, ones) = blocks.as_chunks_mut::<8>();
        for e in eights {
            // (Eight at once: each instruction takes a few cycles, but one
            // can start in every cycle.)
            let mut x: [__m128i; 8] = core::array::from_fn(|_| next());
            for x in &mut x {
                *x = _mm_xor_si128(*x, self.k[0]);
            }
            for k in &self.k[1..self.rounds] {
                for x in &mut x {
                    *x = _mm_aesenc_si128(*x, *k);
                }
            }
            for (x, d) in x.into_iter().zip(e) {
                *d = bytes(_mm_xor_si128(get(d), _mm_aesenclast_si128(x, self.k[self.rounds])));
            }
        }
        for d in ones {
            *d = bytes(_mm_xor_si128(get(d), self.one(next())));
        }
        if !rest.is_empty() {
            let k = bytes(self.one(next()));
            rest.iter_mut().zip(k).for_each(|(d, k)| *d ^= k);
        }
    }
}

// ---- GHASH ----

/// The hash key to the powers of 1 to 8. (A block is a number here, its
/// first byte the highest.)
pub struct Powers([__m128i; 8]);

impl Powers {
    pub fn new(h: u128) -> Option<Powers> {
        have(CLMUL).then(|| {
            let h: __m128i = unsafe { transmute(h) };
            let mut p = [h; 8];
            for i in 1..8 {
                p[i] = unsafe { reduce(times(p[i - 1], h)) };
            }
            Powers(p)
        })
    }

    /// `y`, then the blocks of `data`, the last filled up with zeros.
    pub fn hash(&self, y: u128, data: &[u8]) -> u128 {
        unsafe { transmute(self.run(transmute(y), data)) }
    }

    #[target_feature(enable = "pclmulqdq,ssse3")]
    fn run(&self, mut y: __m128i, data: &[u8]) -> __m128i {
        let turn = _mm_set_epi8(0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15);
        let (blocks, rest) = data.as_chunks::<16>();
        let (eights, ones) = blocks.as_chunks::<8>();
        for e in eights {
            // ((y + b0) h + b1) h + ... = (y + b0) h^8 + b1 h^7 + ... + b7 h
            let mut sum = [_mm_setzero_si128(); 3];
            for (i, b) in e.iter().enumerate() {
                let mut x = _mm_shuffle_epi8(get(b), turn);
                if i == 0 {
                    x = _mm_xor_si128(x, y);
                }
                for (s, t) in sum.iter_mut().zip(times(x, self.0[7 - i])) {
                    *s = _mm_xor_si128(*s, t);
                }
            }
            y = reduce(sum);
        }
        for b in ones {
            y = reduce(times(_mm_xor_si128(y, _mm_shuffle_epi8(get(b), turn)), self.0[0]));
        }
        if !rest.is_empty() {
            let mut b = [0u8; 16];
            b[..rest.len()].copy_from_slice(rest);
            y = reduce(times(_mm_xor_si128(y, _mm_shuffle_epi8(get(&b), turn)), self.0[0]));
        }
        y
    }
}

/// The product as low, middle and high part (128 bits each, 64 apart).
#[inline]
#[target_feature(enable = "pclmulqdq")]
fn times(a: __m128i, b: __m128i) -> [__m128i; 3] {
    [
        _mm_clmulepi64_si128(a, b, 0x00),
        _mm_xor_si128(_mm_clmulepi64_si128(a, b, 0x01), _mm_clmulepi64_si128(a, b, 0x10)),
        _mm_clmulepi64_si128(a, b, 0x11),
    ]
}

/// A product modulo x^128 + x^7 + x^2 + x + 1. The bits count the other way
/// round in GHASH, so that a product is one bit too low: moved up first
/// (Intel's paper on PCLMULQDQ and GCM, algorithm 5).
#[inline]
#[target_feature(enable = "sse2")]
fn reduce([lo, mid, hi]: [__m128i; 3]) -> __m128i {
    let lo = _mm_xor_si128(lo, _mm_slli_si128(mid, 8));
    let hi = _mm_xor_si128(hi, _mm_srli_si128(mid, 8));
    let (a, b) = (_mm_srli_epi32(lo, 31), _mm_srli_epi32(hi, 31));
    let lo = _mm_or_si128(_mm_slli_epi32(lo, 1), _mm_slli_si128(a, 4));
    let hi = _mm_or_si128(_mm_or_si128(_mm_slli_epi32(hi, 1), _mm_slli_si128(b, 4)), _mm_srli_si128(a, 12));
    let t = _mm_xor_si128(_mm_xor_si128(_mm_slli_epi32(lo, 31), _mm_slli_epi32(lo, 30)), _mm_slli_epi32(lo, 25));
    let lo = _mm_xor_si128(lo, _mm_slli_si128(t, 12));
    let u = _mm_xor_si128(_mm_xor_si128(_mm_srli_epi32(lo, 1), _mm_srli_epi32(lo, 2)), _mm_srli_epi32(lo, 7));
    _mm_xor_si128(hi, _mm_xor_si128(lo, _mm_xor_si128(u, _mm_srli_si128(t, 4))))
}

// ---- SHA-256 ----

/// Run `blocks` through SHA-256's `h`. False: the processor cannot, and
/// nothing was done.
pub fn sha256(h: &mut [u32; 8], blocks: &[[u8; 64]]) -> bool {
    let can = have(SHA);
    if can {
        unsafe { sha256_blocks(h, blocks) };
    }
    can
}

#[target_feature(enable = "sha,ssse3,sse4.1")]
fn sha256_blocks(h: &mut [u32; 8], blocks: &[[u8; 64]]) {
    let turn = _mm_set_epi64x(0x0c0d_0e0f_0809_0a0b, 0x0405_0607_0001_0203);
    let k: &[[u32; 4]; 16] = unsafe { transmute(&crate::sha256::K) };
    let [abcd, efgh]: [__m128i; 2] = unsafe { transmute(*h) };
    // The instructions want the words as ABEF and CDGH.
    let (cdab, efgh) = (_mm_shuffle_epi32(abcd, 0xb1), _mm_shuffle_epi32(efgh, 0x1b));
    let mut abef = _mm_alignr_epi8(cdab, efgh, 8);
    let mut cdgh = _mm_blend_epi16(efgh, cdab, 0xf0);
    for b in blocks {
        let before = (abef, cdgh);
        let b: &[[u8; 16]; 4] = unsafe { transmute(b) };
        let mut w: [__m128i; 4] = core::array::from_fn(|i| _mm_shuffle_epi8(get(&b[i]), turn));
        for (i, k) in k.iter().enumerate() {
            if i >= 4 {
                // The next four words of the schedule, from the last 16.
                let (w0, w1, w2, w3) = (w[i % 4], w[(i + 1) % 4], w[(i + 2) % 4], w[(i + 3) % 4]);
                w[i % 4] = _mm_sha256msg2_epu32(_mm_add_epi32(_mm_sha256msg1_epu32(w0, w1), _mm_alignr_epi8(w3, w2, 4)), w3);
            }
            let wk = _mm_add_epi32(w[i % 4], unsafe { transmute::<[u32; 4], __m128i>(*k) });
            cdgh = _mm_sha256rnds2_epu32(cdgh, abef, wk);
            abef = _mm_sha256rnds2_epu32(abef, cdgh, _mm_shuffle_epi32(wk, 0x0e));
        }
        abef = _mm_add_epi32(abef, before.0);
        cdgh = _mm_add_epi32(cdgh, before.1);
    }
    let (feba, dchg) = (_mm_shuffle_epi32(abef, 0x1b), _mm_shuffle_epi32(cdgh, 0xb1));
    *h = unsafe { transmute([_mm_blend_epi16(feba, dchg, 0xf0), _mm_alignr_epi8(dchg, feba, 8)]) };
}
