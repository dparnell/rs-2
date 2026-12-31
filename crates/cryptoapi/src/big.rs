//! Unsigned integers of any size: 32-bit digits, the lowest first,
//! without leading zeros.

use alloc::vec;
use alloc::vec::Vec;
use core::cmp::Ordering;

pub type Big = Vec<u32>;

pub fn trim(mut a: Big) -> Big {
    while a.last() == Some(&0) {
        a.pop();
    }
    a
}

/// From bytes, the lowest first (as CryptoAPI's blobs have them).
pub fn from_le(b: &[u8]) -> Big {
    trim(b.chunks(4).map(|c| c.iter().rev().fold(0u32, |v, &x| v << 8 | x as u32)).collect())
}

/// To `n` bytes, the lowest first.
pub fn to_le(a: &[u32], n: usize) -> Vec<u8> {
    let mut v: Vec<u8> = a.iter().flat_map(|d| d.to_le_bytes()).collect();
    v.resize(n, 0);
    v
}

pub fn cmp(a: &[u32], b: &[u32]) -> Ordering {
    a.len().cmp(&b.len()).then_with(|| a.iter().rev().cmp(b.iter().rev()))
}

pub fn bits(a: &[u32]) -> usize {
    a.last().map_or(0, |d| a.len() * 32 - d.leading_zeros() as usize)
}

pub fn bit(a: &[u32], i: usize) -> bool {
    a.get(i / 32).is_some_and(|d| d >> (i % 32) & 1 != 0)
}

pub fn add(a: &[u32], b: &[u32]) -> Big {
    let mut out = Vec::with_capacity(a.len().max(b.len()) + 1);
    let mut c = 0u64;
    for i in 0..a.len().max(b.len()) {
        c += *a.get(i).unwrap_or(&0) as u64 + *b.get(i).unwrap_or(&0) as u64;
        out.push(c as u32);
        c >>= 32;
    }
    out.push(c as u32);
    trim(out)
}

/// a - b (a >= b).
pub fn sub(a: &[u32], b: &[u32]) -> Big {
    let mut out = Vec::with_capacity(a.len());
    let mut borrow = 0i64;
    for i in 0..a.len() {
        let d = a[i] as i64 - *b.get(i).unwrap_or(&0) as i64 + borrow;
        out.push(d as u32);
        borrow = d >> 32;
    }
    trim(out)
}

pub fn mul(a: &[u32], b: &[u32]) -> Big {
    let mut out = vec![0u32; a.len() + b.len()];
    for (i, &x) in a.iter().enumerate() {
        let mut c = 0u64;
        for (j, &y) in b.iter().enumerate() {
            c += x as u64 * y as u64 + out[i + j] as u64;
            out[i + j] = c as u32;
            c >>= 32;
        }
        out[i + b.len()] = c as u32;
    }
    trim(out)
}

fn shl(a: &[u32], s: u32) -> Big {
    if s == 0 {
        let mut v = a.to_vec();
        v.push(0);
        return v;
    }
    let mut out = Vec::with_capacity(a.len() + 1);
    let mut c = 0;
    for &d in a {
        out.push(d << s | c);
        c = d >> (32 - s);
    }
    out.push(c);
    out
}

/// (a / b, a % b) (Knuth's algorithm D); b is not 0.
pub fn divrem(a: &[u32], b: &[u32]) -> (Big, Big) {
    if cmp(a, b) == Ordering::Less {
        return (Vec::new(), a.to_vec());
    }
    if b.len() == 1 {
        let (mut q, mut r) = (vec![0; a.len()], 0u64);
        for i in (0..a.len()).rev() {
            r = r << 32 | a[i] as u64;
            q[i] = (r / b[0] as u64) as u32;
            r %= b[0] as u64;
        }
        return (trim(q), trim(vec![r as u32]));
    }
    let s = b[b.len() - 1].leading_zeros();
    let mut v = shl(b, s);
    v.pop();
    let mut u = shl(a, s);
    let n = v.len();
    let m = u.len() - n;
    let mut q = vec![0u32; m];
    let (v1, v2) = (v[n - 1] as u64, v[n - 2] as u64);
    for j in (0..m).rev() {
        let top = (u[j + n] as u64) << 32 | u[j + n - 1] as u64;
        let (mut qh, mut rh) = (top / v1, top % v1);
        while qh >> 32 != 0 || qh * v2 > (rh << 32 | u[j + n - 2] as u64) {
            qh -= 1;
            rh += v1;
            if rh >> 32 != 0 {
                break;
            }
        }
        let (mut borrow, mut c) = (0i64, 0u64);
        for i in 0..n {
            c += qh * v[i] as u64;
            let d = u[i + j] as i64 - (c as u32) as i64 + borrow;
            u[i + j] = d as u32;
            borrow = d >> 32;
            c >>= 32;
        }
        let d = u[j + n] as i64 - c as i64 + borrow;
        u[j + n] = d as u32;
        if d < 0 {
            qh -= 1;
            let mut c = 0u64;
            for i in 0..n {
                c += u[i + j] as u64 + v[i] as u64;
                u[i + j] = c as u32;
                c >>= 32;
            }
            u[j + n] = u[j + n].wrapping_add(c as u32);
        }
        q[j] = qh as u32;
    }
    u.truncate(n);
    if s != 0 {
        for i in 0..n {
            u[i] = u[i] >> s | if i + 1 < n { u[i + 1] << (32 - s) } else { 0 };
        }
    }
    (trim(q), trim(u))
}

