//! Signals: what is pending, what is done about it, and the frames that
//! handlers run on.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use linux_support::errno::*;

use super::mm::Fault;
use super::{sched, Proc, Res, State, Task, ERESTARTNOHAND, ERESTARTSYS};
use crate::arch::idt::TrapFrame;

pub const SIGILL: i32 = 4;
pub const SIGTRAP: i32 = 5;
pub const SIGBUS: i32 = 7;
pub const SIGFPE: i32 = 8;
pub const SIGKILL: i32 = 9;
pub const SIGSEGV: i32 = 11;
pub const SIGPIPE: i32 = 13;
pub const SIGALRM: i32 = 14;
pub const SIGCHLD: i32 = 17;
pub const SIGCONT: i32 = 18;
pub const SIGSTOP: i32 = 19;
pub const SIGTSTP: i32 = 20;
pub const SIGTTIN: i32 = 21;
pub const SIGTTOU: i32 = 22;
const SIGURG: i32 = 23;
pub const SIGWINCH: i32 = 28;

const SA_NOCLDSTOP: u64 = 1;
const SA_NOCLDWAIT: u64 = 2;
const SA_ONSTACK: u64 = 0x0800_0000;
const SA_RESTART: u64 = 0x1000_0000;
const SA_NODEFER: u64 = 0x4000_0000;
const SA_RESETHAND: u64 = 0x8000_0000;

pub const fn bit(sig: i32) -> u64 {
    1 << (sig - 1)
}
/// Neither blocked nor caught.
pub const ALWAYS: u64 = bit(SIGKILL) | bit(SIGSTOP);

#[derive(Clone, Copy, Default)]
pub struct Action {
    /// 0: the default, 1: ignored.
    pub handler: u64,
    pub flags: u64,
    pub restorer: u64,
    pub mask: u64,
}

impl Action {
    pub fn no_zombies(&self) -> bool {
        self.handler == 1 || self.flags & SA_NOCLDWAIT != 0
    }
}

#[derive(Clone, Copy, Default)]
pub struct Info {
    pub sig: i32,
    pub code: i32,
    pub pid: i32,
    pub uid: u32,
    /// Exit status of a child, or the value sent along.
    pub value: u64,
    pub addr: u64,
    /// CPU time of a child, in clock ticks.
    pub time: u64,
}

impl Info {
    pub fn kernel(sig: i32) -> Info {
        Info { sig, code: 0x80, ..Default::default() }
    }

    pub fn user(sig: i32, from: &Proc, code: i32) -> Info {
        Info { sig, code, pid: from.pid, uid: from.cred.lock().uid, ..Default::default() }
    }

    pub fn child(p: &Proc, status: i32) -> Info {
        // CLD_EXITED, KILLED, STOPPED, CONTINUED
        let (code, value) = match status {
            0xffff => (6, SIGCONT),
            s if s & 0x7f == 0x7f => (5, s >> 8),
            s if s & 0x7f != 0 => (2, s & 0x7f),
            s => (1, s >> 8 & 0xff),
        };
        Info { sig: SIGCHLD, code, pid: p.pid, uid: p.cred.lock().uid, value: value as u64, addr: 0, time: p.cpu_ns() / 10_000_000 }
    }

    /// siginfo_t.
    pub fn bytes(&self) -> [u8; 128] {
        let mut b = [0u8; 128];
        b[0..4].copy_from_slice(&self.sig.to_le_bytes());
        b[8..12].copy_from_slice(&self.code.to_le_bytes());
        if matches!(self.sig, SIGSEGV | SIGBUS | SIGILL | SIGFPE | SIGTRAP) && self.code > 0 {
            b[16..24].copy_from_slice(&self.addr.to_le_bytes());
            return b;
        }
        b[16..20].copy_from_slice(&self.pid.to_le_bytes());
        b[20..24].copy_from_slice(&self.uid.to_le_bytes());
        if self.sig == SIGCHLD {
            b[24..28].copy_from_slice(&(self.value as u32).to_le_bytes());
            b[32..40].copy_from_slice(&self.time.to_le_bytes());
        } else {
            b[24..32].copy_from_slice(&self.value.to_le_bytes());
        }
        b
    }

