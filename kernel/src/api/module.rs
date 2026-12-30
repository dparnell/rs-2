//! Module APIs and DLL initialisation.
//!
//! DLL initialisation routines run in user mode on the thread that caused
//! the load: at process start before the program's entry point, or inside
//! DosLoadModule before it returns. Each routine returns through gate slot
//! (0, 18); a zero result fails the load.

use alloc::collections::VecDeque;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::sync::atomic::Ordering;

use super::{err, Ctx};
use crate::arch::gdt::{TIB_SEL, USER_CS, USER_DS};
use crate::arch::idt::TrapFrame;
use crate::loader::{self, gate, Module};
use crate::task::thread::Thread;
use crate::task::Process;
use crate::vm;

/// Gate slot (0, 18): DLL init/term routines return here.
pub const INIT_RETURN_ORDINAL: u32 = 18;
/// Gate slot (0, 2046): a thread whose next init routine another thread
/// is running (or has run) enters the kernel here and waits for it.
pub const INIT_WAIT_ORDINAL: u32 = 2046;

// ---- One initialisation at a time ----
//
// A DLL's global initialisation runs once, its per-process one once per
// process, although several processes (or threads of one) may load it at
// once: the routines run in user mode, so the loader lock cannot cover
// them. The thread about to run one claims it here; another that comes to
// the same routine waits in the kernel (INIT_WAIT_ORDINAL) until it has
// returned, then goes on without it, or runs it itself if it failed or
// its thread ended. IBM's loader serialises this with its semaphore.

struct Claim {
    hmte: u16,
    /// 0 for a global initialisation, else the process.
    pid: u32,
    /// The thread running it (Thread::id).
    thread: u32,
}

static CLAIMS: crate::sync::SpinLock<Vec<Claim>> = crate::sync::SpinLock::new(Vec::new());
static CLAIM_DONE: crate::task::WaitQueue = crate::task::WaitQueue::new();

enum Turn {
    /// This thread runs it.
    Run,
    /// Done already: skip it.
    Done,
    /// Another thread runs it now.
    Busy,
}

fn scope(m: &Module, p: &Process) -> u32 {
    if m.per_process_init { p.pid } else { 0 }
}

fn done(m: &Module, p: &Process) -> bool {
    if m.per_process_init { p.inited.lock().contains(&m.hmte) } else { m.global_init_done.load(Ordering::Acquire) }
}

fn claim(m: &Module, p: &Process, t: &Thread) -> Turn {
    let mut c = CLAIMS.lock();
    if done(m, p) {
        return Turn::Done;
    }
    let pid = scope(m, p);
    match c.iter().find(|x| x.hmte == m.hmte && x.pid == pid) {
        Some(x) if x.thread == t.id => Turn::Run,
        Some(_) => Turn::Busy,
        None => {
            c.push(Claim { hmte: m.hmte, pid, thread: t.id });
            Turn::Run
        }
    }
}

fn unclaim(m: &Module, p: &Process) {
    let pid = scope(m, p);
    CLAIMS.lock().retain(|x| !(x.hmte == m.hmte && x.pid == pid));
    CLAIM_DONE.wake_all();
}

/// A thread ended: what it was initialising is free for others.
pub fn thread_ended(thread: u32) {
    let mut c = CLAIMS.lock();
    let n = c.len();
    c.retain(|x| x.thread != thread);
    if c.len() != n {
        drop(c);
        CLAIM_DONE.wake_all();
    }
}

/// Gate slot INIT_WAIT_ORDINAL: wait until the next init routine is done
/// or ours to run.
pub fn init_wait(f: &mut TrapFrame, p: &Arc<Process>, t: &Arc<Thread>) {
    loop {
        let Some((call, top)) = t.init_run.lock().as_ref().and_then(|r| r.calls.front().cloned().map(|c| (c, r.stack_top))) else {
            return;
        };
        match claim(&call.module, p, t) {
            Turn::Run => {
                setup_call(p, t, f, &call, top);
                return;
            }
            Turn::Done => {
                // As if it had run and succeeded.
                f.rax = 1;
                returned(f, p, t);
                return;
            }
            Turn::Busy => {
                let m = call.module.clone();
                let ok = CLAIM_DONE.wait_until(None, || {
                    let pid = scope(&m, p);
                    !CLAIMS.lock().iter().any(|x| x.hmte == m.hmte && x.pid == pid)
                });
                if !ok && t.exit_requested() {
                    return;
                }
            }
        }
    }
}
const ERROR_INIT_ROUTINE_FAILED: u32 = 295;

