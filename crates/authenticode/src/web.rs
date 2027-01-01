//! Web servers' certificates: chains up to the roots browsers trust, by
//! RFC 5280's rules as far as such certificates need them, and the server's
//! name (RFC 6125). Stricter than `chain`, whose roots are Microsoft's own
//! and what the user installed: these roots vouch for the whole web, and
//! only for its servers.
//!
//! Not looked at: revocation (`crl` is for that), and the policies. Certificates whose issuers
//! are limited to some names (nameConstraints) are not trusted.

use alloc::vec::Vec;

use crate::der::{self, read};
use crate::{Cert, Hash, Trust};

/// 1.3.6.1.5.5.7.3.1
pub const SERVER_AUTH: &[u8] = &[0x2b, 6, 1, 5, 5, 7, 3, 1];

const KEY_USAGE: &[u8] = &[0x55, 0x1d, 15];
const ALT_NAME: &[u8] = &[0x55, 0x1d, 17];
const BASIC_CONSTRAINTS: &[u8] = &[0x55, 0x1d, 19];
const NAME_CONSTRAINTS: &[u8] = &[0x55, 0x1d, 30];
const POLICIES: &[u8] = &[0x55, 0x1d, 32];
const EXTENDED_USAGE: &[u8] = &[0x55, 0x1d, 37];

/// A root of a list that has only names and keys (webpki-roots: what is in
/// the Name's and the SubjectPublicKeyInfo's SEQUENCE): as a version 1
/// certificate without a signature, which nobody looks at in a root.
pub fn root(subject: &[u8], key: &[u8]) -> Option<Cert> {
    let algorithm = der::wrap(der::SEQUENCE, &[6, 9, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 11, 5, 0]);
    let validity = der::wrap(der::SEQUENCE, b"\x17\x0d200101000000Z\x17\x0d491231235959Z");
    let (name, key) = (der::wrap(der::SEQUENCE, subject), der::wrap(der::SEQUENCE, key));
    let body = [&[2, 1, 1][..], &algorithm, &name, &validity, &name, &key].concat();
    let tbs = der::wrap(der::SEQUENCE, &body);
    Cert::parse(&der::wrap(der::SEQUENCE, &[&tbs[..], &algorithm, &[3, 1, 0]].concat()))
}

/// Everything critical in it is something this looks at, and it is not
/// limited to names.
fn understood(c: &Cert) -> bool {
    c.extensions.iter().all(|e| e.oid != NAME_CONSTRAINTS && (!e.critical || [KEY_USAGE, ALT_NAME, BASIC_CONSTRAINTS, POLICIES, EXTENDED_USAGE].contains(&&e.oid[..])))
}

/// May an authority that is not a root sign a certificate with `below`
/// authorities between it and the server's?
fn issuer(c: &Cert, below: usize) -> bool {
    let Some(e) = c.extension(BASIC_CONSTRAINTS) else { return false };
    let Some(s) = read(&e.value) else { return false };
    let mut it = s.items();
    // cA, pathLenConstraint
    if !it.next().is_some_and(|b| b.tag == 1 && b.body.iter().any(|&x| x != 0)) {
        return false;
    }
    if let Some(n) = it.next()
        && !(n.tag == der::INTEGER && n.body.iter().fold(0usize, |v, &b| v.saturating_mul(256).saturating_add(b as usize)) >= below)
    {
        return false;
    }
    // keyCertSign (bit 5)
    let signs = match c.extension(KEY_USAGE) {
        Some(e) => read(&e.value).is_some_and(|b| b.tag == der::BIT_STRING && b.body.get(1).is_some_and(|v| v & 4 != 0)),
        None => true,
    };
    c.version == 2 && signs && understood(c)
}

/// Signed with a hash that still counts?
fn signed(c: &Cert, by: &Cert) -> bool {
    let hash = read(&c.algorithm).and_then(|a| read(a.body)).and_then(|o| Hash::of(o.body));
    matches!(hash, Some(Hash::Sha256 | Hash::Sha384 | Hash::Sha512)) && c.signed_by(by)
}

struct Search<'a> {
    more: &'a [Cert],
    roots: &'a [Cert],
    time: u64,
    /// Signatures left to look at (certificates sent by a server that
    /// wants this to take forever).
    left: u32,
    /// The best that was found wrong.
    wrong: Trust,
}

impl Search<'_> {
    fn up(&mut self, v: &mut Vec<Cert>) -> bool {
        let top = v[v.len() - 1].clone();
        if self.time < top.not_before || self.time > top.not_after {
            self.wrong = Trust::Expired;
            return false;
        }
        // (A server's own certificate that somebody trusts as it is.)
        if self.roots.contains(&top) {
            return true;
        }
        for (i, c) in self.roots.iter().chain(self.more).enumerate() {
            let is_root = i < self.roots.len();
            if c.subject != top.issuer || !is_root && (v.contains(c) || !issuer(c, v.len() - 1)) {
                continue;
            }
            if self.left == 0 {
                return false;
            }
            self.left -= 1;
            if !signed(&top, c) {
                continue;
            }
            if !is_root && !c.allows(SERVER_AUTH) {
                self.wrong = Trust::WrongUsage;
                continue;
            }
            v.push(c.clone());
            if is_root || v.len() < 8 && self.up(v) {
                return true;
            }
            v.pop();
        }
        false
    }
}

/// A server's certificate and those above it up to one of `roots`, with
/// the help of the certificates in `more`, and whether all is well.
pub fn chain(cert: &Cert, more: &[Cert], roots: &[Cert], time: u64) -> (Vec<Cert>, Trust) {
    let mut v = alloc::vec![cert.clone()];
    if !understood(cert) || !cert.allows(SERVER_AUTH) {
        return (v, Trust::WrongUsage);
    }
    let mut s = Search { more, roots, time, left: 64, wrong: Trust::PartialChain };
    let trust = if s.up(&mut v) { Trust::Ok } else { s.wrong };
    (v, trust)
}

/// Is the certificate one of the server `host` (a DNS name or an IPv4
/// address)? By its alternative names only: browsers stopped looking at
/// the common name.
pub fn is_for(cert: &Cert, host: &str) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host);
    let Some(names) = cert.extension(ALT_NAME).and_then(|e| read(&e.value)) else { return false };
    let parts: Vec<&str> = host.split('.').collect();
    let number = |p: &&str| if !p.is_empty() && p.len() <= 3 && p.bytes().all(|b| b.is_ascii_digit()) { p.parse::<u8>().ok() } else { None };
    if parts.last().is_some_and(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit())) {
        let ip: Option<Vec<u8>> = parts.iter().map(number).collect();
        return ip.is_some_and(|ip| ip.len() == 4 && names.items().any(|n| n.tag == 0x87 && n.body == ip));
    }
    if host.is_empty() || parts.iter().any(|p| p.is_empty()) {
        return false;
    }
    names.items().filter(|n| n.tag == 0x82).any(|n| match n.body.strip_prefix(b"*.") {
        // One label for the star, and it stands for no whole top level.
        Some(rest) => host.split_once('.').is_some_and(|(_, up)| rest.contains(&b'.') && up.as_bytes().eq_ignore_ascii_case(rest)),
        None => n.body.eq_ignore_ascii_case(host.as_bytes()),
    })
}
