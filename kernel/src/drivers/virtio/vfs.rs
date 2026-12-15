//! virtio-fs: a host folder served by virtiofsd (vhost-user-fs) with the
//! FUSE protocol (the `fuse` crate), mounted as a drive
//! (`fs::hostfs`). All requests go on the first request queue, one at a
//! time; the request and the room for its reply are each one descriptor
//! of a DMA buffer. The DAX window is not used.

use alloc::boxed::Box;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;

use fuse::Client;

use super::pci::Device;
use super::queue::{Buf, Dma, Virtqueue};
use crate::fs::hostfs::{self, errno, HAttr, HSet, HStatFs, Host, Node};
use crate::fs::FileSystem;

/// Data per read or write.
const MAX_IO: u32 = 128 * 1024;
const ROOM: usize = MAX_IO as usize + 4096;
const TIMEOUT_MS: u64 = 30_000;
const CFG_TAG: usize = 0;
const CFG_NUM_QUEUES: usize = 36;

struct Vq {
    q: Virtqueue,
    mem: Dma,
    failed: bool,
    /// The high-priority queue: set up, not used.
    _hiprio: Virtqueue,
    _dev: Device,
}

impl fuse::Transport for Vq {
    fn rpc(&mut self, req: &[u8], resp: &mut Vec<u8>, room: usize) -> fuse::Result<()> {
        let reply = room != 0;
        if self.failed || req.len() > ROOM || room > ROOM {
            return Err(errno::EIO);
        }
        self.mem.write(0, req);
        let out = Buf::out(self.mem.addr(0), req.len());
        // Exactly the room the client asked for: virtiofsd fills a READ's
        // reply room whatever size the read asked for.
        let into = Buf::into(self.mem.addr(ROOM), room.max(fuse::OUT_HDR));
        let r = if reply { self.q.call(&[out, into], TIMEOUT_MS) } else { self.q.call(&[out], TIMEOUT_MS) };
        let Some(n) = r else {
            crate::println!("virtio-fs: request timed out");
            self.failed = true;
            return Err(errno::EIO);
        };
        if reply {
            resp.extend_from_slice(self.mem.bytes(ROOM, (n as usize).min(ROOM)));
        }
        Ok(())
    }
}

struct Vfs {
    c: Client<Vq>,
}

fn attr(a: fuse::Attr) -> HAttr {
    HAttr { mode: a.mode, size: a.size, blocks: a.blocks, atime: a.atime, mtime: a.mtime, ctime: a.ctime }
}

impl Host for Vfs {
    fn root(&self) -> Node {
        fuse::ROOT
    }

    fn lookup(&mut self, dir: Node, name: &str) -> Result<(Node, Option<HAttr>), u32> {
        let (n, a) = self.c.lookup(dir, name)?;
        Ok((n, Some(attr(a))))
    }

    fn forget(&mut self, n: Node) {
        self.c.forget(n, 1);
    }

    fn getattr(&mut self, n: Node) -> Result<HAttr, u32> {
        self.c.getattr(n).map(attr)
    }

    fn readdir(&mut self, dir: Node) -> Result<Vec<(String, Option<HAttr>)>, u32> {
        Ok(self.c.readdir(dir)?.into_iter().map(|e| (e.name, None)).collect())
    }

    fn open(&mut self, n: Node, flags: u32) -> Result<u64, u32> {
        self.c.open(n, flags)
    }

    fn create(&mut self, dir: Node, name: &str, mode: u32) -> Result<(Node, u64), u32> {
        // O_RDWR | O_CREAT | O_EXCL
        let (n, fh, _) = self.c.create(dir, name, 0o302, mode)?;
        Ok((n, fh))
    }

    fn read(&mut self, n: Node, fh: u64, off: u64, buf: &mut [u8]) -> Result<usize, u32> {
        self.c.read(n, fh, off, buf)
    }

    fn write(&mut self, n: Node, fh: u64, off: u64, data: &[u8]) -> Result<usize, u32> {
        self.c.write(n, fh, off, data)
    }

    fn fsync(&mut self, n: Node, fh: u64) -> Result<(), u32> {
        self.c.fsync(n, fh)
    }

    fn release(&mut self, n: Node, fh: u64) {
        self.c.release(n, fh, false);
    }

    fn mkdir(&mut self, dir: Node, name: &str) -> Result<(), u32> {
        let (n, _) = self.c.mkdir(dir, name, 0o755)?;
        self.c.forget(n, 1);
        Ok(())
    }

    fn remove(&mut self, dir: Node, name: &str, is_dir: bool) -> Result<(), u32> {
        if is_dir { self.c.rmdir(dir, name) } else { self.c.unlink(dir, name) }
    }

    fn rename(&mut self, odir: Node, oname: &str, ndir: Node, nname: &str) -> Result<(), u32> {
        self.c.rename(odir, oname, ndir, nname)
    }

    fn setattr(&mut self, n: Node, fh: Option<u64>, s: &HSet) -> Result<(), u32> {
        use fuse::fattr as f;
        let mut valid = 0;
        if s.mode.is_some() {
            valid |= f::MODE;
        }
        if s.size.is_some() {
            valid |= f::SIZE;
        }
        if s.atime.is_some() {
            valid |= f::ATIME;
        }
        if s.mtime.is_some() {
            valid |= f::MTIME;
        }
        self.c.setattr(n, fh, valid, s.mode.unwrap_or(0), s.size.unwrap_or(0), s.atime.unwrap_or(0), s.mtime.unwrap_or(0)).map(|_| ())
    }

    fn statfs(&mut self) -> Result<HStatFs, u32> {
        let s = self.c.statfs()?;
        Ok(HStatFs { bsize: s.bsize, blocks: s.blocks, bavail: s.bavail })
    }
}

/// Set up a virtio-fs device: its host folder, ready to mount, and its tag.
pub fn attach(mut dev: Device) -> Option<(Arc<dyn FileSystem>, String)> {
    dev.negotiate(0)?;
    let mut tag = [0u8; 36];
    dev.cfg_read(CFG_TAG, &mut tag);
    let tag = String::from_utf8_lossy(&tag[..tag.iter().position(|&b| b == 0).unwrap_or(36)]).into_owned();
    let name = dev.name();
    if dev.cfg32(CFG_NUM_QUEUES) == 0 {
        crate::println!("virtio-fs {name}: no request queue");
        dev.fail();
        return None;
    }
    // Queue 0 is the high-priority one, 1 the first request queue.
    let Some(hiprio) = dev.queue(0, 16) else {
        dev.fail();
        return None;
    };
    let Some(q) = dev.queue_irq(1, 64) else {
        crate::println!("virtio-fs {name}: no request queue");
        dev.fail();
        return None;
    };
    let Some(mem) = Dma::new(2 * ROOM) else {
        dev.fail();
        return None;
    };
    dev.ready();
    let vq = Vq { q, mem, failed: false, _hiprio: hiprio, _dev: dev };
    match Client::connect(vq, MAX_IO) {
        Ok(c) => {
            crate::println!("virtio-fs {name}: host folder \"{tag}\" (FUSE, {} KB writes)", c.max_write / 1024);
            Some((hostfs::HostFs::new("VIRTIOFS", &tag, Box::new(Vfs { c })), tag))
        }
        Err(e) => {
            crate::println!("virtio-fs {name}: cannot start a session with \"{tag}\" (errno {e})");
            None
        }
    }
}
