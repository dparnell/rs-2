//! The client against a small in-memory 9P2000.L server.

use super::*;
use std::collections::BTreeMap;
use std::string::ToString;
use std::vec;

#[derive(Default)]
struct Server {
    /// Path ("" = root, "a/b") → contents (None: a directory).
    nodes: BTreeMap<String, Option<Vec<u8>>>,
    fids: BTreeMap<u32, String>,
    msize: u32,
}

fn join(d: &str, n: &str) -> String {
    if d.is_empty() { n.to_string() } else { std::format!("{d}/{n}") }
}

fn qid_of(path: &str, dir: bool) -> Vec<u8> {
    let mut v = vec![if dir { 0x80 } else { 0 }];
    v.extend_from_slice(&0u32.to_le_bytes());
    let h = path.bytes().fold(7u64, |h, b| h.wrapping_mul(31).wrapping_add(b as u64));
    v.extend_from_slice(&h.to_le_bytes());
    v
}

impl Server {
    fn new() -> Self {
        let mut s = Server { msize: 4096, ..Default::default() };
        s.nodes.insert(String::new(), None);
        s.nodes.insert("docs".into(), None);
        s.nodes.insert("hello.txt".into(), Some(b"Hello, 9P!\n".to_vec()));
        s.nodes.insert("docs/big.bin".into(), Some((0..20000u32).map(|i| (i % 251) as u8).collect()));
        s
    }
    fn children(&self, d: &str) -> Vec<(String, bool)> {
        self.nodes
            .iter()
            .filter(|(k, _)| !k.is_empty() && match k.rsplit_once('/') { Some((p, _)) => p == d, None => d.is_empty() })
            .map(|(k, v)| (k.rsplit('/').next().unwrap().to_string(), v.is_none()))
            .collect()
    }
    fn handle(&mut self, req: &[u8]) -> core::result::Result<(u8, Vec<u8>), u32> {
        let ty = req[4];
        let mut r = In::new(req, 7);
        let mut out = Vec::new();
        let path = |s: &Self, fid: u32| s.fids.get(&fid).cloned().ok_or(errno::EINVAL);
        match ty {
            msg::TVERSION => {
                let m = r.u32()?.min(self.msize);
                self.msize = m;
                out.extend_from_slice(&m.to_le_bytes());
                let v = b"9P2000.L";
                out.extend_from_slice(&(v.len() as u16).to_le_bytes());
                out.extend_from_slice(v);
            }
            msg::TATTACH => {
                let fid = r.u32()?;
                self.fids.insert(fid, String::new());
                out.extend(qid_of("", true));
            }
            msg::TWALK => {
                let (fid, nf, n) = (r.u32()?, r.u32()?, r.u16()?);
                let mut p = path(self, fid)?;
                let mut qids = Vec::new();
                let mut count = 0u16;
                for i in 0..n {
                    let name = r.str()?;
                    let np = join(&p, &name);
                    match self.nodes.get(&np) {
                        Some(v) => {
                            qids.extend(qid_of(&np, v.is_none()));
                            count += 1;
                            p = np;
                        }
                        None if i == 0 => return Err(errno::ENOENT),
                        None => break,
                    }
                }
                if count == n {
                    self.fids.insert(nf, p);
                }
                out.extend_from_slice(&count.to_le_bytes());
                out.extend(qids);
            }
            msg::TCLUNK => {
                self.fids.remove(&r.u32()?);
            }
            msg::TGETATTR => {
                let p = path(self, r.u32()?)?;
                let node = self.nodes.get(&p).ok_or(errno::ENOENT)?;
                out.extend_from_slice(&0x3fffu64.to_le_bytes());
                out.extend(qid_of(&p, node.is_none()));
                let mode: u32 = if node.is_none() { 0o040755 } else { 0o100644 };
                out.extend_from_slice(&mode.to_le_bytes());
                out.extend_from_slice(&[0; 8]);
                out.extend_from_slice(&[0; 16]);
                let size = node.as_ref().map_or(0, |d| d.len() as u64);
                out.extend_from_slice(&size.to_le_bytes());
                out.extend_from_slice(&[0; 16]);
                for t in [1000u64, 0, 2000, 0, 3000, 0, 0, 0, 0, 0] {
                    out.extend_from_slice(&t.to_le_bytes());
                }
            }
            msg::TLOPEN => {
                let p = path(self, r.u32()?)?;
                let flags = r.u32()?;
                if flags & oflag::TRUNC != 0 {
                    if let Some(Some(d)) = self.nodes.get_mut(&p) {
                        d.clear();
                    }
                }
                let dir = self.nodes.get(&p).ok_or(errno::ENOENT)?.is_none();
                out.extend(qid_of(&p, dir));
                out.extend_from_slice(&0u32.to_le_bytes());
            }
            msg::TLCREATE => {
                let fid = r.u32()?;
                let name = r.str()?;
                let np = join(&path(self, fid)?, &name);
                if self.nodes.contains_key(&np) {
                    return Err(errno::EEXIST);
                }
                self.nodes.insert(np.clone(), Some(Vec::new()));
                self.fids.insert(fid, np.clone());
                out.extend(qid_of(&np, false));
                out.extend_from_slice(&0u32.to_le_bytes());
            }
            msg::TREAD => {
                let p = path(self, r.u32()?)?;
                let (off, n) = (r.u64()? as usize, r.u32()? as usize);
                let d = self.nodes.get(&p).cloned().flatten().ok_or(errno::EISDIR)?;
                let s = &d[off.min(d.len())..(off + n).min(d.len())];
                out.extend_from_slice(&(s.len() as u32).to_le_bytes());
                out.extend_from_slice(s);
            }
            msg::TWRITE => {
                let p = path(self, r.u32()?)?;
                let (off, n) = (r.u64()? as usize, r.u32()? as usize);
                let data = r.rest()[..n].to_vec();
                let d = self.nodes.get_mut(&p).and_then(|d| d.as_mut()).ok_or(errno::EISDIR)?;
                if d.len() < off + n {
                    d.resize(off + n, 0);
                }
                d[off..off + n].copy_from_slice(&data);
                out.extend_from_slice(&(n as u32).to_le_bytes());
            }
            msg::TREADDIR => {
                let p = path(self, r.u32()?)?;
                let (off, count) = (r.u64()? as usize, r.u32()? as usize);
                let mut data = Vec::new();
                // Two entries a reply, to make the client loop.
                for (i, (name, dir)) in self.children(&p).into_iter().enumerate().skip(off).take(2) {
                    let mut e = qid_of(&join(&p, &name), dir);
                    e.extend_from_slice(&((i + 1) as u64).to_le_bytes());
                    e.push(if dir { 4 } else { 8 });
                    e.extend_from_slice(&(name.len() as u16).to_le_bytes());
                    e.extend_from_slice(name.as_bytes());
                    if data.len() + e.len() > count {
                        break;
                    }
                    data.extend(e);
                }
                out.extend_from_slice(&(data.len() as u32).to_le_bytes());
                out.extend(data);
            }
            msg::TMKDIR => {
                let p = path(self, r.u32()?)?;
                let np = join(&p, &r.str()?);
                if self.nodes.contains_key(&np) {
                    return Err(errno::EEXIST);
                }
                self.nodes.insert(np.clone(), None);
                out.extend(qid_of(&np, true));
            }
            msg::TUNLINKAT => {
                let p = path(self, r.u32()?)?;
                let np = join(&p, &r.str()?);
                let flags = r.u32()?;
                match self.nodes.get(&np) {
                    None => return Err(errno::ENOENT),
                    Some(None) if flags & AT_REMOVEDIR == 0 => return Err(errno::EISDIR),
                    Some(None) if !self.children(&np).is_empty() => return Err(errno::ENOTEMPTY),
                    _ => {}
                }
                self.nodes.remove(&np);
            }
            msg::TRENAMEAT => {
                let op = join(&path(self, r.u32()?)?, &r.str()?);
                let np = join(&path(self, r.u32()?)?, &r.str()?);
                let v = self.nodes.remove(&op).ok_or(errno::ENOENT)?;
                self.nodes.insert(np, v);
            }
            msg::TSETATTR => {
                let p = path(self, r.u32()?)?;
                let valid = r.u32()?;
                r.u32()?;
                r.u32()?;
                r.u32()?;
                let size = r.u64()? as usize;
                if valid & setattr::SIZE != 0 {
                    if let Some(Some(d)) = self.nodes.get_mut(&p) {
                        d.resize(size, 0);
                    }
                }
            }
            msg::TSTATFS => {
                for x in [0u32, 4096] {
                    out.extend_from_slice(&x.to_le_bytes());
                }
                for x in [1000u64, 600, 500] {
                    out.extend_from_slice(&x.to_le_bytes());
                }
            }
            _ => return Err(errno::EINVAL),
        }
        Ok((ty + 1, out))
    }
}

