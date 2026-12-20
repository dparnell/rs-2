//! Finding the test containers (tools/samba/matrix.sh up) with mDNS
//! (Avahi) and WS-Discovery (wsdd). `SAMBA=1 cargo test --test discover`.

use smb::discover::*;
use std::io::{Read, Write};
use std::net::TcpStream;
use std::process::{Command, Stdio};
use std::time::Duration;

/// Ask `group` from one of the containers (a host's firewall may drop
/// answers from an address nothing was sent to); every answer and who
/// gave it.
fn ask(q: &[u8], group: ([u8; 4], u16)) -> Vec<(Vec<u8>, [u8; 4])> {
    let to = std::net::Ipv4Addr::from(group.0).to_string();
    let mut c = Command::new("container")
        .args(["exec", "-i", "smb-21", "python3", "-I", "/ask.py", &to, &group.1.to_string()])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    c.stdin.take().unwrap().write_all(q).unwrap();
    let out = c.wait_with_output().unwrap().stdout;
    let parse = |l: &str| {
        let (addr, hex) = l.split_once(' ')?;
        let data = (0..hex.len() / 2).map(|i| u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap()).collect();
        Some((data, addr.parse::<std::net::Ipv4Addr>().ok()?.octets()))
    };
    String::from_utf8(out).unwrap().lines().filter_map(parse).collect()
}

fn enabled() -> bool {
    std::env::var_os("SAMBA").is_some()
}

#[test]
fn mdns() {
    if !enabled() {
        return;
    }
    let answers = ask(&mdns_browse(77), MDNS_GROUP);
    let found: Vec<Found> = answers.iter().flat_map(|(p, from)| mdns_servers(p, 77, *from)).collect();
    println!("{found:#?}");
    let f = found.iter().find(|f| f.comment.starts_with("Test NAS")).expect("Avahi's service");
    let name = f.name.clone();
    let addr = ask(&mdns_host(78, &name), MDNS_GROUP).iter().find_map(|(p, _)| mdns_addr(p, 78, &name));
    assert_eq!(addr, Some(f.addr));
}

#[test]
fn ws_discovery() {
    if !enabled() {
        return;
    }
    // A message id is answered once.
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let (m, me) = (uuid(t.to_le_bytes()), uuid([9; 16]));
    let devices = |q: String, m: &str| -> Vec<Device> {
        ask(q.as_bytes(), WSD_GROUP).iter().flat_map(|(p, from)| wsd_devices(&String::from_utf8_lossy(p), &[m.to_string()], *from)).collect()
    };
    let d = devices(wsd_probe(&m), &m).into_iter().next().expect("an answer to the probe");
    let m = uuid((!t).to_le_bytes());
    let devices = if d.port == 0 { devices(wsd_resolve(&m, &d.id), &m) } else { vec![d] };
    println!("{devices:#?}");
    assert!(!devices.is_empty());
    let mut found = Vec::new();
    for d in &devices {
        let Ok(mut t) = TcpStream::connect((std::net::Ipv4Addr::from(d.addr), d.port)) else { continue };
        t.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        t.write_all(wsd_get(d, &uuid([8; 16]), &me).as_bytes()).unwrap();
        let mut b = Vec::new();
        let _ = t.read_to_end(&mut b);
        found.extend(wsd_computer(&b, d.addr));
    }
    println!("{found:#?}");
    assert!(found.iter().any(|f| f.name == "SMBHOST" && f.workgroup == "SAMBA"));
}
