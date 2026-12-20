//! The server's half of NTLMSSP (MS-NLMP, NTLMv2 only) and of the SPNEGO
//! that carries it.

use alloc::string::String;
use alloc::vec::Vec;

use smb::crypto::{hmac_md5, md4, md5, rc4};
use smb::ntlm::*;
use smb::wire::{slice, u16_at, u32_at, utf16, utf16_plain, Buf};

const NEGOTIATE_VERSION: u32 = 0x0200_0000;
const SIGNATURE: &[u8; 8] = b"NTLMSSP\0";
const OID_SPNEGO: &[u8] = &[0x06, 0x06, 0x2b, 0x06, 0x01, 0x05, 0x05, 0x02];
const OID_NTLMSSP: &[u8] = &[0x06, 0x0a, 0x2b, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x02, 0x02, 0x0a];

/// What an account file keeps of a password: its NT hash (MD4).
pub fn password_hash(password: &str) -> [u8; 16] {
    md4(&utf16(password))
}

fn der(tag: u8, parts: &[&[u8]]) -> Vec<u8> {
    let n: usize = parts.iter().map(|p| p.len()).sum();
    let mut v = alloc::vec![tag];
    match n {
        0..=0x7f => v.push(n as u8),
        0x80..=0xff => v.extend_from_slice(&[0x81, n as u8]),
        _ => v.extend_from_slice(&[0x82, (n >> 8) as u8, n as u8]),
    }
    parts.iter().for_each(|p| v.extend_from_slice(p));
    v
}

/// The security blob of the negotiate response: NTLMSSP is all there is.
pub fn offer() -> Vec<u8> {
    let mechs = der(0xa0, &[&der(0x30, &[OID_NTLMSSP])]);
    der(0x60, &[OID_SPNEGO, &der(0xa0, &[&der(0x30, &[&mechs])])])
}

/// The element at the start of `b`: tag, contents, the rest.
fn element(b: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, r) = b.split_first()?;
    let (&l, r) = r.split_first()?;
    let (n, r) = if l < 0x80 {
        (l as usize, r)
    } else {
        let k = (l & 0x7f) as usize;
        if k == 0 || k > 3 {
            return None;
        }
        (r.get(..k)?.iter().fold(0, |n, &b| n << 8 | b as usize), &r[k..])
    };
    Some((tag, r.get(..n)?, &r[n..]))
}

fn field(mut b: &[u8], want: u8) -> Option<&[u8]> {
    while let Some((tag, c, rest)) = element(b) {
        if tag == want {
            return Some(c);
        }
        b = rest;
    }
    None
}

/// A client's token taken apart.
#[derive(Default)]
struct Token<'a> {
    ntlm: &'a [u8],
    /// The DER of the mechanism list, which a MIC is over.
    mechs: Option<&'a [u8]>,
    mic: Option<&'a [u8]>,
    /// No SPNEGO around it.
    raw: bool,
}

fn token(b: &[u8]) -> Option<Token<'_>> {
    if b.starts_with(SIGNATURE) {
        return Some(Token { ntlm: b, raw: true, ..Default::default() });
    }
    let (tag, c, _) = element(b)?;
    let seq = match tag {
        // InitialContextToken: the OID, then NegTokenInit.
        0x60 => field(field(c, 0xa0)?, 0x30)?,
        0xa1 => field(c, 0x30)?,
        _ => return None,
    };
    let (mechs, mic) = match tag {
        0x60 => (field(seq, 0xa0), field(seq, 0xa3)),
        _ => (None, field(seq, 0xa3)),
    };
    let ntlm = field(seq, 0xa2).and_then(|t| field(t, 0x04)).unwrap_or(&[]);
    Some(Token { ntlm, mechs, mic: mic.and_then(|m| field(m, 0x04)), raw: false })
}

/// Who logged on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Identity {
    /// Empty: nobody (a null session).
    pub user: String,
    pub workstation: String,
    pub key: [u8; 16],
}

