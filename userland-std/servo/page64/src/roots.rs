//! Mozilla's root certificates as a PEM file for Servo, which wants the
//! system's certificates or a file. The webpki-roots crate has each root's
//! name and key only, which is all that counts in a root: here they are put
//! in version 1 certificates with no signature (nobody checks a root's).

use webpki_roots::TLS_SERVER_ROOTS;

fn der(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
    let n: usize = parts.iter().map(|p| p.len()).sum();
    let mut v = vec![tag];
    match n {
        0..0x80 => v.push(n as u8),
        0x80..0x100 => v.extend([0x81, n as u8]),
        _ => v.extend([0x82, (n >> 8) as u8, n as u8]),
    }
    parts.iter().for_each(|p| v.extend_from_slice(p));
    v
}

fn base64(data: &[u8]) -> String {
    const DIGITS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut s = String::new();
    for (i, c) in data.chunks(3).enumerate() {
        if i > 0 && i % 16 == 0 {
            s.push('\n');
        }
        let v = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for k in 0..4 {
            s.push(if k <= c.len() { DIGITS[(v >> (18 - 6 * k)) as usize & 63] as char } else { '=' });
        }
    }
    s
}

pub fn pem() -> String {
    // sha256WithRSAEncryption, for show.
    let algorithm = der(0x30, &[&[6, 9, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 1, 11], &[5, 0]]);
    let validity = der(0x30, &[&der(0x17, &[b"200101000000Z"]), &der(0x17, &[b"491231235959Z"])]);
    let mut s = String::new();
    // (One root may only vouch for names of its country. Version 1
    // certificates cannot say so: leave it out.)
    for root in TLS_SERVER_ROOTS.iter().filter(|r| r.name_constraints.is_none()) {
        let name = der(0x30, &[&root.subject]);
        let key = der(0x30, &[&root.subject_public_key_info]);
        let body = der(0x30, &[&[2, 1, 1], &algorithm, &name, &validity, &name, &key]);
        let certificate = der(0x30, &[&body, &algorithm, &[3, 1, 0]]);
        s += &format!("-----BEGIN CERTIFICATE-----\n{}\n-----END CERTIFICATE-----\n", base64(&certificate));
    }
    s
}
