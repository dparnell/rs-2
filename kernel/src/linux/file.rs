//! Open files: what a file descriptor refers to, and reading and writing it.

use alloc::collections::VecDeque;
use alloc::format;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, AtomicU64, Ordering};

use linux_support::disk::AWAY;
use linux_support::errno::*;
use linux_support::fs::{mode, Stat};

use super::poll::{Epoll, IN, OUT, ERR, HUP};
use super::procfs::{self, PNode};
use super::sock::Sock;
use super::tty::Tty;
use super::volume::Need;
use super::vfs::{Held, Node, View};
use super::{ctl::Log, wait_for, Container, Notify, Proc, Res};
use crate::net::Waiter;
use crate::sync::SpinLock;

pub const O_WRONLY: u32 = 1;
pub const O_RDWR: u32 = 2;
pub const O_CREAT: u32 = 0o100;
pub const O_EXCL: u32 = 0o200;
pub const O_NOCTTY: u32 = 0o400;
pub const O_TRUNC: u32 = 0o1000;
pub const O_APPEND: u32 = 0o2000;
pub const O_NONBLOCK: u32 = 0o4000;
pub const O_DIRECTORY: u32 = 0o200000;
pub const O_NOFOLLOW: u32 = 0o400000;
pub const O_CLOEXEC: u32 = 0o2000000;
pub const O_PATH: u32 = 0o10000000;
pub const O_TMPFILE: u32 = 0o20000000;
/// What F_SETFL may change.
pub const SETFL: u32 = O_APPEND | O_NONBLOCK | 0o20000 | 0o40000;

pub enum Kind {
    File(Held),
    Dir(Node),
    /// A file of /proc: its text when it was opened.
    Text(PNode, Vec<u8>),
    Null,
    Zero,
    Full,
    Random,
    Pipe { p: Arc<Pipe>, read: bool, write: bool },
    Log(Arc<Log>, u8),
    Tty(Arc<Tty>),
    Master(Arc<Tty>),
    Sock(Sock),
    Epoll(Arc<Epoll>),
    Event { n: SpinLock<u64>, note: Notify, semaphore: bool },
    Timer(Arc<TimerFile>),
    /// signalfd: its set.
    Signals(AtomicU64),
    /// O_PATH.
    Path(Node),
    Pid(Arc<Proc>),
    /// inotify: never says anything.
    Watcher(AtomicU32),
}

pub struct TimerFile {
    pub timer: Arc<super::timer::Timer>,
    pub ran_out: AtomicU64,
    pub note: Notify,
    pub real: bool,
}

#[derive(Default)]
pub struct Pos {
    pub at: u64,
    /// Reading a directory: the entries given out, and the last name.
    pub given: u64,
    pub after: Option<Vec<u8>>,
}

pub struct OpenFile {
    pub kind: Kind,
    pub flags: AtomicU32,
    pub pos: SpinLock<Pos>,
    /// Where it was found.
    pub at: Option<(Node, Vec<u8>)>,
}

impl OpenFile {
    pub fn new(kind: Kind, flags: u32) -> Arc<OpenFile> {
        Self::at(kind, flags, None)
    }

    pub fn at(kind: Kind, flags: u32, at: Option<(Node, Vec<u8>)>) -> Arc<OpenFile> {
        Arc::new(OpenFile { kind, flags: AtomicU32::new(flags & !(O_CREAT | O_EXCL | O_NOCTTY | O_TRUNC | O_CLOEXEC)), pos: SpinLock::new(Pos::default()), at })
    }

    pub fn flags(&self) -> u32 {
        self.flags.load(Ordering::Relaxed)
    }
    pub fn nonblock(&self) -> bool {
        self.flags() & O_NONBLOCK != 0
    }
    pub fn readable(&self) -> bool {
        self.flags() & (3 | O_PATH) != O_WRONLY && self.flags() & O_PATH == 0
    }
    pub fn writable(&self) -> bool {
        self.flags() & 3 != 0 && self.flags() & O_PATH == 0
    }

    /// The place it is, for paths relative to it and /proc/PID/fd.
    pub fn node(self: &Arc<Self>) -> Node {
        match &self.kind {
            Kind::File(h) => Node::Mem(h.clone()),
            Kind::Dir(n) | Kind::Path(n) => n.clone(),
            Kind::Text(n, _) => Node::Proc(*n),
            _ => match &self.at {
                Some((Node::Mem(d), name)) if matches!(self.kind, Kind::Null | Kind::Zero | Kind::Full | Kind::Random) => {
                    let i = d.fs.fs.lock().lookup(d.ino, name);
                    i.map_or_else(|_| Node::File(self.clone()), |i| Node::Mem(Held::new(&d.fs, i)))
                }
                _ => Node::File(self.clone()),
            },
        }
    }

