//! A 9P2000.L client: the protocol QEMU's `-virtfs` (virtio-9p) serves a
//! host folder with. One request at a time over a [`Transport`] (the
//! kernel's virtqueue; a test server in the tests).
//!
//! Errors are Linux errno values (`Rlerror`), which QEMU sends whatever
//! its host. Names are UTF-8 on the wire. Fids are allocated here and
//! clunked by the caller ([`Client::clunk`]).

#![no_std]

#[cfg(test)]
extern crate std;

extern crate alloc;

#[cfg(test)]
mod tests;

use alloc::string::String;
use alloc::vec::Vec;

/// Message types.
pub mod msg {
    pub const RLERROR: u8 = 7;
    pub const TSTATFS: u8 = 8;
    pub const TLOPEN: u8 = 12;
    pub const TLCREATE: u8 = 14;
    pub const TGETATTR: u8 = 24;
    pub const TSETATTR: u8 = 26;
    pub const TREADDIR: u8 = 40;
    pub const TFSYNC: u8 = 50;
    pub const TMKDIR: u8 = 72;
    pub const TRENAMEAT: u8 = 74;
    pub const TUNLINKAT: u8 = 76;
    pub const TVERSION: u8 = 100;
    pub const TATTACH: u8 = 104;
    pub const TWALK: u8 = 110;
    pub const TREAD: u8 = 116;
    pub const TWRITE: u8 = 118;
    pub const TCLUNK: u8 = 120;
}

/// Linux errno values.
pub mod errno {
    pub const EPERM: u32 = 1;
    pub const ENOENT: u32 = 2;
    pub const EIO: u32 = 5;
    pub const EACCES: u32 = 13;
    pub const EEXIST: u32 = 17;
    pub const ENOTDIR: u32 = 20;
    pub const EISDIR: u32 = 21;
    pub const EINVAL: u32 = 22;
    pub const ENOSPC: u32 = 28;
    pub const EROFS: u32 = 30;
    pub const ENAMETOOLONG: u32 = 36;
    pub const ENOTEMPTY: u32 = 39;
    /// Not from the server: the reply made no sense.
    pub const EPROTO: u32 = 71;
}

/// Linux open flags.
pub mod oflag {
    pub const RDONLY: u32 = 0;
    pub const WRONLY: u32 = 1;
    pub const RDWR: u32 = 2;
    pub const CREAT: u32 = 0o100;
    pub const EXCL: u32 = 0o200;
    pub const TRUNC: u32 = 0o1000;
    pub const DIRECTORY: u32 = 0o200000;
}

/// Tsetattr valid bits.
pub mod setattr {
    pub const MODE: u32 = 0x1;
    pub const SIZE: u32 = 0x8;
    pub const ATIME: u32 = 0x10;
    pub const MTIME: u32 = 0x20;
    pub const ATIME_SET: u32 = 0x80;
    pub const MTIME_SET: u32 = 0x100;
}

pub const AT_REMOVEDIR: u32 = 0x200;
pub const NOFID: u32 = 0xffff_ffff;
/// Bytes of an Rread/Twrite header before the data.
const IO_HDR: u32 = 4 + 1 + 2 + 4 + 8 + 4;

pub type Result<T> = core::result::Result<T, u32>;

