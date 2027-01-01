//! Processes, threads and scheduling.

pub mod kthread;
pub mod process;
pub mod sched;
pub mod thread;

use alloc::collections::VecDeque;
use alloc::sync::Arc;

use crate::arch::idt::TrapFrame;
use crate::sync::SpinLock;
use crate::vm::{self, Fault};
use thread::{State, Thread};

pub use process::Process;

/// Threads waiting for an event.
pub struct WaitQueue {
    waiters: SpinLock<VecDeque<Arc<Thread>>>,
}

impl WaitQueue {
    #[track_caller]
    pub const fn new() -> Self {
        Self { waiters: SpinLock::new(VecDeque::new()) }
    }

    /// Block the current thread until `ready` holds, the deadline (in
    /// ticks) passes, or the thread is told to terminate or has a signal
    /// pending. Returns false in the latter cases. `ready` is re-checked with
    /// the queue locked to avoid lost wake-ups.
    pub fn wait_until(&self, deadline: Option<u64>, ready: impl FnMut() -> bool) -> bool {
        self.wait(deadline, true, ready)
    }

    /// Wait for `ready` regardless of termination requests and signals
    /// (kernel locks and work queues that must not be abandoned).
    pub fn wait_uninterruptible(&self, ready: impl FnMut() -> bool) {
        self.wait(None, false, ready);
    }

    /// [`WaitQueue::wait_uninterruptible`] with a deadline (in ticks):
    /// device I/O that a termination request must not abandon halfway.
    pub fn wait_uninterruptible_until(&self, deadline: u64, ready: impl FnMut() -> bool) -> bool {
        self.wait(Some(deadline), false, ready)
    }

    fn wait(&self, deadline: Option<u64>, interruptible: bool, mut ready: impl FnMut() -> bool) -> bool {
        loop {
            let me = sched::current();
            {
                let mut w = self.waiters.lock();
                if ready() {
                    return true;
                }
                if deadline.is_some_and(|d| crate::irq::ticks() >= d) {
                    return false;
                }
                // Do not go to sleep with a kill or a signal pending: the
                // wake-up that announced it has already happened.
                if interruptible && (me.exit_requested() || me.interrupted()) {
                    return false;
                }
                w.push_back(me.clone());
                // Mark blocked while holding the queue lock so a wake between
                // here and block() is not lost.
                me.set_state(State::Blocked);
            }
            if interruptible {
                sched::block_interruptible(deadline);
            } else {
                sched::block(deadline);
            }
            self.waiters.lock().retain(|t| !Arc::ptr_eq(t, &me));
            if interruptible && (me.exit_requested() || me.interrupted()) {
                return ready();
            }
            // Woken, timed out or not: the top of the loop looks at `ready`
            // and then at the deadline. `ready` is called once per wake-up:
            // it may take what it waits for (a mutex: a second call would
            // take it again, recursively, and one release would leave it
            // owned).
        }
    }

    /// Run `f` with whether any thread waits, under the queue's lock (so
    /// no waiter comes or goes meanwhile).
    pub fn with_waiters<R>(&self, f: impl FnOnce(bool) -> R) -> R {
        let w = self.waiters.lock();
        f(!w.is_empty())
    }

    /// Whether a thread matching `f` is waiting.
    pub fn has_waiter(&self, f: impl Fn(&Thread) -> bool) -> bool {
        self.waiters.lock().iter().any(|t| f(t))
    }

    /// The waiting threads' ids, if the queue is free (thread reports).
    pub fn try_ids(&self) -> Option<alloc::vec::Vec<u32>> {
        self.waiters.try_lock().map(|w| w.iter().map(|t| t.id).collect())
    }

    pub fn wake_one(&self) {
        if let Some(t) = self.waiters.lock().pop_front() {
            sched::wake(&t);
        }
    }

    pub fn wake_all(&self) {
        let ts: alloc::vec::Vec<_> = self.waiters.lock().drain(..).collect();
        for t in ts {
            sched::wake(&t);
        }
    }
}

/// Say why a program is about to see an access violation in memory it has
/// committed.
fn no_memory(p: &process::Process, addr: u64) {
    crate::println!(
        "out of memory: no free page for {addr:#x}, committed memory of process {} ({}); {} MB in all",
        p.pid,
        p.exe().name,
        crate::mm::phys::total_frames() >> 8
    );
}

