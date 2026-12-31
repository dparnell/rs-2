//! The system calls (x86-64 numbers).

use alloc::collections::BTreeMap;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};

use linux_support::errno::*;
use linux_support::fs::{mode, Stat};

use super::file::{self, Fd, Kind, OpenFile, Pipe, *};
use super::mm::{Backing, R, TOP, W, X};
use super::poll::{self, Epoll};
use super::signal::{self, Info};
use super::sock::{self, MSG_DONTWAIT, MSG_NOSIGNAL, MSG_PEEK};
use super::timer::Timer;
use super::vfs::{FileSys, Held, Node, View};
use super::{buffer, futex, mono_ns, real_ns, sched, ticks_in, wait_on, NewProc, Proc, Res, State, Task, ERESTARTNOHAND, ERESTARTSYS};
use crate::arch::idt::TrapFrame;
use crate::sync::{Once, SpinLock};

/// The capabilities Docker leaves a container's root.
pub const CAPS: u64 = 0xa804_25fb;

const AT_FDCWD: i32 = -100;
const AT_SYMLINK_NOFOLLOW: u32 = 0x100;
const AT_REMOVEDIR: u32 = 0x200;
const AT_SYMLINK_FOLLOW: u32 = 0x400;
const AT_EMPTY_PATH: u32 = 0x1000;
const PATH_MAX: usize = 4096;
/// The most one read or write moves at a time.
const CHUNK: usize = 256 << 10;

/// A System V shared memory segment.
pub struct Shm {
    pub id: i32,
    key: AtomicI32,
    size: u64,
    file: Held,
    perm: SpinLock<(u32, u32, u32)>,
    cpid: i32,
    lpid: AtomicI32,
    ctime: i64,
    atime: AtomicU64,
    removed: AtomicBool,
}

#[derive(Default)]
pub struct ShmTable {
    next: i32,
    all: BTreeMap<i32, Arc<Shm>>,
}

impl ShmTable {
    /// Attachments: every reference but the table's.
    fn attached(s: &Arc<Shm>) -> usize {
        Arc::strong_count(s) - 1
    }
    fn purge(&mut self) {
        self.all.retain(|_, s| !s.removed.load(Ordering::Relaxed) || Self::attached(s) > 0);
    }
}

/// Where shared memory without a file is.
fn shared() -> &'static Arc<FileSys> {
    static SHARED: Once<Arc<FileSys>> = Once::new();
    static MAKING: SpinLock<()> = SpinLock::new(());
    if SHARED.get().is_none() {
        let f = FileSys::new(linux_support::fs::Fs::new(), "shm");
        let _g = MAKING.lock();
        if SHARED.get().is_none() {
            SHARED.set(f);
        }
    }
    SHARED.get().unwrap()
}

fn shared_file(len: u64, v: &super::vfs::Cred) -> Res<Held> {
    let fs = shared();
    let mut g = fs.fs.lock();
    let i = g.anonymous(0o600, v.who());
    g.truncate(i, len, real_ns())?;
    drop(g);
    Ok(Held::adopt(fs, i))
}

/// A system call.
struct Call<'a> {
    t: &'a Arc<Task>,
    p: &'a Arc<Proc>,
    f: &'a mut TrapFrame,
}

type Ret = Res<i64>;

pub fn call(t: &Arc<Task>, f: &mut TrapFrame) {
    let n = f.rax;
    let a = [f.rdi, f.rsi, f.rdx, f.r10, f.r8, f.r9];
    let p = &t.proc;
    let mut c = Call { t, p, f };
    let r = c.run(n, a);
    let v = match r {
        // rt_sigreturn and execve have set the whole frame.
        Ok(v) if n != 15 && !(matches!(n, 59 | 322) && v == 0) => {
            f.rax = v as u64;
            v
        }
        Ok(v) => v,
        Err(e) => {
            f.rax = -(e as i64) as u64;
            -(e as i64)
        }
    };
    let trace = super::TRACE.load(Ordering::Relaxed);
    if trace & 1 != 0 || trace & 2 != 0 && r == Err(ENOSYS) {
        crate::println!("linux: [{}] call {n}({:#x}, {:#x}, {:#x}, {:#x}, {:#x}, {:#x}) = {v:#x} ({v})", t.tid, a[0], a[1], a[2], a[3], a[4], a[5]);
    }
}

fn le32(b: &[u8], o: usize) -> u32 {
    u32::from_le_bytes(b[o..o + 4].try_into().unwrap())
}
fn le64(b: &[u8], o: usize) -> u64 {
    u64::from_le_bytes(b[o..o + 8].try_into().unwrap())
}

fn timespec(ns: i64) -> [u8; 16] {
    let mut b = [0; 16];
    b[..8].copy_from_slice(&ns.div_euclid(1_000_000_000).to_le_bytes());
    b[8..].copy_from_slice(&ns.rem_euclid(1_000_000_000).to_le_bytes());
    b
}

fn timeval(ns: i64) -> [u8; 16] {
    let mut b = timespec(ns);
    let us = le64(&b, 8) / 1000;
    b[8..].copy_from_slice(&us.to_le_bytes());
    b
}

fn stat_bytes(dev: u64, s: &Stat) -> [u8; 144] {
    let mut b = [0u8; 144];
    let mut w = |o: usize, v: u64| b[o..o + 8].copy_from_slice(&v.to_le_bytes());
    w(0, dev);
    w(8, s.ino);
    w(16, s.nlink as u64);
    w(24, s.mode as u64 | (s.uid as u64) << 32);
    w(32, s.gid as u64);
    w(40, s.rdev as u64);
    w(48, s.size);
    w(56, 4096);
    w(64, s.blocks);
    for (i, t) in [s.atime, s.mtime, s.ctime].into_iter().enumerate() {
        w(72 + i * 16, t.div_euclid(1_000_000_000) as u64);
        w(80 + i * 16, t.rem_euclid(1_000_000_000) as u64);
    }
    b
}

fn statx_bytes(dev: u64, s: &Stat) -> [u8; 256] {
    let mut b = [0u8; 256];
    let mut w = |o: usize, v: &[u8]| b[o..o + v.len()].copy_from_slice(v);
    w(0, &0x7ffu32.to_le_bytes());
    w(4, &4096u32.to_le_bytes());
    w(16, &s.nlink.to_le_bytes());
    w(20, &s.uid.to_le_bytes());
    w(24, &s.gid.to_le_bytes());
    w(28, &(s.mode as u16).to_le_bytes());
    w(32, &s.ino.to_le_bytes());
    w(40, &s.size.to_le_bytes());
    w(48, &s.blocks.to_le_bytes());
    for (i, t) in [s.atime, s.ctime, s.ctime, s.mtime].into_iter().enumerate() {
        w(64 + i * 16, &timespec(t)[..12]);
    }
    w(128, &(s.rdev >> 8).to_le_bytes());
    w(132, &(s.rdev & 0xff).to_le_bytes());
    w(136, &((dev >> 8) as u32).to_le_bytes());
    w(140, &((dev & 0xff) as u32).to_le_bytes());
    b
}

fn deadline(ns: Option<u64>) -> Option<u64> {
    ns.map(ticks_in)
}

