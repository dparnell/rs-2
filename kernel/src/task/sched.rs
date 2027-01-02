//! Thread scheduling and context switching.
//!
//! Non-preemptive kernel: a thread is only switched out when it blocks or
//! when it is about to return to user mode with its time slice used up.
//! Every CPU runs the same scheduler over shared run queues; each has its
//! own current and idle thread (smp.rs). A thread is marked `on_cpu` from
//! the moment a CPU picks it until that CPU has finished switching away
//! from it, so it is never resumed on two CPUs, or on one while another is
//! still on its stack.
//!
//! OS/2 priorities are a class (idle, regular, time-critical, foreground
//! server) plus a level 0-31; threads run strictly by priority, round robin
//! within one priority. With PRIORITY=DYNAMIC (the default) a regular-class
//! thread that has been ready for MAXWAIT seconds without running is
//! boosted for one turn to time-critical level 0, above the regular and
//! foreground-server classes, so it cannot starve forever.

use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::arch::global_asm;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use super::thread::{State, Thread};
use crate::arch::{self, gdt};
use crate::irq;
use crate::smp;
use crate::sync::SpinLock;

/// Ticks per time slice (CONFIG.SYS TIMESLICE=).
static SLICE: AtomicU64 = AtomicU64::new(32);
/// Starvation boost enabled (PRIORITY=DYNAMIC) and its delay in ticks
/// (MAXWAIT=, seconds).
static DYNAMIC: AtomicBool = AtomicBool::new(true);
static MAXWAIT: AtomicU64 = AtomicU64::new(3 * irq::HZ);

/// Run queues: 4 classes x 32 levels, index 0 = lowest.
const QUEUES: usize = 128;
/// Where a starvation-boosted thread runs: time-critical, level 0.
const BOOST_QUEUE: usize = 3 * 32;

struct Sched {
    /// Ready threads by effective priority (index 0 = lowest).
    ready: [VecDeque<Arc<Thread>>; QUEUES],
    /// Bit n: queue n may have threads (set for every one that has).
    bits: u128,
    sleepers: Vec<Arc<Thread>>,
    /// Threads that exited; freed once no CPU is on their stack.
    dead: Vec<Arc<Thread>>,
}

static SCHED: SpinLock<Sched> = SpinLock::new(Sched {
    ready: [const { VecDeque::new() }; QUEUES],
    bits: 0,
    sleepers: Vec::new(),
    dead: Vec::new(),
});

impl Sched {
    /// The first thread of the highest queue that has one.
    fn pop(&mut self) -> Option<Arc<Thread>> {
        while self.bits != 0 {
            let i = 127 - self.bits.leading_zeros() as usize;
            if let Some(t) = self.ready[i].pop_front() {
                return Some(t);
            }
            self.bits &= !(1 << i);
        }
        None
    }
}

/// No sleeper is due before this tick (it may be earlier than the first
/// one's: the scan then finds nothing and corrects it). Changed under the
/// scheduler lock.
static NEXT_DUE: AtomicU64 = AtomicU64::new(u64::MAX);

static LOCK_WARNED: AtomicBool = AtomicBool::new(false);
/// Bumped whenever a thread is queued (or left queued for another try):
/// an idle CPU looks at the run queues only when it changed.
static READY_GEN: AtomicU64 = AtomicU64::new(0);

global_asm!(
    r#"
.global switch_stacks
// switch_stacks(save: *mut u64 [rdi], next: u64 [rsi])
switch_stacks:
    push rbp
    push rbx
    push r12
    push r13
    push r14
    push r15
    mov [rdi], rsp
    mov rsp, rsi
    pop r15
    pop r14
    pop r13
    pop r12
    pop rbx
    pop rbp
    ret

.global thread_trampoline
// First switch into a new thread lands here with rsp at its TrapFrame.
thread_trampoline:
    call {finish}
    // A debuggee's new thread may be held before its first instruction.
    mov rdi, rsp
    call {first}
    jmp trap_return
"#,
    finish = sym finish_switch,
    first = sym crate::api::debug::first_user_return,
);