/// Sends one T-message and receives its R-message.
pub trait Transport {
    /// `resp` gets the whole reply (size field first); its capacity is
    /// the negotiated message size.
    fn rpc(&mut self, req: &[u8], resp: &mut Vec<u8>) -> Result<()>;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Qid {
    pub ty: u8,
    pub version: u32,
    pub path: u64,
}

impl Qid {
    pub fn is_dir(&self) -> bool {
        self.ty & 0x80 != 0
    }
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Attr {
    pub qid: Qid,
    pub mode: u32,
    pub size: u64,
    pub atime: u64,
    pub mtime: u64,
    pub ctime: u64,
    pub btime: u64,
}

impl Attr {
    pub fn is_dir(&self) -> bool {
        self.mode & 0o170000 == 0o040000
    }
}

#[derive(Debug, Clone)]
pub struct DirEntry {
    pub qid: Qid,
    pub name: String,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct StatFs {
    pub bsize: u32,
    pub blocks: u64,
    pub bfree: u64,
    pub bavail: u64,
}

/// Builds a T-message.
struct Out(Vec<u8>);

impl Out {
    fn new(ty: u8) -> Out {
        let mut v = Vec::with_capacity(64);
        v.extend_from_slice(&[0, 0, 0, 0, ty, 1, 0]);
        Out(v)
    }
    fn u16(mut self, x: u16) -> Self {
        self.0.extend_from_slice(&x.to_le_bytes());
        self
    }
    fn u32(mut self, x: u32) -> Self {
        self.0.extend_from_slice(&x.to_le_bytes());
        self
    }
    fn u64(mut self, x: u64) -> Self {
        self.0.extend_from_slice(&x.to_le_bytes());
        self
    }
    fn str(self, s: &str) -> Self {
        let mut o = self.u16(s.len() as u16);
        o.0.extend_from_slice(s.as_bytes());
        o
    }
    fn bytes(mut self, b: &[u8]) -> Self {
        self.0.extend_from_slice(b);
        self
    }
    fn done(mut self) -> Vec<u8> {
        let n = self.0.len() as u32;
        self.0[0..4].copy_from_slice(&n.to_le_bytes());
        self.0
    }
}

/// Reads an R-message's fields.
pub(crate) struct In<'a> {
    b: &'a [u8],
    p: usize,
}

impl<'a> In<'a> {
    pub(crate) fn new(b: &'a [u8], p: usize) -> Self {
        In { b, p }
    }
    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let s = self.b.get(self.p..self.p + n).ok_or(errno::EPROTO)?;
        self.p += n;
        Ok(s)
    }
    pub(crate) fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }
    pub(crate) fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }
    pub(crate) fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }
    pub(crate) fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }
    pub(crate) fn str(&mut self) -> Result<String> {
        let n = self.u16()? as usize;
        Ok(String::from_utf8_lossy(self.take(n)?).into_owned())
    }
    pub(crate) fn qid(&mut self) -> Result<Qid> {
        Ok(Qid { ty: self.u8()?, version: self.u32()?, path: self.u64()? })
    }
    fn rest(&self) -> &'a [u8] {
        &self.b[self.p.min(self.b.len())..]
    }
}

pub struct Client<T: Transport> {
    pub t: T,
    pub msize: u32,
    pub root: u32,
    next_fid: u32,
    free_fids: Vec<u32>,
    resp: Vec<u8>,
}

impl<T: Transport> Client<T> {
    /// Negotiate the version and attach to the export `aname`.
    pub fn connect(t: T, msize: u32, uname: &str, aname: &str) -> Result<Self> {
        let mut c = Client { t, msize, root: 0, next_fid: 1, free_fids: Vec::new(), resp: Vec::with_capacity(msize as usize) };
        let req = Out::new(msg::TVERSION).u32(msize).str("9P2000.L").done();
        // Tversion uses NOTAG.
        let mut req = req;
        req[5] = 0xff;
        req[6] = 0xff;
        let mut r = c.call(&req, msg::TVERSION)?;
        let m = r.u32()?;
        let v = r.str()?;
        if v != "9P2000.L" {
            return Err(errno::EPROTO);
        }
        // A message has room for its header and something more.
        if m < 256 {
            return Err(errno::EPROTO);
        }
        c.msize = m.min(msize);
        let req = Out::new(msg::TATTACH).u32(0).u32(NOFID).str(uname).str(aname).u32(0).done();
        c.call(&req, msg::TATTACH)?;
        Ok(c)
    }

