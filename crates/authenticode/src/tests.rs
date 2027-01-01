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

/// Web servers' certificates, made with OpenSSL (the keys thrown away).
#[test]
fn web_chains() {
    macro_rules! cert {
        ($n:literal) => {
            Cert::parse(include_bytes!(concat!("../tests-data/web/", $n, ".cer"))).unwrap()
        };
    }
    let made = cert!("root");
    // As from a list of names and keys only.
    let inner = |d: &[u8]| der::read(d).unwrap().body.to_vec();
    let root = web::root(&inner(&made.subject), &inner(&made.key_info)).unwrap();
    assert!(root.subject == made.subject && root.key_info == made.key_info && root.self_signed());
    let roots = [root];
    let more = [cert!("int"), cert!("rsaint"), cert!("noca"), cert!("fakeint"), cert!("int2"), cert!("named")];
    let trust = |c: &Cert| web::chain(c, &more, &roots, NOW);
    let (v, t) = trust(&cert!("leaf"));
    assert_eq!((v.len(), t), (3, Trust::Ok));
    assert_eq!(trust(&cert!("leafrsa")).1, Trust::Ok, "RSA under ECDSA");
    assert_eq!(web::chain(&cert!("leaf"), &[], &roots, NOW).1, Trust::PartialChain, "no intermediate");
    assert_eq!(web::chain(&cert!("leaf"), &more, &[], NOW).1, Trust::PartialChain, "no root");
    assert_eq!(trust(&cert!("forged")).1, Trust::PartialChain, "signed by a server's certificate");
    assert_eq!(trust(&cert!("leaffake")).1, Trust::PartialChain, "an authority's name, another key");
    assert_ne!(trust(&cert!("fakeint")).1, Trust::Ok, "self-signed");
    assert_eq!(trust(&cert!("client")).1, Trust::WrongUsage);
    assert_eq!(trust(&cert!("old")).1, Trust::Expired);
    assert_eq!(trust(&cert!("sha1")).1, Trust::PartialChain, "SHA-1");
    assert_eq!(trust(&cert!("deep")).1, Trust::PartialChain, "deeper than pathLenConstraint");
    assert_eq!(trust(&cert!("leafnamed")).1, Trust::PartialChain, "nameConstraints");
    let c = cert!("leaf");
    for (n, good) in [
        ("example.test", true),
        ("EXAMPLE.test.", true),
        ("a.apps.example.test", true),
        ("10.1.2.3", true),
        ("www.example.test", false),
        ("a.b.apps.example.test", false),
        ("apps.example.test", false),
        (".apps.example.test", false),
        ("example.test.evil.test", false),
        ("evilexample.test", false),
        ("10.1.2.4", false),
        ("", false),
    ] {
        assert_eq!(web::is_for(&c, n), good, "{n}");
    }
    assert!(!web::is_for(&made, "Test web root"), "no alternative names");
}

/// Code signed with a certificate good to 2027, and RFC 3161 time stamps
/// (of 2026) of that signature and of another (made with OpenSSL).
#[test]
fn time_tokens() {
    let root = Cert::parse(include_bytes!("../tests-data/time/root.cer")).unwrap();
    let roots = [root];
    let code = Signed::parse(include_bytes!("../tests-data/time/code.p7")).unwrap();
    let with = |token: &[u8]| {
        let mut s = code.clone();
        s.signers[0].unsigned.push((TIME_TOKEN.to_vec(), alloc::vec![token.to_vec()]));
        s
    };
    let good = include_bytes!("../tests-data/time/good.tst");
    assert_eq!(trusted(&code, &roots, NOW).unwrap_err(), Trust::Expired);
    let v = trusted(&with(good), &roots, NOW).unwrap();
    assert!(v.time.is_some_and(|t| t < NOW && t > NOW - 5 * 366 * 864_000_000_000));
    // Another signature's; one by a clock nobody here trusts; a changed
    // time; none.
    assert_eq!(trusted(&with(include_bytes!("../tests-data/time/other.tst")), &roots, NOW).unwrap_err(), Trust::Expired);
    assert_eq!(trusted(&with(include_bytes!("../tests-data/time/stranger.tst")), &roots, NOW).unwrap_err(), Trust::Expired);
    let at = good.windows(6).position(|w| w[..2] == [0x18, 15] && w[2..] == *b"2026").unwrap();
    let mut bad = good.to_vec();
    bad[at + 5] = b'5';
    assert_eq!(trusted(&with(&bad), &roots, NOW).unwrap_err(), Trust::Expired);
    assert_eq!(trusted(&with(&good[..good.len() / 2]), &roots, NOW).unwrap_err(), Trust::Expired);
}