unsafe extern "C" {
    fn switch_stacks(save: *mut u64, next: u64);
    pub fn thread_trampoline();
}

/// Turn the boot context into CPU 0's idle thread.
pub fn init() {
    let idle = Thread::new_idle();
    let c = smp::this();
    *c.idle() = Some(idle.clone());
    *c.current() = Some(idle);
}

/// The thread running on this CPU.
pub fn current() -> Arc<Thread> {
    current_opt().expect("no current thread")
}

pub fn current_opt() -> Option<Arc<Thread>> {
    let was = arch::interrupts_enabled();
    arch::disable_interrupts();
    let t = smp::this().current().clone();
    if was {
        arch::enable_interrupts();
    }
    t
}

fn class_index(t: &Thread) -> usize {
    // Classes: 1 idle, 2 regular, 3 time critical, 4 foreground server.
    match t.priority_class() {
        1 => 0,
        3 => 3,
        4 => 2,
        _ => 1,
    }
}

/// Run queue of a thread: class and level, or the boost queue.
fn queue_index(t: &Thread) -> usize {
    if t.boosted.load(Ordering::Relaxed) {
        return BOOST_QUEUE;
    }
    class_index(t) * 32 + (t.priority() & 0xff).min(31) as usize
}

/// Scheduler settings from CONFIG.SYS: PRIORITY=, MAXWAIT=, TIMESLICE=.
pub fn configure(dynamic: bool, maxwait_s: u32, slice_ms: u32) {
    DYNAMIC.store(dynamic, Ordering::Relaxed);
    MAXWAIT.store(maxwait_s.clamp(1, 255) as u64 * irq::HZ, Ordering::Relaxed);
    SLICE.store((slice_ms.max(1) as u64 * irq::HZ / 1000).max(1), Ordering::Relaxed);
}

fn slice() -> u64 {
    SLICE.load(Ordering::Relaxed)
}

/// Put a ready thread on its queue.
fn enqueue(s: &mut Sched, t: &Arc<Thread>) -> usize {
    let i = queue_index(t);
    t.ready_since.store(irq::ticks(), Ordering::Relaxed);
    s.ready[i].push_back(t.clone());
    s.bits |= 1 << i;
    READY_GEN.fetch_add(1, Ordering::Release);
    i
}

/// An idle CPU nobody has given a thread yet, for one that last ran on CPU
/// `last`: of a core with nothing else to do, a big one before a small one;
/// then the other half of a busy core. Among equals `last` (its caches and
/// its clock are warm), then the CPU this runs on (awake already).
fn idle_cpu(last: usize) -> Option<&'static smp::PerCpu> {
    let (mut free, mut busy) = (0u64, 0u64);
    for c in smp::online() {
        if c.cur_class.load(Ordering::SeqCst) == smp::IDLE_CLASS && !c.need_resched.load(Ordering::SeqCst) {
            free |= c.bit();
        } else {
            busy |= c.bit();
        }
    }
    if free == 0 {
        return None;
    }
    let (mut big, mut small) = (0u64, 0u64);
    for c in smp::online().filter(|c| free & c.bit() != 0) {
        if c.siblings.load(Ordering::Relaxed) & busy == 0 {
            *if c.small.load(Ordering::Relaxed) { &mut small } else { &mut big } |= c.bit();
        }
    }
    let best = [big, small, free].into_iter().find(|&m| m != 0)?;
    let me = smp::this().index();
    let i = [last, me].into_iter().find(|&i| i < smp::MAX_CPUS && best >> i & 1 != 0).unwrap_or(best.trailing_zeros() as usize);
    Some(smp::cpu(i))
}

