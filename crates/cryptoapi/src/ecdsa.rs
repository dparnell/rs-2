//! ECDSA signatures checked over the NIST curves P-256 and P-384 (what web
//! servers' certificates are signed with). Checking only: everything here
//! is public, so nothing needs to take the same time.

use alloc::vec::Vec;
use core::cmp::Ordering;

use crate::big::{self, Big};

/// y² = x³ - 3x + b modulo p, a base point of order n.
pub struct Curve {
    pub bytes: usize,
    p: &'static str,
    n: &'static str,
    b: &'static str,
    g: (&'static str, &'static str),
}

pub static P256: Curve = Curve {
    bytes: 32,
    p: "ffffffff00000001000000000000000000000000ffffffffffffffffffffffff",
    n: "ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551",
    b: "5ac635d8aa3a93e7b3ebbd55769886bc651d06b0cc53b0f63bce3c3e27d2604b",
    g: ("6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296", "4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5"),
};

pub static P384: Curve = Curve {
    bytes: 48,
    p: "fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffeffffffff0000000000000000ffffffff",
    n: "ffffffffffffffffffffffffffffffffffffffffffffffffc7634d81f4372ddf581a0db248b0a77aecec196accc52973",
    b: "b3312fa7e23ee7e4988e056be3f82d19181d9c6efe8141120314088f5013875ac656398d8a2ed19d2a85c8edd3ec2aef",
    g: (
        "aa87ca22be8b05378eb1c71ef320ad746e1d3b628ba79b9859f741e082542a385502f25dbf55296c3a545e3872760ab7",
        "3617de4a96262c6f5d9e98bf9292dc29f8f41dbd289a147ce9da3113b5f0b8c00a60b1ce1d7e819d7a431d7c90ea0e5f",
    ),
};

fn hex(s: &str) -> Big {
    let digits: Vec<u32> = s.bytes().map(|c| (c as char).to_digit(16).unwrap_or(0)).collect();
    big::trim(digits.rchunks(8).map(|c| c.iter().fold(0, |v, d| v << 4 | d)).collect())
}

fn from_be(b: &[u8]) -> Big {
    let v: Vec<u8> = b.iter().rev().copied().collect();
    big::from_le(&v)
}

/// Numbers modulo p in Montgomery's form, all of the same length.
struct Field {
    p: Big,
    inv: u32,
    one: Vec<u32>,
    r2: Vec<u32>,
}

type El = Vec<u32>;

impl Field {
    fn new(p: Big) -> Field {
        let n = p.len();
        let mut r = alloc::vec![0; n];
        r.push(1);
        let mut rr = alloc::vec![0; 2 * n];
        rr.push(1);
        let wide = |mut v: Big| {
            v.resize(n, 0);
            v
        };
        Field { inv: big::mont_inverse(p[0]), one: wide(big::rem(&r, &p)), r2: wide(big::rem(&rr, &p)), p }
    }
    fn of(&self, mut v: Big) -> El {
        v.resize(self.p.len(), 0);
        self.mul(&v, &self.r2)
    }
    fn out(&self, v: &El) -> Big {
        let mut unit = alloc::vec![0; self.p.len()];
        unit[0] = 1;
        big::trim(self.mul(v, &unit))
    }
    fn mul(&self, a: &[u32], b: &[u32]) -> El {
        big::mont(a, b, &self.p, self.inv)
    }
    fn wide(&self, mut v: Big) -> El {
        v.resize(self.p.len(), 0);
        v
    }
    fn add(&self, a: &[u32], b: &[u32]) -> El {
        let s = big::add(a, b);
        self.wide(if big::cmp(&s, &self.p) == Ordering::Less { s } else { big::sub(&s, &self.p) })
    }
    fn sub(&self, a: &[u32], b: &[u32]) -> El {
        let (a, b) = (big::trim(a.to_vec()), big::trim(b.to_vec()));
        self.wide(if big::cmp(&a, &b) == Ordering::Less { big::sub(&big::add(&a, &self.p), &b) } else { big::sub(&a, &b) })
    }
}

/// A point in Jacobian coordinates (x/z², y/z³); z 0 is infinity.
#[derive(Clone)]
struct Point {
    x: El,
    y: El,
    z: El,
}

fn zero(a: &[u32]) -> bool {
    a.iter().all(|&d| d == 0)
}

