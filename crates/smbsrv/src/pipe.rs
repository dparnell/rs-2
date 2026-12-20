//! The named pipes of IPC$: the server service (srvsvc: the share list)
//! and the workstation service (wkssvc), over DCE/RPC with NDR.

use alloc::string::String;
use alloc::vec::Vec;

use smb::wire::{slice, u16_at, u32_at, upper, utf16, Buf};

use crate::host::{Kind, Share};

const NDR: [u8; 16] = [0x04, 0x5d, 0x88, 0x8a, 0xeb, 0x1c, 0xc9, 0x11, 0x9f, 0xe8, 0x08, 0x00, 0x2b, 0x10, 0x48, 0x60];
const SRVSVC: [u8; 16] = [0xc8, 0x4f, 0x32, 0x4b, 0x70, 0x16, 0xd3, 0x01, 0x12, 0x78, 0x5a, 0x47, 0xbf, 0x6e, 0xe1, 0x88];
const WKSSVC: [u8; 16] = [0x98, 0xd0, 0xff, 0x6b, 0x12, 0xa1, 0x10, 0x36, 0x98, 0x33, 0x46, 0xc3, 0xf8, 0x7e, 0x34, 0x5a];

/// Longest fragment sent.
const FRAGMENT: usize = 4280;
/// Most a client may write for one request.
const MAX_REQUEST: usize = 64 << 10;

const NERR_NET_NAME_NOT_FOUND: u32 = 2310;
const ERROR_INVALID_LEVEL: u32 = 124;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Service {
    Server,
    Workstation,
}

pub struct Pipe {
    service: Service,
    /// A request not complete yet, and answers not read yet.
    inp: Vec<u8>,
    out: Vec<u8>,
    stub: Vec<u8>,
}

/// What the services tell.
pub struct About {
    pub name: String,
    pub domain: String,
    pub shares: Vec<Share>,
}

struct Ndr<'a>(&'a [u8], usize);

impl Ndr<'_> {
    fn u32(&mut self) -> u32 {
        self.1 = (self.1 + 3) & !3;
        let v = u32_at(self.0, self.1);
        self.1 += 4;
        v
    }
    /// The string of a [unique, string] wchar_t*.
    fn opt_string(&mut self) -> String {
        if self.u32() == 0 { String::new() } else { self.string() }
    }
    fn string(&mut self) -> String {
        let _ = (self.u32(), self.u32());
        let n = (self.u32() as usize).min(1024);
        let s = smb::wire::from_utf16(slice(self.0, self.1, n * 2));
        self.1 += n * 2;
        s
    }
}

fn string(b: &mut Buf, s: &str) {
    let mut w = utf16(s);
    w.extend_from_slice(&[0, 0]);
    let n = (w.len() / 2) as u32;
    b.align(4).u32(n).u32(0).u32(n).bytes(&w).align(4);
}

impl Pipe {
    /// The pipe of this name, if there is one.
    pub fn open(name: &str) -> Option<Pipe> {
        let service = match upper(name.trim_start_matches('\\')).as_str() {
            "SRVSVC" => Service::Server,
            "WKSSVC" => Service::Workstation,
            _ => return None,
        };
        Some(Pipe { service, inp: Vec::new(), out: Vec::new(), stub: Vec::new() })
    }

    /// Data from the client; false: nonsense, the pipe is broken.
    pub fn write(&mut self, d: &[u8], about: &dyn Fn() -> About) -> bool {
        if self.inp.len() + self.stub.len() + d.len() > MAX_REQUEST {
            return false;
        }
        self.inp.extend_from_slice(d);
        while self.inp.len() >= 16 {
            let n = u16_at(&self.inp, 8) as usize;
            if n < 16 || self.inp[0] != 5 {
                return false;
            }
            if self.inp.len() < n {
                break;
            }
            let pdu: Vec<u8> = self.inp.drain(..n).collect();
            self.pdu(&pdu, about);
        }
        true
    }

    /// Up to `max` bytes of an answer, and whether more of the same
    /// message is left.
    pub fn read(&mut self, max: usize) -> (Vec<u8>, bool) {
        let n = if self.out.len() >= 10 { (u16_at(&self.out, 8) as usize).min(self.out.len()) } else { self.out.len() };
        let take = n.min(max);
        let more = take < self.out.len();
        (self.out.drain(..take).collect(), more)
    }

    pub fn empty(&self) -> bool {
        self.out.is_empty()
    }