/// Make another CPU (or this one) run a thread that became ready on queue
/// `i` and last ran on CPU `last`: an idle CPU takes it, else one running
/// something lower.
///
/// Each thread gets a CPU of its own: `need_resched` of an idle CPU says
/// that it has been given one. Several woken at once all went to the first
/// idle CPU before, which ran one of them, while the others waited for a
/// tick of a CPU that still had one (an idle CPU looks at the queues only
/// when it wakes up).
fn preempt_for(i: usize, last: usize) {
    while let Some(c) = idle_cpu(last) {
        if c.need_resched.swap(true, Ordering::SeqCst) {
            continue;
        }
        // (It may have found itself a thread meanwhile; being asked to look
        // again then does no harm.)
        if c.cur_class.load(Ordering::SeqCst) == smp::IDLE_CLASS {
            smp::kick(c);
            return;
        }
    }
    // The CPU running the lowest-priority thread, if lower than `i`.
    let lowest = smp::online().min_by_key(|c| c.cur_class.load(Ordering::Relaxed));
    if let Some(c) = lowest {
        if (c.cur_class.load(Ordering::Relaxed) as usize) < i {
            c.need_resched.store(true, Ordering::Relaxed);
            smp::kick(c);
        }
    }
}

/// A thread's priority changed (DosSetPriority): move it if it is queued.
pub fn reprioritize(t: &Arc<Thread>) {
    let i = {
        let mut s = SCHED.lock();
        if t.state() != State::Ready {
            return;
        }
        let mut found = false;
        for q in s.ready.iter_mut() {
            let n = q.len();
            q.retain(|x| !Arc::ptr_eq(x, t));
            found |= q.len() != n;
        }
        if !found {
            return;
        }
        let since = t.ready_since.load(Ordering::Relaxed);
        let i = enqueue(&mut s, t);
        t.ready_since.store(since, Ordering::Relaxed);
        i
    };
    preempt_for(i, t.last_cpu());
}

/// Make a thread runnable.
///
/// An idle thread is never put on the shared run queues: it belongs to
/// one CPU, which resumes it (`c.idle()` in [`schedule`]) whenever it has
/// nothing else to run, without looking at `on_cpu`. Queued, another CPU
/// could take it while its own CPU also resumed it from its saved
/// registers: two CPUs on one stack. That happened while `boot::start`
/// still ran on CPU 0's idle thread and blocked on disk I/O (2026-11-15,
/// docs/SURFACE-PRO-4.md). Waking one only marks it ready, so a
/// [`block`] still to come returns at once.
pub fn wake(t: &Arc<Thread>) {
    let i = {
        let mut s = SCHED.lock();
        let Some(i) = make_ready(&mut s, t) else { return };
        i
    };
    preempt_for(i, t.last_cpu());
}

/// [`wake`] under the scheduler lock: the run queue it went on, if any.
fn make_ready(s: &mut Sched, t: &Arc<Thread>) -> Option<usize> {
    if matches!(t.state(), State::Ready | State::Running | State::Dead | State::New) {
        return None;
    }
    t.set_state(State::Ready);
    if t.is_idle() {
        return None;
    }
    // Only a thread that waits with a deadline is there.
    if t.wake_at() != u64::MAX {
        if let Some(i) = s.sleepers.iter().position(|x| Arc::ptr_eq(x, t)) {
            s.sleepers.swap_remove(i);
        }
    }
    Some(enqueue(s, t))
}

/// Add a new thread to the run queue.
pub fn start(t: Arc<Thread>) {
    t.set_state(State::Blocked);
    wake(&t);
}

/// Block the current thread until woken (or until `deadline` tick).
pub fn block(deadline: Option<u64>) {
    block_inner(deadline, false);
}

/// [`block`] that does not go to sleep when the thread has been told to
/// end or interrupted. The flag is looked at under the scheduler lock:
/// whoever sets it then calls [`wake`], which takes the same lock, so one
/// of the two sees the other (a check before marking the thread blocked
/// alone can miss a kill made on another CPU in between).
pub fn block_interruptible(deadline: Option<u64>) {
    block_inner(deadline, true);
}