    /// Send `req`, check the reply's type; a reader positioned after the
    /// header.
    fn call(&mut self, req: &[u8], ty: u8) -> Result<In<'_>> {
        self.resp.clear();
        self.t.rpc(req, &mut self.resp)?;
        let r = &self.resp;
        if r.len() < 7 || u32::from_le_bytes(r[0..4].try_into().unwrap()) as usize > r.len() {
            return Err(errno::EPROTO);
        }
        let n = u32::from_le_bytes(r[0..4].try_into().unwrap()) as usize;
        if n < 7 {
            return Err(errno::EPROTO);
        }
        let r = &r[..n];
        if r[4] == msg::RLERROR {
            let mut i = In::new(r, 7);
            return Err(i.u32().unwrap_or(errno::EIO));
        }
        if r[4] != ty + 1 {
            return Err(errno::EPROTO);
        }
        Ok(In::new(r, 7))
    }

    fn new_fid(&mut self) -> u32 {
        self.free_fids.pop().unwrap_or_else(|| {
            self.next_fid += 1;
            self.next_fid
        })
    }

    /// Walk from `fid` along `names` to a new fid (no names: a copy).
    pub fn walk(&mut self, fid: u32, names: &[&str]) -> Result<(u32, Option<Qid>)> {
        let nf = self.new_fid();
        let mut o = Out::new(msg::TWALK).u32(fid).u32(nf).u16(names.len() as u16);
        for n in names {
            o = o.str(n);
        }
        let req = o.done();
        let r = self.call(&req, msg::TWALK);
        let mut r = match r {
            Ok(r) => r,
            Err(e) => {
                self.free_fids.push(nf);
                return Err(e);
            }
        };
        let n = r.u16()? as usize;
        let mut last = None;
        for _ in 0..n {
            last = Some(r.qid()?);
        }
        if n != names.len() {
            // A partial walk leaves the new fid unused.
            self.free_fids.push(nf);
            return Err(errno::ENOENT);
        }
        Ok((nf, last))
    }

    pub fn clunk(&mut self, fid: u32) {
        if fid == self.root {
            return;
        }
        let req = Out::new(msg::TCLUNK).u32(fid).done();
        let _ = self.call(&req, msg::TCLUNK);
        self.free_fids.push(fid);
    }

    pub fn getattr(&mut self, fid: u32) -> Result<Attr> {
        let req = Out::new(msg::TGETATTR).u32(fid).u64(0x3fff).done();
        let mut r = self.call(&req, msg::TGETATTR)?;
        let _valid = r.u64()?;
        let qid = r.qid()?;
        let mode = r.u32()?;
        let (_uid, _gid) = (r.u32()?, r.u32()?);
        let (_nlink, _rdev) = (r.u64()?, r.u64()?);
        let size = r.u64()?;
        let (_blksize, _blocks) = (r.u64()?, r.u64()?);
        let atime = r.u64()?;
        r.u64()?;
        let mtime = r.u64()?;
        r.u64()?;
        let ctime = r.u64()?;
        r.u64()?;
        let btime = r.u64().unwrap_or(0);
        Ok(Attr { qid, mode, size, atime, mtime, ctime, btime })
    }

    /// Open `fid` (Linux open flags); the I/O unit (0: none given).
    pub fn lopen(&mut self, fid: u32, flags: u32) -> Result<u32> {
        let req = Out::new(msg::TLOPEN).u32(fid).u32(flags).done();
        let mut r = self.call(&req, msg::TLOPEN)?;
        r.qid()?;
        r.u32()
    }

    /// Create `name` in directory `fid` and open it; `fid` becomes the
    /// new file's.
    pub fn lcreate(&mut self, fid: u32, name: &str, flags: u32, mode: u32) -> Result<Qid> {
        let req = Out::new(msg::TLCREATE).u32(fid).str(name).u32(flags).u32(mode).u32(0).done();
        let mut r = self.call(&req, msg::TLCREATE)?;
        r.qid()
    }

    /// The largest data count one read or write may carry.
    pub fn max_io(&self) -> u32 {
        self.msize - IO_HDR
    }

    pub fn read(&mut self, fid: u32, off: u64, buf: &mut [u8]) -> Result<usize> {
        let n = (buf.len() as u32).min(self.max_io());
        let req = Out::new(msg::TREAD).u32(fid).u64(off).u32(n).done();
        let mut r = self.call(&req, msg::TREAD)?;
        let got = r.u32()? as usize;
        let d = r.rest();
        if got > d.len() || got > n as usize {
            return Err(errno::EPROTO);
        }
        buf[..got].copy_from_slice(&d[..got]);
        Ok(got)
    }

    pub fn write(&mut self, fid: u32, off: u64, data: &[u8]) -> Result<usize> {
        let n = (data.len() as u32).min(self.max_io()) as usize;
        let req = Out::new(msg::TWRITE).u32(fid).u64(off).u32(n as u32).bytes(&data[..n]).done();
        let mut r = self.call(&req, msg::TWRITE)?;
        Ok((r.u32()? as usize).min(n))
    }

    /// Every entry of an opened directory ("." and ".." left out).
    pub fn readdir(&mut self, fid: u32) -> Result<Vec<DirEntry>> {
        let mut out = Vec::new();
        let mut off = 0u64;
        loop {
            let from = off;
            let req = Out::new(msg::TREADDIR).u32(fid).u64(off).u32(self.max_io()).done();
            let mut r = self.call(&req, msg::TREADDIR)?;
            let n = r.u32()? as usize;
            let data = r.rest();
            if n == 0 {
                break;
            }
            let mut e = In::new(&data[..n.min(data.len())], 0);
            while e.p < n.min(data.len()) {
                let qid = e.qid()?;
                off = e.u64()?;
                let _ty = e.u8()?;
                let name = e.str()?;
                if name != "." && name != ".." {
                    out.push(DirEntry { qid, name });
                }
            }
            // A server that does not get any further never ends.
            if off == from {
                break;
            }
        }
        Ok(out)
    }

    pub fn mkdir(&mut self, dfid: u32, name: &str, mode: u32) -> Result<Qid> {
        let req = Out::new(msg::TMKDIR).u32(dfid).str(name).u32(mode).u32(0).done();
        let mut r = self.call(&req, msg::TMKDIR)?;
        r.qid()
    }

    pub fn unlinkat(&mut self, dfid: u32, name: &str, flags: u32) -> Result<()> {
        let req = Out::new(msg::TUNLINKAT).u32(dfid).str(name).u32(flags).done();
        self.call(&req, msg::TUNLINKAT).map(|_| ())
    }

    pub fn renameat(&mut self, odir: u32, oname: &str, ndir: u32, nname: &str) -> Result<()> {
        let req = Out::new(msg::TRENAMEAT).u32(odir).str(oname).u32(ndir).str(nname).done();
        self.call(&req, msg::TRENAMEAT).map(|_| ())
    }

    /// Change mode, size or times (`valid`: [`setattr`] bits; times in
    /// seconds).
    pub fn setattr(&mut self, fid: u32, valid: u32, mode: u32, size: u64, atime: u64, mtime: u64) -> Result<()> {
        let req = Out::new(msg::TSETATTR)
            .u32(fid)
            .u32(valid)
            .u32(mode)
            .u32(0)
            .u32(0)
            .u64(size)
            .u64(atime)
            .u64(0)
            .u64(mtime)
            .u64(0)
            .done();
        self.call(&req, msg::TSETATTR).map(|_| ())
    }

    pub fn fsync(&mut self, fid: u32) -> Result<()> {
        let req = Out::new(msg::TFSYNC).u32(fid).u32(0).done();
        self.call(&req, msg::TFSYNC).map(|_| ())
    }

    pub fn statfs(&mut self, fid: u32) -> Result<StatFs> {
        let req = Out::new(msg::TSTATFS).u32(fid).done();
        let mut r = self.call(&req, msg::TSTATFS)?;
        let _ty = r.u32()?;
        let bsize = r.u32()?;
        Ok(StatFs { bsize, blocks: r.u64()?, bfree: r.u64()?, bavail: r.u64()? })
    }
}
