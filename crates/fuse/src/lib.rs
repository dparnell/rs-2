//! A FUSE client: the protocol virtio-fs carries (virtiofsd serving a
//! host folder). Each request is a `fuse_in_header` and its arguments;
//! the reply a `fuse_out_header` (a negative errno, or 0) and its
//! results. One request at a time over a [`Transport`] (the kernel's
//! virtqueue; a test server in the tests). Protocol 7.31; node 1 is the
//! root. Nodes from lookups are given back with [`Client::forget`].

#![no_std]

#[cfg(test)]
extern crate std;

extern crate alloc;

#[cfg(test)]
mod tests;

use alloc::string::String;
use alloc::vec::Vec;

/// Opcodes.
pub mod op {
    pub const LOOKUP: u32 = 1;
    pub const FORGET: u32 = 2;
    pub const GETATTR: u32 = 3;
    pub const SETATTR: u32 = 4;
    pub const MKDIR: u32 = 9;
    pub const UNLINK: u32 = 10;
    pub const RMDIR: u32 = 11;
    pub const RENAME: u32 = 12;
    pub const OPEN: u32 = 14;
    pub const READ: u32 = 15;
    pub const WRITE: u32 = 16;
    pub const STATFS: u32 = 17;
    pub const RELEASE: u32 = 18;
    pub const FSYNC: u32 = 20;
    pub const INIT: u32 = 26;
    pub const OPENDIR: u32 = 27;
    pub const READDIR: u32 = 28;
    pub const RELEASEDIR: u32 = 29;
    pub const CREATE: u32 = 35;
}

/// SETATTR valid bits.
pub mod fattr {
    pub const MODE: u32 = 1;
    pub const SIZE: u32 = 8;
    pub const ATIME: u32 = 16;
    pub const MTIME: u32 = 32;
    pub const FH: u32 = 64;
}

pub const ROOT: u64 = 1;
pub const IN_HDR: usize = 40;
pub const OUT_HDR: usize = 16;
const EPROTO: u32 = 71;
const EIO: u32 = 5;

pub type Result<T> = core::result::Result<T, u32>;

pub trait Transport {
    /// Send request `req` and receive the whole reply into `resp`,
    /// offering the server exactly `room` bytes for it (header
    /// included): virtiofsd fills a READ's reply room whatever size was
    /// asked for, and fails the read if that is more. `room` 0: no reply
    /// (FORGET).
    fn rpc(&mut self, req: &[u8], resp: &mut Vec<u8>, room: usize) -> Result<()>;
}

/// Reply room for requests whose results are small structures.
const SMALL: usize = OUT_HDR + 256;

#[derive(Debug, Clone, Copy, Default)]
pub struct Attr {
    pub ino: u64,
    pub size: u64,
    pub blocks: u64,
    pub atime: u64,
    pub mtime: u64,
    pub ctime: u64,
    pub mode: u32,
}

impl Attr {
    pub fn is_dir(&self) -> bool {
        self.mode & 0o170000 == 0o040000
    }

    fn parse(b: &[u8]) -> Result<Attr> {
        if b.len() < 88 {
            return Err(EPROTO);
        }
        Ok(Attr {
            ino: le64(b, 0),
            size: le64(b, 8),
            blocks: le64(b, 16),
            atime: le64(b, 24),
            mtime: le64(b, 32),
            ctime: le64(b, 40),
            mode: le32(b, 60),
        })
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct StatFs {
    pub blocks: u64,
    pub bfree: u64,
    pub bavail: u64,
    pub bsize: u32,
}

#[derive(Debug, Clone)]
pub struct DirEntry {
    pub ino: u64,
    pub ty: u32,
    pub name: String,
}

fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}

fn le64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

/// Request arguments under construction.
pub struct Args(Vec<u8>);

impl Args {
    fn new() -> Args {
        Args(Vec::with_capacity(128))
    }
    fn u32(mut self, x: u32) -> Self {
        self.0.extend_from_slice(&x.to_le_bytes());
        self
    }
    fn u64(mut self, x: u64) -> Self {
        self.0.extend_from_slice(&x.to_le_bytes());
        self
    }
    fn name(mut self, s: &str) -> Self {
        self.0.extend_from_slice(s.as_bytes());
        self.0.push(0);
        self
    }
    fn bytes(mut self, b: &[u8]) -> Self {
        self.0.extend_from_slice(b);
        self
    }
}

pub struct Client<T: Transport> {
    pub t: T,
    unique: u64,
    /// Largest WRITE the server takes, and our largest READ.
    pub max_write: u32,
    pub max_read: u32,
    resp: Vec<u8>,
}

impl<T: Transport> Client<T> {
    /// INIT. `max_io` bounds reads and writes (the transport's room).
    pub fn connect(t: T, max_io: u32) -> Result<Self> {
        let mut c = Client { t, unique: 0, max_write: 4096, max_read: max_io, resp: Vec::with_capacity(max_io as usize + 4096) };
        let a = Args::new().u32(7).u32(31).u32(0).u32(0);
        let r = c.call(op::INIT, 0, a)?;
        if r.len() < 24 || le32(r, 0) != 7 {
            return Err(EPROTO);
        }
        let mw = le32(r, 20);
        c.max_write = if mw >= 4096 { mw.min(max_io) } else { 4096 };
        Ok(c)
    }