    /// Everything there is (a transceive answers in one piece).
    pub fn read_all(&mut self, max: usize) -> (Vec<u8>, bool) {
        let take = self.out.len().min(max);
        let more = take < self.out.len();
        (self.out.drain(..take).collect(), more)
    }

    fn send(&mut self, typ: u8, flags: u8, call: u32, body: &[u8]) {
        let mut b = Buf::new();
        b.u8(5).u8(0).u8(typ).u8(flags).bytes(&[0x10, 0, 0, 0]).u16(16 + body.len() as u16).u16(0).u32(call).bytes(body);
        self.out.extend_from_slice(&b.0);
    }

    fn pdu(&mut self, p: &[u8], about: &dyn Fn() -> About) {
        let call = u32_at(p, 12);
        match p[2] {
            // BIND, ALTER_CONTEXT: every context offered gets a result.
            11 | 14 => {
                let iface = if self.service == Service::Server { SRVSVC } else { WKSSVC };
                let mut r = Buf::new();
                r.u16(FRAGMENT as u16).u16(FRAGMENT as u16).u32(0x1234);
                let name: &[u8] = if self.service == Service::Server { b"\\PIPE\\srvsvc\0" } else { b"\\PIPE\\wkssvc\0" };
                r.u16(name.len() as u16).bytes(name);
                // Aligned as the whole message is: 16 bytes are in front.
                r.align(4);
                let n = slice(p, 24, 1).first().copied().unwrap_or(0) as usize;
                r.u8(n as u8).zeros(3);
                let mut at = 28;
                let mut taken = false;
                for _ in 0..n {
                    let syntaxes = slice(p, at + 2, 1).first().copied().unwrap_or(0) as usize;
                    let ours = slice(p, at + 4, 16) == iface;
                    let ndr = (0..syntaxes).any(|i| slice(p, at + 24 + i * 20, 16) == NDR);
                    if ours && ndr && !taken {
                        taken = true;
                        r.u16(0).u16(0).bytes(&NDR).u32(2);
                    } else {
                        // Provider rejection: abstract, or transfer syntax
                        // not supported.
                        r.u16(2).u16(if ours { 2 } else { 1 }).zeros(20);
                    }
                    at += 24 + syntaxes * 20;
                }
                self.send(if p[2] == 11 { 12 } else { 15 }, 3, call, &r.0);
            }
            // REQUEST.
            0 => {
                // The first fragment starts the stub, the last ends it.
                if p[3] & 1 != 0 {
                    self.stub.clear();
                }
                let start = if p[3] & 0x80 != 0 { 40 } else { 24 };
                self.stub.extend_from_slice(p.get(start..).unwrap_or(&[]));
                if p[3] & 2 == 0 {
                    return;
                }
                let stub = core::mem::take(&mut self.stub);
                match self.call(u16_at(p, 22), &stub, about()) {
                    Some(r) => {
                        let mut parts = r.chunks(FRAGMENT - 24).peekable();
                        let mut first = 1;
                        while let Some(c) = parts.next() {
                            let last = if parts.peek().is_none() { 2 } else { 0 };
                            let mut b = Buf::new();
                            b.u32(c.len() as u32).u16(u16_at(p, 20)).u16(0).bytes(c);
                            self.send(2, first | last, call, &b.0);
                            first = 0;
                        }
                    }
                    None => {
                        // FAULT: nca_s_op_rng_error.
                        let mut b = Buf::new();
                        b.u32(0).u16(u16_at(p, 20)).u16(0).u32(0x1c01_0002).u32(0);
                        self.send(3, 3, call, &b.0);
                    }
                }
            }
            _ => {}
        }
    }