#[derive(Clone)]
pub struct InitCall {
    pub module: Arc<Module>,
    /// 0 = initialise, 1 = terminate.
    pub flag: u32,
}

/// A sequence of init/term calls in progress on a thread.
pub struct InitRun {
    pub calls: VecDeque<InitCall>,
    /// State to continue in when all calls are done.
    pub resume: TrapFrame,
    /// At process start a failure ends the process; in DosLoadModule it
    /// makes the API fail.
    pub at_start: bool,
    /// Address that receives the module handle (DosLoadModule) and whether
    /// it is a 16-bit (USHORT) location.
    pub result_handle: Option<(u64, bool, u16)>,
    /// Termination routines at process end: when they are done the exit
    /// list machinery finishes the exit.
    pub then_exit: bool,
    /// Linear address below which the routines' stack frames go (a 64-bit
    /// thread's stack may be above 4 GB).
    pub stack_top: u64,
    /// The run this one started inside (a DLL's init routine that loads
    /// another DLL): it goes on when this one is done.
    pub outer: Option<alloc::boxed::Box<InitRun>>,
}

/// Modules (dependencies first) whose init routine must run for `space`.
pub fn init_order(roots: &[Arc<Module>], p: &Process) -> Vec<InitCall> {
    let mut out = Vec::new();
    let mut seen: Vec<u16> = Vec::new();
    fn visit(m: &Arc<Module>, p: &Process, seen: &mut Vec<u16>, out: &mut Vec<InitCall>) {
        if seen.contains(&m.hmte) {
            return;
        }
        seen.push(m.hmte);
        for imp in &m.deps() {
            visit(imp, p, seen, out);
        }
        if !m.is_dll || m.init.is_none() {
            return;
        }
        let already = if m.per_process_init {
            p.inited.lock().contains(&m.hmte)
        } else {
            m.global_init_done.load(Ordering::Relaxed)
        };
        if !already {
            out.push(InitCall { module: m.clone(), flag: 0 });
        }
    }
    for r in roots {
        visit(r, p, &mut seen, &mut out);
    }
    out
}

/// DLL termination calls due when `p` ends: modules with per-process
/// termination whose initialisation ran, dependents before dependencies.
pub fn term_order(p: &Process) -> Vec<InitCall> {
    in_use(p).into_iter().rev().filter(|m| needs_term(m, p)).map(|module| InitCall { module, flag: 1 }).collect()
}

/// The handles of the modules a process uses (see in_use).
pub fn in_use_handles(p: &Process) -> Vec<u16> {
    in_use(p).iter().map(|m| m.hmte).collect()
}

/// Whether a process uses module `hmte` (its program, what it loaded,
/// their imports): as `in_use`, stopping at the module. Delphi asks for
/// module handles thousands of times while it loads its packages.
pub fn uses(p: &Process, hmte: u16) -> bool {
    fn visit(m: &Arc<Module>, hmte: u16, seen: &mut alloc::collections::BTreeSet<u16>) -> bool {
        if m.hmte == hmte {
            return true;
        }
        if !seen.insert(m.hmte) {
            return false;
        }
        m.imports.iter().any(|i| visit(i, hmte, seen)) || m.cyclic.lock().clone().iter().any(|i| visit(i, hmte, seen))
    }
    let mut seen = alloc::collections::BTreeSet::new();
    if visit(&p.exe(), hmte, &mut seen) {
        return true;
    }
    let loaded: Vec<Arc<Module>> = p.loaded.lock().iter().map(|(m, _)| m.clone()).collect();
    loaded.iter().any(|m| visit(m, hmte, &mut seen))
}

/// The modules a process uses (its program, what it loaded, their imports),
/// imports first.
fn in_use(p: &Process) -> Vec<Arc<Module>> {
    let mut roots = alloc::vec![p.exe()];
    roots.extend(p.loaded.lock().iter().map(|(m, _)| m.clone()));
    let mut seen: Vec<u16> = Vec::new();
    let mut order: Vec<Arc<Module>> = Vec::new();
    fn visit(m: &Arc<Module>, seen: &mut Vec<u16>, order: &mut Vec<Arc<Module>>) {
        if seen.contains(&m.hmte) {
            return;
        }
        seen.push(m.hmte);
        for imp in &m.deps() {
            visit(imp, seen, order);
        }
        order.push(m.clone());
    }
    for r in &roots {
        visit(r, &mut seen, &mut order);
    }
    order
}