/// A user thread raised a CPU exception.
pub fn user_exception(f: &mut TrapFrame) {
    let t = sched::current();
    let Some(p) = t.process() else { return };
    if f.vector == 14 {
        // Thread-local memory: page tables this CPU's copies lack, or the
        // first touch on a CPU still on the process's own tables.
        let addr = crate::arch::read_cr2();
        t.fault_addr.store(addr, core::sync::atomic::Ordering::Relaxed);
        if crate::mm::tlm::sync_fault(addr) || crate::mm::tlm::activate_fault(addr) {
            return;
        }
        let write = f.error & 2 != 0;
        if crate::mm::usershared::fault(&p, addr, write) {
            return;
        }
        // The 64-bit arena (vm64.rs): demand paging, and the stack's
        // default growth for a guard page (64-bit code has no exception
        // handlers yet).
        if crate::vm64::in_arena(addr) {
            let r = p.space.lock().fault_in64(addr, write);
            match r {
                Fault::Resolved => return,
                Fault::NoMemory => no_memory(&p, addr),
                Fault::Guard => {
                    let mut sp = p.space.lock();
                    sp.guard_below64(addr & !(vm::PAGE as u64 - 1));
                    if sp.fault_in64(addr, write) == Fault::Resolved {
                        return;
                    }
                }
                _ => {}
            }
        } else if addr < vm::TILED_TOP as u64 * 8 {
            let r = p.space.lock().fault_in(addr as u32, write);
            match r {
                Fault::Resolved => return,
                // Committed memory with no frame left for it: the program
                // sees an access violation, so say why.
                Fault::NoMemory => no_memory(&p, addr),
                Fault::Guard if f.cs as u16 == crate::arch::gdt::USER_CS64 => {
                    // 64-bit code: the stack grows without asking its
                    // exception handlers first (docs/API64.md). A Win64
                    // stack at its last pages: STACK_OVERFLOW.
                    if crate::api::win64::stack_overflow(f, &p, &t, addr as u32, write) {
                        return;
                    }
                    if guard_default(&p, addr as u32, f.rsp as u32, write) {
                        crate::api::win64::stack_grew(&p, &t, addr as u32);
                        return;
                    }
                }
                Fault::Guard => {
                    // The page is committed now. As on OS/2 the thread's
                    // exception handlers see XCPT_GUARD_PAGE_VIOLATION
                    // first (programs grow their heaps so: Borland's
                    // TLINK); without one that takes it, the default
                    // grows the stack down.
                    let info = [if write { 2 } else { 1 }, addr as u32];
                    if crate::api::exceptions::raise(f, &p, &t, crate::api::exceptions::xcpt::GUARD_PAGE_VIOLATION, 0, &info, f.rip as u32) {
                        if crate::api::tracing() {
                            crate::trace!("    guard page {addr:x} at {:x}: a handler took it", f.rip);
                        }
                        return;
                    }
                    // A Win32 stack at its last pages: STACK_OVERFLOW.
                    if crate::api::win32::stack_overflow(f, &p, &t, addr as u32, write) {
                        return;
                    }
                    let ok = guard_default(&p, addr as u32, f.rsp as u32, write);
                    if ok {
                        crate::api::win32::stack_grew(&p, &t, addr as u32);
                        // (PM, called from a Win64 program.)
                        crate::api::win64::stack_grew(&p, &t, addr as u32);
                    }
                    if crate::api::tracing() {
                        crate::trace!("    guard page {addr:x} at {:x}: the stack grows ({ok})", f.rip);
                    }
                    if ok {
                        return;
                    }
                }
                _ => {}
            }
        }
    }
    // 64-bit code: its own handlers (api/exceptions64.rs).
    if f.cs as u16 == crate::arch::gdt::USER_CS64 {
        // A Win64 program's breakpoints and single steps under a debugger.
        if p.w64.load(core::sync::atomic::Ordering::Relaxed) != 0 && crate::api::debug::trap(f, &p, &t) {
            return;
        }
        crate::api::exceptions::deliver(f, &p, &t);
        return;
    }
    // Breakpoints and single steps of a program under DosDebug.
    if crate::api::debug::trap(f, &p, &t) {
        return;
    }
    if crate::api::win16::debug_trap(f, &p, &t) {
        return;
    }
    if crate::api::win16::reflect(f, &p, &t) {
        return;
    }
    crate::api::exceptions::deliver(f, &p, &t);
}