fn block_inner(deadline: Option<u64>, interruptible: bool) {
    let t = current();
    {
        let mut s = SCHED.lock();
        if interruptible && (t.exit_requested() || t.interrupted()) {
            if t.state() == State::Ready {
                for q in s.ready.iter_mut() {
                    q.retain(|x| !Arc::ptr_eq(x, &t));
                }
            }
            t.set_state(State::Running);
            return;
        }
        // Woken between deciding to block and getting here (callers mark
        // themselves blocked under their wait queue's lock): it is already
        // on the run queue. Take it off again and carry on, so it is never
        // queued twice.
        if t.state() == State::Ready {
            for q in s.ready.iter_mut() {
                q.retain(|x| !Arc::ptr_eq(x, &t));
            }
            t.set_state(State::Running);
            return;
        }
        t.boosted.store(false, Ordering::Relaxed);
        t.set_state(State::Blocked);
        if let Some(d) = deadline {
            t.set_wake_at(d);
            NEXT_DUE.fetch_min(d, Ordering::Relaxed);
            if !s.sleepers.iter().any(|x| Arc::ptr_eq(x, &t)) {
                s.sleepers.push(t.clone());
            }
        } else {
            t.set_wake_at(u64::MAX);
        }
    }
    schedule();
}

/// Sleep for `ms` milliseconds.
pub fn sleep_ms(ms: u64) {
    if ms == 0 {
        yield_now();
        return;
    }
    // Other wake-ups (a stray wake of a wait queue the thread left) do not
    // end the sleep early; termination requests and signals do.
    let deadline = irq::ticks().saturating_add(ms.saturating_mul(irq::HZ) / 1000);
    let t = current();
    while irq::ticks() < deadline && !t.exit_requested() && !t.interrupted() {
        block_interruptible(Some(deadline));
    }
}

pub fn yield_now() {
    let t = current();
    if !t.is_idle() {
        let mut s = SCHED.lock();
        t.set_state(State::Ready);
        enqueue(&mut s, &t);
    }
    schedule();
}

/// Mark the current thread dead and switch away for good. The caller must
/// not hold references (they would never be dropped).
pub fn exit_current() -> ! {
    let t = current();
    let process = t.process();
    {
        let mut s = SCHED.lock();
        t.set_state(State::Dead);
        s.dead.push(t);
    }
    if let Some(p) = process {
        p.thread_exited();
    }
    schedule();
    unreachable!("dead thread rescheduled");
}

/// Make a thread terminate: it unwinds out of any wait and dies at its
/// next return to user mode.
pub fn kill(t: &Arc<Thread>) {
    t.request_exit();
    // Always through the scheduler lock (see `block_interruptible`).
    wake(t);
}

/// Whether `t` is on the sleeper list (None: the scheduler is busy),
/// for thread reports.
pub fn is_sleeper(t: &Arc<Thread>) -> Option<bool> {
    SCHED.try_lock().map(|s| s.sleepers.iter().any(|x| Arc::ptr_eq(x, t)))
}

/// The tick the next sleeper is due at, or an earlier one.
pub fn next_due() -> u64 {
    NEXT_DUE.load(Ordering::Relaxed)
}