/// A module and all it imports, imports first (the module itself last).
fn imports_first(m: &Arc<Module>) -> Vec<Arc<Module>> {
    fn visit(m: &Arc<Module>, seen: &mut Vec<u16>, order: &mut Vec<Arc<Module>>) {
        if seen.contains(&m.hmte) {
            return;
        }
        seen.push(m.hmte);
        for imp in &m.deps() {
            visit(imp, seen, order);
        }
        order.push(m.clone());
    }
    let mut order = Vec::new();
    visit(m, &mut Vec::new(), &mut order);
    order
}

fn needs_term(m: &Module, p: &Process) -> bool {
    m.is_dll
        && m.per_process_term
        && m.init.is_some_and(|s| !s.entry.is16)
        && if m.per_process_init { p.inited.lock().contains(&m.hmte) } else { m.global_init_done.load(Ordering::Relaxed) }
}

/// Start the termination calls at process end.
pub fn start_term(p: &Process, t: &Thread, f: &mut TrapFrame, calls: Vec<InitCall>) -> bool {
    if !start(p, t, f, calls, false, None) {
        return false;
    }
    if let Some(r) = t.init_run.lock().as_mut() {
        r.then_exit = true;
    }
    true
}

/// Point `f` at the init routine of `call`, returning to the gate (or at
/// INIT_WAIT_ORDINAL when the initialisation is another thread's or done).
fn setup_call(p: &Process, t: &Thread, f: &mut TrapFrame, call: &InitCall, top64: u64) {
    let m = &call.module;
    // 32-bit routines, and the gate, run in 32-bit mode: below 4 GB. (The
    // thread's own stack if it is not the one the caller is on.)
    let top = if top64 >> 32 == 0 { top64 as u32 } else { t.stack_top.load(Ordering::Relaxed) };
    if call.flag == 0 && !matches!(claim(m, p, t), Turn::Run) {
        // The thread decides in the kernel, on its own (at exec this runs
        // on the parent's thread).
        let esp = top.wrapping_sub(0x40) & !0xf;
        f.ss = USER_DS as u64;
        f.rsp = esp as u64;
        f.cs = USER_CS as u64;
        f.rip = gate::slot_address(0, INIT_WAIT_ORDINAL) as u64;
        f.ds = USER_DS as u64;
        f.es = USER_DS as u64;
        f.fs = TIB_SEL as u64;
        f.rflags = 0x202;
        return;
    }
    let start = m.init.unwrap();
    let ret = gate::slot_address(0, INIT_RETURN_ORDINAL);
    let mut sp = p.space.lock();
    if start.entry.is16 {
        // Far call on a 16-bit view of the thread's stack: DI = module
        // handle, SI = heap size, DS = the DLL's automatic data segment.
        let base = top.wrapping_sub(0x40) & !0xf;
        let ss = vm::tile_selector(base);
        let spoff = base & 0xffff;
        let mut b = Vec::new();
        b.extend_from_slice(&(ret as u16).to_le_bytes());
        b.extend_from_slice(&vm::tile_selector(ret).to_le_bytes());
        sp.poke_bytes(base.wrapping_sub(4), &b);
        f.ss = ss as u64;
        f.rsp = (spoff.wrapping_sub(4) & 0xffff) as u64;
        f.cs = start.entry.sel as u64;
        f.rip = start.entry.off as u64;
        f.ds = start.autodata.map_or(0, |a| m.objects[a].selector()) as u64;
        f.es = 0;
        f.fs = 0;
        f.rdi = m.hmte as u64;
        f.rsi = 0;
        f.rcx = 0;
        f.rax = 0;
        // A Windows DLL's LibEntry: DI the instance (DGROUP), CX the local
        // heap's size, ES:SI the command line (none).
        if let Some((heap, _)) = start.windows {
            f.rdi = f.ds;
            f.rcx = heap as u64;
        }
    } else if m.format == loader::Format::Elf64 {
        // A 64-bit DLL's _DLL_InitTerm(hmod, flag), System V: the return
        // address (the gate slot, whose code runs in either mode) on an
        // aligned stack.
        let rsp = (top64.wrapping_sub(0x40) & !0xf).wrapping_sub(8);
        sp.write_bytes64(rsp, &(ret as u64).to_le_bytes());
        f.ss = USER_DS as u64;
        f.rsp = rsp;
        f.cs = crate::arch::gdt::USER_CS64 as u64;
        f.rip = start.entry.flat as u64;
        f.rdi = m.hmte as u64;
        f.rsi = call.flag as u64;
        f.ds = USER_DS as u64;
        f.es = USER_DS as u64;
        f.fs = TIB_SEL as u64;
    } else {
        // _DLL_InitTerm(hmod, flag)
        let esp = top.wrapping_sub(0x40) & !0xf;
        let mut b = Vec::new();
        for v in [ret, m.hmte as u32, call.flag] {
            b.extend_from_slice(&v.to_le_bytes());
        }
        sp.poke_bytes(esp, &b);
        f.ss = USER_DS as u64;
        f.rsp = esp as u64;
        f.cs = USER_CS as u64;
        f.rip = start.entry.flat as u64;
        f.ds = USER_DS as u64;
        f.es = USER_DS as u64;
        f.fs = TIB_SEL as u64;
    }
    f.rflags = 0x202;
}