    fn call(&self, op: u16, stub: &[u8], about: About) -> Option<Vec<u8>> {
        let mut r = Ndr(stub, 0);
        let _server = r.opt_string();
        let mut b = Buf::new();
        match (self.service, op) {
            // NetrShareEnum, NetrShareEnumSticky.
            (Service::Server, 15 | 36) => {
                let level = r.u32();
                let shares = all_shares(&about);
                if level > 2 {
                    b.u32(level).u32(level).u32(0).u32(0).u32(0).u32(ERROR_INVALID_LEVEL);
                    return Some(b.0);
                }
                b.u32(level).u32(level).u32(0x20000).u32(shares.len() as u32).u32(0x20004).u32(shares.len() as u32);
                records(&mut b, level, &shares);
                b.align(4).u32(shares.len() as u32).u32(0).u32(0);
            }
            // NetrShareGetInfo.
            (Service::Server, 16) => {
                let name = upper(&r.string());
                let level = r.u32();
                let found = all_shares(&about).into_iter().find(|s| upper(&s.0) == name);
                match (found, level) {
                    (Some(s), 0..=2) => {
                        b.u32(level).u32(0x20000);
                        records(&mut b, level, &[s]);
                        b.align(4).u32(0);
                    }
                    (Some(_), 1005) => {
                        b.u32(level).u32(0x20000).u32(0).u32(0);
                    }
                    (Some(_), _) => {
                        b.u32(level).u32(0).u32(ERROR_INVALID_LEVEL);
                    }
                    (None, _) => {
                        b.u32(level).u32(0).u32(NERR_NET_NAME_NOT_FOUND);
                    }
                }
            }
            // NetrServerGetInfo: OS/2's platform number is 400, but the
            // callers understand 500 (NT).
            (Service::Server, 21) => {
                let level = r.u32();
                match level {
                    100 => {
                        b.u32(level).u32(0x20000).u32(500).u32(0x20004);
                        string(&mut b, &about.name);
                        b.u32(0);
                    }
                    101 => {
                        b.u32(level).u32(0x20000).u32(500).u32(0x20004).u32(6).u32(1).u32(3).u32(0x20008);
                        string(&mut b, &about.name);
                        string(&mut b, "");
                        b.u32(0);
                    }
                    _ => {
                        b.u32(level).u32(0).u32(ERROR_INVALID_LEVEL);
                    }
                }
            }
            // NetrWkstaGetInfo.
            (Service::Workstation, 0) => {
                let level = r.u32();
                if level == 100 {
                    b.u32(level).u32(0x20000).u32(500).u32(0x20004).u32(0x20008).u32(6).u32(1);
                    string(&mut b, &about.name);
                    string(&mut b, &about.domain);
                    b.u32(0);
                } else {
                    b.u32(level).u32(0).u32(ERROR_INVALID_LEVEL);
                }
            }
            _ => return None,
        }
        Some(b.0)
    }
}

/// Name, type, remark; IPC$ is always there.
fn all_shares(a: &About) -> Vec<(String, u32, String)> {
    let mut v: Vec<(String, u32, String)> = a.shares.iter().map(|s| (s.name.clone(), if s.kind == Kind::Printer { 1 } else { 0 }, s.remark.clone())).collect();
    v.push(("IPC$".into(), 0x8000_0003, "Remote IPC".into()));
    v
}

/// SHARE_INFO_0/1/2 records, then their strings.
fn records(b: &mut Buf, level: u32, v: &[(String, u32, String)]) {
    let mut id = 0x20100;
    let mut next = || {
        id += 4;
        id
    };
    for (_, typ, _) in v {
        b.u32(next());
        if level >= 1 {
            b.u32(*typ).u32(next());
        }
        if level == 2 {
            // Permissions, unlimited users, how many now; where the folder
            // is here is nobody's business, nor a password.
            b.u32(0).u32(0xffff_ffff).u32(1).u32(next()).u32(0);
        }
    }
    for (name, _, remark) in v {
        string(b, name);
        if level >= 1 {
            string(b, remark);
        }
        if level == 2 {
            string(b, "");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn share_list() {
        let about = || About {
            name: "RS2".into(),
            domain: "WG".into(),
            shares: (0..200).map(|i| Share { name: alloc::format!("S{i}"), kind: Kind::Disk, remark: "a remark that takes some room".into() }).collect(),
        };
        let mut p = Pipe::open("\\srvsvc").unwrap();
        assert!(p.write(&smb::rpc::bind_srvsvc(1), &about));
        smb::rpc::check_bind_ack(&p.read(65536).0).unwrap();
        // In two pieces, and the answer in several fragments.
        let q = smb::rpc::net_share_enum(2, "RS2");
        assert!(p.write(&q[..30], &about));
        assert!(p.empty());
        assert!(p.write(&q[30..], &about));
        let v = smb::rpc::parse_share_enum(&p.read_all(1 << 20).0).unwrap();
        assert_eq!((v.len(), v[7].name.as_str(), v[200].typ), (201, "S7", 0x8000_0003));
        // Cut or changed requests are only refused.
        for i in 0..q.len() {
            let mut z = q.clone();
            z[i] ^= 0xff;
            let mut p = Pipe::open("srvsvc").unwrap();
            p.write(&z, &about);
        }
        assert!(Pipe::open("spoolss").is_none());
    }
}