/// Called from the timer interrupt on every CPU.
pub fn tick() {
    let now = irq::ticks();
    let c = smp::this();
    if let Some(t) = c.current().as_ref() {
        crate::api::procinfo::charge(c, t);
    }
    if now >= c.slice_end.load(Ordering::Relaxed) {
        c.need_resched.store(true, Ordering::Relaxed);
        // A starvation boost lasts until the time slice ends (or the
        // thread blocks).
        if let Some(t) = c.current().as_ref() {
            t.boosted.store(false, Ordering::Relaxed);
        }
    }
    // Sleepers are woken by the boot processor.
    if c.index() != 0 {
        return;
    }
    // Due sleepers are made ready under the same lock that takes them off
    // the list: a sleeper another CPU woke meanwhile may already be in a
    // new wait (DosRequestMutexSem without a timeout), which must not get
    // this wake-up or a timed-out mark that belongs to the old one.
    let mut queues = Vec::new();
    if NEXT_DUE.load(Ordering::Relaxed) <= now {
        let mut s = SCHED.lock();
        let mut due = Vec::new();
        let mut next = u64::MAX;
        s.sleepers.retain(|t| {
            if t.wake_at() <= now {
                due.push(t.clone());
                false
            } else {
                next = next.min(t.wake_at());
                true
            }
        });
        NEXT_DUE.store(next, Ordering::Relaxed);
        for t in due {
            if t.state() == State::Blocked && t.wake_at() <= now {
                t.set_timed_out(true);
                super::wakes::was_due(t.id);
                if let Some(i) = make_ready(&mut s, &t) {
                    queues.push((i, t.last_cpu()));
                }
            }
        }
    }
    for (i, last) in queues {
        preempt_for(i, last);
    }
    if now % 100 == 0 && DYNAMIC.load(Ordering::Relaxed) {
        boost_starved(now);
    }
}

/// MAXWAIT: regular-class threads ready for that long without running are
/// boosted for one turn.
fn boost_starved(now: u64) {
    let wait = MAXWAIT.load(Ordering::Relaxed);
    let boosted = {
        let mut s = SCHED.lock();
        let mut moved = Vec::new();
        for q in s.ready[32..64].iter_mut() {
            q.retain(|t| {
                let starved = now.saturating_sub(t.ready_since.load(Ordering::Relaxed)) >= wait;
                if starved && t.state() == State::Ready {
                    moved.push(t.clone());
                }
                !starved
            });
        }
        for t in &moved {
            t.boosted.store(true, Ordering::Relaxed);
            s.ready[BOOST_QUEUE].push_back(t.clone());
            s.bits |= 1 << BOOST_QUEUE;
        }
        !moved.is_empty()
    };
    if boosted {
        preempt_for(BOOST_QUEUE, usize::MAX);
    }
}

pub fn need_resched() -> bool {
    smp::this().need_resched.load(Ordering::Relaxed)
}

fn has_ready() -> bool {
    let s = SCHED.lock();
    let mut bits = s.bits;
    while bits != 0 {
        let i = bits.trailing_zeros() as usize;
        if s.ready[i].iter().any(|t| !t.on_cpu.load(Ordering::Acquire)) {
            return true;
        }
        bits &= bits - 1;
    }
    false
}

/// Preempt if the time slice ran out and someone else can run.
pub fn maybe_preempt() {
    if smp::this().need_resched.swap(false, Ordering::Relaxed) {
        if has_ready() {
            yield_now();
        } else {
            smp::this().slice_end.store(irq::ticks() + slice(), Ordering::Relaxed);
        }
    }
}

/// The idle loop of every CPU. After an interrupt it only goes through
/// the scheduler if it was asked to (a wake-up for this CPU, the end of
/// its time slice) or a thread was queued since it last looked, so idle
/// CPUs do not take the run queue lock on every timer tick.
pub fn idle_loop() -> ! {
    loop {
        let seen = READY_GEN.load(Ordering::Acquire);
        schedule();
        loop {
            // Wait unless something became ready meanwhile; the wait
            // (`sti; hlt` or `sti; mwait`, see cpupower) lets no
            // interrupt slip in between.
            arch::disable_interrupts();
            if need_resched() || READY_GEN.load(Ordering::Acquire) != seen {
                arch::enable_interrupts();
                break;
            }
            crate::cpupower::idle_wait();
        }
    }
}

/// Release the thread this CPU switched away from (it is now off our
/// stack). Runs first thing in every thread a switch lands in.
pub extern "C" fn finish_switch() {
    let c = smp::this();
    if let Some(prev) = c.switched_from().take() {
        prev.on_cpu.store(false, Ordering::Release);
    }
}

