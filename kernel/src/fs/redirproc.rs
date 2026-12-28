//! The SMB client in a process of its own (docs/LAN.md): unless `process =
//! no` stands in IBMLAN.INI, the redirector does not read servers' messages
//! itself.
//! `C:\RS2\SMBHOST.EXE` has the sessions, and the redirector (redir.rs) asks
//! it for everything through `smb::remote`. A message that crashes the
//! client ends that process, not the system: the redirector sees a lost
//! session, connects again, and that starts the process again.
//!
//! * The connections stay here. The process has no socket: it asks for the
//!   bytes of its sessions ([`recv`], [`send`]). So the kernel knows whether
//!   a process that does not answer waits for a server or hangs.
//! * [`Desk`]: requests wait there until one of the process's threads
//!   fetches them ([`serve`]), for each session one at a time.
//! * Nothing it says is trusted: `smb::remote` checks the answers, here
//!   their size is.

use alloc::collections::{BTreeMap, VecDeque};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use alloc::boxed::Box;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use smb::remote::{op, ord, Link};

use super::redir::{KEnv, Tcp, OWNER};
use crate::api::{err, Ctx, Handler};
use crate::irq::uptime_ms;
use crate::net::socket;
use crate::sync::{Mutex, SpinLock};
use crate::task::process::Process;
use crate::task::{sched, WaitQueue};

const HOST_PATH: &str = "C:\\RS2\\SMBHOST.EXE";
/// A process that neither answers nor waits for a server for this long
/// hangs.
const HANG_MS: u64 = 20_000;
/// The same under test (`rs2smbtest`), and [`ENDS_MS`]'s.
const TEST_MS: u64 = 5_000;
/// After this many ends within [`ENDS_MS`] it is not started for a while.
const ENDS_MAX: usize = 5;
const ENDS_MS: u64 = 60_000;
/// Bytes moved at once between a connection and the process.
const PIECE: usize = 256 << 10;
/// Most bytes one call of the process receives (a message has 16 MB).
const MOST: usize = 16 << 20;

const EINTR: u32 = 4;
const ERROR_INTERRUPT: u32 = 95;

/// A session's connection.
struct Wire {
    sock: u32,
    open: AtomicBool,
    /// Threads of the process that wait in it, and when the last came back.
    busy: AtomicU32,
    last: AtomicU64,
    /// What it receives and sends goes through these.
    inb: SpinLock<Vec<u8>>,
    outb: SpinLock<Vec<u8>>,
}

impl Wire {
    fn close(&self) {
        if self.open.swap(false, Ordering::SeqCst) {
            let _ = socket::close(OWNER, self.sock);
        }
    }

    /// A transfer: the process is not hanging meanwhile.
    fn transfer<R>(&self, f: impl FnOnce(u32) -> Result<R, u32>) -> Result<R, u32> {
        if !self.open.load(Ordering::SeqCst) {
            return Err(socket::ENOTSOCK);
        }
        self.busy.fetch_add(1, Ordering::SeqCst);
        let r = f(self.sock);
        self.last.store(uptime_ms(), Ordering::SeqCst);
        self.busy.fetch_sub(1, Ordering::SeqCst);
        r
    }
}

struct Call {
    id: u64,
    session: u64,
    op: u32,
    input: Vec<u8>,
    most: usize,
    since: u64,
    /// `Some(None)`: the process has ended, or its answer was no good.
    done: SpinLock<Option<Option<Vec<u8>>>>,
    wait: WaitQueue,
}

impl Call {
    fn finish(&self, a: Option<Vec<u8>>) {
        *self.done.lock() = Some(a);
        self.wait.wake_all();
    }
}

#[derive(Default)]
struct Desk {
    queued: VecDeque<Arc<Call>>,
    running: Vec<Arc<Call>>,
    /// The process has ended.
    closed: bool,
}

/// One SMBHOST.EXE, from its start to its end.
struct Host {
    pid: u32,
    desk: SpinLock<Desk>,
    work: WaitQueue,
    wires: SpinLock<BTreeMap<u64, Arc<Wire>>>,
    /// Ended because the requester stops.
    dismissed: AtomicBool,
}