impl Call<'_> {
    fn view(&self) -> View {
        View::of(self.p)
    }
    fn cwd(&self) -> Node {
        self.p.dirs.lock().cwd.clone()
    }
    fn file(&self, fd: u64) -> Res<Arc<OpenFile>> {
        self.p.files.lock().get(fd as i32)
    }
    fn path(&self, at: u64) -> Res<Vec<u8>> {
        self.p.string(at, PATH_MAX - 1)
    }
    fn add_fd(&self, f: Arc<OpenFile>, cloexec: bool) -> Ret {
        let limit = self.p.limits.lock()[7].0;
        let r = self.p.files.lock().add(f, cloexec, 0, limit);
        r.map(|n| n as i64)
    }
    /// Where a path relative to `dirfd` starts.
    fn start(&self, dirfd: i32, path: &[u8]) -> Res<Node> {
        if dirfd == AT_FDCWD || path.first() == Some(&b'/') {
            return Ok(self.cwd());
        }
        Ok(self.file(dirfd as u64)?.node())
    }
    /// The thing a path (or, with AT_EMPTY_PATH, a descriptor) names.
    fn node_at(&self, dirfd: i32, path: u64, flags: u32) -> Res<Node> {
        let p = if path == 0 && flags & AT_EMPTY_PATH != 0 { Vec::new() } else { self.path(path)? };
        if p.is_empty() && flags & AT_EMPTY_PATH != 0 {
            return self.start(dirfd, b"");
        }
        self.view().find(&self.start(dirfd, &p)?, &p, flags & AT_SYMLINK_NOFOLLOW == 0)
    }
    fn timespec(&self, at: u64) -> Res<Option<u64>> {
        if at == 0 {
            return Ok(None);
        }
        let (s, n) = (self.p.read_u64(at)? as i64, self.p.read_u64(at + 8)?);
        if s < 0 || n >= 1_000_000_000 {
            return Err(EINVAL);
        }
        Ok(Some((s as u64).saturating_mul(1_000_000_000).saturating_add(n)))
    }

    fn run(&mut self, n: u64, a: [u64; 6]) -> Ret {
        let (p, t) = (self.p, self.t);
        let i = |k: usize| a[k] as i32;
        let u = |k: usize| a[k] as u32;
        match n {
            0 => self.read(&*self.file(a[0])?, a[1], a[2], None),
            1 => self.write(&*self.file(a[0])?, a[1], a[2], None),
            2 => self.open(AT_FDCWD, a[0], u(1), u(2)),
            3 => self.close(i(0)),
            4 => self.stat(AT_FDCWD, a[0], a[1], 0),
            5 => self.stat(i(0), 0, a[1], AT_EMPTY_PATH),
            6 => self.stat(AT_FDCWD, a[0], a[1], AT_SYMLINK_NOFOLLOW),
            7 => self.poll(a[0], a[1], (i(2) >= 0).then(|| a[2] as u32 as u64 * 1_000_000), None),
            8 => self.seek(a[0], a[1] as i64, u(2)),
            9 => self.mmap(a),
            10 => p.mm.lock().protect(a[0], a[1], prot(a[2])).map(|_| 0),
            11 => self.munmap(a[0], a[1]),
            12 => Ok(p.mm.lock().set_brk(a[0]) as i64),
            13 => self.sigaction(i(0), a[1], a[2]),
            14 => self.sigprocmask(i(0), a[1], a[2]),
            15 => {
                signal::sigreturn(t, self.f);
                Ok(0)
            }
            16 => self.ioctl(a[0], u(1), a[2]),
            17 => self.read(&*self.file(a[0])?, a[1], a[2], Some(a[3])),
            18 => self.write(&*self.file(a[0])?, a[1], a[2], Some(a[3])),
            19 => self.vector(a[0], a[1], a[2], None, false),
            20 => self.vector(a[0], a[1], a[2], None, true),
            21 => self.access(AT_FDCWD, a[0], u(1), 0),
            22 => self.pipe(a[0], 0),
            23 => {
                let ns = match a[4] {
                    0 => None,
                    x => Some((p.read_u64(x)?.min(1 << 32)) * 1_000_000_000 + p.read_u64(x + 8)?.min(1 << 40) * 1000),
                };
                self.select(i(0), [a[1], a[2], a[3]], ns, None)
            }
            24 => {
                sched::yield_now();
                Ok(0)
            }
            25 => {
                let r = p.mm.lock().remap(a[0], a[1], a[2], a[3] & 1 != 0, (a[3] & 2 != 0).then_some(a[4]));
                r.map(|v| v as i64)
            }
            26 => {
                // msync: files that are mapped in the range.
                let mut at = a[0] & !4095;
                let mut last = None;
                while at < a[0].saturating_add(a[1]) {
                    let h = {
                        let mm = p.mm.lock();
                        let Some((_, v)) = mm.find(at) else { return Err(ENOMEM) };
                        at = v.end;
                        if let (true, Backing::File(h, _)) = (v.shared, &v.backing) { Some(h.clone()) } else { None }
                    };
                    if let Some(h) = h.filter(|h| last.as_ref().is_none_or(|l: &Held| !l.is(h))) {
                        h.fs.sync(Some(h.ino))?;
                        last = Some(h);
                    }
                }
                Ok(0)
            }
            149 | 150 | 151 | 152 | 325 => Ok(0),
            27 => {
                let n = a[1].div_ceil(4096).min(1 << 20) as usize;
                p.put(a[2], &alloc::vec![1u8; n]).map(|_| 0)
            }
            28 => self.madvise(a[0], a[1], i(2)),
            29 => self.shmget(i(0), a[1], u(2)),
            30 => self.shmat(i(0), a[1], u(2)),
            31 => self.shmctl(i(0), i(1), a[2]),
            32 => {
                let f = self.file(a[0])?;
                self.add_fd(f, false)
            }
            33 | 292 => {
                if a[0] == a[1] {
                    self.file(a[0])?;
                    return if n == 33 { Ok(a[1] as i64) } else { Err(EINVAL) };
                }
                self.dup_to(a[0], a[1], n == 292 && u(2) & O_CLOEXEC != 0)
            }
            34 => self.pause(None),
            35 => {
                let ns = self.timespec(a[0])?.ok_or(EFAULT)?;
                self.sleep(mono_ns().saturating_add(ns), a[1])
            }
            36 | 38 => self.itimer(n == 38, i(0), a[1], a[2]),
            37 => {
                let old = self.set_alarm(a[0] as u32 as u64 * 1_000_000_000, 0).0;
                Ok(old.div_ceil(1_000_000_000) as i64)
            }
            39 => Ok(p.pid as i64),
            40 => self.copy_file(a[1], a[0], a[2], 0, a[3]),
            41 => {
                let f = sock::create(p, i(0), i(1), i(2))?;
                self.add_fd(f, u(1) & O_CLOEXEC != 0)
            }
            42 => self.connect(a[0], a[1], a[2]),
            43 => self.accept(a[0], a[1], a[2], 0),
            44 => self.sendto(a),
            45 => self.recvfrom(a),
            46 => self.sendmsg(a[0], a[1], u(2)),
            47 => self.recvmsg(a[0], a[1], u(2)),
            48 => self.sock(a[0], |s| s.shutdown(i(1))).map(|_| 0),
            49 => {
                let addr = self.sockaddr(a[1], a[2])?;
                let (v, cwd, umask) = (self.view(), self.cwd(), p.dirs.lock().umask);
                self.sock(a[0], |s| s.bind(&v, &cwd, &addr, umask)).map(|_| 0)
            }
            50 => self.sock(a[0], |s| s.listen(p, i(1))).map(|_| 0),
            51 | 52 => {
                let n = self.sock(a[0], |s| s.name(&p.c, n == 52))?;
                self.put_sockaddr(&n, a[1], a[2])
            }
            53 => {
                let (x, y) = sock::pair(p, i(0), i(1))?;
                self.put_pair(x, y, u(1), a[3])
            }
            54 => {
                let v = p.read_vec(a[3], a[4].min(256) as usize)?;
                self.sock(a[0], |s| s.set_option(i(1), i(2), &v)).map(|_| 0)
            }
            55 => {
                let v = self.sock(a[0], |s| s.get_option(i(1), i(2)))?;
                let n = (p.read_u32(a[4])? as usize).min(v.len());
                p.put(a[3], &v[..n])?;
                p.put(a[4], &(n as u32).to_le_bytes()).map(|_| 0)
            }
            56 => self.clone(a[0], a[1], a[2], a[3], a[4], (a[0] & 0xff) as i32, 0),
            57 => self.clone(0, 0, 0, 0, 0, signal::SIGCHLD, 0),
            58 => self.clone(0x4100, 0, 0, 0, 0, signal::SIGCHLD, 0),
            59 => self.exec(AT_FDCWD, a[0], a[1], a[2], 0),
            60 => {
                if p.tasks.lock().len() <= 1 {
                    p.end((i(0) & 0xff) << 8);
                } else if let Some(th) = t.thread.get().and_then(|t| t.upgrade()) {
                    th.request_exit();
                }
                Ok(0)
            }
            61 => self.wait4(i(0), a[1], u(2), a[3]),
            62 => self.kill(i(0), i(1)),
            63 => {
                let mut b = [0u8; 390];
                let host = p.c.hostname.lock().clone();
                for (k, s) in [&b"Linux"[..], &host, super::procfs::RELEASE.as_bytes(), b"#1 SMP PREEMPT_DYNAMIC", b"x86_64", b"(none)"].into_iter().enumerate() {
                    let n = s.len().min(64);
                    b[k * 65..k * 65 + n].copy_from_slice(&s[..n]);
                }
                p.put(a[0], &b).map(|_| 0)
            }
            67 => {
                let gone = {
                    let mut mm = p.mm.lock();
                    let s = mm.shm.get(&a[0]).cloned().ok_or(EINVAL)?;
                    mm.unmap(a[0], s.size)?;
                    mm.shm.remove(&a[0]);
                    s
                };
                gone.lpid.store(p.pid, Ordering::Relaxed);
                drop(gone);
                p.c.shm.lock().purge();
                Ok(0)
            }
            72 => self.fcntl(a[0], i(1), a[2]),
            73 => self.flock(a[0], i(1)),
            74 | 75 | 277 | 306 => {
                let f = self.file(a[0])?;
                if let Node::Mem(h) = f.node() {
                    h.fs.sync((n != 306).then_some(h.ino))?;
                }
                Ok(0)
            }
            162 => {
                super::volume::sync_all();
                Ok(0)
            }
            76 => {
                let n = self.node_at(AT_FDCWD, a[0], 0)?;
                let v = self.view();
                v.cred.may(&n.stat(&v.c)?, 2)?;
                let h = n.mem()?;
                v.not_read_only(h)?;
                h.fs.truncate(h.ino, a[1]).map(|_| 0)
            }
            77 => {
                let f = self.file(a[0])?;
                let Kind::File(h) = &f.kind else { return Err(EINVAL) };
                if !f.writable() || (a[1] as i64) < 0 {
                    return Err(EINVAL);
                }
                h.fs.truncate(h.ino, a[1]).map(|_| 0)
            }
            78 => Err(ENOSYS),
            79 => {
                let mut b = self.view().path_of(&self.cwd());
                b.push(0);
                if b.len() as u64 > a[1] {
                    return Err(ERANGE);
                }
                p.put(a[0], &b)?;
                Ok(b.len() as i64)
            }
            80 | 81 => {
                let node = if n == 80 { self.node_at(AT_FDCWD, a[0], 0)? } else { self.file(a[0])?.node() };
                let v = self.view();
                let st = node.stat(&v.c)?;
                if !st.is_dir() {
                    return Err(ENOTDIR);
                }
                v.cred.may(&st, 1)?;
                let old = core::mem::replace(&mut p.dirs.lock().cwd, node);
                drop(old);
                Ok(0)
            }
            82 => self.rename(AT_FDCWD, a[0], AT_FDCWD, a[1], 0),
            83 => self.mkdir(AT_FDCWD, a[0], u(1)),
            84 => self.unlink(AT_FDCWD, a[0], AT_REMOVEDIR),
            85 => self.open(AT_FDCWD, a[0], O_CREAT | O_WRONLY | O_TRUNC, u(1)),
            86 => self.link(AT_FDCWD, a[0], AT_FDCWD, a[1], 0),
            87 => self.unlink(AT_FDCWD, a[0], 0),
            88 => self.symlink(a[0], AT_FDCWD, a[1]),
            89 => self.readlink(AT_FDCWD, a[0], a[1], a[2]),
            90 => self.chmod(self.node_at(AT_FDCWD, a[0], 0)?, u(1)),
            91 => self.chmod(self.file(a[0])?.node(), u(1)),
            92 => self.chown(self.node_at(AT_FDCWD, a[0], 0)?, u(1), u(2)),
            93 => self.chown(self.file(a[0])?.node(), u(1), u(2)),
            94 => self.chown(self.node_at(AT_FDCWD, a[0], AT_SYMLINK_NOFOLLOW)?, u(1), u(2)),
            95 => Ok(core::mem::replace(&mut p.dirs.lock().umask, u(0) & 0o777) as i64),
            96 => {
                if a[0] != 0 {
                    p.put(a[0], &timeval(real_ns()))?;
                }
                if a[1] != 0 {
                    p.put(a[1], &[0; 8])?;
                }
                Ok(0)
            }
            97 => self.rlimit(u(0), a[1], 0),
            160 => self.rlimit(u(0), 0, a[1]),
            302 => {
                if i(0) != 0 && i(0) != p.pid && p.c.proc(i(0)).is_none() {
                    return Err(ESRCH);
                }
                self.rlimit(u(1), a[3], a[2])
            }
            98 => {
                let ns = match i(0) {
                    0 | 1 => p.cpu_ns(),
                    -1 => p.child_cpu.load(Ordering::Relaxed),
                    _ => return Err(EINVAL),
                };
                self.put_rusage(a[1], ns).map(|_| 0)
            }
            99 => {
                use crate::mm::phys;
                let mut b = [0u8; 112];
                let mut w = |o: usize, v: u64| b[o..o + 8].copy_from_slice(&v.to_le_bytes());
                w(0, mono_ns() / 1_000_000_000);
                w(32, phys::total_frames() * 4096);
                w(40, phys::free_count() * 4096);
                b[80..82].copy_from_slice(&(p.c.procs.lock().len() as u16).to_le_bytes());
                b[104] = 1;
                p.put(a[0], &b).map(|_| 0)
            }
            100 => {
                let tick = |ns: u64| ns / 10_000_000;
                if a[0] != 0 {
                    let mut b = [0u8; 32];
                    b[..8].copy_from_slice(&tick(p.cpu_ns()).to_le_bytes());
                    b[16..24].copy_from_slice(&tick(p.child_cpu.load(Ordering::Relaxed)).to_le_bytes());
                    p.put(a[0], &b)?;
                }
                Ok(tick(mono_ns()) as i64)
            }
            102 => Ok(p.cred.lock().uid as i64),
            104 => Ok(p.cred.lock().gid as i64),
            107 => Ok(p.cred.lock().euid as i64),
            108 => Ok(p.cred.lock().egid as i64),
            105 | 106 | 113 | 114 | 117 | 119 => self.set_ids(n, a),
            109 => self.setpgid(i(0), i(1)),
            110 => Ok(p.ppid.load(Ordering::Relaxed) as i64),
            111 => Ok(p.pgid.load(Ordering::Relaxed) as i64),
            112 => {
                if p.c.all().iter().any(|q| q.pgid.load(Ordering::Relaxed) == p.pid) && p.pid != 1 {
                    return Err(EPERM);
                }
                p.pgid.store(p.pid, Ordering::Relaxed);
                p.sid.store(p.pid, Ordering::Relaxed);
                Ok(p.pid as i64)
            }
            115 => {
                let g = p.cred.lock().groups.clone();
                if i(0) == 0 {
                    return Ok(g.len() as i64);
                }
                if (i(0) as usize) < g.len() {
                    return Err(EINVAL);
                }
                p.put(a[1], &g.iter().flat_map(|g| g.to_le_bytes()).collect::<Vec<u8>>())?;
                Ok(g.len() as i64)
            }
            116 => {
                if p.cred.lock().euid != 0 {
                    return Err(EPERM);
                }
                if a[0] > 65536 {
                    return Err(EINVAL);
                }
                let b = p.read_vec(a[1], a[0] as usize * 4)?;
                p.cred.lock().groups = b.chunks_exact(4).map(|c| le32(c, 0)).collect();
                Ok(0)
            }
            118 | 120 => {
                let c = p.cred.lock().clone();
                let v = if n == 118 { [c.uid, c.euid, c.suid] } else { [c.gid, c.egid, c.sgid] };
                for k in 0..3 {
                    p.put(a[k], &v[k].to_le_bytes())?;
                }
                Ok(0)
            }
            121 | 124 => {
                let q = if i(0) == 0 { p.clone() } else { p.c.proc(i(0)).ok_or(ESRCH)? };
                Ok(if n == 121 { &q.pgid } else { &q.sid }.load(Ordering::Relaxed) as i64)
            }
            122 | 123 => {
                let c = p.cred.lock();
                Ok(if n == 122 { c.euid } else { c.egid } as i64)
            }
            125 => {
                // Version 3: two words of 32 bits each.
                p.put(a[0], &0x2008_0522u32.to_le_bytes())?;
                if a[1] != 0 {
                    let c = if p.cred.lock().euid == 0 { CAPS as u32 } else { 0 };
                    let mut b = [0u8; 24];
                    b[..4].copy_from_slice(&c.to_le_bytes());
                    b[4..8].copy_from_slice(&c.to_le_bytes());
                    p.put(a[1], &b)?;
                }
                Ok(0)
            }
            126 => Ok(0),
            127 => {
                let m = signal::pending(t) & t.sig.lock().mask;
                p.put(a[0], &m.to_le_bytes()).map(|_| 0)
            }
            128 => self.sigtimedwait(a[0], a[1], a[2]),
            129 => {
                let q = p.c.proc(i(0)).ok_or(ESRCH)?;
                let mut inf = self.siginfo(a[2])?;
                inf.sig = i(1);
                signal::send(&q, inf, false);
                Ok(0)
            }
            130 => {
                let m = p.read_u64(a[0])?;
                self.pause(Some(m))
            }
            131 => self.sigaltstack(a[0], a[1]),
            132 | 235 | 261 | 280 => self.utimes(n, a),
            133 => self.mknod(AT_FDCWD, a[0], u(1), u(2)),
            259 => self.mknod(i(0), a[1], u(2), u(3)),
            137 => {
                let n = self.node_at(AT_FDCWD, a[0], 0)?;
                self.statfs(&n, a[1])
            }
            138 => {
                let n = self.file(a[0])?.node();
                self.statfs(&n, a[1])
            }
            140 => Ok(20),
            141..=144 | 203 | 251 | 314 => Ok(0),
            145 => Ok(0),
            146 => Ok(if i(0) == 1 || i(0) == 2 { 99 } else { 0 }),
            147 => Ok(if i(0) == 1 || i(0) == 2 { 1 } else { 0 }),
            148 => p.put(a[1], &timespec(4_000_000)).map(|_| 0),
            157 => self.prctl(i(0), a),
            158 => match i(0) {
                0x1002 if super::valid_base(a[1]) => {
                    t.fs_base.store(a[1], Ordering::Relaxed);
                    Ok(0)
                }
                0x1001 if super::valid_base(a[1]) => {
                    t.gs_base.store(a[1], Ordering::Relaxed);
                    Ok(0)
                }
                0x1001 | 0x1002 => Err(EPERM),
                0x1003 => p.put(a[1], &t.fs_base.load(Ordering::Relaxed).to_le_bytes()).map(|_| 0),
                0x1004 => p.put(a[1], &t.gs_base.load(Ordering::Relaxed).to_le_bytes()).map(|_| 0),
                _ => Err(EINVAL),
            },
            161 => {
                let v = self.view();
                let node = self.node_at(AT_FDCWD, a[0], 0)?;
                if v.cred.euid != 0 {
                    return Err(EPERM);
                }
                if !node.stat(&v.c)?.is_dir() {
                    return Err(ENOTDIR);
                }
                let old = core::mem::replace(&mut p.dirs.lock().root, node);
                drop(old);
                Ok(0)
            }
            170 => {
                if p.cred.lock().euid != 0 {
                    return Err(EPERM);
                }
                let v = p.read_vec(a[0], a[1].min(64) as usize)?;
                *p.c.hostname.lock() = v;
                Ok(0)
            }
            186 => Ok(t.tid as i64),
            187 | 221 => Ok(0),
            188..=190 => Err(EOPNOTSUPP),
            191..=193 => Err(ENODATA),
            194..=196 => Ok(0),
            197..=199 => Err(ENODATA),
            200 => self.tkill(0, i(0), i(1)),
            234 => self.tkill(i(0), i(1), i(2)),
            201 => {
                let v = real_ns() / 1_000_000_000;
                if a[0] != 0 {
                    p.put(a[0], &v.to_le_bytes())?;
                }
                Ok(v)
            }
            202 => self.futex(a),
            204 => {
                let n = crate::smp::online_count() as usize;
                if a[1] < 8 {
                    return Err(EINVAL);
                }
                p.put(a[2], &(u64::MAX >> (64 - n.clamp(1, 64))).to_le_bytes())?;
                Ok(8)
            }
            213 | 291 => {
                let f = OpenFile::new(Kind::Epoll(Epoll::new()), O_RDWR);
                self.add_fd(f, n == 291 && u(0) & O_CLOEXEC != 0)
            }
            217 => self.getdents(a[0], a[1], a[2]),
            218 => {
                t.clear_tid.store(a[0], Ordering::Relaxed);
                Ok(t.tid as i64)
            }
            222 => self.timer_create(i(0), a[1], a[2]),
            223 | 224 | 225 | 226 => self.timer_op(n, a),
            227 => Err(EPERM),
            228 => {
                let v = self.clock(i(0))?;
                p.put(a[1], &timespec(v)).map(|_| 0)
            }
            229 => {
                self.clock(i(0))?;
                if a[1] != 0 {
                    p.put(a[1], &timespec(1))?;
                }
                Ok(0)
            }
            230 => {
                let ns = self.timespec(a[2])?.ok_or(EFAULT)?;
                let now = self.clock(i(0))? as u64;
                if u(1) & 1 != 0 {
                    self.sleep(mono_ns().saturating_add(ns.saturating_sub(now)), 0)
                } else {
                    self.sleep(mono_ns().saturating_add(ns), a[3])
                }
            }
            231 => {
                p.end((i(0) & 0xff) << 8);
                Ok(0)
            }
            232 | 281 => {
                let ns = (i(3) >= 0).then(|| a[3] as u32 as u64 * 1_000_000);
                self.epoll_wait(a[0], a[1], i(2), ns, if n == 281 { a[4] } else { 0 })
            }
            441 => {
                let ns = self.timespec(a[3])?;
                self.epoll_wait(a[0], a[1], i(2), ns, a[4])
            }
            233 => {
                let e = self.file(a[0])?;
                let Kind::Epoll(ep) = &e.kind else { return Err(EINVAL) };
                let f = self.file(a[2])?;
                if matches!(f.kind, Kind::File(_) | Kind::Dir(_)) {
                    return Err(EPERM);
                }
                if Arc::ptr_eq(&e, &f) {
                    return Err(EINVAL);
                }
                let (ev, data) = if i(1) == 2 { (0, 0) } else { (p.read_u32(a[3])?, p.read_u64(a[3] + 4)?) };
                ep.control(i(1), i(2), &f, ev, data).map(|_| 0)
            }
            247 => self.waitid(i(0), i(1), a[2], u(3), a[4]),
            253 | 294 => {
                let f = OpenFile::new(Kind::Watcher(AtomicU32::new(0)), if n == 294 { u(0) & O_NONBLOCK } else { 0 });
                self.add_fd(f, n == 294 && u(0) & O_CLOEXEC != 0)
            }
            254 => {
                let f = self.file(a[0])?;
                let Kind::Watcher(n) = &f.kind else { return Err(EINVAL) };
                self.node_at(AT_FDCWD, a[1], 0)?;
                Ok(n.fetch_add(1, Ordering::Relaxed) as i64 + 1)
            }
            255 => Ok(0),
            257 => self.open(i(0), a[1], u(2), u(3)),
            437 => {
                let (fl, m) = (p.read_u64(a[2])?, p.read_u64(a[2] + 8)?);
                if p.read_u64(a[2] + 16)? != 0 {
                    return Err(EINVAL);
                }
                self.open(i(0), a[1], fl as u32, m as u32)
            }
            258 => self.mkdir(i(0), a[1], u(2)),
            260 => self.chown(self.node_at(i(0), a[1], u(4))?, u(2), u(3)),
            262 => self.stat(i(0), a[1], a[2], u(3)),
            263 => self.unlink(i(0), a[1], u(2)),
            264 => self.rename(i(0), a[1], i(2), a[3], 0),
            316 => self.rename(i(0), a[1], i(2), a[3], u(4)),
            265 => self.link(i(0), a[1], i(2), a[3], u(4)),
            266 => self.symlink(a[0], i(1), a[2]),
            267 => self.readlink(i(0), a[1], a[2], a[3]),
            268 => self.chmod(self.node_at(i(0), a[1], 0)?, u(2)),
            452 => self.chmod(self.node_at(i(0), a[1], u(3))?, u(2)),
            269 => self.access(i(0), a[1], u(2), 0),
            439 => self.access(i(0), a[1], u(2), u(3)),
            270 => {
                let ns = self.timespec(a[4])?;
                let m = if a[5] != 0 { p.read_u64(a[5])? } else { 0 };
                let m = if m != 0 { Some(p.read_u64(m)?) } else { None };
                let start = mono_ns();
                let r = self.select(i(0), [a[1], a[2], a[3]], ns, m);
                if let (Some(ns), Ok(_)) = (ns, &r) {
                    let _ = p.put(a[4], &timespec(ns.saturating_sub(mono_ns() - start) as i64));
                }
                r
            }
            271 => {
                let ns = self.timespec(a[2])?;
                let m = if a[3] != 0 { Some(p.read_u64(a[3])?) } else { None };
                self.poll(a[0], a[1], ns, m)
            }
            272 | 308 => if a[0] == 0 { Ok(0) } else { Err(EPERM) },
            273 | 274 => Ok(0),
            275 | 276 | 278 => Err(EINVAL),
            282 | 289 => {
                let m = p.read_u64(a[1])? & !signal::ALWAYS;
                let fl = if n == 289 { u(3) } else { 0 };
                if i(0) >= 0 {
                    let f = self.file(a[0])?;
                    let Kind::Signals(s) = &f.kind else { return Err(EINVAL) };
                    s.store(m, Ordering::Relaxed);
                    return Ok(a[0] as i64);
                }
                let f = OpenFile::new(Kind::Signals(AtomicU64::new(m)), fl & O_NONBLOCK);
                self.add_fd(f, fl & O_CLOEXEC != 0)
            }
            283 => {
                let real = i(0) == 0;
                let me: Arc<SpinLock<alloc::sync::Weak<file::TimerFile>>> = Arc::new(SpinLock::new(alloc::sync::Weak::new()));
                let you = me.clone();
                let timer = Timer::new(move |n| {
                    let f = you.lock().upgrade();
                    if let Some(f) = f {
                        f.ran_out.fetch_add(n, Ordering::AcqRel);
                        f.note.fire();
                    }
                });
                let tf = Arc::new(file::TimerFile { timer, ran_out: AtomicU64::new(0), note: super::Notify::new(), real });
                *me.lock() = Arc::downgrade(&tf);
                let f = OpenFile::new(Kind::Timer(tf), u(1) & O_NONBLOCK | O_RDWR);
                self.add_fd(f, u(1) & O_CLOEXEC != 0)
            }
            284 | 290 => {
                let fl = if n == 290 { u(1) } else { 0 };
                let f = OpenFile::new(Kind::Event { n: SpinLock::new(a[0] as u32 as u64), note: super::Notify::new(), semaphore: fl & 1 != 0 }, fl & O_NONBLOCK | O_RDWR);
                self.add_fd(f, fl & O_CLOEXEC != 0)
            }
            285 => self.fallocate(a[0], u(1), a[2], a[3]),
            286 => {
                let f = self.file(a[0])?;
                let Kind::Timer(tf) = &f.kind else { return Err(EINVAL) };
                let (every, first) = self.itimerspec(a[2])?;
                let at = if first == 0 { 0 } else if u(1) & 1 != 0 { self.abs(first, tf.real) } else { mono_ns() + first };
                let old = tf.timer.set(at, every);
                tf.ran_out.store(0, Ordering::Release);
                self.put_itimerspec(a[3], old)
            }
            287 => {
                let f = self.file(a[0])?;
                let Kind::Timer(tf) = &f.kind else { return Err(EINVAL) };
                self.put_itimerspec(a[1], tf.timer.left())
            }
            288 => self.accept(a[0], a[1], a[2], u(3)),
            293 => self.pipe(a[0], u(1)),
            295 | 327 => self.vector(a[0], a[1], a[2], (n == 295 || a[3] as i64 != -1).then_some(a[3]), false),
            296 | 328 => {
                let r = self.vector(a[0], a[1], a[2], (n == 296 || a[3] as i64 != -1).then_some(a[3]), true)?;
                // RWF_DSYNC, RWF_SYNC.
                if n == 328 && a[5] & 6 != 0 {
                    if let Node::Mem(h) = self.file(a[0])?.node() {
                        h.fs.sync(Some(h.ino))?;
                    }
                }
                Ok(r)
            }
            299 | 307 => self.mmsg(n == 307, a[0], a[1], u(2), u(3)),
            309 => {
                let c = crate::smp::this().index() as u32;
                if a[0] != 0 {
                    p.put(a[0], &c.to_le_bytes())?;
                }
                if a[1] != 0 {
                    p.put(a[1], &0u32.to_le_bytes())?;
                }
                Ok(0)
            }
            317 => Err(EINVAL),
            318 => {
                let mut b = buffer(a[1].min(CHUNK as u64) as usize)?;
                crate::chardev::random_fill(&mut b);
                p.put(a[0], &b)?;
                Ok(b.len() as i64)
            }
            319 => {
                let cred = p.cred.lock().clone();
                let h = shared_file(0, &cred)?;
                let f = OpenFile::new(Kind::File(h), O_RDWR);
                self.add_fd(f, u(1) & 1 != 0)
            }
            322 => self.exec(i(0), a[1], a[2], a[3], u(4)),
            324 => if i(0) == 0 { Ok(0) } else { Err(EINVAL) },
            326 => self.copy_file(a[0], a[2], a[4], a[1], a[3]),
            332 => {
                let n = self.node_at(i(0), a[1], u(2))?;
                let st = n.stat(&p.c)?;
                p.put(a[4], &statx_bytes(n.dev(), &st)).map(|_| 0)
            }
            424 => {
                let f = self.file(a[0])?;
                let Kind::Pid(q) = &f.kind else { return Err(EBADF) };
                self.may_signal(q)?;
                if i(1) != 0 {
                    signal::send(q, Info::user(i(1), p, 0), false);
                }
                Ok(0)
            }
            434 => {
                let q = p.c.proc(i(0)).ok_or(ESRCH)?;
                let f = OpenFile::new(Kind::Pid(q), O_RDWR | u(1) & O_NONBLOCK);
                self.add_fd(f, true)
            }
            435 => {
                if !(64..=256).contains(&a[1]) {
                    return Err(EINVAL);
                }
                let b = p.read_vec(a[0], a[1] as usize)?;
                let w = |k: usize| le64(&b, k * 8);
                if w(0) & 0xff != 0 {
                    return Err(EINVAL);
                }
                let sp = if w(5) != 0 { w(5) + w(6) } else { 0 };
                self.clone(w(0), sp, w(3), w(2), w(7), w(4) as i32, w(1))
            }
            436 => {
                let gone: Vec<Fd> = {
                    let mut g = p.files.lock();
                    let l: Vec<i32> = g.numbers().into_iter().filter(|&n| n as u32 >= u(0) && n as u32 <= u(1)).collect();
                    if u(2) & 4 != 0 {
                        for n in l {
                            g.set_cloexec(n, true)?;
                        }
                        Vec::new()
                    } else {
                        l.into_iter().filter_map(|n| g.take(n).ok()).collect()
                    }
                };
                drop(gone);
                Ok(0)
            }
            // Not for a container's programs.
            101 | 103 | 153..=156 | 159 | 163..=169 | 171..=176 | 246 | 248..=250 | 298 | 304 | 310..=313 | 320 | 321 | 428..=433 => Err(EPERM),
            _ => Err(ENOSYS),
        }
    }

    // ---- Reading and writing

    fn read(&self, f: &OpenFile, at: u64, len: u64, off: Option<u64>) -> Ret {
        if off.is_some_and(|o| o as i64 <= -1) {
            return Err(EINVAL);
        }
        let whole = matches!(f.kind, Kind::File(_) | Kind::Zero | Kind::Random);
        let mut done = 0u64;
        let len = len.min(0x7fff_f000);
        let mut buf = buffer(len.min(CHUNK as u64) as usize)?;
        let limit = if let Kind::Sock(s) = &f.kind { s.rcv.load(Ordering::Relaxed) } else { 0 };
        loop {
            let k = (len - done).min(CHUNK as u64) as usize;
            let n = match f.blocking(f.nonblock(), limit, || f.read(&mut buf[..k], off.map(|o| o + done))) {
                Ok(n) => n,
                Err(_) if done > 0 => return Ok(done as i64),
                Err(e) => return Err(e),
            };
            self.p.put(at + done, &buf[..n])?;
            done += n as u64;
            if !whole || n < k || done == len {
                return Ok(done as i64);
            }
        }
    }

    /// Write all of `data`; a signal (or an error) after some of it ends
    /// it early.
    fn write_all(&self, f: &OpenFile, data: &[u8], off: Option<u64>) -> Res<usize> {
        let mut done = 0;
        let limit = if let Kind::Sock(s) = &f.kind { s.snd.load(Ordering::Relaxed) } else { 0 };
        loop {
            let r = f.blocking(f.nonblock(), limit, || f.write(&data[done..], off.map(|o| o + done as u64)));
            match r {
                Ok(n) => done += n,
                Err(_) if done > 0 => return Ok(done),
                Err(e) => {
                    if e == EPIPE {
                        signal::send_task(self.t, Info::user(signal::SIGPIPE, self.p, 0));
                    }
                    return Err(e);
                }
            }
            if let Kind::File(h) = &f.kind {
                if h.fs.store.is_some() {
                    // O_DSYNC (and O_SYNC, which has its bit).
                    if done >= data.len() && f.flags() & 0x1000 != 0 {
                        h.fs.sync(Some(h.ino))?;
                    }
                }
            }
            if done >= data.len() || matches!(f.kind, Kind::Event { .. }) {
                return Ok(done);
            }
        }
    }

    fn write(&self, f: &OpenFile, at: u64, len: u64, off: Option<u64>) -> Ret {
        if off.is_some_and(|o| o as i64 <= -1) {
            return Err(EINVAL);
        }
        if !f.writable() {
            return Err(EBADF);
        }
        let len = len.min(0x7fff_f000);
        let mut done = 0u64;
        loop {
            let k = (len - done).min(CHUNK as u64) as usize;
            let b = match self.p.read_vec(at + done, k) {
                Ok(b) => b,
                Err(_) if done > 0 => return Ok(done as i64),
                Err(e) => return Err(e),
            };
            let n = match self.write_all(f, &b, off.map(|o| o + done)) {
                Ok(n) => n,
                Err(_) if done > 0 => return Ok(done as i64),
                Err(e) => return Err(e),
            };
            done += n as u64;
            if n < k || done == len {
                return Ok(done as i64);
            }
        }
    }

    fn iovec(&self, at: u64, n: u64) -> Res<Vec<(u64, usize)>> {
        if n > 1024 {
            return Err(EINVAL);
        }
        let b = self.p.read_vec(at, n as usize * 16)?;
        let v: Vec<(u64, usize)> = b.chunks_exact(16).map(|c| (le64(c, 0), le64(c, 8) as usize)).collect();
        if v.iter().try_fold(0usize, |s, x| s.checked_add(x.1).filter(|&s| s < 1 << 31)).is_none() {
            return Err(EINVAL);
        }
        Ok(v)
    }

    fn gather(&self, v: &[(u64, usize)]) -> Res<Vec<u8>> {
        let mut b = buffer(v.iter().map(|x| x.1).sum())?;
        let mut o = 0;
        for &(at, n) in v {
            self.p.with_mm(|mm| mm.read(at, &mut b[o..o + n]))?;
            o += n;
        }
        Ok(b)
    }

    fn scatter(&self, v: &[(u64, usize)], b: &[u8]) -> Res<()> {
        let mut o = 0;
        for &(at, n) in v {
            let k = n.min(b.len() - o);
            self.p.put(at, &b[o..o + k])?;
            o += k;
        }
        Ok(())
    }

    fn vector(&self, fd: u64, at: u64, n: u64, off: Option<u64>, write: bool) -> Ret {
        let f = self.file(fd)?;
        let v = self.iovec(at, n)?;
        if write {
            return self.write_all(&f, &self.gather(&v)?, off).map(|n| n as i64);
        }
        let total: usize = v.iter().map(|x| x.1).sum();
        let mut b = buffer(total)?;
        let limit = if let Kind::Sock(s) = &f.kind { s.rcv.load(Ordering::Relaxed) } else { 0 };
        let n = f.blocking(f.nonblock(), limit, || f.read(&mut b, off))?;
        self.scatter(&v, &b[..n])?;
        Ok(n as i64)
    }

    fn seek(&self, fd: u64, off: i64, whence: u32) -> Ret {
        let f = self.file(fd)?;
        match &f.kind {
            Kind::File(h) => {
                let mut p = f.pos.lock();
                let g = h.fs.fs.lock();
                let to = match whence {
                    0 => off,
                    1 => (p.at as i64).checked_add(off).ok_or(EOVERFLOW)?,
                    2 => (g.stat(h.ino)?.size as i64).checked_add(off).ok_or(EOVERFLOW)?,
                    3 | 4 if off >= 0 => g.seek(h.ino, off as u64, whence == 4)? as i64,
                    3 | 4 => return Err(ENXIO),
                    _ => return Err(EINVAL),
                };
                if to < 0 {
                    return Err(EINVAL);
                }
                p.at = to as u64;
                Ok(to)
            }
            Kind::Text(..) | Kind::Dir(_) => {
                let mut p = f.pos.lock();
                let to = match whence {
                    0 => off,
                    1 => p.at as i64 + off,
                    _ => return Err(EINVAL),
                };
                if to < 0 {
                    return Err(EINVAL);
                }
                if matches!(f.kind, Kind::Dir(_)) && to as u64 != p.given {
                    p.given = 0;
                    p.after = None;
                    // Somewhere else than the start: go through it again.
                    let skip = to as u64;
                    drop(p);
                    for _ in 0..skip {
                        if self.next_entries(&f, 1)?.is_empty() {
                            break;
                        }
                    }
                    return Ok(to);
                }
                p.at = to as u64;
                Ok(to)
            }
            Kind::Null | Kind::Zero | Kind::Full | Kind::Random => Ok(0),
            _ => Err(ESPIPE),
        }
    }

    fn copy_file(&self, from: u64, to: u64, len: u64, from_off: u64, to_off: u64) -> Ret {
        // sendfile passes the offset of its input last, copy_file_range
        // both: told apart by the system call's number, in the frame.
        let sendfile = self.f.rax == 40;
        let (from_at, to_at) = if sendfile { (self.f.rdx, 0) } else { (from_off, to_off) };
        let len = if sendfile { self.f.r10 } else { len };
        let (i, o) = (self.file(from)?, self.file(to)?);
        if !matches!(i.kind, Kind::File(_) | Kind::Text(..)) && !(sendfile && i.readable()) {
            return Err(EINVAL);
        }
        let mut ro = if from_at != 0 { Some(self.p.read_u64(from_at)?) } else { None };
        let mut wo = if to_at != 0 { Some(self.p.read_u64(to_at)?) } else { None };
        let mut done = 0;
        let mut b = buffer(len.min(CHUNK as u64) as usize)?;
        while done < len {
            let k = (len - done).min(CHUNK as u64) as usize;
            let n = match i.blocking(i.nonblock(), 0, || i.read(&mut b[..k], ro)) {
                Ok(0) => break,
                Ok(n) => n,
                Err(_) if done > 0 => break,
                Err(e) => return Err(e),
            };
            let w = match self.write_all(&o, &b[..n], wo) {
                Ok(w) => w,
                Err(e) => {
                    if ro.is_none() {
                        i.pos.lock().at -= n as u64;
                    }
                    if done > 0 {
                        break;
                    }
                    return Err(e);
                }
            };
            done += w as u64;
            if let Some(o) = &mut wo {
                *o += w as u64;
            }
            match &mut ro {
                Some(o) => *o += w as u64,
                None if w < n => i.pos.lock().at -= (n - w) as u64,
                None => {}
            }
            if w < n || !matches!(i.kind, Kind::File(_)) {
                break;
            }
        }
        for (at, v) in [(from_at, ro), (to_at, wo)] {
            if let Some(v) = v {
                self.p.put(at, &v.to_le_bytes())?;
            }
        }
        Ok(done as i64)
    }

    fn fallocate(&self, fd: u64, how: u32, off: u64, len: u64) -> Ret {
        let f = self.file(fd)?;
        let Kind::File(h) = &f.kind else { return Err(ENODEV) };
        if !f.writable() {
            return Err(EBADF);
        }
        let end = off.checked_add(len).filter(|&e| len > 0 && e < 1 << 43).ok_or(EINVAL)?;
        let size = h.fs.fs.lock().stat(h.ino)?.size;
        if how & !0x13 != 0 {
            return Err(EOPNOTSUPP);
        }
        if how & 0x12 != 0 {
            h.fs.punch(h.ino, off, len)?;
        }
        if how & 1 == 0 && end > size {
            // (Unless it has grown further meanwhile.)
            h.fs.change(h.ino, &[end], |g| if g.stat(h.ino)?.size < end { g.truncate(h.ino, end, real_ns()) } else { Ok(()) })?;
        }
        Ok(0)
    }

    // ---- Descriptors

    fn close(&self, fd: i32) -> Ret {
        let f = self.p.files.lock().take(fd)?;
        if let Kind::File(h) = &f.file.kind {
            file::unlock_all(h, self.p.pid as u64);
        }
        drop(f);
        Ok(0)
    }

    fn dup_to(&self, from: u64, to: u64, cloexec: bool) -> Ret {
        let f = self.file(from)?;
        if to >= self.p.limits.lock()[7].0 {
            return Err(EBADF);
        }
        let old = self.p.files.lock().put(to as usize, Fd { file: f, cloexec });
        drop(old);
        Ok(to as i64)
    }

    fn put_pair(&self, x: Arc<OpenFile>, y: Arc<OpenFile>, flags: u32, at: u64) -> Ret {
        let ce = flags & O_CLOEXEC != 0;
        let a = self.add_fd(x, ce)?;
        let b = match self.add_fd(y, ce) {
            Ok(b) => b,
            Err(e) => {
                self.close(a as i32)?;
                return Err(e);
            }
        };
        self.p.put(at, &(a as u64 | (b as u64) << 32).to_le_bytes()).map(|_| 0)
    }

    fn pipe(&self, at: u64, flags: u32) -> Ret {
        let p = Pipe::new(None);
        let nb = flags & O_NONBLOCK;
        self.put_pair(p.end(true, false, nb), p.end(false, true, nb), flags, at)
    }

    fn fcntl(&self, fd: u64, cmd: i32, arg: u64) -> Ret {
        let f = self.file(fd)?;
        match cmd {
            0 | 1030 => {
                let limit = self.p.limits.lock()[7].0;
                if arg >= limit {
                    return Err(EINVAL);
                }
                let r = self.p.files.lock().add(f, cmd == 1030, arg as i32, limit);
                r.map(|n| n as i64)
            }
            1 => Ok(self.p.files.lock().fd(fd as i32)?.cloexec as i64),
            2 => self.p.files.lock().set_cloexec(fd as i32, arg & 1 != 0).map(|_| 0),
            3 => Ok((f.flags() | 0o100000) as i64),
            4 => {
                let _ = f.flags.try_update(Ordering::Relaxed, Ordering::Relaxed, |x| Some(x & !SETFL | arg as u32 & SETFL));
                Ok(0)
            }
            // Record locks: the process's (5-7) and the open file's
            // (36-38).
            5..=7 | 36..=38 => {
                let h = match &f.kind {
                    Kind::File(h) => h,
                    _ => return Err(EINVAL),
                };
                let b = self.p.read_vec(arg, 32)?;
                let (kind, whence) = (i16::from_le_bytes([b[0], b[1]]), i16::from_le_bytes([b[2], b[3]]));
                let base = match whence {
                    0 => 0,
                    1 => f.pos.lock().at as i64,
                    2 => h.fs.fs.lock().stat(h.ino)?.size as i64,
                    _ => return Err(EINVAL),
                };
                let (mut s, l) = (base + le64(&b, 8) as i64, le64(&b, 16) as i64);
                let mut e = if l == 0 { i64::MAX as u64 } else { (s + l) as u64 };
                if l < 0 {
                    e = s as u64;
                    s += l;
                }
                if s < 0 {
                    return Err(EINVAL);
                }
                let owner = if cmd >= 36 { Arc::as_ptr(&f) as u64 | 1 << 63 } else { self.p.pid as u64 };
                let lk = file::Lock { ino: h.ino, start: s as u64, end: e, write: kind == 1, owner, pid: self.p.pid };
                if cmd == 5 || cmd == 36 {
                    let mut out = b.clone();
                    match file::conflict(h, &lk) {
                        None => out[0..2].copy_from_slice(&2i16.to_le_bytes()),
                        Some(x) => {
                            out[0..2].copy_from_slice(&(x.write as i16).to_le_bytes());
                            out[2..4].fill(0);
                            out[8..16].copy_from_slice(&x.start.to_le_bytes());
                            out[16..24].copy_from_slice(&(if x.end >= i64::MAX as u64 { 0 } else { x.end - x.start }).to_le_bytes());
                            out[24..28].copy_from_slice(&x.pid.to_le_bytes());
                        }
                    }
                    return self.p.put(arg, &out).map(|_| 0);
                }
                let go = || file::lock(h, lk, kind != 2);
                if cmd == 6 || cmd == 37 { go() } else { wait_on(&h.fs.lock_note, None, go) }.map(|_| 0)
            }
            8 | 10 | 15 | 1024 | 1026 | 1033 => Ok(0),
            9 | 11 | 16 | 1025 | 1034 => Ok(0),
            1031 | 1032 => match &f.kind {
                Kind::Pipe { p, .. } => Ok(p.size((cmd == 1031).then_some(arg as usize)) as i64),
                _ => Err(EBADF),
            },
            _ => Err(EINVAL),
        }
    }

    fn flock(&self, fd: u64, op: i32) -> Ret {
        let f = self.file(fd)?;
        let Kind::File(h) = &f.kind else { return Ok(0) };
        let kind = op & !4;
        if !matches!(kind, 1 | 2 | 8) {
            return Err(EINVAL);
        }
        let l = file::Lock { ino: h.ino, start: 0, end: u64::MAX, write: kind == 2, owner: Arc::as_ptr(&f) as u64 | 1 << 63, pid: self.p.pid };
        let go = || file::lock(h, l, kind != 8);
        if op & 4 != 0 { go() } else { wait_on(&h.fs.lock_note, None, go) }.map(|_| 0)
    }

    fn ioctl(&self, fd: u64, cmd: u32, arg: u64) -> Ret {
        let f = self.file(fd)?;
        let p = self.p;
        match cmd {
            0x5421 => {
                let on = p.read_u32(arg)? != 0;
                let _ = f.flags.try_update(Ordering::Relaxed, Ordering::Relaxed, |x| Some(if on { x | O_NONBLOCK } else { x & !O_NONBLOCK }));
                return Ok(0);
            }
            0x5450 | 0x5451 => return p.files.lock().set_cloexec(fd as i32, cmd == 0x5451).map(|_| 0),
            0x541b => {
                let n = match &f.kind {
                    Kind::Pipe { p, .. } => p.available(),
                    Kind::Sock(s) => s.available(),
                    Kind::Tty(t) => t.available(),
                    Kind::File(h) => h.fs.fs.lock().stat(h.ino)?.size.saturating_sub(f.pos.lock().at) as usize,
                    _ => return Err(ENOTTY),
                };
                return p.put(arg, &(n as u32).to_le_bytes()).map(|_| 0);
            }
            _ => {}
        }
        let (Kind::Tty(t) | Kind::Master(t)) = &f.kind else { return Err(ENOTTY) };
        let master = matches!(f.kind, Kind::Master(_));
        match cmd {
            0x5401 => p.put(arg, &t.termios().bytes()).map(|_| 0),
            0x5402..=0x5404 => {
                let b = p.read_vec(arg, 36)?;
                t.set_termios(super::tty::Termios::parse(b[..].try_into().unwrap()), cmd == 0x5404);
                Ok(0)
            }
            0x5409..=0x540b | 0x540c | 0x540d => Ok(0),
            0x540e => {
                t.adopt(p);
                if t.session() == p.sid.load(Ordering::Relaxed) { Ok(0) } else { Err(EPERM) }
            }
            0x540f | 0x5429 => {
                if !master && t.session() != p.sid.load(Ordering::Relaxed) {
                    return Err(ENOTTY);
                }
                let v = if cmd == 0x540f { t.group() } else { t.session() };
                p.put(arg, &v.to_le_bytes()).map(|_| 0)
            }
            0x5410 => {
                if t.session() != p.sid.load(Ordering::Relaxed) {
                    return Err(ENOTTY);
                }
                t.set_group(p.read_u32(arg)? as i32);
                Ok(0)
            }
            0x5413 => p.put(arg, &t.size().iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>()).map(|_| 0),
            0x5414 => {
                let b = p.read_u64(arg)?.to_le_bytes();
                t.set_size(&p.c, core::array::from_fn(|i| u16::from_le_bytes([b[i * 2], b[i * 2 + 1]])));
                Ok(0)
            }
            0x5422 => {
                if p.sid.load(Ordering::Relaxed) == p.pid {
                    t.disown();
                }
                Ok(0)
            }
            0x8004_5430 if master => p.put(arg, &t.index.to_le_bytes()).map(|_| 0),
            0x4004_5431 if master => Ok(0),
            0x5441 if master => {
                t.opened(1);
                let s = OpenFile::new(Kind::Tty(t.clone()), arg as u32 & (3 | O_NONBLOCK));
                self.add_fd(s, arg as u32 & O_CLOEXEC != 0)
            }
            _ => Err(ENOTTY),
        }
    }

    // ---- Names

    fn open(&self, dirfd: i32, path: u64, flags: u32, m: u32) -> Ret {
        let path = self.path(path)?;
        let v = self.view();
        let start = self.start(dirfd, &path)?;
        let f = if flags & O_TMPFILE == O_TMPFILE {
            let d = v.find(&start, &path, true)?;
            let h = v.writable(&d)?;
            if flags & 3 == 0 {
                return Err(EINVAL);
            }
            let i = h.fs.fs.lock().anonymous(m & !self.p.dirs.lock().umask, v.cred.who());
            OpenFile::new(Kind::File(Held::adopt(&h.fs, i)), flags & !O_TMPFILE)
        } else {
            let excl = flags & (O_CREAT | O_EXCL) == O_CREAT | O_EXCL;
            let found = v.walk(&start, &path, flags & O_NOFOLLOW == 0 && !excl)?;
            let mut flags = flags;
            let node = match found.node {
                Some(_) if excl => return Err(EEXIST),
                Some(n) => {
                    if found.slash && flags & O_DIRECTORY == 0 {
                        flags |= O_DIRECTORY;
                    }
                    n
                }
                None if flags & O_CREAT == 0 => return Err(ENOENT),
                None if found.slash => return Err(EISDIR),
                None => {
                    let d = v.writable(&found.dir)?;
                    let umask = self.p.dirs.lock().umask;
                    let i = {
                        let mut g = d.fs.fs.lock();
                        match g.create(d.ino, &found.name, mode::REG | m & 0o7777 & !umask, 0, v.cred.who()) {
                            Err(EEXIST) if !excl => g.lookup(d.ino, &found.name)?,
                            r => r?,
                        }
                    };
                    // (Its mode is for later: whoever makes it may use it.)
                    let k = Kind::File(Held::new(&d.fs, i));
                    let f = OpenFile::at(k, flags, Some((found.dir, found.name)));
                    return self.add_fd(f, flags & O_CLOEXEC != 0);
                }
            };
            if found.name.is_empty() {
                file::open(&v, node, flags, None)?
            } else {
                file::open(&v, node, flags, Some((found.dir, found.name)))?
            }
        };
        self.add_fd(f, flags & O_CLOEXEC != 0)
    }

    fn stat(&self, dirfd: i32, path: u64, at: u64, flags: u32) -> Ret {
        let n = self.node_at(dirfd, path, flags)?;
        let st = n.stat(&self.p.c)?;
        self.p.put(at, &stat_bytes(n.dev(), &st)).map(|_| 0)
    }

    fn access(&self, dirfd: i32, path: u64, want: u32, flags: u32) -> Ret {
        let n = self.node_at(dirfd, path, flags & !AT_REMOVEDIR)?;
        let mut v = self.view();
        if flags & AT_REMOVEDIR == 0 {
            // By the real user.
            (v.cred.euid, v.cred.egid) = (v.cred.uid, v.cred.gid);
        }
        let st = n.stat(&v.c)?;
        if want & 7 != 0 {
            v.cred.may(&st, want & 7)?;
        }
        if want & 2 != 0 {
            if let Node::Mem(h) = &n {
                v.not_read_only(h)?;
            }
        }
        Ok(0)
    }

    fn mkdir(&self, dirfd: i32, path: u64, m: u32) -> Ret {
        let path = self.path(path)?;
        let v = self.view();
        let (d, name) = v.place(&self.start(dirfd, &path)?, &path)?;
        let m = m & 0o1777 & !self.p.dirs.lock().umask;
        d.fs.fs.lock().mkdir(d.ino, &name, m, v.cred.who()).map(|_| 0)
    }

    fn mknod(&self, dirfd: i32, path: u64, m: u32, dev: u32) -> Ret {
        let path = self.path(path)?;
        let v = self.view();
        let m = if m & mode::FMT == 0 { m | mode::REG } else { m };
        if matches!(m & mode::FMT, mode::CHR | mode::BLK) && v.cred.euid != 0 {
            return Err(EPERM);
        }
        let (d, name) = v.place(&self.start(dirfd, &path)?, &path)?;
        let m = m & !self.p.dirs.lock().umask;
        d.fs.fs.lock().create(d.ino, &name, m, dev, v.cred.who()).map(|_| 0)
    }

    fn unlink(&self, dirfd: i32, path: u64, flags: u32) -> Ret {
        let path = self.path(path)?;
        let v = self.view();
        let start = self.start(dirfd, &path)?;
        if flags & AT_REMOVEDIR != 0 {
            if path.ends_with(b"/.") || path == b"." {
                return Err(EINVAL);
            }
            let (d, name, h) = v.entry(&start, &path)?;
            if v.c.mounts.lock().iter().any(|m| m.over.is(&h)) {
                return Err(EBUSY);
            }
            return d.fs.fs.lock().rmdir(d.ino, &name, real_ns()).map(|_| 0);
        }
        let (d, name, h) = v.entry(&start, &path)?;
        let r = d.fs.fs.lock().unlink(d.ino, &name, real_ns());
        drop(h);
        r.map(|_| 0)
    }

    fn rename(&self, fd: i32, from: u64, td: i32, to: u64, flags: u32) -> Ret {
        let (from, to) = (self.path(from)?, self.path(to)?);
        let v = self.view();
        let (d, name, h) = v.entry(&self.start(fd, &from)?, &from)?;
        let f = v.walk(&self.start(td, &to)?, &to, false)?;
        if f.name.is_empty() {
            return Err(EBUSY);
        }
        let e = match &f.node {
            Some(_) => v.entry(&self.start(td, &to)?, &to)?.0,
            None => v.writable(&f.dir)?,
        };
        if !Arc::ptr_eq(&d.fs, &e.fs) {
            return Err(EXDEV);
        }
        if f.slash && !h.fs.fs.lock().stat(h.ino)?.is_dir() {
            return Err(ENOTDIR);
        }
        let mut g = d.fs.fs.lock();
        let r = match flags {
            2 => g.exchange(d.ino, &name, e.ino, &f.name, real_ns()),
            0 | 1 => g.rename(d.ino, &name, e.ino, &f.name, flags == 1, real_ns()),
            _ => Err(EINVAL),
        };
        drop(g);
        r.map(|_| 0)
    }

    fn link(&self, fd: i32, from: u64, td: i32, to: u64, flags: u32) -> Ret {
        let nf = if flags & AT_SYMLINK_FOLLOW != 0 { 0 } else { AT_SYMLINK_NOFOLLOW };
        let n = self.node_at(fd, from, nf | flags & AT_EMPTY_PATH)?;
        let to = self.path(to)?;
        let v = self.view();
        let (d, name) = v.place(&self.start(td, &to)?, &to)?;
        let h = n.mem()?;
        if !Arc::ptr_eq(&d.fs, &h.fs) {
            return Err(EXDEV);
        }
        d.fs.fs.lock().link(h.ino, d.ino, &name, real_ns()).map(|_| 0)
    }

    fn symlink(&self, target: u64, td: i32, to: u64) -> Ret {
        let (target, to) = (self.path(target)?, self.path(to)?);
        let v = self.view();
        let (d, name) = v.place(&self.start(td, &to)?, &to)?;
        d.fs.fs.lock().symlink(d.ino, &name, &target, v.cred.who()).map(|_| 0)
    }

    fn readlink(&self, fd: i32, path: u64, at: u64, len: u64) -> Ret {
        let n = self.node_at(fd, path, AT_SYMLINK_NOFOLLOW | AT_EMPTY_PATH)?;
        let b = match &n {
            Node::Mem(h) => h.fs.fs.lock().readlink(h.ino)?,
            Node::Proc(p) => super::procfs::readlink(&self.view(), p)?,
            Node::File(_) => return Err(EINVAL),
        };
        let k = b.len().min(len as usize);
        self.p.put(at, &b[..k])?;
        Ok(k as i64)
    }

    fn chmod(&self, n: Node, m: u32) -> Ret {
        let v = self.view();
        let st = n.stat(&v.c)?;
        v.cred.owns(&st)?;
        let Node::Mem(h) = &n else { return if matches!(n, Node::File(_)) { Ok(0) } else { Err(EPERM) } };
        v.not_read_only(h)?;
        let mut m = m & 0o7777;
        if m & mode::SGID != 0 && !st.is_dir() && v.cred.euid != 0 && !v.cred.in_group(st.gid) {
            m &= !mode::SGID;
        }
        h.fs.fs.lock().chmod(h.ino, m, real_ns()).map(|_| 0)
    }

    fn chown(&self, n: Node, uid: u32, gid: u32) -> Ret {
        let v = self.view();
        let st = n.stat(&v.c)?;
        let id = |v: u32| (v != u32::MAX).then_some(v);
        if v.cred.euid != 0 && (id(uid).is_some_and(|u| u != st.uid) || v.cred.euid != st.uid || id(gid).is_some_and(|g| !v.cred.in_group(g))) {
            return Err(EPERM);
        }
        let Node::Mem(h) = &n else { return if matches!(n, Node::File(_)) { Ok(0) } else { Err(EPERM) } };
        v.not_read_only(h)?;
        h.fs.fs.lock().chown(h.ino, id(uid), id(gid), real_ns()).map(|_| 0)
    }

    fn utimes(&self, n: u64, a: [u64; 6]) -> Ret {
        let now = real_ns();
        let p = self.p;
        // (which, the times' address, the flags)
        let (node, at, flags) = match n {
            132 | 235 => (self.node_at(AT_FDCWD, a[0], 0)?, a[1], 0),
            261 => (self.node_at(a[0] as i32, a[1], 0)?, a[2], 0),
            _ if a[1] == 0 => (self.file(a[0])?.node(), a[2], 0),
            _ => (self.node_at(a[0] as i32, a[1], a[3] as u32)?, a[2], a[3] as u32),
        };
        let _ = flags;
        let (mut at_, mut mt) = (Some(now), Some(now));
        if at != 0 {
            let b = p.read_vec(at, if n == 132 { 16 } else { 32 })?;
            let v = |k: usize| le64(&b, k * 8) as i64;
            (at_, mt) = match n {
                132 => (Some(v(0) * 1_000_000_000), Some(v(1) * 1_000_000_000)),
                235 | 261 => (Some(v(0) * 1_000_000_000 + v(1) * 1000), Some(v(2) * 1_000_000_000 + v(3) * 1000)),
                _ => {
                    // UTIME_NOW and UTIME_OMIT.
                    let one = |s: i64, n: i64| match n {
                        0x3fff_ffff => Some(now),
                        0x3fff_fffe => None,
                        n => Some(s.saturating_mul(1_000_000_000) + n),
                    };
                    (one(v(0), v(1)), one(v(2), v(3)))
                }
            };
        }
        let v = self.view();
        let st = node.stat(&v.c)?;
        if at == 0 {
            v.cred.owns(&st).or_else(|_| v.cred.may(&st, 2))?;
        } else {
            v.cred.owns(&st)?;
        }
        let Node::Mem(h) = &node else { return Ok(0) };
        v.not_read_only(h)?;
        h.fs.fs.lock().utimes(h.ino, at_, mt, now).map(|_| 0)
    }

    fn statfs(&self, n: &Node, at: u64) -> Ret {
        let kind = match n {
            Node::Mem(h) => match h.fs.kind {
                "overlay" => 0x794c_7630u64,
                "volume" => 0xef53,
                "sysfs" => 0x6265_6572,
                _ => 0x0102_1994,
            },
            Node::Proc(_) => 0x9fa0,
            Node::File(_) => 0x5049_5045,
        };
        let disk = if let Node::Mem(h) = n { h.fs.room() } else { None };
        let (total, free) = disk.unwrap_or_else(|| (crate::mm::phys::total_frames(), crate::mm::phys::free_count()));
        let v = [kind, 4096, total, free, free, 1 << 20, 1 << 20, n.dev(), 255, 4096, 0x20, 0, 0, 0, 0];
        self.p.put(at, &v.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>()).map(|_| 0)
    }

    /// The next entries of an open directory: (name, inode, mode).
    fn next_entries(&self, f: &Arc<OpenFile>, max: usize) -> Res<Vec<(Vec<u8>, u64, u32)>> {
        let Kind::Dir(n) = &f.kind else { return Err(ENOTDIR) };
        let (given, after) = {
            let p = f.pos.lock();
            (p.given, p.after.clone())
        };
        let mut v = Vec::new();
        let ino = n.stat(&self.p.c)?.ino;
        for (i, name) in [&b"."[..], b".."].into_iter().enumerate() {
            if given <= i as u64 && v.len() < max {
                v.push((name.to_vec(), ino, mode::DIR));
            }
        }
        let room = max - v.len();
        let mut last = after.clone();
        match n {
            Node::Mem(h) => {
                let l = h.fs.fs.lock().list(h.ino, after.as_deref(), room)?;
                if let Some(e) = l.last() {
                    last = Some(e.0.clone());
                }
                v.extend(l);
            }
            Node::Proc(p) => {
                let l = super::procfs::list(&self.p.c, p);
                v.extend(l.into_iter().skip(given.saturating_sub(2) as usize).take(room).enumerate().map(|(i, (n, m))| (n, given + i as u64 + 100, m)));
            }
            Node::File(_) => return Err(ENOTDIR),
        }
        let mut p = f.pos.lock();
        p.given += v.len() as u64;
        p.at = p.given;
        p.after = last;
        Ok(v)
    }

    fn getdents(&self, fd: u64, at: u64, len: u64) -> Ret {
        let f = self.file(fd)?;
        let len = len.min(CHUNK as u64) as usize;
        let mut out: Vec<u8> = Vec::new();
        loop {
            let (given, after, pos) = {
                let p = f.pos.lock();
                (p.given, p.after.clone(), p.at)
            };
            let l = self.next_entries(&f, 1)?;
            let Some((name, ino, m)) = l.into_iter().next() else { break };
            let size = (19 + name.len() + 1).next_multiple_of(8);
            if out.len() + size > len {
                let mut p = f.pos.lock();
                (p.given, p.after, p.at) = (given, after, pos);
                if out.is_empty() {
                    return Err(EINVAL);
                }
                break;
            }
            let o = out.len();
            out.resize(o + size, 0);
            let e = &mut out[o..];
            e[..8].copy_from_slice(&ino.to_le_bytes());
            e[8..16].copy_from_slice(&(given + 1).to_le_bytes());
            e[16..18].copy_from_slice(&(size as u16).to_le_bytes());
            e[18] = (m >> 12) as u8;
            e[19..19 + name.len()].copy_from_slice(&name);
        }
        self.p.put(at, &out)?;
        Ok(out.len() as i64)
    }

    // ---- Memory

    fn mmap(&self, a: [u64; 6]) -> Ret {
        let [at, len, pr, flags, fd, off] = a;
        let share = flags & 15;
        if !(1..=3).contains(&share) || off % 4096 != 0 {
            return Err(EINVAL);
        }
        // Huge pages: none (programs fall back).
        if flags & 0x40000 != 0 {
            return Err(ENOMEM);
        }
        let shared = share != 2;
        let mut shared_vma = shared;
        let (backing, name) = if flags & 0x20 != 0 {
            if shared {
                if len == 0 || len > 1 << 42 {
                    return Err(if len == 0 { EINVAL } else { ENOMEM });
                }
                let cred = self.p.cred.lock().clone();
                (Backing::File(shared_file(len.next_multiple_of(4096), &cred)?, 0), "")
            } else {
                (Backing::Zero, "")
            }
        } else {
            let f = self.file(fd)?;
            match &f.kind {
                Kind::File(h) => {
                    if !f.readable() || shared && pr & 2 != 0 && !f.writable() {
                        return Err(EACCES);
                    }
                    (Backing::File(h.clone(), off / 4096), "")
                }
                Kind::Zero => {
                    shared_vma = false;
                    (Backing::Zero, "")
                }
                _ => return Err(ENODEV),
            }
        };
        let keep = flags & 0x10_0000 != 0;
        let mut mm = self.p.mm.lock();
        let r = mm.map(at, len, prot(pr), shared_vma, flags & 0x10 != 0 || keep, keep, backing, name)?;
        // MAP_POPULATE.
        if flags & 0x8000 != 0 {
            let mut va = r;
            while va < r + len && mm.fault(va, pr & 2 != 0, false).is_ok() {
                va += 4096;
            }
        }
        Ok(r as i64)
    }

    fn munmap(&self, at: u64, len: u64) -> Ret {
        if len == 0 || at >= TOP {
            return Err(EINVAL);
        }
        self.p.mm.lock().unmap(at, len).map(|_| 0)
    }

    fn madvise(&self, at: u64, len: u64, what: i32) -> Ret {
        if at % 4096 != 0 {
            return Err(EINVAL);
        }
        match what {
            4 => self.p.mm.lock().discard(at, len).map(|_| 0),
            9 => {
                let (h, off) = {
                    let mm = self.p.mm.lock();
                    match mm.find(at) {
                        Some((lo, v)) if v.shared => match &v.backing {
                            Backing::File(h, first) => (h.clone(), first * 4096 + at - lo),
                            _ => return Err(EINVAL),
                        },
                        _ => return Err(EINVAL),
                    }
                };
                self.p.mm.lock().discard(at, len)?;
                h.fs.punch(h.ino, off, len).map(|_| 0)
            }
            0..=3 | 8 | 10..=21 | 25 => Ok(0),
            _ => Err(EINVAL),
        }
    }

    fn shmget(&self, key: i32, size: u64, flags: u32) -> Ret {
        let p = self.p;
        let cred = p.cred.lock().clone();
        let mut g = p.c.shm.lock();
        g.purge();
        if key != 0 {
            if let Some(s) = g.all.values().find(|s| s.key.load(Ordering::Relaxed) == key && !s.removed.load(Ordering::Relaxed)) {
                if flags & 0o3000 == 0o3000 {
                    return Err(EEXIST);
                }
                return if size > s.size { Err(EINVAL) } else { Ok(s.id as i64) };
            }
            if flags & 0o1000 == 0 {
                return Err(ENOENT);
            }
        }
        if size == 0 || size > 1 << 40 {
            return Err(EINVAL);
        }
        let file = shared_file(size.next_multiple_of(4096), &cred)?;
        let id = g.next;
        g.next += 1;
        let s = Shm {
            id,
            key: AtomicI32::new(key),
            size,
            file,
            perm: SpinLock::new((cred.euid, cred.egid, flags & 0o777)),
            cpid: p.pid,
            lpid: AtomicI32::new(0),
            ctime: real_ns(),
            atime: AtomicU64::new(0),
            removed: AtomicBool::new(false),
        };
        g.all.insert(id, Arc::new(s));
        Ok(id as i64)
    }

    fn shmat(&self, id: i32, at: u64, flags: u32) -> Ret {
        let p = self.p;
        let s = p.c.shm.lock().all.get(&id).cloned().ok_or(EINVAL)?;
        let st = {
            let (uid, gid, m) = *s.perm.lock();
            Stat { uid, gid, mode: m, ..Stat::default() }
        };
        p.cred.lock().may(&st, if flags & 0o10000 != 0 { 4 } else { 6 })?;
        let pr = R | if flags & 0o10000 != 0 { 0 } else { W };
        let at = if flags & 0o20000 != 0 { at & !4095 } else { at };
        let mut mm = p.mm.lock();
        let r = mm.map(at, s.size, pr, true, at != 0, at != 0 && flags & 0o40000 == 0, Backing::File(s.file.clone(), 0), "")?;
        s.lpid.store(p.pid, Ordering::Relaxed);
        s.atime.store(real_ns() as u64, Ordering::Relaxed);
        mm.shm.insert(r, s);
        Ok(r as i64)
    }

    fn shmctl(&self, id: i32, cmd: i32, at: u64) -> Ret {
        let p = self.p;
        let cred = p.cred.lock().clone();
        let mut g = p.c.shm.lock();
        g.purge();
        let s = g.all.get(&id).ok_or(EINVAL)?;
        let (uid, gid, m) = *s.perm.lock();
        match cmd & 0xff {
            0 => {
                if cred.euid != 0 && cred.euid != uid {
                    return Err(EPERM);
                }
                s.removed.store(true, Ordering::Relaxed);
                s.key.store(0, Ordering::Relaxed);
                g.purge();
                Ok(0)
            }
            1 => {
                if cred.euid != 0 && cred.euid != uid {
                    return Err(EPERM);
                }
                let b = p.read_vec(at, 48)?;
                *s.perm.lock() = (le32(&b, 4), le32(&b, 8), le32(&b, 20) & 0o777);
                Ok(0)
            }
            2 | 13 => {
                let mut b = [0u8; 112];
                let gone = if s.removed.load(Ordering::Relaxed) { 0o1000 } else { 0 };
                for (o, v) in [(0, s.key.load(Ordering::Relaxed) as u32), (4, uid), (8, gid), (12, uid), (16, gid), (20, m | gone)] {
                    b[o..o + 4].copy_from_slice(&v.to_le_bytes());
                }
                let secs = |v: i64| (v / 1_000_000_000) as u64;
                for (o, v) in [(48, s.size), (56, secs(s.atime.load(Ordering::Relaxed) as i64)), (72, secs(s.ctime)), (80, s.cpid as u64 | (s.lpid.load(Ordering::Relaxed) as u64) << 32), (88, ShmTable::attached(s) as u64)] {
                    b[o..o + 8].copy_from_slice(&v.to_le_bytes());
                }
                drop(g);
                p.put(at, &b)?;
                Ok(if cmd & 0xff == 13 { id as i64 } else { 0 })
            }
            _ => Err(EINVAL),
        }
    }

    // ---- Processes

    #[allow(clippy::too_many_arguments)]
    fn clone(&mut self, flags: u64, stack: u64, ptid: u64, ctid: u64, tls: u64, exit_signal: i32, pidfd: u64) -> Ret {
        const THREAD: u64 = 0x10000;
        let (p, t) = (self.p, self.t);
        // Namespaces.
        if flags & 0x7e02_0000 != 0 {
            return Err(EPERM);
        }
        if flags & 0x80000 != 0 && !super::valid_base(tls) {
            return Err(EPERM);
        }
        let tid = p.c.new_pid();
        let mut f = *self.f;
        f.rax = 0;
        f.error = 0;
        f.ds = 1 << 32;
        f.es = 0;
        f.fs = if flags & 0x80000 != 0 { tls } else { t.fs_base.load(Ordering::Relaxed) };
        f.gs = t.gs_base.load(Ordering::Relaxed);
        if stack != 0 {
            f.rsp = stack;
        }
        let q = if flags & THREAD != 0 {
            p.clone()
        } else {
            let new = NewProc {
                pid: tid,
                ppid: if flags & 0x8000 != 0 { p.ppid.load(Ordering::Relaxed) } else { p.pid },
                pgid: p.pgid.load(Ordering::Relaxed),
                sid: p.sid.load(Ordering::Relaxed),
                files: p.files.lock().clone(),
                dirs: p.dirs.lock().clone(),
                cred: p.cred.lock().clone(),
                actions: p.sig.lock().actions,
                exe: p.exe.lock().clone(),
                comm: t.comm.lock().clone(),
                limits: *p.limits.lock(),
                exit_signal,
                outside: None,
            };
            super::new_proc(&p.c, new, Some(p))?
        };
        let (nt, th) = match super::new_task(&q, tid, f, Some(t)) {
            Ok(x) => x,
            Err(e) => {
                if flags & THREAD == 0 {
                    super::drop_proc(&q);
                }
                return Err(e);
            }
        };
        nt.fs_base.store(f.fs, Ordering::Relaxed);
        if flags & THREAD == 0 && flags & 0x100 == 0 {
            let alt = t.sig.lock().alt;
            nt.sig.lock().alt = alt;
        }
        unsafe {
            let fpu = &mut **th.fpu.get();
            crate::arch::fpu_save(fpu);
        }
        if flags & 0x20_0000 != 0 {
            nt.clear_tid.store(ctid, Ordering::Relaxed);
        }
        if flags & 0x100_0000 != 0 {
            let _ = q.put(ctid, &tid.to_le_bytes());
        }
        if flags & 0x10_0000 != 0 {
            let _ = p.put(ptid, &tid.to_le_bytes());
        }
        if flags & 0x1000 != 0 {
            let f = OpenFile::new(Kind::Pid(q.clone()), O_RDWR);
            let n = self.add_fd(f, true)?;
            let _ = p.put(if pidfd != 0 { pidfd } else { ptid }, &(n as u32).to_le_bytes());
        }
        sched::start(th);
        // vfork: until the child has its own program, or is gone. (It has
        // a copy of the memory, not the memory itself.)
        if flags & 0x4000 != 0 {
            let _ = wait_on(&q.note, None, || if q.execed.load(Ordering::Acquire) || q.dead() { Ok(()) } else { Err(EAGAIN) });
        }
        Ok(tid as i64)
    }

    fn strings(&self, at: u64) -> Res<Vec<Vec<u8>>> {
        let mut v = Vec::new();
        if at == 0 {
            return Ok(v);
        }
        let mut size = 0;
        for i in 0.. {
            let s = self.p.read_u64(at + i * 8)?;
            if s == 0 {
                break;
            }
            let s = self.p.string(s, 128 << 10).map_err(|e| if e == ENAMETOOLONG { E2BIG } else { e })?;
            size += s.len() + 9;
            if size > 2 << 20 {
                return Err(E2BIG);
            }
            v.push(s);
        }
        Ok(v)
    }

    fn exec(&mut self, dirfd: i32, path: u64, argv: u64, envp: u64, flags: u32) -> Ret {
        let path = self.path(path)?;
        let (argv, envp) = (self.strings(argv)?, self.strings(envp)?);
        let v = self.view();
        let (node, shown) = if path.is_empty() && flags & AT_EMPTY_PATH != 0 {
            (self.start(dirfd, b"")?, alloc::format!("/dev/fd/{dirfd}").into_bytes())
        } else {
            (v.find(&self.start(dirfd, &path)?, &path, flags & AT_SYMLINK_NOFOLLOW == 0)?, path)
        };
        let f = super::exec::exec(self.p, Some(self.t), &v, node, argv, envp, shown)?;
        *self.f = f;
        self.f.vector = crate::arch::idt::SYSCALL_VECTOR;
        Ok(0)
    }

    fn put_rusage(&self, at: u64, ns: u64) -> Res<()> {
        let mut b = [0u8; 144];
        b[..16].copy_from_slice(&timeval(ns as i64));
        self.p.put(at, &b)
    }

    /// A child that has something to tell: (it, its wait status). `take`:
    /// a zombie goes.
    fn child(&self, which: impl Fn(&Proc) -> bool, options: u32, exited: bool, take: bool) -> Res<(Arc<Proc>, i32)> {
        let p = self.p;
        let kids: Vec<Arc<Proc>> = p.c.all().into_iter().filter(|q| q.ppid.load(Ordering::Relaxed) == p.pid && q.pid != p.pid && which(q)).collect();
        if kids.is_empty() {
            return Err(ECHILD);
        }
        for q in kids {
            let status = {
                let mut s = q.state.lock();
                match *s {
                    State::Zombie(st) if exited => st,
                    State::Stopped(sig, false) if options & 2 != 0 => {
                        if take {
                            *s = State::Stopped(sig, true);
                        }
                        sig << 8 | 0x7f
                    }
                    State::Continued if options & 8 != 0 => {
                        if take {
                            *s = State::Running;
                        }
                        0xffff
                    }
                    _ => continue,
                }
            };
            if take && q.dead() {
                // (One of two threads that wait gets it.)
                if p.c.procs.lock().remove(&q.pid).is_none() {
                    continue;
                }
                p.child_cpu.fetch_add(q.cpu_ns() + q.child_cpu.load(Ordering::Relaxed), Ordering::Relaxed);
            }
            return Ok((q, status));
        }
        Err(EAGAIN)
    }

    fn wait4(&self, pid: i32, at: u64, options: u32, usage: u64) -> Ret {
        let me = self.p.pgid.load(Ordering::Relaxed);
        let which = |q: &Proc| match pid {
            -1 => true,
            0 => q.pgid.load(Ordering::Relaxed) == me,
            n if n < -1 => q.pgid.load(Ordering::Relaxed) == -n,
            n => q.pid == n,
        };
        let look = || self.child(which, options, true, true);
        let r = if options & 1 != 0 { look() } else { wait_on(&self.p.note, None, look) };
        let (q, status) = match r {
            Err(EAGAIN) => return Ok(0),
            r => r?,
        };
        if at != 0 {
            self.p.put(at, &status.to_le_bytes())?;
        }
        if usage != 0 {
            self.put_rusage(usage, q.cpu_ns())?;
        }
        Ok(q.pid as i64)
    }

    fn waitid(&self, kind: i32, id: i32, at: u64, options: u32, usage: u64) -> Ret {
        let pid = match kind {
            0 => -1,
            1 => id,
            2 => 0,
            3 => {
                let f = self.file(id as u64)?;
                let Kind::Pid(q) = &f.kind else { return Err(EBADF) };
                q.pid
            }
            _ => return Err(EINVAL),
        };
        let group = if id == 0 { self.p.pgid.load(Ordering::Relaxed) } else { id };
        let which = |q: &Proc| if kind == 2 { q.pgid.load(Ordering::Relaxed) == group } else { pid == -1 || q.pid == pid };
        let look = || self.child(which, options, options & 4 != 0, options & 0x100_0000 == 0);
        let r = if options & 1 != 0 { look() } else { wait_on(&self.p.note, None, look) };
        let info = match r {
            Err(EAGAIN) => [0; 128],
            r => {
                let (q, status) = r?;
                if usage != 0 {
                    self.put_rusage(usage, q.cpu_ns())?;
                }
                Info::child(&q, status).bytes()
            }
        };
        if at != 0 {
            self.p.put(at, &info)?;
        }
        Ok(0)
    }

    fn setpgid(&self, pid: i32, group: i32) -> Ret {
        let p = self.p;
        let q = if pid == 0 { p.clone() } else { p.c.proc(pid).ok_or(ESRCH)? };
        if q.pid != p.pid && q.ppid.load(Ordering::Relaxed) != p.pid {
            return Err(ESRCH);
        }
        if q.sid.load(Ordering::Relaxed) == q.pid {
            return Err(EPERM);
        }
        let g = if group == 0 { q.pid } else { group };
        if g < 0 {
            return Err(EINVAL);
        }
        if g != q.pid && !p.c.all().iter().any(|x| x.pgid.load(Ordering::Relaxed) == g) {
            return Err(EPERM);
        }
        q.pgid.store(g, Ordering::Relaxed);
        Ok(0)
    }

    fn set_ids(&self, n: u64, a: [u64; 6]) -> Ret {
        let mut c = self.p.cred.lock();
        let root = c.euid == 0;
        let id = |k: usize| (a[k] as u32 != u32::MAX).then_some(a[k] as u32);
        let users = matches!(n, 105 | 113 | 117);
        let (mut r, mut e, mut s) = if users { (c.uid, c.euid, c.suid) } else { (c.gid, c.egid, c.sgid) };
        let mine = [r, e, s];
        let ok = |v: Option<u32>| v.is_none_or(|v| root || mine.contains(&v));
        match n {
            105 | 106 => {
                let v = a[0] as u32;
                if root {
                    (r, e, s) = (v, v, v);
                } else if v == r || v == s {
                    e = v;
                } else {
                    return Err(EPERM);
                }
            }
            113 | 114 => {
                if !ok(id(0)) || !ok(id(1)) {
                    return Err(EPERM);
                }
                let old = r;
                r = id(0).unwrap_or(r);
                e = id(1).unwrap_or(e);
                if id(0).is_some() || id(1).is_some_and(|v| v != old) {
                    s = e;
                }
            }
            _ => {
                if !ok(id(0)) || !ok(id(1)) || !ok(id(2)) {
                    return Err(EPERM);
                }
                (r, e, s) = (id(0).unwrap_or(r), id(1).unwrap_or(e), id(2).unwrap_or(s));
            }
        }
        if users {
            (c.uid, c.euid, c.suid) = (r, e, s);
        } else {
            (c.gid, c.egid, c.sgid) = (r, e, s);
        }
        Ok(0)
    }

    fn rlimit(&self, which: u32, old: u64, new: u64) -> Ret {
        if which >= 16 {
            return Err(EINVAL);
        }
        let set = if new != 0 { Some((self.p.read_u64(new)?, self.p.read_u64(new + 8)?)) } else { None };
        let was = {
            let mut l = self.p.limits.lock();
            let was = l[which as usize];
            if let Some(n) = set {
                if n.0 > n.1 {
                    return Err(EINVAL);
                }
                if n.1 > was.1 && self.p.cred.lock().euid != 0 {
                    return Err(EPERM);
                }
                l[which as usize] = n;
            }
            was
        };
        if old != 0 {
            self.p.put(old, &was.0.to_le_bytes())?;
            self.p.put(old + 8, &was.1.to_le_bytes())?;
        }
        Ok(0)
    }

    fn prctl(&self, op: i32, a: [u64; 6]) -> Ret {
        let (p, t) = (self.p, self.t);
        match op {
            1 => {
                p.death_signal.store(a[1] as i32, Ordering::Relaxed);
                Ok(0)
            }
            2 => p.put(a[1], &p.death_signal.load(Ordering::Relaxed).to_le_bytes()).map(|_| 0),
            3 => Ok(1),
            4 | 7 | 8 | 24 | 28 | 29 | 36 | 38 | 41 | 47 => Ok(0),
            15 => {
                let mut b = [0u8; 16];
                p.with_mm(|mm| mm.read(a[1], &mut b[..15]))?;
                let n = b.iter().position(|&c| c == 0).unwrap_or(15);
                *t.comm.lock() = b[..n].to_vec();
                if t.tid == p.pid {
                    *p.comm.lock() = b[..n].to_vec();
                }
                Ok(0)
            }
            16 => {
                let mut b = [0u8; 16];
                let c = t.comm.lock().clone();
                b[..c.len()].copy_from_slice(&c);
                p.put(a[1], &b).map(|_| 0)
            }
            23 => if a[1] > 40 { Err(EINVAL) } else { Ok((CAPS >> a[1] & 1) as i64) },
            30 | 39 | 42 => Ok(0),
            _ => Err(EINVAL),
        }
    }

    // ---- Signals

    fn may_signal(&self, q: &Proc) -> Res<()> {
        let c = self.p.cred.lock().clone();
        let d = q.cred.lock().clone();
        if c.euid == 0 || [c.uid, c.euid].iter().any(|u| *u == d.uid || *u == d.suid) { Ok(()) } else { Err(EPERM) }
    }

    fn kill(&self, pid: i32, sig: i32) -> Ret {
        if !(0..=64).contains(&sig) {
            return Err(EINVAL);
        }
        let p = self.p;
        let group = match pid {
            0 => p.pgid.load(Ordering::Relaxed),
            n if n < -1 => -n,
            _ => 0,
        };
        let to: Vec<Arc<Proc>> = p
            .c
            .all()
            .into_iter()
            .filter(|q| match pid {
                -1 => q.pid != 1 && q.pid != p.pid,
                n if n > 0 => q.pid == n,
                _ => q.pgid.load(Ordering::Relaxed) == group,
            })
            .collect();
        if to.is_empty() {
            return Err(ESRCH);
        }
        let mut r = Err(EPERM);
        for q in to {
            if self.may_signal(&q).is_ok() {
                r = Ok(0);
                if sig != 0 {
                    signal::send(&q, Info::user(sig, p, 0), false);
                }
            }
        }
        r
    }

    fn tkill(&self, pid: i32, tid: i32, sig: i32) -> Ret {
        if !(0..=64).contains(&sig) || tid <= 0 {
            return Err(EINVAL);
        }
        let t = self.p.c.task(tid).filter(|t| pid == 0 || t.proc.pid == pid).ok_or(ESRCH)?;
        self.may_signal(&t.proc)?;
        if sig != 0 {
            signal::send_task(&t, Info::user(sig, self.p, -6));
        }
        Ok(0)
    }

    fn siginfo(&self, at: u64) -> Res<Info> {
        let b = self.p.read_vec(at, 128)?;
        Ok(Info::parse(b[..].try_into().unwrap()))
    }

    fn sigaction(&self, sig: i32, new: u64, old: u64) -> Ret {
        if !(1..=64).contains(&sig) || new != 0 && signal::bit(sig) & signal::ALWAYS != 0 {
            return Err(EINVAL);
        }
        let set = if new != 0 {
            let b = self.p.read_vec(new, 32)?;
            Some(signal::Action { handler: le64(&b, 0), flags: le64(&b, 8), restorer: le64(&b, 16), mask: le64(&b, 24) & !signal::ALWAYS })
        } else {
            None
        };
        let was = {
            let mut s = self.p.sig.lock();
            let was = s.actions[sig as usize - 1];
            if let Some(a) = set {
                s.actions[sig as usize - 1] = a;
                if a.handler == 1 {
                    s.pending.retain(|i| i.sig != sig);
                }
            }
            was
        };
        if old != 0 {
            let b: Vec<u8> = [was.handler, was.flags, was.restorer, was.mask].iter().flat_map(|v| v.to_le_bytes()).collect();
            self.p.put(old, &b)?;
        }
        Ok(0)
    }

    fn sigprocmask(&self, how: i32, new: u64, old: u64) -> Ret {
        let set = if new != 0 { Some(self.p.read_u64(new)?) } else { None };
        let was = {
            let mut s = self.t.sig.lock();
            let was = s.mask;
            if let Some(m) = set {
                s.mask = match how {
                    0 => was | m,
                    1 => was & !m,
                    2 => m,
                    _ => return Err(EINVAL),
                } & !signal::ALWAYS;
            }
            was
        };
        if old != 0 {
            self.p.put(old, &was.to_le_bytes())?;
        }
        Ok(0)
    }

    /// For the length of a call the mask is `m`; the old one comes back
    /// when the signal that ended it has been dealt with (signal.rs), or
    /// here if none did.
    fn with_mask<T>(&self, m: Option<u64>, f: impl FnOnce() -> Res<T>) -> Res<T> {
        let Some(m) = m else { return f() };
        let ready = {
            let mut s = self.t.sig.lock();
            let old = s.mask;
            s.saved = Some(old);
            s.mask = m & !signal::ALWAYS;
            s.mask
        };
        let r = if signal::pending(self.t) & !ready != 0 { Err(ERESTARTNOHAND) } else { f() };
        if !matches!(r, Err(ERESTARTSYS | ERESTARTNOHAND)) {
            let mut s = self.t.sig.lock();
            if let Some(old) = s.saved.take() {
                s.mask = old;
            }
        }
        r
    }

    fn pause(&self, m: Option<u64>) -> Ret {
        let n = super::Notify::new();
        let r: Res<()> = self.with_mask(m, || wait_on(&n, None, || Err(EAGAIN)));
        Err(match r {
            Err(ERESTARTSYS) => ERESTARTNOHAND,
            Err(e) => e,
            Ok(()) => EINTR,
        })
    }

    fn sigtimedwait(&self, set: u64, info: u64, timeout: u64) -> Ret {
        let set = self.p.read_u64(set)?;
        let d = deadline(self.timespec(timeout)?);
        // (They are blocked, so none interrupts it: the note tells.)
        let r = wait_on(&self.p.sig_note, d, || signal::take(self.t, set).ok_or(EAGAIN));
        let i = r.map_err(|e| if e == ERESTARTSYS { EINTR } else { e })?;
        if info != 0 {
            self.p.put(info, &i.bytes())?;
        }
        Ok(i.sig as i64)
    }

    fn sigaltstack(&self, new: u64, old: u64) -> Ret {
        let set = if new != 0 {
            let b = self.p.read_vec(new, 24)?;
            Some((le64(&b, 0), le32(&b, 8) as i32, le64(&b, 16)))
        } else {
            None
        };
        let sp = self.f.rsp;
        let mut s = self.t.sig.lock();
        let was = s.alt;
        let on = was.2 != 0 && sp > was.0 && sp - was.0 <= was.2;
        if let Some((at, fl, size)) = set {
            if on {
                return Err(EPERM);
            }
            if fl & 2 == 0 && size < 2048 {
                return Err(ENOMEM);
            }
            s.alt = if fl & 2 != 0 { (0, 2, 0) } else { (at, 0, size) };
        }
        drop(s);
        if old != 0 {
            let mut b = [0u8; 24];
            b[..8].copy_from_slice(&was.0.to_le_bytes());
            b[8..12].copy_from_slice(&(if was.2 == 0 { 2 } else { on as u32 }).to_le_bytes());
            b[16..].copy_from_slice(&was.2.to_le_bytes());
            self.p.put(old, &b)?;
        }
        Ok(0)
    }

    // ---- Time

    fn clock(&self, id: i32) -> Res<i64> {
        Ok(match id {
            0 | 5 | 8 | 11 => real_ns(),
            1 | 4 | 6 | 7 | 9 => mono_ns() as i64,
            2 => self.p.cpu_ns() as i64,
            3 => self.thread_ns(self.t),
            // A process's or thread's: ~number << 3 | bits.
            n if n < 0 => {
                let id = !(n >> 3);
                if n & 4 != 0 {
                    let t = if id == 0 { self.t.clone() } else { self.p.c.task(id).ok_or(EINVAL)? };
                    self.thread_ns(&t)
                } else {
                    (if id == 0 { self.p.cpu_ns() } else { self.p.c.proc(id).ok_or(EINVAL)?.cpu_ns() }) as i64
                }
            }
            _ => return Err(EINVAL),
        })
    }

    fn thread_ns(&self, t: &Task) -> i64 {
        t.thread.get().and_then(|t| t.upgrade()).map_or(0, |t| crate::rtc::cycles_us(t.cpu.load(Ordering::Relaxed)) as i64 * 1000)
    }

    /// `ns` on the system's (or the start's) clock, on [`mono_ns`]'s.
    fn abs(&self, ns: u64, real: bool) -> u64 {
        if real { mono_ns().saturating_add((ns as i64).saturating_sub(real_ns()).max(1) as u64) } else { ns.max(1) }
    }

    fn sleep(&self, until: u64, left: u64) -> Ret {
        let n = super::Notify::new();
        let now = mono_ns();
        let r: Res<()> = wait_on(&n, Some(ticks_in(until.saturating_sub(now))), || Err(EAGAIN));
        match r {
            Err(ERESTARTSYS) => {
                if left != 0 {
                    self.p.put(left, &timespec(until.saturating_sub(mono_ns()) as i64))?;
                }
                Err(EINTR)
            }
            _ => Ok(0),
        }
    }

    fn set_alarm(&self, first: u64, every: u64) -> (u64, u64) {
        let p = self.p;
        let have = p.alarm.lock().clone();
        let t = match have {
            Some(t) => t,
            None if first == 0 => return (0, 0),
            None => {
                let q = Arc::downgrade(p);
                let t = Timer::new(move |_| {
                    if let Some(q) = q.upgrade() {
                        signal::send(&q, Info::kernel(signal::SIGALRM), false);
                    }
                });
                *p.alarm.lock() = Some(t.clone());
                t
            }
        };
        t.set(if first == 0 { 0 } else { mono_ns() + first }, every)
    }

    fn itimer(&self, set: bool, which: i32, new: u64, old: u64) -> Ret {
        if which != 0 {
            return Err(EINVAL);
        }
        let get = |at: u64| -> Res<u64> { Ok(self.p.read_u64(at)?.min(1 << 32) * 1_000_000_000 + self.p.read_u64(at + 8)?.min(1_000_000) * 1000) };
        let (was, out) = if set {
            let (every, first) = if new == 0 { (0, 0) } else { (get(new)?, get(new + 16)?) };
            (self.set_alarm(first, every), old)
        } else {
            (self.p.alarm.lock().as_ref().map_or((0, 0), |t| t.left()), new)
        };
        if out != 0 {
            self.p.put(out, &timeval(was.1 as i64))?;
            self.p.put(out + 16, &timeval(was.0 as i64))?;
        }
        Ok(0)
    }

    /// (interval, first)
    fn itimerspec(&self, at: u64) -> Res<(u64, u64)> {
        Ok((self.timespec(at)?.ok_or(EFAULT)?, self.timespec(at + 16)?.ok_or(EFAULT)?))
    }

    fn put_itimerspec(&self, at: u64, v: (u64, u64)) -> Ret {
        if at != 0 {
            self.p.put(at, &timespec(v.1 as i64))?;
            self.p.put(at + 16, &timespec(v.0 as i64))?;
        }
        Ok(0)
    }

    fn timer_create(&self, clock: i32, ev: u64, id: u64) -> Ret {
        let p = self.p;
        self.clock(clock)?;
        let (value, sig, how, tid) = if ev == 0 { (0, signal::SIGALRM, 0, 0) } else { (p.read_u64(ev)?, p.read_u32(ev + 8)? as i32, p.read_u32(ev + 12)? as i32, p.read_u32(ev + 16)? as i32) };
        let n = {
            let g = p.timers.lock();
            (0..).find(|n| !g.contains_key(n)).unwrap()
        };
        let q = Arc::downgrade(p);
        let t = Timer::new(move |_| {
            let Some(q) = q.upgrade() else { return };
            let i = Info { sig, code: -2, pid: n, uid: 0, value: if ev == 0 { n as u64 } else { value }, ..Default::default() };
            match how {
                1 => {}
                4 => {
                    if let Some(t) = q.c.task(tid) {
                        signal::send_task(&t, i);
                    }
                }
                _ => signal::send(&q, i, false),
            }
        });
        p.timers.lock().insert(n, t);
        p.put(id, &n.to_le_bytes()).map(|_| 0)
    }

    fn timer_op(&self, n: u64, a: [u64; 6]) -> Ret {
        let id = a[0] as i32;
        if n == 226 {
            let t = self.p.timers.lock().remove(&id).ok_or(EINVAL)?;
            drop(t);
            return Ok(0);
        }
        let t = self.p.timers.lock().get(&id).cloned().ok_or(EINVAL)?;
        match n {
            223 => {
                let (every, first) = self.itimerspec(a[2])?;
                // (Absolute times are taken for the start's clock.)
                let at = if first == 0 { 0 } else if a[1] & 1 != 0 { self.abs(first, first > 1 << 59) } else { mono_ns() + first };
                let old = t.set(at, every);
                self.put_itimerspec(a[3], old)
            }
            224 => self.put_itimerspec(a[1], t.left()),
            _ => Ok(0),
        }
    }

    fn futex(&self, a: [u64; 6]) -> Ret {
        let p = self.p;
        let op = a[1] as u32;
        let val = a[2] as u32;
        let count = |v: u64| v as u32 & 0x7fff_ffff;
        match op & 0x7f {
            0 | 9 => {
                let ns = self.timespec(a[3])?;
                let abs = op & 0x7f == 9;
                let d = ns.map(|n| if abs { ticks_in(self.abs(n, op & 0x100 != 0).saturating_sub(mono_ns())) } else { ticks_in(n) });
                let bits = if abs { a[5] as u32 } else { u32::MAX };
                futex::wait(p, a[0], val, bits, d).map(|_| 0)
            }
            1 | 10 => {
                let key = p.mm.lock().futex_key(a[0])?;
                Ok(futex::wake(key, count(a[2]), if op & 0x7f == 10 { a[5] as u32 } else { u32::MAX }) as i64)
            }
            3 => futex::requeue(p, a[0], a[4], count(a[2]), count(a[3]), None).map(|r| r.0 as i64),
            4 => futex::requeue(p, a[0], a[4], count(a[2]), count(a[3]), Some(a[5] as u32)).map(|r| (r.0 + r.1) as i64),
            5 => futex::wake_op(p, a[0], a[4], count(a[2]), count(a[3]), a[5] as u32).map(|r| r as i64),
            _ => Err(ENOSYS),
        }
    }

    // ---- Waiting for files

    fn poll(&self, at: u64, n: u64, ns: Option<u64>, m: Option<u64>) -> Ret {
        if n > 65536 {
            return Err(EINVAL);
        }
        let b = self.p.read_vec(at, n as usize * 8)?;
        let mut got = Vec::new();
        let files: Vec<(Option<Arc<OpenFile>>, u32)> = {
            let g = self.p.files.lock();
            b.chunks_exact(8)
                .map(|c| {
                    let fd = le32(c, 0) as i32;
                    let f = if fd < 0 { None } else { g.get(fd).ok() };
                    got.push(if fd >= 0 && f.is_none() { poll::NVAL } else { 0 });
                    (f, u16::from_le_bytes([c[4], c[5]]) as u32)
                })
                .collect()
        };
        let d = deadline(ns);
        let r = self.with_mask(m, || poll::poll(&files, &mut got, d)).map_err(|e| if e == ERESTARTSYS { ERESTARTNOHAND } else { e })?;
        let mut b = b;
        for (c, g) in b.chunks_exact_mut(8).zip(&got) {
            c[6..8].copy_from_slice(&(*g as u16).to_le_bytes());
        }
        self.p.put(at, &b)?;
        Ok(r as i64)
    }

    fn select(&self, n: i32, sets: [u64; 3], ns: Option<u64>, m: Option<u64>) -> Ret {
        if !(0..=1 << 20).contains(&n) {
            return Err(EINVAL);
        }
        let n = n as usize;
        let bytes = n.div_ceil(64) * 8;
        let mut bits: [Vec<u8>; 3] = Default::default();
        for (b, &at) in bits.iter_mut().zip(&sets) {
            *b = if at != 0 { self.p.read_vec(at, bytes)? } else { alloc::vec![0; bytes] };
        }
        const WANT: [u32; 3] = [poll::IN, poll::OUT, poll::PRI];
        let has = |b: &Vec<u8>, i: usize| b[i / 8] >> (i % 8) & 1 != 0;
        let mut fds = Vec::new();
        let mut files = Vec::new();
        {
            let g = self.p.files.lock();
            for i in 0..n {
                let want = (0..3).filter(|&k| has(&bits[k], i)).fold(0, |w, k| w | WANT[k]);
                if want != 0 {
                    files.push((Some(g.get(i as i32)?), want));
                    fds.push(i);
                }
            }
        }
        let mut got = alloc::vec![0; files.len()];
        let d = deadline(ns);
        self.with_mask(m, || poll::poll(&files, &mut got, d)).map_err(|e| if e == ERESTARTSYS { ERESTARTNOHAND } else { e })?;
        let mut out: [Vec<u8>; 3] = core::array::from_fn(|_| alloc::vec![0; bytes]);
        let mut count = 0;
        for ((i, g), (_, want)) in fds.iter().zip(&got).zip(&files) {
            // Errors and hang-ups count as readable (and errors as
            // writable).
            let hit = [poll::IN | poll::HUP | poll::ERR, poll::OUT | poll::ERR, poll::PRI];
            for k in 0..3 {
                if want & WANT[k] != 0 && g & hit[k] != 0 {
                    out[k][i / 8] |= 1 << (i % 8);
                    count += 1;
                }
            }
        }
        for (b, &at) in out.iter().zip(&sets) {
            if at != 0 {
                self.p.put(at, b)?;
            }
        }
        Ok(count)
    }

    fn epoll_wait(&self, fd: u64, at: u64, max: i32, ns: Option<u64>, mask: u64) -> Ret {
        let e = self.file(fd)?;
        let Kind::Epoll(ep) = &e.kind else { return Err(EINVAL) };
        if max <= 0 {
            return Err(EINVAL);
        }
        let m = if mask != 0 { Some(self.p.read_u64(mask)?) } else { None };
        let d = deadline(ns);
        let l = self.with_mask(m, || ep.wait(max as usize, d)).map_err(|e| if e == ERESTARTSYS { ERESTARTNOHAND } else { e })?;
        let mut b = Vec::new();
        for (ev, data) in &l {
            b.extend_from_slice(&ev.to_le_bytes());
            b.extend_from_slice(&data.to_le_bytes());
        }
        self.p.put(at, &b)?;
        Ok(l.len() as i64)
    }

    // ---- Sockets

    fn sock<T>(&self, fd: u64, f: impl FnOnce(&sock::Sock) -> Res<T>) -> Res<T> {
        let x = self.file(fd)?;
        let Kind::Sock(s) = &x.kind else { return Err(ENOTSOCK) };
        f(s)
    }

    fn sockaddr(&self, at: u64, len: u64) -> Res<Vec<u8>> {
        if len > 128 {
            return Err(EINVAL);
        }
        self.p.read_vec(at, len as usize)
    }

    fn put_sockaddr(&self, a: &[u8], at: u64, len: u64) -> Ret {
        if at != 0 {
            let room = self.p.read_u32(len)? as usize;
            self.p.put(at, &a[..a.len().min(room)])?;
            self.p.put(len, &(a.len() as u32).to_le_bytes())?;
        }
        Ok(0)
    }

    fn connect(&self, fd: u64, at: u64, len: u64) -> Ret {
        let f = self.file(fd)?;
        let Kind::Sock(s) = &f.kind else { return Err(ENOTSOCK) };
        let addr = self.sockaddr(at, len)?;
        let (v, cwd) = (self.view(), self.cwd());
        match s.connect(&v, self.p, &cwd, &addr) {
            Err(EINPROGRESS) if !f.nonblock() => f.blocking(false, s.snd.load(Ordering::Relaxed), || s.connected()).map_err(|e| if e == EAGAIN { EINPROGRESS } else if e == ERESTARTSYS { EINTR } else { e })?,
            // A Unix listener with a full queue: try again soon.
            Err(EAGAIN) if !f.nonblock() => loop {
                sched::sleep_ms(2);
                match s.connect(&v, self.p, &cwd, &addr) {
                    Err(EAGAIN) if !sched::current().interrupted() && !sched::current().exit_requested() => {}
                    Err(EAGAIN) => return Err(ERESTARTSYS),
                    r => break r?,
                }
            },
            r => r?,
        }
        Ok(0)
    }

    fn accept(&self, fd: u64, at: u64, len: u64, flags: u32) -> Ret {
        let f = self.file(fd)?;
        let Kind::Sock(s) = &f.kind else { return Err(ENOTSOCK) };
        let (n, addr) = f.blocking(f.nonblock(), s.rcv.load(Ordering::Relaxed), || s.accept(flags & O_NONBLOCK))?;
        self.put_sockaddr(&addr, at, len)?;
        self.add_fd(n, flags & O_CLOEXEC != 0)
    }

    fn send(&self, fd: u64, data: &[u8], flags: u32, to: Option<Vec<u8>>, files: Vec<Arc<OpenFile>>) -> Ret {
        let f = self.file(fd)?;
        let Kind::Sock(s) = &f.kind else { return Err(ENOTSOCK) };
        let (v, cwd) = (self.view(), self.cwd());
        let nb = f.nonblock() || flags & MSG_DONTWAIT != 0;
        let mut files = Some(files);
        let me = (self.p.pid, v.cred.euid, v.cred.egid);
        let mut done = 0;
        loop {
            let r = f.blocking(nb, s.snd.load(Ordering::Relaxed), || {
                let fs = files.clone().filter(|f| !f.is_empty()).map(|f| (f, me));
                s.send(&data[done..], flags, to.as_ref().map(|t| (&v, &cwd, &t[..])), fs)
            });
            match r {
                Ok(n) => {
                    files = None;
                    done += n;
                }
                Err(_) if done > 0 => return Ok(done as i64),
                Err(e) => {
                    if e == EPIPE && flags & MSG_NOSIGNAL == 0 {
                        signal::send_task(self.t, Info::user(signal::SIGPIPE, self.p, 0));
                    }
                    return Err(e);
                }
            }
            if done >= data.len() || s.kind != sock::STREAM {
                return Ok(done as i64);
            }
        }
    }

    fn sendto(&self, a: [u64; 6]) -> Ret {
        let b = self.p.read_vec(a[1], a[2].min(16 << 20) as usize)?;
        let to = if a[4] != 0 && a[5] != 0 { Some(self.sockaddr(a[4], a[5] as u32 as u64)?) } else { None };
        self.send(a[0], &b, a[3] as u32, to, Vec::new())
    }

    fn recv(&self, fd: u64, b: &mut [u8], flags: u32) -> Res<sock::Got> {
        let f = self.file(fd)?;
        let Kind::Sock(s) = &f.kind else { return Err(ENOTSOCK) };
        let nb = f.nonblock() || flags & MSG_DONTWAIT != 0;
        let limit = s.rcv.load(Ordering::Relaxed);
        let mut got = f.blocking(nb, limit, || s.recv(b, flags))?;
        // MSG_WAITALL.
        while flags & 0x100 != 0 && flags & MSG_PEEK == 0 && s.kind == sock::STREAM && got.len > 0 && got.len < b.len() {
            let at = got.len;
            match f.blocking(nb, limit, || s.recv(&mut b[at..], flags)) {
                Ok(g) if g.len > 0 => got.len += g.len,
                _ => break,
            }
        }
        Ok(got)
    }

    fn recvfrom(&self, a: [u64; 6]) -> Ret {
        let mut b = buffer(a[2].min(1 << 20) as usize)?;
        let g = self.recv(a[0], &mut b, a[3] as u32)?;
        self.p.put(a[1], &b[..g.len])?;
        if a[4] != 0 {
            self.put_sockaddr(&g.from, a[4], a[5])?;
        }
        Ok(g.len as i64)
    }

    fn sendmsg(&self, fd: u64, at: u64, flags: u32) -> Ret {
        let h = self.p.read_vec(at, 56)?;
        let v = self.iovec(le64(&h, 16), le64(&h, 24))?;
        let b = self.gather(&v)?;
        let to = if le64(&h, 0) != 0 && le32(&h, 8) != 0 { Some(self.sockaddr(le64(&h, 0), le32(&h, 8) as u64)?) } else { None };
        let mut files = Vec::new();
        let (cat, clen) = (le64(&h, 32), le64(&h, 40).min(65536) as usize);
        if cat != 0 && clen >= 16 {
            let c = self.p.read_vec(cat, clen)?;
            let mut o = 0;
            while o + 16 <= c.len() {
                let n = le64(&c, o) as usize;
                if n < 16 || o + n > c.len() {
                    return Err(EINVAL);
                }
                if le32(&c, o + 8) == 1 && le32(&c, o + 12) == 1 {
                    for x in c[o + 16..o + n].chunks_exact(4) {
                        files.push(self.file(le32(x, 0) as u64)?);
                    }
                }
                o += n.next_multiple_of(8);
            }
        }
        self.send(fd, &b, flags, to, files)
    }

    fn recvmsg(&self, fd: u64, at: u64, flags: u32) -> Ret {
        let h = self.p.read_vec(at, 56)?;
        let v = self.iovec(le64(&h, 16), le64(&h, 24))?;
        let mut b = buffer(v.iter().map(|x| x.1).sum())?;
        let g = self.recv(fd, &mut b, flags)?;
        self.scatter(&v, &b[..g.len])?;
        if le64(&h, 0) != 0 {
            let n = g.from.len().min(le32(&h, 8) as usize);
            self.p.put(le64(&h, 0), &g.from[..n])?;
            self.p.put(at + 8, &(g.from.len() as u32).to_le_bytes())?;
        }
        let mut out = 0u32;
        if g.cut {
            out |= 0x20;
        }
        let room = if le64(&h, 32) != 0 { le64(&h, 40) as usize } else { 0 };
        let mut c: Vec<u8> = Vec::new();
        let mut add = |kind: u32, d: &[u8]| {
            c.extend_from_slice(&(16 + d.len() as u64).to_le_bytes());
            c.extend_from_slice(&1u32.to_le_bytes());
            c.extend_from_slice(&kind.to_le_bytes());
            c.extend_from_slice(d);
            c.resize(c.len().next_multiple_of(8), 0);
        };
        if let Some((pid, uid, gid)) = g.cred {
            if room >= 32 {
                add(2, &[pid as u32, uid, gid].iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>());
            }
        }
        if !g.files.is_empty() {
            let have = room.saturating_sub(if g.cred.is_some() { 32 } else { 0 });
            let fit = have.saturating_sub(16) / 4;
            let mut d = Vec::new();
            for f in g.files.iter().take(fit) {
                d.extend_from_slice(&(self.add_fd(f.clone(), flags & 0x4000_0000 != 0)? as u32).to_le_bytes());
            }
            if fit < g.files.len() {
                out |= 8;
            }
            if !d.is_empty() {
                add(1, &d);
            }
        }
        c.truncate(room);
        if !c.is_empty() {
            self.p.put(le64(&h, 32), &c)?;
        }
        self.p.put(at + 40, &(c.len() as u64).to_le_bytes())?;
        self.p.put(at + 48, &out.to_le_bytes())?;
        Ok(g.len as i64)
    }

    fn mmsg(&self, send: bool, fd: u64, at: u64, n: u32, flags: u32) -> Ret {
        let mut k = 0;
        while k < n.min(1024) {
            let m = at + k as u64 * 64;
            // After the first: only what is there already.
            let fl = if k > 0 && !send { flags | MSG_DONTWAIT } else { flags };
            let r = if send { self.sendmsg(fd, m, fl) } else { self.recvmsg(fd, m, fl & !0x10000) };
            match r {
                Ok(l) => self.p.put(m + 56, &(l as u32).to_le_bytes())?,
                Err(_) if k > 0 => break,
                Err(e) => return Err(e),
            }
            k += 1;
        }
        Ok(k as i64)
    }
}

fn prot(v: u64) -> u8 {
    let p = (if v & 1 != 0 { R } else { 0 }) | if v & 2 != 0 { W | R } else { 0 } | if v & 4 != 0 { X | R } else { 0 };
    p
}

/// What a container's first process may use: the kinds of RLIMIT_*.
pub fn limits() -> [(u64, u64); 16] {
    let mut l = [(u64::MAX, u64::MAX); 16];
    l[3].0 = super::mm::STACK_SIZE;
    l[4] = (0, u64::MAX);
    l[7] = (1024, 524_288);
    l[8] = (8 << 20, 8 << 20);
    l[13] = (0, 0);
    l[14] = (0, 0);
    l
}
