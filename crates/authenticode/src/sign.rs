//! Signing: a certificate for a key of one's own, and a program signed with
//! it as `signtool` and `sbsign` do. For Secure Boot (docs/SECURE-BOOT.md).

use alloc::string::String;
use alloc::vec::Vec;

use crate::der::wrap;
use crate::{CODE_SIGNING, Cert, Hash, Key};

const INTEGER: u8 = 2;
const OCTETS: u8 = 4;
const OID: u8 = 6;
const UTF8: u8 = 12;
const UTC_TIME: u8 = 23;
const SEQUENCE: u8 = 0x30;
const SET: u8 = 0x31;

const SHA256: &[u8] = &[0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, 1];
const RSA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 1];
const RSA_SHA256: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 11];
const SIGNED_DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 7, 2];
const CONTENT_TYPE: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 9, 3];
const MESSAGE_DIGEST: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 9, 4];
/// SpcIndirectDataContent and SpcPeImageData.
const INDIRECT: &[u8] = &[0x2b, 6, 1, 4, 1, 0x82, 0x37, 2, 1, 4];
const PE_IMAGE: &[u8] = &[0x2b, 6, 1, 4, 1, 0x82, 0x37, 2, 1, 15];

fn seq(parts: &[&[u8]]) -> Vec<u8> {
    wrap(SEQUENCE, &parts.concat())
}

/// An AlgorithmIdentifier without parameters.
fn algorithm(oid: &[u8]) -> Vec<u8> {
    seq(&[&wrap(OID, oid), &[5, 0]])
}

/// A positive INTEGER, highest byte first.
fn integer(b: &[u8]) -> Vec<u8> {
    let b = &b[b.iter().take_while(|x| **x == 0).count().min(b.len() - 1)..];
    if b[0] & 0x80 != 0 { wrap(INTEGER, &[&[0], b].concat()) } else { wrap(INTEGER, b) }
}

/// A signature, highest byte first.
fn sign(key: &Key, hash: &[u8]) -> Option<Vec<u8>> {
    let mut s = key.sign(Hash::Sha256.prefix(), hash)?;
    s.reverse();
    Some(s)
}

/// A certificate (DER) that `key` signs for itself, to sign programs with.
/// It cannot sign other certificates. `from` and `to` are "YYMMDDhhmmssZ",
/// `serial` is random.
pub fn certificate(key: &Key, name: &str, serial: &[u8; 16], from: &str, to: &str) -> Option<Vec<u8>> {
    // The public numbers, out of a PUBLICKEYBLOB (lowest byte first).
    let blob = key.to_blob(0, false)?;
    let mut n = blob.get(20..)?.to_vec();
    n.reverse();
    let public = seq(&[&integer(&n), &integer(&key.e.to_be_bytes())]);
    let bits = |b: &[u8]| wrap(3, &[&[0], b].concat());
    let info = seq(&[&algorithm(RSA), &bits(&public)]);
    // CN=name
    let name = seq(&[&wrap(SET, &seq(&[&wrap(OID, &[0x55, 4, 3]), &wrap(UTF8, name.as_bytes())]))]);
    let extension = |oid: &[u8], critical: bool, v: &[u8]| {
        let c: &[u8] = if critical { &[1, 1, 0xff] } else { &[] };
        seq(&[&wrap(OID, oid), c, &wrap(OCTETS, v)])
    };
    let extensions = seq(&[
        // No authority; digital signatures; programs.
        &extension(&[0x55, 0x1d, 0x13], true, &seq(&[])),
        &extension(&[0x55, 0x1d, 0x0f], true, &[3, 2, 7, 0x80]),
        &extension(&[0x55, 0x1d, 0x25], false, &seq(&[&wrap(OID, CODE_SIGNING)])),
        &extension(&[0x55, 0x1d, 0x0e], false, &wrap(OCTETS, &rs2crypto::sha1(&public))),
    ]);
    let mut serial = *serial;
    serial[0] = serial[0] & 0x7f | 0x40;
    let valid = seq(&[&wrap(UTC_TIME, from.as_bytes()), &wrap(UTC_TIME, to.as_bytes())]);
    let tbs = seq(&[&[0xa0, 3, 2, 1, 2], &integer(&serial), &algorithm(RSA_SHA256), &name, &valid, &name, &info, &wrap(0xa3, &extensions)]);
    let sig = sign(key, &Hash::Sha256.digest(&tbs))?;
    Some(seq(&[&tbs, &algorithm(RSA_SHA256), &bits(&sig)]))
}