    pub fn held(&self) -> Option<&Held> {
        match &self.kind {
            Kind::File(h) | Kind::Path(Node::Mem(h)) | Kind::Dir(Node::Mem(h)) => Some(h),
            _ => None,
        }
    }

    /// What /proc/PID/fd/N says.
    pub fn describe(&self, v: &View) -> Vec<u8> {
        if let Kind::Dir(n) = &self.kind {
            return v.path_of(n);
        }
        if let Some((d, n)) = &self.at {
            return v.path_in(d, n);
        }
        let id = self as *const _ as usize >> 4 & 0xff_ffff;
        match &self.kind {
            Kind::Pipe { p, .. } => format!("pipe:[{}]", Arc::as_ptr(p) as usize >> 4 & 0xff_ffff),
            Kind::Sock(_) => format!("socket:[{id}]"),
            Kind::Tty(t) => t.name(),
            Kind::Log(..) => format!("pipe:[{}]", 100),
            Kind::Epoll(_) => "anon_inode:[eventpoll]".into(),
            Kind::Event { .. } => "anon_inode:[eventfd]".into(),
            Kind::Timer(_) => "anon_inode:[timerfd]".into(),
            Kind::Signals(_) => "anon_inode:[signalfd]".into(),
            Kind::File(_) => "/memfd: (deleted)".into(),
            _ => "anon_inode:[file]".into(),
        }
        .into_bytes()
    }

    pub fn stat(&self) -> Res<Stat> {
        let special = |m: u32, rdev: u32| {
            let now = super::real_ns();
            Ok(Stat { ino: self as *const _ as u64 >> 4 & 0xff_ffff, mode: m, nlink: 1, rdev, atime: now, mtime: now, ctime: now, ..Stat::default() })
        };
        match &self.kind {
            Kind::File(h) | Kind::Path(Node::Mem(h)) | Kind::Dir(Node::Mem(h)) => h.fs.fs.lock().stat(h.ino),
            Kind::Null => special(mode::CHR | 0o666, 0x103),
            Kind::Zero => special(mode::CHR | 0o666, 0x105),
            Kind::Full => special(mode::CHR | 0o666, 0x107),
            Kind::Random => special(mode::CHR | 0o666, 0x109),
            Kind::Pipe { p, .. } => {
                if let Some(h) = &p.at {
                    return h.fs.fs.lock().stat(h.ino);
                }
                let mut s = special(mode::FIFO | 0o600, 0)?;
                s.ino = Arc::as_ptr(p) as u64 >> 4 & 0xff_ffff;
                Ok(s)
            }
            Kind::Log(..) => special(mode::FIFO | 0o600, 0),
            Kind::Tty(t) => match t.device() {
                Some((_, s)) => Ok(s),
                None => special(mode::CHR | 0o620, 136 << 8 | t.index),
            },
            Kind::Master(_) => special(mode::CHR | 0o666, 0x502),
            Kind::Sock(_) => special(mode::SOCK | 0o777, 0),
            _ => special(0o600, 0),
        }
    }

