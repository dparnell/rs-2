//! The TCP/IP stack with a peer that sends damaged, made-up and repeated
//! frames while programs use their sockets at random.

use tcpip::tcp::Keepalive;
use tcpip::stack::{Kind, Stack, TcpFlag};
use tcpip::{Endpoint, Ipv4, dhcp, udp, wire};

use crate::{Rng, about};

const MAC_A: tcpip::Mac = [0x52, 0x54, 0, 0x12, 0x34, 0x56];
const MAC_B: tcpip::Mac = [0x52, 0x55, 0x0a, 0, 2, 2];
const A: Ipv4 = Ipv4::new(10, 0, 2, 15);
const B: Ipv4 = Ipv4::new(10, 0, 2, 2);

/// Makes the checksums of a changed frame right again: a stack that drops
/// everything damaged is not tested any deeper.
fn mend(f: &mut [u8]) {
    if f.len() < 34 || f[12..14] != [8, 0] {
        return;
    }
    let ip = &mut f[14..];
    let ihl = (ip[0] as usize & 15) * 4;
    if ihl < 20 || ihl > ip.len() {
        return;
    }
    wire::put16(ip, 10, 0);
    let c = wire::checksum(&ip[..ihl]);
    wire::put16(ip, 10, c);
    let total = (wire::be16(ip, 2) as usize).clamp(ihl, ip.len());
    let (src, dst, proto) = (wire::ip_at(ip, 12), wire::ip_at(ip, 16), ip[9]);
    let p = &mut ip[ihl..total];
    let at = match proto {
        1 => 2,
        6 => 16,
        17 => 6,
        _ => return,
    };
    if p.len() < at + 2 {
        return;
    }
    wire::put16(p, at, 0);
    let start = if proto == 1 { 0 } else { wire::pseudo(src, dst, proto, p.len()) };
    let c = wire::finish(wire::sum(start, p));
    wire::put16(p, at, c);
}

fn damage(f: &mut Vec<u8>, r: &mut Rng) {
    for _ in 0..1 + r.below(3) {
        if f.is_empty() {
            return;
        }
        // The headers rather than the data.
        let most = if r.one_in(4) { 1500 } else { 80 };
        let o = r.below(f.len().min(most));
        match r.below(8) {
            0 | 1 => f[o] ^= 1 << r.below(8),
            2 => f[o] = r.odd() as u8,
            3 | 4 if o + 2 <= f.len() => f[o..o + 2].copy_from_slice(&(r.odd() as u16).to_be_bytes()),
            5 if o + 4 <= f.len() => f[o..o + 4].copy_from_slice(&(r.odd() as u32).to_be_bytes()),
            6 => f.truncate(r.below(f.len() + 1)),
            _ => f.extend((0..r.below(40)).map(|_| r.next() as u8)),
        }
    }
    if !r.one_in(8) {
        mend(f);
    }
}

/// An answer to a DHCP request in `f`, or to a DNS question.
fn serve(f: &[u8], r: &mut Rng) -> Option<Vec<u8>> {
    let ip = f.get(14..)?;
    if f[12..14] != [8, 0] || ip.len() < 28 || ip[9] != 17 {
        return None;
    }
    let (sport, dport, body) = (wire::be16(ip, 20), wire::be16(ip, 22), &ip[28..]);
    let (to, data) = match dport {
        67 => {
            let (xid, mac, _) = dhcp::request_ids(body)?;
            let kind = [2, 5, 5, 6][r.below(4)];
            (Ipv4::new(255, 255, 255, 255), dhcp::server_reply(kind, xid, mac, A, B, &Default::default()))
        }
        53 => {
            let mut a = body.to_vec();
            let n = r.below(4) as u8;
            a[2..8].copy_from_slice(&[0x81, 0x80, 0, 1, 0, n]);
            for _ in 0..n {
                a.extend_from_slice(&[0xc0, 12, 0, [1, 5][r.below(2)], 0, 1, 0, 0, 0, 60, 0, 4, 1, 2, 3, r.next() as u8]);
            }
            (A, a)
        }
        _ => return None,
    };
    let u = udp::build(B, dport, to, sport, &data);
    Some(tcpip::eth::build(MAC_A, MAC_B, tcpip::eth::TYPE_IPV4, &tcpip::ipv4::build(B, to, 17, 1, &u)))
}

