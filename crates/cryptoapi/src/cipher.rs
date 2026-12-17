//! The symmetric ciphers: AES, DES, triple DES, RC2 and RC4.

use alloc::vec;
use alloc::vec::Vec;

pub enum Cipher {
    Aes(Vec<[u8; 16]>),
    /// DES (one key) and triple DES (three).
    Des(Vec<[u64; 16]>),
    Rc2([u16; 64]),
}

impl Cipher {
    /// AES with a key of 16, 24 or 32 bytes.
    pub fn aes(key: &[u8]) -> Cipher {
        let nk = key.len() / 4;
        let rounds = nk + 6;
        let mut w: Vec<[u8; 4]> = key.chunks(4).map(|c| c.try_into().unwrap()).collect();
        let mut rcon = 1u8;
        for i in nk..4 * (rounds + 1) {
            let mut t = w[i - 1];
            if i % nk == 0 {
                t.rotate_left(1);
                t = t.map(|x| SBOX[x as usize]);
                t[0] ^= rcon;
                rcon = double(rcon);
            } else if nk > 6 && i % nk == 4 {
                t = t.map(|x| SBOX[x as usize]);
            }
            let p = w[i - nk];
            w.push(core::array::from_fn(|k| p[k] ^ t[k]));
        }
        Cipher::Aes(w.chunks(4).map(|c| core::array::from_fn(|i| c[i / 4][i % 4])).collect())
    }

    /// DES with a key of 8 bytes, triple DES with 16 or 24.
    pub fn des(key: &[u8]) -> Cipher {
        let mut k: Vec<[u64; 16]> = key.chunks(8).map(|c| des_schedule(c.try_into().unwrap())).collect();
        if k.len() == 2 {
            k.push(k[0]);
        }
        Cipher::Des(k)
    }

    /// RC2 with `bits` effective key bits.
    pub fn rc2(key: &[u8], bits: usize) -> Cipher {
        let mut l = [0u8; 128];
        let t = key.len();
        l[..t].copy_from_slice(key);
        for i in t..128 {
            l[i] = PI[l[i - 1].wrapping_add(l[i - t]) as usize];
        }
        let t8 = bits.div_ceil(8);
        let mask = 0xffu32 >> (8 * t8 - bits);
        l[128 - t8] = PI[l[128 - t8] as usize & mask as usize];
        for i in (0..128 - t8).rev() {
            l[i] = PI[(l[i + 1] ^ l[i + t8]) as usize];
        }
        Cipher::Rc2(core::array::from_fn(|i| u16::from_le_bytes([l[2 * i], l[2 * i + 1]])))
    }

    pub fn block(&self) -> usize {
        if matches!(self, Cipher::Aes(_)) { 16 } else { 8 }
    }

    pub fn encrypt(&self, b: &mut [u8]) {
        match self {
            Cipher::Aes(rk) => aes_encrypt(rk, b),
            Cipher::Des(k) => des_blocks(b, k, false),
            Cipher::Rc2(k) => rc2_encrypt(k, b),
        }
    }

    pub fn decrypt(&self, b: &mut [u8]) {
        match self {
            Cipher::Aes(rk) => aes_decrypt(rk, b),
            Cipher::Des(k) => des_blocks(b, k, true),
            Cipher::Rc2(k) => rc2_decrypt(k, b),
        }
    }
}

// ---- AES ----

const fn double(a: u8) -> u8 {
    a << 1 ^ if a & 0x80 != 0 { 0x1b } else { 0 }
}

const fn gmul(mut a: u8, mut b: u8) -> u8 {
    let mut r = 0;
    while b != 0 {
        if b & 1 != 0 {
            r ^= a;
        }
        a = double(a);
        b >>= 1;
    }
    r
}

