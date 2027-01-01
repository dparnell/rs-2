//! Against rustls' server with ring's cryptography: everything here is
//! checked by another implementation.

#![allow(deprecated)]

use std::sync::Arc;

use authenticode::{Cert, Trust as Found, web};
use rustls::crypto::{CryptoProvider, ring};
use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::server::{ServerConfig, ServerConnection};
use tlsclient::*;

/// 2026-06-01, as a FILETIME.
const NOW: u64 = 134_247_456_000_000_000;

fn file(n: &str) -> Vec<u8> {
    std::fs::read(format!("{}/tests/data/{n}", env!("CARGO_MANIFEST_DIR"))).unwrap()
}

fn random(d: &mut [u8]) -> bool {
    use rustls::crypto::SecureRandom;
    let p: &dyn SecureRandom = ring::default_provider().secure_random;
    p.fill(d).is_ok()
}

fn server(cert: &str, change: impl FnOnce(&mut CryptoProvider), version: &'static rustls::SupportedProtocolVersion) -> ServerConnection {
    let mut p = ring::default_provider();
    change(&mut p);
    let chain: Vec<_> = CertificateDer::pem_slice_iter(&file(&format!("{cert}.pem"))).map(|c| c.unwrap()).collect();
    let key = PrivateKeyDer::from_pem_slice(&file(&format!("{cert}.key"))).unwrap();
    let mut c = ServerConfig::builder_with_provider(Arc::new(p)).with_protocol_versions(&[version]).unwrap().with_no_client_auth().with_single_cert(chain, key).unwrap();
    c.alpn_protocols = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
    ServerConnection::new(Arc::new(c)).unwrap()
}

fn settings(host: &str) -> Settings {
    let name = host.to_string();
    let ca = CertificateDer::from_pem_slice(&file("ca.pem")).unwrap();
    let root = Cert::parse(&ca).unwrap();
    let trust = move |all: &[Vec<u8>], _: &[u8]| {
        let all: Vec<Cert> = all.iter().filter_map(|c| Cert::parse(c)).collect();
        let (_, t) = web::chain(&all[0], &all[1..], std::slice::from_ref(&root), NOW);
        match t {
            Found::Ok if web::is_for(&all[0], &name) => Ok(()),
            Found::Ok => Err(Refusal::WrongName(1)),
            Found::Expired => Err(Refusal::Expired(2)),
            _ => Err(Refusal::Unknown(3)),
        }
    };
    Settings { host: Some(host.into()), protocols: vec![b"http/1.1".to_vec()], tls12: true, tls13: true, random, trust: Box::new(trust) }
}

thread_local!(static GOT: std::cell::RefCell<Vec<u8>> = const { std::cell::RefCell::new(Vec::new()) });

/// Everything there is to send, both ways; what the server gets to `GOT`.
fn exchange(c: &mut Client, s: &mut ServerConnection) -> Result<(), Error> {
    loop {
        let out = std::mem::take(&mut c.output);
        let mut d = &out[..];
        while !d.is_empty() {
            s.read_tls(&mut d).unwrap();
            let _ = s.process_new_packets();
            GOT.with_borrow_mut(|g| _ = std::io::Read::read_to_end(&mut s.reader(), g));
        }
        let mut back = Vec::new();
        while s.wants_write() {
            s.write_tls(&mut back).unwrap();
        }
        if back.is_empty() && out.is_empty() {
            return Ok(());
        }
        let mut d = &back[..];
        while let Some(n) = record(d) {
            c.feed(&d[..n])?;
            d = &d[n..];
        }
        assert!(d.is_empty());
    }
}

fn talk(mut c: Client, mut s: ServerConnection) -> (Client, ServerConnection) {
    use std::io::Write;
    exchange(&mut c, &mut s).unwrap();
    assert!(!c.handshaking() && !s.is_handshaking());
    // More than a record each way, and nothing at all.
    let long: Vec<u8> = (0..50_000u32).map(|i| (i * 7 >> 3) as u8).collect();
    for d in [&b"hello"[..], &[], &long] {
        c.send(d).unwrap();
        exchange(&mut c, &mut s).unwrap();
        assert!(GOT.take() == d);
        s.writer().write_all(d).unwrap();
        exchange(&mut c, &mut s).unwrap();
        assert!(std::mem::take(&mut c.data) == d);
    }
    (c, s)
}