    pub fn parse(b: &[u8; 128]) -> Info {
        let i = |o: usize| i32::from_le_bytes(b[o..o + 4].try_into().unwrap());
        Info { sig: i(0), code: i(8), pid: i(16), uid: i(20) as u32, value: u64::from_le_bytes(b[24..32].try_into().unwrap()), ..Default::default() }
    }
}

/// A process's signals.
pub struct Signals {
    pub actions: [Action; 64],
    pub pending: Vec<Info>,
}

/// A thread's.
#[derive(Default)]
pub struct TaskSig {
    pub mask: u64,
    pub pending: Vec<Info>,
    /// The mask to go back to after a call that had one of its own
    /// (sigsuspend, ppoll).
    pub saved: Option<u64>,
    /// (address, flags, size); flags 2: none.
    pub alt: (u64, i32, u64),
}

fn default_ignored(sig: i32) -> bool {
    matches!(sig, SIGCHLD | SIGURG | SIGWINCH | SIGCONT)
}

fn stops(sig: i32) -> bool {
    matches!(sig, SIGSTOP | SIGTSTP | SIGTTIN | SIGTTOU)
}

fn push(q: &mut Vec<Info>, i: Info) {
    // Only real-time signals queue up.
    if i.sig >= 32 && q.len() < 1024 || !q.iter().any(|x| x.sig == i.sig) {
        q.push(i);
    }
}

fn nudge(t: &Task) {
    if let Some(th) = t.thread.get().and_then(|t| t.upgrade()) {
        th.interrupt();
        sched::wake(&th);
    }
}

/// Whether a signal does nothing in `p` as things are.
fn dropped(p: &Proc, sig: i32, outside: bool) -> bool {
    let a = p.sig.lock().actions[sig as usize - 1];
    match a.handler {
        1 => true,
        0 => default_ignored(sig) || p.pid == 1 && !outside && sig != SIGCONT,
        _ => false,
    }
}

/// Before a signal takes effect: SIGCONT and the stopping ones undo each
/// other.
fn prepare(p: &Arc<Proc>, sig: i32) {
    if sig == SIGCONT || sig == SIGKILL {
        p.sig.lock().pending.retain(|i| !stops(i.sig));
        let was = {
            let mut s = p.state.lock();
            let was = matches!(*s, State::Stopped(..));
            if was {
                *s = State::Continued;
            }
            was
        };
        if was {
            p.note.fire();
            if sig == SIGCONT {
                super::tell_parent(p);
            }
        }
    } else if stops(sig) {
        p.sig.lock().pending.retain(|i| i.sig != SIGCONT);
    }
}

/// Send a signal to a process. `outside`: not from the container (its
/// first process cannot be ended from inside).
pub fn send(p: &Arc<Proc>, i: Info, outside: bool) {
    if !(1..=64).contains(&i.sig) || p.dead() {
        return;
    }
    prepare(p, i.sig);
    if i.sig == SIGKILL {
        if p.pid != 1 || outside {
            p.end(SIGKILL);
        }
        return;
    }
    let tasks: Vec<Arc<Task>> = p.tasks.lock().clone();
    let free = tasks.iter().find(|t| t.sig.lock().mask & bit(i.sig) == 0);
    if free.is_some() && dropped(p, i.sig, outside) {
        return;
    }
    push(&mut p.sig.lock().pending, i);
    p.sig_note.fire();
    if let Some(t) = free {
        nudge(t);
    }
}

/// Send a signal to one thread.
pub fn send_task(t: &Arc<Task>, i: Info) {
    if i.sig == SIGKILL {
        return send(&t.proc, i, false);
    }
    prepare(&t.proc, i.sig);
    let open = t.sig.lock().mask & bit(i.sig) == 0;
    if open && dropped(&t.proc, i.sig, false) {
        return;
    }
    push(&mut t.sig.lock().pending, i);
    t.proc.sig_note.fire();
    if open {
        nudge(t);
    }
}

