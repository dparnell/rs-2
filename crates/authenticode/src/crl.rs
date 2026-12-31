//! Lists of withdrawn certificates (X.509 CRLs): where a certificate says
//! its list is, and whether the certificates of a chain are on theirs.
//! Lists are signed by who made the certificates, so they may come from
//! anywhere; whoever has none that is good and current gets no answer.

use alloc::string::String;
use alloc::vec::Vec;

use crate::der::{self, read};
use crate::{Cert, signature_by};

/// A list: until when it holds, and the withdrawn serial numbers with the
/// time each was withdrawn.
pub struct List {
    issuer: Vec<u8>,
    from: u64,
    until: u64,
    withdrawn: Vec<(Vec<u8>, u64)>,
    tbs: Vec<u8>,
    algorithm: Vec<u8>,
    signature: Vec<u8>,
}

/// An extension that must be understood, and is not?
fn unknown(list: &der::Der) -> Option<bool> {
    for e in read(list.body)?.items() {
        if e.items().nth(1)?.tag == 1 && e.items().nth(1)?.body != [0] {
            return Some(true);
        }
    }
    Some(false)
}

impl List {
    /// None too for lists that say more than which certificates are
    /// withdrawn (of only some of them, changes to another list).
    pub fn parse(d: &[u8]) -> Option<List> {
        let mut top = read(d)?.expect(der::SEQUENCE)?.items();
        let (tbs, algorithm, signature) = (top.next()?, top.next()?, top.next()?.expect(der::BIT_STRING)?);
        let mut it = tbs.expect(der::SEQUENCE)?.items().peekable();
        it.next_if(|v| v.tag == der::INTEGER);
        it.next()?.expect(der::SEQUENCE)?;
        let issuer = it.next()?.expect(der::SEQUENCE)?.raw.to_vec();
        let from = der::time(&it.next()?)?;
        // (Without the time of the next list nobody can tell its age.)
        let until = der::time(&it.next()?)?;
        let mut withdrawn = Vec::new();
        if let Some(l) = it.next_if(|v| v.tag == der::SEQUENCE) {
            for e in l.items() {
                let mut e = e.items();
                let serial = e.next()?.expect(der::INTEGER)?.body.to_vec();
                let when = der::time(&e.next()?)?;
                if let Some(x) = e.next() {
                    // (The entry's extensions have no tag of their own.)
                    if x.items().any(|x| x.items().nth(1).is_some_and(|c| c.tag == 1 && c.body != [0])) {
                        return None;
                    }
                }
                withdrawn.push((serial, when));
            }
        }
        if let Some(x) = it.next()
            && (x.tag != 0xa0 || unknown(&x)?)
        {
            return None;
        }
        Some(List { issuer, from, until, withdrawn, tbs: tbs.raw.to_vec(), algorithm: algorithm.raw.to_vec(), signature: signature.body.get(1..)?.to_vec() })
    }

    /// Is it `issuer`'s, and good at `now`?
    fn good(&self, issuer: &Cert, now: u64) -> bool {
        const DAY: u64 = 864_000_000_000;
        // The key's usage, if it is said: bit 6, signing lists.
        let may = issuer.extension(&[0x55, 0x1d, 0x0f]).is_none_or(|e| read(&e.value).and_then(|b| b.body.get(1).copied()).is_some_and(|b| b & 2 != 0));
        may && self.issuer == issuer.subject && self.from <= now + DAY && now < self.until && signature_by(issuer, &self.algorithm, &self.tbs, &self.signature)
    }
}

/// The http addresses of the list a certificate would be on.
pub fn addresses(c: &Cert) -> Vec<String> {
    let mut v = Vec::new();
    let Some(points) = c.extension(&[0x55, 0x1d, 0x1f]).and_then(|e| read(&e.value)) else { return v };
    for p in points.items() {
        // (One list for some reasons only, or by someone else: not here.)
        if p.items().any(|x| x.tag != 0xa0) {
            continue;
        }
        for full in p.items().flat_map(|n| n.items()).filter(|n| n.tag == 0xa0) {
            for name in full.items().filter(|n| n.tag == 0x86) {
                if let Ok(s) = core::str::from_utf8(name.body)
                    && s.get(..7).is_some_and(|h| h.eq_ignore_ascii_case("http://"))
                    && s.bytes().all(|b| (33..127).contains(&b))
                {
                    v.push(String::from(s));
                }
            }
        }
    }
    v
}

/// Where lists come from.
pub trait Source {
    /// One kept from before.
    fn kept(&mut self, address: &str) -> Option<Vec<u8>>;
    /// The one that is there now (None too if that is not wanted).
    fn fetch(&mut self, address: &str) -> Option<Vec<u8>>;
    /// A good one that was fetched.
    fn keep(&mut self, address: &str, list: &[u8]);
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Status {
    Good,
    Withdrawn,
    /// No list to be had that is good and current.
    Unknown,
    /// A certificate that does not say where its list is.
    NoList,
}

/// Whether one of a chain's certificates (its first only: `leaf`) was
/// withdrawn; not the last one, which is trusted as it is. What was
/// signed before the certificate was withdrawn (`signed`: by a time
/// stamp) stays good.
pub fn check(chain: &[Cert], leaf: bool, signed: Option<u64>, now: u64, from: &mut dyn Source) -> Status {
    let mut status = Status::Good;
    for (c, issuer) in chain.iter().zip(chain.iter().skip(1)).take(if leaf { 1 } else { usize::MAX }) {
        let all = addresses(c);
        let good = |d: &[u8]| List::parse(d).filter(|l| l.good(issuer, now));
        let list = all.iter().find_map(|a| from.kept(a).and_then(|d| good(&d))).or_else(|| {
            all.iter().find_map(|a| {
                let d = from.fetch(a)?;
                let l = good(&d)?;
                from.keep(a, &d);
                Some(l)
            })
        });
        match list {
            Some(l) => {
                if l.withdrawn.iter().any(|(s, t)| *s == c.serial && signed.is_none_or(|w| w >= *t)) {
                    return Status::Withdrawn;
                }
            }
            None if all.is_empty() && status == Status::Good => status = Status::NoList,
            None => status = Status::Unknown,
        }
    }
    status
}
