//! The client against a small in-memory FUSE server.

use super::*;
use std::collections::BTreeMap;
use std::string::ToString;
use std::vec;

struct Server {
    /// Node → (parent, name, contents; None: a directory).
    nodes: BTreeMap<u64, (u64, String, Option<Vec<u8>>)>,
    lookups: BTreeMap<u64, u64>,
    next: u64,
    max_write: u32,
}

const ENOENT: i32 = 2;
const EEXIST: i32 = 17;
const ENOTEMPTY: i32 = 39;

impl Server {
    fn new() -> Self {
        let mut s = Server { nodes: BTreeMap::new(), lookups: BTreeMap::new(), next: 2, max_write: 8192 };
        s.nodes.insert(ROOT, (0, String::new(), None));
        let d = s.add(ROOT, "docs", None);
        s.add(ROOT, "hello.txt", Some(b"Hello, FUSE!\n".to_vec()));
        s.add(d, "big.bin", Some((0..50000u32).map(|i| (i % 253) as u8).collect()));
        s
    }
    fn add(&mut self, dir: u64, name: &str, data: Option<Vec<u8>>) -> u64 {
        let n = self.next;
        self.next += 1;
        self.nodes.insert(n, (dir, name.to_string(), data));
        n
    }
    fn find(&self, dir: u64, name: &str) -> Option<u64> {
        self.nodes.iter().find(|(_, (p, n, _))| *p == dir && n == name).map(|(k, _)| *k)
    }
    fn attr(&self, n: u64) -> Vec<u8> {
        let (_, _, d) = &self.nodes[&n];
        let mut a = vec![0u8; 88];
        a[0..8].copy_from_slice(&n.to_le_bytes());
        a[8..16].copy_from_slice(&(d.as_ref().map_or(0, |d| d.len()) as u64).to_le_bytes());
        a[32..40].copy_from_slice(&1234u64.to_le_bytes());
        let mode: u32 = if d.is_none() { 0o040755 } else { 0o100644 };
        a[60..64].copy_from_slice(&mode.to_le_bytes());
        a
    }
    fn entry(&mut self, n: u64) -> Vec<u8> {
        *self.lookups.entry(n).or_default() += 1;
        let mut e = vec![0u8; 40];
        e[0..8].copy_from_slice(&n.to_le_bytes());
        e.extend(self.attr(n));
        e
    }
    fn handle(&mut self, op: u32, node: u64, a: &[u8]) -> core::result::Result<Vec<u8>, i32> {
        let name = |o: usize| {
            let s = &a[o..];
            let z = s.iter().position(|&b| b == 0).unwrap();
            (String::from_utf8(s[..z].to_vec()).unwrap(), o + z + 1)
        };
        Ok(match op {
            op::INIT => {
                let mut r = vec![0u8; 64];
                r[0..4].copy_from_slice(&7u32.to_le_bytes());
                r[4..8].copy_from_slice(&31u32.to_le_bytes());
                r[20..24].copy_from_slice(&self.max_write.to_le_bytes());
                r
            }
            op::LOOKUP => {
                let n = self.find(node, &name(0).0).ok_or(ENOENT)?;
                self.entry(n)
            }
            op::GETATTR => {
                let mut r = vec![0u8; 16];
                r.extend(self.attr(node));
                r
            }
            op::SETATTR => {
                let valid = le32(a, 0);
                if valid & fattr::SIZE != 0 {
                    let size = le64(a, 16) as usize;
                    self.nodes.get_mut(&node).unwrap().2.as_mut().unwrap().resize(size, 0);
                }
                let mut r = vec![0u8; 16];
                r.extend(self.attr(node));
                r
            }
            op::OPEN | op::OPENDIR => {
                let mut r = vec![0u8; 16];
                r[0..8].copy_from_slice(&(node + 100).to_le_bytes());
                r
            }
            op::RELEASE | op::RELEASEDIR => {
                assert_eq!(le64(a, 0), node + 100);
                vec![]
            }
            op::READ => {
                let (off, n) = (le64(a, 8) as usize, le32(a, 16) as usize);
                let d = self.nodes[&node].2.as_ref().unwrap();
                d[off.min(d.len())..(off + n).min(d.len())].to_vec()
            }
            op::WRITE => {
                let (off, n) = (le64(a, 8) as usize, le32(a, 16) as usize);
                assert!(n <= self.max_write as usize);
                let data = a[40..40 + n].to_vec();
                let d = self.nodes.get_mut(&node).unwrap().2.as_mut().unwrap();
                if d.len() < off + n {
                    d.resize(off + n, 0);
                }
                d[off..off + n].copy_from_slice(&data);
                let mut r = vec![0u8; 8];
                r[0..4].copy_from_slice(&(n as u32).to_le_bytes());
                r
            }
            op::READDIR => {
                let off = le64(a, 8) as usize;
                let kids: Vec<(u64, String, bool)> =
                    self.nodes.iter().filter(|(_, (p, _, _))| *p == node).map(|(k, (_, n, d))| (*k, n.clone(), d.is_none())).collect();
                let mut r = Vec::new();
                // ".", "..", then one entry a reply.
                let all: Vec<(u64, String, bool)> = [(node, ".".to_string(), true), (node, "..".to_string(), true)].into_iter().chain(kids).collect();
                for (i, (ino, n, dir)) in all.into_iter().enumerate().skip(off).take(if off == 0 { 3 } else { 1 }) {
                    r.extend_from_slice(&ino.to_le_bytes());
                    r.extend_from_slice(&((i + 1) as u64).to_le_bytes());
                    r.extend_from_slice(&(n.len() as u32).to_le_bytes());
                    r.extend_from_slice(&(if dir { 4u32 } else { 8 }).to_le_bytes());
                    r.extend_from_slice(n.as_bytes());
                    while r.len() % 8 != 0 {
                        r.push(0);
                    }
                }
                r
            }
            op::CREATE => {
                let (n, _) = name(16);
                if self.find(node, &n).is_some() {
                    return Err(EEXIST);
                }
                let id = self.add(node, &n, Some(Vec::new()));
                let mut r = self.entry(id);
                r.extend_from_slice(&(id + 100).to_le_bytes());
                r.extend_from_slice(&[0; 8]);
                r
            }
            op::MKDIR => {
                let (n, _) = name(8);
                if self.find(node, &n).is_some() {
                    return Err(EEXIST);
                }
                let id = self.add(node, &n, None);
                self.entry(id)
            }
            op::UNLINK | op::RMDIR => {
                let n = self.find(node, &name(0).0).ok_or(ENOENT)?;
                if self.nodes.values().any(|(p, _, _)| *p == n) {
                    return Err(ENOTEMPTY);
                }
                self.nodes.remove(&n);
                vec![]
            }
            op::RENAME => {
                let nd = le64(a, 0);
                let (on, p) = name(8);
                let (nn, _) = name(p);
                let n = self.find(node, &on).ok_or(ENOENT)?;
                let e = self.nodes.get_mut(&n).unwrap();
                e.0 = nd;
                e.1 = nn;
                vec![]
            }
            op::STATFS => {
                let mut r = vec![0u8; 80];
                r[0..8].copy_from_slice(&100u64.to_le_bytes());
                r[16..24].copy_from_slice(&40u64.to_le_bytes());
                r[40..44].copy_from_slice(&4096u32.to_le_bytes());
                r
            }
            op::FSYNC => vec![],
            _ => return Err(38),
        })
    }
}

