//! A film or sound of a plain address: Servo pushes the file's bytes as they
//! come, a thread takes it apart (FFmpeg) into frames, some seconds ahead.

use std::collections::{BTreeMap, VecDeque};
use std::ops::Range;
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::Duration;

use mse::{Desc, Frame, Kind, Next};
use servo_base::generic_channel;
use servo_media_player::{PlayerError, PlayerEvent, SeekLock};

use crate::dll::{self, Bytes};

type Send = Box<dyn Fn(PlayerEvent) + std::marker::Send + Sync>;

/// Bytes kept, those behind the reading place that stay, and those before
/// it that are waited for rather than asked for anew.
const KEEP: usize = 96 << 20;
const BEHIND: u64 = 8 << 20;
const NEAR: u64 = 1 << 20;
/// Frames that wait to be decoded, by time and size.
const AHEAD: i64 = 3_000_000;
const AHEAD_BYTES: usize = 48 << 20;

#[derive(Default)]
struct State {
    pieces: BTreeMap<u64, Vec<u8>>,
    bytes: usize,
    /// Where the next pushed bytes belong.
    write: u64,
    read: u64,
    size: Option<u64>,
    /// Nothing more comes unless asked for: the end, or Servo was told that
    /// it was enough.
    idle: bool,
    can_seek: bool,
    stop: bool,

    descs: Option<[Option<Arc<Desc>>; 2]>,
    duration: Option<i64>,
    error: Option<String>,
    queues: [VecDeque<Frame>; 2],
    ended: bool,
    seek: Option<i64>,
    epoch: u32,
}

pub struct File {
    state: Mutex<State>,
    changed: Condvar,
    send: Send,
    wake: Box<dyn Fn() + std::marker::Send + Sync>,
}

fn index(k: Kind) -> usize {
    (k == Kind::Audio) as usize
}

impl State {
    /// The stored bytes from `at` on: the piece and the place in it.
    fn piece(&self, at: u64) -> Option<&[u8]> {
        let (from, p) = self.pieces.range(..=at).next_back()?;
        p.get((at - from) as usize..).filter(|p| !p.is_empty())
    }

    /// The end of what is stored from `at` on without a hole.
    fn reaches(&self, mut at: u64) -> u64 {
        while let Some(p) = self.piece(at) {
            at += p.len() as u64;
        }
        at
    }

    fn waiting(&self) -> (i64, usize) {
        let there = self.descs.as_ref().map_or([false; 2], |d| [d[0].is_some(), d[1].is_some()]);
        let time = |q: &VecDeque<Frame>| match (q.front(), q.back()) {
            (Some(a), Some(b)) => (b.end() - a.pts).max(0),
            _ => 0,
        };
        let shortest = self.queues.iter().zip(there).filter(|q| q.1).map(|q| time(q.0)).min().unwrap_or(0);
        (shortest, self.queues.iter().flatten().map(|f| f.data.len()).sum())
    }
}