    /// Read what there is; EAGAIN if nothing is yet. `at`: pread.
    pub fn read(&self, out: &mut [u8], at: Option<u64>) -> Res<usize> {
        if !self.readable() {
            return Err(EBADF);
        }
        match &self.kind {
            Kind::File(h) => {
                if let Some(o) = at {
                    return h.fs.read(h.ino, o, out);
                }
                let mut done = 0;
                while done < out.len() {
                    let r = {
                        let mut p = self.pos.lock();
                        let r = h.fs.try_read(h.ino, p.at, &mut out[done..]);
                        p.at += *r.as_ref().unwrap_or(&0) as u64;
                        r
                    };
                    let e = match r {
                        Ok(0) => break,
                        Ok(n) => {
                            done += n;
                            continue;
                        }
                        Err(Need::Pages(w)) => match h.fs.load(h.ino, &w) {
                            Ok(()) => continue,
                            Err(e) => e,
                        },
                        Err(Need::Error(e)) => e,
                    };
                    return if done > 0 { Ok(done) } else { Err(e) };
                }
                Ok(done)
            }
            Kind::Text(_, t) => {
                let mut p = self.pos.lock();
                let from = at.unwrap_or(p.at).min(t.len() as u64) as usize;
                let n = out.len().min(t.len() - from);
                out[..n].copy_from_slice(&t[from..from + n]);
                if at.is_none() {
                    p.at += n as u64;
                }
                Ok(n)
            }
            Kind::Dir(_) => Err(EISDIR),
            Kind::Null => Ok(0),
            Kind::Zero | Kind::Full => {
                out.fill(0);
                Ok(out.len())
            }
            Kind::Random => {
                crate::chardev::random_fill(out);
                Ok(out.len())
            }
            _ if at.is_some() => Err(ESPIPE),
            Kind::Pipe { p, .. } => p.read(out),
            Kind::Tty(t) => t.read(out),
            Kind::Master(t) => t.master_read(out),
            Kind::Sock(s) => s.recv(out, 0).map(|r| r.len),
            Kind::Event { n, note, semaphore } => {
                if out.len() < 8 {
                    return Err(EINVAL);
                }
                let v = {
                    let mut g = n.lock();
                    if *g == 0 {
                        return Err(EAGAIN);
                    }
                    let v = if *semaphore { 1 } else { *g };
                    *g -= v;
                    v
                };
                note.fire();
                out[..8].copy_from_slice(&v.to_le_bytes());
                Ok(8)
            }
            Kind::Timer(t) => {
                if out.len() < 8 {
                    return Err(EINVAL);
                }
                match t.ran_out.swap(0, Ordering::AcqRel) {
                    0 => Err(EAGAIN),
                    n => {
                        out[..8].copy_from_slice(&n.to_le_bytes());
                        Ok(8)
                    }
                }
            }
            Kind::Signals(set) => {
                if out.len() < 128 {
                    return Err(EINVAL);
                }
                let th = crate::task::sched::current();
                let t = th.linux.get().ok_or(EINVAL)?;
                let mut n = 0;
                while n + 128 <= out.len() {
                    let Some(i) = super::signal::take(t, set.load(Ordering::Relaxed)) else { break };
                    let b = &mut out[n..n + 128];
                    b.fill(0);
                    b[0..4].copy_from_slice(&i.sig.to_le_bytes());
                    b[8..12].copy_from_slice(&i.code.to_le_bytes());
                    b[12..16].copy_from_slice(&i.pid.to_le_bytes());
                    b[16..20].copy_from_slice(&i.uid.to_le_bytes());
                    b[40..44].copy_from_slice(&(i.value as u32).to_le_bytes());
                    b[48..56].copy_from_slice(&i.value.to_le_bytes());
                    n += 128;
                }
                if n == 0 { Err(EAGAIN) } else { Ok(n) }
            }
            Kind::Watcher(_) => Err(EAGAIN),
            _ => Err(EINVAL),
        }
    }

    pub fn write(&self, data: &[u8], at: Option<u64>) -> Res<usize> {
        if !self.writable() {
            return Err(EBADF);
        }
        match &self.kind {
            Kind::File(h) => {
                let now = super::real_ns();
                if let Some(o) = at {
                    return h.fs.write(h.ino, o, data, now);
                }
                h.fs.ease()?;
                loop {
                    let want = {
                        let mut p = self.pos.lock();
                        let mut g = h.fs.fs.lock();
                        if self.flags() & O_APPEND != 0 {
                            p.at = g.stat(h.ino)?.size;
                        }
                        match g.write(h.ino, p.at, data, now) {
                            Err(AWAY) => g.edges(h.ino, &[p.at, p.at + data.len() as u64]),
                            r => {
                                p.at += r? as u64;
                                return r;
                            }
                        }
                    };
                    h.fs.load(h.ino, &want)?;
                }
            }
            Kind::Text(n, _) => procfs_write(n, data),
            Kind::Null | Kind::Zero | Kind::Random => Ok(data.len()),
            Kind::Full => Err(ENOSPC),
            Kind::Log(l, stream) => {
                l.put(*stream, data);
                Ok(data.len())
            }
            _ if at.is_some() => Err(ESPIPE),
            Kind::Pipe { p, .. } => p.write(data),
            Kind::Tty(t) => t.write(data),
            Kind::Master(t) => {
                let th = crate::task::sched::current();
                let task = th.linux.get().ok_or(EINVAL)?;
                t.input(&task.proc.c, data);
                Ok(data.len())
            }
            Kind::Sock(s) => s.send(data, 0, None, None),
            Kind::Event { n, note, .. } => {
                let v = u64::from_le_bytes(data.get(..8).ok_or(EINVAL)?.try_into().unwrap());
                if v == u64::MAX {
                    return Err(EINVAL);
                }
                {
                    let mut g = n.lock();
                    if *g > u64::MAX - 1 - v {
                        return Err(EAGAIN);
                    }
                    *g += v;
                }
                note.fire();
                Ok(8)
            }
            _ => Err(EINVAL),
        }
    }

