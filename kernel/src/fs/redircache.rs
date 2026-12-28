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
//!
//! A file read from front to back is read ahead: [`FileCache::follow`] says
//! what to get next, a thread of the server's gets it (redir.rs) while the
//! program works on what it has, and a reader that has caught up waits for
//! it ([`FileCache::wait`]). It is kept by the same rule, so nothing is
//! read ahead of a file without a lease.

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, AtomicUsize, Ordering};

use crate::sync::SpinLock;
use crate::task::WaitQueue;

pub const BLOCK: u64 = 65536;
/// Read-ahead of a file read from front to back grows up to this.
const MAX_AHEAD: u64 = 16 * BLOCK;
/// Read-ahead behind the program's back begins with this, once this much was
/// read in a row.
const FIRST_AHEAD: u64 = 2 * BLOCK;
const ROW: u64 = BLOCK / 2;
/// It grows no more when a piece takes this much longer (ms) than twice the
/// shortest did: other requests to the server wait meanwhile, and so does
/// the news that a lease is broken.
const LONG_MS: u64 = 100;
/// Blocks kept per file (what is read ahead twice, and some behind it), and
/// bytes for all files.
const MAX_BLOCKS: usize = 48;
const MAX_BYTES: usize = 16 << 20;

static BYTES: AtomicUsize = AtomicUsize::new(0);

pub struct FileCache {
    pub key: [u8; 16],
    state: SpinLock<State>,
    /// Readers that wait for what is being read ahead.
    wait: WaitQueue,
}

/// The open file read-ahead uses: its handle, and the session's number.
pub type Owner = (smb::FileId, u32);

/// Something to read ahead.
pub struct Ahead {
    pub id: u64,
    pub owner: Owner,
    pub epoch: u64,
    /// The first block, and the bytes from there.
    pub first: u64,
    pub bytes: u64,
}

struct Fetch {
    id: u64,
    owner: Owner,
    epoch: u64,
    first: u64,
    end: u64,
}

pub enum Waited {
    /// It is not on its way.
    No,
    /// It was, and is here now unless something went wrong.
    Yes,
    /// The thread is to end, or has a signal; the read-ahead waited for.
    Interrupted(u64),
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
    /// The open files the lease was given to: it ends with the last. (Files
    /// open since before it was given, or opened again without it, do not
    /// hold it: the server may not say when it is over for them.)
    holders: Vec<Owner>,
    /// Where the last read ended, and the bytes read in a row up to there.
    at: u64,
    row: u64,
    /// What is being read ahead, how much is next, the shortest it took
    /// (ms; 0: never), and whether it failed.
    fetch: Option<Fetch>,
    window: u64,
    least: u64,
    barred: bool,
}

impl State {
    fn end(&mut self) {
        self.leased = false;
        self.holders.clear();
        self.forget(|_, _| true);
    }

    fn forget(&mut self, mut f: impl FnMut(u64, usize) -> bool) {
        self.epoch += 1;
        self.row = 0;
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
        Arc::new(FileCache { key, state: SpinLock::new(State::default()), wait: WaitQueue::new() })
    }

    pub fn epoch(&self) -> u64 {
        self.state.lock().epoch
    }

    /// An open that began at `epoch` got the lease (or not).
    pub fn opened(&self, epoch: u64, leased: bool, size: u64, owner: Owner) {
        let mut s = self.state.lock();
        s.barred = false;
        if !leased {
            s.end();
        } else if s.epoch == epoch {
            s.leased = true;
            s.holders.push(owner);
            s.size = size;
        }
    }

    /// A file that was [`FileCache::opened`] is about to be closed: nothing
    /// may use its handle from now on.
    pub fn closing(&self, owner: Owner) {
        let mut s = self.state.lock();
        if let Some(i) = s.holders.iter().position(|o| *o == owner) {
            s.holders.swap_remove(i);
            if s.holders.is_empty() {
                // (Somebody may be opening it just now, and have this cache.)
                s.end();
            }
        }
        if s.fetch.as_ref().is_some_and(|f| f.owner == owner) {
            s.fetch = None;
            drop(s);
            self.wait.wake_all();
        }
    }

    /// `len` bytes at `off` were read. What to read ahead now, if anything:
    /// [`FileCache::fetched`] must follow.
    pub fn follow(&self, off: u64, len: u64, owner: Owner) -> Option<Ahead> {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        let mut s = self.state.lock();
        if off != s.at {
            s.row = 0;
        }
        (s.at, s.row) = (off + len, s.row + len);
        // (More than one read, and not a few bytes.)
        if !s.leased || s.barred || s.fetch.is_some() || s.row == len || s.row < ROW {
            return None;
        }
        let here = (off + len).div_ceil(BLOCK);
        let mut first = here;
        while s.blocks.contains_key(&first) {
            first += 1;
        }
        let window = s.window.max(FIRST_AHEAD).max(len.next_multiple_of(BLOCK)).min(MAX_AHEAD);
        let bytes = s.size.next_multiple_of(BLOCK).saturating_sub(first * BLOCK).min(window);
        if bytes == 0 || (first - here) * BLOCK > window || BYTES.load(Ordering::Relaxed) + bytes as usize > MAX_BYTES {
            return None;
        }
        let (id, epoch) = (NEXT.fetch_add(1, Ordering::Relaxed), s.epoch);
        s.window = window;
        s.fetch = Some(Fetch { id, owner, epoch, first, end: first + bytes / BLOCK });
        Some(Ahead { id, owner, epoch, first, bytes })
    }

    /// Whether read-ahead `id` is still wanted.
    pub fn wants(&self, id: u64) -> bool {
        self.state.lock().fetch.as_ref().is_some_and(|f| f.id == id)
    }

    /// Read-ahead `id` is over: it took this long (ms), or failed.
    pub fn fetched(&self, id: u64, took: Option<u64>) {
        {
            let mut s = self.state.lock();
            if s.fetch.as_ref().is_none_or(|f| f.id != id) {
                return;
            }
            s.fetch = None;
            match took {
                Some(t) => {
                    s.least = if s.least == 0 { t.max(1) } else { s.least.min(t.max(1)) };
                    s.window = if t > LONG_MS + 2 * s.least { s.window / 2 } else { s.window * 2 }.clamp(FIRST_AHEAD, MAX_AHEAD);
                }
                None => s.barred = true,
            }
        }
        self.wait.wake_all();
    }

    /// Wait for block `b` if it is being read ahead.
    pub fn wait(&self, b: u64) -> Waited {
        let id = {
            let s = self.state.lock();
            match &s.fetch {
                // (What has become useless is not waited for.)
                Some(f) if s.leased && f.epoch == s.epoch && (f.first..f.end).contains(&b) => f.id,
                _ => return Waited::No,
            }
        };
        if self.wait.wait_until(None, || !self.wants(id)) { Waited::Yes } else { Waited::Interrupted(id) }
    }

    /// The lease is gone.
    pub fn broken(&self) {
        self.state.lock().end();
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