static HOST: SpinLock<Option<Arc<Host>>> = SpinLock::new(None);
/// Held while one is started: it may call, or end, before it is in [`HOST`].
static STARTING: Mutex<()> = Mutex::new(());
/// When the last ones ended (uptime).
static ENDS: SpinLock<Vec<u64>> = SpinLock::new(Vec::new());
static NEXT: AtomicU64 = AtomicU64::new(1);

/// `rs2smbtest`: the process ends when certain names are asked for, and
/// nothing takes as long (tools/scripts/lanproc.sh).
fn test() -> bool {
    crate::boot_info().cmdline().split_whitespace().any(|w| w == "rs2smbtest")
}

fn hang_ms() -> u64 {
    if test() { TEST_MS } else { HANG_MS }
}

fn ends_ms() -> u64 {
    if test() { TEST_MS } else { ENDS_MS }
}

fn current() -> Option<Arc<Host>> {
    HOST.lock().clone()
}

/// The process, started if there is none.
fn host() -> Option<Arc<Host>> {
    let _one = STARTING.lock();
    if let Some(h) = current() {
        return Some(h);
    }
    {
        let mut e = ENDS.lock();
        let now = uptime_ms();
        e.retain(|t| now - t < ends_ms());
        if e.len() >= ENDS_MAX {
            return None;
        }
    }
    let p = crate::task::process::exec(crate::task::process::ExecParams {
        path: HOST_PATH,
        program: "SMBHOST.EXE",
        args: if test() { "/TEST" } else { "" },
        env: crate::boot::env(),
        parent: None,
        handles: Vec::new(),
        detached: true,
        session: 1,
        traced: false,
    });
    let p = match p {
        Ok(p) => p,
        Err(e) => {
            crate::println!("requester: cannot start {HOST_PATH}: error {e}");
            return None;
        }
    };
    // It may never need the swap file, which reading a network drive for a
    // page could wait for.
    p.space.lock().pinned = true;
    p.background.store(true, Ordering::Relaxed);
    crate::println!("requester: the SMB client runs in process {}", p.pid);
    let h = Arc::new(Host {
        pid: p.pid,
        desk: SpinLock::new(Desk::default()),
        work: WaitQueue::new(),
        wires: SpinLock::new(BTreeMap::new()),
        dismissed: AtomicBool::new(false),
    });
    *HOST.lock() = Some(h.clone());
    Some(h)
}

impl Host {
    fn end(&self, why: &str) {
        if !why.is_empty() {
            crate::println!("requester: SMBHOST.EXE: {why}; it is ended");
        }
        if let Some(p) = crate::task::process::by_pid(self.pid) {
            p.exit(3, 0); // TC_KILLPROCESS
        }
    }

    fn put(&self, session: u64, op: u32, input: Vec<u8>, most: usize) -> Option<Arc<Call>> {
        let call = Arc::new(Call {
            id: NEXT.fetch_add(1, Ordering::Relaxed),
            session,
            op,
            input,
            most,
            since: uptime_ms(),
            done: SpinLock::new(None),
            wait: WaitQueue::new(),
        });
        {
            let mut d = self.desk.lock();
            if d.closed {
                return None;
            }
            d.queued.push_back(call.clone());
        }
        self.work.wake_one();
        Some(call)
    }

    /// Since when nothing has happened with a call; `None` while the process
    /// waits for the server.
    fn quiet_since(&self, call: &Call) -> Option<u64> {
        let w = self.wires.lock().get(&call.session).cloned();
        match w {
            Some(w) if w.busy.load(Ordering::SeqCst) != 0 => None,
            Some(w) => Some(w.last.load(Ordering::SeqCst).max(call.since)),
            None => Some(call.since),
        }
    }

    fn hangs(&self, call: &Call) -> bool {
        self.quiet_since(call).is_some_and(|t| uptime_ms().saturating_sub(t) > hang_ms())
    }

