//! Linux programs and containers (docs/LINUX.md).
//!
//! A [`Proc`] is a Linux process, a [`Task`] one of its threads: what Linux
//! knows of them beside the rs2 `Process` and `Thread` that run them. A
//! [`Container`] is a tree of processes with files of their own.
//!
//! Locks, in the order they may be taken: `futex::TABLE`, `Proc::mm`,
//! `Proc::dirs`, `FileSys::fs`. All others are taken alone, and what is
//! taken out of a table is dropped after its lock.

mod ctl;
mod exec;
mod file;
mod frame;
mod futex;
mod mm;
mod poll;
mod procfs;
pub mod restart;
pub mod saved;
mod signal;
mod sock;
mod sys;
mod timer;
mod tty;
mod vfs;
pub mod volume;

use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::sync::{Arc, Weak};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicBool, AtomicI32, AtomicU32, AtomicU64, Ordering};

use linux_support::disk::AWAY;
use linux_support::errno::*;

use crate::arch::gdt::{USER_CS64, USER_DS};
use crate::arch::idt::{TrapFrame, SYSCALL_VECTOR};
use crate::net::Waiter;
use crate::sync::{Once, SpinLock};
use crate::task::process::{self, Process};
use crate::task::thread::Thread;
use crate::task::sched;

pub use ctl::rs2_linux;

use file::Files;
use mm::Mm;
use signal::{Action, Info};
use vfs::{Cred, Mount, Node};

/// Internal results of an interrupted call (never seen by programs).
pub const ERESTARTSYS: Errno = 512;
/// The same, but a handler ends the call whatever SA_RESTART says.
pub const ERESTARTNOHAND: Errno = 514;

pub type Res<T> = Result<T, Errno>;

/// Who waits for something to change; how often it changed.
pub struct Notify {
    waiters: SpinLock<Vec<Arc<Waiter>>>,
    count: AtomicU64,
}

impl Notify {
    #[track_caller]
    pub const fn new() -> Notify {
        Notify { waiters: SpinLock::new(Vec::new()), count: AtomicU64::new(0) }
    }
    pub fn watch(&self, w: &Arc<Waiter>) {
        self.waiters.lock().push(w.clone());
    }
    pub fn unwatch(&self, w: &Arc<Waiter>) {
        self.waiters.lock().retain(|x| !Arc::ptr_eq(x, w));
    }
    pub fn fire(&self) {
        self.count.fetch_add(1, Ordering::AcqRel);
        let ws: Vec<Arc<Waiter>> = self.waiters.lock().clone();
        ws.iter().for_each(|w| w.fire());
    }
    pub fn count(&self) -> u64 {
        self.count.load(Ordering::Acquire)
    }
}

/// Nanoseconds since the start.
pub fn mono_ns() -> u64 {
    crate::rtc::mono_scaled(1_000_000_000)
}

/// Nanoseconds since 1970: the clock's milliseconds, made finer (and kept
/// from running backwards) by the time-stamp counter.
pub fn real_ns() -> i64 {
    static OFFSET: core::sync::atomic::AtomicI64 = core::sync::atomic::AtomicI64::new(i64::MIN);
    let mono = mono_ns() as i64;
    let rtc = crate::rtc::utc_ms() as i64 * 1_000_000;
    let off = OFFSET.load(Ordering::Relaxed);
    if off != i64::MIN && (mono + off - rtc).abs() < 20_000_000 {
        return mono + off;
    }
    OFFSET.store(rtc - mono, Ordering::Relaxed);
    rtc
}

/// The tick `ns` from now.
pub fn ticks_in(ns: u64) -> u64 {
    crate::irq::ticks().saturating_add(ns.div_ceil(1_000_000_000 / crate::irq::HZ))
}

/// Wait on `w` (which the caller has registered where changes come from)
/// until `op` says something else than EAGAIN. EAGAIN when `deadline` (in
/// ticks) passes, ERESTARTSYS for a signal.
pub fn wait_for<T>(w: &Arc<Waiter>, deadline: Option<u64>, mut op: impl FnMut() -> Res<T>) -> Res<T> {
    loop {
        w.arm();
        match op() {
            Err(EAGAIN) => {}
            r => return r,
        }
        if deadline.is_some_and(|d| crate::irq::ticks() >= d) {
            return Err(EAGAIN);
        }
        if !w.wait(deadline) {
            let t = sched::current();
            if t.exit_requested() || t.interrupted() {
                // Perhaps it is there by now.
                return match op() {
                    Err(EAGAIN) => Err(ERESTARTSYS),
                    r => r,
                };
            }
        }
    }
}

