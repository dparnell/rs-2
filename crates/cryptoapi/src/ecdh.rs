//! Key exchange (ECDH) over the NIST curves P-256 and P-384. Other than
//! `ecdsa`, which only looks at public numbers, this works with secret
//! ones: no branch and no address here depends on them. Points are added
//! with the formulas that hold for all points of such a curve (Renes,
//! Costello and Batina 2015, algorithm 4), so no case needs looking at.

use alloc::vec::Vec;

/// Numbers modulo p, lowest digit first, in Montgomery's form.
type El<const N: usize> = [u32; N];

pub struct Curve<const N: usize> {
    p: El<N>,
    /// The order of the group.
    n: El<N>,
    b: El<N>,
    g: (El<N>, El<N>),
    /// -1/p modulo 2^32, 2^(64 N) modulo p.
    inv: u32,
    r2: El<N>,
}

/// y² = x³ - 3x + b; here in hex as the standards write them.
pub static P256: Curve<8> = Curve::new(
    b"ffffffff00000001000000000000000000000000ffffffffffffffffffffffff",
    b"ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551",
    b"5ac635d8aa3a93e7b3ebbd55769886bc651d06b0cc53b0f63bce3c3e27d2604b",
    b"6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296",
    b"4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5",
);

pub static P384: Curve<12> = Curve::new(
    b"fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffeffffffff0000000000000000ffffffff",
    b"ffffffffffffffffffffffffffffffffffffffffffffffffc7634d81f4372ddf581a0db248b0a77aecec196accc52973",
    b"b3312fa7e23ee7e4988e056be3f82d19181d9c6efe8141120314088f5013875ac656398d8a2ed19d2a85c8edd3ec2aef",
    b"aa87ca22be8b05378eb1c71ef320ad746e1d3b628ba79b9859f741e082542a385502f25dbf55296c3a545e3872760ab7",
    b"3617de4a96262c6f5d9e98bf9292dc29f8f41dbd289a147ce9da3113b5f0b8c00a60b1ce1d7e819d7a431d7c90ea0e5f",
);

const fn hex<const N: usize>(s: &[u8]) -> El<N> {
    assert!(s.len() == N * 8);
    let mut v = [0u32; N];
    let mut i = 0;
    while i < s.len() {
        let c = s[i];
        let d = if c >= b'a' { c - b'a' + 10 } else { c - b'0' };
        let at = N - 1 - i / 8;
        v[at] = v[at] << 4 | d as u32;
        i += 1;
    }
    v
}

/// `v` if it is below `p`, else the difference; `high` is `v`'s digit more.
const fn reduce<const N: usize>(v: El<N>, high: u32, p: &El<N>) -> El<N> {
    let mut d = [0u32; N];
    let mut borrow = 0u64;
    let mut i = 0;
    while i < N {
        let t = (v[i] as u64).wrapping_sub(p[i] as u64).wrapping_sub(borrow);
        d[i] = t as u32;
        borrow = t >> 63;
        i += 1;
    }
    // All ones if it was below.
    let keep = (((high as u64).wrapping_sub(borrow)) >> 63) as u32;
    let keep = 0u32.wrapping_sub(keep);
    i = 0;
    while i < N {
        d[i] = v[i] & keep | d[i] & !keep;
        i += 1;
    }
    d
}

const fn sum<const N: usize>(a: &El<N>, b: &El<N>, p: &El<N>) -> El<N> {
    let mut v = [0u32; N];
    let mut c = 0u64;
    let mut i = 0;
    while i < N {
        c += a[i] as u64 + b[i] as u64;
        v[i] = c as u32;
        c >>= 32;
        i += 1;
    }
    reduce(v, c as u32, p)
}

#[derive(Clone, Copy)]
struct Point<const N: usize> {
    x: El<N>,
    y: El<N>,
    z: El<N>,
}