/// The S-box and its inverse, from the definition.
const SBOXES: ([u8; 256], [u8; 256]) = {
    let (mut s, mut inv) = ([0u8; 256], [0u8; 256]);
    // p runs through the field's elements (the powers of 3), q through
    // their inverses.
    let (mut p, mut q) = (1u8, 1u8);
    loop {
        p = p ^ double(p);
        q ^= q << 1;
        q ^= q << 2;
        q ^= q << 4;
        if q & 0x80 != 0 {
            q ^= 0x09;
        }
        let v = q ^ q.rotate_left(1) ^ q.rotate_left(2) ^ q.rotate_left(3) ^ q.rotate_left(4) ^ 0x63;
        s[p as usize] = v;
        inv[v as usize] = p;
        if p == 1 {
            break;
        }
    }
    s[0] = 0x63;
    inv[0x63] = 0;
    (s, inv)
};
static SBOX: [u8; 256] = SBOXES.0;
static INV_SBOX: [u8; 256] = SBOXES.1;

/// Products with 9, 11, 13 and 14.
static INV_MUL: [[u8; 256]; 4] = {
    let mut t = [[0u8; 256]; 4];
    let f = [9u8, 11, 13, 14];
    let mut k = 0;
    while k < 4 {
        let mut i = 0;
        while i < 256 {
            t[k][i] = gmul(i as u8, f[k]);
            i += 1;
        }
        k += 1;
    }
    t
};

fn add_key(b: &mut [u8], k: &[u8; 16]) {
    b.iter_mut().zip(k).for_each(|(x, y)| *x ^= y);
}

fn aes_encrypt(rk: &[[u8; 16]], b: &mut [u8]) {
    let last = rk.len() - 1;
    add_key(b, &rk[0]);
    for (r, k) in rk.iter().enumerate().skip(1) {
        let s: [u8; 16] = core::array::from_fn(|i| SBOX[b[(i + 4 * (i % 4)) % 16] as usize]);
        b.copy_from_slice(&s);
        if r != last {
            for c in b.chunks_mut(4) {
                let all = c[0] ^ c[1] ^ c[2] ^ c[3];
                let first = c[0];
                for i in 0..4 {
                    let next = if i == 3 { first } else { c[i + 1] };
                    c[i] ^= all ^ double(c[i] ^ next);
                }
            }
        }
        add_key(b, k);
    }
}

fn aes_decrypt(rk: &[[u8; 16]], b: &mut [u8]) {
    for (r, k) in rk.iter().enumerate().rev() {
        add_key(b, k);
        if r == 0 {
            break;
        }
        if r != rk.len() - 1 {
            let [m9, m11, m13, m14] = &INV_MUL;
            for c in b.chunks_mut(4) {
                let a = [c[0] as usize, c[1] as usize, c[2] as usize, c[3] as usize];
                for i in 0..4 {
                    c[i] = m14[a[i]] ^ m11[a[(i + 1) % 4]] ^ m13[a[(i + 2) % 4]] ^ m9[a[(i + 3) % 4]];
                }
            }
        }
        let s: [u8; 16] = core::array::from_fn(|i| INV_SBOX[b[(i + 16 - 4 * (i % 4)) % 16] as usize]);
        b.copy_from_slice(&s);
    }
}

// ---- DES ----