/// Begin running `calls` on the current thread; `f` is redirected to the
/// first one. Returns false if there is nothing to run.
pub fn start(p: &Process, t: &Thread, f: &mut TrapFrame, calls: Vec<InitCall>, at_start: bool, result_handle: Option<(u64, bool, u16)>) -> bool {
    if calls.is_empty() {
        return false;
    }
    // At process start the stack is empty; inside DosLoadModule the
    // routines run below the caller's live frames.
    // DLL termination at process exit (no `result_handle`, not at start,
    // from `start_term`) never returns to the frames on the stack, which
    // may be what ended the process (a stack overflow): from its top.
    let ending = !at_start && result_handle.is_none() && p.exit_info().is_some();
    if ending && p.exe().format.is64() {
        super::exceptions64::forget_handlers(p, t);
    }
    let stack_top = if at_start || ending {
        t.stack_top.load(Ordering::Relaxed) as u64
    } else if f.cs as u16 == crate::arch::gdt::USER_CS64 {
        f.rsp.wrapping_sub(0x100)
    } else {
        let sp = p.space.lock();
        let d = sp.descriptor(f.ss as u16);
        let esp = if vm::desc_big(d) { f.rsp as u32 } else { f.rsp as u32 & 0xffff };
        vm::desc_base(d).wrapping_add(esp).wrapping_sub(0x100) as u64
    };
    let outer = t.init_run.lock().take().map(alloc::boxed::Box::new);
    let run = InitRun { calls: calls.into(), resume: *f, at_start, result_handle, stack_top, then_exit: false, outer };
    let first = run.calls.front().unwrap().clone();
    *t.init_run.lock() = Some(run);
    setup_call(p, t, f, &first, stack_top);
    true
}

/// An init/term routine returned.
pub fn returned(f: &mut TrapFrame, p: &Arc<Process>, t: &Arc<Thread>) {
    let mut guard = t.init_run.lock();
    let Some(run) = guard.as_mut() else { return };
    let call = run.calls.pop_front().unwrap();
    let is16 = call.module.init.is_some_and(|s| s.entry.is16);
    let ok = if is16 { f.rax & 0xffff != 0 } else { f.rax as u32 != 0 };
    if call.flag == 0 {
        if !ok {
            crate::println!("DLL {} failed to initialise", call.module.name);
            unclaim(&call.module, p);
            let mut run = guard.take().unwrap();
            *guard = run.outer.take().map(|b| *b);
            drop(guard);
            if run.at_start {
                p.exit(1, ERROR_INIT_ROUTINE_FAILED);
            } else {
                *f = run.resume;
                f.rax = ERROR_INIT_ROUTINE_FAILED as u64;
            }
            return;
        }
        if call.module.per_process_init {
            let mut i = p.inited.lock();
            if !i.contains(&call.module.hmte) {
                i.push(call.module.hmte);
            }
        } else {
            call.module.global_init_done.store(true, Ordering::Release);
        }
        unclaim(&call.module, p);
    }
    if let Some(next) = run.calls.front().cloned() {
        let top = run.stack_top;
        drop(guard);
        setup_call(p, t, f, &next, top);
        return;
    }
    let mut run = guard.take().unwrap();
    *guard = run.outer.take().map(|b| *b);
    drop(guard);
    *f = run.resume;
    if run.then_exit {
        p.exitlist_next.store(true, Ordering::Relaxed);
        return;
    }
    if let Some((addr, is16, h)) = run.result_handle {
        let mut sp = p.space.lock();
        if is16 {
            sp.poke_bytes(addr as u32, &h.to_le_bytes());
        } else {
            sp.write_bytes64(addr, &(h as u32).to_le_bytes());
        }
        f.rax = 0;
    }
}

