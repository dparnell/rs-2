//! Finding servers that keep no browse list: multicast DNS with service
//! discovery (RFC 6762/6763; macOS, Samba with Avahi, NAS boxes) and
//! WS-Discovery with the device's metadata (Windows 10 and later, Samba
//! with wsdd). Building and parsing only; the sockets are the caller's.
//!
//! Both are asked from an ordinary port, so the answers come back by
//! unicast and nobody has to join a multicast group.

use alloc::format;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use crate::wire::upper;

pub const MDNS_GROUP: ([u8; 4], u16) = ([224, 0, 0, 251], 5353);
pub const WSD_GROUP: ([u8; 4], u16) = ([239, 255, 255, 250], 3702);

pub(crate) const A: u16 = 1;
pub(crate) const PTR: u16 = 12;
const SRV: u16 = 33;
pub(crate) const SMB_SERVICE: &str = "_smb._tcp.local";

/// A server found.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Found {
    /// The name to connect to it by (upper case).
    pub name: String,
    pub addr: [u8; 4],
    /// Empty if it did not say.
    pub workgroup: String,
    pub comment: String,
}

/// A DNS query for (name, type) pairs.
fn query(id: u16, names: &[(&str, u16)]) -> Vec<u8> {
    let mut v = Vec::new();
    for w in [id, 0, names.len() as u16, 0, 0, 0] {
        v.extend_from_slice(&w.to_be_bytes());
    }
    for (n, t) in names {
        for l in n.split('.').filter(|l| !l.is_empty()) {
            let l = &l.as_bytes()[..l.len().min(63)];
            v.push(l.len() as u8);
            v.extend_from_slice(l);
        }
        v.push(0);
        v.extend_from_slice(&t.to_be_bytes());
        v.extend_from_slice(&1u16.to_be_bytes());
    }
    v
}

/// "Who serves files?"
pub fn mdns_browse(id: u16) -> Vec<u8> {
    query(id, &[(SMB_SERVICE, PTR)])
}

/// "Where is `host`.local?"
pub fn mdns_host(id: u16, host: &str) -> Vec<u8> {
    query(id, &[(&local_name(host), A)])
}

fn local_name(host: &str) -> String {
    let h = host.trim_end_matches('.').to_ascii_lowercase();
    if h.ends_with(".local") { h } else { format!("{h}.local") }
}

struct Record {
    name: Vec<String>,
    typ: u16,
    /// Where the data is in the packet.
    at: usize,
    len: usize,
}

pub(crate) fn be16(p: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes([*p.get(at)?, *p.get(at + 1)?]))
}

/// The labels of the name at `at`, and where it ends.
pub(crate) fn name_at(p: &[u8], mut at: usize) -> Option<(Vec<String>, usize)> {
    let (mut v, mut end) = (Vec::new(), None);
    // A name has at most 127 labels; more is a loop of pointers.
    for _ in 0..128 {
        let n = *p.get(at)? as usize;
        if n == 0 {
            return Some((v, end.unwrap_or(at + 1)));
        }
        if n & 0xc0 == 0xc0 {
            end.get_or_insert(at + 2);
            at = be16(p, at)? as usize & 0x3fff;
            continue;
        }
        if n & 0xc0 != 0 {
            return None;
        }
        v.push(String::from_utf8_lossy(p.get(at + 1..at + 1 + n)?).into_owned());
        at += 1 + n;
    }
    None
}

/// The records of all sections of a response.
fn records(p: &[u8], id: u16) -> Option<Vec<Record>> {
    if be16(p, 0)? != id || be16(p, 2)? & 0x8000 == 0 {
        return None;
    }
    let mut at = 12;
    for _ in 0..be16(p, 4)? {
        at = name_at(p, at)?.1 + 4;
    }
    let total = be16(p, 6)? as usize + be16(p, 8)? as usize + be16(p, 10)? as usize;
    let mut v = Vec::new();
    for _ in 0..total.min(256) {
        let Some((name, n)) = name_at(p, at) else { break };
        let (Some(typ), Some(len)) = (be16(p, n), be16(p, n + 8)) else { break };
        let (at_data, len) = (n + 10, len as usize);
        if at_data + len > p.len() {
            break;
        }
        v.push(Record { name, typ, at: at_data, len });
        at = at_data + len;
    }
    Some(v)
}

pub(crate) fn same(a: &[String], b: &[String]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.eq_ignore_ascii_case(y))
}

fn addr_of(p: &[u8], v: &[Record], host: &[String]) -> Option<[u8; 4]> {
    let r = v.iter().find(|r| r.typ == A && r.len == 4 && same(&r.name, host))?;
    p[r.at..r.at + 4].try_into().ok()
}