impl Transport for &mut Server {
    fn rpc(&mut self, req: &[u8], resp: &mut Vec<u8>, room: usize) -> Result<()> {
        assert_eq!(le32(req, 0) as usize, req.len());
        let (op, unique, node) = (le32(req, 4), le64(req, 8), le64(req, 16));
        if op == op::FORGET {
            assert_eq!(room, 0);
            let c = self.lookups.get_mut(&node).unwrap();
            *c -= le64(req, 40);
            return Ok(());
        }
        let (err, body) = match self.handle(op, node, &req[IN_HDR..]) {
            Ok(b) => (0, b),
            Err(e) => (-e, vec![]),
        };
        // As virtiofsd: a reply that does not fit is an error.
        assert!(OUT_HDR + body.len() <= room, "opcode {op}: {} bytes of reply, room for {room}", OUT_HDR + body.len());
        resp.extend_from_slice(&((OUT_HDR + body.len()) as u32).to_le_bytes());
        resp.extend_from_slice(&err.to_le_bytes());
        resp.extend_from_slice(&unique.to_le_bytes());
        resp.extend(body);
        Ok(())
    }
}

fn read_all<T: Transport>(c: &mut Client<T>, n: u64) -> Vec<u8> {
    let fh = c.open(n, 0).unwrap();
    let mut out = Vec::new();
    let mut buf = vec![0; 7000];
    loop {
        let k = c.read(n, fh, out.len() as u64, &mut buf).unwrap();
        if k == 0 {
            break;
        }
        out.extend_from_slice(&buf[..k]);
    }
    c.release(n, fh, false);
    out
}

