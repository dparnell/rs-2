//! Being found: what a server answers to those who look for servers, the
//! other side of [`crate::discover`]. mDNS (macOS's Finder, Avahi),
//! WS-Discovery (Windows Explorer), and NetBIOS names (older Windows, OS/2,
//! rs2). Bytes in, bytes out; SMBSRV.EXE has the sockets.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::discover::{be16, element, escape, name_at, same, unescape, A, PTR, SMB_SERVICE};

const TXT: u16 = 16;
const SRV: u16 = 33;
const ANY: u16 = 255;
const SERVICES: &str = "_services._dns-sd._udp.local";
/// TTLs of RFC 6762: of records naming the host, and the others.
const HOST_TTL: u32 = 120;
const TTL: u32 = 4500;
/// WS-Discovery's descriptions are read here.
pub const WSD_PORT: u16 = 5357;

/// The machine that is to be found.
#[derive(Clone)]
pub struct Me {
    /// Its name, as in `\\NAME`.
    pub name: String,
    pub workgroup: String,
    pub comment: String,
    /// Always the same ([`crate::discover::uuid`]).
    pub uuid: String,
    pub smb_port: u16,
    /// This start of the server: grows with each.
    pub instance: u32,
}

impl Me {
    /// The name as DNS takes it.
    fn host(&self) -> String {
        let h: String = self.name.chars().map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' }).take(63).collect();
        if h.is_empty() { "rs2".into() } else { h }
    }
}

// ---- mDNS ----

fn labels(n: &str) -> Vec<String> {
    n.split('.').map(String::from).collect()
}

fn put_name(b: &mut Vec<u8>, l: &[String]) {
    for x in l {
        b.push(x.len() as u8);
        b.extend_from_slice(x.as_bytes());
    }
    b.push(0);
}

/// The machine's records: whose name, type, unique, time to live, data.
type Rr = (Vec<String>, u16, bool, u32, Vec<u8>);

fn ours(me: &Me, addr: [u8; 4]) -> [Rr; 5] {
    let host = labels(&format!("{}.local", me.host()));
    let service = labels(SMB_SERVICE);
    let mut inst = alloc::vec![me.host().to_ascii_uppercase()];
    inst.extend(service.iter().cloned());
    let named = |n: &[String]| {
        let mut b = Vec::new();
        put_name(&mut b, n);
        b
    };
    let mut srv = alloc::vec![0, 0, 0, 0];
    srv.extend_from_slice(&me.smb_port.to_be_bytes());
    put_name(&mut srv, &host);
    [
        (service.clone(), PTR, false, TTL, named(&inst)),
        (inst.clone(), SRV, true, HOST_TTL, srv),
        (inst, TXT, true, TTL, alloc::vec![0]),
        (host, A, true, HOST_TTL, addr.to_vec()),
        (labels(SERVICES), PTR, false, TTL, named(&service)),
    ]
}

/// `flush`: to the group, where unique records replace older ones.
fn put_rr(b: &mut Vec<u8>, r: &Rr, flush: bool, ttl: u32) {
    put_name(b, &r.0);
    b.extend_from_slice(&r.1.to_be_bytes());
    b.extend_from_slice(&(1 | if flush && r.2 { 0x8000u16 } else { 0 }).to_be_bytes());
    b.extend_from_slice(&ttl.to_be_bytes());
    b.extend_from_slice(&(r.4.len() as u16).to_be_bytes());
    b.extend_from_slice(&r.4);
}