/// A signal for what the thread itself did: it cannot be put off.
fn force(t: &Arc<Task>, i: Info) {
    let blocked = t.sig.lock().mask & bit(i.sig) != 0;
    let h = t.proc.sig.lock().actions[i.sig as usize - 1].handler;
    if blocked || h <= 1 {
        if h != 1 || blocked {
            trace_end(t, &i);
        }
        t.proc.end(i.sig | 0x80);
        return;
    }
    // First of all.
    t.sig.lock().pending.insert(0, i);
}

fn trace_end(t: &Arc<Task>, i: &Info) {
    let comm = t.comm.lock().clone();
    crate::println!("linux: {} [{}] ends with signal {} (address {:#x})", alloc::string::String::from_utf8_lossy(&comm), t.tid, i.sig, i.addr);
}

/// An exception of a Linux program.
pub fn exception(t: &Arc<Task>, f: &mut TrapFrame) {
    let mut i = Info { addr: f.rip, code: 1, ..Default::default() };
    match f.vector {
        14 => {
            let addr = crate::arch::read_cr2();
            if addr < super::mm::TOP {
                let r = loop {
                    let mut mm = t.proc.mm.lock();
                    let r = mm.fault(addr, f.error & 2 != 0, f.error & 16 != 0);
                    let Some((h, index)) = mm.away.take().filter(|_| r == Err(Fault::Away)) else { break r };
                    drop(mm);
                    match h.fs.bring(h.ino, index) {
                        Ok(()) => {}
                        Err(ENOMEM) => break Err(Fault::NoMemory),
                        // (As Linux has it: SIGBUS.)
                        Err(_) => break Err(Fault::Beyond),
                    }
                };
                match r {
                    Ok(()) => return,
                    Err(Fault::NoMemory) => {
                        crate::println!("linux: out of memory, process {} ends", t.proc.pid);
                        t.proc.end(SIGKILL);
                        return;
                    }
                    Err(e) => (i.sig, i.code) = match e {
                        Fault::Denied => (SIGSEGV, 2),
                        Fault::Beyond => (SIGBUS, 2),
                        _ => (SIGSEGV, 1),
                    },
                }
            } else {
                i.sig = SIGSEGV;
            }
            i.addr = addr;
        }
        0 => i.sig = SIGFPE,
        16 | 19 => (i.sig, i.code) = (SIGFPE, 7),
        1 | 3 => {
            i.sig = SIGTRAP;
            f.rflags &= !0x100;
        }
        6 => (i.sig, i.code) = (SIGILL, 2),
        17 => i.sig = SIGBUS,
        _ => (i.sig, i.code, i.addr) = (SIGSEGV, 0x80, 0),
    }
    if super::TRACE.load(Ordering::Relaxed) != 0 {
        crate::println!("linux: [{}] exception {} error {:#x} at {:#x}, address {:#x}, rsp {:#x}", t.tid, f.vector, f.error, f.rip, i.addr, f.rsp);
    }
    force(t, i);
}

/// The next signal the thread is to act on, taken out of the queue.
fn next(t: &Arc<Task>, among: u64) -> Option<Info> {
    fn take(q: &mut Vec<Info>, among: u64) -> Option<Info> {
        let n = q.iter().enumerate().filter(|(_, i)| among & bit(i.sig) != 0).min_by_key(|(_, i)| (!matches!(i.sig, SIGSEGV | SIGBUS | SIGILL | SIGFPE | SIGTRAP), i.sig))?.0;
        Some(q.remove(n))
    }
    if let Some(i) = take(&mut t.sig.lock().pending, among) {
        return Some(i);
    }
    take(&mut t.proc.sig.lock().pending, among)
}

/// rt_sigtimedwait and signalfd: one of `set`.
pub fn take(t: &Arc<Task>, set: u64) -> Option<Info> {
    next(t, set)
}

/// The signals pending for the thread.
pub fn pending(t: &Task) -> u64 {
    let a = t.sig.lock().pending.iter().fold(0, |m, i| m | bit(i.sig));
    t.proc.sig.lock().pending.iter().fold(a, |m, i| m | bit(i.sig))
}

/// Start the interrupted system call again.
fn restart(t: &Task, f: &mut TrapFrame) {
    f.rax = t.call.swap(u64::MAX, Ordering::Relaxed);
    f.rip = f.rip.wrapping_sub(2);
}

