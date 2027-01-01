//! Asking for the state of one certificate (OCSP, RFC 6960), where its
//! authority answers such questions: many certificates of web servers name
//! no list. Answers are signed by who made the certificate, or by whom
//! that one has named for it, so they too may come from anywhere.

use alloc::string::String;
use alloc::vec::Vec;

use crate::der::{self, Der, read};
use crate::{Cert, Hash, signature_by};

/// 1.3.6.1.5.5.7.1.1, .48.1, .48.1.1, .3.9
const ACCESS: &[u8] = &[0x2b, 6, 1, 5, 5, 7, 1, 1];
const OCSP: &[u8] = &[0x2b, 6, 1, 5, 5, 7, 0x30, 1];
const BASIC: &[u8] = &[0x2b, 6, 1, 5, 5, 7, 0x30, 1, 1];
const SIGNING: &[u8] = &[0x2b, 6, 1, 5, 5, 7, 3, 9];
const SHA1: &[u8] = &[0x2b, 0x0e, 3, 2, 0x1a];

const DAY: u64 = 864_000_000_000;

/// Who is asked about a certificate (http only, as with lists).
pub fn servers(c: &Cert) -> Vec<String> {
    let Some(all) = c.extension(ACCESS).and_then(|e| read(&e.value)) else { return Vec::new() };
    let one = |d: Der| {
        let mut i = d.items();
        let (how, place) = (i.next()?, i.next()?);
        (how.body == OCSP && place.tag == 0x86).then(|| super::crl::http(place.body)).flatten()
    };
    all.items().filter_map(one).collect()
}

/// The hashes of the issuer's name and key, and the serial number: how a
/// certificate is named here. (SHA-1 is what every server knows; it
/// protects nothing.)
fn id(c: &Cert, issuer: &Cert) -> Option<[Vec<u8>; 3]> {
    let key = read(&issuer.key_info)?.items().nth(1)?.expect(der::BIT_STRING)?.body.get(1..)?;
    Some([Hash::Sha1.digest(&issuer.subject), Hash::Sha1.digest(key), c.serial.clone()])
}

/// The address the answer about a certificate is at (RFC 6960, A.1: the
/// question in base 64 is a part of it, so an answer can be kept by it).
pub fn address(server: &str, c: &Cert, issuer: &Cert) -> Option<String> {
    let [name, key, serial] = id(c, issuer)?;
    let algorithm = der::wrap(der::SEQUENCE, &[&der::wrap(der::OID, SHA1)[..], &[5, 0]].concat());
    let id = [algorithm, der::wrap(der::OCTET_STRING, &name), der::wrap(der::OCTET_STRING, &key), der::wrap(der::INTEGER, &serial)].concat();
    // CertID, Request, requestList, TBSRequest, OCSPRequest
    let question = (0..5).fold(id, |d, _| der::wrap(der::SEQUENCE, &d));
    let mut s = String::from(server);
    if !s.ends_with('/') {
        s.push('/');
    }
    for c in question.chunks(3) {
        let v = c.iter().fold(0u32, |v, &b| v << 8 | b as u32) << (8 * (3 - c.len()));
        for i in 0..4 {
            match if i > c.len() { 64 } else { v >> (18 - 6 * i) & 63 } {
                62 => s.push_str("%2B"),
                63 => s.push_str("%2F"),
                64 => s.push_str("%3D"),
                n => s.push(b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789"[n as usize] as char),
            }
        }
    }
    Some(s)
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Answer {
    Good,
    /// Since when.
    Withdrawn(u64),
}

/// What a server's answer says about a certificate, if it is one that is
/// good and current.
pub fn answer(d: &[u8], c: &Cert, issuer: &Cert, now: u64) -> Option<Answer> {
    let mut top = read(d)?.expect(der::SEQUENCE)?.items();
    // ENUMERATED successful, [0] { SEQUENCE { type, OCTET STRING } }
    if top.next()?.body != [0] {
        return None;
    }
    let mut bytes = top.next()?.items().next()?.items();
    if bytes.next()?.body != BASIC {
        return None;
    }
    let mut basic = read(bytes.next()?.expect(der::OCTET_STRING)?.body)?.expect(der::SEQUENCE)?.items();
    let (data, algorithm, signature) = (basic.next()?.expect(der::SEQUENCE)?, basic.next()?, basic.next()?.expect(der::BIT_STRING)?.body.get(1..)?);
    let hash = Hash::of(read(algorithm.body)?.body)?;
    if matches!(hash, Hash::Md5 | Hash::Sha1) {
        return None;
    }
    let by = |k: &Cert| signature_by(k, algorithm.raw, data.raw, signature);
    if !by(issuer) {
        // Somebody the issuer has made a certificate for just this.
        let certs = basic.next().filter(|e| e.tag == 0xa0)?.items().next()?;
        let named = |k: &Cert| {
            let hash = Hash::of(read(&k.algorithm).and_then(|a| read(a.body)).map_or(&[], |o| o.body));
            k.issuer == issuer.subject && (k.not_before..=k.not_after).contains(&now) && k.extension(&[0x55, 0x1d, 0x25]).is_some_and(|e| read(&e.value).is_some_and(|s| s.items().any(|o| o.body == SIGNING)))
                && !matches!(hash, None | Some(Hash::Md5 | Hash::Sha1)) && k.signed_by(issuer)
        };
        if !certs.items().take(4).filter_map(|k| Cert::parse(k.raw)).any(|k| named(&k) && by(&k)) {
            return None;
        }
    }
    let want = id(c, issuer)?;
    // [0] version, who answers, when, the answers
    let mut data = data.items();
    while data.next()?.tag != 0x18 {}
    for one in data.next()?.expect(der::SEQUENCE)?.items() {
        let mut i = one.items();
        let (about, state, from, until) = (i.next()?, i.next()?, i.next()?, i.next());
        let mut about = about.items();
        let sha1 = read(about.next()?.body)?.body == SHA1;
        if !sha1 || !about.map(|e| e.body).eq(want.iter().map(|w| &w[..])) {
            continue;
        }
        // (Without the time of the next answer nobody can tell its age.)
        let until = der::time(&until.filter(|u| u.tag == 0xa0)?.items().next()?)?;
        if der::time(&from)? > now + DAY || now >= until {
            return None;
        }
        return match state.tag {
            0x80 => Some(Answer::Good),
            0xa1 => Some(Answer::Withdrawn(der::time(&state.items().next()?)?)),
            _ => None,
        };
    }
    None
}