    /// What poll() says.
    pub fn poll(&self) -> u32 {
        match &self.kind {
            Kind::Pipe { p, read, write } => p.poll(*read, *write),
            Kind::Tty(t) => t.poll(),
            Kind::Master(t) => t.master_poll(),
            Kind::Sock(s) => s.poll(),
            Kind::Epoll(e) => if e.any() { IN } else { 0 },
            Kind::Event { n, .. } => {
                let n = *n.lock();
                (if n > 0 { IN } else { 0 }) | if n < u64::MAX - 1 { OUT } else { 0 }
            }
            Kind::Timer(t) => if t.ran_out.load(Ordering::Acquire) > 0 { IN } else { 0 },
            Kind::Signals(set) => {
                let th = crate::task::sched::current();
                match th.linux.get() {
                    Some(t) if super::signal::pending(t) & set.load(Ordering::Relaxed) != 0 => IN,
                    _ => 0,
                }
            }
            Kind::Pid(p) => if p.dead() { IN } else { 0 },
            Kind::Watcher(_) => 0,
            Kind::Log(..) => OUT,
            _ => IN | OUT,
        }
    }

    fn note(&self) -> Option<&Notify> {
        Some(match &self.kind {
            Kind::Pipe { p, .. } => &p.note,
            Kind::Tty(t) | Kind::Master(t) => &t.note,
            Kind::Event { note, .. } => note,
            Kind::Timer(t) => &t.note,
            Kind::Pid(p) => &p.note,
            Kind::Sock(s) => return s.note(),
            _ => return None,
        })
    }

    /// Register `w` for changes of what [`OpenFile::poll`] says.
    pub fn watch(&self, w: &Arc<Waiter>) {
        if let Some(n) = self.note() {
            n.watch(w);
        }
        match &self.kind {
            Kind::Sock(s) => s.watch_net(w, true),
            Kind::Epoll(e) => e.watch(w),
            Kind::Signals(_) => {
                if let Some(t) = crate::task::sched::current().linux.get() {
                    t.proc.sig_note.watch(w);
                }
            }
            _ => {}
        }
    }

    pub fn unwatch(&self, w: &Arc<Waiter>) {
        if let Some(n) = self.note() {
            n.unwatch(w);
        }
        match &self.kind {
            Kind::Sock(s) => s.watch_net(w, false),
            Kind::Epoll(e) => e.unwatch(w),
            Kind::Signals(_) => {
                if let Some(t) = crate::task::sched::current().linux.get() {
                    t.proc.sig_note.unwatch(w);
                }
            }
            _ => {}
        }
    }

    /// Changes whenever something happened to the file (edge-triggered
    /// epoll).
    pub fn edge(&self) -> u64 {
        match &self.kind {
            Kind::Sock(s) => s.edge(),
            _ => self.note().map_or(0, |n| n.count()),
        }
    }

    /// Run `op` until it says something else than EAGAIN, sleeping in
    /// between unless the file is non-blocking.
    pub fn blocking<T>(&self, nonblock: bool, timeout_ns: u64, mut op: impl FnMut() -> Res<T>) -> Res<T> {
        match op() {
            Err(EAGAIN) if !nonblock => {}
            r => return r,
        }
        let w = Waiter::new();
        self.watch(&w);
        let r = wait_for(&w, (timeout_ns != 0).then(|| super::ticks_in(timeout_ns)), op);
        self.unwatch(&w);
        r
    }
}

fn procfs_write(n: &PNode, data: &[u8]) -> Res<usize> {
    if n.path().ends_with(b"/comm") {
        if let Some(t) = crate::task::sched::current().linux.get() {
            let v: Vec<u8> = data.trim_ascii().iter().take(15).copied().collect();
            *t.comm.lock() = v;
        }
    }
    Ok(data.len())
}