/// The default action for a guard page fault at `addr` (already
/// committed): the page below becomes the guard page (a stack growing
/// down). True if the access can be retried.
pub fn guard_default(p: &Arc<crate::task::process::Process>, addr: u32, rsp: u32, write: bool) -> bool {
    let mut sp = p.space.lock();
    let page = addr & !(vm::PAGE - 1);
    if page >= vm::PAGE {
        let mut at = page - vm::PAGE;
        // Over pages the stack has had already (after an overflow, whose
        // guard page the program set again) the guard follows the stack
        // pointer. What only passes by far below it (SBCL's garbage
        // collector looks for the end of the dirty stack, then clears it)
        // must not push the guard to the stack's end, which would be
        // STACK_OVERFLOW: the guard stays behind it.
        let own = sp.region(page).map(|r| r.base) == sp.region(rsp).map(|r| r.base);
        if own && sp.committed(at) {
            let top = rsp & !(vm::PAGE - 1);
            if page + vm::PAGE < top && sp.committed(page + vm::PAGE) {
                at = page + vm::PAGE;
            } else if top > vm::PAGE && top < page && sp.committed(top - vm::PAGE) {
                at = top - vm::PAGE;
            }
        }
        let _ = sp.set_mem(at, vm::PAGE, vm::pag::COMMIT | vm::pag::GUARD);
    }
    sp.fault_in(addr, write) == Fault::Resolved
}

/// The address of the current thread's last user-mode page fault.
pub fn fault_addr() -> u64 {
    sched::current_opt().map_or_else(crate::arch::read_cr2, |t| t.fault_addr.load(core::sync::atomic::Ordering::Relaxed))
}

/// Resolve a page fault taken by the kernel while touching user memory.
/// With `wait`, it may have to come from the swap file.
pub fn resolve_user_fault(addr: u64, error: u64, wait: bool) -> bool {
    if crate::mm::tlm::sync_fault(addr) || crate::mm::tlm::activate_fault(addr) {
        return true;
    }
    let Some(t) = sched::current_opt() else { return false };
    let Some(p) = t.process() else { return false };
    // (linux::mm never has the kernel touch user addresses.)
    if t.linux.get().is_some() {
        return false;
    }
    if addr > u32::MAX as u64 && !crate::vm64::in_arena(addr) {
        return false;
    }
    let mut sp = p.space.lock();
    sp.no_wait = !wait;
    let r = sp.fault_in64(addr, error & 2 != 0);
    sp.no_wait = false;
    if r == Fault::Guard {
        sp.guard_below64(addr & !(vm::PAGE as u64 - 1));
    }
    matches!(r, Fault::Resolved | Fault::Guard)
}

pub fn timer_tick(_f: &mut TrapFrame) {
    sched::tick();
    crate::api::timer::tick();
    crate::drivers::xhci::tick();
    crate::ddk::gpu3d::tick();
    crate::net::tick();
    crate::audio::tick();
    crate::screen::tick(crate::irq::ticks());
    crate::ddk::display::tick(crate::irq::ticks());
    crate::ddk::input_tick(crate::irq::ticks());
    crate::touch::tick();
    crate::display::tick();
    if crate::irq::ticks() % 32 == 0 {
        crate::infoseg::update();
    }
    if crate::irq::ticks() % 50 == 0 {
        crate::infoseg::bios_tick();
    }
    if crate::irq::ticks() % 1000 == 0 {
        crate::cpupower::sample();
    }
}

/// Last chance before `iretq` to user mode: preemption and sanity checks on
/// the selectors we are about to load. Returns true if the current thread
/// must terminate instead (the caller then calls `sched::exit_current`
/// without holding references).
pub fn before_user_return(f: &mut TrapFrame) -> bool {
    if let Some(end) = crate::linux::leave(f) {
        return end;
    }
    // The selectors are checked however the first part ends: a program
    // must not get to ring 0, or stop the kernel, with a CS it returns to
    // while it is being ended.
    return_work(f) || check_selectors(f)
}

/// What a thread does on its way out of the kernel; true if it must end.
fn return_work(f: &mut TrapFrame) -> bool {
    // trap_return takes a non-zero error slot as the espfix frame.
    f.error = 0;
    sched::maybe_preempt();
    let t = sched::current();
    // A thread inside DosEnterMustComplete (PMWIN updating its shared
    // state) finishes that section first; it ends when it leaves it.
    if t.exit_requested() && t.must_complete.load(core::sync::atomic::Ordering::Relaxed) > 0 {
        return false;
    }
    if t.exit_requested() {
        // 32-bit exception handlers see the termination first (and may run
        // user code for it); then the thread ends.
        let p = t.process();
        return !p.is_some_and(|p| crate::api::exceptions::exit_unwind(f, &p, &t));
    }
    // A thread whose process is gone (it must never happen) ends here:
    // its address space has been freed.
    let Some(p) = t.process() else { return true };
    crate::api::proc::hold_if_needed(&t, &p);
    // A debuggee stops while its debugger has it stopped.
    crate::api::debug::hold(&t, &p, f);
    if crate::api::proc::exit_list_step(&t, &p, f) || t.exit_requested() {
        return true;
    }
    if !crate::api::signal::deliver(&t, &p, f) {
        crate::api::proc::deliver_kill(&t, &p, f);
        crate::api::api64::deliver_interrupt(&t, &p, f);
        crate::api::signal::deliver_child(&t, &p, f);
    }
    t.exit_requested()
}