const IP: [u8; 64] = [
    58, 50, 42, 34, 26, 18, 10, 2, 60, 52, 44, 36, 28, 20, 12, 4, 62, 54, 46, 38, 30, 22, 14, 6, 64, 56, 48, 40, 32, 24, 16, 8, 57, 49, 41, 33, 25, 17, 9, 1, 59, 51, 43, 35, 27, 19, 11, 3, 61, 53,
    45, 37, 29, 21, 13, 5, 63, 55, 47, 39, 31, 23, 15, 7,
];
const FP: [u8; 64] = [
    40, 8, 48, 16, 56, 24, 64, 32, 39, 7, 47, 15, 55, 23, 63, 31, 38, 6, 46, 14, 54, 22, 62, 30, 37, 5, 45, 13, 53, 21, 61, 29, 36, 4, 44, 12, 52, 20, 60, 28, 35, 3, 43, 11, 51, 19, 59, 27, 34, 2,
    42, 10, 50, 18, 58, 26, 33, 1, 41, 9, 49, 17, 57, 25,
];
const P: [u8; 32] = [16, 7, 20, 21, 29, 12, 28, 17, 1, 15, 23, 26, 5, 18, 31, 10, 2, 8, 24, 14, 32, 27, 3, 9, 19, 13, 30, 6, 22, 11, 4, 25];
const PC1: [u8; 56] = [
    57, 49, 41, 33, 25, 17, 9, 1, 58, 50, 42, 34, 26, 18, 10, 2, 59, 51, 43, 35, 27, 19, 11, 3, 60, 52, 44, 36, 63, 55, 47, 39, 31, 23, 15, 7, 62, 54, 46, 38, 30, 22, 14, 6, 61, 53, 45, 37, 29, 21,
    13, 5, 28, 20, 12, 4,
];
const PC2: [u8; 48] = [
    14, 17, 11, 24, 1, 5, 3, 28, 15, 6, 21, 10, 23, 19, 12, 4, 26, 8, 16, 7, 27, 20, 13, 2, 41, 52, 31, 37, 47, 55, 30, 40, 51, 45, 33, 48, 44, 49, 39, 56, 34, 53, 46, 42, 50, 36, 29, 32,
];
const SHIFTS: [u8; 16] = [1, 1, 2, 2, 2, 2, 2, 2, 1, 2, 2, 2, 2, 2, 2, 1];
const S: [[u8; 64]; 8] = [
    [
        14, 4, 13, 1, 2, 15, 11, 8, 3, 10, 6, 12, 5, 9, 0, 7, 0, 15, 7, 4, 14, 2, 13, 1, 10, 6, 12, 11, 9, 5, 3, 8, 4, 1, 14, 8, 13, 6, 2, 11, 15, 12, 9, 7, 3, 10, 5, 0, 15, 12, 8, 2, 4, 9, 1, 7, 5,
        11, 3, 14, 10, 0, 6, 13,
    ],
    [
        15, 1, 8, 14, 6, 11, 3, 4, 9, 7, 2, 13, 12, 0, 5, 10, 3, 13, 4, 7, 15, 2, 8, 14, 12, 0, 1, 10, 6, 9, 11, 5, 0, 14, 7, 11, 10, 4, 13, 1, 5, 8, 12, 6, 9, 3, 2, 15, 13, 8, 10, 1, 3, 15, 4, 2, 11,
        6, 7, 12, 0, 5, 14, 9,
    ],
    [
        10, 0, 9, 14, 6, 3, 15, 5, 1, 13, 12, 7, 11, 4, 2, 8, 13, 7, 0, 9, 3, 4, 6, 10, 2, 8, 5, 14, 12, 11, 15, 1, 13, 6, 4, 9, 8, 15, 3, 0, 11, 1, 2, 12, 5, 10, 14, 7, 1, 10, 13, 0, 6, 9, 8, 7, 4,
        15, 14, 3, 11, 5, 2, 12,
    ],
    [
        7, 13, 14, 3, 0, 6, 9, 10, 1, 2, 8, 5, 11, 12, 4, 15, 13, 8, 11, 5, 6, 15, 0, 3, 4, 7, 2, 12, 1, 10, 14, 9, 10, 6, 9, 0, 12, 11, 7, 13, 15, 1, 3, 14, 5, 2, 8, 4, 3, 15, 0, 6, 10, 1, 13, 8, 9,
        4, 5, 11, 12, 7, 2, 14,
    ],
    [
        2, 12, 4, 1, 7, 10, 11, 6, 8, 5, 3, 15, 13, 0, 14, 9, 14, 11, 2, 12, 4, 7, 13, 1, 5, 0, 15, 10, 3, 9, 8, 6, 4, 2, 1, 11, 10, 13, 7, 8, 15, 9, 12, 5, 6, 3, 0, 14, 11, 8, 12, 7, 1, 14, 2, 13, 6,
        15, 0, 9, 10, 4, 5, 3,
    ],
    [
        12, 1, 10, 15, 9, 2, 6, 8, 0, 13, 3, 4, 14, 7, 5, 11, 10, 15, 4, 2, 7, 12, 9, 5, 6, 1, 13, 14, 0, 11, 3, 8, 9, 14, 15, 5, 2, 8, 12, 3, 7, 0, 4, 10, 1, 13, 11, 6, 4, 3, 2, 12, 9, 5, 15, 10, 11,
        14, 1, 7, 6, 0, 8, 13,
    ],
    [
        4, 11, 2, 14, 15, 0, 8, 13, 3, 12, 9, 7, 5, 10, 6, 1, 13, 0, 11, 7, 4, 9, 1, 10, 14, 3, 5, 12, 2, 15, 8, 6, 1, 4, 11, 13, 12, 3, 7, 14, 10, 15, 6, 8, 0, 5, 9, 2, 6, 11, 13, 8, 1, 4, 10, 7, 9,
        5, 0, 15, 14, 2, 3, 12,
    ],
    [
        13, 2, 8, 4, 6, 15, 11, 1, 10, 9, 3, 14, 5, 0, 12, 7, 1, 15, 13, 8, 10, 3, 7, 4, 12, 5, 6, 11, 0, 14, 9, 2, 7, 11, 4, 1, 9, 12, 14, 2, 0, 6, 10, 13, 15, 3, 5, 8, 2, 1, 14, 7, 4, 10, 8, 13, 15,
        12, 9, 0, 3, 5, 6, 11,
    ],
];