pub fn rem(a: &[u32], b: &[u32]) -> Big {
    divrem(a, b).1
}

/// The inverse of a modulo m, if there is one.
pub fn inverse(a: &[u32], m: &[u32]) -> Option<Big> {
    // The extended Euclidean algorithm, the coefficients kept modulo m.
    let (mut r0, mut r1) = (m.to_vec(), rem(a, m));
    let (mut t0, mut t1): (Big, Big) = (Vec::new(), vec![1]);
    while !r1.is_empty() {
        let (q, r) = divrem(&r0, &r1);
        let qt = rem(&mul(&q, &t1), m);
        let t = if cmp(&t0, &qt) != Ordering::Less { sub(&t0, &qt) } else { sub(&add(&t0, m), &qt) };
        (r0, r1) = (r1, r);
        (t0, t1) = (t1, t);
    }
    (r0 == [1]).then_some(t0)
}

/// a * b / 2^(32 n) mod m (Montgomery), all of n digits.
pub(crate) fn mont(a: &[u32], b: &[u32], m: &[u32], inv: u32) -> Vec<u32> {
    let n = m.len();
    let mut t = vec![0u32; n + 2];
    for i in 0..n {
        let mut c = 0u64;
        for j in 0..n {
            c += a[i] as u64 * b[j] as u64 + t[j] as u64;
            t[j] = c as u32;
            c >>= 32;
        }
        c += t[n] as u64;
        t[n] = c as u32;
        t[n + 1] = (c >> 32) as u32;
        let k = t[0].wrapping_mul(inv);
        let mut c = (k as u64 * m[0] as u64 + t[0] as u64) >> 32;
        for j in 1..n {
            c += k as u64 * m[j] as u64 + t[j] as u64;
            t[j - 1] = c as u32;
            c >>= 32;
        }
        c += t[n] as u64;
        t[n - 1] = c as u32;
        t[n] = t[n + 1] + (c >> 32) as u32;
        t[n + 1] = 0;
    }
    let over = t[n] != 0 || t[..n].iter().rev().cmp(m.iter().rev()) != Ordering::Less;
    if over {
        let mut borrow = 0i64;
        for j in 0..n {
            let d = t[j] as i64 - m[j] as i64 + borrow;
            t[j] = d as u32;
            borrow = d >> 32;
        }
    }
    t.truncate(n);
    t
}

/// -1/m mod 2^32 of an odd m (Newton's iteration): `mont`'s `inv`.
pub(crate) fn mont_inverse(m: u32) -> u32 {
    let mut inv = 1u32;
    for _ in 0..5 {
        inv = inv.wrapping_mul(2u32.wrapping_sub(m.wrapping_mul(inv)));
    }
    inv.wrapping_neg()
}

/// a^e mod m, m odd and more than 1.
pub fn power(a: &[u32], e: &[u32], m: &[u32]) -> Big {
    let n = m.len();
    let inv = mont_inverse(m[0]);
    let wide = |mut x: Big| {
        x.resize(n, 0);
        x
    };
    let mut r = vec![0u32; n];
    r.push(1);
    let one = wide(rem(&r, m));
    let mut shifted = vec![0u32; n];
    shifted.extend_from_slice(&rem(a, m));
    let base = wide(rem(&trim(shifted), m));
    // Four bits of the exponent at a time.
    let mut table = vec![one.clone(), base.clone()];
    for i in 2..16 {
        let next = mont(&table[i - 1], &base, m, inv);
        table.push(next);
    }
    let mut x = one;
    for d in (0..bits(e).div_ceil(4)).rev() {
        for _ in 0..4 {
            x = mont(&x, &x, m, inv);
        }
        let w = e.get(d / 8).map_or(0, |v| v >> (d % 8 * 4) & 15);
        x = mont(&x, &table[w as usize], m, inv);
    }
    let mut unit = vec![0u32; n];
    unit[0] = 1;
    trim(mont(&x, &unit, m, inv))
}