/// Are the selectors in the frame ones the program may have? Data
/// selectors that are not become 0; with a bad CS or SS the process ends
/// (true).
pub fn check_selectors(f: &mut TrapFrame) -> bool {
    use crate::arch::gdt::{TEB_SEL, TIB_SEL, USER_CS, USER_CS64, USER_DS};
    // Nearly always the flat selectors, which are in every GDT.
    let flat = |s: u64| s == USER_DS as u64 || s == 0;
    let v86 = f.rflags & (1 << 17) != 0;
    if (f.cs == USER_CS as u64 || f.cs == USER_CS64 as u64)
        && f.ss == USER_DS as u64
        && flat(f.ds)
        && flat(f.es)
        && (f.gs == TEB_SEL as u64 || flat(f.gs))
        && (f.fs == TIB_SEL as u64 || flat(f.fs))
        && !v86
    {
        f.error = 0;
        return false;
    }
    let Some(p) = sched::current().process() else { return true };
    let space = p.space.lock();
    let ok_data = |sel: u64| -> bool {
        let sel = sel as u16;
        if sel < 4 {
            return true;
        }
        // Any RPL: a DPL 3 descriptor loads at CPL 3 whatever the RPL
        // (Windows programs use selector 40h, RPL 0).
        let d = space.descriptor(sel);
        // Present, code/data, DPL 3; code must be readable.
        let present = d & (1 << 47) != 0;
        let s = d & (1 << 44) != 0;
        let dpl = (d >> 45) & 3;
        let code = d & (1 << 43) != 0;
        let readable = d & (1 << 41) != 0;
        present && s && dpl == 3 && (!code || readable)
    };
    for seg in [&mut f.ds, &mut f.es, &mut f.fs, &mut f.gs] {
        if !ok_data(*seg) {
            *seg = 0;
        }
    }
    let cs = f.cs as u16;
    let ss = f.ss as u16;
    let dcs = space.descriptor(cs);
    let dss = space.descriptor(ss);
    // Long-mode code only as the 64-bit code selector (docs/API64.md).
    let long = dcs & (1 << 53) != 0;
    let cs_ok = cs & 3 == 3
        && dcs & (1 << 44) != 0
        && dcs & (1 << 47) != 0
        && dcs & (1 << 43) != 0
        && (dcs >> 45) & 3 == 3
        && (!long || cs == crate::arch::gdt::USER_CS64);
    let ss_ok = ss & 3 == 3
        && dss & (1 << 44) != 0
        && dss & (1 << 47) != 0
        && dss & (1 << 43) == 0
        && dss & (1 << 41) != 0
        && (dss >> 45) & 3 == 3;
    drop(space);
    if !cs_ok || !ss_ok {
        crate::println!(
            "process {}: invalid CS {:#x} or SS {:#x} at return, terminating",
            p.pid,
            cs,
            ss
        );
        p.exit(2, 0xffff);
        return true;
    }
    espfix(f, &p);
    false
}

/// A return to a 16-bit stack segment goes through this CPU's espfix
/// window (mm::espfix): trap_return takes RSP from the frame's error slot
/// when it is not 0.
fn espfix(f: &mut TrapFrame, p: &crate::task::process::Process) {
    f.error = 0;
    // Not V86 mode (DOS sessions).
    if f.rflags & (1 << 17) != 0 {
        return;
    }
    let dss = p.space.lock().descriptor(f.ss as u16);
    if crate::vm::desc_big(dss) {
        return;
    }
    // The window is this CPU's: no interrupt (and no move to another CPU)
    // until the iretq.
    crate::arch::disable_interrupts();
    f.error = crate::mm::espfix::frame(f.rsp as u32, f.rax, [f.rip, f.cs, f.rflags, f.rsp, f.ss]);
}