// ---- APIs ----

/// The name DosLoadModule got: a path is relative to the process's current
/// directory (the loader itself knows none), a bare name is looked for
/// along the LIBPATH.
pub(super) fn load_name(c: &Ctx, name: alloc::string::String) -> alloc::string::String {
    if !name.contains(['\\', '/', ':']) {
        return name;
    }
    super::file::resolve(c, &name).map_or(name, |p| p.display())
}

pub(super) fn load(c: &mut Ctx, fail: u32, cbfail: u32, pname: u32, phmod: u32) -> u32 {
    let Some(name) = c.read_str(pname, 260) else { return err::INVALID_ADDRESS };
    let name = load_name(c, name);
    if super::tracing() {
        crate::trace!("    load {name}");
    }
    let _ = loader::take_fail();
    // Until the module is recorded as this process's (loader.rs).
    let loading = loader::lock();
    // What this process uses now: a DLL it let go of comes back with fresh
    // data, as OS/2 reads it in again.
    let used: Vec<u16> = in_use(&c.process).iter().map(|m| m.hmte).collect();
    let r = loader::load_dll_again(&name, &used, || c.space());
    let m = match r {
        Ok(m) => m,
        Err(e) => {
            let name = loader::take_fail().unwrap_or(name);
            if fail != 0 && cbfail > 0 {
                c.write_str_in(fail, &name, cbfail);
            }
            return e;
        }
    };
    {
        let mut l = c.process.loaded.lock();
        match l.iter_mut().find(|(x, _)| Arc::ptr_eq(x, &m)) {
            Some(e) => e.1 += 1,
            None => l.push((m.clone(), 1)),
        }
    }
    drop(loading);
    let calls = init_order(core::slice::from_ref(&m), &c.process);
    if calls.is_empty() {
        if c.is16 { c.write_u16(phmod, m.hmte) } else { c.write_u32(phmod, m.hmte as u32) };
        return 0;
    }
    // Run the init routines, then complete the API call: emulate its
    // return now so the resume state is the caller's continuation.
    c.complete_return(0);
    let (p, t) = (c.process.clone(), c.thread.clone());
    start(&p, &t, c.f, calls, false, Some((c.pointer(phmod), c.is16, m.hmte)));
    c.no_return = true;
    0
}

pub fn dos_load_module(c: &mut Ctx) -> u32 {
    // DosLoadModule(pszFailName, cbFailName, pszModName, phmod)
    let (fail, cb, name, ph) = if c.is16 { (c.ptr(0), c.arg(1), c.ptr(2), c.ptr(3)) } else { (c.arg(0), c.arg(1), c.arg(2), c.arg(3)) };
    load(c, fail, cb, name, ph)
}

pub fn dos_free_module(c: &mut Ctx) -> u32 {
    let h = c.arg(0) as u16;
    let _loading = loader::lock();
    let freed = {
        let mut l = c.process.loaded.lock();
        let Some(i) = l.iter().position(|(m, _)| m.hmte == h) else { return err::INVALID_HANDLE };
        l[i].1 -= 1;
        if l[i].1 > 0 {
            return 0;
        }
        l.remove(i).0
    };
    // The last reference in this process: run its termination routine,
    // unless the module is still in use through the program's imports.
    let used = in_use(&c.process);
    if used.iter().any(|m| Arc::ptr_eq(m, &freed)) {
        return 0;
    }
    let mut calls = Vec::new();
    if needs_term(&freed, &c.process) {
        calls.push(InitCall { module: freed.clone(), flag: 1 });
    }
    // 64-bit DLLs only it imported go too, and so must be told: loaded
    // again, they come back with fresh data.
    if freed.format == loader::Format::Elf64 {
        let mut gone = imports_first(&freed);
        gone.pop();
        for m in gone.into_iter().rev().filter(|m| m.format == loader::Format::Elf64 && !used.iter().any(|u| Arc::ptr_eq(u, m))) {
            if needs_term(&m, &c.process) {
                calls.push(InitCall { module: m.clone(), flag: 1 });
            }
            c.process.inited.lock().retain(|&x| x != m.hmte);
        }
    }
    // Loaded again, it initialises again in this process, whether or not
    // it has a termination routine (a Windows DLL's LibMain: W16TEST
    // loads W16DLL, frees it, and loads it again).
    if freed.per_process_init {
        c.process.inited.lock().retain(|&x| x != freed.hmte);
    }
    if calls.is_empty() {
        return 0;
    }
    c.complete_return(0);
    let (p, t) = (c.process.clone(), c.thread.clone());
    start(&p, &t, c.f, calls, false, None);
    c.no_return = true;
    0
}