    fn header(&mut self, opcode: u32, node: u64, len: usize) -> Vec<u8> {
        self.unique += 1;
        let mut v = Vec::with_capacity(len);
        v.extend_from_slice(&(len as u32).to_le_bytes());
        v.extend_from_slice(&opcode.to_le_bytes());
        v.extend_from_slice(&self.unique.to_le_bytes());
        v.extend_from_slice(&node.to_le_bytes());
        // uid, gid, pid, total_extlen, padding
        v.extend_from_slice(&[0; 16]);
        v
    }

    /// Send a request; the reply's results (after the out header).
    fn call(&mut self, opcode: u32, node: u64, a: Args) -> Result<&[u8]> {
        self.call_room(opcode, node, a, SMALL)
    }

    /// [`Client::call`] offering `room` bytes for the reply.
    fn call_room(&mut self, opcode: u32, node: u64, a: Args, room: usize) -> Result<&[u8]> {
        let mut req = self.header(opcode, node, IN_HDR + a.0.len());
        req.extend_from_slice(&a.0);
        self.resp.clear();
        self.t.rpc(&req, &mut self.resp, room)?;
        let r = &self.resp;
        if r.len() < OUT_HDR {
            return Err(EPROTO);
        }
        let len = (le32(r, 0) as usize).min(r.len());
        let error = le32(r, 4) as i32;
        if le64(r, 8) != self.unique {
            return Err(EPROTO);
        }
        if error != 0 {
            return Err(error.unsigned_abs());
        }
        Ok(&self.resp[OUT_HDR..len.max(OUT_HDR)])
    }

    fn entry(r: &[u8]) -> Result<(u64, Attr)> {
        if r.len() < 128 {
            return Err(EPROTO);
        }
        Ok((le64(r, 0), Attr::parse(&r[40..])?))
    }

    /// `name` in directory `dir`: its node (one lookup to forget) and
    /// attributes.
    pub fn lookup(&mut self, dir: u64, name: &str) -> Result<(u64, Attr)> {
        let r = self.call(op::LOOKUP, dir, Args::new().name(name))?;
        let (n, a) = Self::entry(r)?;
        // Node 0: a negative entry.
        if n == 0 {
            return Err(2);
        }
        Ok((n, a))
    }

    pub fn forget(&mut self, node: u64, nlookup: u64) {
        if node == ROOT {
            return;
        }
        let mut req = self.header(op::FORGET, node, IN_HDR + 8);
        req.extend_from_slice(&nlookup.to_le_bytes());
        self.resp.clear();
        let _ = self.t.rpc(&req, &mut self.resp, 0);
    }

    pub fn getattr(&mut self, node: u64) -> Result<Attr> {
        let r = self.call(op::GETATTR, node, Args::new().u32(0).u32(0).u64(0))?;
        if r.len() < 16 {
            return Err(EPROTO);
        }
        Attr::parse(&r[16..])
    }

    /// SETATTR: `valid` is [`fattr`] bits; times in seconds.
    pub fn setattr(&mut self, node: u64, fh: Option<u64>, valid: u32, mode: u32, size: u64, atime: u64, mtime: u64) -> Result<Attr> {
        let valid = valid | if fh.is_some() { fattr::FH } else { 0 };
        let a = Args::new()
            .u32(valid)
            .u32(0)
            .u64(fh.unwrap_or(0))
            .u64(size)
            .u64(0)
            .u64(atime)
            .u64(mtime)
            .u64(0)
            .u32(0)
            .u32(0)
            .u32(0)
            .u32(mode)
            .u32(0)
            .u32(0)
            .u32(0)
            .u32(0);
        let r = self.call(op::SETATTR, node, a)?;
        if r.len() < 16 {
            return Err(EPROTO);
        }
        Attr::parse(&r[16..])
    }

    fn open_op(&mut self, opcode: u32, node: u64, flags: u32) -> Result<u64> {
        let r = self.call(opcode, node, Args::new().u32(flags).u32(0))?;
        if r.len() < 8 {
            return Err(EPROTO);
        }
        Ok(le64(r, 0))
    }

    /// OPEN with Linux open flags: the file handle.
    pub fn open(&mut self, node: u64, flags: u32) -> Result<u64> {
        self.open_op(op::OPEN, node, flags)
    }