/// [`wait_for`] changes one [`Notify`] tells of.
pub fn wait_on<T>(n: &Notify, deadline: Option<u64>, mut op: impl FnMut() -> Res<T>) -> Res<T> {
    match op() {
        Err(EAGAIN) => {}
        r => return r,
    }
    let w = Waiter::new();
    n.watch(&w);
    let r = wait_for(&w, deadline, op);
    n.unwatch(&w);
    r
}

/// What a container was asked to run.
#[derive(Clone, Default)]
pub struct Spec {
    pub args: Vec<Vec<u8>>,
    pub env: Vec<Vec<u8>>,
    pub cwd: Vec<u8>,
    /// "user", "user:group", numbers or names.
    pub user: Vec<u8>,
    pub tty: bool,
    pub stdin: bool,
}

/// A port the container binds and the one it gets instead.
#[derive(Clone, Copy)]
pub struct Port {
    pub udp: bool,
    pub inside: u16,
    pub outside: u16,
}

pub struct Container {
    pub id: u32,
    pub name: String,
    pub image: String,
    pub hostname: SpinLock<Vec<u8>>,
    pub root: Node,
    pub mounts: SpinLock<Vec<Mount>>,
    pub dev: Arc<vfs::FileSys>,
    pub procs: SpinLock<BTreeMap<i32, Arc<Proc>>>,
    next_pid: AtomicI32,
    pub spec: Spec,
    pub stop_signal: i32,
    pub ports: Vec<Port>,
    /// Its volumes as it was made: name (empty: its own), path, read-only.
    pub volumes: Vec<(String, Vec<u8>, bool)>,
    pub io: ctl::Stdio,
    /// Its files, if it is to be there after a restart.
    pub keep: Option<saved::Keep>,
    pub policy: SpinLock<restart::Policy>,
    pub again: SpinLock<restart::Again>,
    /// The first process's wait status, once all have ended.
    pub ended: SpinLock<Option<i32>>,
    pub note: Notify,
    pub started: i64,
    pub stopped_at: core::sync::atomic::AtomicI64,
    pub unix: SpinLock<BTreeMap<sock::Name, Weak<sock::Unix>>>,
    pub fifos: SpinLock<BTreeMap<(u64, u64), Weak<file::Pipe>>>,
    pub shm: SpinLock<sys::ShmTable>,
    pub ptys: SpinLock<BTreeMap<u32, Weak<tty::Tty>>>,
}

pub static CONTAINERS: SpinLock<BTreeMap<u32, Arc<Container>>> = SpinLock::new(BTreeMap::new());

impl Container {
    pub fn new_pid(&self) -> i32 {
        self.next_pid.fetch_add(1, Ordering::Relaxed)
    }

    pub fn proc(&self, pid: i32) -> Option<Arc<Proc>> {
        self.procs.lock().get(&pid).cloned()
    }

    pub fn all(&self) -> Vec<Arc<Proc>> {
        self.procs.lock().values().cloned().collect()
    }

    /// The thread with this ID, in whatever process.
    pub fn task(&self, tid: i32) -> Option<Arc<Task>> {
        self.all().iter().find_map(|p| p.tasks.lock().iter().find(|t| t.tid == tid).cloned())
    }

