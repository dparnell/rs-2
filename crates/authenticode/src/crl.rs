//! Lists of withdrawn certificates (X.509 CRLs): where a certificate says
//! its list is, and whether the certificates of a chain are on theirs; or
//! what their authority says when it is asked (`ocsp`).
//! Lists are signed by who made the certificates, so they may come from
//! anywhere; whoever has none that is good and current gets no answer.

use alloc::string::String;
use alloc::vec::Vec;

use crate::der::{self, read};
use crate::{Cert, ocsp, signature_by};

/// A list: until when it holds, and the withdrawn serial numbers with the
/// time each was withdrawn.
pub struct List {
    issuer: Vec<u8>,
    from: u64,
    until: u64,
    withdrawn: Vec<(Vec<u8>, u64)>,
    part: Option<Part>,
    tbs: Vec<u8>,
    algorithm: Vec<u8>,
    signature: Vec<u8>,
}

/// Which certificates a list is about, if not all of its authority's (an
/// authority with many has many lists).
struct Part {
    /// Those that name one of these addresses; all, if there are none.
    addresses: Vec<String>,
    /// Only those that are no authorities, or only those that are.
    others: bool,
    authorities: bool,
}

const PART: &[u8] = &[0x55, 0x1d, 0x1c];

impl Part {
    /// None for lists of some reasons only, or of other authorities'.
    fn parse(d: &[u8]) -> Option<Part> {
        let mut p = Part { addresses: Vec::new(), others: false, authorities: false };
        for e in read(d)?.expect(der::SEQUENCE)?.items() {
            match e.tag {
                0xa0 => {
                    let full = e.items().next().filter(|f| f.tag == 0xa0)?;
                    p.addresses = full.items().filter(|n| n.tag == 0x86).filter_map(|n| http(n.body)).collect();
                    if p.addresses.is_empty() {
                        return None;
                    }
                }
                0x81 => p.others = e.body != [0],
                0x82 => p.authorities = e.body != [0],
                _ => return None,
            }
        }
        Some(p)
    }

    fn has(&self, c: &Cert) -> bool {
        let authority = c.extension(&[0x55, 0x1d, 0x13]).and_then(|e| read(&e.value)).and_then(|s| s.items().next()).is_some_and(|b| b.tag == 1 && b.body != [0]);
        let all = addresses(c);
        (self.addresses.is_empty() || self.addresses.iter().any(|a| all.contains(a))) && !(self.others && authority) && !(self.authorities && !authority)
    }
}

/// What a list's extensions say; None if one must be understood, and is
/// not.
fn part(list: &der::Der) -> Option<Option<Part>> {
    let mut part = None;
    for e in read(list.body)?.items() {
        let mut i = e.items();
        let (oid, mut value) = (i.next()?, i.next()?);
        let critical = value.tag == 1 && value.body != [0];
        if value.tag == 1 {
            value = i.next()?;
        }
        if oid.body == PART {
            part = Some(Part::parse(value.body)?);
        } else if critical {
            return None;
        }
    }
    Some(part)
}

impl List {
    /// None too for lists that say more than which certificates are
    /// withdrawn (changes to another list).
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
        let part = match it.next() {
            Some(x) => part(&x.expect(0xa0)?)?,
            None => None,
        };
        Some(List { issuer, from, until, withdrawn, part, tbs: tbs.raw.to_vec(), algorithm: algorithm.raw.to_vec(), signature: signature.body.get(1..)?.to_vec() })
    }

    /// Is it `issuer`'s, and good at `now`?
    fn good(&self, issuer: &Cert, now: u64) -> bool {
        const DAY: u64 = 864_000_000_000;
        // The key's usage, if it is said: bit 6, signing lists.
        let may = issuer.extension(&[0x55, 0x1d, 0x0f]).is_none_or(|e| read(&e.value).and_then(|b| b.body.get(1).copied()).is_some_and(|b| b & 2 != 0));
        may && self.issuer == issuer.subject && self.from <= now + DAY && now < self.until && signature_by(issuer, &self.algorithm, &self.tbs, &self.signature)
    }
}

/// An http address.
pub(crate) fn http(d: &[u8]) -> Option<String> {
    let s = core::str::from_utf8(d).ok()?;
    (s.get(..7)?.eq_ignore_ascii_case("http://") && s.bytes().all(|b| (33..127).contains(&b))).then(|| String::from(s))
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
                v.extend(http(name.body));
            }
        }
    }
    v
}

/// Where lists and answers come from (an answer by `ocsp::address`).
pub trait Source {
    /// An answer about the first certificate that came with it.
    fn stapled(&mut self) -> Option<Vec<u8>> {
        None
    }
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
    /// No list and no answer to be had that is good and current.
    Unknown,
    /// A certificate that does not say where its list is, nor who answers.
    NoList,
}

/// Whether one of a chain's certificates (its first only: `leaf`) was
/// withdrawn; not the last one, which is trusted as it is. What was
/// signed before the certificate was withdrawn (`signed`: by a time
/// stamp) stays good.
pub fn check(chain: &[Cert], leaf: bool, signed: Option<u64>, now: u64, from: &mut dyn Source) -> Status {
    let mut status = Status::Good;
    let gone = |t: u64| signed.is_none_or(|w| w >= t);
    for (i, (c, issuer)) in chain.iter().zip(chain.iter().skip(1)).take(if leaf { 1 } else { usize::MAX }).enumerate() {
        // An answer is short; lists may be long.
        let places: Vec<String> = ocsp::servers(c).iter().filter_map(|s| ocsp::address(s, c, issuer)).collect();
        let good = |d: &[u8]| ocsp::answer(d, c, issuer, now);
        let stapled = if i == 0 { from.stapled().and_then(|d| good(&d)) } else { None };
        match stapled.or_else(|| find(&places, from, &good)) {
            Some(ocsp::Answer::Withdrawn(t)) if gone(t) => return Status::Withdrawn,
            Some(_) => continue,
            None => {}
        }
        let all = addresses(c);
        let good = |d: &[u8]| List::parse(d).filter(|l| l.good(issuer, now) && l.part.as_ref().is_none_or(|p| p.has(c)));
        match find(&all, from, &good) {
            Some(l) => {
                if l.withdrawn.iter().any(|(s, t)| *s == c.serial && gone(*t)) {
                    return Status::Withdrawn;
                }
            }
            None if all.is_empty() && places.is_empty() && status == Status::Good => status = Status::NoList,
            None => status = Status::Unknown,
        }
    }
    status
}

/// A good one of those at some addresses, kept or fetched.
fn find<T>(all: &[String], from: &mut dyn Source, good: &dyn Fn(&[u8]) -> Option<T>) -> Option<T> {
    all.iter().find_map(|a| from.kept(a).and_then(|d| good(&d))).or_else(|| {
        all.iter().find_map(|a| {
            let d = from.fetch(a)?;
            let l = good(&d)?;
            from.keep(a, &d);
            Some(l)
        })
    })
}