impl Transport for &mut Server {
    fn rpc(&mut self, req: &[u8], resp: &mut Vec<u8>) -> Result<()> {
        assert_eq!(u32::from_le_bytes(req[0..4].try_into().unwrap()) as usize, req.len());
        assert!(req.len() <= self.msize as usize);
        let (ty, body) = match self.handle(req) {
            Ok(x) => x,
            Err(e) => (msg::RLERROR, e.to_le_bytes().to_vec()),
        };
        resp.extend_from_slice(&((body.len() + 7) as u32).to_le_bytes());
        resp.push(ty);
        resp.extend_from_slice(&req[5..7]);
        resp.extend(body);
        Ok(())
    }
}

fn read_all<T: Transport>(c: &mut Client<T>, path: &[&str]) -> Vec<u8> {
    let (f, _) = c.walk(c.root, path).unwrap();
    c.lopen(f, oflag::RDONLY).unwrap();
    let mut out = Vec::new();
    let mut buf = vec![0; 10000];
    loop {
        let n = c.read(f, out.len() as u64, &mut buf).unwrap();
        if n == 0 {
            break;
        }
        out.extend_from_slice(&buf[..n]);
    }
    c.clunk(f);
    out
}

#[test]
fn browse_and_read() {
    let mut s = Server::new();
    let mut c = Client::connect(&mut s, 8192, "rs2", "").unwrap();
    assert_eq!(c.msize, 4096);
    let (d, q) = c.walk(c.root, &[]).unwrap();
    assert!(q.is_none());
    c.lopen(d, oflag::RDONLY | oflag::DIRECTORY).unwrap();
    let names: Vec<_> = c.readdir(d).unwrap().into_iter().map(|e| e.name).collect();
    assert_eq!(names, ["docs", "hello.txt"]);
    c.clunk(d);
    assert_eq!(read_all(&mut c, &["hello.txt"]), b"Hello, 9P!\n");
    let big = read_all(&mut c, &["docs", "big.bin"]);
    assert_eq!(big.len(), 20000);
    assert!(big.iter().enumerate().all(|(i, &b)| b == (i % 251) as u8));
    let (f, q) = c.walk(c.root, &["docs"]).unwrap();
    assert!(q.unwrap().is_dir());
    let a = c.getattr(f).unwrap();
    assert!(a.is_dir());
    assert_eq!(a.mtime, 2000);
    c.clunk(f);
    assert_eq!(c.walk(c.root, &["docs", "nope"]).unwrap_err(), errno::ENOENT);
    assert_eq!(c.walk(c.root, &["nope"]).unwrap_err(), errno::ENOENT);
    assert_eq!(c.statfs(c.root).unwrap().bavail, 500);
}