/// Pick the next thread and switch to it.
pub fn schedule() {
    // Switching away while holding a spin lock would leave it locked for
    // the next thread, which then spins forever with interrupts off.
    let held = crate::sync::held_spin_locks();
    if held != 0 && !LOCK_WARNED.swap(true, Ordering::Relaxed) {
        crate::println!("[scheduler: switching with {held} spin lock(s) held]");
        let rbp: u64;
        unsafe { core::arch::asm!("mov {}, rbp", out(reg) rbp) };
        crate::backtrace(rbp);
    }
    let was = arch::interrupts_enabled();
    arch::disable_interrupts();
    let c = smp::this();
    let me = c.current().clone().expect("no current thread");
    let next = {
        let mut s = SCHED.lock();
        // Only threads still marked ready (a thread that died or blocked
        // again must not run from a stale queue entry), and not one that
        // another CPU is still switching away from.
        let mut skipped = Vec::new();
        let next = loop {
            match s.pop() {
                Some(t) if t.state() != State::Ready => continue,
                Some(t) if t.on_cpu.load(Ordering::Acquire) && !Arc::ptr_eq(&t, &me) => skipped.push(t),
                Some(t) => break Some(t),
                None => break None,
            }
        };
        if !skipped.is_empty() {
            // Still another CPU's: idle CPUs try again later.
            READY_GEN.fetch_add(1, Ordering::Release);
        }
        for t in skipped.into_iter().rev() {
            let i = queue_index(&t);
            s.ready[i].push_front(t);
            s.bits |= 1 << i;
        }
        let next = match next {
            Some(t) => {
                debug_assert!(!t.is_idle(), "idle thread on the run queue");
                t
            }
            // Nothing else: keep running a thread that can still run, else
            // idle.
            None if me.state() == State::Running && !me.is_idle() => me.clone(),
            None => c.idle().clone().unwrap(),
        };
        next.on_cpu.store(true, Ordering::Release);
        if !next.is_idle() && !Arc::ptr_eq(&next, &me) {
            super::wakes::ran(next.id);
        }
        // Free threads that died earlier and are off every stack.
        s.dead.retain(|d| d.on_cpu.load(Ordering::Acquire) || Arc::ptr_eq(d, &me));
        // Under the lock: whoever queues a thread after this look at the
        // queues sees whether this CPU is idle (`preempt_for`). One that
        // becomes idle looks at READY_GEN once more before it waits.
        c.cur_class.store(if next.is_idle() { smp::IDLE_CLASS } else { queue_index(&next) as u8 }, Ordering::SeqCst);
        c.need_resched.store(false, Ordering::SeqCst);
        next
    };
    c.slice_end.store(irq::ticks() + slice(), Ordering::Relaxed);
    next.ran_on.store(c.index() as u32, Ordering::Relaxed);
    if !me.kstack_intact() {
        panic!("kernel stack overflow in thread {} (tid {})", me.id, me.tid);
    }
    if !Arc::ptr_eq(&me, &next) {
        crate::api::procinfo::charge(c, &me);
        crate::api::perf::switched(c.index(), me.is_idle(), next.is_idle());
        next.set_state(State::Running);
        prepare_switch(&me, &next);
        let save = me.rsp_slot();
        let target = unsafe { *next.rsp_slot() };
        // FPU, SSE and AVX state: always saved when a program's thread leaves, so
        // it may go on on any CPU. The kernel itself never uses the FPU:
        // its own threads (idle above all) leave the registers as they
        // are, and a thread that comes back to them needs no restore.
        let here = c.index() as u32 + 1;
        if me.process_cpu.is_some() {
            arch::fpu_save(unsafe { &mut *me.fpu.get() });
            me.fpu_cpu.store(here, Ordering::Relaxed);
        }
        if next.process_cpu.is_some() {
            if c.fpu_owner.load(Ordering::Relaxed) != next.id || next.fpu_cpu.load(Ordering::Relaxed) != here {
                arch::fpu_restore(unsafe { &*next.fpu.get() });
            }
            c.fpu_owner.store(next.id, Ordering::Relaxed);
        }
        *c.current() = Some(next);
        // The new thread clears `me.on_cpu` once we are off this stack. A
        // dead thread never comes back, so no references may stay here.
        *c.switched_from() = Some(me);
        unsafe { switch_stacks(save, target) };
        // Back on this thread, possibly on another CPU.
        finish_switch();
    } else if me.state() != State::Dead {
        me.set_state(State::Running);
        drop(me);
    }
    if was {
        arch::enable_interrupts();
    }
}