/// The answer to a query from `port`, and whether it goes to the asker
/// alone instead of the group. None: not for us.
pub fn mdns(q: &[u8], port: u16, me: &Me, addr: [u8; 4]) -> Option<(Vec<u8>, bool)> {
    // Queries only.
    if be16(q, 2)? & 0xf800 != 0 {
        return None;
    }
    let all = ours(me, addr);
    let (mut at, mut want, mut unicast) = (12, [false; 5], false);
    for _ in 0..be16(q, 4)?.min(32) {
        let (name, n) = name_at(q, at)?;
        let (typ, class) = (be16(q, n)?, be16(q, n + 2)?);
        at = n + 4;
        for (w, r) in want.iter_mut().zip(&all) {
            if same(&r.0, &name) && (typ == r.1 || typ == ANY) {
                *w = true;
                unicast |= class & 0x8000 != 0;
            }
        }
    }
    if want == [false; 5] {
        return None;
    }
    // A plain resolver (RFC 6762, 6.7) wants its id and question back.
    let legacy = port != 5353;
    let answers = want.iter().filter(|w| **w).count() as u16;
    // With the service go the records it leads to.
    let more: Vec<usize> = (0..4).filter(|&i| !want[i] && (want[0] || want[1] && i == 3)).collect();
    let mut b = Vec::new();
    for v in [if legacy { be16(q, 0)? } else { 0 }, 0x8400, if legacy { be16(q, 4)? } else { 0 }, answers, 0, more.len() as u16] {
        b.extend_from_slice(&v.to_be_bytes());
    }
    if legacy {
        b.extend_from_slice(q.get(12..at)?);
    }
    for i in (0..5).filter(|&i| want[i]).chain(more) {
        put_rr(&mut b, &all[i], !legacy, if legacy { 10 } else { all[i].3 });
    }
    Some((b, legacy || unicast))
}

/// What is told to everybody when the server starts, and when it goes.
pub fn mdns_hello(me: &Me, addr: [u8; 4], gone: bool) -> Vec<u8> {
    let mut b = alloc::vec![0, 0, 0x84, 0, 0, 0, 0, 4, 0, 0, 0, 0];
    for r in &ours(me, addr)[..4] {
        put_rr(&mut b, r, true, if gone { 0 } else { r.3 });
    }
    b
}

// ---- WS-Discovery ----

const DISCOVERY: &str = "http://schemas.xmlsoap.org/ws/2005/04/discovery";
const DEVPROF: &str = "http://schemas.xmlsoap.org/ws/2006/02/devprof";

fn envelope(me: &Me, action: &str, to: &str, relates: Option<&str>, message: &str, body: &str) -> String {
    let relates = relates.map_or(String::new(), |r| format!("<wsa:RelatesTo>{}</wsa:RelatesTo>", escape(r)));
    format!(
        "<?xml version=\"1.0\" encoding=\"utf-8\"?><soap:Envelope xmlns:soap=\"http://www.w3.org/2003/05/soap-envelope\" \
xmlns:wsa=\"http://schemas.xmlsoap.org/ws/2004/08/addressing\" xmlns:wsd=\"{DISCOVERY}\" \
xmlns:wsx=\"http://schemas.xmlsoap.org/ws/2004/09/mex\" xmlns:wsdp=\"{DEVPROF}\" \
xmlns:pnpx=\"http://schemas.microsoft.com/windows/pnpx/2005/10\" xmlns:pub=\"http://schemas.microsoft.com/windows/pub/2005/07\">\
<soap:Header><wsa:To>{to}</wsa:To><wsa:Action>{action}</wsa:Action><wsa:MessageID>urn:uuid:{message}</wsa:MessageID>\
<wsd:AppSequence InstanceId=\"{}\" SequenceId=\"urn:uuid:{}\" MessageNumber=\"1\"/>{relates}</soap:Header>\
<soap:Body>{body}</soap:Body></soap:Envelope>",
        me.instance, me.uuid
    )
}

fn about(me: &Me, addr: [u8; 4]) -> String {
    let [a, b, c, d] = addr;
    format!(
        "<wsa:EndpointReference><wsa:Address>urn:uuid:{0}</wsa:Address></wsa:EndpointReference><wsd:Types>wsdp:Device pub:Computer</wsd:Types>\
<wsd:XAddrs>http://{a}.{b}.{c}.{d}:{WSD_PORT}/{0}</wsd:XAddrs><wsd:MetadataVersion>1</wsd:MetadataVersion>",
        me.uuid
    )
}