    /// CREATE `name` in `dir` and open it: node, handle, attributes.
    pub fn create(&mut self, dir: u64, name: &str, flags: u32, mode: u32) -> Result<(u64, u64, Attr)> {
        let r = self.call(op::CREATE, dir, Args::new().u32(flags).u32(mode).u32(0).u32(0).name(name))?;
        let (n, a) = Self::entry(r)?;
        if r.len() < 144 {
            return Err(EPROTO);
        }
        Ok((n, le64(r, 128), a))
    }

    pub fn read(&mut self, node: u64, fh: u64, off: u64, buf: &mut [u8]) -> Result<usize> {
        let n = (buf.len() as u32).min(self.max_read);
        let a = Args::new().u64(fh).u64(off).u32(n).u32(0).u64(0).u32(0).u32(0);
        let r = self.call_room(op::READ, node, a, OUT_HDR + n as usize)?;
        let got = r.len().min(n as usize);
        buf[..got].copy_from_slice(&r[..got]);
        Ok(got)
    }

    pub fn write(&mut self, node: u64, fh: u64, off: u64, data: &[u8]) -> Result<usize> {
        let n = data.len().min(self.max_write as usize);
        let a = Args::new().u64(fh).u64(off).u32(n as u32).u32(0).u64(0).u32(0).u32(0).bytes(&data[..n]);
        let r = self.call(op::WRITE, node, a)?;
        if r.len() < 4 {
            return Err(EPROTO);
        }
        Ok((le32(r, 0) as usize).min(n))
    }

    pub fn release(&mut self, node: u64, fh: u64, dir: bool) {
        let opc = if dir { op::RELEASEDIR } else { op::RELEASE };
        let _ = self.call(opc, node, Args::new().u64(fh).u32(0).u32(0).u64(0));
    }

    pub fn fsync(&mut self, node: u64, fh: u64) -> Result<()> {
        self.call(op::FSYNC, node, Args::new().u64(fh).u32(0).u32(0)).map(|_| ())
    }

    /// Every entry of directory `dir` ("." and ".." left out).
    pub fn readdir(&mut self, dir: u64) -> Result<Vec<DirEntry>> {
        let fh = self.open_op(op::OPENDIR, dir, 0)?;
        let mut out = Vec::new();
        let mut off = 0u64;
        let r = loop {
            let size = self.max_read.min(64 * 1024);
            let a = Args::new().u64(fh).u64(off).u32(size).u32(0).u64(0).u32(0).u32(0);
            let r = match self.call_room(op::READDIR, dir, a, OUT_HDR + size as usize) {
                Ok(r) => r,
                Err(e) => break Err(e),
            };
            if r.is_empty() {
                break Ok(());
            }
            let from = off;
            let mut p = 0;
            let mut bad = false;
            while p + 24 <= r.len() {
                let ino = le64(r, p);
                off = le64(r, p + 8);
                let nl = le32(r, p + 16) as usize;
                let ty = le32(r, p + 20);
                let Some(name) = r.get(p + 24..p + 24 + nl) else {
                    bad = true;
                    break;
                };
                let name = String::from_utf8_lossy(name).into_owned();
                if name != "." && name != ".." {
                    out.push(DirEntry { ino, ty, name });
                }
                p += (24 + nl).next_multiple_of(8);
            }
            if bad {
                break Err(EPROTO);
            }
            // A server that does not get any further never ends.
            if off == from {
                break Ok(());
            }
        };
        self.release(dir, fh, true);
        r.map(|_| out)
    }

    pub fn mkdir(&mut self, dir: u64, name: &str, mode: u32) -> Result<(u64, Attr)> {
        let r = self.call(op::MKDIR, dir, Args::new().u32(mode).u32(0).name(name))?;
        Self::entry(r)
    }

    pub fn unlink(&mut self, dir: u64, name: &str) -> Result<()> {
        self.call(op::UNLINK, dir, Args::new().name(name)).map(|_| ())
    }

    pub fn rmdir(&mut self, dir: u64, name: &str) -> Result<()> {
        self.call(op::RMDIR, dir, Args::new().name(name)).map(|_| ())
    }

    pub fn rename(&mut self, odir: u64, oname: &str, ndir: u64, nname: &str) -> Result<()> {
        self.call(op::RENAME, odir, Args::new().u64(ndir).name(oname).name(nname)).map(|_| ())
    }

    pub fn statfs(&mut self) -> Result<StatFs> {
        let r = self.call(op::STATFS, ROOT, Args::new())?;
        if r.len() < 48 {
            return Err(EIO);
        }
        Ok(StatFs { blocks: le64(r, 0), bfree: le64(r, 8), bavail: le64(r, 16), bsize: le32(r, 40) })
    }
}
