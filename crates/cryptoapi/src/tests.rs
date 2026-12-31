//! Checked against OpenSSL's results (tests/vector.*: a throw-away key
//! made for these tests, its signatures of "hello world").

extern crate std;

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

use crate::cipher::{run, Cipher, Mode, Rc4};
use crate::rsa::Key;
use crate::sha2::{Sha256, Sha512};
use crate::{big, OID_SHA1, OID_SHA256, OID_SHA512};

fn hex(s: &str) -> Vec<u8> {
    (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap()).collect()
}

fn show(b: &[u8]) -> String {
    b.iter().map(|x| std::format!("{x:02x}")).collect()
}

fn sha256(d: &[u8]) -> Vec<u8> {
    let mut h = Sha256::new();
    d.chunks(7).for_each(|c| h.update(c));
    h.finish()
}

fn random() -> impl FnMut(&mut [u8]) {
    let mut x = 0x1234_5678_9abc_def1u64;
    move |b| {
        for v in b {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            *v = (x >> 32) as u8;
        }
    }
}

#[test]
fn hashes() {
    assert_eq!(show(&sha256(b"hello world")), "b94d27b9934d3e08a52e52d7da7dabfac484efe37a5380ee9088f7ace2efcde9");
    let mut h = Sha512::new_384();
    h.update(b"hello world");
    assert_eq!(show(&h.finish()), "fdbd8e75a67f29f701a4e040385e2e23986303ea10239211af907fcbb83578b3e417cb71ce646efd0819dd8c088de1bd");
    let mut h = Sha512::new();
    h.update(b"hello world");
    assert_eq!(
        show(&h.finish()),
        "309ecc489c12d6eb4cc40f50c902f2b4d0ed77ee511a7c7a9bcd3ca86d4cd86f989dd35bc5ff499670da34255b45b0cfd830e81f605dcf7dc5542e93ae9cd76f"
    );
    assert_eq!(show(&sha256(&[b'a'; 1000])), "41edece42d63e8d9bf515a9ba6932e1c20cbc9f5a5d134645adb5db1b9737ea3");
}

fn check(c: Cipher, mode: Mode, iv: &str, want: &str) {
    let mut d = b"data to encrypt, two blocks+".to_vec();
    if !matches!(mode, Mode::Cfb(_)) {
        let pad = c.block() - d.len() % c.block();
        d.resize(d.len() + pad, pad as u8);
    }
    let clear = d.clone();
    run(&c, mode, &mut hex(iv), &mut d, false);
    assert_eq!(show(&d), want);
    run(&c, mode, &mut hex(iv), &mut d, true);
    assert_eq!(d, clear);
}

#[test]
fn ciphers() {
    let k = hex("000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f");
    let (long, short) = ("00112233445566778899aabbccddeeff", "0011223344556677");
    check(Cipher::aes(&k), Mode::Cbc, long, "feb7ba8e3d28a0301483018a5992cf6e115fce17274de45aa12a60dbbcb800c1");
    check(Cipher::aes(&k[..24]), Mode::Cbc, long, "3fba86a6a3e25324148ccb11a1b66c0c6015c6227616e4cfb5ca280ce19507cc");
    check(Cipher::aes(&k[..16]), Mode::Cfb(1), long, "0d9e22a0f1392807afcb9ef2fec2e98a9fa96f7ae5a4c2d06263f7fa");
    check(Cipher::des(&k[..24]), Mode::Cbc, short, "c071b7ec9050b56a7b83a7144173755bb3e13e1e83583e545db7ac74d127c3c1");
    check(Cipher::des(&k[..8]), Mode::Cbc, short, "1766feb366242543231a533766e062b82b5673f6d04a8eaf40cd94644460195d");
    check(Cipher::rc2(&k[..16], 128), Mode::Cbc, short, "576d98db6f386099842793e050da7da0d7cf10443e9bd27497feaf79717a1ae0");
    check(Cipher::rc2(&k[..5], 40), Mode::Cbc, short, "ee30a0c46c3ee5916ca7546a6a37ad6bac679fa5511d10d21ebbbd6d6e60f66b");
    let mut d = b"data to encrypt, two blocks+".to_vec();
    Rc4::new(&k[..16]).apply(&mut d);
    assert_eq!(show(&d), "8dfd3498679676ec63b5f4b477ad5e63f305f630d2d52e81ecf5d6f2");
}