    /// Ask for `op` and wait for the answer.
    fn ask(&self, session: u64, op: u32, input: Vec<u8>, most: usize) -> smb::Result<Vec<u8>> {
        // One that hangs with a call nobody waits for any more (Ctrl+C).
        let running = self.desk.lock().running.clone();
        if running.iter().any(|c| self.hangs(c)) {
            self.end("an earlier request was never answered");
            return Err(smb::Error::Closed);
        }
        let call = self.put(session, op, input, most).ok_or(smb::Error::Closed)?;
        loop {
            let second = crate::irq::ticks() + crate::irq::HZ;
            if call.wait.wait_until(Some(second), || call.done.lock().is_some()) {
                return call.done.lock().take().flatten().ok_or(smb::Error::Closed);
            }
            let me = sched::current();
            if me.exit_requested() || me.interrupted() {
                // As with a session of the kernel's: it is given up. (What
                // was not fetched never is; an answer is dropped.)
                self.desk.lock().queued.retain(|c| !Arc::ptr_eq(c, &call));
                return Err(smb::Error::Io(EINTR));
            }
            if self.hangs(&call) {
                self.end(&alloc::format!("no answer to request {op}"));
                return Err(smb::Error::Closed);
            }
        }
    }
}

/// The way to a session's end in the process.
struct Way {
    host: Arc<Host>,
    session: u64,
    wire: Arc<Wire>,
}

impl Link for Way {
    fn ask(&mut self, op: u32, input: Vec<u8>, most: usize) -> smb::Result<Vec<u8>> {
        self.host.ask(self.session, op, input, most)
    }

    fn pending(&mut self) -> bool {
        // (A closed one too: asking then says so.)
        !self.wire.open.load(Ordering::SeqCst) || socket::select(OWNER, &mut [self.wire.sock], 1, 0, 0).is_ok_and(|n| n > 0)
    }
}

impl Drop for Way {
    fn drop(&mut self) {
        self.wire.close();
        self.host.wires.lock().remove(&self.session);
        // Nobody waits for this one.
        self.host.put(self.session, op::CLOSED, Vec::new(), 0);
    }
}

/// `smb::connect` over `t`, in the process.
pub fn connect(t: Tcp, o: &smb::Options) -> smb::Result<Box<dyn smb::Session>> {
    let host = host().ok_or(smb::Error::Closed)?;
    let session = NEXT.fetch_add(1, Ordering::Relaxed);
    let wire = Arc::new(Wire { sock: t.take(), open: AtomicBool::new(true), busy: AtomicU32::new(0), last: AtomicU64::new(0), inb: SpinLock::new(Vec::new()), outb: SpinLock::new(Vec::new()) });
    host.wires.lock().insert(session, wire.clone());
    smb::remote::connect(Box::new(Way { host, session, wire }), o)
}

/// Have the process read a datagram (`smb::remote::asks`).
pub fn datagram(op: u32, input: &[u8], most: usize) -> Option<Vec<u8>> {
    host()?.ask(0, op, input.to_vec(), most).ok()
}

/// The requester stops: so does the process.
pub fn dismiss() {
    let _one = STARTING.lock();
    if let Some(h) = current() {
        h.dismissed.store(true, Ordering::SeqCst);
        h.end("");
    }
}

/// A process ended (task::process).
pub fn process_ended(p: &Arc<Process>) {
    if p.exe().name.to_ascii_uppercase().starts_with("SMBHOST") {
        // It may have ended before `host` had it.
        drop(STARTING.lock());
    }
    let Some(h) = current().filter(|h| h.pid == p.pid) else { return };
    *HOST.lock() = None;
    if !h.dismissed.load(Ordering::SeqCst) {
        let n = {
            let (mut e, now) = (ENDS.lock(), uptime_ms());
            e.retain(|t| now - t < ends_ms());
            e.push(now);
            e.len()
        };
        crate::println!(
            "requester: SMBHOST.EXE (process {}) ended; {}",
            p.pid,
            if n >= ENDS_MAX { "too often: network drives do not work for a minute" } else { "it is started again when it is needed" }
        );
    }
    let left: Vec<Arc<Call>> = {
        let mut d = h.desk.lock();
        d.closed = true;
        let mut v: Vec<_> = d.queued.drain(..).collect();
        v.append(&mut d.running);
        v
    };
    left.iter().for_each(|c| c.finish(None));
    // (The servers are to know at once: files are open there.)
    let wires = core::mem::take(&mut *h.wires.lock());
    wires.values().for_each(|w| w.close());
}