/// The servers in an answer to [`mdns_browse`] that came from `from`.
pub fn mdns_servers(p: &[u8], id: u16, from: [u8; 4]) -> Vec<Found> {
    let v = records(p, id).unwrap_or_default();
    let service: Vec<String> = SMB_SERVICE.split('.').map(String::from).collect();
    let mut out = Vec::new();
    for r in v.iter().filter(|r| r.typ == PTR && same(&r.name, &service)) {
        let Some((instance, _)) = name_at(p, r.at) else { continue };
        let Some(label) = instance.first() else { continue };
        let host = v.iter().find(|s| s.typ == SRV && s.len > 6 && same(&s.name, &instance)).and_then(|s| name_at(p, s.at + 6)).map(|h| h.0);
        // Without its SRV record: the instance is named after the machine.
        let name = host.as_ref().and_then(|h| h.first()).unwrap_or(label);
        let Some(name) = usable(name) else { continue };
        let addr = host.as_ref().and_then(|h| addr_of(p, &v, h)).unwrap_or(from);
        out.push(Found { name, addr, workgroup: String::new(), comment: text(label) });
    }
    out
}

/// The address in an answer to [`mdns_host`].
pub fn mdns_addr(p: &[u8], id: u16, host: &str) -> Option<[u8; 4]> {
    let host: Vec<String> = local_name(host).split('.').map(String::from).collect();
    addr_of(p, &records(p, id)?, &host)
}

/// A machine name that can stand in `\\NAME`.
fn usable(s: &str) -> Option<String> {
    let ok = !s.is_empty() && s.len() <= 63 && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_');
    ok.then(|| upper(s))
}

/// Text for showing, in rs2's characters.
fn text(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).take(48).map(|c| crate::wire::unicode_to_cp(u16::try_from(c as u32).unwrap_or(0xfffd)) as char).collect()
}

// ---- WS-Discovery ----

const SOAP: &str = "<?xml version=\"1.0\" encoding=\"utf-8\"?><soap:Envelope xmlns:soap=\"http://www.w3.org/2003/05/soap-envelope\" \
xmlns:wsa=\"http://schemas.xmlsoap.org/ws/2004/08/addressing\" xmlns:wsd=\"http://schemas.xmlsoap.org/ws/2005/04/discovery\" \
xmlns:wsdp=\"http://schemas.xmlsoap.org/ws/2006/02/devprof\">";

/// A UUID from 16 random bytes.
pub fn uuid(r: [u8; 16]) -> String {
    let h: String = r.iter().map(|b| format!("{b:02x}")).collect();
    format!("{}-{}-4{}-a{}-{}", &h[..8], &h[8..12], &h[13..16], &h[17..20], &h[20..])
}

/// "Which devices are there?"
pub fn wsd_probe(message: &str) -> String {
    format!(
        "{SOAP}<soap:Header><wsa:To>urn:schemas-xmlsoap-org:ws:2005:04:discovery</wsa:To>\
<wsa:Action>http://schemas.xmlsoap.org/ws/2005/04/discovery/Probe</wsa:Action><wsa:MessageID>urn:uuid:{message}</wsa:MessageID></soap:Header>\
<soap:Body><wsd:Probe><wsd:Types>wsdp:Device</wsd:Types></wsd:Probe></soap:Body></soap:Envelope>"
    )
}

/// "Where is this device?", for one whose answer to the probe did not say.
/// Goes to the group too.
pub fn wsd_resolve(message: &str, id: &str) -> String {
    format!(
        "{SOAP}<soap:Header><wsa:To>urn:schemas-xmlsoap-org:ws:2005:04:discovery</wsa:To>\
<wsa:Action>http://schemas.xmlsoap.org/ws/2005/04/discovery/Resolve</wsa:Action><wsa:MessageID>urn:uuid:{message}</wsa:MessageID></soap:Header>\
<soap:Body><wsd:Resolve><wsa:EndpointReference><wsa:Address>{}</wsa:Address></wsa:EndpointReference></wsd:Resolve></soap:Body></soap:Envelope>",
        escape(id)
    )
}

/// Where a device that answered the probe describes itself.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    /// Its identity (`urn:uuid:...`).
    pub id: String,
    pub addr: [u8; 4],
    /// 0: it did not say ([`wsd_resolve`]).
    pub port: u16,
    pub path: String,
}