/// Bits of an `n`-bit value picked by a table (1 the highest).
fn permute(v: u64, n: u32, table: &[u8]) -> u64 {
    table.iter().fold(0, |r, &t| r << 1 | v >> (n - t as u32) & 1)
}

fn des_schedule(key: &[u8; 8]) -> [u64; 16] {
    let k = permute(u64::from_be_bytes(*key), 64, &PC1);
    let (mut c, mut d) = ((k >> 28) as u32, k as u32 & 0xfff_ffff);
    core::array::from_fn(|i| {
        for _ in 0..SHIFTS[i] {
            c = (c << 1 | c >> 27) & 0xfff_ffff;
            d = (d << 1 | d >> 27) & 0xfff_ffff;
        }
        permute((c as u64) << 28 | d as u64, 56, &PC2)
    })
}

fn des_round(r: u32, k: u64) -> u32 {
    // The expansion: each S-box's six bits are four and their neighbours.
    let wide = (r as u64) << 1 | r as u64 >> 31 | (r as u64 & 1) << 33;
    let mut out = 0u32;
    for i in 0..8 {
        let six = (wide >> (28 - 4 * i) & 0x3f) ^ (k >> (42 - 6 * i) & 0x3f);
        let at = (six & 0x20 | (six & 1) << 4 | six >> 1 & 15) as usize;
        out = out << 4 | S[i][at] as u32;
    }
    permute(out as u64, 32, &P) as u32
}

fn des_block(b: u64, k: &[u64; 16], backwards: bool) -> u64 {
    let v = permute(b, 64, &IP);
    let (mut l, mut r) = ((v >> 32) as u32, v as u32);
    for i in 0..16 {
        let f = des_round(r, k[if backwards { 15 - i } else { i }]);
        (l, r) = (r, l ^ f);
    }
    permute((r as u64) << 32 | l as u64, 64, &FP)
}

fn des_blocks(b: &mut [u8], k: &[[u64; 16]], decrypt: bool) {
    let mut v = u64::from_be_bytes(b.try_into().unwrap());
    for i in 0..k.len() {
        // Encrypt, decrypt, encrypt; and the other way round.
        let key = &k[if decrypt { k.len() - 1 - i } else { i }];
        v = des_block(v, key, decrypt ^ (i % 2 == 1));
    }
    b.copy_from_slice(&v.to_be_bytes());
}

// ---- RC2 (RFC 2268) ----