impl<const N: usize> Curve<N> {
    const fn new(p: &[u8], n: &[u8], b: &[u8], x: &[u8], y: &[u8]) -> Curve<N> {
        let p: El<N> = hex(p);
        // Newton: every round doubles the number of right bits.
        let mut inv = 1u32;
        let mut i = 0;
        while i < 5 {
            inv = inv.wrapping_mul(2u32.wrapping_sub(p[0].wrapping_mul(inv)));
            i += 1;
        }
        let mut r2 = [0u32; N];
        r2[0] = 1;
        i = 0;
        while i < 64 * N {
            r2 = sum(&r2, &r2, &p);
            i += 1;
        }
        Curve { p, n: hex(n), b: hex(b), g: (hex(x), hex(y)), inv: inv.wrapping_neg(), r2 }
    }

    fn mul(&self, a: &El<N>, b: &El<N>) -> El<N> {
        let mut t = [0u32; N];
        let (mut t1, mut t2);
        let mut high = 0u32;
        for &x in a {
            let mut c = 0u64;
            for j in 0..N {
                c += t[j] as u64 + x as u64 * b[j] as u64;
                t[j] = c as u32;
                c >>= 32;
            }
            c += high as u64;
            (t1, t2) = (c as u32, (c >> 32) as u32);
            let m = t[0].wrapping_mul(self.inv);
            let mut c = (t[0] as u64 + m as u64 * self.p[0] as u64) >> 32;
            for j in 1..N {
                c += t[j] as u64 + m as u64 * self.p[j] as u64;
                t[j - 1] = c as u32;
                c >>= 32;
            }
            c += t1 as u64;
            t[N - 1] = c as u32;
            high = t2 + (c >> 32) as u32;
        }
        reduce(t, high, &self.p)
    }

    fn add(&self, a: &El<N>, b: &El<N>) -> El<N> {
        sum(a, b, &self.p)
    }

    fn sub(&self, a: &El<N>, b: &El<N>) -> El<N> {
        let mut v = [0u32; N];
        let mut borrow = 0u64;
        for i in 0..N {
            let t = (a[i] as u64).wrapping_sub(b[i] as u64).wrapping_sub(borrow);
            v[i] = t as u32;
            borrow = t >> 63;
        }
        let m = 0u32.wrapping_sub(borrow as u32);
        let mut c = 0u64;
        for i in 0..N {
            c += v[i] as u64 + (self.p[i] & m) as u64;
            v[i] = c as u32;
            c >>= 32;
        }
        v
    }

    fn inside(&self, v: &El<N>) -> El<N> {
        self.mul(v, &self.r2)
    }

    fn outside(&self, v: &El<N>) -> El<N> {
        let mut one = [0u32; N];
        one[0] = 1;
        self.mul(v, &one)
    }

    /// 1/v, as v^(p-2) (p is no secret).
    fn inverse(&self, v: &El<N>) -> El<N> {
        let mut e = self.p;
        // (p's last digit is no less than 2.)
        e[0] -= 2;
        let mut one = [0u32; N];
        one[0] = 1;
        let mut r = self.inside(&one);
        for i in (0..32 * N).rev() {
            r = self.mul(&r, &r);
            if e[i / 32] >> (i % 32) & 1 != 0 {
                r = self.mul(&r, v);
            }
        }
        r
    }

    fn plus(&self, b: &El<N>, p: &Point<N>, q: &Point<N>) -> Point<N> {
        let (add, sub, mul) = (|a: &El<N>, b: &El<N>| self.add(a, b), |a: &El<N>, b: &El<N>| self.sub(a, b), |a: &El<N>, b: &El<N>| self.mul(a, b));
        let (xx, yy, zz) = (mul(&p.x, &q.x), mul(&p.y, &q.y), mul(&p.z, &q.z));
        let xy = sub(&mul(&add(&p.x, &p.y), &add(&q.x, &q.y)), &add(&xx, &yy));
        let yz = sub(&mul(&add(&p.y, &p.z), &add(&q.y, &q.z)), &add(&yy, &zz));
        let xz = sub(&mul(&add(&p.x, &p.z), &add(&q.x, &q.z)), &add(&xx, &zz));
        let t = sub(&xz, &mul(b, &zz));
        let t = add(&t, &add(&t, &t));
        let (m, s) = (sub(&yy, &t), add(&yy, &t));
        let z3 = add(&zz, &add(&zz, &zz));
        let u = sub(&sub(&mul(b, &xz), &z3), &xx);
        let u = add(&u, &add(&u, &u));
        let w = sub(&add(&xx, &add(&xx, &xx)), &z3);
        Point {
            x: sub(&mul(&xy, &s), &mul(&yz, &u)),
            y: add(&mul(&s, &m), &mul(&w, &u)),
            z: add(&mul(&yz, &m), &mul(&xy, &w)),
        }
    }