/// Lists made with OpenSSL by the root of crl/: one with nothing, one with
/// the certificate withdrawn in June 2026, one that has run out, and one
/// by another authority of the same name.
#[test]
fn withdrawn() {
    struct Net(Option<&'static [u8]>, Option<Vec<u8>>, u32);
    impl crl::Source for Net {
        fn kept(&mut self, _: &str) -> Option<Vec<u8>> {
            self.1.clone()
        }
        fn fetch(&mut self, a: &str) -> Option<Vec<u8>> {
            assert_eq!(a, "http://crl.test/a.crl");
            self.2 += 1;
            self.0.map(|d| d.to_vec())
        }
        fn keep(&mut self, _: &str, d: &[u8]) {
            self.1 = Some(d.to_vec());
        }
    }
    use crl::Status::*;
    let c = |d: &[u8]| Cert::parse(d).unwrap();
    let chain = [c(include_bytes!("../tests-data/crl/leaf.cer")), c(include_bytes!("../tests-data/crl/root.cer"))];
    assert_eq!(crl::addresses(&chain[0]), ["http://crl.test/a.crl"]);
    let day = |s: &str| der::time(&der::read(&der::wrap(0x17, s.as_bytes())).unwrap()).unwrap();
    let (may, july, now) = (day("260501000000Z"), day("260701000000Z"), day("261201000000Z"));
    let none: &[u8] = include_bytes!("../tests-data/crl/none.crl");
    let one: &[u8] = include_bytes!("../tests-data/crl/one.crl");
    let ask = |n: &mut Net, signed| crl::check(&chain, false, signed, now, n);
    // Fetched once, then kept.
    let mut n = Net(Some(none), None, 0);
    assert_eq!((ask(&mut n, None), ask(&mut n, None), n.2), (Good, Good, 1));
    // Withdrawn: but what was signed before stays good.
    for (signed, want) in [(None, Withdrawn), (Some(july), Withdrawn), (Some(may), Good)] {
        assert_eq!(ask(&mut Net(Some(one), None, 0), signed), want);
    }
    // No list, an old one, a stranger's, a damaged one: no answer, and
    // none of them kept.
    let mut bad = none.to_vec();
    let at = bad.len() - 9;
    bad[at] ^= 1;
    let bad: &'static [u8] = bad.leak();
    for l in [None, Some(&include_bytes!("../tests-data/crl/old.crl")[..]), Some(&include_bytes!("../tests-data/crl/stranger.crl")[..]), Some(bad), Some(&b"<html>"[..])] {
        let mut n = Net(l, None, 0);
        assert_eq!((ask(&mut n, None), n.1.is_none()), (Unknown, true));
    }
    // A kept one that is no good is fetched again.
    assert_eq!(ask(&mut Net(Some(one), Some(bad.to_vec()), 0), None), Withdrawn);
    // The root is on no list; one that names none.
    assert_eq!(crl::check(&chain[1..], false, None, now, &mut Net(None, None, 0)), Good);
    let code = Signed::parse(include_bytes!("../tests-data/time/code.p7")).unwrap().certs[0].clone();
    assert_eq!(crl::check(&[code, chain[1].clone()], false, None, now, &mut Net(None, None, 0)), NoList);
}

/// A certificate and a program signed with it, as WINTRUST checks them.
#[test]
fn signs_a_program() {
    let mut x = 0x1234_5678_9abc_def1u64;
    let mut random = |b: &mut [u8]| {
        for b in b {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            *b = x as u8;
        }
    };
    let key = Key::generate(1024, &mut random);
    let made = sign::certificate(&key, "rs2 test", &[0xff; 16], "270101000000Z", "470101000000Z").unwrap();
    let cert = Cert::parse(&made).unwrap();
    assert!(cert.self_signed() && cert.signed_by(&cert) && !cert.authority() && cert.allows(CODE_SIGNING) && !cert.allows(TIME_STAMPING));
    // The least of a PE32+ file: headers, and something after them.
    let mut pe = alloc::vec![0u8; 0x203];
    pe[..2].copy_from_slice(b"MZ");
    pe[60] = 0x40;
    pe[0x40..0x44].copy_from_slice(b"PE\0\0");
    pe[0x58..0x5a].copy_from_slice(&[0x0b, 2]);
    pe[0x202] = 7;
    let signed = sign::program(&pe, &key, &made).unwrap();
    assert!(sign::program(&signed, &key, &made).is_err());
    let check = |d: &[u8]| file::verify(&mut &d[..], &[cert.clone()], NOW).map(|_| ());
    assert_eq!(check(&signed), Ok(()));
    let mut bad = signed.clone();
    bad[0x202] = 8;
    assert_eq!(check(&bad), Err(Trust::BadDigest));
}

/// Answers and partial lists made by OpenSSL (tests-data/ocsp/make.sh).
#[test]
fn asked() {
    use alloc::{string::String, vec};
    use ocsp::Answer;
    macro_rules! f {
        ($n:literal) => {
            &include_bytes!(concat!("../tests-data/ocsp/", $n))[..]
        };
    }
    let c = |d: &[u8]| Cert::parse(d).unwrap();
    let (ca, one, two) = (c(f!("ca.cer")), c(f!("one.cer")), c(f!("two.cer")));
    let day = |s: &str| der::time(&der::read(&der::wrap(0x17, s.as_bytes())).unwrap()).unwrap();
    let now = day("280101000000Z");
    // The question is the one OpenSSL asks.
    assert_eq!(ocsp::servers(&one), ["http://ocsp.test"]);
    let a = ocsp::address("http://ocsp.test", &one, &ca).unwrap();
    let text = a.strip_prefix("http://ocsp.test/").unwrap().replace("%2B", "+").replace("%2F", "/").replace("%3D", "=");
    let digit = |c: u8| b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/".iter().position(|x| *x == c).unwrap_or(0) as u32;
    let mut d: Vec<u8> = text.as_bytes().chunks(4).flat_map(|c| (c.iter().fold(0, |v, &x| v << 6 | digit(x)) << 8).to_be_bytes()[..3].to_vec()).collect();
    d.truncate(d.len() - text.matches('=').count());
    assert_eq!(d, f!("one.req"));

    assert_eq!(ocsp::answer(f!("good.rsp"), &one, &ca, now), Some(Answer::Good));
    assert_eq!(ocsp::answer(f!("by-ca.rsp"), &one, &ca, now), Some(Answer::Good));
    assert!(matches!(ocsp::answer(f!("gone.rsp"), &two, &ca, now), Some(Answer::Withdrawn(_))));
    // About another certificate; signed by one that is not for this; out
    // of date; damaged; too early.
    assert_eq!(ocsp::answer(f!("good.rsp"), &two, &ca, now), None);
    assert_eq!(ocsp::answer(f!("gone.rsp"), &one, &ca, now), None);
    assert_eq!(ocsp::answer(f!("bad.rsp"), &one, &ca, now), None);
    assert_eq!(ocsp::answer(f!("old.rsp"), &one, &ca, now), None);
    assert_eq!(ocsp::answer(f!("good.rsp"), &one, &ca, day("260601000000Z")), None);
    for i in (0..f!("good.rsp").len()).step_by(7) {
        let mut bad = f!("good.rsp").to_vec();
        bad[i] ^= 0x10;
        // (Some bits are in nothing that is looked at; none turns it.)
        assert!(!matches!(ocsp::answer(&bad, &one, &ca, now), Some(Answer::Withdrawn(_))));
        assert_eq!(ocsp::answer(&bad, &two, &ca, now), None);
    }

    struct Net(Vec<(&'static str, &'static [u8])>, Option<&'static [u8]>, Vec<String>);
    impl crl::Source for Net {
        fn stapled(&mut self) -> Option<Vec<u8>> {
            self.1.map(|d| d.to_vec())
        }
        fn kept(&mut self, _: &str) -> Option<Vec<u8>> {
            None
        }
        fn fetch(&mut self, a: &str) -> Option<Vec<u8>> {
            self.2.push(a.into());
            self.0.iter().find(|x| a.starts_with(x.0)).map(|x| x.1.to_vec())
        }
        fn keep(&mut self, _: &str, _: &[u8]) {}
    }
    use crl::Status::*;
    let (o, l) = ("http://ocsp.test/", "http://crl.test/5.crl");
    let (one, two) = ([one, ca.clone()], [two, ca]);
    let run = |c: &[Cert; 2], n: Vec<(&'static str, &'static [u8])>, s| {
        let mut n = Net(n, s, Vec::new());
        (crl::check(c, false, None, now, &mut n), n.2.len())
    };
    // What came along is enough; else the server is asked, then the list.
    assert_eq!(run(&one, vec![], Some(f!("good.rsp"))), (Good, 0));
    assert_eq!(run(&two, vec![], Some(f!("gone.rsp"))), (Withdrawn, 0));
    assert_eq!(run(&two, vec![(o, f!("gone.rsp"))], Some(f!("good.rsp"))), (Withdrawn, 1));
    assert_eq!(run(&one, vec![(o, f!("good.rsp"))], None), (Good, 1));
    assert_eq!(run(&one, vec![(o, f!("bad.rsp")), (l, f!("list.crl"))], None), (Good, 2));
    assert_eq!(run(&two, vec![(l, f!("list.crl"))], None), (Withdrawn, 2));
    // A list about others says nothing.
    for d in [f!("other.crl"), f!("authorities.crl")] {
        assert_eq!(run(&one, vec![(l, d)], None), (Unknown, 2));
    }
    assert_eq!(run(&one, vec![], None), (Unknown, 2));
}