    pub fn running(&self) -> bool {
        self.ended.lock().is_none()
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Running,
    /// By this signal; whether the parent has been told.
    Stopped(i32, bool),
    /// SIGCONT, not reported yet.
    Continued,
    /// Its wait status.
    Zombie(i32),
}

/// What exec'ing through a parent's memory (vfork) waits for.
pub struct Proc {
    pub pid: i32,
    pub c: Arc<Container>,
    pub ppid: AtomicI32,
    pub pgid: AtomicI32,
    pub sid: AtomicI32,
    pub os: Weak<Process>,
    pub mm: SpinLock<Mm>,
    pub files: SpinLock<Files>,
    pub dirs: SpinLock<vfs::Dirs>,
    pub cred: SpinLock<Cred>,
    pub sig: SpinLock<signal::Signals>,
    /// Signals for the process (signalfd).
    pub sig_note: Notify,
    pub tasks: SpinLock<Vec<Arc<Task>>>,
    /// Children that changed state, threads that ended, exec.
    pub note: Notify,
    pub state: SpinLock<State>,
    /// The wait status it is ending with.
    status: SpinLock<Option<i32>>,
    /// It has run execve (what a vfork waits for).
    pub execed: AtomicBool,
    pub exe: SpinLock<Vec<u8>>,
    pub comm: SpinLock<Vec<u8>>,
    pub limits: SpinLock<[(u64, u64); 16]>,
    pub started: u64,
    /// CPU time of collected children, ns.
    pub child_cpu: AtomicU64,
    /// Its own once it has ended.
    cpu: AtomicU64,
    /// The signal its parent gets when it ends.
    pub exit_signal: i32,
    pub death_signal: AtomicI32,
    pub alarm: SpinLock<Option<Arc<timer::Timer>>>,
    pub timers: SpinLock<BTreeMap<i32, Arc<timer::Timer>>>,
    /// Not started by the container's first process (`container exec`): the
    /// status goes here.
    pub outside: Option<Arc<ctl::Exec>>,
}

pub struct Task {
    pub tid: i32,
    pub proc: Arc<Proc>,
    pub thread: Once<Weak<Thread>>,
    pub fs_base: AtomicU64,
    pub gs_base: AtomicU64,
    pub sig: SpinLock<signal::TaskSig>,
    /// Where to clear the ID and wake a futex when it ends.
    pub clear_tid: AtomicU64,
    /// The system call the frame is of, for starting it again (u64::MAX:
    /// none).
    call: AtomicU64,
    pub comm: SpinLock<Vec<u8>>,
    gone: AtomicBool,
}

/// By the rs2 process ID.
static PROCS: SpinLock<BTreeMap<u32, Arc<Proc>>> = SpinLock::new(BTreeMap::new());

/// `linux` calls are written to the log (bit 0: all of them, bit 1: failed
/// ones).
pub static TRACE: AtomicU32 = AtomicU32::new(0);

pub fn valid_base(v: u64) -> bool {
    v < 1 << 47
}

/// A trap from user mode: true if a Linux program made it (and it has
/// been dealt with).
pub fn enter(f: &mut TrapFrame) -> bool {
    let th = sched::current();
    let Some(t) = th.linux.get() else { return false };
    if f.vector == SYSCALL_VECTOR && f.cs == USER_CS64 as u64 {
        t.call.store(f.rax, Ordering::Relaxed);
        sys::call(t, f);
        return true;
    }
    t.call.store(u64::MAX, Ordering::Relaxed);
    signal::exception(t, f);
    true
}

/// The way back to user mode of a Linux program's thread (None: it is no
/// such thread); Some(true) if the thread is to end.
pub fn leave(f: &mut TrapFrame) -> Option<bool> {
    let th = sched::current();
    let t = th.linux.get()?;
    sched::maybe_preempt();
    loop {
        if th.exit_requested() {
            end_task(t);
            return Some(true);
        }
        // Signals: what comes after this look sets it again.
        th.clear_interrupt();
        let p = &t.proc;
        let stopped = matches!(*p.state.lock(), State::Stopped(..));
        if stopped {
            let _ = wait_on(&p.note, None, || if matches!(*p.state.lock(), State::Stopped(..)) { Err::<(), _>(EAGAIN) } else { Ok(()) });
            continue;
        }
        if !signal::deliver(t, f) {
            break;
        }
    }
    t.call.store(u64::MAX, Ordering::Relaxed);
    f.error = 0;
    f.cs = USER_CS64 as u64;
    f.ss = USER_DS as u64;
    // IF on; no IOPL, NT, RF, VM.
    f.rflags = f.rflags & 0x24_0dd5 | 0x202;
    // A RIP that is not canonical would fault on the way out.
    if f.rip >= 1 << 47 {
        f.rip = 0;
    }
    // (trap_return: the bases of FS and GS.)
    f.ds = 1 << 32;
    f.es = 0;
    f.fs = t.fs_base.load(Ordering::Relaxed);
    f.gs = t.gs_base.load(Ordering::Relaxed);
    Some(false)
}

/// A thread's end, on that thread.
fn end_task(t: &Arc<Task>) {
    if t.gone.swap(true, Ordering::AcqRel) {
        return;
    }
    let at = t.clear_tid.load(Ordering::Relaxed);
    if at != 0 && t.proc.tasks.lock().len() > 1 {
        let key = {
            let mut mm = t.proc.mm.lock();
            let _ = mm.write(at, &0u32.to_le_bytes());
            mm.futex_key(at)
        };
        if let Ok(k) = key {
            futex::wake(k, 1, u32::MAX);
        }
    }
    t.proc.tasks.lock().retain(|x| !Arc::ptr_eq(x, t));
    t.proc.note.fire();
}

impl Proc {
    /// CPU time in ns.
    pub fn cpu_ns(&self) -> u64 {
        match self.os.upgrade() {
            Some(p) => crate::rtc::cycles_us(p.cpu.load(Ordering::Relaxed)) * 1000,
            None => self.cpu.load(Ordering::Relaxed),
        }
    }