impl Field {
    fn double(&self, a: &Point) -> Point {
        if zero(&a.z) || zero(&a.y) {
            return Point { z: alloc::vec![0; self.p.len()], ..a.clone() };
        }
        // (a = -3: dbl-2001-b)
        let delta = self.mul(&a.z, &a.z);
        let gamma = self.mul(&a.y, &a.y);
        let beta = self.mul(&a.x, &gamma);
        let m = self.mul(&self.sub(&a.x, &delta), &self.add(&a.x, &delta));
        let alpha = self.add(&self.add(&m, &m), &m);
        let b2 = self.add(&beta, &beta);
        let b4 = self.add(&b2, &b2);
        let x = self.sub(&self.mul(&alpha, &alpha), &self.add(&b4, &b4));
        let yz = self.add(&a.y, &a.z);
        let z = self.sub(&self.sub(&self.mul(&yz, &yz), &gamma), &delta);
        let g2 = self.mul(&gamma, &gamma);
        let g4 = self.add(&g2, &g2);
        let g8 = self.add(&g4, &g4);
        let y = self.sub(&self.mul(&alpha, &self.sub(&b4, &x)), &self.add(&g8, &g8));
        Point { x, y, z }
    }

    fn plus(&self, a: &Point, b: &Point) -> Point {
        if zero(&a.z) {
            return b.clone();
        }
        if zero(&b.z) {
            return a.clone();
        }
        let (az2, bz2) = (self.mul(&a.z, &a.z), self.mul(&b.z, &b.z));
        let (u1, u2) = (self.mul(&a.x, &bz2), self.mul(&b.x, &az2));
        let s1 = self.mul(&self.mul(&a.y, &b.z), &bz2);
        let s2 = self.mul(&self.mul(&b.y, &a.z), &az2);
        let (h, r) = (self.sub(&u2, &u1), self.sub(&s2, &s1));
        if zero(&h) {
            return if zero(&r) { self.double(a) } else { Point { z: alloc::vec![0; self.p.len()], ..a.clone() } };
        }
        let h2 = self.mul(&h, &h);
        let h3 = self.mul(&h2, &h);
        let v = self.mul(&u1, &h2);
        let x = self.sub(&self.sub(&self.mul(&r, &r), &h3), &self.add(&v, &v));
        let y = self.sub(&self.mul(&r, &self.sub(&v, &x)), &self.mul(&s1, &h3));
        let z = self.mul(&self.mul(&a.z, &b.z), &h);
        Point { x, y, z }
    }
}

impl Curve {
    /// Is (r, s) the signature of a hash by the key `q` (an uncompressed
    /// point: 4, x, y)? Numbers have their highest byte first.
    pub fn verify(&self, q: &[u8], digest: &[u8], r: &[u8], s: &[u8]) -> bool {
        if q.len() != 1 + 2 * self.bytes || q[0] != 4 {
            return false;
        }
        let (p, n) = (hex(self.p), hex(self.n));
        let (qx, qy) = (from_be(&q[1..1 + self.bytes]), from_be(&q[1 + self.bytes..]));
        let (r, s) = (from_be(r), from_be(s));
        let below = |v: &Big, m: &Big| big::cmp(v, m) == Ordering::Less;
        if r.is_empty() || s.is_empty() || !below(&r, &n) || !below(&s, &n) || !below(&qx, &p) || !below(&qy, &p) {
            return false;
        }
        let f = Field::new(p);
        let q = Point { x: f.of(qx), y: f.of(qy), z: f.one.clone() };
        // On the curve?
        let x3 = f.mul(&f.mul(&q.x, &q.x), &q.x);
        let three_x = f.add(&f.add(&q.x, &q.x), &q.x);
        if f.mul(&q.y, &q.y) != f.add(&f.sub(&x3, &three_x), &f.of(hex(self.b))) {
            return false;
        }
        // (As many bits of the hash as the order has: whole bytes here.)
        let e = big::rem(&from_be(&digest[..digest.len().min(self.bytes)]), &n);
        let Some(w) = big::inverse(&s, &n) else { return false };
        let (u1, u2) = (big::rem(&big::mul(&e, &w), &n), big::rem(&big::mul(&r, &w), &n));
        let g = Point { x: f.of(hex(self.g.0)), y: f.of(hex(self.g.1)), z: f.one.clone() };
        let both = f.plus(&g, &q);
        let mut a = Point { x: f.one.clone(), y: f.one.clone(), z: alloc::vec![0; f.p.len()] };
        for i in (0..big::bits(&u1).max(big::bits(&u2))).rev() {
            a = f.double(&a);
            match (big::bit(&u1, i), big::bit(&u2, i)) {
                (true, true) => a = f.plus(&a, &both),
                (true, false) => a = f.plus(&a, &g),
                (false, true) => a = f.plus(&a, &q),
                _ => {}
            }
        }
        if zero(&a.z) {
            return false;
        }
        let Some(zi) = big::inverse(&f.out(&a.z), &f.p) else { return false };
        let zi = f.of(zi);
        let x = f.out(&f.mul(&a.x, &f.mul(&zi, &zi)));
        big::rem(&x, &n) == r
    }
}