/// The devices in an answer to one of `messages` sent by `from`. Only
/// addresses of the sender's are followed: anybody can answer, and is not
/// to send us anywhere else.
pub fn wsd_devices(xml: &str, messages: &[String], from: [u8; 4]) -> Vec<Device> {
    if !element(xml, "RelatesTo").is_some_and(|r| messages.iter().any(|m| r.trim().ends_with(m.as_str()))) {
        return Vec::new();
    }
    let mut v = Vec::new();
    for m in elements(xml, "ProbeMatch").into_iter().chain(elements(xml, "ResolveMatch")) {
        let Some(id) = element(m, "Address").map(unescape) else { continue };
        let mut d = Device { id: id.trim().to_string(), addr: from, port: 0, path: String::new() };
        for url in element(m, "XAddrs").unwrap_or("").split_ascii_whitespace() {
            let Some(rest) = url.strip_prefix("http://") else { continue };
            let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
            let (host, port) = host.rsplit_once(':').unwrap_or((host, "80"));
            let (Some(addr), Ok(port)) = (crate::netbios::parse_ipv4(host), port.parse()) else { continue };
            let plain = path.bytes().all(|b| b.is_ascii_graphic());
            if addr == from && plain {
                (d.port, d.path) = (port, format!("/{path}"));
                break;
            }
        }
        v.push(d);
    }
    v
}

/// The HTTP request that asks a device for its description.
pub fn wsd_get(d: &Device, message: &str, me: &str) -> String {
    let body = format!(
        "{SOAP}<soap:Header><wsa:To>{}</wsa:To><wsa:Action>http://schemas.xmlsoap.org/ws/2004/09/transfer/Get</wsa:Action>\
<wsa:MessageID>urn:uuid:{message}</wsa:MessageID>\
<wsa:ReplyTo><wsa:Address>http://schemas.xmlsoap.org/ws/2004/08/addressing/role/anonymous</wsa:Address></wsa:ReplyTo>\
<wsa:From><wsa:Address>urn:uuid:{me}</wsa:Address></wsa:From></soap:Header><soap:Body/></soap:Envelope>",
        escape(&d.id)
    );
    let [a, b, c, e] = d.addr;
    format!(
        "POST {} HTTP/1.1\r\nHost: {a}.{b}.{c}.{e}:{}\r\nContent-Type: application/soap+xml\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        d.path,
        d.port,
        body.len()
    )
}

/// The computer in a device's description (the whole HTTP response).
/// None: something else, such as a printer.
pub fn wsd_computer(response: &[u8], addr: [u8; 4]) -> Option<Found> {
    let at = response.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = String::from_utf8_lossy(&response[..at]).to_ascii_lowercase();
    let body = &response[at + 4..];
    let body = if head.contains("transfer-encoding: chunked") { dechunk(body) } else { body.to_vec() };
    let xml = String::from_utf8_lossy(&body);
    // "NAME/Workgroup:GROUP" or "NAME/Domain:DOMAIN".
    let c = unescape(element(&xml, "Computer")?);
    let (name, rest) = c.trim().split_once('/').unwrap_or((c.trim(), ""));
    let group = rest.split_once(':').map_or("", |g| g.1);
    let comment = element(&xml, "FriendlyName").map(unescape).unwrap_or_default();
    let comment = if comment.eq_ignore_ascii_case(name) { String::new() } else { text(comment.trim()) };
    Some(Found { name: usable(name)?, addr, workgroup: usable(group).unwrap_or_default(), comment })
}

fn dechunk(mut b: &[u8]) -> Vec<u8> {
    let mut v = Vec::new();
    while let Some(eol) = b.windows(2).position(|w| w == b"\r\n") {
        let n = core::str::from_utf8(&b[..eol]).ok().and_then(|s| usize::from_str_radix(s.split(';').next().unwrap_or("").trim(), 16).ok()).unwrap_or(0);
        let Some(d) = b.get(eol + 2..).and_then(|r| r.get(..n)).filter(|_| n > 0) else { break };
        v.extend_from_slice(d);
        b = b.get(eol + 2 + n + 2..).unwrap_or(&[]);
    }
    v
}

/// The contents of every element of this local name (any prefix). Enough
/// for these small messages: no CDATA, no element nested in its like.
fn elements<'a>(xml: &'a str, local: &str) -> Vec<&'a str> {
    let mut v = Vec::new();
    let mut at = 0;
    while let Some(i) = xml[at..].find('<') {
        let start = at + i + 1;
        let Some(close) = xml[start..].find('>').map(|n| start + n) else { break };
        at = close + 1;
        let tag = xml[start..close].split_ascii_whitespace().next().unwrap_or("");
        if tag.starts_with(['/', '?', '!']) || xml[start..close].ends_with('/') || tag.rsplit(':').next() != Some(local) {
            continue;
        }
        let end = format!("</{tag}");
        let Some(n) = xml[at..].find(&end) else { break };
        v.push(&xml[at..at + n]);
        at += n;
    }
    v
}

pub(crate) fn element<'a>(xml: &'a str, local: &str) -> Option<&'a str> {
    elements(xml, local).into_iter().next()
}

pub(crate) fn unescape(s: &str) -> String {
    s.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&apos;", "'").replace("&amp;", "&")
}

