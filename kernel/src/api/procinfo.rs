//! What the Task Manager (userland/taskmgr) shows: Rs2QueryProcessInfo and
//! Rs2QueryThreadInfo (RS2API 30, 31), every process with its processor
//! time and memory, and a process's threads with theirs. OS/2's own calls
//! (DosQuerySysState) have neither.
//!
//! Processor time is counted in time-stamp counter cycles where a
//! processor leaves a thread and at each timer tick ([`charge`]), into the
//! thread and into its process, which keeps the time of ended threads.
//! Interrupts count to the thread they interrupt. All kernel threads are
//! one process here, number 0.
//!
//! Numbers are little-endian; times are microseconds, sizes KB.

use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

use super::{err, Ctx};
use crate::mm::{paging, phys};
use crate::task::process::{self, Process};
use crate::task::thread::{State, Thread};
use crate::vm::{Backing, PAGE};

/// Rs2QueryProcessInfo's header before the processors' busy times.
const HEADER: usize = 64;
const PROC_SIZE: usize = 336;
const PATH_AT: usize = 64;
const PATH_LEN: usize = 260;
const CMDLINE_AT: usize = PATH_AT + PATH_LEN;
const THREAD_SIZE: usize = 64;

const F_PM: u32 = 1;
const F_BACKGROUND: u32 = 2;
const F_WIN32: u32 = 4;
const F_64BIT: u32 = 8;
const F_16BIT: u32 = 16;

/// Address space looked through with its lock held (interrupts off).
const CHUNK: u64 = 16 << 20;

/// The kernel threads' processor time, in cycles.
static KERNEL: AtomicU64 = AtomicU64::new(0);

/// The time this processor spent since the last call was `t`'s: called on
/// a timer tick and before switching to another thread, interrupts off.
pub fn charge(cpu: &crate::smp::PerCpu, t: &Thread) {
    let now = crate::arch::rdtsc();
    // (The first call on a processor only starts the count.)
    let since = cpu.charged.swap(now, Ordering::Relaxed);
    if since == 0 || t.is_idle() {
        return;
    }
    let d = now.saturating_sub(since);
    t.cpu.fetch_add(d, Ordering::Relaxed);
    match &t.process_cpu {
        Some(p) => p.fetch_add(d, Ordering::Relaxed),
        None => KERNEL.fetch_add(d, Ordering::Relaxed),
    };
}

struct Rec(Vec<u8>);

impl Rec {
    fn new(size: usize) -> Rec {
        Rec(alloc::vec![0; size])
    }
    fn u32(&mut self, at: usize, v: u32) {
        self.0[at..at + 4].copy_from_slice(&v.to_le_bytes());
    }
    fn u64(&mut self, at: usize, v: u64) {
        self.0[at..at + 8].copy_from_slice(&v.to_le_bytes());
    }
    /// Text of at most `len` bytes with its NUL.
    fn text(&mut self, at: usize, len: usize, s: &str) {
        let b = super::os2_bytes(s);
        let n = b.len().min(len - 1);
        self.0[at..at + n].copy_from_slice(&b[..n]);
    }
}

fn kb(pages: u64) -> u32 {
    (pages * (PAGE as u64 / 1024)).min(u32::MAX as u64) as u32
}

/// Pages of a process's memory.
#[derive(Default)]
struct Memory {
    /// Committed in objects of its own.
    private: u64,
    /// Of those, in memory and in the swap file.
    resident: u64,
    swapped: u64,
    /// Mapped pages of shared memory and DLLs in memory.
    shared: u64,
}