impl Drop for OpenFile {
    fn drop(&mut self) {
        match &self.kind {
            Kind::Pipe { p, read, write } => p.leave(*read, *write),
            Kind::Sock(s) => s.close(),
            Kind::Tty(t) => t.opened(-1),
            Kind::Master(t) => t.hang_up(),
            Kind::File(h) => {
                let me = self as *const _ as u64 | 1 << 63;
                unlock_all(h, me);
            }
            _ => {}
        }
    }
}

/// A pipe, or a FIFO in a file system.
pub struct Pipe {
    st: SpinLock<PipeState>,
    pub note: Notify,
    pub at: Option<Held>,
}

struct PipeState {
    data: VecDeque<u8>,
    size: usize,
    readers: u32,
    writers: u32,
    /// How often each kind has been opened (a FIFO's open waits for the
    /// other side).
    opens: (u64, u64),
}

impl Pipe {
    pub fn new(at: Option<Held>) -> Arc<Pipe> {
        Arc::new(Pipe { st: SpinLock::new(PipeState { data: VecDeque::new(), size: 65536, readers: 0, writers: 0, opens: (0, 0) }), note: Notify::new(), at })
    }

    /// An end of it.
    pub fn end(self: &Arc<Self>, read: bool, write: bool, flags: u32) -> Arc<OpenFile> {
        {
            let mut s = self.st.lock();
            if read {
                s.readers += 1;
                s.opens.0 += 1;
            }
            if write {
                s.writers += 1;
                s.opens.1 += 1;
            }
        }
        self.note.fire();
        let acc = if read && write { O_RDWR } else if write { O_WRONLY } else { 0 };
        OpenFile::new(Kind::Pipe { p: self.clone(), read, write }, flags & !3 | acc)
    }

    fn leave(&self, read: bool, write: bool) {
        {
            let mut s = self.st.lock();
            s.readers -= read as u32;
            s.writers -= write as u32;
        }
        self.note.fire();
    }

    pub fn read(&self, out: &mut [u8]) -> Res<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        let n = {
            let mut s = self.st.lock();
            if s.data.is_empty() {
                return if s.writers == 0 { Ok(0) } else { Err(EAGAIN) };
            }
            let n = out.len().min(s.data.len());
            let (a, b) = s.data.as_slices();
            let k = n.min(a.len());
            out[..k].copy_from_slice(&a[..k]);
            out[k..n].copy_from_slice(&b[..n - k]);
            s.data.drain(..n);
            n
        };
        self.note.fire();
        Ok(n)
    }

    pub fn write(&self, data: &[u8]) -> Res<usize> {
        let n = {
            let mut s = self.st.lock();
            if s.readers == 0 {
                return Err(EPIPE);
            }
            let room = s.size.saturating_sub(s.data.len());
            // Up to PIPE_BUF bytes: all or nothing.
            if room == 0 && !data.is_empty() || data.len() <= 4096 && room < data.len() {
                return Err(EAGAIN);
            }
            let n = data.len().min(room);
            s.data.extend(&data[..n]);
            n
        };
        self.note.fire();
        Ok(n)
    }

    /// Input from outside the container, where nobody holds an end.
    pub fn feed(&self, data: &[u8]) -> usize {
        self.write(data).unwrap_or(0)
    }

    fn poll(&self, read: bool, write: bool) -> u32 {
        let s = self.st.lock();
        let mut e = 0;
        if read {
            e |= if s.data.is_empty() { 0 } else { IN };
            e |= if s.writers == 0 && s.opens.1 > 0 { HUP } else { 0 };
        }
        if write {
            e |= if s.size.saturating_sub(s.data.len()) >= 4096 { OUT } else { 0 };
            e |= if s.readers == 0 { ERR } else { 0 };
        }
        e
    }

    pub fn available(&self) -> usize {
        self.st.lock().data.len()
    }

    pub fn size(&self, new: Option<usize>) -> usize {
        let mut s = self.st.lock();
        if let Some(n) = new {
            s.size = n.clamp(4096, 1 << 20).next_power_of_two();
        }
        s.size
    }
}