const PI: [u8; 256] = [
    0xd9, 0x78, 0xf9, 0xc4, 0x19, 0xdd, 0xb5, 0xed, 0x28, 0xe9, 0xfd, 0x79, 0x4a, 0xa0, 0xd8, 0x9d, 0xc6, 0x7e, 0x37, 0x83, 0x2b, 0x76, 0x53, 0x8e, 0x62, 0x4c, 0x64, 0x88, 0x44, 0x8b, 0xfb, 0xa2,
    0x17, 0x9a, 0x59, 0xf5, 0x87, 0xb3, 0x4f, 0x13, 0x61, 0x45, 0x6d, 0x8d, 0x09, 0x81, 0x7d, 0x32, 0xbd, 0x8f, 0x40, 0xeb, 0x86, 0xb7, 0x7b, 0x0b, 0xf0, 0x95, 0x21, 0x22, 0x5c, 0x6b, 0x4e, 0x82,
    0x54, 0xd6, 0x65, 0x93, 0xce, 0x60, 0xb2, 0x1c, 0x73, 0x56, 0xc0, 0x14, 0xa7, 0x8c, 0xf1, 0xdc, 0x12, 0x75, 0xca, 0x1f, 0x3b, 0xbe, 0xe4, 0xd1, 0x42, 0x3d, 0xd4, 0x30, 0xa3, 0x3c, 0xb6, 0x26,
    0x6f, 0xbf, 0x0e, 0xda, 0x46, 0x69, 0x07, 0x57, 0x27, 0xf2, 0x1d, 0x9b, 0xbc, 0x94, 0x43, 0x03, 0xf8, 0x11, 0xc7, 0xf6, 0x90, 0xef, 0x3e, 0xe7, 0x06, 0xc3, 0xd5, 0x2f, 0xc8, 0x66, 0x1e, 0xd7,
    0x08, 0xe8, 0xea, 0xde, 0x80, 0x52, 0xee, 0xf7, 0x84, 0xaa, 0x72, 0xac, 0x35, 0x4d, 0x6a, 0x2a, 0x96, 0x1a, 0xd2, 0x71, 0x5a, 0x15, 0x49, 0x74, 0x4b, 0x9f, 0xd0, 0x5e, 0x04, 0x18, 0xa4, 0xec,
    0xc2, 0xe0, 0x41, 0x6e, 0x0f, 0x51, 0xcb, 0xcc, 0x24, 0x91, 0xaf, 0x50, 0xa1, 0xf4, 0x70, 0x39, 0x99, 0x7c, 0x3a, 0x85, 0x23, 0xb8, 0xb4, 0x7a, 0xfc, 0x02, 0x36, 0x5b, 0x25, 0x55, 0x97, 0x31,
    0x2d, 0x5d, 0xfa, 0x98, 0xe3, 0x8a, 0x92, 0xae, 0x05, 0xdf, 0x29, 0x10, 0x67, 0x6c, 0xba, 0xc9, 0xd3, 0x00, 0xe6, 0xcf, 0xe1, 0x9e, 0xa8, 0x2c, 0x63, 0x16, 0x01, 0x3f, 0x58, 0xe2, 0x89, 0xa9,
    0x0d, 0x38, 0x34, 0x1b, 0xab, 0x33, 0xff, 0xb0, 0xbb, 0x48, 0x0c, 0x5f, 0xb9, 0xb1, 0xcd, 0x2e, 0xc5, 0xf3, 0xdb, 0x47, 0xe5, 0xa5, 0x9c, 0x77, 0x0a, 0xa6, 0x20, 0x68, 0xfe, 0x7f, 0xc1, 0xad,
];

const RC2_SHIFTS: [u32; 4] = [1, 2, 3, 5];

fn rc2_load(b: &[u8]) -> [u16; 4] {
    core::array::from_fn(|i| u16::from_le_bytes([b[2 * i], b[2 * i + 1]]))
}

fn rc2_store(b: &mut [u8], r: [u16; 4]) {
    b.chunks_mut(2).zip(r).for_each(|(c, v)| c.copy_from_slice(&v.to_le_bytes()));
}