    /// k times (x, y), as coordinates outside.
    fn times(&self, k: &El<N>, x: &El<N>, y: &El<N>) -> (El<N>, El<N>) {
        let b = self.inside(&self.b);
        let mut one = [0u32; N];
        one[0] = 1;
        let one = self.inside(&one);
        let base = Point { x: self.inside(x), y: self.inside(y), z: one };
        let mut table = [Point { x: [0; N], y: one, z: [0; N] }; 16];
        for i in 1..16 {
            table[i] = self.plus(&b, &table[i - 1], &base);
        }
        let mut r = table[0];
        for i in (0..8 * N).rev() {
            for _ in 0..4 {
                r = self.plus(&b, &r, &r);
            }
            let d = k[i / 8] >> (4 * (i % 8)) & 15;
            // (All of the table is read.)
            let mut q = Point { x: [0; N], y: [0; N], z: [0; N] };
            for (j, t) in table.iter().enumerate() {
                let m = 0u32.wrapping_sub(((j as u32 ^ d).wrapping_sub(1)) >> 31);
                for l in 0..N {
                    q.x[l] |= t.x[l] & m;
                    q.y[l] |= t.y[l] & m;
                    q.z[l] |= t.z[l] & m;
                }
            }
            r = self.plus(&b, &r, &q);
        }
        let zi = self.inverse(&r.z);
        (self.outside(&self.mul(&r.x, &zi)), self.outside(&self.mul(&r.y, &zi)))
    }

    /// The number in `d`, highest byte first, if it is below `m`.
    fn number(d: &[u8], m: &El<N>) -> Option<El<N>> {
        let mut v = [0u32; N];
        for (i, c) in d.rchunks(4).enumerate() {
            v[i] = u32::from_be_bytes(c.try_into().ok()?);
        }
        let mut borrow = 0u64;
        for i in 0..N {
            borrow = (v[i] as u64).wrapping_sub(m[i] as u64).wrapping_sub(borrow) >> 63;
        }
        (borrow == 1).then_some(v)
    }

    fn bytes(v: &El<N>) -> impl Iterator<Item = u8> {
        v.iter().rev().flat_map(|d| d.to_be_bytes())
    }

    /// The length of a secret number.
    pub const fn size(&self) -> usize {
        4 * N
    }

    /// What is sent for the secret number `k` (4, x, y); None if that is
    /// no good: 0, or not below the group's order (take another).
    pub fn public(&self, k: &[u8]) -> Option<Vec<u8>> {
        let k = self.secret(k)?;
        let (x, y) = self.times(&k, &self.g.0, &self.g.1);
        Some(core::iter::once(4).chain(Self::bytes(&x)).chain(Self::bytes(&y)).collect())
    }

    fn secret(&self, k: &[u8]) -> Option<El<N>> {
        if k.len() != 4 * N {
            return None;
        }
        Self::number(k, &self.n).filter(|k| k.iter().fold(0, |v, d| v | d) != 0)
    }