/// The answer to a Probe or Resolve, for the asker alone. `message` is a
/// new UUID.
pub fn wsd(q: &str, me: &Me, addr: [u8; 4], message: &str) -> Option<String> {
    let id = unescape(element(q, "MessageID")?.trim());
    let action = element(q, "Action")?.trim();
    let kind = action.strip_prefix(DISCOVERY)?;
    match kind {
        "/Probe" => {
            // Of these kinds, if it asks for kinds.
            let t = element(q, "Types").unwrap_or("");
            if !t.split_ascii_whitespace().all(|t| matches!(t.rsplit(':').next(), Some("Device" | "Computer"))) || element(q, "Scopes").is_some_and(|s| !s.trim().is_empty()) {
                return None;
            }
        }
        "/Resolve" if element(q, "Address").is_some_and(|a| element(q, "Resolve").and_then(|r| element(r, "Address")).unwrap_or(a).trim().eq_ignore_ascii_case(&format!("urn:uuid:{}", me.uuid))) => {}
        _ => return None,
    }
    let k = &kind[1..];
    let body = format!("<wsd:{k}Matches><wsd:{k}Match>{}</wsd:{k}Match></wsd:{k}Matches>", about(me, addr));
    Some(envelope(me, &format!("{DISCOVERY}/{k}Matches"), "http://schemas.xmlsoap.org/ws/2004/08/addressing/role/anonymous", Some(&id), message, &body))
}

/// Hello or Bye, to the group.
pub fn wsd_hello(me: &Me, addr: [u8; 4], message: &str, gone: bool) -> String {
    let k = if gone { "Bye" } else { "Hello" };
    envelope(me, &format!("{DISCOVERY}/{k}"), "urn:schemas-xmlsoap-org:ws:2005:04:discovery", None, message, &format!("<wsd:{k}>{}</wsd:{k}>", about(me, addr)))
}

/// Is this all of an HTTP request? None: it is none, or too long.
pub fn http_whole(r: &[u8]) -> Option<bool> {
    if r.len() > 16384 || r.len() >= 5 && !r.starts_with(b"POST ") {
        return None;
    }
    let Some(at) = r.windows(4).position(|w| w == b"\r\n\r\n") else { return Some(false) };
    let head = String::from_utf8_lossy(&r[..at]).to_ascii_lowercase();
    let n: usize = head.lines().find_map(|l| l.strip_prefix("content-length:")?.trim().parse().ok())?;
    Some(r.len() - at - 4 >= n)
}