/// The PKCS #7 signature of a program whose Authenticode hash (SHA-256) is
/// `digest`.
fn signature(key: &Key, cert: &Cert, digest: &[u8]) -> Option<Vec<u8>> {
    let text: Vec<u8> = "<<<Obsolete>>>".encode_utf16().flat_map(u16::to_be_bytes).collect();
    let image = seq(&[&[3, 1, 0], &wrap(0xa0, &wrap(0xa2, &wrap(0x80, &text)))]);
    let content = [seq(&[&wrap(OID, PE_IMAGE), &image]), seq(&[&algorithm(SHA256), &wrap(OCTETS, digest)])].concat();
    let attribute = |oid: &[u8], v: &[u8]| seq(&[&wrap(OID, oid), &wrap(SET, v)]);
    let attributes = [attribute(CONTENT_TYPE, &wrap(OID, INDIRECT)), attribute(MESSAGE_DIGEST, &wrap(OCTETS, &Hash::Sha256.digest(&content)))].concat();
    // Signed as the SET it is, stored as [0].
    let sig = sign(key, &Hash::Sha256.digest(&wrap(SET, &attributes)))?;
    let signer = seq(&[
        &[INTEGER, 1, 1],
        &seq(&[&cert.issuer, &wrap(INTEGER, &cert.serial)]),
        &algorithm(SHA256),
        &wrap(0xa0, &attributes),
        &algorithm(RSA),
        &wrap(OCTETS, &sig),
    ]);
    let signed = seq(&[
        &[INTEGER, 1, 1],
        &wrap(SET, &algorithm(SHA256)),
        &seq(&[&wrap(OID, INDIRECT), &wrap(0xa0, &wrap(SEQUENCE, &content))]),
        &wrap(0xa0, &cert.raw),
        &wrap(SET, &signer),
    ]);
    Some(seq(&[&wrap(OID, SIGNED_DATA), &wrap(0xa0, &signed)]))
}

/// The program (a PE file without a signature) `data`, signed.
pub fn program(data: &[u8], key: &Key, cert: &[u8]) -> Result<Vec<u8>, String> {
    let cert = Cert::parse(cert).ok_or("not a certificate")?;
    let mut d = data.to_vec();
    d.resize(d.len().next_multiple_of(8), 0);
    let word = |d: &[u8], o: usize| d.get(o..o + 4).map(|b| u32::from_le_bytes(b.try_into().unwrap()) as usize);
    let pe = word(&d, 60).filter(|p| d.get(*p..p + 4) == Some(b"PE\0\0")).ok_or("not a PE file")?;
    let sum = pe + 24 + 64;
    let dir = match d.get(pe + 24..pe + 26) {
        Some([0x0b, 1]) => pe + 24 + 96 + 32,
        Some([0x0b, 2]) => pe + 24 + 112 + 32,
        _ => return Err("not a PE file".into()),
    };
    if word(&d, dir).ok_or("not a PE file")? != 0 {
        return Err("signed already".into());
    }
    let mut h = Hash::Sha256.start();
    for part in [&d[..sum], &d[sum + 4..dir], &d[dir + 8..]] {
        h.update(part);
    }
    let sig = signature(key, &cert, &h.finish()).ok_or("the key cannot sign")?;
    // WIN_CERTIFICATE { length, revision 2.0, type 2 (PKCS #7) }
    let (at, len) = (d.len(), (8 + sig.len()).next_multiple_of(8));
    d.extend((len as u32).to_le_bytes());
    d.extend([0, 2, 2, 0]);
    d.extend(&sig);
    d.resize(at + len, 0);
    d[dir..dir + 4].copy_from_slice(&(at as u32).to_le_bytes());
    d[dir + 4..dir + 8].copy_from_slice(&(len as u32).to_le_bytes());
    // The header's checksum: 16-bit words with the carry added, and the size.
    d[sum..sum + 4].fill(0);
    let s = d.chunks(2).fold(0u32, |s, w| {
        let s = s + u32::from(u16::from_le_bytes([w[0], *w.get(1).unwrap_or(&0)]));
        (s & 0xffff) + (s >> 16)
    });
    let s = s + d.len() as u32;
    d[sum..sum + 4].copy_from_slice(&s.to_le_bytes());
    Ok(d)
}