pub(crate) fn escape(s: &str) -> String {
    s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mdns() {
        // An answer with compressed names: PTR, SRV, A.
        let mut p = query(7, &[(SMB_SERVICE, PTR)]);
        p[2] = 0x84;
        p[7] = 1;
        p[11] = 2;
        let service = 12u16; // the question's name
        let local = service + 10;
        let rr = |p: &mut Vec<u8>, name: &[u8], typ: u16, data: &[u8]| {
            p.extend_from_slice(name);
            p.extend_from_slice(&typ.to_be_bytes());
            p.extend_from_slice(&[0x80, 1, 0, 0, 0, 120]);
            p.extend_from_slice(&(data.len() as u16).to_be_bytes());
            let at = p.len();
            p.extend_from_slice(data);
            at as u16
        };
        let ptr = |at: u16| (0xc000 | at).to_be_bytes();
        let mut inst = b"\x09My NAS \xc3\xa9".to_vec();
        inst.extend_from_slice(&ptr(service));
        let i = rr(&mut p, &ptr(service), PTR, &inst);
        let mut srv = alloc::vec![0, 0, 0, 0, 1, 189];
        srv.extend_from_slice(b"\x05nas-1");
        srv.extend_from_slice(&ptr(local));
        let s = rr(&mut p, &ptr(i), SRV, &srv);
        rr(&mut p, &ptr(s + 6), A, &[10, 1, 2, 3]);
        let f = mdns_servers(&p, 7, [9, 9, 9, 9]);
        assert_eq!(f, [Found { name: "NAS-1".into(), addr: [10, 1, 2, 3], workgroup: String::new(), comment: "My NAS \u{82}".into() }]);
        assert!(mdns_servers(&p, 8, [9, 9, 9, 9]).is_empty());
        assert_eq!(mdns_addr(&p, 7, "NAS-1"), Some([10, 1, 2, 3]));
        // Cut anywhere, or looping, it must only fail.
        for n in 0..p.len() {
            mdns_servers(&p[..n], 7, [9, 9, 9, 9]);
        }
        let mut l = p.clone();
        l[12] = 0xc0;
        l[13] = 12;
        assert!(mdns_servers(&l, 7, [9, 9, 9, 9]).is_empty());
    }

    #[test]
    fn wsd() {
        let id = uuid([0xab; 16]);
        assert_eq!(id, "abababab-abab-4bab-abab-abababababab");
        let m = format!(
            "<s:Envelope><s:Header><a:RelatesTo>urn:uuid:{id}</a:RelatesTo></s:Header><s:Body><d:ProbeMatches><d:ProbeMatch>\
<a:EndpointReference><a:Address>urn:uuid:1234</a:Address></a:EndpointReference><d:Types>wsdp:Device pub:Computer</d:Types>\
<d:XAddrs>http://[fe80::1]:5357/x http://10.0.0.9:80/evil http://10.0.0.5:5357/1234/</d:XAddrs></d:ProbeMatch></d:ProbeMatches></s:Body></s:Envelope>"
        );
        let d = wsd_devices(&m, &[id.clone()], [10, 0, 0, 5]);
        assert_eq!(d, [Device { id: "urn:uuid:1234".into(), addr: [10, 0, 0, 5], port: 5357, path: "/1234/".into() }]);
        assert!(wsd_devices(&m, &["other".into()], [10, 0, 0, 5]).is_empty());
        // Somebody else's address, or none: to be resolved.
        assert_eq!(wsd_devices(&m, &[id.clone()], [10, 0, 0, 6])[0].port, 0);
        assert!(wsd_resolve(&id, "urn:uuid:1234").contains("<wsa:Address>urn:uuid:1234</wsa:Address>"));
        assert!(wsd_get(&d[0], &id, &id).contains("\r\nHost: 10.0.0.5:5357\r\n"));
        let x = "<a><wsdp:FriendlyName>Dan &amp; co</wsdp:FriendlyName><pub:Computer>desk-1/Workgroup:HOME</pub:Computer></a>";
        let plain = format!("HTTP/1.1 200 OK\r\nContent-Length: 9\r\n\r\n{x}");
        let (a, b) = x.split_at(70);
        let chunked = format!("HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n{:x}\r\n{a}\r\n{:x}\r\n{b}\r\n0\r\n\r\n", a.len(), b.len());
        for r in [plain, chunked] {
            let f = wsd_computer(r.as_bytes(), [10, 0, 0, 5]).unwrap();
            assert_eq!((f.name.as_str(), f.workgroup.as_str(), f.comment.as_str()), ("DESK-1", "HOME", "Dan & co"));
        }
        assert!(wsd_computer(b"HTTP/1.1 200 OK\r\n\r\n<a/>", [0; 4]).is_none());
    }
}