/// The answer to the HTTP request for our description.
pub fn wsd_http(r: &[u8], me: &Me, message: &str) -> Vec<u8> {
    let at = r.windows(4).position(|w| w == b"\r\n\r\n").map_or(r.len(), |n| n + 4);
    let xml = String::from_utf8_lossy(&r[at..]);
    let get = element(&xml, "Action").is_some_and(|a| a.trim() == "http://schemas.xmlsoap.org/ws/2004/09/transfer/Get");
    let (Some(id), true) = (element(&xml, "MessageID"), get) else {
        return b"HTTP/1.1 400 Bad Request\r\nContent-Length: 0\r\nConnection: close\r\n\r\n".to_vec();
    };
    let name = escape(&me.name);
    let friendly = if me.comment.is_empty() { name.clone() } else { escape(&me.comment) };
    // Our characters as XML numbers: the text is not UTF-8 yet.
    let friendly: String = friendly.chars().map(|c| if c.is_ascii() { String::from(c) } else { format!("&#{};", crate::wire::cp_to_unicode(c as u32 as u8)) }).collect();
    let section = |what: &str, body: &str| format!("<wsx:MetadataSection Dialect=\"{DEVPROF}/{what}\">{body}</wsx:MetadataSection>");
    let body = format!(
        "<wsx:Metadata>{}{}{}</wsx:Metadata>",
        section("ThisDevice", &format!("<wsdp:ThisDevice><wsdp:FriendlyName>{friendly}</wsdp:FriendlyName><wsdp:FirmwareVersion>1.0</wsdp:FirmwareVersion><wsdp:SerialNumber>1</wsdp:SerialNumber></wsdp:ThisDevice>")),
        section("ThisModel", "<wsdp:ThisModel><wsdp:Manufacturer>rs2</wsdp:Manufacturer><wsdp:ModelName>rs2</wsdp:ModelName><pnpx:DeviceCategory>Computers</pnpx:DeviceCategory></wsdp:ThisModel>"),
        section(
            "Relationship",
            &format!(
                "<wsdp:Relationship Type=\"{DEVPROF}/host\"><wsdp:Host><wsa:EndpointReference><wsa:Address>urn:uuid:{0}</wsa:Address></wsa:EndpointReference>\
<wsdp:Types>pub:Computer</wsdp:Types><wsdp:ServiceId>urn:uuid:{0}</wsdp:ServiceId><pub:Computer>{name}/Workgroup:{1}</pub:Computer></wsdp:Host></wsdp:Relationship>",
                me.uuid,
                escape(&me.workgroup)
            )
        )
    );
    let x = envelope(me, "http://schemas.xmlsoap.org/ws/2004/09/transfer/GetResponse", "http://schemas.xmlsoap.org/ws/2004/08/addressing/role/anonymous", Some(&unescape(id.trim())), message, &body);
    format!("HTTP/1.1 200 OK\r\nContent-Type: application/soap+xml\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{x}", x.len()).into_bytes()
}

// ---- NetBIOS names ----