    pub fn dead(&self) -> bool {
        matches!(*self.state.lock(), State::Zombie(_))
    }

    /// The process ends with this wait status (the first one counts).
    pub fn end(&self, status: i32) {
        self.status.lock().get_or_insert(status);
        if let Some(p) = self.os.upgrade() {
            p.exit(0, (status >> 8 & 0xff | status & 0x7f) as u32);
        }
    }

    /// End all threads but the caller's (execve).
    pub fn end_others(self: &Arc<Self>, me: &Arc<Task>) -> Res<()> {
        let others: Vec<Arc<Task>> = self.tasks.lock().iter().filter(|t| !Arc::ptr_eq(t, me)).cloned().collect();
        for t in &others {
            if let Some(th) = t.thread.get().and_then(|t| t.upgrade()) {
                sched::kill(&th);
            }
        }
        wait_on(&self.note, None, || if self.tasks.lock().len() > 1 { Err(EAGAIN) } else { Ok(()) })
    }

    /// Do something with the process's memory that can be done again from
    /// the start: that happens if a page has to be read from a disk.
    pub fn with_mm<R>(&self, mut f: impl FnMut(&mut mm::Mm) -> Res<R>) -> Res<R> {
        loop {
            let (h, index) = {
                let mut mm = self.mm.lock();
                match f(&mut mm) {
                    Err(AWAY) => mm.away.take().ok_or(EFAULT)?,
                    r => return r,
                }
            };
            h.fs.bring(h.ino, index).map_err(|_| EFAULT)?;
        }
    }

    pub fn read_u32(&self, at: u64) -> Res<u32> {
        let mut b = [0; 4];
        self.with_mm(|mm| mm.read(at, &mut b))?;
        Ok(u32::from_le_bytes(b))
    }

    pub fn read_u64(&self, at: u64) -> Res<u64> {
        let mut b = [0; 8];
        self.with_mm(|mm| mm.read(at, &mut b))?;
        Ok(u64::from_le_bytes(b))
    }

    pub fn read_vec(&self, at: u64, len: usize) -> Res<Vec<u8>> {
        let mut v = buffer(len)?;
        self.with_mm(|mm| mm.read(at, &mut v))?;
        Ok(v)
    }

    pub fn put(&self, at: u64, data: &[u8]) -> Res<()> {
        self.with_mm(|mm| mm.write(at, data))
    }