fn memory(p: &Process) -> Memory {
    let mut m = Memory::default();
    // The ranges first, then their page tables a part at a time, so that
    // the lock is never held for long. What changes in between is counted
    // as it is then.
    let mut ranges: Vec<(u64, u64, bool)> = Vec::new();
    {
        let sp = p.space.lock();
        for r in sp.regions.values() {
            let private = match &r.backing {
                Backing::Private => {
                    m.private += r.committed() as u64;
                    true
                }
                Backing::Shared(s) if s.device => continue,
                Backing::Shared(_) => false,
            };
            ranges.push((r.base as u64, r.base as u64 + r.size as u64, private));
        }
        m.private += sp.committed64() / PAGE as u64;
        ranges.extend(sp.high64.values().map(|r| (r.base, r.end(), true)));
    }
    let mut i = 0;
    let mut at = 0;
    while i < ranges.len() {
        let sp = p.space.lock();
        let mut left = CHUNK;
        while i < ranges.len() && left > 0 {
            let (lo, hi, private) = ranges[i];
            let from = lo.max(at);
            let to = hi.min(from + left);
            let (present, swapped) = paging::count(sp.root, from, to);
            if private {
                m.resident += present;
                m.swapped += swapped;
            } else {
                m.shared += present;
            }
            // A page's worth of lock time for small objects too.
            left -= (to - from).max(64 << 10).min(left);
            if to == hi {
                i += 1;
                at = 0;
            } else {
                at = to;
            }
        }
    }
    m
}

/// A process's own memory, what of it is in RAM, and shared memory, in KB
/// (the thread report); None while its memory is being changed.
pub fn memory_kb(p: &Process) -> Option<(u32, u32, u32)> {
    drop(p.space.try_lock()?);
    let m = memory(p);
    Some((kb(m.private), kb(m.resident), kb(m.shared)))
}

fn live_threads(p: &Process) -> Vec<Arc<Thread>> {
    p.threads.lock().iter().filter(|t| t.state() != State::Dead).cloned().collect()
}

fn process_record(p: &Process) -> Rec {
    let mut r = Rec::new(PROC_SIZE);
    let threads = live_threads(p);
    let handles = p.handles.lock().iter().filter(|h| h.is_some()).count() as u32;
    let exe = p.exe();
    let mut flags = 0;
    if crate::display::is_pm(p.pid) {
        flags |= F_PM;
    }
    if p.detached.load(Ordering::Relaxed) || p.background.load(Ordering::Relaxed) {
        flags |= F_BACKGROUND;
    }
    if p.w32.load(Ordering::Relaxed) != 0 || p.w64.load(Ordering::Relaxed) != 0 {
        flags |= F_WIN32;
    }
    if exe.format.is64() {
        flags |= F_64BIT;
    }
    if exe.is16 {
        flags |= F_16BIT;
    }
    let m = memory(p);
    r.u32(0, p.pid);
    r.u32(4, p.ppid);
    r.u32(8, p.session.load(Ordering::Relaxed));
    r.u32(12, threads.len() as u32);
    r.u32(16, handles);
    r.u32(20, threads.iter().map(|t| t.priority()).max().unwrap_or(0));
    r.u32(24, flags);
    r.u32(28, exe.app_type as u32);
    r.u64(32, crate::rtc::cycles_us(p.cpu.load(Ordering::Relaxed)));
    r.u64(40, p.started);
    r.u32(48, kb(m.private));
    r.u32(52, kb(m.resident));
    r.u32(56, kb(m.shared));
    r.u32(60, kb(m.swapped));
    r.text(PATH_AT, PATH_LEN, &exe.path);
    r.u32(CMDLINE_AT, p.cmdline);
    r.u64(CMDLINE_AT + 4, p.started_utc);
    r
}