/// A logon under way.
pub struct Logon {
    challenge: [u8; 8],
    /// NEGOTIATE and CHALLENGE, which the message integrity code covers.
    first: Vec<u8>,
    second: Vec<u8>,
    mechs: Vec<u8>,
    flags: u32,
}

/// What the server knows of itself and of now.
pub struct Us<'a> {
    pub name: &'a str,
    pub domain: &'a str,
    pub now: u64,
    pub challenge: [u8; 8],
}

impl Logon {
    /// The client's first token: the answer to send
    /// (MORE_PROCESSING_REQUIRED), and the state to keep.
    pub fn start(blob: &[u8], us: &Us) -> Option<(Logon, Vec<u8>)> {
        let t = token(blob)?;
        if !t.ntlm.starts_with(SIGNATURE) {
            // Another mechanism first (Kerberos): ask for NTLMSSP.
            let answer = der(0xa1, &[&der(0x30, &[&der(0xa0, &[&[0x0a, 1, 1]]), &der(0xa1, &[OID_NTLMSSP])])]);
            let l = Logon { challenge: us.challenge, first: Vec::new(), second: Vec::new(), mechs: t.mechs.unwrap_or(&[]).to_vec(), flags: 0 };
            return Some((l, answer));
        }
        let mut l = Logon { challenge: us.challenge, first: Vec::new(), second: Vec::new(), mechs: t.mechs.unwrap_or(&[]).to_vec(), flags: 0 };
        let a = l.challenge(&t, us)?;
        Some((l, a))
    }

    fn challenge(&mut self, t: &Token, us: &Us) -> Option<Vec<u8>> {
        if !t.ntlm.starts_with(SIGNATURE) || u32_at(t.ntlm, 8) != 1 {
            return None;
        }
        let asked = u32_at(t.ntlm, 12);
        // SEAL (0x20) for clients that will encrypt: SMB does it itself, but
        // they want to see it here.
        let keep = 0x20 | NEGOTIATE_VERSION | NEGOTIATE_SIGN | NEGOTIATE_ALWAYS_SIGN | NEGOTIATE_EXTENDED_SESSIONSECURITY | NEGOTIATE_128 | NEGOTIATE_56 | NEGOTIATE_KEY_EXCH;
        self.flags = asked & keep | NEGOTIATE_UNICODE | NEGOTIATE_NTLM | NEGOTIATE_TARGET_INFO | REQUEST_TARGET | 0x0002_0000;
        let name = utf16(&smb::wire::upper(us.name));
        let domain = utf16(&smb::wire::upper(us.domain));
        let dns = utf16(&us.name.to_ascii_lowercase());
        let mut ti = Buf::new();
        for (id, v) in [(2u16, &domain[..]), (1, &name[..]), (4, &[][..]), (3, &dns[..]), (7, &us.now.to_le_bytes()[..]), (0, &[][..])] {
            ti.u16(id).u16(v.len() as u16).bytes(v);
        }
        let mut m = Buf::new();
        let target = 56u32;
        m.bytes(SIGNATURE).u32(2).u16(name.len() as u16).u16(name.len() as u16).u32(target).u32(self.flags);
        m.bytes(&self.challenge).u64(0);
        m.u16(ti.len() as u16).u16(ti.len() as u16).u32(target + name.len() as u32);
        // Version 6.1, NTLM revision 15.
        m.bytes(&[6, 1, 0, 0, 0, 0, 0, 15]).bytes(&name).bytes(&ti.0);
        self.first = t.ntlm.to_vec();
        self.second = m.0;
        if t.raw {
            return Some(self.second.clone());
        }
        let state = der(0xa0, &[&[0x0a, 1, 1]]);
        let mech = der(0xa1, &[OID_NTLMSSP]);
        Some(der(0xa1, &[&der(0x30, &[&state, &mech, &der(0xa2, &[&der(0x04, &[&self.second])])])]))
    }