    /// A string of the program, without its zero.
    pub fn string(&self, at: u64, max: usize) -> Res<Vec<u8>> {
        let mut v = Vec::new();
        let mut at = at;
        loop {
            let mut b = [0u8; 256];
            let n = (4096 - at as usize % 4096).min(256);
            self.with_mm(|mm| mm.read(at, &mut b[..n]))?;
            if let Some(z) = b[..n].iter().position(|&c| c == 0) {
                v.extend_from_slice(&b[..z]);
                return if v.len() > max { Err(ENAMETOOLONG) } else { Ok(v) };
            }
            v.extend_from_slice(&b[..n]);
            if v.len() > max {
                return Err(ENAMETOOLONG);
            }
            at += n as u64;
        }
    }
}

/// A zeroed buffer, or ENOMEM.
pub fn buffer(len: usize) -> Res<Vec<u8>> {
    let mut v = Vec::new();
    v.try_reserve_exact(len).map_err(|_| ENOMEM)?;
    v.resize(len, 0);
    Ok(v)
}

/// What a new process has.
pub struct NewProc {
    pub pid: i32,
    pub ppid: i32,
    pub pgid: i32,
    pub sid: i32,
    pub files: Files,
    pub dirs: vfs::Dirs,
    pub cred: Cred,
    pub actions: [Action; 64],
    pub exe: Vec<u8>,
    pub comm: Vec<u8>,
    pub limits: [(u64, u64); 16],
    pub exit_signal: i32,
    pub outside: Option<Arc<ctl::Exec>>,
}

/// Make a process, with the memory of `parent` (fork) or none.
pub fn new_proc(c: &Arc<Container>, n: NewProc, parent: Option<&Arc<Proc>>) -> Res<Arc<Proc>> {
    let space = crate::vm::AddressSpace::bare().ok_or(ENOMEM)?;
    let mm = match parent {
        Some(p) => p.mm.lock().fork(&space).ok_or(ENOMEM)?,
        None => Mm::new(&space),
    };
    let name = shown_name(&n.exe);
    let os = process::foreign(space, &name, &String::from_utf8_lossy(&n.exe));
    let p = Arc::new(Proc {
        pid: n.pid,
        c: c.clone(),
        ppid: AtomicI32::new(n.ppid),
        pgid: AtomicI32::new(n.pgid),
        sid: AtomicI32::new(n.sid),
        os: Arc::downgrade(&os),
        mm: SpinLock::new(mm),
        files: SpinLock::new(n.files),
        dirs: SpinLock::new(n.dirs),
        cred: SpinLock::new(n.cred),
        sig: SpinLock::new(signal::Signals { actions: n.actions, pending: Vec::new() }),
        sig_note: Notify::new(),
        tasks: SpinLock::new(Vec::new()),
        note: Notify::new(),
        state: SpinLock::new(State::Running),
        status: SpinLock::new(None),
        execed: AtomicBool::new(false),
        exe: SpinLock::new(n.exe),
        comm: SpinLock::new(n.comm),
        limits: SpinLock::new(n.limits),
        started: mono_ns(),
        child_cpu: AtomicU64::new(0),
        cpu: AtomicU64::new(0),
        exit_signal: n.exit_signal,
        death_signal: AtomicI32::new(0),
        alarm: SpinLock::new(None),
        timers: SpinLock::new(BTreeMap::new()),
        outside: n.outside,
    });
    PROCS.lock().insert(os.pid, p.clone());
    c.procs.lock().insert(p.pid, p.clone());
    Ok(p)
}

/// A process without threads, given up.
pub fn drop_proc(p: &Arc<Proc>) {
    p.mm.lock().clear();
    p.mm.lock().root = 0;
    p.c.procs.lock().remove(&p.pid);
    if let Some(os) = p.os.upgrade() {
        PROCS.lock().remove(&os.pid);
        process::reap(os.pid);
    }
}

/// "postgres (Linux)" is what rs2's process lists show.
pub fn shown_name(exe: &[u8]) -> String {
    let n = exe.rsplit(|&b| b == b'/').next().unwrap_or(exe);
    String::from_utf8_lossy(n).into_owned()
}

/// A new thread of `p` that starts with `f`; the caller starts it with
/// [`sched::start`].
pub fn new_task(p: &Arc<Proc>, tid: i32, f: TrapFrame, from: Option<&Task>) -> Res<(Arc<Task>, Arc<Thread>)> {
    let os = p.os.upgrade().ok_or(ESRCH)?;
    let t = Arc::new(Task {
        tid,
        proc: p.clone(),
        thread: Once::new(),
        fs_base: AtomicU64::new(from.map_or(0, |x| x.fs_base.load(Ordering::Relaxed))),
        gs_base: AtomicU64::new(from.map_or(0, |x| x.gs_base.load(Ordering::Relaxed))),
        sig: SpinLock::new(signal::TaskSig { mask: from.map_or(0, |x| x.sig.lock().mask), ..Default::default() }),
        clear_tid: AtomicU64::new(0),
        call: AtomicU64::new(u64::MAX),
        comm: SpinLock::new(p.comm.lock().clone()),
        gone: AtomicBool::new(false),
    });
    let th = os.add_foreign_thread(f);
    th.linux.set(t.clone());
    t.thread.set(Arc::downgrade(&th));
    p.tasks.lock().push(t.clone());
    Ok((t, th))
}

/// The frame of a thread that starts at `rip`.
pub fn first_frame(rip: u64, rsp: u64) -> TrapFrame {
    TrapFrame { rip, rsp, cs: USER_CS64 as u64, ss: USER_DS as u64, rflags: 0x202, ds: 1 << 32, ..Default::default() }
}

/// All threads of the rs2 process are gone (on a kernel thread).
pub fn process_ended(os: &Arc<Process>) {
    let Some(p) = PROCS.lock().remove(&os.pid) else { return };
    p.tasks.lock().clear();
    p.cpu.store(p.cpu_ns(), Ordering::Relaxed);
    let files = core::mem::take(&mut *p.files.lock());
    drop(files);
    p.alarm.lock().take();
    let timers = core::mem::take(&mut *p.timers.lock());
    drop(timers);
    {
        let mut mm = p.mm.lock();
        mm.clear();
        mm.root = 0;
    }
    let status = p.status.lock().unwrap_or(0);
    let c = p.c.clone();
    // Its children have process 1 for a parent now.
    let mut to_tell = Vec::new();
    for q in c.all() {
        if q.ppid.load(Ordering::Relaxed) == p.pid {
            q.ppid.store(1, Ordering::Relaxed);
            let s = q.death_signal.load(Ordering::Relaxed);
            if s != 0 {
                signal::send(&q, Info::kernel(s), true);
            }
            if q.dead() {
                to_tell.push(q.clone());
            }
        }
    }
    *p.state.lock() = State::Zombie(status);
    p.note.fire();
    for q in to_tell {
        tell_parent(&q);
    }
    if let Some(x) = &p.outside {
        x.done(status);
    }
    tell_parent(&p);
    if p.pid == 1 {
        for q in c.all() {
            if q.pid != 1 && !q.dead() {
                q.end(9);
            }
        }
    }
    let alive = c.all().iter().any(|q| !q.dead());
    if !alive {
        volume::sync_all();
        let first = c.proc(1).map_or(status, |q| if let State::Zombie(s) = *q.state.lock() { s } else { 0 });
        c.stopped_at.store(real_ns(), Ordering::Relaxed);
        let procs = core::mem::take(&mut *c.procs.lock());
        drop(procs);
        restart::ended(&c, first);
        c.ended.lock().get_or_insert(first);
    }
    c.note.fire();
}

/// A process ended (or stopped): SIGCHLD and wake its parent; one nobody
/// collects goes at once.
pub fn tell_parent(p: &Arc<Proc>) {
    let c = &p.c;
    let parent = c.proc(p.ppid.load(Ordering::Relaxed)).filter(|q| !q.dead());
    let state = *p.state.lock();
    let State::Zombie(status) = state else {
        if let Some(q) = parent {
            let s = match state {
                State::Stopped(s, _) => s << 8 | 0x7f,
                _ => 0xffff,
            };
            signal::send(&q, Info::child(p, s), false);
            q.note.fire();
        }
        return;
    };
    let Some(q) = parent else {
        if p.pid != 1 {
            c.procs.lock().remove(&p.pid);
        }
        return;
    };
    let ignored = p.exit_signal == signal::SIGCHLD && q.sig.lock().actions[signal::SIGCHLD as usize - 1].no_zombies();
    if p.exit_signal != 0 {
        signal::send(&q, Info::child(p, status), false);
    }
    if ignored {
        c.procs.lock().remove(&p.pid);
    }
    q.note.fire();
}