/// Rs2QueryProcessInfo(pBuf, cbBuf, pcbNeeded) (30): the system and every
/// process. The header is ULONGs: its own size (where the records start),
/// a record's size, the number of records, processors; then the time since
/// boot (64-bit); memory, free memory, the kernel's heap, the swap file and
/// what is used of it; the number of threads; reserved up to 64; then each
/// processor's busy time (64-bit). A record: process, parent, session,
/// threads, open handles, the highest thread's priority (class << 8 |
/// level), flags (1 PM, 2 detached or in the background, 4 Win32,
/// 8 64-bit, 16 16-bit), the module's application type; processor time and
/// the time it started (64-bit); committed private memory, how much of it
/// is in memory, shared memory in memory, private memory in the swap file;
/// the program's path (260 bytes); the address of its command line there
/// (Rs2W32ProcessMemory reads it); when it started, in milliseconds since
/// 1970 (UTC, 64-bit). ERROR_BUFFER_OVERFLOW when it does not fit.
pub fn query_processes(c: &mut Ctx) -> u32 {
    let mut recs: Vec<Rec> = Vec::new();
    let kernel = crate::task::kthread::all();
    let mut threads = kernel.len() as u32;
    let mut k = Rec::new(PROC_SIZE);
    k.u32(12, threads);
    k.u32(20, kernel.iter().map(|t| t.priority()).max().unwrap_or(0));
    k.u64(32, crate::rtc::cycles_us(KERNEL.load(Ordering::Relaxed)));
    let heap = (crate::mm::heap::used() / 1024) as u32;
    k.u32(48, heap);
    k.u32(52, heap);
    recs.push(k);
    for p in process::all() {
        if p.exit_info().is_some() {
            continue;
        }
        let r = process_record(&p);
        threads += u32::from_le_bytes([r.0[12], r.0[13], r.0[14], r.0[15]]);
        recs.push(r);
    }
    let ncpu = crate::smp::online_count() as usize;
    let head = HEADER + 8 * ncpu;
    let mut h = Rec::new(head);
    let swap = crate::swap::counters();
    h.u32(0, head as u32);
    h.u32(4, PROC_SIZE as u32);
    h.u32(8, recs.len() as u32);
    h.u32(12, ncpu as u32);
    h.u64(16, crate::rtc::mono_scaled(1_000_000));
    h.u32(24, kb(phys::total_frames()));
    h.u32(28, kb(phys::free_count()));
    h.u32(32, heap);
    h.u32(36, kb(swap[0] as u64));
    h.u32(40, kb(swap[1] as u64));
    h.u32(44, threads);
    for i in 0..ncpu {
        h.u64(HEADER + 8 * i, (super::perf::busy_time(i) as u128 * 1_000_000 / super::sysctl::TMR_FREQ as u128) as u64);
    }
    reply(c, 0, h, recs)
}

/// Rs2QueryThreadInfo(pid, pBuf, cbBuf, pcbNeeded) (31): the threads of a
/// process (0: the kernel's), 64 bytes each: ULONGs thread number, system
/// thread number, priority, state (0 ready, 1 running, 2 waiting,
/// 3 suspended, 5 not started); processor time (64-bit); a kernel thread's
/// name from byte 32.
pub fn query_threads(c: &mut Ctx) -> u32 {
    let pid = c.arg(0);
    let threads = if pid == 0 {
        crate::task::kthread::all()
    } else {
        match process::by_pid(pid) {
            Some(p) if p.exit_info().is_none() => live_threads(&p),
            _ => return err::INVALID_PROCID,
        }
    };
    let recs = threads
        .iter()
        .map(|t| {
            let mut r = Rec::new(THREAD_SIZE);
            r.u32(0, t.tid);
            r.u32(4, t.id);
            r.u32(8, t.priority());
            r.u32(12, t.state() as u32);
            r.u64(16, crate::rtc::cycles_us(t.cpu.load(Ordering::Relaxed)));
            r.text(32, 32, t.kname);
            r
        })
        .collect();
    reply(c, 1, Rec::new(0), recs)
}

/// The records into (pBuf, cbBuf, pcbNeeded), the arguments from `first`.
fn reply(c: &mut Ctx, first: usize, head: Rec, recs: Vec<Rec>) -> u32 {
    let (buf, cb, needed) = (c.arg(first), c.arg(first + 1), c.arg(first + 2));
    let mut out = head.0;
    for r in recs {
        out.extend_from_slice(&r.0);
    }
    if needed != 0 && !c.write_u32(needed, out.len() as u32) {
        return err::INVALID_ADDRESS;
    }
    if out.len() > cb as usize {
        return err::BUFFER_OVERFLOW;
    }
    if c.write(buf, &out) { 0 } else { err::INVALID_ADDRESS }
}