/// Act on one pending signal; false if there is none (left).
pub fn deliver(t: &Arc<Task>, f: &mut TrapFrame) -> bool {
    let interrupted = t.call.load(Ordering::Relaxed) != u64::MAX && (f.rax == -(ERESTARTSYS as i64) as u64 || f.rax == -(ERESTARTNOHAND as i64) as u64);
    let mask = t.sig.lock().mask;
    let Some(i) = next(t, !mask) else {
        if interrupted {
            restart(t, f);
        }
        let mut s = t.sig.lock();
        let saved = s.saved.take();
        s.mask = saved.unwrap_or(s.mask);
        return saved.is_some();
    };
    let p = &t.proc;
    let a = {
        let mut s = p.sig.lock();
        let a = s.actions[i.sig as usize - 1];
        if a.handler > 1 && a.flags & SA_RESETHAND != 0 {
            s.actions[i.sig as usize - 1].handler = 0;
        }
        a
    };
    match a.handler {
        1 => return true,
        0 if default_ignored(i.sig) => return true,
        0 if stops(i.sig) => {
            *p.state.lock() = State::Stopped(i.sig, false);
            let parent = p.c.proc(p.ppid.load(Ordering::Relaxed));
            if let Some(q) = parent {
                let quiet = q.sig.lock().actions[SIGCHLD as usize - 1].flags & SA_NOCLDSTOP != 0;
                if quiet { q.note.fire() } else { super::tell_parent(p) }
            }
            // The other threads stop too.
            for x in p.tasks.lock().iter() {
                nudge(x);
            }
            return true;
        }
        0 => {
            let core = matches!(i.sig, 3 | 4 | 5 | 6 | 7 | 8 | 11 | 24 | 25 | 31);
            if core {
                trace_end(t, &i);
            }
            p.end(i.sig | if core { 0x80 } else { 0 });
            return true;
        }
        _ => {}
    }
    if interrupted {
        if a.flags & SA_RESTART != 0 && f.rax == -(ERESTARTSYS as i64) as u64 {
            restart(t, f);
        } else {
            f.rax = -(EINTR as i64) as u64;
        }
    }
    if frame(t, f, &i, &a).is_err() {
        crate::println!("linux: [{}] no stack for signal {}'s handler (rsp {:#x})", t.tid, i.sig, f.rsp);
        p.end(SIGSEGV | 0x80);
    }
    true
}

const FP: usize = core::mem::size_of::<crate::task::thread::ThreadFpu>();