#[test]
fn create_write_rename_delete() {
    let mut s = Server::new();
    {
        let mut c = Client::connect(&mut s, 4096, "rs2", "").unwrap();
        let (d, _) = c.walk(c.root, &["docs"]).unwrap();
        c.lcreate(d, "new.txt", oflag::RDWR | oflag::CREAT | oflag::EXCL, 0o644).unwrap();
        let data: Vec<u8> = (0..9000u32).map(|i| i as u8).collect();
        let mut off = 0;
        while off < data.len() {
            off += c.write(d, off as u64, &data[off..]).unwrap();
        }
        c.clunk(d);
        assert_eq!(read_all(&mut c, &["docs", "new.txt"]), data);
        let (dd, _) = c.walk(c.root, &["docs"]).unwrap();
        assert_eq!(c.lcreate(dd, "new.txt", oflag::CREAT | oflag::EXCL, 0o644).unwrap_err(), errno::EEXIST);
        c.mkdir(dd, "sub", 0o755).unwrap();
        c.renameat(dd, "new.txt", c.root, "moved.txt").unwrap();
        assert_eq!(c.unlinkat(c.root, "docs", AT_REMOVEDIR).unwrap_err(), errno::ENOTEMPTY);
        c.unlinkat(dd, "sub", AT_REMOVEDIR).unwrap();
        let (f, _) = c.walk(c.root, &["moved.txt"]).unwrap();
        c.setattr(f, setattr::SIZE, 0, 10, 0, 0).unwrap();
        assert_eq!(c.getattr(f).unwrap().size, 10);
        c.clunk(f);
        c.clunk(dd);
        c.unlinkat(c.root, "moved.txt", 0).unwrap();
    }
    assert!(!s.nodes.contains_key("moved.txt"));
    assert!(!s.nodes.contains_key("docs/sub"));
    // Only the root fid is left.
    assert_eq!(s.fids.len(), 1);
}