fn open_fifo(c: &Container, h: &Held, flags: u32) -> Res<Arc<OpenFile>> {
    let p = {
        let new = Pipe::new(Some(h.clone()));
        let mut g = c.fifos.lock();
        let e = g.entry((h.fs.id, h.ino)).or_insert_with(Weak::new);
        match e.upgrade() {
            Some(p) => p,
            None => {
                *e = Arc::downgrade(&new);
                new
            }
        }
    };
    let (read, write) = (flags & 3 != O_WRONLY, flags & 3 != 0);
    if write && !read && flags & O_NONBLOCK != 0 && p.st.lock().readers == 0 {
        return Err(ENXIO);
    }
    let before = p.st.lock().opens;
    let f = p.end(read, write, flags);
    if flags & O_NONBLOCK == 0 && read != write {
        super::wait_on(&p.note, None, || {
            let s = p.st.lock();
            let there = if read { s.writers > 0 || s.opens.1 > before.1 } else { s.readers > 0 || s.opens.0 > before.0 };
            if there { Ok(()) } else { Err(EAGAIN) }
        })?;
    }
    Ok(f)
}

/// Open what a path led to.
pub fn open(v: &View, n: Node, flags: u32, at: Option<(Node, Vec<u8>)>) -> Res<Arc<OpenFile>> {
    if flags & O_PATH != 0 {
        return Ok(OpenFile::at(Kind::Path(n), flags, at));
    }
    let want = match flags & 3 {
        0 => 4,
        1 => 2,
        _ => 6,
    };
    let st = n.stat(&v.c)?;
    if flags & O_DIRECTORY != 0 && !st.is_dir() {
        return Err(ENOTDIR);
    }
    if !matches!(n, Node::File(_)) {
        v.cred.may(&st, want)?;
    }
    let kind = match &n {
        Node::Mem(h) => match st.mode & mode::FMT {
            mode::REG => {
                if want & 2 != 0 {
                    v.not_read_only(h)?;
                }
                if flags & O_TRUNC != 0 && want & 2 != 0 {
                    h.fs.truncate(h.ino, 0)?;
                }
                Kind::File(h.clone())
            }
            mode::DIR => {
                if want & 2 != 0 {
                    return Err(EISDIR);
                }
                Kind::Dir(n.clone())
            }
            mode::CHR => return open_device(v, st.rdev, flags, at),
            mode::FIFO => return open_fifo(&v.c, h, flags),
            mode::LNK => return Err(ELOOP),
            _ => return Err(ENXIO),
        },
        Node::Proc(p) => {
            if st.is_dir() {
                if want & 2 != 0 {
                    return Err(EISDIR);
                }
                Kind::Dir(n.clone())
            } else if st.is_link() {
                return Err(ELOOP);
            } else {
                Kind::Text(*p, procfs::read(v, p)?)
            }
        }
        Node::File(f) => match &f.kind {
            Kind::Pipe { p, .. } => return Ok(p.end(flags & 3 != O_WRONLY, flags & 3 != 0, flags)),
            Kind::Log(l, s) => Kind::Log(l.clone(), *s),
            Kind::Tty(t) => {
                t.opened(1);
                Kind::Tty(t.clone())
            }
            _ => return Err(ENXIO),
        },
    };
    Ok(OpenFile::at(kind, flags, at))
}

fn open_device(v: &View, dev: u32, flags: u32, at: Option<(Node, Vec<u8>)>) -> Res<Arc<OpenFile>> {
    let kind = match (dev >> 8, dev & 0xff) {
        (1, 3) => Kind::Null,
        (1, 5) => Kind::Zero,
        (1, 7) => Kind::Full,
        (1, 8 | 9) => Kind::Random,
        (5, 0 | 1) => {
            let sid = v.proc.as_ref().map_or(0, |p| p.sid.load(Ordering::Relaxed));
            let mut ts: Vec<Arc<Tty>> = v.c.ptys.lock().values().filter_map(|t| t.upgrade()).collect();
            ts.extend(v.c.io.tty.clone());
            let t = ts.into_iter().find(|t| t.session() == sid).ok_or(ENXIO)?;
            t.opened(1);
            return Ok(OpenFile::new(Kind::Tty(t), flags));
        }
        (5, 2) => {
            let t = Tty::new_pty(&v.c)?;
            return Ok(OpenFile::new(Kind::Master(t), flags));
        }
        (136, n) => {
            let t = v.c.ptys.lock().get(&n).and_then(|t| t.upgrade()).or_else(|| v.c.io.tty.clone().filter(|t| t.index == n)).ok_or(EIO)?;
            t.opened(1);
            if flags & O_NOCTTY == 0 {
                if let Some(p) = &v.proc {
                    t.adopt(p);
                }
            }
            Kind::Tty(t)
        }
        _ => return Err(ENXIO),
    };
    Ok(OpenFile::at(kind, flags, at))
}