fn module_by_handle(c: &Ctx, h: u32) -> Option<Arc<Module>> {
    if h == 0 {
        return Some(c.process.exe());
    }
    loader::by_handle(h as u16)
}

/// A procedure by name; "#n" names ordinal n (EPM's macros look up
/// DOSCALLS and PMWIN procedures this way).
fn resolve_named(m: &loader::Module, name: &str, is64: bool) -> Result<loader::Target, u32> {
    match name.strip_prefix('#').and_then(|n| n.parse::<u32>().ok()) {
        Some(o) => m.resolve_ordinal(o, 0),
        None if is64 => m.resolve_name64(name),
        None => m.resolve_name(name, 0),
    }
}

pub fn dos_query_proc_addr(c: &mut Ctx) -> u32 {
    // DosQueryProcAddr(hmod, ordinal, pszName, ppfn)
    let (h, ord, pname, ppfn) = (c.arg(0), c.arg(1), c.arg(2), c.arg(3));
    let Some(m) = module_by_handle(c, h) else { return err::INVALID_HANDLE };
    let mut asked = None;
    let t = if pname != 0 && ord == 0 {
        let Some(name) = c.read_str(pname, 256) else { return err::INVALID_ADDRESS };
        if super::tracing() {
            crate::trace!("    proc {name} in {}", m.name);
        }
        let t = resolve_named(&m, &name, c.is64);
        asked = Some(name);
        t
    } else {
        m.resolve_ordinal(ord, 0)
    };
    match t {
        // 16-bit entry points are returned as 16:16 pointers.
        Ok(t) => {
            let v = if t.is16 && m.format != loader::Format::Virtual { (t.sel as u32) << 16 | t.off as u32 } else { t.flat };
            if super::tracing() {
                crate::trace!("    at {v:#x}");
            }
            c.write_u32(ppfn, v);
            0
        }
        Err(e) => {
            // What programs look for and rs2 lacks (they may go without).
            match asked {
                Some(name) => crate::trace!("DosQueryProcAddr: {}.{name} not found", m.name),
                None => crate::trace!("DosQueryProcAddr: {}.{ord} not found", m.name),
            }
            e
        }
    }
}

pub fn dos16_get_proc_addr(c: &mut Ctx) -> u32 {
    // DosGetProcAddr(hmod, pszProcName, ppfnProcAddr): a name, or
    // "#ordinal", or a 0:ordinal far pointer.
    let (h, pname_raw, ppfn) = (c.arg(0), c.arg(1), c.ptr(2));
    let Some(m) = module_by_handle(c, h) else { return err::INVALID_HANDLE };
    let t = if pname_raw >> 16 == 0 {
        m.resolve_ordinal(pname_raw & 0xffff, 0)
    } else {
        let Some(name) = c.read_str(c.far16_to_flat(pname_raw), 256) else { return err::INVALID_ADDRESS };
        if super::tracing() {
            crate::trace!("    proc {name} in {}", m.name);
        }
        match name.strip_prefix('#').and_then(|n| n.parse::<u32>().ok()) {
            Some(o) => m.resolve_ordinal(o, 0),
            None => m.resolve_name(&name, 0),
        }
    };
    match t {
        Ok(t) => {
            c.write_u32(ppfn, (t.sel as u32) << 16 | t.off as u32);
            0
        }
        Err(e) => e,
    }
}

pub fn dos_query_proc_type(c: &mut Ctx) -> u32 {
    // DosQueryProcType(hmod, ordinal, pszName, pulProcType)
    let (h, ord, pname, ptype) = (c.arg(0), c.arg(1), c.arg(2), c.arg(3));
    let Some(m) = module_by_handle(c, h) else { return err::INVALID_HANDLE };
    let t = if pname != 0 && ord == 0 {
        let Some(name) = c.read_str(pname, 256) else { return err::INVALID_ADDRESS };
        resolve_named(&m, &name, false)
    } else {
        m.resolve_ordinal(ord, 0)
    };
    match t {
        Ok(t) => {
            c.write_u32(ptype, if t.is16 { 0 } else { 1 }); // PT_16BIT / PT_32BIT
            0
        }
        Err(e) => e,
    }
}

