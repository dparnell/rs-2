use super::*;
use alloc::string::ToString;

// Made with OpenSSL, the keys thrown away: a root, and "hello, signed
// world" signed by a certificate of its.
const ROOT: &[u8] = include_bytes!("../tests-data/root.cer");
const SIGNED: &[u8] = include_bytes!("../tests-data/signed.p7");

/// 2030-01-01 as a FILETIME.
const NOW: u64 = 135_379_296_000_000_000;

#[test]
fn der() {
    assert_eq!(der::oid_text(&[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 5]).to_string(), "1.2.840.113549.1.1.5");
    let t = |tag, s: &str| der::time(&der::read(&der::wrap(tag, s.as_bytes())).unwrap());
    assert_eq!(t(0x17, "700101000000Z"), Some(116_444_736_000_000_000));
    assert_eq!(t(0x18, "20300101000000Z"), Some(NOW));
    assert_eq!(t(0x17, "000229120000Z"), Some(125_962_992_000_000_000));
    assert_eq!(der::wrap(4, &[0; 300])[..4], [4, 0x82, 1, 44]);
}

#[test]
fn roots_sign_themselves() {
    for r in ROOTS.iter().copied().chain([ROOT]) {
        let c = Cert::parse(r).unwrap();
        assert!(c.self_signed() && c.signed_by(&c) && c.authority());
    }
}

#[test]
fn signed_data() {
    let root = Cert::parse(ROOT).unwrap();
    let s = Signed::parse(SIGNED).unwrap();
    assert_eq!(read(&s.content).unwrap().body, b"hello, signed world");
    let roots = [root];
    let v = trusted(&s, &roots, NOW).unwrap();
    assert_eq!((v.chain.len(), v.time), (2, None));
    // Not a trusted root, not yet valid, another content.
    assert_eq!(trusted(&s, &[], NOW).unwrap_err(), Trust::PartialChain);
    assert_eq!(trusted(&s, &roots, NOW / 2).unwrap_err(), Trust::Expired);
    let mut bad = s.clone();
    *bad.content.last_mut().unwrap() ^= 1;
    assert_eq!(trusted(&bad, &roots, NOW).unwrap_err(), Trust::BadSignature);
    let cert = bad.certs[0].clone();
    assert_eq!(chain(&cert, &[], &roots, NOW, Some(TIME_STAMPING)).1, Trust::WrongUsage);
}