impl File {
    pub fn new(send: Send, wake: Box<dyn Fn() + std::marker::Send + Sync>) -> Arc<File> {
        Arc::new(File { state: Mutex::default(), changed: Condvar::new(), send, wake })
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Servo waits with the bytes until it is asked for them.
    pub fn start(self: &Arc<File>) {
        let this = self.clone();
        let _ = std::thread::Builder::new().name("media file".into()).spawn(move || this.run());
        (self.send)(PlayerEvent::NeedData);
    }

    pub fn stop(&self) {
        self.lock().stop = true;
        self.changed.notify_all();
    }

    // What Servo tells.

    pub fn push(&self, data: Vec<u8>) -> Result<(), PlayerError> {
        let mut s = self.lock();
        let at = s.write;
        s.write += data.len() as u64;
        s.bytes += data.len();
        if let Some(old) = s.pieces.insert(at, data) {
            s.bytes -= old.len();
        }
        if s.can_seek {
            while s.bytes > KEEP {
                let read = s.read;
                let Some(at) = s.pieces.iter().find(|p| *p.0 + p.1.len() as u64 + BEHIND < read).map(|p| *p.0) else { break };
                let n = s.pieces.remove(&at).map_or(0, |p| p.len());
                s.bytes -= n;
            }
        }
        let full = s.can_seek && s.bytes > KEEP;
        s.idle = full;
        self.changed.notify_all();
        if full { Err(PlayerError::EnoughData) } else { Ok(()) }
    }

    pub fn end(&self) {
        let mut s = self.lock();
        s.idle = true;
        if s.size.is_none() {
            s.size = Some(s.write);
        }
        self.changed.notify_all();
    }

    pub fn set_size(&self, size: u64) {
        self.lock().size = Some(size);
    }

    pub fn set_can_seek(&self, can: bool) {
        self.lock().can_seek = can;
    }

    // What the player asks.

    pub fn descs(&self) -> Result<Option<[Option<Arc<Desc>>; 2]>, String> {
        let s = self.lock();
        match &s.error {
            Some(e) => Err(e.clone()),
            None => Ok(s.descs.clone()),
        }
    }

    pub fn duration(&self) -> Option<i64> {
        self.lock().duration
    }

    pub fn seek(&self, time: i64, epoch: u32) {
        let mut s = self.lock();
        s.seek = Some(time);
        s.epoch = epoch;
        s.ended = false;
        s.queues = Default::default();
        self.changed.notify_all();
    }

    pub fn next(&self, kind: Kind, epoch: u32) -> Next {
        let mut s = self.lock();
        if s.epoch != epoch || s.seek.is_some() {
            return Next::Wait;
        }
        let ended = s.ended;
        match s.queues[index(kind)].pop_front() {
            Some(f) => {
                self.changed.notify_all();
                Next::Frame(f)
            }
            None if ended => Next::End,
            None => Next::Wait,
        }
    }

    pub fn ahead(&self) -> i64 {
        let s = self.lock();
        if s.ended { i64::MAX } else { s.waiting().0 }
    }

    /// The part of the file that is here, as time: bytes are taken to be
    /// spread evenly.
    pub fn ranges(&self) -> Vec<Range<f64>> {
        let s = self.lock();
        let (Some(size), Some(duration)) = (s.size.filter(|s| *s > 0), s.duration) else { return Vec::new() };
        let time = |at: u64| mse::source::seconds(duration) * at.min(size) as f64 / size as f64;
        let mut out: Vec<Range<f64>> = Vec::new();
        let mut at = 0;
        for from in s.pieces.keys() {
            if *from >= at {
                at = s.reaches(*from);
                match out.last_mut() {
                    Some(l) if l.end >= time(*from) => l.end = time(at),
                    _ => out.push(time(*from)..time(at)),
                }
            }
        }
        out.retain(|r| r.end > r.start);
        out
    }

    fn run(&self) {
        let file = dll::File::open(Arc::new(Reader(self as *const File)));
        let mut file = {
            let mut s = self.lock();
            match file {
                Ok(f) => {
                    s.descs = Some([f.desc(Kind::Video), f.desc(Kind::Audio)]);
                    s.duration = f.duration();
                    if s.descs.as_ref().is_some_and(|d| d[0].is_none() && d[1].is_none()) {
                        s.error = Some("nothing in it that can be played".into());
                    }
                    drop(s);
                    f
                }
                Err(e) => {
                    s.error = Some(e);
                    drop(s);
                    (self.wake)();
                    return;
                }
            }
        };
        (self.wake)();
        let mut failures = 0;
        loop {
            let mut s = self.lock();
            if s.stop {
                return;
            }
            if let Some(time) = s.seek.take() {
                let epoch = s.epoch;
                drop(s);
                if let Err(e) = file.seek(time) {
                    // (Interrupted by another seek, or a file without an
                    // index and nothing to be done.)
                    log::warn!("seek: {e}");
                    let s = self.lock();
                    if s.epoch == epoch && time > 0 {
                        drop(s);
                        let _ = file.seek(0);
                    }
                }
                failures = 0;
                continue;
            }
            let (time, bytes) = s.waiting();
            if s.ended || time > AHEAD || bytes > AHEAD_BYTES {
                drop(self.changed.wait_timeout(s, Duration::from_millis(200)));
                continue;
            }
            let epoch = s.epoch;
            drop(s);
            let read = file.read();
            let mut s = self.lock();
            // (A seek came meanwhile: this frame is of before.)
            if s.epoch != epoch {
                continue;
            }
            match read {
                dll::Read::Frame(kind, f) => {
                    failures = 0;
                    s.queues[index(kind)].push_back(f);
                }
                dll::Read::End => s.ended = true,
                dll::Read::Failed(e) => {
                    log::warn!("{e}");
                    failures += 1;
                    s.ended = failures > 20;
                }
            }
            drop(s);
            (self.wake)();
        }
    }

    /// Bytes at `at`, waiting for them; asks Servo for them if they are not
    /// on their way. `None`: the player has something else to do.
    fn read(&self, at: u64, to: &mut [u8]) -> Option<usize> {
        let mut s = self.lock();
        s.read = at;
        loop {
            if s.stop || s.seek.is_some() {
                return None;
            }
            if let Some(p) = s.piece(at) {
                let n = p.len().min(to.len());
                to[..n].copy_from_slice(&p[..n]);
                return Some(n);
            }
            if s.size.is_some_and(|size| at >= size) {
                return Some(0);
            }
            // The first bytes come by themselves; without knowing whether
            // the server can do parts nothing else is asked for.
            let coming = !s.idle && at >= s.write && (at - s.write < NEAR || !s.can_seek);
            if coming || s.write == 0 && !s.idle {
                s = self.changed.wait_timeout(s, Duration::from_millis(200)).unwrap_or_else(|e| e.into_inner()).0;
                continue;
            }
            drop(s);
            let (lock_channel, answer) = generic_channel::channel()?;
            (self.send)(PlayerEvent::SeekData(at, SeekLock { lock_channel }));
            // (An error when the element has no use for this player.)
            let (done, ack) = answer.recv().ok()?;
            if done {
                let mut s = self.lock();
                s.write = at;
                s.idle = false;
            }
            let _ = ack.send(());
            if !done {
                return None;
            }
            (self.send)(PlayerEvent::NeedData);
            s = self.lock();
        }
    }
}

/// The file as FFmpeg reads it, in `run`, which has the `File` all the time.
struct Reader(*const File);

unsafe impl std::marker::Send for Reader {}
unsafe impl Sync for Reader {}

impl Bytes for Reader {
    fn read(&self, at: u64, to: &mut [u8]) -> Option<usize> {
        unsafe { &*self.0 }.read(at, to)
    }

    fn size(&self) -> Option<u64> {
        // (Known once the answer's header is there: the first bytes.)
        let f = unsafe { &*self.0 };
        let mut s = f.lock();
        while !s.stop && s.write == 0 && !s.idle {
            s = f.changed.wait_timeout(s, Duration::from_millis(200)).unwrap_or_else(|e| e.into_inner()).0;
        }
        s.size
    }
}