    /// What both ends know afterwards: the x coordinate of `k` times what
    /// the peer sent. None if that is no point of the curve.
    pub fn shared(&self, k: &[u8], peer: &[u8]) -> Option<Vec<u8>> {
        if peer.len() != 1 + 8 * N || peer[0] != 4 {
            return None;
        }
        let k = self.secret(k)?;
        let (x, y) = (Self::number(&peer[1..1 + 4 * N], &self.p)?, Self::number(&peer[1 + 4 * N..], &self.p)?);
        let (a, c) = (self.inside(&x), self.inside(&y));
        let right = self.sub(&self.mul(&self.mul(&a, &a), &a), &self.add(&a, &self.add(&a, &a)));
        if self.mul(&c, &c) != self.add(&right, &self.inside(&self.b)) {
            return None;
        }
        Some(Self::bytes(&self.times(&k, &x, &y).0).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn h(s: &str) -> Vec<u8> {
        (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap()).collect()
    }

    /// RFC 5903, 8.1 and 8.2.
    #[test]
    fn rfc5903() {
        let (i, r) = (h("C88F01F510D9AC3F70A292DAA2316DE544E9AAB8AFE84049C62A9C57862D1433"), h("C6EF9C5D78AE012A011164ACB397CE2088685D8F06BF9BE0B283AB46476BEE53"));
        let (gi, gr) = (P256.public(&i).unwrap(), P256.public(&r).unwrap());
        assert_eq!(gi[1..], h("DAD0B65394221CF9B051E1FECA5787D098DFE637FC90B9EF945D0C37725811805271A0461CDB8252D61F1C456FA3E59AB1F45B33ACCF5F58389E0577B8990BB3"));
        assert_eq!(gr[1..], h("D12DFB5289C8D4F81208B70270398C342296970A0BCCB74C736FC7554494BF6356FBF3CA366CC23E8157854C13C58D6AAC23F046ADA30F8353E74F33039872AB"));
        let z = h("D6840F6B42F6EDAFD13116E0E12565202FEF8E9ECE7DCE03812464D04B9442DE");
        assert_eq!(P256.shared(&i, &gr).unwrap(), z);
        assert_eq!(P256.shared(&r, &gi).unwrap(), z);

        let i = h("099F3C7034D4A2C699884D73A375A67F7624EF7C6B3C0F160647B67414DCE655E35B538041E649EE3FAEF896783AB194");
        let r = h("41CB0779B4BDB85D47846725FBEC3C9430FAB46CC8DC5060855CC9BDA0AA2942E0308312916B8ED2960E4BD55A7448FC");
        let (gi, gr) = (P384.public(&i).unwrap(), P384.public(&r).unwrap());
        assert_eq!(gi[1..49], h("667842D7D180AC2CDE6F74F37551F55755C7645C20EF73E31634FE72B4C55EE6DE3AC808ACB4BDB4C88732AEE95F41AA"));
        let z = h("11187331C279962D93D604243FD592CB9D0A926F422E47187521287E7156C5C4D603135569B9E9D09CF5D4A270F59746");
        assert_eq!(P384.shared(&i, &gr).unwrap(), z);
        assert_eq!(P384.shared(&r, &gi).unwrap(), z);
    }

    /// Points off the curve and numbers out of range are refused.
    #[test]
    fn bad() {
        let k = [7u8; 32];
        let mut q = P256.public(&k).unwrap();
        q[64] ^= 1;
        assert!(P256.shared(&k, &q).is_none());
        assert!(P256.shared(&k, &[0]).is_none());
        assert!(P256.public(&[0; 32]).is_none());
        assert!(P256.public(&[0xff; 32]).is_none());
        // n - 1: the base point with the other y.
        let mut last = h("ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551");
        last[31] -= 1;
        let mut one = [0u8; 32];
        one[31] = 1;
        assert_eq!(P256.public(&last).unwrap()[..33], P256.public(&one).unwrap()[..33]);
    }

    /// Against the other code of this crate: u1 G + u2 Q of a signature is
    /// not at hand, but the public key must make no difference to it.
    #[test]
    fn many() {
        for n in 1..20u8 {
            let (a, b) = ([n; 48], [n ^ 0x55; 48]);
            let (pa, pb) = (P384.public(&a).unwrap(), P384.public(&b).unwrap());
            assert_eq!(P384.shared(&a, &pb), P384.shared(&b, &pa));
        }
    }
}