/// The answer to a name query or node status query (UDP 137). Nobody
/// registers names at us, and a name is not defended.
pub fn nbns(q: &[u8], me: &Me, addr: [u8; 4]) -> Option<Vec<u8>> {
    // A query (with or without the broadcast and recursion bits), one
    // question, names unscoped.
    if be16(q, 2)? & 0xf800 != 0 || be16(q, 4)? != 1 || q.len() < 50 || q[12] != 32 || q[45] != 0 {
        return None;
    }
    let question = &q[12..46];
    let ours = |typ| crate::netbios::encode_name(&me.name, typ) == question;
    let data = match be16(q, 46)? {
        0x20 if ours(0x20) || ours(0) => {
            let mut d = alloc::vec![0, 0];
            d.extend_from_slice(&addr);
            d
        }
        0x21 if ours(0x20) || ours(0) || crate::netbios::encode_name("*", 0) == question => {
            let names = [(&me.name, 0u8, 4u8), (&me.name, 0x20, 4), (&me.workgroup, 0, 0x84)];
            let mut d = alloc::vec![names.len() as u8];
            for (n, typ, flags) in names {
                let mut n = crate::wire::oem(&crate::wire::upper(n));
                n.resize(15, b' ');
                d.extend_from_slice(&n);
                d.extend_from_slice(&[typ, flags, 0]);
            }
            // The unit's address and statistics.
            d.resize(d.len() + 46, 0);
            d
        }
        _ => return None,
    };
    let mut b = q[..2].to_vec();
    // An authoritative answer.
    b.extend_from_slice(&[if q[47] == 0x20 { 0x85 } else { 0x84 }, 0, 0, 0, 0, 1, 0, 0, 0, 0]);
    b.extend_from_slice(question);
    b.extend_from_slice(&q[46..48]);
    b.extend_from_slice(&[0, 1]);
    b.extend_from_slice(&(if q[47] == 0x20 { 300u32 } else { 0 }).to_be_bytes());
    b.extend_from_slice(&(data.len() as u16).to_be_bytes());
    b.extend_from_slice(&data);
    Some(b)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{discover, netbios};

    fn me() -> Me {
        Me { name: "RS2BOX".into(), workgroup: "WG".into(), comment: "Attic & \u{81}ber".into(), uuid: discover::uuid([7; 16]), smb_port: 445, instance: 3 }
    }
    const ADDR: [u8; 4] = [10, 1, 2, 3];

    #[test]
    fn found_by_mdns() {
        let (a, alone) = mdns(&discover::mdns_browse(77), 40000, &me(), ADDR).unwrap();
        assert!(alone);
        let f = &discover::mdns_servers(&a, 77, ADDR)[0];
        assert_eq!((f.name.as_str(), f.addr), ("RS2BOX", ADDR));
        let (a, _) = mdns(&discover::mdns_host(5, "rs2box"), 40000, &me(), ADDR).unwrap();
        assert_eq!(discover::mdns_addr(&a, 5, "RS2BOX"), Some(ADDR));
        assert!(mdns(&discover::mdns_host(5, "other"), 40000, &me(), ADDR).is_none());
        // To the group: no id, no question; our own answers are no queries.
        let (a, alone) = mdns(&discover::mdns_browse(77), 5353, &me(), ADDR).unwrap();
        assert!(!alone && a[..6] == [0, 0, 0x84, 0, 0, 0]);
        assert!(mdns(&a, 5353, &me(), ADDR).is_none());
        assert!(mdns(&mdns_hello(&me(), ADDR, false), 5353, &me(), ADDR).is_none());
        for n in 0..40 {
            mdns(&discover::mdns_browse(77)[..n.min(30)], 1, &me(), ADDR);
        }
    }

    #[test]
    fn found_by_wsd() {
        let ids = [String::from("11111111-1111-4111-a111-111111111111")];
        let a = wsd(&discover::wsd_probe(&ids[0]), &me(), ADDR, "m").unwrap();
        let d = discover::wsd_devices(&a, &ids, ADDR).remove(0);
        assert_eq!((d.port, d.id.as_str()), (WSD_PORT, format!("urn:uuid:{}", me().uuid).as_str()));
        assert!(wsd(&discover::wsd_resolve(&ids[0], &d.id), &me(), ADDR, "m").is_some());
        assert!(wsd(&discover::wsd_resolve(&ids[0], "urn:uuid:other"), &me(), ADDR, "m").is_none());
        assert!(wsd(&wsd_hello(&me(), ADDR, "m", false), &me(), ADDR, "m").is_none());
        let r = discover::wsd_get(&d, &ids[0], "me");
        assert_eq!((http_whole(&r.as_bytes()[..r.len() - 1]), http_whole(r.as_bytes()), http_whole(b"GET / HTTP/1.1")), (Some(false), Some(true), None));
        let f = discover::wsd_computer(&wsd_http(r.as_bytes(), &me(), "m"), ADDR).unwrap();
        assert_eq!((f.name.as_str(), f.workgroup.as_str(), f.comment.contains("Attic & ")), ("RS2BOX", "WG", true));
    }

    #[test]
    fn found_by_netbios() {
        let q = netbios::name_query(9, "rs2box", 0x20, true);
        assert_eq!(netbios::parse_query_response(&nbns(&q, &me(), ADDR).unwrap(), 9), Some(alloc::vec![ADDR]));
        assert!(nbns(&netbios::name_query(9, "rs2bix", 0x20, true), &me(), ADDR).is_none());
        let n = netbios::parse_node_status(&nbns(&netbios::node_status_query(8), &me(), ADDR).unwrap(), 8).unwrap();
        assert!(n.iter().any(|n| n.name == "RS2BOX" && n.typ == 0x20 && !n.group) && n.iter().any(|n| n.name == "WG" && n.group));
        assert!(nbns(&q[..49], &me(), ADDR).is_none());
    }
}
