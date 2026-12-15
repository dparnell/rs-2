//! virtio-9p: a host folder QEMU serves with 9P2000.L (`-virtfs` or
//! `-fsdev local,...` with `-device virtio-9p-pci`), mounted as a drive
//! (`fs::hostfs`). The protocol is the `ninep` crate's; this is its
//! transport: one request queue, one request in flight, the T-message
//! and the room for its reply each one descriptor of a DMA buffer.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use ninep::{oflag, Client, Transport};

use super::pci::Device;
use super::queue::{Buf, Dma, Virtqueue};
use crate::fs::hostfs::{self, errno, HAttr, HSet, HStatFs, Host, Node};
use crate::fs::FileSystem;

/// The device has a mount tag in its configuration.
const F_MOUNT_TAG: u64 = 1;
/// Largest message: 128 KB of data a read or write.
const MSIZE: u32 = 128 * 1024 + 4096;
const TIMEOUT_MS: u64 = 30_000;

struct Vq {
    q: Virtqueue,
    mem: Dma,
    failed: bool,
    _dev: Device,
}

impl Transport for Vq {
    fn rpc(&mut self, req: &[u8], resp: &mut Vec<u8>) -> ninep::Result<()> {
        if self.failed || req.len() > MSIZE as usize {
            return Err(errno::EIO);
        }
        let m = MSIZE as usize;
        self.mem.write(0, req);
        let out = Buf::out(self.mem.addr(0), req.len());
        let into = Buf::into(self.mem.addr(m), m);
        let Some(n) = self.q.call(&[out, into], TIMEOUT_MS) else {
            crate::println!("virtio-9p: request timed out");
            self.failed = true;
            return Err(errno::EIO);
        };
        resp.extend_from_slice(self.mem.bytes(m, (n as usize).min(m)));
        Ok(())
    }
}

struct P9 {
    c: Client<Vq>,
}

fn attr(a: ninep::Attr) -> HAttr {
    HAttr { mode: a.mode, size: a.size, blocks: 0, atime: a.atime, mtime: a.mtime, ctime: if a.btime != 0 { a.btime } else { a.ctime } }
}

impl Host for P9 {
    fn root(&self) -> Node {
        self.c.root as Node
    }

    fn lookup(&mut self, dir: Node, name: &str) -> Result<(Node, Option<HAttr>), u32> {
        let (f, _) = self.c.walk(dir as u32, &[name])?;
        Ok((f as Node, None))
    }

    fn forget(&mut self, n: Node) {
        self.c.clunk(n as u32);
    }

    fn getattr(&mut self, n: Node) -> Result<HAttr, u32> {
        self.c.getattr(n as u32).map(attr)
    }

    fn readdir(&mut self, dir: Node) -> Result<Vec<(String, Option<HAttr>)>, u32> {
        let (f, _) = self.c.walk(dir as u32, &[])?;
        let r = self.c.lopen(f, oflag::RDONLY | oflag::DIRECTORY).and_then(|_| self.c.readdir(f));
        self.c.clunk(f);
        Ok(r?.into_iter().map(|e| (e.name, None)).collect())
    }

    fn open(&mut self, n: Node, flags: u32) -> Result<u64, u32> {
        self.c.lopen(n as u32, flags)?;
        Ok(n)
    }

    fn create(&mut self, dir: Node, name: &str, mode: u32) -> Result<(Node, u64), u32> {
        let (f, _) = self.c.walk(dir as u32, &[])?;
        if let Err(e) = self.c.lcreate(f, name, oflag::RDWR | oflag::CREAT | oflag::EXCL, mode) {
            self.c.clunk(f);
            return Err(e);
        }
        Ok((f as Node, f as u64))
    }

    fn read(&mut self, _: Node, fh: u64, off: u64, buf: &mut [u8]) -> Result<usize, u32> {
        self.c.read(fh as u32, off, buf)
    }

    fn write(&mut self, _: Node, fh: u64, off: u64, data: &[u8]) -> Result<usize, u32> {
        self.c.write(fh as u32, off, data)
    }

    fn fsync(&mut self, _: Node, fh: u64) -> Result<(), u32> {
        self.c.fsync(fh as u32)
    }

    fn release(&mut self, _: Node, _: u64) {}

    fn mkdir(&mut self, dir: Node, name: &str) -> Result<(), u32> {
        self.c.mkdir(dir as u32, name, 0o755).map(|_| ())
    }

    fn remove(&mut self, dir: Node, name: &str, is_dir: bool) -> Result<(), u32> {
        self.c.unlinkat(dir as u32, name, if is_dir { ninep::AT_REMOVEDIR } else { 0 })
    }

    fn rename(&mut self, odir: Node, oname: &str, ndir: Node, nname: &str) -> Result<(), u32> {
        self.c.renameat(odir as u32, oname, ndir as u32, nname)
    }

    fn setattr(&mut self, n: Node, _: Option<u64>, s: &HSet) -> Result<(), u32> {
        use ninep::setattr as v;
        let mut valid = 0;
        if s.mode.is_some() {
            valid |= v::MODE;
        }
        if s.size.is_some() {
            valid |= v::SIZE;
        }
        if s.atime.is_some() {
            valid |= v::ATIME | v::ATIME_SET;
        }
        if s.mtime.is_some() {
            valid |= v::MTIME | v::MTIME_SET;
        }
        self.c.setattr(n as u32, valid, s.mode.unwrap_or(0), s.size.unwrap_or(0), s.atime.unwrap_or(0), s.mtime.unwrap_or(0))
    }

    fn statfs(&mut self) -> Result<HStatFs, u32> {
        let s = self.c.statfs(self.c.root)?;
        Ok(HStatFs { bsize: s.bsize, blocks: s.blocks, bavail: s.bavail })
    }
}

/// Set up a virtio-9p device: its host folder, ready to mount, and its tag.
pub fn attach(mut dev: Device) -> Option<(Arc<dyn FileSystem>, String)> {
    dev.negotiate(F_MOUNT_TAG)?;
    let Some(q) = dev.queue_irq(0, 64) else {
        crate::println!("virtio-9p {}: no request queue", dev.name());
        dev.fail();
        return None;
    };
    let Some(mem) = Dma::new(2 * MSIZE as usize) else {
        dev.fail();
        return None;
    };
    dev.ready();
    let mut tag = String::new();
    if dev.has(F_MOUNT_TAG) {
        let n = (dev.cfg16(0) as usize).min(64);
        let mut b = alloc::vec![0u8; n];
        dev.cfg_read(2, &mut b);
        tag = String::from_utf8_lossy(&b).into_owned();
    }
    let name = dev.name();
    let vq = Vq { q, mem, failed: false, _dev: dev };
    match Client::connect(vq, MSIZE, "rs2", "") {
        Ok(c) => {
            crate::println!("virtio-9p {name}: host folder \"{tag}\" (9P2000.L, msize {})", c.msize);
            Some((hostfs::HostFs::new("9P", &tag, Box::new(P9 { c })), tag))
        }
        Err(e) => {
            crate::println!("virtio-9p {name}: cannot attach to \"{tag}\" (errno {e})");
            None
        }
    }
}