fn prepare_switch(prev: &Arc<Thread>, next: &Arc<Thread>) {
    gdt::set_kernel_stack(next.kstack_top());
    let (pp, np) = (prev.process(), next.process());
    crate::api::debug::switch_in(np.as_deref());
    let c = smp::this();
    // Idle on the address space of a process (see below) goes on with a
    // thread of that one or leaves it. (Taken first: an answer to a TLB
    // shootdown while this waits for a lock then only flushes.)
    let lazy = c.take_lazy();
    let same = matches!((&pp, &np), (Some(a), Some(b)) if Arc::ptr_eq(a, b))
        || matches!((&lazy, &np), (Some(l), Some(b)) if l.0 == b.cr3);
    // This CPU leaves the previous address space (TLB shootdowns) once
    // CR3 no longer points at it: the space's tables may be freed by
    // another CPU as soon as the bit is clear (vm.rs, AddressSpace::drop).
    let leave = pp.as_ref().filter(|_| !same).map(|pp| pp.cpus.clone());
    match np {
        // To idle: the process's tables stay loaded until something else
        // runs here, or a change to them (a TLB shootdown) or their end
        // makes this CPU leave them.
        None if next.is_idle() && prev.state() != State::Dead && pp.is_some() => {
            let p = pp.as_ref().unwrap();
            c.enter_lazy(p.cr3, Arc::as_ptr(&p.cpus));
            return;
        }
        Some(p) => {
            // With thread-local memory this CPU runs on its own copies of
            // the top page tables, mapping the next thread's page.
            match crate::mm::tlm::switch_in(&p, next) {
                Some(cr3) => crate::vm::activate(p.cr3, cr3, p.ldt_base, &p.cpus),
                None if !same || prev.state() == State::Dead => crate::vm::activate(p.cr3, p.cr3, p.ldt_base, &p.cpus),
                None => {}
            }
            gdt::set_tib_base(next.tib(), 0xfff);
            let w64 = p.w64.load(Ordering::Relaxed);
            if w64 != 0 {
                gdt::set_teb_base(crate::task::process::teb64(w64, next.tid));
            }
            gdt::set_ports(p.io_map.load(Ordering::Acquire));
            // The local information segment's tidCurrent is the running
            // thread's (Microsoft C's multithread _chkstk finds the
            // thread's stack limit by it).
            let at = (p.info + crate::task::process::info::LINFOSEG + 6) as u64;
            if let Some(pa) = crate::mm::paging::translate(p.cr3, at) {
                unsafe { (crate::mm::phys::phys_to_virt(pa) as *mut u16).write_unaligned(next.tid as u16) };
            }
        }
        None => {
            // Kernel threads run on the kernel page tables so a process's
            // tables can be freed while idle runs.
            let k = crate::mm::paging::kernel_root();
            smp::this().space_root.store(0, Ordering::Relaxed);
            if crate::arch::read_cr3() & crate::mm::paging::ADDR_MASK != k {
                unsafe { crate::arch::write_cr3(k) };
            }
        }
    }
    if let Some(cpus) = leave {
        cpus.fetch_and(!c.bit(), Ordering::SeqCst);
    }
    if let Some((_, cpus)) = lazy.filter(|_| !same) {
        // (The mask is there while this CPU's bit is in it.)
        unsafe { (*cpus).fetch_and(!c.bit(), Ordering::SeqCst) };
    }
}