/// The process faulted at `rip`. False: it is not ours.
pub fn crashed(p: &Process, rip: u64, what: &str) -> bool {
    let ours = current().is_some_and(|h| h.pid == p.pid);
    if ours {
        crate::println!("requester: SMBHOST.EXE: {what} at {rip:#x}");
    }
    ours
}

// ---------------------------------------------------------------------
// RS2API 850-855: what SMBHOST calls.

pub fn api(ordinal: u16) -> Option<Handler> {
    Some(match ordinal {
        ord::SERVE => serve,
        ord::RECV => recv,
        ord::SEND => send,
        ord::PENDING => pending,
        ord::ENV => env,
        ord::PANIC => panicked,
        _ => return None,
    })
}

fn caller(c: &Ctx) -> Option<Arc<Host>> {
    let ours = |h: &Arc<Host>| c.is64 && h.pid == c.process.pid;
    if let Some(h) = current().filter(ours) {
        return Some(h);
    }
    if !c.process.exe().name.to_ascii_uppercase().starts_with("SMBHOST") {
        return None;
    }
    drop(STARTING.lock());
    current().filter(ours)
}

fn serve(c: &mut Ctx) -> u32 {
    let Some(h) = caller(c) else { return err::ACCESS_DENIED };
    let (id, data, len, req, buf, cap) = (c.arg64(0), c.uptr(1), c.arg64(2), c.uptr(3), c.uptr(4), c.arg64(5));
    if id != 0 {
        let call = {
            let mut d = h.desk.lock();
            d.running.iter().position(|x| x.id == id).map(|i| d.running.swap_remove(i))
        };
        let Some(call) = call else { return err::INVALID_PARAMETER };
        // The session's next request may run now.
        h.work.wake_all();
        let a = if len > call.most as u64 { None } else if len == 0 { Some(Vec::new()) } else { c.uread_vec(data, len as u32) };
        if a.is_none() && call.op != op::CLOSED {
            crate::println!("requester: SMBHOST.EXE: a bad answer to request {}", call.op);
        }
        call.finish(a);
    }
    let mut next: Option<(Arc<Call>, bool)> = None;
    h.work.wait_until(None, || {
        let mut d = h.desk.lock();
        let free = |d: &Desk, s: u64| s == 0 || !d.running.iter().any(|r| r.session == s);
        let Some(i) = (0..d.queued.len()).find(|&i| free(&d, d.queued[i].session)) else { return false };
        let fits = d.queued[i].input.len() as u64 <= cap;
        let call = if fits { d.queued.remove(i).unwrap() } else { d.queued[i].clone() };
        if fits {
            d.running.push(call.clone());
        }
        next = Some((call, fits));
        true
    });
    let Some((call, fits)) = next else { return ERROR_INTERRUPT };
    let words = [call.id, call.session, call.op as u64, call.input.len() as u64];
    let told = c.uwrite(req, &words.map(u64::to_le_bytes).concat());
    if !fits {
        // Whoever else waits is to look too: this thread may be a while.
        h.work.wake_one();
        return if told { ord::MORE_DATA } else { err::INVALID_ADDRESS };
    }
    if !told || (!call.input.is_empty() && !c.uwrite(buf, &call.input)) {
        h.desk.lock().running.retain(|x| !Arc::ptr_eq(x, &call));
        call.finish(None);
        return err::INVALID_ADDRESS;
    }
    0
}