#[test]
fn every_suite_and_group() {
    for (i, suite) in ring::ALL_CIPHER_SUITES.iter().enumerate() {
        if format!("{:?}", suite.suite()).contains("CHACHA") {
            continue;
        }
        for (j, group) in ring::ALL_KX_GROUPS.iter().enumerate() {
            for cert in ["p256", "p384", "rsa"] {
                let name = format!("{:?}", suite.suite());
                let tls13 = name.starts_with("TLS13");
                if !tls13 && name.contains("ECDSA") == (cert == "rsa") {
                    continue;
                }
                let v = if tls13 { &rustls::version::TLS13 } else { &rustls::version::TLS12 };
                let s = server(cert, |p| (p.cipher_suites, p.kx_groups) = (vec![*suite], vec![*group]), v);
                let (c, s) = talk(Client::new(settings("test.example")).unwrap(), s);
                assert_eq!((c.suite(), c.group(), c.version()), (Some(suite.suite()), Some(group.name()), Some(v.version)), "{i} {j} {cert}");
                assert_eq!(c.protocol(), Some(&b"http/1.1"[..]));
                assert_eq!(c.certificates().len(), 1);
                assert_eq!(s.server_name(), Some("test.example"));
            }
        }
    }
}

#[test]
fn close_and_keys() {
    let (mut c, mut s) = talk(Client::new(settings("test.example")).unwrap(), server("p256", |_| (), &rustls::version::TLS13));
    // New keys, asked for by the server, both ways.
    s.refresh_traffic_keys().unwrap();
    (c, s) = talk(c, s);
    s.send_close_notify();
    exchange(&mut c, &mut s).unwrap();
    assert!(c.closed);
    c.close().unwrap();
    exchange(&mut c, &mut s).unwrap();
    assert!(s.process_new_packets().unwrap().peer_has_closed());
}

#[test]
fn refused() {
    let run = |host: &str, cert: &str| {
        let mut all = Vec::new();
        for v in [&rustls::version::TLS12, &rustls::version::TLS13] {
            let mut c = Client::new(settings(host)).unwrap();
            let mut s = server(cert, |_| (), v);
            all.push(exchange(&mut c, &mut s));
            // The server is told, and nothing more goes.
            if all[0].is_err() {
                assert!(!c.output.is_empty());
                assert!(c.send(b"x").is_err() && c.feed(&[]).is_err());
            }
        }
        assert_eq!(all[0], all[1]);
        all[0]
    };
    assert_eq!(run("test.example", "p256"), Ok(()));
    assert_eq!(run("a.wild.example", "p256"), Ok(()));
    assert_eq!(run("127.0.0.1", "p256"), Ok(()));
    assert_eq!(run("other.example", "p256"), Err(Error::Refused(1)));
    assert_eq!(run("a.b.wild.example", "p256"), Err(Error::Refused(1)));
    assert_eq!(run("127.0.0.2", "p256"), Err(Error::Refused(1)));
    assert_eq!(run("test.example", "old"), Err(Error::Refused(2)));
    assert_eq!(run("test.example", "stranger"), Err(Error::Refused(3)));
}

/// A server with somebody's certificate but not its key.
#[test]
fn stolen_certificate() {
    for v in [&rustls::version::TLS12, &rustls::version::TLS13] {
        #[derive(Debug)]
        struct Wrong(Arc<rustls::sign::CertifiedKey>);
        impl rustls::server::ResolvesServerCert for Wrong {
            fn resolve(&self, _: rustls::server::ClientHello<'_>) -> Option<Arc<rustls::sign::CertifiedKey>> {
                Some(self.0.clone())
            }
        }
        for (cert, key) in [("p256", "old"), ("rsa", "ca")] {
            let chain = vec![CertificateDer::from_pem_slice(&file(&format!("{cert}.pem"))).unwrap()];
            let key = ring::sign::any_supported_type(&PrivateKeyDer::from_pem_slice(&file(&format!("{key}.key"))).unwrap()).unwrap();
            let c = ServerConfig::builder_with_provider(Arc::new(ring::default_provider())).with_protocol_versions(&[v]).unwrap().with_no_client_auth();
            let c = c.with_cert_resolver(Arc::new(Wrong(Arc::new(rustls::sign::CertifiedKey::new(chain, key)))));
            let mut s = ServerConnection::new(Arc::new(c)).unwrap();
            assert_eq!(exchange(&mut Client::new(settings("test.example")).unwrap(), &mut s), Err(Error::Certificate));
        }
    }
}

/// A bit changed on the way is noticed, wherever it is.
#[test]
fn changed() {
    use std::io::Write;
    for v in [&rustls::version::TLS12, &rustls::version::TLS13] {
        let (mut c, mut s) = talk(Client::new(settings("test.example")).unwrap(), server("rsa", |_| (), v));
        s.writer().write_all(b"some data").unwrap();
        let mut d = Vec::new();
        s.write_tls(&mut d).unwrap();
        let n = d.len() - 3;
        d[n] ^= 4;
        assert_eq!(c.feed(&d), Err(Error::Decrypt));
        assert!(c.data.is_empty());
    }
}

/// The server wants TLS 1.3 only, and this must not use it.
#[test]
fn no_common_version() {
    let mut s = settings("test.example");
    s.tls13 = false;
    let mut c = Client::new(s).unwrap();
    assert!(matches!(exchange(&mut c, &mut server("p256", |_| (), &rustls::version::TLS13)), Err(Error::Alert(_))));
}