    /// A further token. `hash` gives a user's password hash. Ok(Err(..)):
    /// another answer to send first; Ok(Ok(..)): who it is, and the last
    /// answer. None: refused.
    pub fn next(&mut self, blob: &[u8], us: &Us, hash: impl Fn(&str) -> Option<[u8; 16]>) -> Option<Result<(Identity, Vec<u8>), Vec<u8>>> {
        let t = token(blob)?;
        if self.second.is_empty() {
            return self.challenge(&t, us).map(Err);
        }
        let m = t.ntlm;
        if !m.starts_with(SIGNATURE) || u32_at(m, 8) != 3 || m.len() < 64 {
            return None;
        }
        let at = |o: usize| slice(m, u32_at(m, o + 4) as usize, u16_at(m, o) as usize);
        let (lm, nt, domain, user, station, sealed) = (at(12), at(20), at(28), at(36), at(44), at(52));
        let flags = u32_at(m, 60);
        let text = |b: &[u8]| if flags & NEGOTIATE_UNICODE != 0 { smb::wire::from_utf16(b) } else { smb::wire::from_oem(b) };
        let done = |key: [u8; 16]| {
            if t.raw {
                return Vec::new();
            }
            let state = der(0xa0, &[&[0x0a, 1, 0]]);
            let mut parts = state;
            if t.mic.is_some() {
                parts.extend_from_slice(&der(0xa3, &[&der(0x04, &[&sign(&key, &self.mechs, false, flags)])]));
            }
            der(0xa1, &[&der(0x30, &[&parts])])
        };
        if user.is_empty() && nt.is_empty() && lm.len() <= 1 {
            let key = [0; 16];
            return Some(Ok((Identity { user: String::new(), workstation: text(station), key }, done(key))));
        }
        // NTLMv2 only: 16 bytes of proof, then at least the fixed part of
        // what the client signed.
        if nt.len() < 16 + 28 {
            return None;
        }
        let user_name = text(user);
        // An unknown user takes the same path with a key nobody has.
        let known = hash(&user_name);
        let stored = known.unwrap_or(md5(&self.challenge));
        let wide = |b: &[u8]| if flags & NEGOTIATE_UNICODE != 0 { b.to_vec() } else { utf16(&smb::wire::from_oem(b)) };
        let upper: Vec<u8> = {
            let units: Vec<u16> = wide(user).chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
            utf16_plain(&String::from_utf16_lossy(&units).to_uppercase())
        };
        let key = hmac_md5(&stored, &[&upper, &wide(domain)]);
        let proof = hmac_md5(&key, &[&self.challenge, &nt[16..]]);
        if !same(&proof, &nt[..16]) || known.is_none() {
            return None;
        }
        let mut session = hmac_md5(&key, &[&proof]);
        if flags & NEGOTIATE_KEY_EXCH != 0 {
            let mut k: [u8; 16] = sealed.try_into().ok()?;
            rc4(&session, &mut k);
            session = k;
        }
        // The client's message integrity code, when it says there is one
        // (MsvAvFlags bit 1): nobody changed the negotiation.
        if target_flags(&nt[44..]) & 2 != 0 {
            // After the version field, which macOS leaves out when it was
            // not negotiated: then its first text starts 16 bytes after
            // the flags.
            let texts = [12, 20, 28, 36, 44, 52].iter().filter(|&&o| u16_at(m, o) != 0).map(|&o| u32_at(m, o + 4)).min()?;
            let o = if flags & NEGOTIATE_VERSION == 0 && texts < 88 { 64 } else { 72 };
            let mut z = m.to_vec();
            let mic: [u8; 16] = m.get(o..o + 16)?.try_into().ok()?;
            z[o..o + 16].fill(0);
            if !same(&hmac_md5(&session, &[&self.first, &self.second, &z]), &mic) {
                return None;
            }
        }
        if let Some(mic) = t.mic {
            if !same(&sign(&session, &self.mechs, true, flags), mic) {
                return None;
            }
        }
        Some(Ok((Identity { user: user_name, workstation: text(station), key: session }, done(session))))
    }
}