/// The caller's session number `arg64(0)`.
fn wire(c: &Ctx) -> Option<Arc<Wire>> {
    let w = caller(c)?.wires.lock().get(&c.arg64(0)).cloned();
    w
}

fn recv(c: &mut Ctx) -> u32 {
    let Some(w) = wire(c) else { return socket::ENOTSOCK };
    let (buf, cap, got, all) = (c.uptr(1), c.arg64(2).min(MOST as u64) as usize, c.uptr(3), c.arg(4) != 0);
    // (Another thread that takes it meanwhile finds none, and makes one.)
    let mut b = core::mem::take(&mut *w.inb.lock());
    let r = receive(c, &w, &mut b, buf, cap, all);
    *w.inb.lock() = b;
    match r {
        Ok(n) if c.uwrite_u32(got, n as u32) => 0,
        Ok(_) => err::INVALID_ADDRESS,
        Err(e) => e,
    }
}

fn receive(c: &Ctx, w: &Wire, b: &mut Vec<u8>, to: u64, cap: usize, all: bool) -> Result<usize, u32> {
    let mut done = 0;
    while done < cap {
        let want = (cap - done).min(PIECE);
        if b.len() < want {
            b.resize(want, 0);
        }
        let n = w.transfer(|s| socket::recv_into(OWNER, s, &mut b[..want]))?;
        if n != 0 && !c.uwrite(to.wrapping_add(done as u64), &b[..n]) {
            return Err(err::INVALID_ADDRESS);
        }
        done += n;
        if n == 0 || !all {
            break;
        }
    }
    Ok(done)
}

fn send(c: &mut Ctx) -> u32 {
    let Some(w) = wire(c) else { return socket::ENOTSOCK };
    let mut b = core::mem::take(&mut *w.outb.lock());
    let r = transmit(c, &w, &mut b, [(c.uptr(1), c.arg64(2)), (c.uptr(3), c.arg64(4))]);
    *w.outb.lock() = b;
    r.err().unwrap_or(0)
}

fn transmit(c: &Ctx, w: &Wire, b: &mut Vec<u8>, mut parts: [(u64, u64); 2]) -> Result<(), u32> {
    loop {
        // As much of both as there is room for: a message's header does not
        // go in a packet of its own.
        let mut n = 0;
        for (at, left) in &mut parts {
            let k = (*left).min((PIECE - n) as u64) as usize;
            if k == 0 {
                continue;
            }
            if b.len() < n + k {
                b.resize(n + k, 0);
            }
            if !c.uread(*at, &mut b[n..n + k]) {
                return Err(err::INVALID_ADDRESS);
            }
            (*at, *left, n) = (*at + k as u64, *left - k as u64, n + k);
        }
        if n == 0 {
            return Ok(());
        }
        let mut done = 0;
        while done < n {
            match w.transfer(|s| socket::send(OWNER, s, &b[done..n], 0, None))? {
                0 => return Err(EINTR),
                k => done += k,
            }
        }
    }
}

fn pending(c: &mut Ctx) -> u32 {
    wire(c).is_some_and(|w| w.open.load(Ordering::SeqCst) && socket::select(OWNER, &mut [w.sock], 1, 0, 0).is_ok_and(|n| n > 0)) as u32
}

fn env(c: &mut Ctx) -> u32 {
    if caller(c).is_none() {
        return err::ACCESS_DENIED;
    }
    let mut b = [0u8; 8 + ord::RANDOM];
    b[..8].copy_from_slice(&smb::Env::now(&KEnv).to_le_bytes());
    smb::Env::random(&KEnv, &mut b[8..]);
    if c.uwrite(c.uptr(0), &b) { 0 } else { err::INVALID_ADDRESS }
}

fn panicked(c: &mut Ctx) -> u32 {
    let Some(h) = caller(c) else { return err::ACCESS_DENIED };
    let t = c.uread_vec(c.uptr(0), c.arg(1).min(4096)).unwrap_or_default();
    h.end(&String::from_utf8_lossy(&t).replace('\n', " "));
    0
}