#[test]
fn numbers() {
    // (a * b + r) / b, for digits that make algorithm D correct itself.
    let mut r = random();
    for n in 1..200usize {
        let mut a = vec![0u8; n % 37 + 4];
        let mut b = vec![0u8; n % 23 + 4];
        r(&mut a);
        r(&mut b);
        if n % 3 == 0 {
            b[2..].fill(0xff);
            a.fill(0xff);
        }
        let (a, b) = (big::from_le(&a), big::from_le(&b));
        let (q, m) = big::divrem(&a, &b);
        assert!(big::cmp(&m, &b).is_lt());
        assert_eq!(big::add(&big::mul(&q, &b), &m), a);
    }
    assert_eq!(big::inverse(&[3], &[11]), Some(vec![4]));
    assert_eq!(big::inverse(&[4], &[12]), None);
    assert_eq!(big::power(&[5], &[117], &[19]), vec![1]);
}

#[test]
fn rsa_vectors() {
    let blob = include_bytes!("../tests/vector.blob");
    let (key, alg) = Key::from_blob(blob).unwrap();
    assert_eq!(key.to_blob(alg, true).unwrap(), blob);
    let (public, _) = Key::from_blob(&key.to_blob(alg, false).unwrap()).unwrap();
    assert!(!public.is_private());
    let sha512 = {
        let mut h = Sha512::new();
        h.update(b"hello world");
        h.finish()
    };
    for (oid, hash, sig) in [
        (OID_SHA1, rs2crypto::sha1(b"hello world").to_vec(), &include_bytes!("../tests/vector.sha1")[..]),
        (OID_SHA256, sha256(b"hello world"), &include_bytes!("../tests/vector.sha256")[..]),
        (OID_SHA512, sha512, &include_bytes!("../tests/vector.sha512")[..]),
    ] {
        let mut sig = sig.to_vec();
        sig.reverse();
        assert_eq!(key.sign(oid, &hash).unwrap(), sig);
        assert!(public.verify(oid, &hash, &sig));
        sig[5] ^= 1;
        assert!(!public.verify(oid, &hash, &sig));
    }
}

#[test]
fn rsa_new() {
    let mut r = random();
    let key = Key::generate(512, &mut r);
    let c = key.encrypt(b"secret", &mut r).unwrap();
    assert_eq!(key.decrypt(&c).unwrap(), b"secret");
    let c = key.encrypt_oaep(b"secret", &mut r).unwrap();
    assert_eq!(key.decrypt_oaep(&c).unwrap(), b"secret");
    let sig = key.sign(&[], &[7; 20]).unwrap();
    assert!(key.verify(&[], &[7; 20], &sig));
}

/// RFC 6979's signatures of "sample" (A.2.5, A.2.6).
#[test]
fn ecdsa_vectors() {
    use crate::ecdsa::{P256, P384};
    let h = |s: &str| -> alloc::vec::Vec<u8> { (0..s.len() / 2).map(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap()).collect() };
    let q = h("0460FED4BA255A9D31C961EB74C6356D68C049B8923B61FA6CE669622E60F29FB67903FE1008B8BC99A41AE9E95628BC64F2F1B20C2D7E9F5177A3C294D4462299");
    let mut d = crate::sha2::Sha256::new();
    d.update(b"sample");
    let d = d.finish();
    let r = h("EFD48B2AACB6A8FD1140DD9CD45E81D69D2C877B56AAF991C34D0EA84EAF3716");
    let s = h("F7CB1C942D657C41D436C7A1B6E29F65F3E900DBB9AFF4064DC4AB2F843ACDA8");
    assert!(P256.verify(&q, &d, &r, &s));
    for i in [0, 13, 31] {
        let (mut d2, mut r2, mut s2) = (d.to_vec(), r.clone(), s.clone());
        d2[i] ^= 1;
        r2[i] ^= 1;
        s2[i] ^= 1;
        assert!(!P256.verify(&q, &d2, &r, &s) && !P256.verify(&q, &d, &r2, &s) && !P256.verify(&q, &d, &r, &s2));
    }
    let mut q2 = q.clone();
    q2[40] ^= 1;
    assert!(!P256.verify(&q2, &d, &r, &s), "not on the curve");
    assert!(!P256.verify(&q, &d, &[0; 32], &s) && !P256.verify(&q, &d, &r, &[]) && !P384.verify(&q, &d, &r, &s));
}