/// The optional header's Subsystem, from the PE signature.
const PE_SUBSYSTEM: usize = 0x18 + 68;

/// The program type DosQueryAppType reports, as IBM's _LDRQAppType: an
/// LX or NE module's own type; a DOS program (FAPPTYP_DOS) for an MZ
/// executable with no NE/LX/LE/PE header behind it; for a Win32 PE
/// program, which rs2 runs itself (docs/WIN32.md), what an OS/2 program
/// of its kind has: FAPPTYP_32BIT and WINDOWAPI (GUI) or WINDOWCOMPAT
/// (console). IBM's says FAPPTYP_WINDOWSPROT31 (a Win32s program for
/// Win-OS/2), as rs2 does for a PE DLL; 4OS2 started such programs with
/// WINOS2.COM in a full-screen DOS session. ERROR_INVALID_EXE_SIGNATURE for
/// an LE file (DOS extender programs, VxDs), which OS/2 does not run
/// either, and for anything else.
pub fn app_type(data: &[u8]) -> Result<u32, u32> {
    use os2_exe::Format;
    const ERROR_INVALID_EXE_SIGNATURE: u32 = 191;
    match os2_exe::detect(data) {
        Ok(Format::Lx { header }) => match os2_exe::lx::Module::parse(data, header) {
            Ok(m) => {
                let f = m.header.module_flags;
                let mut t = (f >> 8) & 3;
                if m.header.is_library() {
                    t |= 0x0010; // FAPPTYP_DLL (0x0008 is FAPPTYP_BOUND)
                }
                Ok(t | 0x4000) // FAPPTYP_32BIT
            }
            Err(_) => Err(ERROR_INVALID_EXE_SIGNATURE),
        },
        Ok(Format::Ne { header }) => match os2_exe::ne::Module::parse(data, header) {
            Ok(m) => {
                let mut t = ((m.header.flags as u32) >> 8) & 3;
                if m.header.flags & os2_exe::ne::flags::LIBRARY != 0 {
                    t |= 0x0010; // FAPPTYP_DLL
                }
                if m.header.target_os == 2 {
                    t |= 0x0200; // FAPPTYP_WINDOWSREAL
                }
                Ok(t)
            }
            Err(_) => Err(ERROR_INVALID_EXE_SIGNATURE),
        },
        // A DLL: FAPPTYP_32BIT | FAPPTYP_WINDOWSPROT31 | FAPPTYP_DLL.
        // (IMAGE_FILE_DLL is 0x2000 in the file header's characteristics.)
        // A program: FAPPTYP_32BIT and WINDOWAPI or WINDOWCOMPAT by the
        // optional header's Subsystem (at the same place in PE32 and PE32+).
        Ok(Format::Pe { header }) => Ok(match data.get(header + 0x17) {
            Some(c) if c & 0x20 != 0 => 0x5010,
            _ => match data.get(header + PE_SUBSYSTEM..header + PE_SUBSYSTEM + 2) {
                Some(s) if u16::from_le_bytes([s[0], s[1]]) == os2_exe::pe::subsystem::WINDOWS_GUI => 0x4003,
                _ => 0x4002,
            },
        }),
        Ok(Format::Mz) => Ok(0x0020), // FAPPTYP_DOS
        Ok(Format::Le { .. }) | Err(_) => Err(ERROR_INVALID_EXE_SIGNATURE),
    }
}

/// `app_type` of a file. Of a 64-bit or a Windows program, which can be
/// large, only the header is read.
pub fn app_type_of(path: &str) -> Result<u32, u32> {
    let h = crate::fs::read_range(path, 0, 64).ok_or(err::FILE_NOT_FOUND)?;
    if crate::loader::is_elf64(&h) {
        return app_type(&h);
    }
    if h.len() == 64 && h.starts_with(b"MZ") {
        let at = u32::from_le_bytes([h[0x3c], h[0x3d], h[0x3e], h[0x3f]]);
        if crate::fs::read_range(path, at as u64, 4).is_some_and(|s| s == b"PE\0\0") {
            let head = crate::fs::read_range(path, 0, (at as usize).min(1 << 20) + PE_SUBSYSTEM + 2).ok_or(err::FILE_NOT_FOUND)?;
            return app_type(&head);
        }
    }
    app_type(&crate::fs::read_module_file(path)?)
}