pub fn case(seed: u64, _: &str) {
    about("tcpip");
    let mut r = Rng::new(seed);
    let mut now = if r.one_in(3) { r.odd() >> 20 } else { 0 };
    let (mut a, mut b) = (Stack::new(r.next(), "rs2"), Stack::new(r.next(), "host"));
    let ia = a.add_ethernet("eth0", MAC_A, 1500);
    let ib = b.add_ethernet("eth0", MAC_B, 1500);
    a.set_link(ia, true);
    b.set_link(ib, true);
    if r.one_in(4) {
        a.start_dhcp(ia, now);
    } else {
        a.configure(ia, A, Ipv4::mask(24), Some(B), &[B]);
    }
    b.configure(ib, B, Ipv4::mask(24), None, &[]);
    let mut buf = vec![0u8; 40_000];
    // B listens and echoes; A listens too.
    for s in [&mut b, &mut a] {
        let l = s.socket(Kind::Tcp).unwrap();
        s.bind(l, Endpoint::new(Ipv4::new(0, 0, 0, 0), 80)).unwrap();
        s.listen(l, 4).unwrap();
        let u = s.socket(Kind::Udp).unwrap();
        s.bind(u, Endpoint::new(Ipv4::new(0, 0, 0, 0), 7)).unwrap();
    }
    let wild = r.below(3);
    let mut old: Vec<Vec<u8>> = Vec::new();
    for _ in 0..120 {
        for (s, peer) in [(&mut a, B), (&mut b, A)] {
            let ids: Vec<usize> = s.sockets_with_ids().iter().map(|x| x.0).collect();
            // (Only sockets of programs: the kernel's handles reach no other.)
            let Some(&id) = ids.get(r.below(ids.len())) else { continue };
            let peer = if r.one_in(8) { Ipv4::new(127, 0, 0, 1) } else { peer };
            let to = Endpoint::new(peer, [80, 7, 9][r.below(3)]);
            match r.below(22) {
                0 | 1 => {
                    if let Ok(n) = s.socket([Kind::Tcp, Kind::Tcp, Kind::Udp, Kind::Raw(1)][r.below(4)]) {
                        let _ = s.connect(n, to, now);
                    }
                }
                2..=5 => drop(s.send(id, &buf[..[1, 100, 1460, 5000, 40_000][r.below(5)]], now)),
                6 => drop(s.send_to(id, &buf[..[0, 1, 1472, 1473, 9000, 40_000][r.below(6)]], to, now)),
                7..=10 => drop(s.recv_from(id, &mut buf[..[0, 1, 700, 40_000][r.below(4)]], r.one_in(4), now)),
                11 | 12 => drop(s.accept(id)),
                13 => drop(s.shutdown(id, r.below(4) as u32, now)),
                14 => drop(s.close(id, now)),
                15 => drop(s.abort(id, now)),
                16 => drop(s.set_buffers(id, Some(r.odd() as usize % 200_000), Some(r.odd() as usize % 200_000))),
                17 => drop(s.send_urgent(id, &buf[..1 + r.below(3)], now)),
                18 => drop((s.recv_urgent(id, r.one_in(2)), s.at_mark(id), s.available(id), s.ready(id))),
                19 => {
                    let _ = s.set_tcp_flag(id, [TcpFlag::NoDelay, TcpFlag::KeepAlive, TcpFlag::OobInline][r.below(3)], r.one_in(2));
                    s.set_keepalive_timing(Keepalive { idle: r.below(5000) as u64, interval: r.below(1000) as u64, count: r.below(4) as u32 });
                }
                20 => {
                    let _ = s.resolve_start(["host.example", "", "a..b", "x"][r.below(4)], now);
                    let _ = s.set_group(id, Ipv4::new(224, 0, 0, 9), Ipv4::new(0, 0, 0, 0), r.one_in(2), now);
                }
                _ => {
                    let _ = s.set_mtu(1, r.odd() as usize % 3000);
                    let _ = (s.describe(1), s.routes(), s.arp_list(), s.tcp_details(id), s.take_log(), s.take_events());
                }
            }
        }
        for round in 0.. {
            assert!(round < 3000, "frames keep flowing");
            let mut moved = false;
            for from_a in [true, false] {
                while let Some((_, f)) = if from_a { a.take_frame() } else { b.take_frame() } {
                    moved = true;
                    let answer = if from_a { serve(&f, &mut r) } else { None };
                    if old.len() < 60 {
                        old.push(f.clone());
                    } else if r.one_in(4) {
                        old[r.below(60)] = f.clone();
                    }
                    for (mut f, to_a) in [(f, !from_a)].into_iter().chain(answer.map(|f| (f, true))) {
                        if r.one_in(30) {
                            continue;
                        }
                        // Only A is under attack: B has to go on talking.
                        if to_a && wild != 0 && r.one_in([1, 12, 3][wild]) {
                            damage(&mut f, &mut r);
                        }
                        if to_a { a.receive(ia, &f, now) } else { b.receive(ib, &f, now) }
                    }
                }
            }
            if !moved {
                break;
            }
        }
        // Something from earlier again, changed; or noise.
        if r.one_in(2) && !old.is_empty() {
            let mut f = old[r.below(old.len())].clone();
            damage(&mut f, &mut r);
            f.resize(f.len().max(14), 0);
            f[..6].copy_from_slice(&MAC_A);
            a.receive(ia, &f, now);
        }
        now = now.saturating_add([0, 1, 10, 250, 3000, 70_000][r.below(6)]);
        a.poll(now);
        b.poll(now);
        let _ = a.next_timer();
    }
    let ids: Vec<usize> = a.sockets_with_ids().iter().map(|x| x.0).collect();
    ids.into_iter().for_each(|i| { let _ = a.abort(i, now); });
}