/// The user an AUTHENTICATE names (for messages, and for guests).
pub fn user_in(blob: &[u8]) -> String {
    let Some(t) = token(blob) else { return String::new() };
    let b = slice(t.ntlm, u32_at(t.ntlm, 40) as usize, u16_at(t.ntlm, 36) as usize);
    if u32_at(t.ntlm, 60) & NEGOTIATE_UNICODE != 0 { smb::wire::from_utf16(b) } else { smb::wire::from_oem(b) }
}

fn same(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0, |d, (x, y)| d | (x ^ y)) == 0
}

/// MsvAvFlags in a client's target information.
fn target_flags(mut b: &[u8]) -> u32 {
    while b.len() >= 4 {
        let (id, n) = (u16_at(b, 0), u16_at(b, 2) as usize);
        match id {
            0 => break,
            6 => return u32_at(b, 4),
            _ => b = b.get(4 + n..).unwrap_or(&[]),
        }
    }
    0
}

/// NTLM's signature number 0 over `data` (MS-NLMP 3.4.4.2).
fn sign(key: &[u8; 16], data: &[u8], client: bool, flags: u32) -> [u8; 16] {
    let magic = |what: &str| alloc::format!("session key to {} {what} key magic constant\0", if client { "client-to-server" } else { "server-to-client" });
    let derive = |k: &[u8], what: &str| {
        let mut v = k.to_vec();
        v.extend_from_slice(magic(what).as_bytes());
        md5(&v)
    };
    let seal_key = if flags & NEGOTIATE_128 != 0 { &key[..] } else if flags & NEGOTIATE_56 != 0 { &key[..7] } else { &key[..5] };
    let mut sum: [u8; 8] = hmac_md5(&derive(key, "signing"), &[&0u32.to_le_bytes(), data])[..8].try_into().unwrap();
    if flags & NEGOTIATE_KEY_EXCH != 0 {
        rc4(&derive(seal_key, "sealing"), &mut sum);
    }
    let mut s = [0u8; 16];
    s[0] = 1;
    s[4..12].copy_from_slice(&sum);
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    fn us() -> Us<'static> {
        Us { name: "RS2", domain: "WORKGROUP", now: 5, challenge: [3; 8] }
    }

    #[test]
    fn logon() {
        let cred = Credentials { user: "Dani".into(), password: "pw".into(), domain: "X".into(), workstation: "PC".into() };
        let (mut l, a) = Logon::start(&spnego_init(&negotiate()), &us()).unwrap();
        let ch = parse_challenge(&a).unwrap();
        assert_eq!((ch.nb_computer.as_str(), ch.nb_domain.as_str(), ch.timestamp), ("RS2", "WORKGROUP", Some(5)));
        let m = authenticate(&cred, &ch, 5, &[9; 24]);
        let t = spnego_response(&m.message);
        let (id, end) = l.next(&t, &us(), |u| (u == "Dani").then(|| password_hash("pw"))).unwrap().unwrap();
        assert_eq!((id.user.as_str(), id.workstation.as_str(), id.key), ("Dani", "PC", m.session_key));
        assert!(!end.is_empty());
        // A wrong password, an unknown user, a changed response.
        assert!(l.next(&t, &us(), |_| Some(password_hash("Pw"))).is_none());
        assert!(l.next(&t, &us(), |_| None).is_none());
        for n in 0..t.len() {
            let _ = l.next(&t[..n], &us(), |_| None);
        }
        // Nobody.
        let m = authenticate(&Credentials::default(), &ch, 5, &[9; 24]);
        let (id, _) = l.next(&spnego_response(&m.message), &us(), |_| None).unwrap().unwrap();
        assert_eq!(id.user, "");
    }
}