#[test]
fn browse_and_read() {
    let mut s = Server::new();
    let mut c = Client::connect(&mut s, 64 * 1024).unwrap();
    assert_eq!(c.max_write, 8192);
    let names: Vec<_> = c.readdir(ROOT).unwrap().into_iter().map(|e| e.name).collect();
    assert_eq!(names, ["docs", "hello.txt"]);
    let (h, a) = c.lookup(ROOT, "hello.txt").unwrap();
    assert_eq!(a.size, 13);
    assert_eq!(a.mtime, 1234);
    assert_eq!(read_all(&mut c, h), b"Hello, FUSE!\n");
    c.forget(h, 1);
    let (d, a) = c.lookup(ROOT, "docs").unwrap();
    assert!(a.is_dir());
    let (b, _) = c.lookup(d, "big.bin").unwrap();
    let big = read_all(&mut c, b);
    assert!(big.len() == 50000 && big.iter().enumerate().all(|(i, &x)| x == (i % 253) as u8));
    assert_eq!(c.lookup(d, "nope").unwrap_err(), 2);
    assert_eq!(c.getattr(b).unwrap().size, 50000);
    assert_eq!(c.statfs().unwrap().bavail, 40);
    c.forget(b, 1);
    c.forget(d, 1);
    drop(c);
    assert!(s.lookups.values().all(|&n| n == 0));
}

#[test]
fn create_write_rename_delete() {
    let mut s = Server::new();
    let mut c = Client::connect(&mut s, 64 * 1024).unwrap();
    let (d, _) = c.lookup(ROOT, "docs").unwrap();
    let (n, fh, _) = c.create(d, "new.txt", 0o102, 0o644).unwrap();
    let data: Vec<u8> = (0..20000u32).map(|i| (i * 7) as u8).collect();
    let mut off = 0;
    while off < data.len() {
        off += c.write(n, fh, off as u64, &data[off..]).unwrap();
    }
    c.fsync(n, fh).unwrap();
    c.release(n, fh, false);
    assert_eq!(read_all(&mut c, n), data);
    assert_eq!(c.create(d, "new.txt", 0o302, 0o644).unwrap_err(), 17);
    assert_eq!(c.setattr(n, None, fattr::SIZE, 0, 5, 0, 0).unwrap().size, 5);
    c.forget(n, 1);
    let (sub, _) = c.mkdir(d, "sub", 0o755).unwrap();
    c.forget(sub, 1);
    c.rename(d, "new.txt", ROOT, "moved.txt").unwrap();
    assert_eq!(c.rmdir(ROOT, "docs").unwrap_err(), 39);
    c.rmdir(d, "sub").unwrap();
    c.unlink(ROOT, "moved.txt").unwrap();
    c.forget(d, 1);
    assert!(c.lookup(ROOT, "moved.txt").is_err());
}