fn rc2_encrypt(k: &[u16; 64], b: &mut [u8]) {
    let mut r = rc2_load(b);
    for j in 0..16 {
        for i in 0..4 {
            let (a, b, c) = (r[(i + 3) % 4], r[(i + 2) % 4], r[(i + 1) % 4]);
            r[i] = r[i].wrapping_add(k[4 * j + i]).wrapping_add(a & b).wrapping_add(!a & c).rotate_left(RC2_SHIFTS[i]);
        }
        if j == 4 || j == 10 {
            for i in 0..4 {
                r[i] = r[i].wrapping_add(k[(r[(i + 3) % 4] & 63) as usize]);
            }
        }
    }
    rc2_store(b, r);
}

fn rc2_decrypt(k: &[u16; 64], b: &mut [u8]) {
    let mut r = rc2_load(b);
    for j in (0..16).rev() {
        if j == 4 || j == 10 {
            for i in (0..4).rev() {
                r[i] = r[i].wrapping_sub(k[(r[(i + 3) % 4] & 63) as usize]);
            }
        }
        for i in (0..4).rev() {
            let (a, b, c) = (r[(i + 3) % 4], r[(i + 2) % 4], r[(i + 1) % 4]);
            r[i] = r[i].rotate_right(RC2_SHIFTS[i]).wrapping_sub(k[4 * j + i]).wrapping_sub(a & b).wrapping_sub(!a & c);
        }
    }
    rc2_store(b, r);
}

// ---- RC4 ----

#[derive(Clone)]
pub struct Rc4 {
    s: [u8; 256],
    i: u8,
    j: u8,
}

impl Rc4 {
    pub fn new(key: &[u8]) -> Rc4 {
        let mut s: [u8; 256] = core::array::from_fn(|i| i as u8);
        let mut j = 0u8;
        for i in 0..256 {
            j = j.wrapping_add(s[i]).wrapping_add(key[i % key.len()]);
            s.swap(i, j as usize);
        }
        Rc4 { s, i: 0, j: 0 }
    }

    pub fn apply(&mut self, d: &mut [u8]) {
        for x in d {
            self.i = self.i.wrapping_add(1);
            self.j = self.j.wrapping_add(self.s[self.i as usize]);
            self.s.swap(self.i as usize, self.j as usize);
            *x ^= self.s[self.s[self.i as usize].wrapping_add(self.s[self.j as usize]) as usize];
        }
    }
}

// ---- Modes ----

#[derive(Clone, Copy, PartialEq)]
pub enum Mode {
    Cbc,
    Ecb,
    /// Cipher feedback of so many bytes.
    Cfb(usize),
}

/// Encrypt or decrypt whole blocks in `mode`, `iv` carried along.
pub fn run(c: &Cipher, mode: Mode, iv: &mut [u8], d: &mut [u8], decrypt: bool) {
    let n = c.block();
    let xor = |a: &mut [u8], b: &[u8]| a.iter_mut().zip(b).for_each(|(x, y)| *x ^= y);
    match mode {
        Mode::Ecb => d.chunks_exact_mut(n).for_each(|b| if decrypt { c.decrypt(b) } else { c.encrypt(b) }),
        Mode::Cbc if decrypt => d.chunks_exact_mut(n).for_each(|b| {
            let next = b.to_vec();
            c.decrypt(b);
            xor(b, iv);
            iv.copy_from_slice(&next);
        }),
        Mode::Cbc => d.chunks_exact_mut(n).for_each(|b| {
            xor(b, iv);
            c.encrypt(b);
            iv.copy_from_slice(b);
        }),
        Mode::Cfb(step) => d.chunks_mut(step).for_each(|b| {
            let mut pad = iv.to_vec();
            c.encrypt(&mut pad);
            let cipher = if decrypt { b.to_vec() } else { vec![] };
            xor(b, &pad);
            let k = b.len();
            iv.rotate_left(k);
            iv[n - k..].copy_from_slice(if decrypt { &cipher } else { b });
        }),
    }
}
