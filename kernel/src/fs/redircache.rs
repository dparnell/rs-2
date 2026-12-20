//! What the redirector keeps of files on servers: blocks read under a
//! read lease. Every open of a file on this machine shares one
//! [`FileCache`] (and one lease key, so our own writes do not break our
//! lease); the server takes the lease back when another machine changes
//! the file. Writes go straight to the server.
//!
//! What was read may only be kept if nothing happened to the file while it
//! was on its way: a reader takes [`FileCache::epoch`] first, and
//! [`FileCache::keep`] drops the data if a lease break, a local write or a
//! lock has moved it on.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::sync::SpinLock;

pub const BLOCK: u64 = 65536;
/// Read-ahead of a file read from front to back grows up to this.
const MAX_AHEAD: u64 = 16 * BLOCK;
/// Blocks kept per file, and bytes for all files.
const MAX_BLOCKS: usize = 32;
const MAX_BYTES: usize = 16 << 20;

static BYTES: AtomicUsize = AtomicUsize::new(0);

pub struct FileCache {
    pub key: [u8; 16],
    state: SpinLock<State>,
}

#[derive(Default)]
struct State {
    leased: bool,
    epoch: u64,
    /// The file's size, as long as it is leased.
    size: u64,
    /// By block number; a block shorter than `BLOCK` ends the file.
    blocks: BTreeMap<u64, Arc<[u8]>>,
    /// The block that continues the last read from the server, and how
    /// much to read when it is asked for.
    next: u64,
    ahead: u64,
}

impl State {
    fn forget(&mut self, mut f: impl FnMut(u64, usize) -> bool) {
        self.epoch += 1;
        self.blocks.retain(|&b, d| {
            let gone = f(b, d.len());
            if gone {
                BYTES.fetch_sub(d.len(), Ordering::Relaxed);
            }
            !gone
        });
    }
}

impl FileCache {
    pub fn new(key: [u8; 16]) -> Arc<FileCache> {
        Arc::new(FileCache { key, state: SpinLock::new(State::default()) })
    }

    pub fn epoch(&self) -> u64 {
        self.state.lock().epoch
    }

    /// An open that began at `epoch` got the lease (or not).
    pub fn opened(&self, epoch: u64, leased: bool, size: u64) {
        let mut s = self.state.lock();
        if !leased {
            s.leased = false;
            s.forget(|_, _| true);
        } else if s.epoch == epoch {
            s.leased = true;
            s.size = size;
        }
    }

    /// The lease is gone.
    pub fn broken(&self) {
        let mut s = self.state.lock();
        s.leased = false;
        s.forget(|_, _| true);
    }

    pub fn leased(&self) -> bool {
        self.state.lock().leased
    }

    /// The size, if it is known for certain.
    pub fn size(&self) -> Option<u64> {
        let s = self.state.lock();
        s.leased.then_some(s.size)
    }

    pub fn block(&self, b: u64) -> Option<Arc<[u8]>> {
        let s = self.state.lock();
        if s.leased { s.blocks.get(&b).cloned() } else { None }
    }

    /// How many bytes to read from block `b` on, which is not here.
    pub fn plan(&self, b: u64) -> u64 {
        let mut s = self.state.lock();
        s.ahead = if b == s.next && b != 0 { (s.ahead * 2).clamp(BLOCK, MAX_AHEAD) } else { BLOCK };
        s.next = b + s.ahead / BLOCK;
        s.ahead
    }

    /// Keep `data`, read from block `first` on by a request for `asked`
    /// bytes that began at `epoch`.
    pub fn keep(&self, epoch: u64, first: u64, asked: u64, data: &[u8]) {
        let ended = (data.len() as u64) < asked;
        for (i, c) in data.chunks(BLOCK as usize).enumerate() {
            if (c.len() as u64) < BLOCK && !ended {
                break;
            }
            let c: Arc<[u8]> = Arc::from(c);
            let mut s = self.state.lock();
            if !s.leased || s.epoch != epoch || BYTES.load(Ordering::Relaxed) + c.len() > MAX_BYTES {
                return;
            }
            let b = first + i as u64;
            if s.blocks.len() >= MAX_BLOCKS && !s.blocks.contains_key(&b) {
                // The one furthest behind is least likely to be read again.
                let far = s.blocks.keys().copied().max_by_key(|x| x.abs_diff(b)).unwrap();
                if let Some(d) = s.blocks.remove(&far) {
                    BYTES.fetch_sub(d.len(), Ordering::Relaxed);
                }
            }
            BYTES.fetch_add(c.len(), Ordering::Relaxed);
            if let Some(d) = s.blocks.insert(b, c) {
                BYTES.fetch_sub(d.len(), Ordering::Relaxed);
            }
        }
    }

    /// [start, end) is about to be written.
    pub fn writing(&self, start: u64, end: u64) {
        Self::changed(&mut self.state.lock(), start, end);
    }

    /// [start, end) was written. (What another thread read meanwhile may
    /// be from before: it goes as well.)
    pub fn written(&self, start: u64, end: u64) {
        let mut s = self.state.lock();
        s.size = s.size.max(end);
        Self::changed(&mut s, start, end);
    }

    fn changed(s: &mut State, start: u64, end: u64) {
        s.forget(|b, n| (n as u64) < BLOCK || (b * BLOCK < end && (b + 1) * BLOCK > start));
    }

    pub fn resized(&self, size: u64) {
        let mut s = self.state.lock();
        s.size = size;
        s.forget(|_, _| true);
    }

    /// A lock was set: what is read from now on must be the server's.
    pub fn locked(&self) {
        self.state.lock().forget(|_, _| true);
    }
}

impl Drop for FileCache {
    fn drop(&mut self) {
        self.broken();
    }
}