/// Set the thread up to run a handler.
fn frame(t: &Arc<Task>, f: &mut TrapFrame, i: &Info, a: &Action) -> Res<()> {
    let (mask, alt) = {
        let mut s = t.sig.lock();
        let old = s.saved.take().unwrap_or(s.mask);
        s.mask |= a.mask & !ALWAYS;
        if a.flags & SA_NODEFER == 0 {
            s.mask |= bit(i.sig);
        }
        (old, s.alt)
    };
    let on_alt = alt.2 != 0 && f.rsp > alt.0 && f.rsp - alt.0 <= alt.2;
    let mut sp = if a.flags & SA_ONSTACK != 0 && alt.2 != 0 && !on_alt { alt.0 + alt.2 } else { f.rsp.wrapping_sub(128) };
    // The FPU registers, as XSAVE has them.
    let th = sched::current();
    let fpu = unsafe { &mut **th.fpu.get() };
    crate::arch::fpu_save(fpu);
    sp = (sp.wrapping_sub(FP as u64 + 8)) & !63;
    let fp_at = sp;
    let mut fp = [0u8; FP + 4];
    fp[..FP].copy_from_slice(unsafe { core::slice::from_raw_parts(fpu as *const _ as *const u8, FP) });
    if crate::arch::has_avx() {
        fp[464..468].copy_from_slice(&0x4650_5853u32.to_le_bytes());
        fp[468..472].copy_from_slice(&(FP as u32 + 4).to_le_bytes());
        fp[472..480].copy_from_slice(&7u64.to_le_bytes());
        fp[480..484].copy_from_slice(&(FP as u32).to_le_bytes());
        fp[FP..].copy_from_slice(&0x4650_5845u32.to_le_bytes());
    } else {
        fp[464..512].fill(0);
    }
    // Return address, ucontext (304 bytes), siginfo (128).
    sp = (sp - (304 + 128)) & !15;
    let info_at = sp + 304;
    let uc_at = sp;
    let mut u = [0u64; 38];
    u[0] = 6 | crate::arch::has_avx() as u64;
    u[2] = alt.0;
    u[3] = if alt.2 == 0 { 2 } else { on_alt as u64 };
    u[4] = alt.2;
    let regs = [f.r8, f.r9, f.r10, f.r11, f.r12, f.r13, f.r14, f.r15, f.rdi, f.rsi, f.rbp, f.rbx, f.rdx, f.rax, f.rcx, f.rsp, f.rip, f.rflags];
    u[5..23].copy_from_slice(&regs);
    u[23] = f.cs | f.ss << 48;
    u[24] = f.error;
    u[25] = if f.vector < 32 { f.vector } else { 0 };
    u[26] = mask;
    u[27] = i.addr;
    u[28] = fp_at;
    u[37] = mask;
    let mut b = [0u8; 8 + 304 + 128];
    b[..8].copy_from_slice(&a.restorer.to_le_bytes());
    for (d, v) in b[8..312].chunks_exact_mut(8).zip(u) {
        d.copy_from_slice(&v.to_le_bytes());
    }
    b[312..].copy_from_slice(&i.bytes());
    {
        t.proc.put(fp_at, &fp)?;
        t.proc.put(uc_at - 8, &b)?;
    }
    f.rsp = uc_at - 8;
    f.rip = a.handler;
    f.rdi = i.sig as u64;
    f.rsi = info_at;
    f.rdx = uc_at;
    f.rax = 0;
    f.rflags &= !0x1_0500;
    t.call.store(u64::MAX, Ordering::Relaxed);
    Ok(())
}

/// rt_sigreturn: back to what the handler interrupted.
pub fn sigreturn(t: &Arc<Task>, f: &mut TrapFrame) {
    if back(t, f).is_err() {
        crate::println!("linux: [{}] bad signal frame at {:#x}", t.tid, f.rsp);
        t.proc.end(SIGSEGV | 0x80);
    }
}

fn back(t: &Arc<Task>, f: &mut TrapFrame) -> Res<()> {
    // The handler's `ret` took the return address.
    let b = t.proc.read_vec(f.rsp, 304)?;
    let u = |i: usize| u64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().unwrap());
    let fp_at = u(28);
    if fp_at != 0 {
        let mut fp = t.proc.read_vec(fp_at, if crate::arch::has_avx() { FP } else { 512 })?;
        let th = sched::current();
        let fpu = unsafe { &mut **th.fpu.get() };
        // What XRSTOR would refuse: MXCSR's reserved bits, parts and a
        // format it does not know.
        let mxcsr = u32::from_le_bytes(fp[24..28].try_into().unwrap()) & 0xffbf;
        fp[24..28].copy_from_slice(&mxcsr.to_le_bytes());
        if fp.len() > 512 {
            let ok = fp[464..468] == 0x4650_5853u32.to_le_bytes();
            fp[512] = if ok { fp[512] & 7 } else { 3 };
            fp[513..576].fill(0);
        }
        unsafe { core::ptr::copy_nonoverlapping(fp.as_ptr(), fpu as *mut _ as *mut u8, fp.len()) };
        crate::arch::fpu_restore(fpu);
        th.fpu_cpu.store(0, Ordering::Relaxed);
    }
    {
        let mut s = t.sig.lock();
        s.mask = u(37) & !ALWAYS;
    }
    [f.r8, f.r9, f.r10, f.r11, f.r12, f.r13, f.r14, f.r15] = [u(5), u(6), u(7), u(8), u(9), u(10), u(11), u(12)];
    [f.rdi, f.rsi, f.rbp, f.rbx, f.rdx, f.rax, f.rcx, f.rsp, f.rip, f.rflags] = [u(13), u(14), u(15), u(16), u(17), u(18), u(19), u(20), u(21), u(22)];
    // (Its rax is the program's, not a result to look at.)
    t.call.store(u64::MAX, Ordering::Relaxed);
    Ok(())
}