/// How the program at `path` runs, for the session manager: FAPPTYP's
/// NOTWINDOWCOMPAT (1), WINDOWCOMPAT (2) or WINDOWAPI (3), 0 unknown.
pub fn window_type_of(path: &str) -> u32 {
    app_type_of(path).unwrap_or(0) & 7
}

pub fn dos_query_app_type(c: &mut Ctx) -> u32 {
    let (pname, ptype) = if c.is16 { (c.ptr(0), c.ptr(1)) } else { (c.arg(0), c.arg(1)) };
    let Some(name) = c.read_str(pname, 260) else { return err::INVALID_ADDRESS };
    let mut path = match super::file::resolve(c, &name) {
        Ok(p) => p,
        Err(e) => return e,
    };
    if !path.file_name().contains('.') {
        if let Some(last) = path.parts.last_mut() {
            last.push_str(".EXE");
        }
    }
    let full = path.display();
    let Some(start) = crate::fs::read_range(&full, 0, 2) else { return err::FILE_NOT_FOUND };
    // .COM files are DOS programs.
    let t = if path.file_name().to_ascii_uppercase().ends_with(".COM") && start != b"MZ" { Ok(0x0020) } else { app_type_of(&full) };
    let t = match t {
        Ok(t) => t,
        Err(e) => return e,
    };
    if c.is16 { c.write_u16(ptype, t as u16) } else { c.write_u32(ptype, t) };
    0
}

// ---- Extended LIBPATH ----

const BEGIN_LIBPATH: u32 = 1;
const END_LIBPATH: u32 = 2;
const LIBPATHSTRICT: u32 = 3;

pub fn dos_set_ext_libpath(c: &mut Ctx) -> u32 {
    // (pszExtLIBPATH, flags)
    let (p, flags) = (if c.is16 { c.ptr(0) } else { c.arg(0) }, c.arg(1));
    let Some(v) = c.read_str(p, 1024) else { return err::INVALID_ADDRESS };
    let mut x = c.process.ext_libpath.lock();
    match flags {
        BEGIN_LIBPATH => x.0 = closed(expand(&v, &x.0, &x.1)),
        END_LIBPATH => x.1 = closed(expand(&v, &x.0, &x.1)),
        LIBPATHSTRICT => x.2 = v.eq_ignore_ascii_case("T"),
        _ => return err::INVALID_PARAMETER,
    }
    0
}

/// A path setting is kept with a ; at its end, as OS/2 does.
fn closed(mut v: alloc::string::String) -> alloc::string::String {
    if !v.is_empty() && !v.ends_with(';') {
        v.push(';');
    }
    v
}

/// Replace %BeginLIBPATH% and %EndLIBPATH% with their current values
/// (either may appear in either setting).
fn expand(v: &str, begin: &str, end: &str) -> alloc::string::String {
    let mut out = alloc::string::String::new();
    let mut rest = v;
    // (`get`: no slice in the middle of a character beyond ASCII.)
    let starts = |s: &str, w: &str| s.get(..w.len()).is_some_and(|h| h.eq_ignore_ascii_case(w));
    while let Some(ch) = rest.chars().next() {
        if starts(rest, "%BEGINLIBPATH%") {
            out.push_str(begin);
            rest = &rest[14..];
        } else if starts(rest, "%ENDLIBPATH%") {
            out.push_str(end);
            rest = &rest[12..];
        } else {
            out.push(ch);
            rest = &rest[ch.len_utf8()..];
        }
    }
    out
}

pub fn dos_query_ext_libpath(c: &mut Ctx) -> u32 {
    let (p, flags) = (if c.is16 { c.ptr(0) } else { c.arg(0) }, c.arg(1));
    let v = {
        let x = c.process.ext_libpath.lock();
        match flags {
            BEGIN_LIBPATH => x.0.clone(),
            END_LIBPATH => x.1.clone(),
            LIBPATHSTRICT => alloc::string::String::from(if x.2 { "T" } else { "" }),
            _ => return err::INVALID_PARAMETER,
        }
    };
    if c.write_str(p, &v) { 0 } else { err::INVALID_ADDRESS }
}