/// A descriptor.
#[derive(Clone)]
pub struct Fd {
    pub file: Arc<OpenFile>,
    pub cloexec: bool,
}

/// A process's descriptors.
#[derive(Clone, Default)]
pub struct Files(Vec<Option<Fd>>);

impl Files {
    pub fn get(&self, n: i32) -> Res<Arc<OpenFile>> {
        self.fd(n).map(|f| f.file.clone())
    }

    pub fn fd(&self, n: i32) -> Res<&Fd> {
        self.0.get(n as usize).and_then(|f| f.as_ref()).ok_or(EBADF)
    }

    pub fn set_cloexec(&mut self, n: i32, on: bool) -> Res<()> {
        self.0.get_mut(n as usize).and_then(|f| f.as_mut()).ok_or(EBADF)?.cloexec = on;
        Ok(())
    }

    /// The lowest free number from `min` on, below `limit`.
    pub fn add(&mut self, file: Arc<OpenFile>, cloexec: bool, min: i32, limit: u64) -> Res<i32> {
        let min = min as usize;
        let n = (min..self.0.len()).find(|&i| self.0[i].is_none()).unwrap_or(self.0.len().max(min));
        if n as u64 >= limit {
            return Err(EMFILE);
        }
        drop(self.put(n, Fd { file, cloexec }));
        Ok(n as i32)
    }

    /// Put it in place `n`; what was there is returned, to be dropped
    /// without the lock.
    pub fn put(&mut self, n: usize, f: Fd) -> Option<Fd> {
        if self.0.len() <= n {
            self.0.resize_with(n + 1, || None);
        }
        self.0[n].replace(f)
    }

    pub fn take(&mut self, n: i32) -> Res<Fd> {
        self.0.get_mut(n as usize).and_then(|f| f.take()).ok_or(EBADF)
    }

    pub fn numbers(&self) -> Vec<i32> {
        self.0.iter().enumerate().filter(|(_, f)| f.is_some()).map(|(i, _)| i as i32).collect()
    }

    /// Those that do not outlive execve.
    pub fn take_cloexec(&mut self) -> Vec<Fd> {
        self.0.iter_mut().filter(|f| f.as_ref().is_some_and(|f| f.cloexec)).filter_map(|f| f.take()).collect()
    }
}

/// A lock on part of a file (fcntl) or all of it (flock).
#[derive(Clone, Copy)]
pub struct Lock {
    pub ino: u64,
    pub start: u64,
    pub end: u64,
    pub write: bool,
    /// The process, or (bit 63) the open file.
    pub owner: u64,
    pub pid: i32,
}

/// One in the way of `l`.
pub fn conflict(h: &Held, l: &Lock) -> Option<Lock> {
    let kind = |o: u64| o >> 63;
    h.fs.locks.lock().iter().find(|x| x.ino == l.ino && x.owner != l.owner && kind(x.owner) == kind(l.owner) && (x.write || l.write) && x.start < l.end && l.start < x.end).copied()
}

/// Set (or, without `set`, take away) a lock; EAGAIN if another is in the
/// way.
pub fn lock(h: &Held, l: Lock, set: bool) -> Res<()> {
    if set && conflict(h, &l).is_some() {
        return Err(EAGAIN);
    }
    {
        let mut g = h.fs.locks.lock();
        let mut out = Vec::new();
        for x in g.drain(..) {
            if x.ino != l.ino || x.owner != l.owner || x.end <= l.start || l.end <= x.start {
                out.push(x);
                continue;
            }
            if x.start < l.start {
                out.push(Lock { end: l.start, ..x });
            }
            if x.end > l.end {
                out.push(Lock { start: l.end, ..x });
            }
        }
        if set {
            out.push(l);
        }
        *g = out;
    }
    h.fs.lock_note.fire();
    Ok(())
}

/// All locks `owner` has on the file go.
pub fn unlock_all(h: &Held, owner: u64) {
    let had = {
        let mut g = h.fs.locks.lock();
        let n = g.len();
        g.retain(|l| l.ino != h.ino || l.owner != owner);
        n != g.len()
    };
    if had {
        h.fs.lock_note.fire();
    }
}
