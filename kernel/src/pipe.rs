//! Anonymous pipes (DosCreatePipe / DosMakePipe).

use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use crate::api::err;
use crate::net::Waiter;
use crate::sync::SpinLock;
use crate::task::WaitQueue;

pub struct Pipe {
    buf: SpinLock<VecDeque<u8>>,
    cap: usize,
    readers: AtomicU32,
    writers: AtomicU32,
    readable: WaitQueue,
    writable: WaitQueue,
    /// Threads waiting for this and other handles (Rs2Poll).
    watchers: SpinLock<Vec<Arc<Waiter>>>,
}

impl Pipe {
    /// Something changed: the threads in Rs2Poll look again.
    fn notify(&self) {
        let w = self.watchers.lock().clone();
        for w in w {
            w.fire();
        }
    }
}

pub struct PipeEnd {
    pipe: Arc<Pipe>,
    write: bool,
    mode: AtomicU32,
    /// Reads and writes that would wait fail with ERROR_NO_DATA.
    nowait: AtomicBool,
}

impl Drop for PipeEnd {
    fn drop(&mut self) {
        if self.write {
            self.pipe.writers.fetch_sub(1, Ordering::AcqRel);
        } else {
            self.pipe.readers.fetch_sub(1, Ordering::AcqRel);
        }
        self.pipe.readable.wake_all();
        self.pipe.writable.wake_all();
        self.pipe.notify();
    }
}

/// Create a pipe; returns (read end, write end).
pub fn create(size: usize) -> (Arc<PipeEnd>, Arc<PipeEnd>) {
    let cap = if size == 0 { 4096 } else { size.clamp(512, 65536) };
    let p = Arc::new(Pipe {
        buf: SpinLock::new(VecDeque::with_capacity(cap)),
        cap,
        readers: AtomicU32::new(1),
        writers: AtomicU32::new(1),
        readable: WaitQueue::new(),
        writable: WaitQueue::new(),
        watchers: SpinLock::new(Vec::new()),
    });
    (
        Arc::new(PipeEnd { pipe: p.clone(), write: false, mode: AtomicU32::new(0x0040), nowait: AtomicBool::new(false) }),
        Arc::new(PipeEnd { pipe: p, write: true, mode: AtomicU32::new(0x0041), nowait: AtomicBool::new(false) }),
    )
}

impl PipeEnd {
    pub fn mode(&self) -> u32 {
        self.mode.load(Ordering::Relaxed)
    }

    pub fn set_mode(&self, m: u32) {
        let _ = self.mode.try_update(Ordering::Relaxed, Ordering::Relaxed, |old| Some((m & !0x7) | (old & 0x7)));
    }

    pub fn is_write(&self) -> bool {
        self.write
    }

    /// Non-blocking reads or writes at this end (and the handles
    /// duplicated from it, as O_NONBLOCK on Unix).
    pub fn set_nowait(&self, on: bool) {
        self.nowait.store(on, Ordering::Relaxed);
    }

    /// (would a read or write go through without waiting, is the other end
    /// closed). Writing needs room for 4 KB (Unix's PIPE_BUF), or an empty
    /// pipe.
    pub fn ready(&self) -> (bool, bool) {
        let p = &self.pipe;
        // The other end first: it may transfer its last bytes and close.
        let closed = if self.write { &p.readers } else { &p.writers }.load(Ordering::Acquire) == 0;
        let len = p.buf.lock().len();
        let ok = if self.write { len == 0 || p.cap - len >= 4096 } else { len != 0 };
        (ok || closed, closed)
    }

    /// Fire `w` at every change of the pipe, until `unwatch`.
    pub fn watch(&self, w: &Arc<Waiter>) {
        self.pipe.watchers.lock().push(w.clone());
    }

    pub fn unwatch(&self, w: &Arc<Waiter>) {
        self.pipe.watchers.lock().retain(|x| !Arc::ptr_eq(x, w));
    }

    /// Read up to `n` bytes; blocks until data arrives or all writers close
    /// (then returns empty = end of file).
    pub fn read(&self, n: usize) -> Result<Vec<u8>, u32> {
        if self.write {
            return Err(err::ACCESS_DENIED);
        }
        let p = &self.pipe;
        loop {
            // Interrupted by a signal or a kill: ERROR_INTERRUPT, not end of file.
            let nowait = self.nowait.load(Ordering::Relaxed);
            if !nowait && !p.readable.wait_until(None, || !p.buf.lock().is_empty() || p.writers.load(Ordering::Acquire) == 0) {
                return Err(err::INTERRUPT);
            }
            let mut b = p.buf.lock();
            // Another reader of the pipe may have taken the data first:
            // empty is end of file only with no writer left.
            if b.is_empty() && p.writers.load(Ordering::Acquire) != 0 {
                if nowait {
                    return Err(err::NO_DATA);
                }
                continue;
            }
            let k = n.min(b.len());
            let v: Vec<u8> = b.drain(..k).collect();
            drop(b);
            p.writable.wake_all();
            p.notify();
            return Ok(v);
        }
    }

    /// How much more a write would take without waiting.
    pub fn room(&self) -> usize {
        self.pipe.cap - self.pipe.buf.lock().len()
    }

    /// Up to `n` of the bytes in the pipe, left in it, and how many there
    /// are: ERROR_BROKEN_PIPE when it is empty with no writer left (as
    /// Windows' PeekNamedPipe).
    pub fn peek(&self, n: usize) -> Result<(Vec<u8>, usize), u32> {
        if self.write {
            return Err(err::ACCESS_DENIED);
        }
        // The writers first: one may write its last bytes and close.
        let writers = self.pipe.writers.load(Ordering::Acquire);
        let b = self.pipe.buf.lock();
        if b.is_empty() && writers == 0 {
            return Err(err::BROKEN_PIPE);
        }
        Ok((b.iter().take(n).copied().collect(), b.len()))
    }

    pub fn write(&self, data: &[u8]) -> Result<usize, u32> {
        if !self.write {
            return Err(err::ACCESS_DENIED);
        }
        let p = &self.pipe;
        let nowait = self.nowait.load(Ordering::Relaxed);
        let mut done = 0;
        while done < data.len() {
            if p.readers.load(Ordering::Acquire) == 0 {
                return Err(err::BROKEN_PIPE);
            }
            if !nowait && !p.writable.wait_until(None, || p.buf.lock().len() < p.cap || p.readers.load(Ordering::Acquire) == 0) {
                // A writer that is killed or signalled while the pipe is full
                // gives up (it used to wait for a reader forever).
                return if done > 0 { Ok(done) } else { Err(err::INTERRUPT) };
            }
            let mut b = p.buf.lock();
            let room = p.cap - b.len();
            // Not waiting: up to 4 KB go in one piece or not at all.
            let whole = data.len() <= p.cap.min(4096);
            if nowait && (room == 0 || whole && room < data.len()) {
                return if done > 0 { Ok(done) } else { Err(err::NO_DATA) };
            }
            let k = room.min(data.len() - done);
            b.extend(&data[done..done + k]);
            done += k;
            drop(b);
            p.readable.wake_all();
            p.notify();
        }
        Ok(done)
    }
}
